//! The macOS desktop widget: a small player with a live spectrum that sits on
//! the desktop, behind every ordinary window.
//!
//! It is a panel of the app's own rather than a WidgetKit widget, which the
//! system redraws only now and then and so cannot follow the music.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::Color32;
use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSButton, NSColor, NSEvent, NSImage, NSImageScaling, NSPanel,
    NSScreen, NSTextField, NSView, NSWindowCollectionBehavior, NSWindowOcclusionState,
    NSWindowStyleMask,
};
use objc2_foundation::{
    MainThreadMarker, NSData, NSObject, NSPoint, NSRect, NSSize, NSString, ns_string,
};

use crate::mac_notch::{
    after_on_main, configure_single_line_label, inter_font, load_svg_icon, notch_button,
    set_button_tint, set_view_corner_radius, setup_svg_button,
};
use crate::notch::{NotchCommand, NotchTrackInfo, WindowOrder, push_command, window_order};
use crate::theme::Palette;
use crate::vis::{AudioTap, WIDE_BANDS, WIDE_SAMPLES, WideAnalyser};

/// The size of a medium macOS widget.
const SIZE: NSSize = NSSize::new(338.0, 158.0);
const RADIUS: f64 = 22.0;
const PAD: f64 = 16.0;
const ART: f64 = 72.0;
const SPECTRUM: NSRect = NSRect::new(
    NSPoint::new(PAD, 98.0),
    NSSize::new(SIZE.width - 2.0 * PAD, 34.0),
);
/// The seek bar's view, taller than the line it draws so it is easy to hit.
const SEEK: NSRect = NSRect::new(
    NSPoint::new(PAD, 136.0),
    NSSize::new(SIZE.width - 2.0 * PAD, 16.0),
);
/// Just above the desktop's icons, whose window would take every press on a
/// panel under it, and below every ordinary window.
const LEVEL: isize = -2_147_483_603 + 1;
/// How often a widget covered by other windows looks whether it still is.
const COVERED: Duration = Duration::from_millis(500);

/// What the widget shows, read from the app on each pass.
pub struct WidgetState {
    pub track: Option<NotchTrackInfo>,
    /// Whether the song sounds on this computer, so there is a spectrum.
    pub sounding: bool,
    pub lag: usize,
    pub fps: u32,
    pub tap: Arc<AudioTap>,
    pub palette: Palette,
    pub colours: Vec<Color32>,
}

struct Widget {
    panel: Retained<NSPanel>,
    canvas: Retained<SpotifastWidgetView>,
    art: Retained<NSButton>,
    title: Retained<NSTextField>,
    artist: Retained<NSTextField>,
    previous: Retained<NSButton>,
    play: Retained<NSButton>,
    next: Retained<NSButton>,
    play_icon: Retained<NSImage>,
    pause_icon: Retained<NSImage>,
    _target: Retained<SpotifastWidgetTarget>,
    state: WidgetState,
    analyser: WideAnalyser,
    levels: [f32; WIDE_BANDS],
    /// Whether the spectrum's timer has its next step on the way.
    ticking: bool,
}

thread_local! {
    /// AppKit objects live on the main thread, and so does everything here.
    static WIDGET: RefCell<Option<Widget>> = const { RefCell::new(None) };
}

/// The last cover read from disk, on its way to the main thread.
static LOADED_ART: Mutex<Option<(PathBuf, Vec<u8>)>> = Mutex::new(None);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SpotifastWidgetTarget"]
    struct SpotifastWidgetTarget;

    impl SpotifastWidgetTarget {
        #[unsafe(method(onPlayPause:))]
        fn on_play_pause(&self, _sender: &NSObject) {
            push_command(NotchCommand::PlayPause);
        }

        #[unsafe(method(onNext:))]
        fn on_next(&self, _sender: &NSObject) {
            push_command(NotchCommand::Next);
        }

        #[unsafe(method(onPrevious:))]
        fn on_previous(&self, _sender: &NSObject) {
            push_command(NotchCommand::Previous);
        }

        #[unsafe(method(onShow:))]
        fn on_show(&self, _sender: &NSObject) {
            push_command(NotchCommand::ShowWindow);
        }
    }
);

define_class!(
    /// The card, its spectrum and its progress line. A press on it moves the
    /// panel, as AppKit does for a view that is not opaque.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "SpotifastWidgetView"]
    struct SpotifastWidgetView;

    impl SpotifastWidgetView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            WIDGET.with(|widget| {
                if let Ok(widget) = widget.try_borrow()
                    && let Some(widget) = widget.as_ref()
                {
                    draw(widget);
                }
            });
        }
    }
);

