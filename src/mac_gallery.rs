//! The macOS widget gallery runs our extension in a separate sandbox, where
//! the mini player's skin cannot run. The app draws the skin in use with the
//! current song on a worker thread, and publishes the picture with what the
//! widget lays over it: buttons, and the clock and seek bar while they move.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use base64::Engine as _;

use crate::paths::AppDirs;
use crate::skin::wmp::Box2;
use crate::skin::wmp::deck::{Deck, PlayState, clock};
use crate::skin::wmp::live::{ElementId, Handler, Kind, ViewState};
use crate::skin::wmp::paint::{Paint, TextPaint, ellipsised, slider_vertical};
use crate::skin::wmp::raster;
use crate::skin::{Bitmap, Rgb, Skin, layout, preview};
use crate::theme::Palette;
use crate::ui::player_bar;

const SNAPSHOT: &str = "widget/now-playing.json";
/// The widget's longest side in pixels, on a Retina display.
const SIDE: u32 = 1000;
/// A song arrives in steps: title, position, cover. macOS rations reloads,
/// so one reload waits for them all.
const SETTLE: Duration = Duration::from_millis(500);
/// How far the clock may drift before the widget is told, for a seek.
const DRIFT_MS: i64 = 2000;
/// How long quitting waits for the last picture.
const LAST_PICTURE: Duration = Duration::from_secs(2);
/// Skin scripts recurse on the stack, as in `skin_previews`.
const STACK: usize = 8 * 1024 * 1024;

unsafe extern "C" {
    fn spotifast_reload_widget();
}

/// What the picture depends on.
#[derive(Clone)]
pub struct Look {
    pub skin: Option<String>,
    pub palette: Palette,
    pub visualizer: bool,
    pub uri: Option<String>,
    pub title: Option<String>,
    pub art: Option<PathBuf>,
    pub playing: bool,
    pub position_ms: i64,
    /// When the position was read, in Unix time.
    pub at_ms: i64,
}

impl Look {
    /// When the song would have started, or where a paused one stands.
    fn anchor(&self) -> i64 {
        if self.playing {
            self.at_ms - self.position_ms
        } else {
            self.position_ms
        }
    }

    fn same(&self, other: &Self) -> bool {
        self.skin == other.skin
            && self.palette == other.palette
            && self.visualizer == other.visualizer
            && self.uri == other.uri
            && self.title == other.title
            && self.art == other.art
            && self.playing == other.playing
            && (self.anchor() - other.anchor()).abs() < DRIFT_MS
    }
}

struct Job {
    look: Look,
    deck: Deck,
    skins: PathBuf,
    file: PathBuf,
    /// Set for the last picture, which quitting waits for.
    done: Option<Sender<()>>,
}

#[derive(Default)]
pub struct Gallery {
    last: Option<Look>,
    jobs: Option<Sender<Job>>,
}

impl Gallery {
    /// Whether the widget shows something else than `look`.
    pub fn changed(&self, look: &Look) -> bool {
        !self.last.as_ref().is_some_and(|last| last.same(look))
    }

    pub fn publish(&mut self, dirs: &AppDirs, look: Look, deck: Deck) {
        self.last = Some(look.clone());
        self.send(dirs, look, deck, None);
    }

    pub fn finish(&mut self, dirs: &AppDirs, mut deck: Deck) {
        let Some(mut look) = self.last.take() else {
            return;
        };
        look.playing = false;
        if deck.song.is_some() {
            deck.state = PlayState::Paused;
        }
        let (done, finished) = channel();
        self.send(dirs, look, deck, Some(done));
        let _ = finished.recv_timeout(LAST_PICTURE);
    }

    fn send(&mut self, dirs: &AppDirs, look: Look, deck: Deck, done: Option<Sender<()>>) {
        let jobs = self.jobs.get_or_insert_with(|| {
            let (jobs, waiting) = channel();
            if let Err(error) = std::thread::Builder::new()
                .name("widget-picture".into())
                .stack_size(STACK)
                .spawn(move || work(&waiting))
            {
                log::warn!("could not start drawing the widget: {error}");
            }
            jobs
        });
        let _ = jobs.send(Job {
            look,
            deck,
            skins: dirs.skins_dir(),
            file: dirs.cache.join(SNAPSHOT),
            done,
        });
    }
}

