//! The now-playing bar along the bottom of the window.

use egui::emath::GuiRounding as _;
use egui::{Align, Color32, Frame, Layout, Margin, Rect, Sense, UiBuilder, Vec2, pos2, vec2};

use crate::app::{App, NowPlaying};
use crate::i18n::gettext;
use crate::model::{Action, DragTrack, Page};
use crate::player::RepeatMode;
use crate::theme::{self, Icon};
use crate::util;

use super::widgets::{PlaylistChecks, SliderEvent, thin_slider, thin_slider_at};

/// How much of the playing art's tint the bar's fill carries.
const TINT_STRENGTH: f32 = 0.12;
/// How long the bar takes to cross over to a new song's tint.
const TINT_FADE_SECONDS: f32 = 0.45;
const TINT_SESSION_ID: &str = "player-bar-tint-session";
/// The playlist checklist a liked song's heart opens.
const LIKED_POPUP_ID: &str = "player-bar-liked-playlists";
/// How strongly the visualizer shows through behind the controls: the
/// spectrum's bars fade from their foot to their top, with a glow around
/// them, a brighter cap above, and a pulse along the foot with the bass.
const SPECTRUM_ALPHA: (f32, f32) = (0.28, 0.08);
const GLOW_ALPHA: f32 = 0.12;
const PEAK_ALPHA: f32 = 0.7;
const PULSE_ALPHA: f32 = 0.35;
/// The peak cap's thickness, and its gap above the band.
const PEAK_HEIGHT: f32 = 2.0;
const PEAK_GAP: f32 = 2.0;
/// The waveform's line, as layers from the widest glow to the core, the
/// shading under it, and its mirrored echo.
const WAVE_LAYERS: [(f32, f32); 3] = [(9.0, 0.06), (4.0, 0.16), (1.6, 0.85)];
const WAVE_FILL_ALPHA: f32 = 0.14;
const WAVE_ECHO_ALPHA: f32 = 0.18;
/// How much more strongly the visualizer paints over a light bar.
const LIGHT_STRENGTH: f32 = 1.5;
/// The gap between spectrum bars.
const SPECTRUM_GAP: f32 = 2.0;

/// Forget this bar's animation session while the sign-in screen is shown.
pub(crate) fn end_tint_session(ctx: &egui::Context) {
    ctx.data_mut(|data| data.remove::<u64>(egui::Id::unique(TINT_SESSION_ID)));
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let fill = eased_fill(ui.ctx(), palette.panel, app.now_playing_tint());
    egui::Panel::bottom("player-bar")
        .exact_size(theme::PLAYER_BAR_HEIGHT)
        .resizable(false)
        .show_separator_line(false)
        .frame(
            Frame::new()
                .fill(palette.shell_fill(fill))
                .inner_margin(Margin::symmetric(16, 0)),
        )
        .show(ui, |ui| {
            let rect = ui.max_rect();
            let now = app.now_playing();
            // The whole bar, margins included, behind everything else.
            let behind = rect.expand2(vec2(16.0, 0.0));
            if visualizer(app, ui, behind, now.as_ref()) {
                theme::visualiser_frame(ui.ctx(), app.visualiser_fps());
            }
            // Its empty space is the visualizer's control, as Winamp's
            // visualizer was: a click moves to the next mode. The controls
            // drawn after it take their own clicks.
            let empty =
                (app.settings.player_bar_vis_click && app.visualizers_available()).then(|| {
                    ui.interact(
                        behind,
                        ui.scope_id().with("player-bar-visualizer"),
                        Sense::click(),
                    )
                });
            if empty.as_ref().is_some_and(egui::Response::clicked) {
                app.actions.push(Action::CyclePlayerBarVis);
            }
            ui.painter().hline(
                rect.x_range(),
                rect.top() + 0.5,
                egui::Stroke::new(1.0, palette.outline),
            );
            let width = rect.width();
            let side = (width * 0.3).clamp(200.0, 420.0);
            let cy = rect.center().y;
            let left = Rect::from_min_max(rect.min, pos2(rect.left() + side, rect.bottom()));
            let center = Rect::from_min_max(
                pos2(rect.left() + side, rect.top()),
                pos2(rect.right() - side, rect.bottom()),
            );

            // egui's cross-axis centring is unreliable across nested layouts of
            // mixed heights, so each region is placed in an explicit band that
            // is sized to its content and centred on the bar's midline.
            now_playing_block(app, ui, left, now.as_ref());

            transport(app, ui, now.as_ref(), center);

            let right_band =
                Rect::from_min_size(pos2(rect.right() - side, cy - 15.0), vec2(side, 30.0));
            let mut right_ui = ui.new_child(
                UiBuilder::new()
                    .max_rect(right_band)
                    .layout(Layout::right_to_left(Align::Center)),
            );
            let transport_right = center.center().x + transport_width() / 2.0;
            extras(app, &mut right_ui, now.as_ref(), transport_right);
            // An open tooltip stays while the pointer is inside its widget's
            // rect, and this one spans the bar: offer it only while the empty
            // space itself is hovered, not the controls over it.
            if let Some(empty) = empty
                && empty.hovered()
            {
                empty.on_hover_text_at_pointer(gettext(
                    app.locale,
                    "Click to change the visualizer",
                ));
            }
        });
}

/// The After Hours gradient these visualizers paint: the active palette's own,
/// so the miniplayer and player bar follow the chosen theme, or the
/// built-in one for a palette without a gradient.
fn dame_gradient(palette: &theme::Palette, dark: bool) -> [Color32; 3] {
    palette
        .sunset()
        .or_else(|| {
            if dark {
                theme::Palette::dark()
            } else {
                theme::Palette::light()
            }
            .sunset()
        })
        .expect("built-in palettes carry the Dame gradient")
}

/// Those colours at the brightness the miniplayer's visualizer paints them.
pub(crate) fn miniplayer_colours(palette: &theme::Palette, dark: bool) -> [Color32; 3] {
    dame_gradient(palette, dark).map(|colour| within_brightness(colour, dark))
}

/// Draws one of the main app's native visualizers inside the miniplayer's
/// dedicated visualizer box, using the miniplayer's own analyser and exposure
/// state so both windows stay independent. Returns whether it is still moving.
pub(crate) fn draw_miniplayer_visualizer(
    app: &mut App,
    ui: &egui::Ui,
    painter: &egui::Painter,
    rect: Rect,
    mode: crate::settings::PlayerBarVis,
    dark: bool,
    now: std::time::Instant,
) -> bool {
    use crate::settings::PlayerBarVis;
    use crate::vis;
    const MINIPLAYER_EXPOSURE_ID: &str = "miniplayer-exposure";

    let now_playing = app.now_playing();
    let sounding = app.visualizer_sounding(now_playing.as_ref());
    // The main bar's brightness and strength: a skin can put its controls
    // over the pane, as the main window does.
    let dame = miniplayer_colours(&app.palette, dark);
    let strength = if dark { 1.0 } else { LIGHT_STRENGTH };

    match mode {
        PlayerBarVis::Off => false,
        PlayerBarVis::Spectrum => {
            if !sounding && app.winamp.bar_analyser.settled() {
                return false;
            }
            let samples = if sounding {
                app.winamp
                    .tap
                    .window(vis::WIDE_SAMPLES, app.visualizer_lag())
            } else {
                Vec::new()
            };
            let levels = app.winamp.bar_analyser.step(&samples, now);
            let peaks = app.winamp.bar_analyser.peaks();
            spectrum(painter, rect, &levels, &peaks, &dame, strength);
            sounding || !app.winamp.bar_analyser.settled()
        }
        PlayerBarVis::Vellum | PlayerBarVis::Occultation | PlayerBarVis::LongExposure => {
            let fading = ui.ctx().data(|data| {
                data.get_temp::<Exposure>(egui::Id::unique(MINIPLAYER_EXPOSURE_ID))
                    .is_some_and(|state| state.fading())
            });
            if !sounding && app.winamp.bar_analyser.settled() && !fading {
                return false;
            }
            let samples = if sounding {
                app.winamp
                    .tap
                    .window(vis::WIDE_SAMPLES, app.visualizer_lag())
            } else {
                Vec::new()
            };
            let levels = app.winamp.bar_analyser.step(&samples, now);
            let peaks = app.winamp.bar_analyser.peaks();
            let fading = exposure(
                ui.ctx(),
                painter,
                rect,
                &levels,
                &peaks,
                &dame,
                strength,
                mode,
                now,
                MINIPLAYER_EXPOSURE_ID,
            );
            sounding || !app.winamp.bar_analyser.settled() || fading
        }
        PlayerBarVis::Waveform => {
            if !sounding {
                return false;
            }
            let count = (rect.width() / 4.0).clamp(48.0, 200.0) as usize;
            let samples = app
                .winamp
                .tap
                .window(count * vis::SCOPE_STEP, app.visualizer_lag());
            waveform(
                painter,
                rect,
                &vis::scope_line(&samples, count),
                &dame,
                strength,
            );
            true
        }
    }
}

/// The player bar visualizer's colours: the theme's own gradient, or the
/// cover's for a palette without one.
pub(crate) fn visualizer_colours(app: &App, dark: bool) -> Vec<Color32> {
    app.palette.sunset().map_or_else(
        || vis_colours(app.now_playing_palette(), app.palette.accent, dark),
        |stops| stops.map(|color| within_brightness(color, dark)).to_vec(),
    )
}

