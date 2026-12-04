// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Attachments in view: which images to fetch for previews, what became of downloads, and
//! the limits of the chat spec (§7). Pure state; the app does the fetching and writing.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use iced::widget::image::Handle;

use crate::backend::{Attachment, Message};

/// Attachments per message (spec §7).
pub const MAX_ATTACHMENTS: usize = 10;
/// Attachment size (spec §7; hosts may allow more, the desktop app sends at most this).
pub const MAX_ATTACHMENT_BYTES: u64 = 25 * 1024 * 1024;
/// Larger images are not fetched for a preview, only on request.
pub const MAX_PREVIEW_BYTES: u64 = 8 * 1024 * 1024;
/// How many previews are fetched at the same time.
pub const MAX_PREVIEWS_AT_ONCE: usize = 4;

pub fn is_image(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp"
    )
}

/// Whether one more file may be attached to a message that has `attached` files and
/// `uploading` more on their way.
pub fn may_attach(attached: usize, uploading: usize, size: u64) -> Result<(), String> {
    if attached + uploading >= MAX_ATTACHMENTS {
        return Err(format!(
            "A message can have at most {MAX_ATTACHMENTS} files."
        ));
    }
    if size > MAX_ATTACHMENT_BYTES {
        return Err(format!(
            "That file is larger than {} MB, the most a message can carry.",
            MAX_ATTACHMENT_BYTES / 1024 / 1024
        ));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub enum Preview {
    Loading,
    Ready(Handle),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Save {
    Saving,
    Saved(PathBuf),
    Failed(String),
}

#[derive(Debug, Default)]
pub struct Files {
    previews: HashMap<String, Preview>,
    saves: HashMap<String, Save>,
}

impl Files {
    pub fn preview(&self, id: &str) -> Option<&Preview> {
        self.previews.get(id)
    }

    pub fn save(&self, id: &str) -> Option<&Save> {
        self.saves.get(id)
    }

    /// The images of `messages` that should be fetched now, marked as loading. At most
    /// [`MAX_PREVIEWS_AT_ONCE`] are in flight.
    pub fn start_previews(&mut self, messages: &[Message]) -> Vec<Attachment> {
        let mut busy = self
            .previews
            .values()
            .filter(|p| matches!(p, Preview::Loading))
            .count();
        let mut out = vec![];
        // Newest first: that is what is in view.
        for a in messages
            .iter()
            .rev()
            .flat_map(|m| m.attachments.iter().rev())
        {
            if busy >= MAX_PREVIEWS_AT_ONCE {
                break;
            }
            if a.id.is_empty()
                || !is_image(&a.mime)
                || a.size > MAX_PREVIEW_BYTES
                || self.previews.contains_key(&a.id)
            {
                continue;
            }
            self.previews.insert(a.id.clone(), Preview::Loading);
            out.push(a.clone());
            busy += 1;
        }
        out
    }

    /// Fetches one image on request, whatever its size. Returns whether to fetch it.
    pub fn start_one(&mut self, a: &Attachment) -> bool {
        if matches!(
            self.previews.get(&a.id),
            Some(Preview::Loading | Preview::Ready(_))
        ) {
            return false;
        }
        self.previews.insert(a.id.clone(), Preview::Loading);
        true
    }

    pub fn preview_done(&mut self, id: &str, result: Result<Vec<u8>, String>) {
        let p = match result {
            Ok(bytes) => Preview::Ready(Handle::from_bytes(bytes)),
            Err(e) => Preview::Failed(e),
        };
        self.previews.insert(id.to_owned(), p);
    }

    /// Returns whether a download should start (not while one is running).
    pub fn begin_save(&mut self, id: &str) -> bool {
        if matches!(self.saves.get(id), Some(Save::Saving)) {
            return false;
        }
        self.saves.insert(id.to_owned(), Save::Saving);
        true
    }

    /// The save dialog was closed: forget the pending save.
    pub fn cancel_save(&mut self, id: &str) {
        self.saves.remove(id);
    }

    pub fn save_done(&mut self, id: &str, result: Result<PathBuf, String>) {
        let s = match result {
            Ok(p) => Save::Saved(p),
            Err(e) => Save::Failed(e),
        };
        self.saves.insert(id.to_owned(), s);
    }
}

/// A file name that is safe to create in a folder: no directories, no hidden or empty names.
pub fn safe_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let cleaned: String = base
        .chars()
        .map(|c| if c.is_control() { '_' } else { c })
        .collect();
    let cleaned = cleaned.trim().trim_start_matches('.').to_owned();
    if cleaned.is_empty() {
        "file".to_owned()
    } else {
        cleaned
    }
}

/// `dir/name`, or `dir/name (2)` and so on, so that nothing is overwritten.
pub fn unique_path(dir: &Path, name: &str, exists: impl Fn(&Path) -> bool) -> PathBuf {
    let name = safe_file_name(name);
    let first = dir.join(&name);
    if !exists(&first) {
        return first;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name.as_str(), ""),
    };
    (2..10_000)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !exists(p))
        .unwrap_or(first)
}

/// Where files are saved: the user's Downloads folder.
pub fn downloads_dir() -> PathBuf {
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
    let from_xdg = std::process::Command::new("xdg-user-dir")
        .arg("DOWNLOAD")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| PathBuf::from(s.trim()))
        .filter(|p| p.is_absolute() && p != &home);
    from_xdg.unwrap_or_else(|| home.join("Downloads"))
}

