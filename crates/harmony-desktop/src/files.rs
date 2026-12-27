// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Attachments in view: which images to fetch for previews, what became of downloads, and
//! the limits of the chat spec (§7). Pure state; the app does the fetching and writing.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use harmony_client::chat::Limits;
use iced::widget::image::Handle;

use crate::backend::{Attachment, Backend, BackendError, Message};
use crate::images::{self, Decoded};

/// Attachments per message (spec §7).
pub const MAX_ATTACHMENTS: usize = 10;
/// When the server refuses a file for its size although the app let it through.
pub const REFUSED_AS_TOO_LARGE: &str = "That file is larger than this server takes.";
/// Larger images are not fetched for a preview, only on request.
pub const MAX_PREVIEW_BYTES: u64 = 8 * 1024 * 1024;
/// The longest side of a preview in the timeline, in pixels.
const PREVIEW_SIDE: u32 = 1024;
/// Decoded previews are kept up to this many bytes of pixels.
const PREVIEW_CACHE_BYTES: usize = 128 * 1024 * 1024;
/// How many previews are fetched at the same time.
pub const MAX_PREVIEWS_AT_ONCE: usize = 4;

pub fn is_image(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp"
    )
}

/// Why a file that is larger than the server of the conversation takes may not go.
pub fn too_large(limits: Limits) -> String {
    format!(
        "That file is larger than {} MB, the most this server takes.",
        limits.megabytes()
/// Something to attach: a file, or a picture that was pasted and has none.
#[derive(Debug, Clone, PartialEq)]
pub enum Attachable {
    Path(PathBuf),
    Bytes { name: String, data: Vec<u8> },
}

impl Attachable {
    pub fn bytes(name: &str, data: Vec<u8>) -> Self {
        Self::Bytes {
            name: name.to_owned(),
            data,
        }
    }

    pub async fn upload(self, to: Arc<dyn Backend>) -> Result<Attachment, BackendError> {
        match self {
            Self::Path(path) => to.upload_attachment(path).await,
            Self::Bytes { name, data } => to.upload_bytes(name, data).await,
        }
    }
}

impl From<PathBuf> for Attachable {
    fn from(path: PathBuf) -> Self {
        Self::Path(path)
    }
}

/// Why a file of too many bytes is not sent.
pub fn too_large(name: &str) -> String {
    format!(
        "{name} is larger than {} MB, the most this app sends.",
        MAX_ATTACHMENT_BYTES / 1024 / 1024
    )
}

/// Whether one more file may be attached to a message that has `attached` files and
/// `uploading` more on their way, in a conversation whose server has `limits`.
pub fn may_attach(
    attached: usize,
    uploading: usize,
    size: u64,
    limits: Limits,
) -> Result<(), String> {
    if attached + uploading >= MAX_ATTACHMENTS {
        return Err(format!(
            "A message can have at most {MAX_ATTACHMENTS} files."
        ));
    }
    if size > limits.max_file_bytes() {
        return Err(too_large(limits));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub enum Preview {
    Loading,
    /// Decoded for the timeline, and the file itself for the full view.
    Ready {
        thumb: Handle,
        full: Handle,
        /// More pixels than are decoded without a click.
        large: bool,
    },
    /// The decoded preview was given up for memory; the size keeps its place.
    Dropped {
        full: Handle,
        width: u32,
        height: u32,
    },
    /// Too many pixels to decode without a click.
    Large {
        full: Handle,
    },
    Failed(String),
}

impl Preview {
    /// The file, for the full view.
    pub fn full(&self) -> Option<&Handle> {
        match self {
            Self::Ready { full, .. } | Self::Dropped { full, .. } | Self::Large { full } => {
                Some(full)
            }
            Self::Loading | Self::Failed(_) => None,
        }
    }
}

/// What is left to do for a preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Work {
    Nothing,
    /// Fetch the file; whether the user asked for it.
    Fetch,
    /// Decode the held file; whether the user asked for it.
    Decode(Vec<u8>, bool),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Save {
    Saving,
    Saved(PathBuf),
    Failed(String),
}

#[derive(Debug)]
pub struct Files {
    previews: HashMap<String, Preview>,
    /// When each preview was last in view, counted by `clock`.
    shown: HashMap<String, u64>,
    clock: u64,
    /// Previews in view, which are never dropped.
    visible: HashSet<String>,
    /// Held files that are being decoded.
    decoding: HashSet<String>,
    channel: String,
    cache_bytes: usize,
    saves: HashMap<String, Save>,
}

impl Default for Files {
    fn default() -> Self {
        Self {
            previews: HashMap::new(),
            shown: HashMap::new(),
            clock: 0,
            visible: HashSet::new(),
            decoding: HashSet::new(),
            channel: String::new(),
            cache_bytes: PREVIEW_CACHE_BYTES,
            saves: HashMap::new(),
        }
    }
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
            if !a.is_stored()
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
    /// The preview came into view. A dropped one is decoded again.
    pub fn show(&mut self, id: &str) -> Work {
        self.visible.insert(id.to_owned());
        self.touch(id);
        match self.previews.get(id) {
            Some(Preview::Dropped { full, .. }) => self.decode(id, &full.clone(), false),
            _ => Work::Nothing,
        }
    }

    /// The preview left the view.
    pub fn hide(&mut self, id: &str) {
        self.visible.remove(id);
        self.touch(id);
    }

    /// Another channel is open: what was in view is gone without saying so.
    pub fn viewing(&mut self, channel: &str) {
        if self.channel != channel {
            channel.clone_into(&mut self.channel);
            self.visible.clear();
        }
    }

    pub fn is_decoding(&self, id: &str) -> bool {
        self.decoding.contains(id)
    }

    fn touch(&mut self, id: &str) {
        self.clock += 1;
        self.shown.insert(id.to_owned(), self.clock);
    }

    fn decode(&mut self, id: &str, full: &Handle, opened: bool) -> Work {
        match full {
            Handle::Bytes(_, bytes) if self.decoding.insert(id.to_owned()) => {
                Work::Decode(bytes.to_vec(), opened)
            }
            _ => Work::Nothing,
        }
    }

    /// The user asks for one image, whatever its size.
    pub fn start_one(&mut self, a: &Attachment) -> Work {
        match self.previews.get(&a.id) {
            Some(Preview::Loading | Preview::Ready { .. }) => Work::Nothing,
            Some(Preview::Large { full } | Preview::Dropped { full, .. }) => {
                let large = matches!(self.previews.get(&a.id), Some(Preview::Large { .. }));
                self.decode(&a.id, &full.clone(), large)
            }
            Some(Preview::Failed(_)) | None => {
                self.previews.insert(a.id.clone(), Preview::Loading);
                Work::Fetch
            }
        }
    }

    pub fn preview_done(&mut self, id: &str, result: Result<Picture, String>) {
        // Not waited for: from before a sign-out.
        if !matches!(self.previews.get(id), Some(Preview::Loading)) {
            return;
        }
        let p = match result {
            Ok(Picture {
                thumb,
                bytes,
                large,
            }) => {
                let full = Handle::from_bytes(bytes);
                match thumb {
                    Some(t) => Preview::Ready {
                        thumb: Handle::from_rgba(t.width, t.height, t.rgba),
                        full,
                        large,
                    },
                    None => Preview::Large { full },
                }
            }
            Err(e) => Preview::Failed(e),
        };
        self.previews.insert(id.to_owned(), p);
        self.trim();
    }

    /// A held file was decoded.
    pub fn decoded(&mut self, id: &str, result: Result<Decoded, String>) {
        if !self.decoding.remove(id) {
            return;
        }
        let Some(p) = self.previews.get(id) else {
            return;
        };
        let large = matches!(p, Preview::Large { .. });
        let Some(full) = p.full().cloned() else {
            return;
        };
        let p = match result {
            Ok(t) => Preview::Ready {
                thumb: Handle::from_rgba(t.width, t.height, t.rgba),
                full,
                large,
            },
            Err(e) => Preview::Failed(e),
        };
        self.previews.insert(id.to_owned(), p);
        self.trim();
    }

    /// Gives up decoded previews over the limit, those shown longest ago first.
    fn trim(&mut self) {
        let size = |p: &Preview| match p {
            Preview::Ready {
                thumb: Handle::Rgba { pixels, .. },
                ..
            } => pixels.len(),
            _ => 0,
        };
        let mut total: usize = self.previews.values().map(size).sum();
        if total <= self.cache_bytes {
            return;
        }
        let mut old: Vec<(u64, String)> = self
            .previews
            .iter()
            .filter(|(id, p)| size(p) > 0 && !self.visible.contains(*id))
            .map(|(id, _)| (self.shown.get(id).copied().unwrap_or(0), id.clone()))
            .collect();
        old.sort();
        for (_, id) in old {
            if total <= self.cache_bytes {
                break;
            }
            let Some(p) = self.previews.get_mut(&id) else {
                continue;
            };
            total -= size(p);
            if let Preview::Ready { thumb, full, large } = p {
                let full = full.clone();
                *p = match thumb {
                    // Decoding it again needs another click.
                    _ if *large => Preview::Large { full },
                    Handle::Rgba { width, height, .. } => Preview::Dropped {
                        full,
                        width: *width,
                        height: *height,
                    },
                    _ => continue,
                };
            }
        }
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

/// Decodes a held file for the timeline; `opened`: the user asked for it, so it may have
/// more pixels. Slow: not for the UI thread.
pub fn thumbnail(bytes: &[u8], opened: bool) -> Result<Decoded, String> {
    let max = if opened {
        images::MAX_OPENED_PIXELS
    } else {
        images::MAX_PIXELS
    };
    images::decode_limited(bytes, PREVIEW_SIDE, max)
}

/// A fetched preview: decoded for the timeline, and the file for the full view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    /// None: too many pixels to decode without a click.
    pub thumb: Option<Decoded>,
    pub bytes: Vec<u8>,
    pub large: bool,
}

/// Checks and decodes a fetched picture. Slow: not for the UI thread.
pub fn picture(bytes: Vec<u8>, opened: bool) -> Result<Picture, String> {
    let (w, h) = images::dimensions(&bytes)?;
    let pixels = u64::from(w) * u64::from(h);
    let large = pixels > images::MAX_PIXELS;
    let waits = large && !opened && pixels <= images::MAX_OPENED_PIXELS;
    let thumb = if waits {
        None
    } else {
        Some(thumbnail(&bytes, opened)?)
    };
    Ok(Picture {
        thumb,
        bytes,
        large,
    })
}

/// A name as it is shown: without the characters that are invisible or turn the text's
/// direction, which can make `x.exe` look like a PDF.
pub fn shown_name(name: &str) -> String {
    let mut out = String::new();
    let mut blank = false;
    for c in name.chars().filter(|c| !is_invisible(*c)) {
        let c = if c.is_control() { '_' } else { c };
        // Several blanks are one, so that they cannot push the ending out of sight. The
        // empty Braille pattern looks like one too.
        if c.is_whitespace() || c == '\u{2800}' {
            blank = true;
            continue;
        }
        if std::mem::take(&mut blank) && !out.is_empty() {
            out.push(' ');
        }
        out.push(c);
    }
    if out.is_empty() {
        "file".to_owned()
    } else {
        out
    }
}

/// Format and filler characters: nothing to see, but they change how the rest reads.
fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
        | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
        | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1d173}'..='\u{1d17a}'
        | '\u{e0000}'..='\u{e0fff}')
}

/// Kinds of file that only show something. Everything else may run a program, so it is not
/// opened directly.
const OPENABLE: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "avif", "heic", "mp3", "ogg", "oga",
    "opus", "wav", "flac", "m4a", "aac", "mp4", "m4v", "mov", "webm", "mkv", "avi", "pdf", "txt",
    "md", "log", "csv", "json", "yaml", "yml", "toml", "odt", "ods", "odp", "docx", "xlsx", "pptx",
    "epub", "zip", "7z", "gz", "tar", "tgz", "rar", "xz", "zst",
];

/// Whether "Open" may hand this file to the system.
pub fn may_open(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| OPENABLE.contains(&e.to_ascii_lowercase().as_str()))
}