/// Draws the chosen spectrum or waveform of the song playing on this
/// computer across `rect`, in the active theme’s colours. It reads the
/// same post-equalizer, pre-volume sound as the mini player's visualizer,
/// so the volume never moves it. Returns whether it is still moving.
fn visualizer(app: &mut App, ui: &egui::Ui, rect: Rect, now: Option<&NowPlaying>) -> bool {
    use crate::settings::PlayerBarVis;
    use crate::vis;
    let mode = app.settings.player_bar_vis;
    let sounding = app.visualizer_sounding(now);
    let dark = ui.visuals().dark_mode;
    let colours = visualizer_colours(app, dark);
    // Over a light bar the same colour paints more strongly, or white
    // would wash it out.
    let strength = if dark { 1.0 } else { LIGHT_STRENGTH };
    let painter = ui.painter().with_clip_rect(rect);
    match mode {
        PlayerBarVis::Off => false,
        PlayerBarVis::Spectrum => {
            if !sounding && app.player_bar_analyser.settled() {
                return false;
            }
            let samples = if sounding {
                app.winamp
                    .tap
                    .window(vis::WIDE_SAMPLES, app.visualizer_lag())
            } else {
                Vec::new()
            };
            let levels = app
                .player_bar_analyser
                .step(&samples, std::time::Instant::now());
            let peaks = app.player_bar_analyser.peaks();
            spectrum(&painter, rect, &levels, &peaks, &colours, strength);
            sounding || !app.player_bar_analyser.settled()
        }
        PlayerBarVis::Vellum | PlayerBarVis::Occultation | PlayerBarVis::LongExposure => {
            let fading = ui.ctx().data(|data| {
                data.get_temp::<Exposure>(egui::Id::unique(EXPOSURE_ID))
                    .is_some_and(|state| state.fading())
            });
            if !sounding && app.player_bar_analyser.settled() && !fading {
                return false;
            }
            // The same smoothed, clock-timed spectrum the bars ride, so these
            // fall at Winamp's rate at any frame rate instead of jittering.
            let samples = if sounding {
                app.winamp
                    .tap
                    .window(vis::WIDE_SAMPLES, app.visualizer_lag())
            } else {
                Vec::new()
            };
            let now = std::time::Instant::now();
            let levels = app.player_bar_analyser.step(&samples, now);
            let peaks = app.player_bar_analyser.peaks();
            // Kept to the same brightness band as the spectrum's, so the
            // words over it stay readable.
            let dame =
                dame_gradient(&app.palette, dark).map(|colour| within_brightness(colour, dark));
            let fading = exposure(
                ui.ctx(),
                &painter,
                rect,
                &levels,
                &peaks,
                &dame,
                strength,
                mode,
                now,
                EXPOSURE_ID,
            );
            sounding || !app.player_bar_analyser.settled() || fading
        }
        PlayerBarVis::Waveform => {
            if !sounding {
                return false;
            }
            // Winamp's scope with a column every eight points or so.
            let count = (rect.width() / 8.0).clamp(75.0, 320.0) as usize;
            let samples = app
                .winamp
                .tap
                .window(count * vis::SCOPE_STEP, app.visualizer_lag());
            waveform(
                &painter,
                rect,
                &vis::scope_line(&samples, count),
                &colours,
                strength,
            );
            true
        }
    }
}

/// The visualizer's colours, swept across from the bass to the treble. With
/// colour from album art they are the cover's own: its hues in the cover's
/// order, then its grey, drawn as a plain grey even when it is a near-black
/// with a cast, so the bass and its pulse carry a hue whenever the cover has
/// one. Otherwise they are the theme's accent for the bass, and the same
/// turned a sixth of the way round the colour wheel for the treble. Each hue
/// is made vivid, then all are kept to a band of
/// brightness, so the words the bars pass behind always stand out: no lighter
/// than [`DARK_CEILING`] under the dark theme's white text, no darker than
/// [`LIGHT_FLOOR`] under the light theme's dark text.
fn vis_colours(art: Option<&[[u8; 3]]>, accent: Color32, dark: bool) -> Vec<Color32> {
    use crate::images::has_hue;
    use egui::ecolor::Hsva;
    let keep = |mut colour: Hsva, vivid: bool| {
        colour.s = if vivid { colour.s.max(0.55) } else { 0.0 };
        colour.v = 1.0;
        colour.a = 1.0;
        within_brightness(Color32::from(colour), dark)
    };
    if let Some(art) = art.filter(|art| !art.is_empty()) {
        let colours = |vivid: bool| {
            art.iter()
                .filter(move |&&rgb| has_hue(rgb) == vivid)
                .map(move |&rgb| keep(Hsva::from_srgb(rgb), vivid))
        };
        return colours(true).chain(colours(false)).collect();
    }
    let low = Hsva::from(accent);
    let mut high = low;
    high.h = (high.h + 1.0 / 6.0).fract();
    vec![keep(low, true), keep(high, true)]
}

/// The colour `at` the given fraction of the way along `colours`, from the
/// first at 0 to the last at 1.
pub(crate) fn swept(colours: &[Color32], at: f32) -> Color32 {
    let Some(last) = colours.len().checked_sub(1) else {
        return Color32::TRANSPARENT;
    };
    if last == 0 {
        return colours[0];
    }
    let place = at.clamp(0.0, 1.0) * last as f32;
    let index = (place as usize).min(last - 1);
    colours[index].lerp_to_gamma(colours[index + 1], place - index as f32)
}

/// The most luminance a visualizer colour has under the dark theme, and the
/// band it is kept in under the light theme, as relative luminance from 0
/// to 1. On white the colour must be dark enough to show at all yet light
/// enough that dark words stay clear over it.
const DARK_CEILING: f32 = 0.35;
const LIGHT_FLOOR: f32 = 0.2;
const LIGHT_CEILING: f32 = 0.4;

/// `colour` with its hue kept and its brightness moved into the band the
/// theme's text reads against: darkened towards black when too light,
/// lightened towards white when too dark.
fn within_brightness(colour: Color32, dark: bool) -> Color32 {
    let linear = egui::Rgba::from(colour);
    let luminance = 0.2126 * linear.r() + 0.7152 * linear.g() + 0.0722 * linear.b();
    let ceiling = if dark { DARK_CEILING } else { LIGHT_CEILING };
    let adjusted = if luminance > ceiling {
        linear * (ceiling / luminance)
    } else if !dark && luminance < LIGHT_FLOOR {
        let toward_white = (LIGHT_FLOOR - luminance) / (1.0 - luminance).max(f32::EPSILON);
        egui::Rgba::from_rgb(
            linear.r() + (1.0 - linear.r()) * toward_white,
            linear.g() + (1.0 - linear.g()) * toward_white,
            linear.b() + (1.0 - linear.b()) * toward_white,
        )
    } else {
        linear
    };
    Color32::from(egui::Rgba::from_rgb(
        adjusted.r(),
        adjusted.g(),
        adjusted.b(),
    ))
}

/// Adds a rectangle shaded from `top` to `bottom`.
fn shaded(mesh: &mut egui::Mesh, rect: Rect, top: Color32, bottom: Color32) {
    let base = mesh.vertices.len() as u32;
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(base, base + 1, base + 2);
    mesh.add_triangle(base, base + 2, base + 3);
}

