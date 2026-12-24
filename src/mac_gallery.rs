//! The macOS widget gallery runs our extension in a separate sandbox.
//! Publish just the fields it shows, independently of the live desktop panel.

use crate::notch::NotchTrackInfo;
use fastframe_file::{Access, Writer};
use std::path::Path;

const SNAPSHOT: &str = "widget/now-playing.json";

unsafe extern "C" {
    fn spotifast_reload_widget();
}

/// Ask WidgetKit for a new timeline only after the atomic rename. Asking
/// from the drawing thread could have the extension read the previous song.
pub fn file_writer(cache: &Path) -> Writer {
    use std::io::Write;
    let snapshot = cache.join(SNAPSHOT);
    Writer::with_write(move |path, bytes, access| {
        fastframe_file::write_with(path, access, |file| file.write_all(bytes))?;
        if path == snapshot {
            // SAFETY: Reload.swift takes no arguments and retains no Rust data.
            unsafe { spotifast_reload_widget() };
        }
        Ok(())
    })
}

#[derive(serde::Serialize)]
struct Track {
    title: String,
    artist: String,
    playing: bool,
}

#[derive(Default)]
pub struct Gallery {
    last: Option<Track>,
    initialized: bool,
}

impl Gallery {
    pub fn sync(&mut self, files: &Writer, cache: &Path, track: Option<&NotchTrackInfo>) {
        // The position advances every frame. Only publish visible changes,
        // including an empty first frame to clear a previous crashed session.
        if self.initialized
            && match (&self.last, track) {
                (Some(old), Some(now)) => {
                    old.title == now.title && old.artist == now.artist && old.playing == now.playing
                }
                (None, None) => true,
                _ => false,
            }
        {
            return;
        }
        self.initialized = true;
        self.last = track.map(|now| Track {
            title: now.title.clone(),
            artist: now.artist.clone(),
            playing: now.playing,
        });
        let bytes = serde_json::to_vec(&self.last).expect("track strings serialize");
        files.write(&cache.join(SNAPSHOT), bytes, Access::Private);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishes_track_changes_and_clears_on_stop_but_ignores_position() {
        let (send, receive) = std::sync::mpsc::channel();
        let writer = Writer::with_write(move |path, bytes, access| {
            assert_eq!(path, Path::new("cache/widget/now-playing.json"));
            assert_eq!(access, Access::Private);
            send.send(serde_json::from_slice::<serde_json::Value>(bytes).unwrap())
                .unwrap();
            Ok(())
        });
        let mut gallery = Gallery::default();
        let mut sync = |track: Option<&NotchTrackInfo>| {
            gallery.sync(&writer, Path::new("cache"), track);
            assert!(writer.flush(fastframe_file::FLUSH_TIMEOUT));
            receive.try_recv().ok()
        };
        let mut track = NotchTrackInfo {
            title: "Go".into(),
            artist: "Björk".into(),
            playing: true,
            ..Default::default()
        };
        assert_eq!(sync(None), Some(serde_json::Value::Null));
        assert_eq!(
            sync(Some(&track)),
            Some(serde_json::json!({"title":"Go","artist":"Björk","playing":true}))
        );
        track.position_ms += 1000;
        assert_eq!(sync(Some(&track)), None);
        track.playing = false;
        assert_eq!(sync(Some(&track)).unwrap()["playing"], false);
        track.title = "Next".into();
        assert_eq!(sync(Some(&track)).unwrap()["title"], "Next");
        assert_eq!(sync(None), Some(serde_json::Value::Null));
    }
}