/// The file itself, or its folder when it may not be opened.
fn open_target(path: &Path) -> PathBuf {
    match path.parent() {
        Some(dir) if !may_open(path) => dir.to_path_buf(),
        _ => path.to_path_buf(),
    }
}

/// Names that stand for a device on Windows, with any ending.
fn is_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let stem = stem.to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.chars().count() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|c: char| c.is_ascii_digit() || "¹²³".contains(c)))
}

/// Longest name in bytes. File systems take 255; the rest is room for " (2)" and the like.
const MAX_NAME: usize = 240;

/// `name` within [`MAX_NAME`], shortened before the ending.
fn shortened(name: &str) -> String {
    if name.len() <= MAX_NAME {
        return name.to_owned();
    }
    let ext = match name.rfind('.') {
        Some(i) if i > 0 && name.len() - i <= 32 => &name[i..],
        _ => "",
    };
    let mut end = MAX_NAME - ext.len();
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    // Not a dot or blank before the ending, or at the end.
    format!("{}{ext}", name[..end].trim_end_matches(['.', ' ']))
}

/// A file name that is safe to create in a folder: no directories, no hidden or empty names.
pub fn safe_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let cleaned: String = shown_name(base)
        .chars()
        .map(|c| if ":<>\"|?*".contains(c) { '_' } else { c })
        .collect();
    // Windows drops dots and spaces at the end, which would change the type.
    let cleaned = shortened(
        cleaned
            .trim()
            .trim_start_matches('.')
            .trim_end_matches(['.', ' ']),
    );
    if cleaned.is_empty() {
        "file".to_owned()
    } else if is_reserved(&cleaned) {
        format!("_{cleaned}")
    } else {
        cleaned
    }
}