/// Bars rising from the foot of the player bar, swept across the
/// visualizer's colours from the bass to the treble, with a soft glow, a
/// peak cap hanging above each, and the whole foot of the bar breathing with
/// the bass.
fn spectrum(
    painter: &egui::Painter,
    rect: Rect,
    levels: &[f32],
    peaks: &[f32],
    colours: &[Color32],
    strength: f32,
) {
    let bands = levels.len() as f32;
    let width = (rect.width() - SPECTRUM_GAP * (bands - 1.0)) / bands;
    // A full band reaches the top, with room above for its cap.
    let reach = rect.height() - PEAK_GAP - PEAK_HEIGHT - 1.0;
    let mut mesh = egui::Mesh::default();

    // The bass pulse: a glow along the foot, as strong as the low bands.
    let bass = levels.iter().take(levels.len() / 8).copied().sum::<f32>()
        / (levels.len() / 8).max(1) as f32;
    let pulse = Rect::from_min_max(pos2(rect.left(), rect.center().y), rect.right_bottom());
    shaded(
        &mut mesh,
        pulse,
        Color32::TRANSPARENT,
        swept(colours, 0.0).gamma_multiply(PULSE_ALPHA * strength * bass * bass),
    );

    for (index, (level, peak)) in levels.iter().zip(peaks).enumerate() {
        let left = rect.left() + index as f32 * (width + SPECTRUM_GAP);
        let colour = swept(colours, index as f32 / (bands - 1.0));
        let height = level * reach;
        if height >= 1.0 {
            let bar = Rect::from_min_max(
                pos2(left, rect.bottom() - height),
                pos2(left + width, rect.bottom()),
            );
            // The glow: the bar again, wider and fainter.
            shaded(
                &mut mesh,
                bar.expand2(vec2(SPECTRUM_GAP, 3.0)),
                colour.gamma_multiply(GLOW_ALPHA * strength * 0.3),
                colour.gamma_multiply(GLOW_ALPHA * strength),
            );
            let (foot, top) = (SPECTRUM_ALPHA.0 * strength, SPECTRUM_ALPHA.1 * strength);
            shaded(
                &mut mesh,
                bar,
                colour.gamma_multiply(foot + (top - foot) * level),
                colour.gamma_multiply(foot),
            );
        }
        let cap = peak * reach;
        if cap >= 2.0 {
            let y = rect.bottom() - cap - PEAK_GAP;
            shaded(
                &mut mesh,
                Rect::from_min_max(pos2(left, y - PEAK_HEIGHT), pos2(left + width, y)),
                colour.gamma_multiply(PEAK_ALPHA),
                colour.gamma_multiply(PEAK_ALPHA),
            );
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// The wave as a neon line in layers of glow, swept across the visualizer's
/// colours from the bass to the treble, over a faint shading down to the
/// midline and a dim mirrored echo.
fn waveform(
    painter: &egui::Painter,
    rect: Rect,
    trace: &[f32],
    colours: &[Color32],
    strength: f32,
) {
    if trace.len() < 2 {
        return;
    }
    let reach = rect.height() * 0.46;
    let step = rect.width() / (trace.len() - 1) as f32;
    let midline = rect.center().y;
    let point =
        |index: usize, value: f32| pos2(rect.left() + index as f32 * step, midline - value * reach);
    let colour_at = |index: usize| swept(colours, index as f32 / (trace.len() - 1) as f32);

    // The shading between the wave and the midline.
    let mut mesh = egui::Mesh::default();
    for index in 0..trace.len() - 1 {
        let colour = colour_at(index).gamma_multiply(WAVE_FILL_ALPHA * strength);
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(point(index, trace[index]), colour);
        mesh.colored_vertex(point(index + 1, trace[index + 1]), colour);
        mesh.colored_vertex(pos2(point(index + 1, 0.0).x, midline), Color32::TRANSPARENT);
        mesh.colored_vertex(pos2(point(index, 0.0).x, midline), Color32::TRANSPARENT);
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base, base + 2, base + 3);
    }
    painter.add(egui::Shape::mesh(mesh));

    // Short runs of line, so the colour can sweep along the wave.
    let run = 8;
    let stroke = |mirror: f32, width: f32, alpha: f32| {
        let mut start = 0;
        while start < trace.len() - 1 {
            let end = (start + run).min(trace.len() - 1);
            let points = (start..=end)
                .map(|index| point(index, trace[index] * mirror))
                .collect();
            let colour = colour_at((start + end) / 2).gamma_multiply(alpha);
            painter.add(egui::Shape::line(points, egui::Stroke::new(width, colour)));
            start = end;
        }
    };
    stroke(-0.6, 1.0, WAVE_ECHO_ALPHA);
    for (width, alpha) in WAVE_LAYERS {
        stroke(1.0, width, alpha);
    }
}

/// How many earlier contours Long Exposure keeps, and how often it takes one.
const TRAILS: usize = 9;
/// Every third of Winamp's sixtieth-of-a-second steps, whatever the frame rate.
const TRAIL_EVERY: std::time::Duration = crate::vis::STEP.saturating_mul(3);

const EXPOSURE_ID: &str = "player-bar-exposure";
/// How long a band's afterglow takes to fade to a third, in seconds.
const AFTERGLOW_SECONDS: f32 = 0.55;
const AFTERGLOW_ALPHA: f32 = 0.16;
/// A flash on each bass hit: how long it takes to fade to a third, how much
/// brighter it makes everything at its height, and the least time between
/// two, which keeps it under three flashes a second.
const FLASH_SECONDS: f32 = 0.14;
const FLASH_GAIN: f32 = 0.55;
const FLASH_REST: f32 = 0.35;

/// What these modes remember across frames: Long Exposure's earlier
/// contours, oldest first, each band's fading afterglow, and the bass flash.
#[derive(Clone, Default)]
struct Exposure {
    contours: std::collections::VecDeque<Vec<f32>>,
    taken: Option<std::time::Instant>,
    afterglow: Vec<f32>,
    bass_average: f32,
    flash: f32,
    /// How long until the next flash may fire.
    rest: f32,
    last: Option<std::time::Instant>,
}

impl Exposure {
    /// Moves the afterglow and flash on to `now`, both timed by the clock.
    /// A flash fires when the bass jumps well above its recent average.
    fn step(&mut self, levels: &[f32], bass: f32, now: std::time::Instant, flashes: bool) {
        let elapsed = self.last.map_or(0.0, |last| {
            now.saturating_duration_since(last).as_secs_f32().min(0.25)
        });
        self.last = Some(now);
        let fade = (-elapsed / AFTERGLOW_SECONDS).exp();
        self.afterglow.resize(levels.len(), 0.0);
        for (glow, level) in self.afterglow.iter_mut().zip(levels) {
            *glow = (*glow * fade).max(*level);
            if *glow < 0.01 {
                *glow = 0.0;
            }
        }
        self.flash *= (-elapsed / FLASH_SECONDS).exp();
        if self.flash < 0.01 {
            self.flash = 0.0;
        }
        self.rest -= elapsed;
        if flashes && bass > self.bass_average * 1.3 + 0.08 && self.rest <= 0.0 {
            self.flash = 1.0;
            self.rest = FLASH_REST;
        }
        self.bass_average += (bass - self.bass_average) * (1.0 - (-elapsed / 0.4).exp());
    }

    fn fading(&self) -> bool {
        self.flash > 0.0 || self.afterglow.iter().any(|glow| *glow > 0.0)
    }

    /// Takes Long Exposure's next contour when one is due, on a steady
    /// beat rather than whenever a frame happens to land past it, and
    /// returns how far, from 0 to 1, the clock has gone towards the next.
    fn trail(&mut self, level: &[f32], now: std::time::Instant) -> f32 {
        let since = |taken: std::time::Instant| now.saturating_duration_since(taken);
        if self.taken.is_none_or(|taken| since(taken) >= TRAIL_EVERY) {
            self.contours.push_back(level.to_vec());
            if self.contours.len() > TRAILS {
                self.contours.pop_front();
            }
            // Keep the beat unless the clock has fallen a whole step behind.
            self.taken = Some(match self.taken {
                Some(taken) if since(taken) < TRAIL_EVERY * 2 => taken + TRAIL_EVERY,
                _ => now,
            });
        }
        self.taken.map_or(0.0, |taken| {
            (since(taken).as_secs_f32() / TRAIL_EVERY.as_secs_f32()).min(1.0)
        })
    }
}

/// How fresh a Long Exposure trace is, from 1 as it is taken to 0 as it
/// leaves: `age` counts from the oldest kept, `progress` is how far the
/// clock has gone towards the next capture. Every trace slides on each
/// frame, so the trails rise continuously instead of in capture steps.
fn trace_freshness(age: usize, progress: f32) -> f32 {
    ((age + 1) as f32 - progress) / TRAILS as f32
}

/// Winamp's bands as `points` heights from 0 to 1 across the bar. Each
/// band keeps its own height, as Winamp drew it: nothing blurred, lifted or
/// tapered. Between neighbouring bands the line eases from one to the next.
pub(crate) fn contour(levels: &[f32], points: usize) -> Vec<f32> {
    let last = levels.len().saturating_sub(1);
    (0..points)
        .map(|point| {
            let place = point as f32 / (points - 1) as f32 * last as f32;
            let index = (place as usize).min(last.saturating_sub(1));
            let t = place - index as f32;
            let t = t * t * (3.0 - 2.0 * t);
            levels[index] + (levels[(index + 1).min(last)] - levels[index]) * t
        })
        .collect()
}

/// The gradient read as a mirrored loop, so shifted sweeps never jump a hue.
fn looped(colours: &[Color32], at: f32) -> Color32 {
    let t = at.rem_euclid(2.0);
    swept(colours, if t > 1.0 { 2.0 - t } else { t })
}

/// A band of colour from the contour down to `floor`, faded to `bottom` alpha.
fn wash(
    mesh: &mut egui::Mesh,
    tops: &[egui::Pos2],
    floor: f32,
    colour: impl Fn(usize) -> Color32,
    top: f32,
    bottom: f32,
) {
    for (index, point) in tops.iter().enumerate() {
        let base = mesh.vertices.len() as u32;
        let c = colour(index);
        mesh.colored_vertex(*point, c.gamma_multiply(top.min(1.0)));
        mesh.colored_vertex(pos2(point.x, floor), c.gamma_multiply(bottom.min(1.0)));
        if index > 0 {
            mesh.add_triangle(base - 2, base, base - 1);
            mesh.add_triangle(base - 1, base, base + 1);
        }
    }
}

/// A soft halo along the contour, bright at its middle and fading out
/// `width` above and below. Crisp lines go through [`crisp`].
fn glow(
    mesh: &mut egui::Mesh,
    points: &[egui::Pos2],
    width: f32,
    colour: impl Fn(usize) -> Color32,
    alpha: f32,
) {
    for (index, point) in points.iter().enumerate() {
        let base = mesh.vertices.len() as u32;
        let c = colour(index).gamma_multiply(alpha.min(1.0));
        mesh.colored_vertex(*point - vec2(0.0, width), Color32::TRANSPARENT);
        mesh.colored_vertex(*point, c);
        mesh.colored_vertex(*point + vec2(0.0, width), Color32::TRANSPARENT);
        if index > 0 {
            for strip in 0..2 {
                let (a, b) = (base - 3 + strip, base + strip);
                mesh.add_triangle(a, b, a + 1);
                mesh.add_triangle(a + 1, b, b + 1);
            }
        }
    }
}

/// A crisp line along the contour, anti-aliased by egui as the waveform's
/// are, its colour swept along it. Whatever the mesh holds so far is drawn
/// first, so the line lies over its own wash.
fn crisp(
    shapes: &mut Vec<egui::Shape>,
    mesh: &mut egui::Mesh,
    points: Vec<egui::Pos2>,
    width: f32,
    colour: impl Fn(usize) -> Color32,
    alpha: f32,
) {
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return;
    };
    if !mesh.is_empty() {
        shapes.push(egui::Shape::mesh(std::mem::take(mesh)));
    }
    let (left, span, end) = (first.x, (last.x - first.x).max(1.0), points.len() - 1);
    let colours: Vec<Color32> = (0..=end)
        .map(|index| colour(index).gamma_multiply(alpha.min(1.0)))
        .collect();
    let stroke = egui::epaint::PathStroke::new_uv(width, move |_, at| {
        let place = ((at.x - left) / span * end as f32).round();
        colours[(place.max(0.0) as usize).min(end)]
    });
    shapes.push(egui::epaint::PathShape::line(points, stroke).into());
}

/// The spectrum as light: Vellum stacks three translucent washes in shifted
/// hues, Occultation lights one crest over a dark body with the peaks
/// riding above, and Long Exposure leaves fading, rising traces of the last
/// moments behind the present one. Behind each, the loudest of the last
/// moments fades out as an afterglow, and a bass hit flashes everything
/// brighter for an instant. Fills and halos are meshes, lines are egui's
/// anti-aliased strokes. Returns
/// whether the afterglow or a flash is still fading.
#[allow(clippy::too_many_arguments)]
fn exposure(
    ctx: &egui::Context,
    painter: &egui::Painter,
    rect: Rect,
    levels: &[f32],
    peaks: &[f32],
    colours: &[Color32],
    strength: f32,
    mode: crate::settings::PlayerBarVis,
    now: std::time::Instant,
    exposure_id: &'static str,
) -> bool {
    use crate::settings::PlayerBarVis;
    let points = (rect.width() / 4.0).clamp(64.0, 400.0) as usize;
    // As the spectrum's: a full band reaches the top, with room for its cap.
    let reach = rect.height() - PEAK_GAP - PEAK_HEIGHT - 1.0;
    let x_at = |index: usize| rect.left() + rect.width() * index as f32 / (points - 1) as f32;
    let place = |heights: &[f32], lift: f32, scale: f32| -> Vec<egui::Pos2> {
        heights
            .iter()
            .enumerate()
            .map(|(i, h)| pos2(x_at(i), rect.bottom() - lift - h * reach * scale))
            .collect()
    };
    let across = |index: usize| index as f32 / (points - 1) as f32;
    let level = contour(levels, points);
    let bass = levels.iter().take(levels.len() / 8).sum::<f32>() / (levels.len() / 8).max(1) as f32;
    let flashes = !crate::motion::reduced(ctx);
    let (trails, progress, afterglow, flash, fading) = ctx.data_mut(|data| {
        let state = data.get_temp_mut_or_default::<Exposure>(egui::Id::unique(exposure_id));
        state.step(levels, bass, now, flashes);
        let progress = if mode == PlayerBarVis::LongExposure {
            state.trail(&level, now)
        } else {
            0.0
        };
        (
            state.contours.clone(),
            progress,
            state.afterglow.clone(),
            state.flash,
            state.fading(),
        )
    });
    let mut mesh = egui::Mesh::default();
    let mut shapes = Vec::new();
    // The afterglow, a hue along, behind everything.
    let ghost = place(&contour(&afterglow, points), 0.0, 1.0);
    let ghost_colour = |i: usize| looped(colours, across(i) + 0.35);
    wash(
        &mut mesh,
        &ghost,
        rect.bottom(),
        ghost_colour,
        AFTERGLOW_ALPHA * strength,
        0.0,
    );
    crisp(
        &mut shapes,
        &mut mesh,
        ghost,
        1.0,
        ghost_colour,
        2.0 * AFTERGLOW_ALPHA * strength,
    );
    // A bass hit: a bloom along the foot, and everything a little brighter.
    if flash > 0.0 {
        shaded(
            &mut mesh,
            Rect::from_min_max(pos2(rect.left(), rect.center().y), rect.right_bottom()),
            Color32::TRANSPARENT,
            swept(colours, 0.0).gamma_multiply(PULSE_ALPHA * strength * flash),
        );
    }
    let strength = strength * (1.0 + FLASH_GAIN * flash);
    match mode {
        PlayerBarVis::Vellum => {
            let peak = contour(peaks, points);
            // Back to front: the peaks' veil, the body, then a bright inner fold.
            let veils = [
                (&peak, 1.0, 0.5, 0.34, 0.10),
                (&level, 0.92, 0.0, 0.48, 0.16),
                (&level, 0.55, 0.85, 0.42, 0.20),
            ];
            for (heights, scale, shift, top, bottom) in veils {
                let tops = place(heights, 0.0, scale);
                let colour = |i: usize| looped(colours, across(i) + shift);
                wash(
                    &mut mesh,
                    &tops,
                    rect.bottom(),
                    colour,
                    top * strength,
                    bottom * strength,
                );
                crisp(&mut shapes, &mut mesh, tops, 1.5, colour, 0.8 * strength);
            }
        }
        PlayerBarVis::Occultation => {
            let tops = place(&level, 0.0, 1.0);
            let rising: Vec<f32> = level.iter().map(|h| (0.55 + h * 0.9).min(1.0)).collect();
            let colour = |i: usize| swept(colours, across(i));
            // The body, dense at the rim and darkening into the foot.
            wash(
                &mut mesh,
                &tops,
                rect.bottom(),
                colour,
                0.55 * strength,
                0.06 * strength,
            );
            // The lit crest: a wide halo, then a hot core, both swelling with the bass.
            glow(
                &mut mesh,
                &tops,
                10.0 + bass * 10.0,
                colour,
                0.32 * strength,
            );
            crisp(
                &mut shapes,
                &mut mesh,
                tops,
                2.0,
                |i| colour(i).lerp_to_gamma(Color32::WHITE, rising[i] * 0.35 + flash * 0.25),
                strength,
            );
            // The peaks hang above as a thin second horizon.
            let peak = place(&contour(peaks, points), PEAK_GAP, 1.0);
            crisp(
                &mut shapes,
                &mut mesh,
                peak,
                1.2,
                |i| looped(colours, across(i) + 0.5),
                0.75 * strength,
            );
        }
        _ => {
            // Oldest first, each drifting up and cooling round the gradient.
            // Ages count from the newest, so a filling history keeps its places.
            let skipped = TRAILS - trails.len();
            for (age, heights) in trails.iter().enumerate() {
                let fresh = trace_freshness(skipped + age, progress);
                let lift = (1.0 - fresh) * rect.height() * 0.22;
                let tops = place(heights, lift, 0.6 + 0.4 * fresh);
                let colour = |i: usize| looped(colours, across(i) + (1.0 - fresh) * 1.2);
                wash(
                    &mut mesh,
                    &tops,
                    rect.bottom(),
                    colour,
                    0.16 * fresh * strength,
                    0.0,
                );
                crisp(
                    &mut shapes,
                    &mut mesh,
                    tops,
                    1.2,
                    colour,
                    (0.15 + 0.5 * fresh * fresh) * strength,
                );
            }
            let tops = place(&level, 0.0, 1.0);
            let colour = |i: usize| swept(colours, across(i));
            wash(
                &mut mesh,
                &tops,
                rect.bottom(),
                colour,
                0.36 * strength,
                0.08 * strength,
            );
            glow(&mut mesh, &tops, 8.0, colour, 0.3 * strength);
            crisp(
                &mut shapes,
                &mut mesh,
                tops,
                2.0,
                |i| colour(i).lerp_to_gamma(Color32::WHITE, flash * 0.3),
                strength,
            );
        }
    }
    if !mesh.is_empty() {
        shapes.push(egui::Shape::mesh(mesh));
    }
    painter.extend(shapes);
    fading
}

/// Ease the final fill's RGB. Untinted custom panels keep their alpha while
/// the colour returns to the panel colour.
fn eased_fill(ctx: &egui::Context, panel: Color32, tint: Option<Color32>) -> Color32 {
    let target = tint.map_or(panel, |tint| super::blend(panel, tint, TINT_STRENGTH));
    // Color32 stores premultiplied RGB, so interpolate unmultiplied channels.
    let [r, g, b, _] = target.to_srgba_unmultiplied();
    // A new pass after sign-out gets new ids without clearing other animations.
    let pass = ctx.cumulative_pass_nr();
    let session = ctx.data_mut(|data| {
        *data.get_temp_mut_or_insert_with(egui::Id::unique(TINT_SESSION_ID), || pass)
    });
    let channel = |axis: &'static str, value: u8| {
        ctx.animate_value_with_time(
            egui::Id::unique(("player-bar-tint", session, axis)),
            f32::from(value),
            crate::motion::seconds(ctx, TINT_FADE_SECONDS),
        )
        .round() as u8
    };
    let eased = [channel("r", r), channel("g", g), channel("b", b)];
    if eased == [r, g, b] {
        target
    } else {
        Color32::from_rgba_unmultiplied(eased[0], eased[1], eased[2], target.a())
    }
}