/// Starts the system's opener for a saved file. Never waits for it.
pub fn open_file(path: &Path) -> Result<(), String> {
    std::process::Command::new("xdg-open")
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
        .map_err(|e| format!("Cannot open the file ({e}). Is xdg-open installed?"))
}

/// Writes `bytes` to a new file in `dir` and returns its path.
pub async fn write_new(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    tokio::fs::create_dir_all(dir)
        .await
        .map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
    let path = unique_path(dir, name, Path::exists);
    tokio::fs::write(&path, bytes)
        .await
        .map_err(|e| format!("Cannot save {}: {e}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{ChannelId, Delivery, MessageId, UserId};

    fn att(id: &str, mime: &str, size: u64) -> Attachment {
        Attachment {
            id: id.into(),
            name: format!("{id}.bin"),
            size,
            mime: mime.into(),
        }
    }

    fn msg(atts: Vec<Attachment>) -> Message {
        Message {
            id: MessageId::new("m"),
            channel: ChannelId::new("c"),
            author: UserId::new("a"),
            content: String::new(),
            timestamp: 0,
            edited: false,
            reply_to: None,
            reactions: vec![],
            attachments: atts,
            delivery: Delivery::Sent,
        }
    }

    #[test]
    fn the_spec_limits_are_enforced() {
        assert!(may_attach(0, 0, 1).is_ok());
        assert!(may_attach(9, 0, 1).is_ok());
        assert!(may_attach(10, 0, 1).is_err());
        assert!(may_attach(8, 2, 1).is_err(), "uploads on their way count");
        assert!(may_attach(0, 0, MAX_ATTACHMENT_BYTES).is_ok());
        assert!(may_attach(0, 0, MAX_ATTACHMENT_BYTES + 1).is_err());
    }

    #[test]
    fn only_small_images_get_a_preview_and_only_once() {
        let mut f = Files::default();
        let m = msg(vec![
            att("img", "image/png", 1000),
            att("doc", "application/pdf", 1000),
            att("huge", "image/png", MAX_PREVIEW_BYTES + 1),
            att("", "image/png", 10),
        ]);
        let fetch = f.start_previews(std::slice::from_ref(&m));
        assert_eq!(fetch.len(), 1);
        assert_eq!(fetch[0].id, "img");
        assert!(matches!(f.preview("img"), Some(Preview::Loading)));
        assert!(f.start_previews(&[m]).is_empty(), "not fetched twice");
        assert!(f.preview("huge").is_none());
        // On request a large image is fetched too.
        assert!(f.start_one(&att("huge", "image/png", MAX_PREVIEW_BYTES + 1)));
        assert!(!f.start_one(&att("huge", "image/png", 1)));
    }

    #[test]
    fn previews_are_fetched_a_few_at_a_time_and_failures_show() {
        let mut f = Files::default();
        let many: Vec<Attachment> = (0..9)
            .map(|i| att(&format!("i{i}"), "image/png", 5))
            .collect();
        let m = msg(many);
        assert_eq!(
            f.start_previews(std::slice::from_ref(&m)).len(),
            MAX_PREVIEWS_AT_ONCE
        );
        f.preview_done("i8", Err("gone".into()));
        assert!(matches!(f.preview("i8"), Some(Preview::Failed(e)) if e == "gone"));
        // One finished: room for the next.
        let next = f.start_previews(&[m]);
        assert_eq!(next.len(), 1);
    }

    #[test]
    fn a_save_goes_saving_then_saved_or_failed() {
        let mut f = Files::default();
        assert!(f.begin_save("a"));
        assert!(!f.begin_save("a"), "no second download while one runs");
        assert_eq!(f.save("a"), Some(&Save::Saving));
        f.save_done("a", Ok(PathBuf::from("/x/a.txt")));
        assert_eq!(f.save("a"), Some(&Save::Saved(PathBuf::from("/x/a.txt"))));
        f.save_done("a", Err("disk full".into()));
        assert_eq!(f.save("a"), Some(&Save::Failed("disk full".into())));
        assert!(f.begin_save("a"), "after a failure it can be retried");
    }

    #[test]
    fn file_names_are_made_safe() {
        assert_eq!(safe_file_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_file_name("C:\\x\\a.txt"), "a.txt");
        assert_eq!(safe_file_name(".bashrc"), "bashrc");
        assert_eq!(safe_file_name("  "), "file");
        assert_eq!(safe_file_name("a\nb.txt"), "a_b.txt");
    }

    #[test]
    fn saving_never_overwrites() {
        let dir = Path::new("/d");
        let taken = [PathBuf::from("/d/a.txt"), PathBuf::from("/d/a (2).txt")];
        let exists = |p: &Path| taken.iter().any(|t| t == p);
        assert_eq!(unique_path(dir, "b.txt", exists), PathBuf::from("/d/b.txt"));
        assert_eq!(
            unique_path(dir, "a.txt", exists),
            PathBuf::from("/d/a (3).txt")
        );
        assert_eq!(
            unique_path(dir, "noext", |p| p == Path::new("/d/noext")),
            PathBuf::from("/d/noext (2)")
        );
    }

    #[tokio::test]
    async fn write_new_creates_the_folder_and_keeps_old_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sub/downloads");
        let a = write_new(&dir, "n.txt", b"one").await.unwrap();
        let b = write_new(&dir, "n.txt", b"two").await.unwrap();
        assert_ne!(a, b);
        assert_eq!(std::fs::read(&a).unwrap(), b"one");
        assert_eq!(std::fs::read(&b).unwrap(), b"two");
    }
}