/// Marks a saved file as coming from the internet, so that Windows warns before it runs.
#[cfg_attr(not(windows), allow(clippy::unused_async))]
pub async fn mark_downloaded(path: &Path) {
    #[cfg(windows)]
    {
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        // Not every file system has such streams.
        let _ = tokio::fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n").await;
    }
    #[cfg(not(windows))]
    let _ = path;
}

/// `dir/name`, then `dir/name (2)` and so on.
fn numbered(dir: &Path, name: &str) -> impl Iterator<Item = PathBuf> {
    let name = safe_file_name(name);
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (name[..i].to_owned(), name[i..].to_owned()),
        _ => (name.clone(), String::new()),
    };
    let dir = dir.to_path_buf();
    std::iter::once(dir.join(&name))
        .chain((2..10_000).map(move |n| dir.join(format!("{stem} ({n}){ext}"))))
}

/// Where files are saved: the user's Downloads folder.
pub fn downloads_dir() -> PathBuf {
    dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Starts the system's opener for a saved file, or for its folder (see [`may_open`]). Never
/// waits for it.
pub fn open_file(path: &Path) -> Result<(), String> {
    open::that_detached(open_target(path)).map_err(|e| format!("Cannot open the file ({e})."))
}

/// Opens a link with the system's browser (or handler of the scheme). Never waits for it.
pub fn open_url(url: &str) -> Result<(), String> {
    open::that_detached(url).map_err(|e| format!("Cannot open the link ({e})."))
}

/// Writes `bytes` to a new file in `dir` and returns its path. Nothing is overwritten.
pub async fn write_new(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    use tokio::io::AsyncWriteExt as _;
    tokio::fs::create_dir_all(dir)
        .await
        .map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
    let cannot = |path: &Path, e| format!("Cannot save {}: {e}", path.display());
    for path in numbered(dir, name) {
        // `create_new` takes no name that is in use, also not by a link, and has no gap
        // between the check and the write.
        let mut file = match tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(cannot(&path, e)),
        };
        file.write_all(bytes).await.map_err(|e| cannot(&path, e))?;
        file.flush().await.map_err(|e| cannot(&path, e))?;
        drop(file);
        mark_downloaded(&path).await;
        return Ok(path);
    }
    Err(format!("Cannot save {name}: too many files of that name."))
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
            device: None,
            sticker: None,
            thread: None,
            webhook: None,
            command: None,
        }
    }

    #[test]
    fn the_spec_limits_are_enforced() {
        let default = Limits::default();
        assert!(may_attach(0, 0, 1, default).is_ok());
        assert!(may_attach(9, 0, 1, default).is_ok());
        assert!(may_attach(10, 0, 1, default).is_err());
        assert!(
            may_attach(8, 2, 1, default).is_err(),
            "uploads on their way count"
        );
        // What a server that names no limit took before still goes.
        assert!(may_attach(0, 0, 26_208_000, default).is_ok());
        assert!(may_attach(0, 0, 26_208_001, default).is_err());
        // The server's limit: a file exactly at it, and one byte over.
        let raised = Limits {
            attachment_bytes: 52_494_336,
        };
        let max = raised.max_file_bytes();
        assert!(may_attach(0, 0, max, raised).is_ok());
        assert_eq!(
            may_attach(0, 0, max + 1, raised).unwrap_err(),
            "That file is larger than 50 MB, the most this server takes."
        );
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
        assert_eq!(
            f.start_one(&att("huge", "image/png", MAX_PREVIEW_BYTES + 1)),
            Work::Fetch
        );
        assert_eq!(f.start_one(&att("huge", "image/png", 1)), Work::Nothing);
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
    fn a_preview_is_decoded_small_and_keeps_the_file_for_the_full_view() {
        let img = image::RgbaImage::new(3000, 1500);
        let mut out = std::io::Cursor::new(vec![]);
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        let bytes = out.into_inner();
        let p = picture(bytes.clone(), false).unwrap();
        let thumb = p.thumb.unwrap();
        assert_eq!((thumb.width, thumb.height), (1024, 512));
        assert_eq!(p.bytes, bytes);
        assert!(picture(b"not an image".to_vec(), false).is_err());
    }

    /// A fetched picture of `side` x `side` pixels, as far as the cache can tell.
    fn fetched(f: &mut Files, id: &str, side: u32) {
        assert_eq!(f.start_one(&att(id, "image/png", 1)), Work::Fetch);
        let thumb = images::Decoded {
            width: side,
            height: side,
            rgba: vec![0; (side * side * 4) as usize],
        };
        f.preview_done(
            id,
            Ok(Picture {
                thumb: Some(thumb),
                bytes: id.as_bytes().to_vec(),
                large: false,
            }),
        );
    }

    fn held(f: &Files, id: &str) -> bool {
        matches!(f.preview(id), Some(Preview::Dropped { width: 10, .. }))
    }

    #[test]
    fn only_so_many_decoded_previews_are_kept() {
        // Room for two of 10 x 10.
        let mut f = Files {
            cache_bytes: 900,
            ..Files::default()
        };
        fetched(&mut f, "a", 10);
        fetched(&mut f, "b", 10);
        // "a" was shown after "b".
        for id in ["b", "a"] {
            assert_eq!(f.show(id), Work::Nothing);
            f.hide(id);
        }
        // "c" comes into view before it has arrived.
        assert_eq!(f.show("c"), Work::Nothing);
        fetched(&mut f, "c", 10);
        assert!(held(&f, "b") && !held(&f, "a") && !held(&f, "c"));
        // Shown again: decoded again from the file that is held, once.
        assert_eq!(f.show("b"), Work::Decode(b"b".to_vec(), false));
        assert_eq!(f.show("b"), Work::Nothing);
        let thumb = images::Decoded {
            width: 10,
            height: 10,
            rgba: vec![0; 400],
        };
        f.decoded("b", Ok(thumb));
        assert!(matches!(f.preview("b"), Some(Preview::Ready { .. })));
        assert!(held(&f, "a"), "the oldest one not in view went");
        assert!(!held(&f, "b") && !held(&f, "c"));
    }

    #[test]
    fn previews_in_view_are_not_dropped() {
        let mut f = Files {
            cache_bytes: 100,
            ..Files::default()
        };
        fetched(&mut f, "a", 10);
        assert!(held(&f, "a"));
        assert!(matches!(f.show("a"), Work::Decode(..)));
        let thumb = images::Decoded {
            width: 10,
            height: 10,
            rgba: vec![0; 400],
        };
        f.decoded("a", Ok(thumb));
        assert!(matches!(f.preview("a"), Some(Preview::Ready { .. })));
        // Another channel: nothing of this one is in view any more.
        f.viewing("elsewhere");
        fetched(&mut f, "b", 10);
        assert!(held(&f, "a"));
    }

    #[test]
    fn a_photo_over_the_limit_waits_for_show() {
        use image::ImageFormat::Png;
        let bytes = images::limit_tests::encoded(7000, 6000, Png);
        let p = picture(bytes.clone(), false).unwrap();
        assert!(p.thumb.is_none() && p.large);
        let mut f = Files::default();
        let photo = att("big", "image/png", 1);
        assert_eq!(f.start_previews(&[msg(vec![photo.clone()])]).len(), 1);
        f.preview_done("big", Ok(p));
        assert!(matches!(f.preview("big"), Some(Preview::Large { .. })));
        assert_eq!(f.show("big"), Work::Nothing, "not without a click");
        assert_eq!(f.start_one(&photo), Work::Decode(bytes.clone(), true));
        assert_eq!(f.start_one(&photo), Work::Nothing);
        f.decoded("big", thumbnail(&bytes, true));
        assert!(matches!(f.preview("big"), Some(Preview::Ready { .. })));
        // Dropped later, it waits for a click again.
        f.hide("big");
        f.cache_bytes = 0;
        fetched(&mut f, "other", 10);
        assert!(matches!(f.preview("big"), Some(Preview::Large { .. })));

        // Over 110 megapixels not even a click decodes it.
        let huge = images::limit_tests::claims(12_000, 10_000);
        for opened in [false, true] {
            let e = picture(huge.clone(), opened).unwrap_err();
            assert!(e.contains("too large"), "{e}");
        }
    }

    #[test]
    fn a_preview_that_arrives_late_is_dropped() {
        let mut f = Files::default();
        f.preview_done("old", Err("gone".into()));
        assert!(f.preview("old").is_none());
    }

    #[test]
    fn invisible_characters_cannot_hide_the_real_ending() {
        assert_eq!(shown_name("Invoice_\u{202e}fdp.exe"), "Invoice_fdp.exe");
        assert_eq!(shown_name("a\u{2066}b\u{200b}c\u{feff}.txt"), "abc.txt");
        assert_eq!(shown_name("a\nb.txt"), "a_b.txt");
        assert_eq!(safe_file_name("Invoice_\u{202e}fdp.exe"), "Invoice_fdp.exe");
    }

    #[test]
    fn names_windows_reads_differently_are_changed() {
        assert_eq!(safe_file_name("a.txt:b"), "a.txt_b");
        assert_eq!(safe_file_name("a.exe. . "), "a.exe");
        assert_eq!(safe_file_name("CON"), "_CON");
        assert_eq!(safe_file_name("nul.tar.gz"), "_nul.tar.gz");
        assert_eq!(safe_file_name("lpt1.txt"), "_lpt1.txt");
        assert_eq!(safe_file_name("console.txt"), "console.txt");
    }

    #[test]
    fn only_harmless_types_are_opened() {
        for name in ["a.png", "a.PDF", "b.tar.gz", "c.mp4", "d.txt"] {
            let path = Path::new("/d").join(name);
            assert!(may_open(&path), "{name}");
            assert_eq!(open_target(&path), path);
        }
        for name in [
            "a.exe",
            "a.pdf.EXE",
            "a.bat",
            "a.lnk",
            "a.js",
            "a.desktop",
            "a.sh",
            "a.msi",
            "a.docm",
            "a.html",
            "a.unknown",
            "README",
        ] {
            let path = Path::new("/d").join(name);
            assert!(!may_open(&path), "{name}");
            assert_eq!(open_target(&path), Path::new("/d"), "{name}: its folder");
        }
    }

    #[test]
    fn saving_counts_up_from_the_name() {
        let names = |name| numbered(Path::new("/d"), name).take(3).collect::<Vec<_>>();
        let d = |n: &str| Path::new("/d").join(n);
        assert_eq!(names("a.txt"), [d("a.txt"), d("a (2).txt"), d("a (3).txt")]);
        assert_eq!(names("noext")[1], d("noext (2)"));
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

    #[cfg(unix)]
    #[tokio::test]
    async fn saving_does_not_write_through_a_dangling_link() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("elsewhere.desktop");
        std::os::unix::fs::symlink(&target, tmp.path().join("notes.txt")).unwrap();
        let path = write_new(tmp.path(), "notes.txt", b"x").await.unwrap();
        assert_eq!(path, tmp.path().join("notes (2).txt"));
        assert!(!target.exists());
    }

    #[tokio::test]
    async fn saves_of_one_name_at_once_each_get_their_own_file() {
        let tmp = tempfile::tempdir().unwrap();
        let bodies: Vec<Vec<u8>> = (0..8u8).map(|n| vec![n]).collect();
        let saved = iced::futures::future::join_all(
            bodies.iter().map(|b| write_new(tmp.path(), "same.txt", b)),
        )
        .await;
        for (path, body) in saved.into_iter().zip(&bodies) {
            assert_eq!(&std::fs::read(path.unwrap()).unwrap(), body);
        }
    }

    #[test]
    fn blanks_cannot_push_the_ending_out_of_sight() {
        for blank in [" ", "\u{a0}", "\u{2800}", "\u{3000}"] {
            let name = format!("photo.png{}.exe", blank.repeat(200));
            assert_eq!(shown_name(&name), "photo.png .exe", "{blank:?}");
            assert_eq!(safe_file_name(&name), "photo.png .exe", "{blank:?}");
        }
        assert_eq!(shown_name("\u{200b}\u{2800}\u{feff}"), "file");
    }

    #[test]
    fn a_long_name_is_shortened_and_keeps_its_ending() {
        for stem in ["a".repeat(400), "\u{e9}".repeat(300)] {
            let name = safe_file_name(&format!("{stem}.pdf"));
            assert!(name.len() <= 240, "{name}");
            assert_eq!(Path::new(&name).extension(), Some("pdf".as_ref()), "{name}");
        }
        assert!(safe_file_name(&format!("x.{}", "y".repeat(400))).len() <= 240);
        assert_eq!(safe_file_name("COM\u{b9}.txt"), "_COM\u{b9}.txt");
        assert_eq!(safe_file_name("lpt\u{b3}"), "_lpt\u{b3}");
    }
}
