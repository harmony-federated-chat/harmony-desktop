// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Choosing files with the system's file dialog (the XDG desktop portal; KDE shows its own
//! dialog). The dialog itself sits behind [`FilePicker`], so the rules around it (size limits,
//! what happens on cancel) are plain async functions that tests drive with a [`FixedPicker`].

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use iced::futures::future::BoxFuture;

use crate::files::{self, may_attach};
use harmony_client::chat::Limits;

/// Avatars and community icons (the server's limit for images).
pub const MAX_IMAGE_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickError {
    /// No file dialog can be shown here (no desktop portal on the session bus).
    Unavailable(String),
    /// The chosen file cannot be used; the text says why.
    Invalid(String),
}

impl fmt::Display for PickError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Self::Unavailable(m) | Self::Invalid(m)) = self;
        f.write_str(m)
    }
}

pub type PickFut<T> = BoxFuture<'static, Result<T, PickError>>;

/// The file dialogs the app needs. `None` or an empty list means the user cancelled.
pub trait FilePicker: Send + Sync {
    /// One picture (PNG, JPEG or WebP).
    fn pick_image(&self) -> PickFut<Option<PathBuf>>;
    /// The picture of an emoji or sticker (PNG, GIF or WebP).
    fn pick_expression(&self) -> PickFut<Option<PathBuf>> {
        self.pick_image()
    }
    /// Any number of files of any kind.
    fn pick_files(&self) -> PickFut<Vec<PathBuf>>;
    /// Where to save a file, starting in `dir` with the name `name`.
    fn save_file(&self, dir: PathBuf, name: String) -> PickFut<Option<PathBuf>>;
}

/// A picture the user chose, read and checked, ready to preview and upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChosenImage {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
    pub preview: crate::images::Decoded,
}

/// Asks for a picture and checks it: at most [`MAX_IMAGE_BYTES`], and PNG, JPEG or WebP.
/// `Ok(None)` is a cancel.
pub async fn choose_image(picker: &dyn FilePicker) -> Result<Option<ChosenImage>, PickError> {
    match picker.pick_image().await? {
        Some(path) => load_image(path).await.map(Some),
        None => Ok(None),
    }
}

/// Reads a picture from `path` and checks it (also for pictures dropped on the window).
pub async fn load_image(path: PathBuf) -> Result<ChosenImage, PickError> {
    let name = display_name(&path);
    let meta = tokio::fs::metadata(&path)
        .await
        .map_err(|e| PickError::Invalid(format!("{name}: {e}")))?;
    if meta.len() > MAX_IMAGE_BYTES {
        return Err(PickError::Invalid(format!(
            "{name} is larger than {} MB, the most a picture can be.",
            MAX_IMAGE_BYTES / 1024 / 1024
        )));
    }
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|e| PickError::Invalid(format!("{name}: {e}")))?;
    match image::guess_format(&bytes) {
        Ok(image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::WebP) => {
            checked(path, bytes).await
        }
        _ => Err(PickError::Invalid(format!(
            "{name} is not a PNG, JPEG or WebP picture."
        ))),
    }
}

/// A chosen picture with its preview. The user's own files go through the same check as
/// others', and are decoded in a worker.
pub async fn checked(path: PathBuf, bytes: Vec<u8>) -> Result<ChosenImage, PickError> {
    let name = display_name(&path);
    let invalid = move |e: String| PickError::Invalid(format!("{name} cannot be used: {e}"));
    let (bytes, preview) = tokio::task::spawn_blocking(move || {
        let preview = crate::images::decode(&bytes);
        (bytes, preview)
    })
    .await
    .map_err(|e| invalid(e.to_string()))?;
    Ok(ChosenImage {
        path,
        bytes,
        preview: preview.map_err(invalid)?,
    })
}

/// Files chosen to attach, split into those that may go and the reasons for the others.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Picked {
    pub accepted: Vec<PathBuf>,
    pub problems: Vec<String>,
}