fn work(jobs: &Receiver<Job>) {
    while let Ok(mut job) = jobs.recv() {
        while job.done.is_none()
            && let Ok(newer) = jobs.recv_timeout(SETTLE)
        {
            job = newer;
        }
        if let Err(error) = publish(&job) {
            log::warn!("could not update the desktop widget: {error}");
        }
        if let Some(done) = job.done {
            let _ = done.send(());
        }
    }
}

fn publish(job: &Job) -> std::io::Result<()> {
    let Some(snapshot) = snapshot(&job.look, job.deck.clone(), &job.skins) else {
        log::warn!("the mini player's skin has no picture for the desktop widget");
        return Ok(());
    };
    fastframe_file::write_private(&job.file, serde_json::to_vec(&snapshot)?)?;
    // SAFETY: Reload.swift takes no arguments and retains no Rust data. The
    // file is in place, so the widget cannot read the previous song.
    unsafe { spotifast_reload_widget() };
    Ok(())
}

#[derive(Debug, PartialEq, serde::Serialize)]
struct Area {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl From<Box2> for Area {
    fn from(area: Box2) -> Self {
        Self {
            x: area.x,
            y: area.y,
            width: area.width,
            height: area.height,
        }
    }
}

#[derive(serde::Serialize)]
struct Button {
    action: &'static str,
    area: Area,
}

/// Text the widget draws itself: `None` is the running clock, and the rest
/// is in a script the interface font lacks.
#[derive(serde::Serialize)]
struct Label {
    text: Option<String>,
    area: Area,
    size: f32,
    bold: bool,
    align: i8,
    color: Rgb,
}

#[derive(serde::Serialize)]
struct Bar {
    area: Area,
    color: Rgb,
}

/// Sizes and places are in the skin's own pixels.
#[derive(serde::Serialize)]
struct Snapshot {
    title: String,
    artist: String,
    playing: bool,
    /// When the song started and will end, in Unix seconds, while it plays.
    span: Option<(f64, f64)>,
    width: u32,
    height: u32,
    /// A PNG in Base64.
    picture: String,
    /// The card's colours at its top and bottom, to carry on past its edges.
    top: Option<Rgb>,
    bottom: Option<Rgb>,
    buttons: Vec<Button>,
    labels: Vec<Label>,
    bar: Option<Bar>,
}

fn snapshot(look: &Look, mut deck: Deck, skins: &Path) -> Option<Snapshot> {
    let skin = look
        .skin
        .as_ref()
        .and_then(|name| {
            Skin::shipped(name)
                .unwrap_or_else(|| Skin::load(&skins.join(name)))
                .map_err(|error| log::warn!("could not read the widget's skin: {error}"))
                .ok()
        })
        .map_or_else(
            || Skin::builtin_for_theme(look.palette.dark),
            std::sync::Arc::new,
        );
    let song = deck.song.clone().unwrap_or_default();
    let started = look.anchor() as f64 / 1000.0;
    let span =
        (look.playing && song.duration_s > 0.0).then_some((started, started + song.duration_s));
    if look.playing {
        deck.state = PlayState::Playing;
    }
    if span.is_some() {
        // The widget moves the clock and the bar on from the start.
        deck.position_s = 0.0;
    }
    let mut shot = match &skin.wmp {
        Some(wmp) => {
            let still = preview::run(&skin.name, wmp.clone(), deck.clone())?;
            media_player(still, look, &deck, span.is_some())?
        }
        None => classic(&skin, &deck, span.is_some())?,
    };
    shot.title = song.title;
    shot.artist = song.artist;
    shot.playing = look.playing;
    shot.span = span;
    Some(shot)
}

fn finished(
    canvas: Bitmap,
    buttons: Vec<Button>,
    labels: Vec<Label>,
    bar: Option<Bar>,
) -> Option<Snapshot> {
    let (width, height) = (canvas.width, canvas.height);
    // Inside a border, and only from a card that is solid there.
    let edge = |y: u32| {
        canvas
            .pixel(width / 2, y)
            .filter(|pixel| pixel[3] == 255)
            .map(|[r, g, b, _]| [r, g, b])
    };
    let inset = height / 80;
    let (top, bottom) = (edge(inset), edge(height.saturating_sub(inset + 1)));
    // A classic skin is far smaller than the widget: keep its pixels square.
    let times = (SIDE / width.max(height)).max(1);
    let picture = if times > 1 {
        let mut big = raster::canvas(width * times, height * times);
        let whole = |width: u32, height: u32| Box2 {
            x: 0,
            y: 0,
            width: width as i32,
            height: height as i32,
        };
        let size = (big.width as i32, big.height as i32);
        let clip = [whole(big.width, big.height)];
        raster::draw_bitmap(
            &mut big,
            &canvas,
            whole(width, height),
            0,
            0,
            size,
            255,
            &clip,
        );
        big
    } else {
        preview::shrunk(canvas, SIDE)?
    };
    Some(Snapshot {
        title: String::new(),
        artist: String::new(),
        playing: false,
        span: None,
        width,
        height,
        picture: base64::engine::general_purpose::STANDARD.encode(preview::encode(&picture)?),
        top,
        bottom,
        buttons,
        labels,
        bar,
    })
}

fn classic(skin: &Skin, deck: &Deck, live: bool) -> Option<Snapshot> {
    let area = |area: layout::Area| Area {
        x: area.x as i32,
        y: area.y as i32,
        width: area.width as i32,
        height: area.height as i32,
    };
    let playing = deck.state == PlayState::Playing;
    let toggle = if playing { layout::PAUSE } else { layout::PLAY };
    let buttons = [
        ("previous", layout::PREVIOUS),
        ("play-pause", toggle),
        ("next", layout::NEXT),
    ]
    .map(|(action, at)| Button {
        action,
        area: area(at),
    });
    let [first, .., last] = layout::TIME_DIGITS;
    let time = Box2 {
        x: first.x as i32,
        y: first.y as i32,
        width: (last.x + last.width - first.x) as i32,
        height: first.height as i32,
    };
    let mut canvas = preview::classic(skin, deck, !live);
    if live && let Some([r, g, b, _]) = canvas.pixel(first.x, first.y) {
        // The skin has the colon painted in, where the clock's may not be.
        raster::fill(&mut canvas, time, [r, g, b], 255, &[time]);
    }
    let labels = live.then(|| Label {
        text: None,
        area: time.into(),
        size: first.height as f32,
        bold: true,
        align: 1,
        color: skin.playlist.normal,
    });
    finished(canvas, buttons.into(), labels.into_iter().collect(), None)
}

fn media_player(
    mut still: preview::Still,
    look: &Look,
    deck: &Deck,
    live: bool,
) -> Option<Snapshot> {
    let mut canvas = raster::canvas(still.size.0, still.size.1);
    let mut labels = Vec::new();
    draw(&still.paints, look, deck, live, &mut canvas, &mut labels);
    let view = still.view()?;
    let mut buttons = Vec::new();
    let mut seek = None;
    for id in (0..view.elements.len()).filter(|id| shown(view, *id)) {
        let area = view.world_box(id);
        if area.width <= 0 || area.height <= 0 {
            continue;
        }
        if let Some(action) = action(view, id) {
            buttons.push(Button {
                action,
                area: area.into(),
            });
        }
        if view.elements[id].kind == Kind::Slider
            && !slider_vertical(&view.elements[id])
            && view.bindings.iter().any(|binding| {
                binding.element == id
                    && binding.attr == "value"
                    && binding
                        .code
                        .to_ascii_lowercase()
                        .ends_with("currentposition")
            })
        {
            seek = Some(area);
        }
    }
    let bar = seek.filter(|_| live).and_then(|seek| {
        let mut end = deck.clone();
        end.position_s = end.song.as_ref()?.duration_s;
        let paints = still.moved_to(end.clone());
        let mut full = raster::canvas(canvas.width, canvas.height);
        draw(&paints, look, &end, live, &mut full, &mut Vec::new());
        filled(&canvas, &full, seek)
    });
    finished(canvas, buttons, labels, bar)
}

fn draw(
    paints: &[Paint],
    look: &Look,
    deck: &Deck,
    live: bool,
    canvas: &mut Bitmap,
    labels: &mut Vec<Label>,
) {
    let cover = look
        .art
        .as_ref()
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| Bitmap::decode(&bytes));
    let time = clock(deck.position_s);
    for paint in paints {
        match paint {
            Paint::Text { text, clip } if !clip.is_empty() => {
                let running = live && text.text == time;
                if running || !raster::can_draw(&text.text) {
                    labels.push(Label {
                        text: (!running).then(|| text.text.clone()),
                        area: text.area.into(),
                        size: text.size_px,
                        bold: text.bold,
                        align: text.align,
                        color: text.color,
                    });
                    continue;
                }
                let fitted = if text.wrap {
                    text.text.clone()
                } else {
                    // The window scrolls a long title. A still one is cut.
                    let width = text.area.width as f32;
                    let measure = raster::measure();
                    ellipsised(
                        &text.text,
                        width,
                        &*measure,
                        text.size_px,
                        text.bold,
                        text.mono,
                    )
                };
                let text = TextPaint {
                    text: fitted,
                    scroll: 0.0,
                    ..text.clone()
                };
                let clip = clip.clone();
                raster::draw(&[Paint::Text { text, clip }], canvas);
            }
            Paint::Art { area, clip, .. } if cover.is_some() => {
                let Some(cover) = &cover else { continue };
                let side = area.width.min(area.height);
                let (x, y) = (
                    area.x + (area.width - side) / 2,
                    area.y + (area.height - side) / 2,
                );
                let Some(small) = resized(cover, side) else {
                    continue;
                };
                let part = Box2 {
                    x: 0,
                    y: 0,
                    width: side,
                    height: side,
                };
                raster::draw_bitmap(canvas, &small, part, x, y, (side, side), 255, clip);
            }
            Paint::Effects { area, dark, .. } => {
                if look.visualizer && look.playing {
                    let dark = dark.unwrap_or(look.palette.dark);
                    spectrum(
                        canvas,
                        *area,
                        &player_bar::miniplayer_colours(&look.palette, dark),
                    );
                }
            }
            other => raster::draw(std::slice::from_ref(other), canvas),
        }
    }
}