fn now_playing_block(app: &mut App, ui: &mut egui::Ui, region: Rect, now: Option<&NowPlaying>) {
    let palette = app.palette;
    let cy = region.center().y;
    let cover_rect = Rect::from_min_size(pos2(region.left() + 4.0, cy - 28.0), Vec2::splat(56.0));

    let Some(now) = now else {
        super::widgets::paint_cover(ui, &palette, None, cover_rect, 6.0, Icon::Music, None);
        let text_left = cover_rect.right() + 12.0;
        let text_rect = Rect::from_min_size(
            pos2(text_left, cy - 17.0),
            vec2((region.right() - text_left - 8.0).max(40.0), 34.0),
        );
        let mut text_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(text_rect)
                .layout(Layout::top_down(Align::Min)),
        );
        text_ui.spacing_mut().item_spacing.y = 2.0;
        theme::text(
            &mut text_ui,
            gettext(app.locale, "Nothing playing"),
            theme::medium(14.0),
            palette.secondary,
        );
        theme::text(
            &mut text_ui,
            gettext(app.locale, "Pick a song, album, or playlist"),
            theme::regular(12.0),
            palette.dim,
        );
        return;
    };

    super::widgets::playing_cover(
        ui,
        &palette,
        app.backend.art(),
        "player-bar",
        app.small_art(now, cover_rect.width()),
        cover_rect,
        6.0,
    );
    let song = app.now_playing_item();
    let drag_sense = if song.is_some() {
        Sense::click_and_drag()
    } else {
        Sense::click()
    };
    let cover_response = ui
        .interact(
            cover_rect,
            egui::Id::unique("now-playing-cover"),
            drag_sense,
        )
        .on_hover_cursor(if song.is_some() {
            egui::CursorIcon::Grab
        } else {
            egui::CursorIcon::Default
        });
    // Hovering the cover offers to dock the art large at the sidebar's
    // bottom, the way Spotify expands it. (#92)
    let art_available = now.art_url.is_some() || now.art_small.is_some();
    let expand_rect = Rect::from_center_size(
        pos2(cover_rect.right() - 10.0, cover_rect.top() + 10.0),
        Vec2::splat(18.0),
    );
    let offer_expand = art_available && !app.settings.art_expanded && app.settings.sidebar_visible;
    let over_expand = offer_expand && ui.rect_contains_pointer(expand_rect);
    if cover_response.clicked() && !over_expand {
        if let Some(id) = &now.album_id {
            app.actions.push(Action::Open(Page::Album(id.clone())));
        } else if let Some(id) = &now.show_id {
            app.actions.push(Action::Open(Page::Show(id.clone())));
        }
    }
    if offer_expand && (cover_response.hovered() || over_expand) {
        let expand = ui.interact(
            expand_rect,
            egui::Id::unique("now-playing-art-expand"),
            Sense::click(),
        );
        ui.painter()
            .circle_filled(expand_rect.center(), 9.0, palette.panel.gamma_multiply(0.9));
        Icon::ChevronUp.image(palette.text, 12.0).paint_at(
            ui,
            Rect::from_center_size(expand_rect.center(), Vec2::splat(12.0)),
        );
        if expand.clicked() {
            app.settings.art_expanded = true;
            app.actions.push(Action::SettingsChanged);
        }
    }
    let heart_width = if now.is_episode { 0.0 } else { 42.0 };
    let text_left = cover_rect.right() + 12.0;
    let text_width = (region.right() - text_left - heart_width).max(40.0);
    // What Soloist reports for the song, on a line of its own under the
    // artist, as Spotify's Lossless is. Without it the two lines stay centred.
    let format = app.soloist_stream(&now.uri).map(|stream| {
        let colour = if stream.lossless() {
            palette.accent
        } else {
            palette.secondary
        };
        let detail = stream_detail(app.locale, stream, app.settings.soloist_normalize);
        (stream.label(), colour, detail)
    });
    let format_font = theme::medium(12.0);
    let displayed_text_width: f32 = {
        let title =
            ui.painter()
                .layout_no_wrap(now.title.clone(), theme::medium(14.0), palette.text);
        let subtitle = ui.painter().layout_no_wrap(
            now.subtitle.clone(),
            theme::regular(12.0),
            palette.secondary,
        );
        let format = format.as_ref().map_or(0.0, |(label, colour, _)| {
            ui.painter()
                .layout_no_wrap(label.clone(), format_font.clone(), *colour)
                .size()
                .x
        });
        title
            .size()
            .x
            .max(subtitle.size().x)
            .max(format)
            .min(text_width)
    };
    let text_height = if format.is_some() { 53.0 } else { 36.0 };
    let info_rect = Rect::from_min_size(
        pos2(text_left, cy - text_height / 2.0),
        vec2(text_width, text_height),
    );

    let mut text_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(info_rect)
            .layout(Layout::top_down(Align::Min)),
    );
    text_ui.set_clip_rect(info_rect.intersect(ui.clip_rect()));
    text_ui.spacing_mut().item_spacing.y = 2.0;
    // A title with nowhere to go reads as plain text: only a real
    // destination earns the link's underline.
    let title_response = if now.album_id.is_some() || now.show_id.is_some() {
        theme::link(&mut text_ui, &now.title, theme::medium(14.0), palette.text)
    } else {
        theme::text(&mut text_ui, &now.title, theme::medium(14.0), palette.text)
    }
    .interact(drag_sense);
    if title_response.clicked() {
        if let Some(id) = &now.album_id {
            app.actions.push(Action::Open(Page::Album(id.clone())));
        } else if let Some(id) = &now.show_id {
            app.actions.push(Action::Open(Page::Show(id.clone())));
        }
    }
    let mut responses = vec![cover_response, title_response];
    text_ui.horizontal_top(|ui| {
        if now.artists.is_empty() {
            // An episode: the line under the title is the show's name, a
            // link only when the show's page exists.
            let response = if now.show_id.is_some() {
                theme::link(ui, &now.subtitle, theme::regular(12.0), palette.secondary)
            } else {
                theme::text(ui, &now.subtitle, theme::regular(12.0), palette.secondary)
            }
            .interact(drag_sense);
            if response.clicked()
                && let Some(id) = &now.show_id
            {
                app.actions.push(Action::Open(Page::Show(id.clone())));
            }
            responses.push(response);
        } else {
            ui.spacing_mut().item_spacing.x = 0.0;
            for (index, artist) in now.artists.iter().enumerate() {
                if index > 0 {
                    theme::text(ui, ", ", theme::regular(12.0), palette.secondary);
                }
                let response = if artist.id.is_some() {
                    theme::link(ui, &artist.name, theme::regular(12.0), palette.secondary)
                } else {
                    theme::text(ui, &artist.name, theme::regular(12.0), palette.secondary)
                }
                .interact(drag_sense);
                if response.clicked()
                    && let Some(id) = &artist.id
                {
                    app.actions.push(Action::Open(Page::Artist(id.clone())));
                }
                responses.push(response);
            }
        }
    });
    if let Some((label, colour, detail)) = format {
        // It takes the pointer as the other lines do, so the visualizer
        // behind it is not hovered and keeps its own tooltip away (#1512).
        let response = theme::text(&mut text_ui, label, format_font, colour)
            .interact(drag_sense)
            .on_hover_text(detail);
        responses.push(response);
    }
    if responses
        .iter()
        .any(|response| response.drag_started_by(egui::PointerButton::Primary))
        && let Some(item) = &song
    {
        egui::DragAndDrop::set_payload(
            ui.ctx(),
            DragTrack {
                title: item.name().to_string(),
                image: app.item_image(item, 64),
                items: vec![item.clone()],
                from: None,
                source_playlist: None,
                from_queue: false,
            },
        );
    }

    // The playing thing answers the same right-click menu as a table row,
    // from the cover or the words.
    if let Some(item) = &song {
        let context = app.editable_context_playlist();
        for response in &responses {
            fastframe_ui::Menu::new().show_context(response, |ui| {
                super::widgets::item_menu(ui, app, item, context.as_ref(), None)
            });
        }
    }

    if !now.is_episode {
        let saved = app.is_saved(&now.uri).unwrap_or(false);
        // A liked heart stays green under the pointer, like shuffle.
        let (icon, color, hover, tooltip) = if saved {
            (
                Icon::HeartFilled,
                palette.accent,
                palette.accent_hover,
                gettext(app.locale, "Add to playlist"),
            )
        } else {
            (
                Icon::Heart,
                palette.secondary,
                palette.text,
                gettext(app.locale, "Save to Liked Songs"),
            )
        };
        // Sit the heart just past the actual text, not at the region's far
        // edge, so it stays visually attached to the title.
        let heart_x = (text_left + displayed_text_width + 21.0).min(region.right() - 21.0);
        let heart_rect = Rect::from_center_size(pos2(heart_x, cy), Vec2::splat(30.0));
        let mut heart_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(heart_rect)
                .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
        );
        let response = theme::icon_button(&mut heart_ui, icon, 17.0, color, hover, &tooltip);
        let popup_id = egui::Id::unique(LIKED_POPUP_ID);
        let query_id = popup_id.with("query");
        let checks_id = popup_id.with("checks");
        // What the menu holds while open, dropped once it closes.
        let forget = |ui: &mut egui::Ui| {
            ui.data_mut(|data| {
                data.remove::<String>(query_id);
                data.remove::<PlaylistChecks>(checks_id);
            });
        };
        // A liked song's heart opens a checklist of Liked Songs and the
        // playlists, as Spotify's phone app does: checks change nothing
        // until Done, and a click outside drops them. The first click on a
        // song not yet liked still likes it at once (#792).
        match song.as_ref().filter(|_| saved) {
            None => {
                egui::Popup::close_id(ui.ctx(), popup_id);
                forget(ui);
                if response.clicked() {
                    app.actions.push(Action::ToggleSaved(now.uri.clone()));
                }
            }
            Some(item) => {
                let shown = fastframe_ui::Menu::new()
                    .id(popup_id)
                    .close_on_click_outside(true)
                    .show(&response, |menu| {
                        let ui = menu.ui();
                        let stored = ui.data(|data| data.get_temp::<String>(query_id));
                        let fresh = stored.is_none();
                        let mut query = stored.unwrap_or_default();
                        let mut checks = ui
                            .data(|data| data.get_temp::<PlaylistChecks>(checks_id))
                            .filter(|checks| checks.uri == item.uri())
                            .unwrap_or_else(|| {
                                let checks = PlaylistChecks::new(app, item);
                                if checks.has_unread() {
                                    app.actions
                                        .push(Action::FindInPlaylists(checks.uri.clone()));
                                }
                                checks
                            });
                        checks.learn(app);
                        let before = app.actions.len();
                        let field = super::widgets::playlist_picker(
                            ui,
                            app,
                            std::slice::from_ref(item),
                            &mut query,
                            Some(&mut checks),
                        );
                        if fresh {
                            field.request_focus();
                        }
                        super::widgets::picker_separator(ui, &palette);
                        let done = ui
                            .with_layout(Layout::right_to_left(Align::Center), |ui| {
                                theme::pill_button(ui, &palette, &gettext(app.locale, "Done"), true)
                            })
                            .inner
                            .clicked();
                        if done {
                            if !checks.liked {
                                app.actions.push(Action::ToggleSaved(now.uri.clone()));
                            }
                            let changes = checks.changes(app, item);
                            app.actions.extend(changes);
                        }
                        ui.data_mut(|data| {
                            data.insert_temp(query_id, query);
                            data.insert_temp(checks_id, checks);
                        });
                        // Done or New playlist closes it.
                        if done || app.actions.len() > before {
                            menu.close();
                        }
                    });
                if shown.is_none() {
                    forget(ui);
                }
            }
        }
    }
}