define_class!(
    /// Takes presses on the progress line, which the card below draws.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "SpotifastWidgetSeekView"]
    struct SpotifastWidgetSeekView;

    impl SpotifastWidgetSeekView {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool {
            false
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let at = self.convertPoint_fromView(event.locationInWindow(), None);
            let duration = WIDGET.with_borrow(|widget| {
                let track = widget.as_ref()?.state.track.as_ref()?;
                Some(track.duration_ms)
            });
            if let Some(position) = duration.and_then(|ms| seek_position(at.x, ms)) {
                push_command(NotchCommand::Seek(position));
            }
        }
    }
);

/// The place in a song of `duration_ms` that a press `x` points along the
/// progress line asks for, or `None` for a song of unknown length.
fn seek_position(x: f64, duration_ms: u32) -> Option<u32> {
    (duration_ms > 0)
        .then(|| ((x / SEEK.size.width).clamp(0.0, 1.0) * f64::from(duration_ms)) as u32)
}

fn ns_color(colour: Color32) -> Retained<NSColor> {
    let [r, g, b, a] = colour
        .to_srgba_unmultiplied()
        .map(|channel| f64::from(channel) / 255.0);
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a)
}

fn fill_rounded(rect: NSRect, radius: f64, colour: Color32) {
    ns_color(colour).set();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, radius, radius).fill();
}

fn draw(widget: &Widget) {
    let state = &widget.state;
    let palette = &state.palette;
    let card = NSRect::new(NSPoint::ZERO, SIZE);
    fill_rounded(card, RADIUS, palette.outline);
    let inside = NSRect::new(
        NSPoint::new(1.0, 1.0),
        NSSize::new(SIZE.width - 2.0, SIZE.height - 2.0),
    );
    fill_rounded(inside, RADIUS - 1.0, palette.panel);
    // Under the cover, and in its place while there is none.
    let art = NSRect::new(NSPoint::new(PAD, PAD), NSSize::new(ART, ART));
    fill_rounded(art, 8.0, palette.surface_active);

    // A resting band is a dot, so the row reads as a spectrum at rest.
    let pitch = SPECTRUM.size.width / WIDE_BANDS as f64;
    let width = pitch - 1.0;
    for (band, level) in widget.levels.iter().enumerate() {
        let height = (f64::from(*level) * SPECTRUM.size.height).max(2.0);
        let bar = NSRect::new(
            NSPoint::new(
                SPECTRUM.origin.x + band as f64 * pitch,
                SPECTRUM.origin.y + SPECTRUM.size.height - height,
            ),
            NSSize::new(width, height),
        );
        let colour = if *level > 0.0 {
            crate::ui::player_bar::swept(&state.colours, band as f32 / (WIDE_BANDS - 1) as f32)
        } else {
            palette.outline
        };
        fill_rounded(bar, 1.0, colour);
    }

    let mut line = NSRect::new(
        NSPoint::new(SEEK.origin.x, SEEK.origin.y + SEEK.size.height / 2.0 - 2.0),
        NSSize::new(SEEK.size.width, 4.0),
    );
    fill_rounded(line, 2.0, palette.surface_active);
    if let Some(track) = state.track.as_ref().filter(|track| track.duration_ms > 0) {
        line.size.width *=
            (f64::from(track.position_ms) / f64::from(track.duration_ms)).clamp(0.0, 1.0);
        fill_rounded(line, 2.0, palette.text);
    }
}

fn label(mtm: MainThreadMarker, y: f64, size: f64, bold: bool) -> Retained<NSTextField> {
    let x = PAD + ART + 12.0;
    let field = NSTextField::initWithFrame(
        mtm.alloc(),
        NSRect::new(
            NSPoint::new(x, y),
            NSSize::new(SIZE.width - x - PAD, size + 6.0),
        ),
    );
    field.setEditable(false);
    field.setSelectable(false);
    field.setBordered(false);
    field.setDrawsBackground(false);
    field.setFont(Some(&inter_font(size, bold)));
    configure_single_line_label(&field);
    field
}