fn resized(cover: &Bitmap, side: i32) -> Option<Bitmap> {
    let side = u32::try_from(side).ok().filter(|side| *side > 0)?;
    let image = image::RgbaImage::from_raw(cover.width, cover.height, cover.rgba.clone())?;
    let filter = image::imageops::FilterType::Triangle;
    Some(Bitmap {
        width: side,
        height: side,
        rgba: image::imageops::resize(&image, side, side, filter).into_raw(),
    })
}

/// The visualizer's shape and colours, standing still: macOS redraws a widget
/// far too seldom to follow the sound.
fn spectrum(canvas: &mut Bitmap, area: Box2, colours: &[egui::Color32]) {
    let columns = area.width.max(2) as usize;
    let heights = player_bar::contour(&raster::resting_bars(), columns);
    for (column, height) in heights.iter().enumerate() {
        let colour = player_bar::swept(colours, column as f32 / (columns - 1) as f32);
        let top = area.height as f32 * (1.0 - height);
        for row in top as i32..area.height {
            let down = (row as f32 - top) / (area.height as f32 - top).max(1.0);
            let alpha = if (row as f32) < top + 3.0 {
                0.9
            } else {
                0.42 - 0.34 * down
            };
            let dot = Box2 {
                x: area.x + column as i32,
                y: area.y + row,
                width: 1,
                height: 1,
            };
            // Stay on the card, whose corners are round.
            let on_card = u32::try_from(dot.x)
                .ok()
                .zip(u32::try_from(dot.y).ok())
                .and_then(|(x, y)| canvas.pixel(x, y))
                .is_some_and(|pixel| pixel[3] == 255);
            if on_card {
                let [r, g, b, _] = colour.to_array();
                raster::fill(canvas, dot, [r, g, b], (alpha * 255.0) as u8, &[dot]);
            }
        }
    }
}