/// The transport's button widths: icon buttons occupy icon size + 12; the
/// disc is 36.
const TRANSPORT_WIDTHS: [f32; 5] = [29.0, 30.0, 36.0, 30.0, 29.0];
const TRANSPORT_GAP: f32 = 10.0;

/// The transport's buttons from Shuffle to Repeat, centred in the bar.
fn transport_width() -> f32 {
    TRANSPORT_WIDTHS.iter().sum::<f32>() + TRANSPORT_GAP * 4.0
}

/// The id of the transport's `name` button, drawn in its cell without the
/// child Ui it once had: the id the child took from `ui` stays taken, so
/// the bar's later widgets keep theirs.
fn transport_id(ui: &mut egui::Ui, name: &'static str) -> egui::Id {
    ui.skip_ahead_auto_ids(1);
    ui.scope_id().with(("transport", name))
}

/// Whether the transport draws its loading spinner in place of play/pause.
/// It spins from a press of Play or a song pick until Spotify reacts. A play
/// held for a connecting engine keeps the pause control instead: the wait may
/// be long, and Pause is what cancels it (#1324).
pub(crate) fn transport_shows_spinner(app: &App, now: Option<&NowPlaying>) -> bool {
    let playing = now.is_some_and(|now| now.playing);
    let loading = now.is_some_and(|now| now.loading);
    (loading || app.any_play_pending()) && !(playing && app.play_held())
}