/// Asks for files to attach to a message that already has `attached` files, with `uploading`
/// more on their way. Applies the file count and the size limit of the conversation's server.
pub async fn choose_attachments(
    picker: &dyn FilePicker,
    attached: usize,
    uploading: usize,
    limits: Limits,
) -> Result<Picked, PickError> {
    let mut out = Picked::default();
    for path in picker.pick_files().await? {
        let name = display_name(&path);
        let size = match tokio::fs::metadata(&path).await {
            Ok(m) if m.is_file() => m.len(),
            Ok(_) => {
                out.problems
                    .push(format!("{name} is a folder, not a file."));
                continue;
            }
            Err(e) => {
                out.problems.push(format!("{name}: {e}"));
                continue;
            }
        };
        match may_attach(attached + out.accepted.len(), uploading, size, limits) {
            Ok(()) => out.accepted.push(path),
            Err(e) => out.problems.push(format!("{name}: {e}")),
        }
    }
    Ok(out)
}

/// Asks where to save an attachment, offering the Downloads folder and the file's own name.
pub async fn choose_save_path(
    picker: &dyn FilePicker,
    dir: PathBuf,
    name: &str,
) -> Result<Option<PathBuf>, PickError> {
    picker.save_file(dir, files::safe_file_name(name)).await
}

fn display_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || "That file".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// A picker with fixed answers: the tests' stand-in for the dialog, and, through
/// `HARMONY_DESKTOP_FAKE_PICK`, the way screenshots in a virtual display "pick" a file.
#[derive(Default)]
pub struct FixedPicker {
    pub image: Option<PathBuf>,
    pub files: Vec<PathBuf>,
    pub save: Option<PathBuf>,
    pub unavailable: bool,
    /// What the save dialog was asked for: the folder and the name.
    pub save_asked: Mutex<Vec<(PathBuf, String)>>,
}

impl FixedPicker {
    /// Picks `path` in the dialogs that open files; the save dialog is cancelled, so a pick
    /// can never overwrite it.
    pub fn always(path: PathBuf) -> Self {
        Self {
            image: Some(path.clone()),
            files: vec![path],
            ..Self::default()
        }
    }

    fn check(&self) -> Result<(), PickError> {
        if self.unavailable {
            Err(PickError::Unavailable("no portal".into()))
        } else {
            Ok(())
        }
    }
}

impl FilePicker for FixedPicker {
    fn pick_image(&self) -> PickFut<Option<PathBuf>> {
        let r = self.check().map(|()| self.image.clone());
        Box::pin(async move { r })
    }

    fn pick_files(&self) -> PickFut<Vec<PathBuf>> {
        let r = self.check().map(|()| self.files.clone());
        Box::pin(async move { r })
    }

    fn save_file(&self, dir: PathBuf, name: String) -> PickFut<Option<PathBuf>> {
        self.save_asked.lock().unwrap().push((dir, name));
        let r = self.check().map(|()| self.save.clone());
        Box::pin(async move { r })
    }
}

/// The real dialogs: the XDG desktop portal on Linux, the native dialogs elsewhere.
pub struct PortalPicker;

/// Whether a session bus is there to reach the portal on. Without it the portal call would
/// silently answer "cancelled", and the user would never learn why nothing opened.
fn portal_reachable() -> bool {
    // Windows and macOS have native dialogs and no portal.
    if cfg!(not(any(target_os = "linux", target_os = "freebsd"))) {
        return true;
    }
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|v| !v.is_empty()) {
        return true;
    }
    std::env::var_os("XDG_RUNTIME_DIR").is_some_and(|d| Path::new(&d).join("bus").exists())
}

fn require_portal() -> Result<(), PickError> {
    if portal_reachable() {
        Ok(())
    } else {
        Err(PickError::Unavailable(
            "There is no desktop portal to show a file dialog.".into(),
        ))
    }
}

impl FilePicker for PortalPicker {
    fn pick_image(&self) -> PickFut<Option<PathBuf>> {
        Box::pin(async {
            require_portal()?;
            let file = rfd::AsyncFileDialog::new()
                .set_title("Choose a picture")
                .add_filter("Pictures", &["png", "jpg", "jpeg", "webp"])
                .pick_file()
                .await;
            Ok(file.map(|f| f.path().to_path_buf()))
        })
    }