/// The part of the seek slider that fills up, from how its middle differs
/// between the start of the song and the end.
fn filled(start: &Bitmap, end: &Bitmap, seek: Box2) -> Option<Bar> {
    let x = u32::try_from(seek.x + seek.width / 2).ok()?;
    let rows: Vec<i32> = (seek.y.max(0)..seek.y + seek.height)
        .filter(|y| start.pixel(x, *y as u32) != end.pixel(x, *y as u32))
        .collect();
    let (first, last) = (*rows.first()?, *rows.last()?);
    let [r, g, b, _] = end.pixel(x, ((first + last) / 2) as u32)?;
    Some(Bar {
        area: Area {
            x: seek.x,
            y: first,
            width: seek.width,
            height: last - first + 1,
        },
        color: [r, g, b],
    })
}

fn shown(view: &ViewState, id: ElementId) -> bool {
    std::iter::successors(Some(id), |id| view.elements[*id].parent)
        .all(|id| view.elements[id].visible)
}

/// The widget link a skin's button stands for.
fn action(view: &ViewState, id: ElementId) -> Option<&'static str> {
    let Handler::Source(code) = view.elements[id].handlers.get("onclick")? else {
        return None;
    };
    let code = code.to_ascii_lowercase();
    [
        ("controls.previous()", "previous"),
        ("controls.next()", "next"),
        ("controls.play()", "play-pause"),
        ("controls.pause()", "play-pause"),
    ]
    .into_iter()
    .find_map(|(call, action)| code.contains(call).then_some(action))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skin::wmp::deck::Song;

    fn look(skin: Option<&str>, playing: bool) -> Look {
        Look {
            skin: skin.map(str::to_owned),
            palette: Palette::dark(),
            visualizer: true,
            uri: Some("spotify:track:1".into()),
            title: Some("Go".into()),
            art: None,
            playing,
            position_ms: 60_000,
            at_ms: 1_000_000,
        }
    }

    fn deck(title: &str) -> Deck {
        Deck {
            state: PlayState::Paused,
            position_s: 60.0,
            song: Some(Song {
                title: title.into(),
                artist: "Björk".into(),
                duration_s: 200.0,
                ..Song::default()
            }),
            ..Deck::default()
        }
    }

    fn shot(skin: Option<&str>, playing: bool, title: &str) -> Snapshot {
        snapshot(&look(skin, playing), deck(title), Path::new("none")).unwrap()
    }

    #[test]
    fn time_passing_publishes_nothing_but_a_seek_or_a_pause_does() {
        let gallery = Gallery {
            last: Some(look(None, true)),
            jobs: None,
        };
        let mut now = look(None, true);
        now.position_ms += 5000;
        now.at_ms += 5000;
        assert!(!gallery.changed(&now));
        now.position_ms += 30_000;
        assert!(gallery.changed(&now));
        assert!(gallery.changed(&look(None, false)));
        assert!(Gallery::default().changed(&now));
    }

    #[test]
    fn a_playing_skin_gets_buttons_a_clock_and_a_moving_bar() {
        let shot = shot(Some(crate::skin::SHIPPED[1]), true, "Go");
        let mut actions: Vec<_> = shot.buttons.iter().map(|button| button.action).collect();
        actions.sort_unstable();
        assert_eq!(actions, ["next", "play-pause", "previous"]);
        assert!(shot.labels.iter().any(|label| label.text.is_none()));
        assert!(shot.bar.is_some());
        assert_eq!(shot.span, Some((940.0, 1140.0)));
    }

    #[test]
    fn a_paused_skin_is_drawn_whole() {
        let shot = shot(Some(crate::skin::SHIPPED[1]), false, "Go");
        assert!(shot.labels.is_empty() && shot.bar.is_none() && shot.span.is_none());
    }

    #[test]
    fn a_title_the_font_lacks_is_left_to_the_widget() {
        let shot = shot(Some(crate::skin::SHIPPED[1]), false, "夜に駆ける");
        assert!(
            shot.labels
                .iter()
                .any(|label| label.text.as_deref() == Some("夜に駆ける"))
        );
    }

    #[test]
    fn a_classic_or_missing_skin_shows_the_built_in_window() {
        for skin in [None, Some("gone.wsz")] {
            let shot = shot(skin, true, "Go");
            assert_eq!(
                (shot.width, shot.height),
                (layout::WINDOW_WIDTH, layout::WINDOW_HEIGHT)
            );
            assert_eq!(shot.buttons.len(), 3);
            assert_eq!(shot.labels.len(), 1);
        }
    }

    /// Writes what the widget gets for `$SPOTIFAST_WIDGET_SKIN` to
    /// `$SPOTIFAST_WIDGET_OUTPUT`, to look at. `$SPOTIFAST_WIDGET_ART` is a cover.
    #[test]
    fn sample_snapshot() {
        let (Ok(skin), Ok(output)) = (
            std::env::var("SPOTIFAST_WIDGET_SKIN"),
            std::env::var("SPOTIFAST_WIDGET_OUTPUT"),
        ) else {
            return;
        };
        let mut look = look(Some(&skin), true);
        look.art = std::env::var_os("SPOTIFAST_WIDGET_ART").map(PathBuf::from);
        look.at_ms = jiff::Timestamp::now().as_millisecond();
        let shot = snapshot(&look, deck("Go"), Path::new("")).unwrap();
        std::fs::write(output, serde_json::to_vec(&shot).unwrap()).unwrap();
    }
}