fn transport(app: &mut App, ui: &mut egui::Ui, now: Option<&NowPlaying>, region: Rect) {
    let palette = app.palette;
    // Everything here is placed with explicit rects: egui's implicit rows
    // centre each widget in the row height known when it is added, which
    // left earlier icons riding high next to the play disc.
    //
    // The buttons row (36) and the progress row (~15, after a 6px gap) form
    // one cluster, centred as a group in the 88px bar: the buttons sit 8px
    // above the bar's midline and the progress row 23px below it. Measured
    // on screen this puts equal breathing room above and beneath the
    // cluster.
    let cy = region.center().y - 8.0;
    let enabled = now.is_some_and(|now| now.can_control) || app.is_connected();
    let playing = now.is_some_and(|now| now.playing);
    let shuffle = now.map_or_else(|| app.playing_context_shuffle(), |now| now.shuffle);
    let repeat = now.map(|now| now.repeat).unwrap_or_default();
    let dim = if enabled {
        palette.secondary
    } else {
        palette.dim
    };

    let widths = TRANSPORT_WIDTHS;
    let mut x = region.center().x - transport_width() / 2.0;
    let mut slot = |width: f32| {
        let rect = Rect::from_center_size(pos2(x + width / 2.0, cy), vec2(width, 36.0));
        x += width + TRANSPORT_GAP;
        rect
    };
    let centered = |ui: &mut egui::Ui, rect: Rect| {
        ui.new_child(
            UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
        )
    };
    let hidden = ui.opacity() == 0.0;

    let shuffle_color = if shuffle { palette.accent } else { dim };
    let id = transport_id(ui, "shuffle");
    let shuffle_button = theme::icon_button_in_cell(
        ui,
        id,
        slot(widths[0]),
        Icon::Shuffle,
        17.0,
        shuffle_color,
        if shuffle {
            palette.accent_hover
        } else {
            palette.text
        },
        hidden,
        &gettext(app.locale, "Shuffle"),
    );
    shuffle_button.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::CheckBox,
            ui.is_enabled(),
            shuffle,
            gettext(app.locale, "Shuffle"),
        )
    });
    if shuffle_button.clicked() {
        app.actions.push(Action::ToggleShuffle);
    }

    let id = transport_id(ui, "previous");
    if theme::icon_button_in_cell(
        ui,
        id,
        slot(widths[1]),
        Icon::SkipBackFilled,
        18.0,
        dim,
        palette.text,
        hidden,
        &gettext(app.locale, "Previous"),
    )
    .clicked()
    {
        app.actions.push(Action::Previous);
    }

    let disc = slot(widths[2]);
    if transport_shows_spinner(app, now) {
        let mut cell = centered(ui, disc);
        theme::circle_spinner(
            &mut cell,
            36.0,
            &palette,
            true,
            &gettext(app.locale, "Loading…"),
        );
    } else {
        let icon = if playing {
            Icon::PauseFilled
        } else {
            Icon::PlayFilled
        };
        let id = transport_id(ui, "play");
        if theme::circle_button_in_cell(
            ui,
            id,
            disc,
            icon,
            36.0,
            &palette,
            true,
            &if playing {
                gettext(app.locale, "Pause")
            } else {
                gettext(app.locale, "Play")
            },
        )
        .clicked()
        {
            app.actions.push(Action::TogglePlay);
        }
    }

    let id = transport_id(ui, "next");
    if theme::icon_button_in_cell(
        ui,
        id,
        slot(widths[3]),
        Icon::SkipForwardFilled,
        18.0,
        dim,
        palette.text,
        hidden,
        &gettext(app.locale, "Next"),
    )
    .clicked()
    {
        app.actions.push(Action::Next);
    }

    let (repeat_icon, repeat_color, tooltip) = match repeat {
        RepeatMode::Off => (Icon::Repeat, dim, gettext(app.locale, "Repeat")),
        RepeatMode::Context => (
            Icon::Repeat,
            palette.accent,
            gettext(app.locale, "Repeat one"),
        ),
        RepeatMode::Track => (
            Icon::Repeat1,
            palette.accent,
            gettext(app.locale, "Repeat off"),
        ),
    };
    let id = transport_id(ui, "repeat");
    if theme::icon_button_in_cell(
        ui,
        id,
        slot(widths[4]),
        repeat_icon,
        17.0,
        repeat_color,
        if repeat == RepeatMode::Off {
            palette.text
        } else {
            palette.accent_hover
        },
        hidden,
        &tooltip,
    )
    .clicked()
    {
        app.actions.push(Action::CycleRepeat);
    }

    // Progress row, just below the buttons (disc bottom + 6px gap + half of
    // the time text's line height).
    let row_cy = cy + 31.0;
    let slider_width = (region.width() - 120.0).clamp(120.0, 620.0);
    let (position, duration) = now
        .map(|now| (now.position_ms, now.duration_ms))
        .unwrap_or((0, 0));
    let shown_position = match app.seek_preview {
        Some(fraction) => (fraction * duration as f32) as u32,
        None => position,
    };
    let time_color = if now.is_some() {
        palette.secondary
    } else {
        palette.dim
    };
    let slider_left = region.center().x - slider_width / 2.0;
    ui.painter().text(
        pos2(slider_left - 8.0, row_cy),
        egui::Align2::RIGHT_CENTER,
        util::format_duration_ms(shown_position),
        theme::regular(11.5),
        time_color,
    );
    let slider_rect =
        Rect::from_center_size(pos2(region.center().x, row_cy), vec2(slider_width, 16.0));
    // The slider fills its rectangle, as it did in a child Ui of its own;
    // the id that child took stays taken, so the bar's later ids keep.
    ui.skip_ahead_auto_ids(1);
    let fraction = if duration > 0 {
        position as f32 / duration as f32
    } else {
        0.0
    };
    match thin_slider_at(
        ui,
        &palette,
        egui::Id::unique("seek-slider"),
        &gettext(app.locale, "Playback position (%)"),
        fraction,
        slider_rect.round_ui(),
        None,
    ) {
        SliderEvent::Dragging(value) => app.seek_preview = Some(value),
        SliderEvent::Committed(value) => {
            app.seek_preview = None;
            if duration > 0 {
                app.actions
                    .push(Action::Seek((value * duration as f32) as u32));
            }
        }
        SliderEvent::None => {}
    }
    ui.painter().text(
        pos2(slider_left + slider_width + 8.0, row_cy),
        egui::Align2::LEFT_CENTER,
        util::format_duration_ms(duration),
        theme::regular(11.5),
        time_color,
    );
}

/// What the right of the bar always holds, in points: the volume slider and
/// its button, the devices, queue and lyrics buttons, and the gaps.
const EXTRAS_WIDTH: f32 = 92.0 + 4.0 * (18.0 + theme::ICON_BUTTON_PAD) + 4.0 * 6.0 + 4.0;