    fn pick_expression(&self) -> PickFut<Option<PathBuf>> {
        Box::pin(async {
            require_portal()?;
            let file = rfd::AsyncFileDialog::new()
                .set_title("Choose a picture for the emoji or sticker")
                .add_filter("Pictures", &["png", "gif", "webp"])
                .pick_file()
                .await;
            Ok(file.map(|f| f.path().to_path_buf()))
        })
    }

    fn pick_files(&self) -> PickFut<Vec<PathBuf>> {
        Box::pin(async {
            require_portal()?;
            let files = rfd::AsyncFileDialog::new()
                .set_title("Attach files")
                .pick_files()
                .await;
            Ok(files
                .unwrap_or_default()
                .into_iter()
                .map(|f| f.path().to_path_buf())
                .collect())
        })
    }

    fn save_file(&self, dir: PathBuf, name: String) -> PickFut<Option<PathBuf>> {
        Box::pin(async move {
            require_portal()?;
            let file = rfd::AsyncFileDialog::new()
                .set_title("Save file")
                .set_directory(dir)
                .set_file_name(name)
                .save_file()
                .await;
            Ok(file.map(|f| f.path().to_path_buf()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    fn sized(dir: &Path, name: &str, len: u64) -> PathBuf {
        let p = dir.join(name);
        std::fs::File::create(&p).unwrap().set_len(len).unwrap();
        p
    }

    #[tokio::test]
    async fn picked_image_comes_back_with_its_bytes_for_the_preview() {
        let tmp = tempfile::tempdir().unwrap();
        // A whole picture: it is decoded for the preview.
        let png = crate::images::limit_tests::encoded(1, 1, image::ImageFormat::Png);
        let p = file(tmp.path(), "icon.png", &png);
        let picker = FixedPicker::always(p.clone());
        let got = choose_image(&picker).await.unwrap().unwrap();
        assert_eq!(got.path, p);
        assert_eq!(got.bytes, png);
        assert_eq!((got.preview.width, got.preview.height), (1, 1));
    }

    #[tokio::test]
    async fn cancelled_image_dialog_changes_nothing() {
        let picker = FixedPicker::default();
        assert_eq!(choose_image(&picker).await, Ok(None));
    }

    #[tokio::test]
    async fn image_over_two_megabytes_is_refused_before_it_is_read() {
        let tmp = tempfile::tempdir().unwrap();
        let p = sized(tmp.path(), "big.png", MAX_IMAGE_BYTES + 1);
        let err = choose_image(&FixedPicker::always(p)).await.unwrap_err();
        assert!(
            matches!(&err, PickError::Invalid(m) if m.contains("big.png") && m.contains("2 MB"))
        );
        // The limit itself is fine as far as size goes (the content is not a picture, though).
        let p = sized(tmp.path(), "edge.png", MAX_IMAGE_BYTES);
        let err = choose_image(&FixedPicker::always(p)).await.unwrap_err();
        assert!(matches!(&err, PickError::Invalid(m) if m.contains("not a PNG")));
    }

    #[tokio::test]
    async fn something_that_is_not_a_picture_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let p = file(tmp.path(), "notes.png", b"just text");
        let err = choose_image(&FixedPicker::always(p)).await.unwrap_err();
        assert!(matches!(err, PickError::Invalid(_)));
    }

    #[tokio::test]
    async fn missing_portal_is_reported_as_unavailable() {
        let picker = FixedPicker {
            unavailable: true,
            ..FixedPicker::default()
        };
        assert!(matches!(
            choose_image(&picker).await,
            Err(PickError::Unavailable(_))
        ));
        assert!(matches!(
            choose_attachments(&picker, 0, 0, Limits::default()).await,
            Err(PickError::Unavailable(_))
        ));
    }

    #[tokio::test]
    async fn attachments_are_accepted_in_order() {
        let tmp = tempfile::tempdir().unwrap();
        let a = file(tmp.path(), "a.txt", b"a");
        let b = file(tmp.path(), "b.txt", b"b");
        let picker = FixedPicker {
            files: vec![a.clone(), b.clone()],
            ..FixedPicker::default()
        };
        let got = choose_attachments(&picker, 0, 0, Limits::default())
            .await
            .unwrap();
        assert_eq!(got.accepted, vec![a, b]);
        assert!(got.problems.is_empty());
    }

    #[tokio::test]
    async fn cancelled_attach_dialog_adds_nothing() {
        let got = choose_attachments(&FixedPicker::default(), 3, 0, Limits::default())
            .await
            .unwrap();
        assert_eq!(got, Picked::default());
    }

    #[tokio::test]
    async fn attachment_over_25_megabytes_is_skipped_with_a_reason() {
        let tmp = tempfile::tempdir().unwrap();
        let big = sized(
            tmp.path(),
            "movie.mkv",
            Limits::default().max_file_bytes() + 1,
        );
        let ok = file(tmp.path(), "ok.txt", b"x");
        let picker = FixedPicker {
            files: vec![big, ok.clone()],
            ..FixedPicker::default()
        };
        let got = choose_attachments(&picker, 0, 0, Limits::default())
            .await
            .unwrap();
        assert_eq!(got.accepted, vec![ok]);
        assert_eq!(got.problems.len(), 1);
        assert!(got.problems[0].contains("movie.mkv") && got.problems[0].contains("25 MB"));
    }

    #[tokio::test]
    async fn at_most_ten_files_count_attached_and_uploading_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let paths: Vec<PathBuf> = (0..5)
            .map(|i| file(tmp.path(), &format!("f{i}.txt"), b"x"))
            .collect();
        let picker = FixedPicker {
            files: paths.clone(),
            ..FixedPicker::default()
        };
        // 6 attached + 1 uploading leaves room for three.
        let got = choose_attachments(&picker, 6, 1, Limits::default())
            .await
            .unwrap();
        assert_eq!(got.accepted, paths[..3].to_vec());
        assert_eq!(got.problems.len(), 2);
        assert!(got.problems[0].contains("at most 10"));
    }

    #[tokio::test]
    async fn a_folder_is_not_attached() {
        let tmp = tempfile::tempdir().unwrap();
        let picker = FixedPicker {
            files: vec![tmp.path().to_path_buf()],
            ..FixedPicker::default()
        };
        let got = choose_attachments(&picker, 0, 0, Limits::default())
            .await
            .unwrap();
        assert!(got.accepted.is_empty());
        assert_eq!(got.problems.len(), 1);
    }

    #[tokio::test]
    async fn save_dialog_starts_in_the_folder_with_a_safe_name() {
        let picker = FixedPicker {
            save: Some(PathBuf::from("/x/where.txt")),
            ..FixedPicker::default()
        };
        let got = choose_save_path(
            &picker,
            PathBuf::from("/home/u/Downloads"),
            "../../etc/.passwd",
        )
        .await
        .unwrap();
        assert_eq!(got, Some(PathBuf::from("/x/where.txt")));
        let asked = picker.save_asked.lock().unwrap();
        assert_eq!(asked[0].0, PathBuf::from("/home/u/Downloads"));
        assert_eq!(asked[0].1, files::safe_file_name("../../etc/.passwd"));
        assert!(!asked[0].1.contains('/'));
    }

    #[tokio::test]
    async fn cancelled_save_dialog_saves_nothing() {
        let got = choose_save_path(&FixedPicker::default(), PathBuf::from("/d"), "a.txt").await;
        assert_eq!(got, Ok(None));
    }

    #[tokio::test]
    async fn a_chosen_picture_with_too_many_pixels_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("big.png");
        std::fs::write(
            &path,
            crate::images::limit_tests::encoded(7000, 6000, image::ImageFormat::Png),
        )
        .unwrap();
        for result in [
            load_image(path.clone()).await,
            crate::expressions::load_picture(path, 1024 * 1024).await,
        ] {
            assert!(matches!(result, Err(PickError::Invalid(e)) if e.contains("too large")));
        }
    }
}