fn build(mtm: MainThreadMarker, state: WidgetState) -> Widget {
    let bounds = NSRect::new(NSPoint::ZERO, SIZE);
    // Nonactivating, so a press does not bring Spotifast's window forward.
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        mtm.alloc(),
        bounds,
        NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
        NSBackingStoreType::Buffered,
        false,
    );
    // SAFETY: the widget keeps the panel, so closing it must not free it.
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setHidesOnDeactivate(false);
    // Hiding the app leaves its widget, as with the system's own.
    panel.setCanHide(false);
    panel.setLevel(LEVEL);
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setMovableByWindowBackground(true);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );

    // SAFETY: `initWithFrame:` and `init` are these classes' designated
    // initializers, and the targets below outlive their buttons.
    let canvas: Retained<SpotifastWidgetView> =
        unsafe { msg_send![mtm.alloc::<SpotifastWidgetView>(), initWithFrame: bounds] };
    let seek: Retained<SpotifastWidgetSeekView> =
        unsafe { msg_send![mtm.alloc::<SpotifastWidgetSeekView>(), initWithFrame: SEEK] };
    let target: Retained<SpotifastWidgetTarget> =
        unsafe { msg_send![mtm.alloc::<SpotifastWidgetTarget>(), init] };
    canvas.setWantsLayer(true);

    let icon = |bytes: &[u8]| load_svg_icon(mtm, bytes, 18.0);
    let button = |x: f64, y: f64, size: f64, action| {
        let button = notch_button(
            mtm,
            NSRect::new(NSPoint::new(x, y), NSSize::new(size, size)),
        );
        unsafe {
            button.setTarget(Some(&target));
            button.setAction(Some(action));
        }
        canvas.addSubview(&button);
        button
    };
    let play_icon = icon(include_bytes!("../assets/icons/play-filled.svg"));
    let pause_icon = icon(include_bytes!("../assets/icons/pause-filled.svg"));

    let art = button(PAD, PAD, ART, sel!(onShow:));
    setup_svg_button(&art, &play_icon, "Show Spotifast");
    art.setImage(None);
    art.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    art.setWantsLayer(true);
    set_view_corner_radius(&art, 8.0);

    let controls = PAD + ART + 6.0;
    let previous = button(controls, 58.0, 32.0, sel!(onPrevious:));
    let skip_back = icon(include_bytes!("../assets/icons/skip-back.svg"));
    setup_svg_button(&previous, &skip_back, "Previous");
    let play = button(controls + 38.0, 58.0, 32.0, sel!(onPlayPause:));
    let next = button(controls + 76.0, 58.0, 32.0, sel!(onNext:));
    let skip_forward = icon(include_bytes!("../assets/icons/skip-forward.svg"));
    setup_svg_button(&next, &skip_forward, "Next");

    let title = label(mtm, 15.0, 14.5, true);
    let artist = label(mtm, 36.0, 12.5, false);
    canvas.addSubview(&title);
    canvas.addSubview(&artist);
    canvas.addSubview(&seek);
    panel.setContentView(Some(&canvas));
    // AppKit puts it back where it was left, and remembers each move.
    if !panel.setFrameUsingName(ns_string!("SpotifastDesktopWidget")) {
        place(&panel, mtm);
    }
    panel.setFrameAutosaveName(ns_string!("SpotifastDesktopWidget"));

    let widget = Widget {
        panel,
        canvas,
        art,
        title,
        artist,
        previous,
        play,
        next,
        play_icon,
        pause_icon,
        _target: target,
        state,
        analyser: WideAnalyser::default(),
        levels: [0.0; WIDE_BANDS],
        ticking: false,
    };
    widget.show_track();
    widget.show_colours();
    widget.load_art();
    widget
}

/// The top right of the main screen, under the menu bar.
fn place(panel: &NSPanel, mtm: MainThreadMarker) {
    if let Some(screen) = NSScreen::mainScreen(mtm) {
        let free = screen.visibleFrame();
        panel.setFrameOrigin(NSPoint::new(
            free.origin.x + free.size.width - SIZE.width - 24.0,
            free.origin.y + free.size.height - SIZE.height - 24.0,
        ));
    }
}

impl Widget {
    fn show_track(&self) {
        let track = self.state.track.as_ref();
        let line = |text: &str| NSString::from_str(&text.replace(['\r', '\n'], " "));
        self.title
            .setStringValue(&line(track.map_or("Spotifast", |track| &track.title)));
        self.artist.setStringValue(&line(
            track.map_or("Nothing playing", |track| &track.artist),
        ));
        let playing = track.is_some_and(|track| track.playing);
        let (icon, name) = if playing {
            (&self.pause_icon, "Pause")
        } else {
            (&self.play_icon, "Play")
        };
        setup_svg_button(&self.play, icon, name);
    }