/// How many of the two window buttons, full screen first and then the mini
/// player, have room beside the rest, keeping clear of the transport, with
/// `room` points to the right of it.
fn window_buttons_that_fit(room: f32) -> usize {
    let spare = room - EXTRAS_WIDTH - TRANSPORT_GAP;
    let button = 18.0 + theme::ICON_BUTTON_PAD + 6.0;
    (0..2)
        .take_while(|fitted| spare >= button * (fitted + 1) as f32)
        .count()
}

/// The controls at the bar's right end.
fn extras(app: &mut App, ui: &mut egui::Ui, now: Option<&NowPlaying>, transport_right: f32) {
    let palette = app.palette;
    ui.spacing_mut().item_spacing.x = 6.0;
    let volume = now
        .map(|now| now.volume_percent)
        .unwrap_or_else(|| crate::app::volume_to_percent(app.local.volume));
    let shown = match app.volume_preview {
        Some(fraction) => (fraction * 100.0).round() as u8,
        None => volume,
    };
    // Some remote devices, such as a phone playing over Bluetooth, refuse
    // volume changes from other apps: show their volume but don't offer to
    // change it.
    let adjustable = !app.soloist_waiting() && now.is_none_or(|now| now.can_set_volume);
    // The bar's last controls, right of the volume, like Spotify's. They give
    // way before anything else, the mini player first; their shortcuts stay.
    let room = ui.max_rect().right() - transport_right;
    let window_buttons = window_buttons_that_fit(room);
    if window_buttons > 0 {
        let inside = app.lyrics_fullscreen.is_some();
        let (icon, tip) = if inside {
            (Icon::Shrink, gettext(app.locale, "Leave full screen (Esc)"))
        } else {
            (Icon::Expand, gettext(app.locale, "Full screen lyrics"))
        };
        if theme::icon_button(ui, icon, 18.0, palette.secondary, palette.text, &tip).clicked() {
            app.actions.push(Action::SetLyricsFullscreen(!inside));
        }
    }
    if window_buttons > 1
        && theme::icon_button(
            ui,
            Icon::PictureInPicture,
            18.0,
            palette.secondary,
            palette.text,
            super::keys::platform_shortcut(
                &gettext(app.locale, "Mini player (Ctrl+M)"),
                &gettext(app.locale, "Mini player (Cmd+Shift+M)"),
            ),
        )
        .clicked()
    {
        app.actions.push(Action::ToggleWinampWindow);
    }
    let controls = ui.add_enabled_ui(adjustable, |ui| {
        match thin_slider(
            ui,
            &palette,
            egui::Id::unique("volume-slider"),
            &gettext(app.locale, "Volume (%)"),
            shown as f32 / 100.0,
            92.0,
            Some(0.05),
        ) {
            SliderEvent::Dragging(value) => {
                app.volume_preview = Some(value);
                app.actions
                    .push(Action::PreviewVolume((value * 100.0).round() as u8));
            }
            SliderEvent::Committed(value) => {
                app.volume_preview = None;
                app.actions
                    .push(Action::SetVolume((value * 100.0).round() as u8));
            }
            SliderEvent::None => {}
        }
        let volume_icon = match shown {
            0 => Icon::VolumeX,
            1..=33 => Icon::Volume,
            34..=66 => Icon::Volume1,
            _ => Icon::Volume2,
        };
        if theme::icon_button(
            ui,
            volume_icon,
            18.0,
            palette.secondary,
            palette.text,
            &if shown == 0 {
                gettext(app.locale, "Unmute")
            } else {
                gettext(app.locale, "Mute")
            },
        )
        .clicked()
        {
            app.actions.push(Action::ToggleMute);
        }
    });
    if !adjustable {
        ui.interact(
            controls.response.rect,
            egui::Id::unique("volume-fixed"),
            egui::Sense::hover(),
        )
        .on_hover_text(gettext(
            app.locale,
            "This device's volume can't be changed from Spotifast",
        ));
    }
    ui.add_space(4.0);
    let remote = now.is_some_and(|now| !now.local) && !app.targets_own_soloist();
    // Playing elsewhere, the button shows that device's own icon.
    let icon = now
        .filter(|_| remote)
        .and_then(|now| now.device_kind.as_deref())
        .map_or(Icon::Speaker, super::devices::device_icon);
    let devices = theme::icon_button(
        ui,
        icon,
        18.0,
        if remote {
            palette.accent
        } else {
            palette.secondary
        },
        palette.text,
        &gettext(app.locale, "Connect to a device"),
    );
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            egui::Id::unique(super::devices::BUTTON_RECT_ID),
            devices.rect,
        )
    });
    if devices.clicked() {
        app.actions.push(Action::ToggleDevicesPopup);
    }
    let queue_open = app.show_queue_panel || matches!(app.page(), Page::Queue);
    let queue_button = theme::icon_button(
        ui,
        Icon::ListVideo,
        18.0,
        if queue_open {
            palette.accent
        } else {
            palette.secondary
        },
        palette.text,
        &gettext(app.locale, "Queue"),
    );
    if queue_button.clicked() {
        app.actions.push(Action::ToggleQueuePanel);
    }
    // A dragged song dropped on the queue button queues it, same as the
    // "Add to queue" menu item.
    if let Some(track) = queue_button.dnd_release_payload::<DragTrack>() {
        app.actions.push(Action::QueueMany {
            songs: track
                .items
                .iter()
                .map(|item| (item.uri().to_string(), item.name().to_string()))
                .collect(),
        });
    }
    if theme::icon_button(
        ui,
        Icon::Mic,
        18.0,
        if app.show_lyrics_panel {
            palette.accent
        } else {
            palette.secondary
        },
        palette.text,
        &gettext(app.locale, "Lyrics"),
    )
    .clicked()
    {
        app.actions.push(Action::ToggleLyricsPanel);
    }
}

fn stream_detail(
    locale: crate::i18n::Locale,
    stream: &crate::soloist::quality::Stream,
    normalize: bool,
) -> String {
    let mut lines = vec![format!(
        "{}: {}",
        gettext(locale, "Format"),
        if stream.lossless() {
            format!("{} ({})", stream.codec_name(), gettext(locale, "lossless"))
        } else {
            stream.codec_name()
        }
    )];
    if let Some(bits) = stream.bit_depth() {
        lines.push(format!("{}: {bits}-bit", gettext(locale, "Bit depth")));
    }
    lines.push(format!(
        "{}: {} kHz",
        gettext(locale, "Sample rate"),
        stream.khz()
    ));
    if stream.average_bitrate > 0 {
        lines.push(format!(
            "{}: {} kbps",
            gettext(locale, "Bitrate"),
            stream.kbps()
        ));
    }
    if stream.bitrate > 0 {
        lines.push(format!(
            "{}: {} kbps",
            gettext(locale, "Quality tier"),
            stream.bitrate / 1000
        ));
    }
    if !stream.sample_format.is_empty() {
        lines.push(format!(
            "{}: {}",
            gettext(locale, "Decoded as"),
            stream.sample_format
        ));
    }
    if !stream.output.is_empty() {
        lines.push(format!("{}: {}", gettext(locale, "Output"), stream.output));
    }
    let normalization = match stream.gain_db {
        _ if !normalize => gettext(locale, "Off").into_owned(),
        Some(gain) => format!("{} ({gain:+.1} dB)", stream.normalization),
        None if stream.normalization.is_empty() => gettext(locale, "On").into_owned(),
        None => stream.normalization.clone(),
    };
    lines.push(format!(
        "{}: {normalization}",
        gettext(locale, "Normalization")
    ));
    lines.join("\n")
}

#[cfg(test)]
mod player_bar_tint_tests {
    use super::*;
    use crate::theme::Palette;

    #[test]
    fn visualizers_paint_the_chosen_palettes_gradient() {
        // A light palette's gradient carries into the miniplayer's dark pane.
        let light = Palette::light();
        assert_eq!(dame_gradient(&light, true), light.sunset().unwrap());
        // A palette without a gradient keeps the built-in Dame colours.
        let custom = Palette {
            accent: Color32::RED,
            ..Palette::dark()
        };
        assert_eq!(
            dame_gradient(&custom, true),
            Palette::dark().sunset().unwrap()
        );
    }

    /// Run one frame at `time` and report the bar's actual fill.
    fn frame(ctx: &egui::Context, time: f64, panel: Color32, tint: Option<Color32>) -> Color32 {
        let mut fill = Color32::PLACEHOLDER;
        let mut output = ctx.run_ui(
            egui::RawInput {
                time: Some(time),
                ..Default::default()
            },
            |ui| fill = eased_fill(ui.ctx(), panel, tint),
        );
        output.textures_delta.clear();
        fill
    }

    #[test]
    fn a_song_without_art_preserves_translucent_panel() {
        for panel in [
            Palette::dark().panel,
            Palette::light().panel,
            Color32::from_rgba_unmultiplied(80, 120, 180, 128),
        ] {
            let ctx = egui::Context::default();
            assert_eq!(frame(&ctx, 0.0, panel, None), panel);
            let art = Color32::from_rgb(200, 40, 90);
            frame(&ctx, 0.1, panel, Some(art));
            frame(&ctx, 0.6, panel, Some(art));
            assert_eq!(frame(&ctx, 0.7, panel, None).a(), panel.a());
            assert_eq!(frame(&ctx, 1.2, panel, None), panel);
        }
    }

