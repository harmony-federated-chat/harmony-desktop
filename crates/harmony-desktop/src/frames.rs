// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Which video frame a tile draws. iced uploads a large picture in the background and draws
//! nothing until that is done, and every frame is a new picture: a watched screen would blink at
//! each one. So the frame before stays until the next is uploaded.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use iced::advanced::image::Id;
use iced_runtime::image::Allocation;

use crate::voice::{Picture, VideoTile};

/// From this many bytes (RGBA) on, iced uploads in the background (iced_wgpu's `MAX_SYNC_SIZE`).
const BACKGROUND: u64 = 2 * 1024 * 1024;

/// An upload that did not answer by then (no window drew meanwhile) is given up.
const GIVE_UP: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Default)]
pub struct Frames {
    /// The frame each tile draws. The allocation keeps it in the graphics memory.
    ready: HashMap<String, (Picture, Option<Allocation>)>,
    /// The frame of each tile on its way there: one at a time.
    loading: HashMap<String, (Id, Instant)>,
}

fn large(p: &Picture) -> bool {
    u64::from(p.width) * u64::from(p.height) * 4 >= BACKGROUND
}

impl Frames {
    /// The frames to upload now, by tile. What arrives during an upload waits; the newest one
    /// is next.
    pub fn wanted(&mut self, tiles: &[VideoTile], now: Instant) -> Vec<(String, Picture)> {
        let newest: HashMap<&str, &Picture> = tiles
            .iter()
            .filter_map(|t| Some((t.tile.id.as_str(), t.picture.as_ref()?)))
            .filter(|(_, p)| large(p))
            .collect();
        self.ready.retain(|id, _| newest.contains_key(id.as_str()));
        self.loading.retain(|id, (_, since)| {
            newest.contains_key(id.as_str()) && now.duration_since(*since) < GIVE_UP
        });
        let mut wanted = Vec::new();
        for (id, p) in newest {
            let shown = self
                .ready
                .get(id)
                .is_some_and(|(r, _)| r.handle == p.handle);
            if !shown && !self.loading.contains_key(id) {
                self.loading.insert(id.to_owned(), (p.handle.id(), now));
                wanted.push((id.to_owned(), p.clone()));
            }
        }
        wanted
    }

    /// The upload of `picture` ended. One without an allocation failed, and is drawn as iced can.
    pub fn uploaded(&mut self, tile: &str, picture: Picture, allocation: Option<Allocation>) {
        // The answer of a tile that is gone, or of an upload given up.
        if self
            .loading
            .get(tile)
            .is_none_or(|(id, _)| *id != picture.handle.id())
        {
            return;
        }
        self.loading.remove(tile);
        self.ready.insert(tile.to_owned(), (picture, allocation));
    }

    /// What `tile` draws: none until its first frame is there.
    pub fn picture<'a>(&'a self, tile: &'a VideoTile) -> Option<&'a Picture> {
        let newest = tile.picture.as_ref()?;
        if large(newest) {
            self.ready.get(&tile.tile.id).map(|(p, _)| p)
        } else {
            Some(newest)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::{TileKind, TileRef};

    fn pic(w: u32, h: u32) -> Picture {
        Picture::from_rgba(w, h, vec![0; (w * h * 4) as usize])
    }

    fn screen(p: &Picture) -> VideoTile {
        VideoTile {
            tile: TileRef {
                id: "c1/screen".into(),
                kind: TileKind::Screen,
                connection_id: "c1".into(),
                local: false,
            },
            name: "Ada".into(),
            picture: Some(p.clone()),
        }
    }

    #[test]
    fn the_frame_before_stays_until_the_next_is_uploaded() {
        let (mut f, now) = (Frames::default(), Instant::now());
        let (a, b, c) = (pic(1280, 720), pic(1280, 720), pic(1280, 720));
        let id = "c1/screen";
        assert_eq!(f.wanted(&[screen(&a)], now), [(id.to_owned(), a.clone())]);
        assert_eq!(f.picture(&screen(&a)), None);
        f.uploaded(id, a.clone(), None);
        assert_eq!(f.picture(&screen(&a)), Some(&a));
        assert!(f.wanted(&[screen(&a)], now).is_empty());
        // The next ones: one upload at a time, then the newest.
        assert_eq!(f.wanted(&[screen(&b)], now).len(), 1);
        assert_eq!(f.picture(&screen(&b)), Some(&a));
        assert!(f.wanted(&[screen(&c)], now).is_empty());
        assert_eq!(f.picture(&screen(&c)), Some(&a));
        f.uploaded(id, b.clone(), None);
        assert_eq!(f.picture(&screen(&c)), Some(&b));
        assert_eq!(f.wanted(&[screen(&c)], now), [(id.to_owned(), c)]);
    }

    #[test]
    fn a_small_frame_is_drawn_at_once() {
        let mut f = Frames::default();
        let small = pic(640, 360);
        assert!(f.wanted(&[screen(&small)], Instant::now()).is_empty());
        assert_eq!(f.picture(&screen(&small)), Some(&small));
    }

    #[test]
    fn a_stopped_share_leaves_nothing() {
        let (mut f, now) = (Frames::default(), Instant::now());
        let (a, b) = (pic(1280, 720), pic(1280, 720));
        f.wanted(&[screen(&a)], now);
        f.uploaded("c1/screen", a, None);
        f.wanted(&[screen(&b)], now);
        f.wanted(&[], now);
        // Its answer comes late.
        f.uploaded("c1/screen", b, None);
        assert!(f.ready.is_empty() && f.loading.is_empty());
    }

    #[test]
    fn an_upload_without_an_answer_does_not_stop_the_picture() {
        let (mut f, now) = (Frames::default(), Instant::now());
        let (a, b) = (pic(1280, 720), pic(1280, 720));
        f.wanted(&[screen(&a)], now);
        assert_eq!(f.wanted(&[screen(&b)], now + GIVE_UP).len(), 1);
        f.uploaded("c1/screen", a, None);
        assert_eq!(f.picture(&screen(&b)), None);
        f.uploaded("c1/screen", b.clone(), None);
        assert_eq!(f.picture(&screen(&b)), Some(&b));
    }
}