    fn show_colours(&self) {
        let text = ns_color(self.state.palette.text);
        self.title.setTextColor(Some(&text));
        self.artist
            .setTextColor(Some(&ns_color(self.state.palette.secondary)));
        for button in [&self.previous, &self.play, &self.next] {
            set_button_tint(button, &text);
        }
    }

    fn art_path(&self) -> Option<&PathBuf> {
        self.state.track.as_ref()?.art_path.as_ref()
    }

    /// Takes the old cover down and reads the new one off the main thread.
    fn load_art(&self) {
        self.art.setImage(None);
        let Some(path) = self.art_path().cloned() else {
            return;
        };
        std::thread::spawn(move || match std::fs::read(&path) {
            Ok(bytes) => {
                *LOADED_ART.lock().unwrap_or_else(|p| p.into_inner()) = Some((path, bytes));
                after_on_main(Duration::ZERO, art_loaded);
            }
            Err(error) => log::debug!("could not read the desktop widget's cover: {error}"),
        });
    }

    /// Moves the spectrum one step, and says when the next is due: `None`
    /// once it has come to rest with nothing sounding.
    fn step(&mut self, now: Instant) -> Option<Duration> {
        if !self.panel.isVisible() {
            return None;
        }
        if !self
            .panel
            .occlusionState()
            .contains(NSWindowOcclusionState::Visible)
        {
            return self.state.sounding.then_some(COVERED);
        }
        if !self.state.sounding && self.analyser.settled() {
            return None;
        }
        let samples = if self.state.sounding {
            self.state.tap.window(WIDE_SAMPLES, self.state.lag)
        } else {
            Vec::new()
        };
        self.levels = self.analyser.step(&samples, now);
        self.canvas.setNeedsDisplay(true);
        Some(Duration::from_secs(1) / self.state.fps.max(1))
    }

    fn tick(&mut self) {
        let due = self.step(Instant::now());
        self.ticking = due.is_some();
        if let Some(due) = due {
            after_on_main(due, on_tick);
        }
    }
}

extern "C" fn on_tick(_context: *mut std::ffi::c_void) {
    WIDGET.with_borrow_mut(|widget| {
        if let Some(widget) = widget {
            widget.tick();
        }
    });
}

extern "C" fn art_loaded(_context: *mut std::ffi::c_void) {
    let loaded = LOADED_ART.lock().unwrap_or_else(|p| p.into_inner()).take();
    WIDGET.with_borrow(|widget| {
        if let Some(widget) = widget
            && let Some((path, bytes)) = loaded
            && widget.art_path() == Some(&path)
        {
            let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&bytes));
            widget.art.setImage(image.as_deref());
        }
    });
}

/// Shows the widget with `state`, or takes it away for `None`. Called on
/// every pass of the app, so it touches only what changed.
pub fn sync_state(state: Option<WidgetState>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    WIDGET.with_borrow_mut(|slot| {
        let Some(state) = state else {
            if let Some(widget) = slot.take() {
                widget.panel.orderOut(None);
            }
            return;
        };
        let widget = match slot {
            Some(widget) => {
                let old = std::mem::replace(&mut widget.state, state);
                let new = &widget.state;
                if old.track != new.track {
                    widget.show_track();
                    widget.canvas.setNeedsDisplay(true);
                }
                if old.palette != new.palette || old.colours != new.colours {
                    widget.show_colours();
                    widget.canvas.setNeedsDisplay(true);
                }
                let art = |state: &WidgetState| state.track.as_ref()?.art_path.clone();
                if art(&old) != art(new) {
                    widget.load_art();
                }
                widget
            }
            None => slot.insert(build(mtm, state)),
        };
        // Its screen can go away with it.
        if widget.panel.isVisible() && widget.panel.screen().is_none() {
            place(&widget.panel, mtm);
        }
        if window_order(true, widget.panel.isVisible()) == Some(WindowOrder::Show) {
            widget.panel.orderFrontRegardless();
        }
        if !widget.ticking {
            widget.tick();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_on_the_progress_line_seeks_within_the_song() {
        let width = SEEK.size.width;
        assert_eq!(seek_position(0.0, 200_000), Some(0));
        assert_eq!(seek_position(width / 2.0, 200_000), Some(100_000));
        assert_eq!(seek_position(width + 5.0, 200_000), Some(200_000));
        assert_eq!(seek_position(-5.0, 200_000), Some(0));
        assert_eq!(seek_position(10.0, 0), None);
    }
}