    #[test]
    fn the_first_frame_shows_the_tint_without_fading_in() {
        let ctx = egui::Context::default();
        let panel = Palette::dark().panel;
        let art = Color32::from_rgb(200, 40, 90);
        assert_eq!(
            frame(&ctx, 0.0, panel, Some(art)),
            super::super::blend(panel, art, TINT_STRENGTH)
        );
    }

    #[test]
    fn exposure_flashes_on_bass_hits_at_most_three_times_a_second_and_fades() {
        use std::time::{Duration, Instant};
        let start = Instant::now();
        let mut state = Exposure::default();
        let frame = |ms: u64| start + Duration::from_millis(ms);
        state.step(&[0.0; 4], 0.0, frame(0), true);
        state.step(&[1.0; 4], 0.9, frame(16), true);
        assert_eq!(state.flash, 1.0, "a bass hit flashes");
        // Hits every frame for a second still flash fewer than three times more.
        let mut flashes = 0;
        for step in 2..=62 {
            let before = state.flash;
            state.step(
                &[1.0; 4],
                if step % 2 == 0 { 0.0 } else { 0.9 },
                frame(step * 16),
                true,
            );
            if state.flash > before {
                flashes += 1;
            }
        }
        assert!(flashes < 3, "{flashes} flashes in a second");
        // Silence: the afterglow and flash fade away over time.
        for step in 63..300 {
            state.step(&[0.0; 4], 0.0, frame(step * 16), true);
        }
        assert!(!state.fading());

        let mut calm = Exposure::default();
        calm.step(&[0.0; 4], 0.0, frame(0), false);
        calm.step(&[1.0; 4], 0.9, frame(16), false);
        assert_eq!(calm.flash, 0.0, "no flashes when less motion is asked for");
        assert!(calm.fading(), "the afterglow still fades out");
    }

    #[test]
    fn long_exposure_traces_rise_every_frame_not_in_capture_steps() {
        use std::time::{Duration, Instant};
        let start = Instant::now();
        let mut state = Exposure::default();
        let frame = Duration::from_micros(6_944); // 144 Hz, well inside a capture step.
        let most = frame.as_secs_f32() / TRAIL_EVERY.as_secs_f32() / TRAILS as f32;
        let mut before = std::collections::HashMap::new();
        for step in 0..200u32 {
            // Each contour carries the frame it was taken on, to follow it.
            let progress = state.trail(&[step as f32], start + frame * step);
            let skipped = TRAILS - state.contours.len();
            let mut now = std::collections::HashMap::new();
            for (age, contour) in state.contours.iter().enumerate() {
                let fresh = trace_freshness(skipped + age, progress);
                assert!((0.0..=1.0).contains(&fresh));
                if let Some(earlier) = before.get(&(contour[0] as u32)) {
                    let fell = earlier - fresh;
                    assert!(fell > 0.0, "a trace stood still on frame {step}");
                    assert!(fell <= most * 1.01, "a trace jumped {fell} on frame {step}");
                }
                now.insert(contour[0] as u32, fresh);
            }
            before = now;
        }
    }

    #[test]
    fn first_art_after_an_untinted_frame_fades_in() {
        let ctx = egui::Context::default();
        let panel = Palette::dark().panel;
        let art = Color32::from_rgb(220, 140, 160);
        let target = super::super::blend(panel, art, TINT_STRENGTH);
        let fade = f64::from(TINT_FADE_SECONDS);

        assert_eq!(frame(&ctx, 0.0, panel, None), panel);
        assert_eq!(frame(&ctx, 0.1, panel, Some(art)), panel);
        let middle = frame(&ctx, 0.1 + fade / 2.0, panel, Some(art));
        assert_ne!(middle, panel);
        assert_ne!(middle, target);
        assert_eq!(frame(&ctx, 0.1 + fade, panel, Some(art)), target);
    }

    #[test]
    fn changing_songs_mid_fade_continues_from_the_visible_colour() {
        let ctx = egui::Context::default();
        let panel = Palette::dark().panel;
        let first = Color32::from_rgb(20, 40, 60);
        let second = Color32::from_rgb(220, 140, 160);
        let third = Color32::from_rgb(40, 230, 30);
        let first_fill = super::super::blend(panel, first, TINT_STRENGTH);
        let second_fill = super::super::blend(panel, second, TINT_STRENGTH);
        let third_fill = super::super::blend(panel, third, TINT_STRENGTH);
        let fade = f64::from(TINT_FADE_SECONDS);

        assert_eq!(frame(&ctx, 0.0, panel, Some(first)), first_fill);
        assert_eq!(frame(&ctx, 0.05, panel, Some(second)), first_fill);
        let middle = frame(&ctx, 0.2, panel, Some(second));
        assert_ne!(middle, first_fill);
        assert_ne!(middle, second_fill);
        assert_eq!(frame(&ctx, 0.2, panel, Some(third)), middle);
        assert_ne!(frame(&ctx, 0.2 + fade / 2.0, panel, Some(third)), middle);
        assert_eq!(frame(&ctx, 0.2 + fade, panel, Some(third)), third_fill);
    }

    #[test]
    fn a_new_session_does_not_reuse_the_previous_tint() {
        let ctx = egui::Context::default();
        let panel = Palette::dark().panel;
        let first = Color32::from_rgb(20, 40, 60);
        let second = Color32::from_rgb(220, 140, 160);
        let next_session = Color32::from_rgb(40, 230, 30);

        frame(&ctx, 0.0, panel, Some(first));
        frame(&ctx, 0.1, panel, Some(second));
        assert_ne!(
            frame(&ctx, 0.2, panel, Some(second)),
            super::super::blend(panel, second, TINT_STRENGTH)
        );

        end_tint_session(&ctx);
        assert_eq!(
            frame(&ctx, 0.21, panel, Some(next_session)),
            super::super::blend(panel, next_session, TINT_STRENGTH)
        );

        end_tint_session(&ctx);
        assert_eq!(frame(&ctx, 0.22, panel, None), panel);
    }

    /// However light or dark the cover or the theme's accent, the
    /// visualizer's colours stay in the band the theme's text reads against,
    /// and keep their hue.
    #[test]
    fn visualizer_colours_stay_behind_the_words() {
        let luminance = |colour: Color32| {
            let linear = egui::Rgba::from(colour);
            0.2126 * linear.r() + 0.7152 * linear.g() + 0.0722 * linear.b()
        };
        for base in [
            Color32::from_rgb(255, 240, 80),
            Color32::from_rgb(20, 30, 90),
            Color32::WHITE,
            Color32::BLACK,
            Color32::from_rgb(30, 215, 96),
        ] {
            let art = [[base.r(), base.g(), base.b()]];
            for (art, accent) in [(Some(&art[..]), Color32::RED), (None, base)] {
                for colour in vis_colours(art, accent, true) {
                    assert!(
                        luminance(colour) <= DARK_CEILING + 0.01,
                        "{base:?} on dark: {colour:?}"
                    );
                }
                for colour in vis_colours(art, accent, false) {
                    assert!(
                        (LIGHT_FLOOR - 0.01..=LIGHT_CEILING + 0.01).contains(&luminance(colour)),
                        "{base:?} on light: {colour:?}"
                    );
                }
            }
        }
        // A yellow cover stays yellow, only deeper.
        let low = vis_colours(Some(&[[255, 240, 80]]), Color32::RED, true)[0];
        assert!(low.r() > low.b() && low.g() > low.b(), "{low:?}");
    }

    /// With colour from album art the bars take the cover's own colours,
    /// its accent at the bass and its last colour at the treble, and a grey
    /// cover's bars stay grey. Without, they turn the theme's accent.
    #[test]
    fn visualizer_sweeps_across_the_covers_colours() {
        let art = [[200, 40, 40], [40, 200, 60], [40, 40, 200]];
        let colours = vis_colours(Some(&art), Color32::WHITE, true);
        assert_eq!(colours.len(), 3);
        let [red, green, blue] = [colours[0], colours[1], colours[2]];
        assert!(red.r() > red.g() && red.r() > red.b(), "{red:?}");
        assert!(green.g() > green.r() && green.g() > green.b(), "{green:?}");
        assert!(blue.b() > blue.r() && blue.b() > blue.g(), "{blue:?}");
        assert_eq!(swept(&colours, 0.0), red);
        assert_eq!(swept(&colours, 0.5), green);
        assert_eq!(swept(&colours, 1.0), blue);
        assert_eq!(swept(&colours[..1], 0.7), red);

        let spread = |c: Color32| c.r().max(c.g()).max(c.b()) - c.r().min(c.g()).min(c.b());
        for cover in [[150, 140, 140], [40, 20, 8]] {
            let grey = vis_colours(Some(&[cover]), Color32::RED, true)[0];
            assert!(spread(grey) < 4, "{cover:?} stays grey: {grey:?}");
        }
        // A grey accent gives the bass to the cover's hue.
        let colours = vis_colours(
            Some(&[[150, 140, 140], [200, 40, 40]]),
            Color32::WHITE,
            true,
        );
        assert!(colours[0].r() > colours[0].g() * 2, "{colours:?}");
        assert!(spread(colours[1]) < 24, "{colours:?}");

        let accent = Color32::from_rgb(30, 215, 96);
        assert_eq!(vis_colours(None, accent, true).len(), 2);
    }

    /// A window too narrow for them loses the buttons, not the volume.
    #[test]
    fn the_window_buttons_go_one_at_a_time_when_the_bar_is_tight() {
        assert_eq!(window_buttons_that_fit(400.0), 2);
        assert_eq!(window_buttons_that_fit(300.0), 1);
        assert_eq!(window_buttons_that_fit(200.0), 0);
    }
}
