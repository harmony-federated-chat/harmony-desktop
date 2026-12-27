// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Ctrl+V in a message box: files and pictures on the clipboard are attached like dropped ones,
//! text goes in as text. The clipboard is read off the UI thread, because the program that holds
//! it may answer late or never: under Wayland by `harmony_drop`, elsewhere through `arboard`.
//! iced's own way to paste waits on the UI thread.

use harmony_client::chat::Limits;
use iced::futures::channel::oneshot;
use iced::widget::text_editor::{Action, Edit};

use super::drops::Files;
use super::*;
use crate::backend::ThreadId;
use crate::extras::ExtraMsg;
use crate::files::Attachable;
use crate::threads::ThreadMsg;

/// The box that was pasted into, wherever it stands when the clipboard has answered.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    /// The conversation's own box, in the main chat or a lane.
    Chat(Nav),
    Thread(ThreadId),
}

/// What was on the clipboard.
#[derive(Debug, Clone, PartialEq)]
pub enum Pasted {
    Files(Files),
    Picture(Attachable),
    Text(String),
    /// Nothing that can be pasted.
    Other,
    /// It could not be had, and why.
    Failed(String),
}

#[derive(Clone)]
pub enum PasteMsg {
    /// Ctrl+V in this box.
    Ask(DropTarget),
    Got(Place, Pasted),
}

/// Without the contents: what people copy is nobody's business.
impl std::fmt::Debug for PasteMsg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Ask(_) => "Ask",
            Self::Got(..) => "Got",
        })
    }
}

impl From<PasteMsg> for Msg {
    fn from(m: PasteMsg) -> Self {
        Msg::Paste(m)
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
const NO_ANSWER: &str = "Could not paste: the program it was copied in does not answer.";

/// The longest text that is pasted, in bytes.
const TEXT_MAX: usize = 1024 * 1024;
const LONG_TEXT: &str = "Could not paste: the text is longer than 1 MB. Attach it as a file.";

/// What is on the clipboard of any system but Wayland.
async fn from_system() -> Pasted {
    let (tx, rx) = oneshot::channel();
    // It may wait for the other program.
    std::thread::spawn(move || {
        let _ = tx.send(read_system());
    });
    rx.await.unwrap_or(Pasted::Other)
}

fn text(text: String) -> Pasted {
    if text.is_empty() {
        Pasted::Other
    } else if text.len() > TEXT_MAX {
        Pasted::Failed(LONG_TEXT.into())
    } else {
        Pasted::Text(text)
    }
}

fn read_system() -> Pasted {
    let Ok(mut clipboard) = arboard::Clipboard::new() else {
        return Pasted::Other;
    };
    if let Ok(paths) = clipboard.get().file_list()
        && !paths.is_empty()
    {
        return Pasted::Files(super::drops::sorted(paths));
    }
    // Word processors and spreadsheets add a picture of the text that was copied.
    if let Ok(found) = clipboard.get_text()
        && !found.is_empty()
    {
        return text(found);
    }
    match clipboard.get_image() {
        Ok(picture) => encoded(picture.width, picture.height, picture.bytes.into_owned()),
        Err(_) => Pasted::Other,
    }
}

/// A picture that comes as bare pixels, as a PNG.
fn encoded(width: usize, height: usize, rgba: Vec<u8>) -> Pasted {
    let size = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let mut data = std::io::Cursor::new(vec![]);
    let done = image::RgbaImage::from_raw(size(width), size(height), rgba)
        .is_some_and(|p| p.write_to(&mut data, image::ImageFormat::Png).is_ok());
    if done {
        Pasted::Picture(Attachable::bytes("pasted-image.png", data.into_inner()))
    } else {
        Pasted::Failed("Could not paste: the picture cannot be read.".into())
    }
}

impl App {
    pub(super) fn place(&self, target: DropTarget) -> Option<Place> {
        let chat = self.chat.as_ref()?;
        Some(match target {
            DropTarget::Main => Place::Chat(chat.nav.clone()),
            DropTarget::Lane(id) => Place::Chat(self.extras.get(id)?.nav.clone()),
            DropTarget::Thread => Place::Thread(chat.threads.open.as_ref()?.id.clone()),
            DropTarget::Picture => return None,
        })
    }

    /// Where the box of `place` is now; `None` when it is closed.
    pub(super) fn target_of(&self, place: &Place) -> Option<DropTarget> {
        let chat = self.chat.as_ref()?;
        match place {
            Place::Chat(nav) if chat.nav == *nav => Some(DropTarget::Main),
            Place::Chat(nav) => self.extras.find(nav).map(DropTarget::Lane),
            Place::Thread(id) => {
                let open = chat.threads.open.as_ref()?;
                (open.id == *id).then_some(DropTarget::Thread)
            }
        }
    }

    /// What the server of the conversation at `place` takes; a thread is on the server of the
    /// channel it is open beside.
    fn limits_of(&self, place: &Place) -> Limits {
        match (place, &self.chat) {
            (Place::Chat(nav), _) => self.limits_at(nav),
            (Place::Thread(_), Some(chat)) => self.limits_at(&chat.nav),
            (Place::Thread(_), None) => Limits::default(),
        }
    }

    /// Reads what is on the clipboard now, for a conversation whose server has `limits`.
    #[cfg_attr(any(not(unix), target_os = "macos"), allow(unused_variables))]
    fn read_clipboard(&self, limits: Limits) -> Task<Pasted> {
        #[cfg(all(unix, not(target_os = "macos")))]
        if let Some(listener) = &self.drop_listener {
            let (tx, rx) = oneshot::channel();
            let max = harmony_drop::Max {
                picture: usize::try_from(limits.max_file_bytes()).unwrap_or(usize::MAX),
                text: TEXT_MAX,
            };
            listener.paste(max, move |pasted| {
                let _ = tx.send(pasted);
            });
            return Task::perform(from_listener(rx, limits), |p| p);
        }
        Task::perform(from_system(), |p| p)
    }

    pub(super) fn update_paste(&mut self, msg: PasteMsg) -> Task<Msg> {
        match msg {
            PasteMsg::Ask(target) => {
                let Some(place) = self.place(target) else {
                    return Task::none();
                };
                self.read_clipboard(self.limits_of(&place))
                    .map(move |found| PasteMsg::Got(place.clone(), found).into())
            }
            PasteMsg::Got(place, found) => {
                let Some(target) = self.target_of(&place) else {
                    return Task::none();
                };
                let files: Vec<Attachable> = match found {
                    Pasted::Files(files) => {
                        if files.folder {
                            self.toast(super::drops::NO_FOLDERS);
                        }
                        files.paths.into_iter().map(Attachable::from).collect()
                    }
                    Pasted::Picture(picture) => vec![picture],
                    Pasted::Failed(why) => {
                        self.toast(why);
                        return Task::none();
                    }
                    Pasted::Text(text) => {
                        let action = Action::Edit(Edit::Paste(Arc::new(text)));
                        return self.update(match target {
                            DropTarget::Lane(id) => Msg::Extra(ExtraMsg::Compose(id, action)),
                            DropTarget::Thread => ThreadMsg::Compose(action).into(),
                            DropTarget::Main | DropTarget::Picture => Msg::Composer(action),
                        });
                    }
                    Pasted::Other => vec![],
                };
                if files.is_empty() {
                    return Task::none();
                }
                let (upload, editor) = match target {
                    DropTarget::Lane(id) => (
                        self.attach_extra_paths(id, files),
                        crate::extras::composer_id(id),
                    ),
                    DropTarget::Thread => {
                        (self.attach_thread_paths(files), "thread-composer".into())
                    }
                    DropTarget::Main | DropTarget::Picture => {
                        (self.attach_paths(files), "composer".into())
                    }
                };
                // The row of files that appears above the box makes it lose the focus.
                Task::batch([upload, iced::widget::operation::focus(editor)])
            }
        }
    }
}

/// The answer of the Wayland listener, with its files looked at.
#[cfg(all(unix, not(target_os = "macos")))]
async fn from_listener(answer: oneshot::Receiver<harmony_drop::Pasted>, limits: Limits) -> Pasted {
    use harmony_drop::Pasted as P;
    match answer.await {
        Ok(P::Files(what)) => match super::drops::read(what.into()).await {
            Ok(files) => Pasted::Files(files),
            Err(e) => Pasted::Failed(format!("Could not read the copied files: {e}")),
        },
        Ok(P::Picture { name, data }) => Pasted::Picture(Attachable::bytes(name, data)),
        Ok(P::TooLarge) => Pasted::Failed(crate::files::too_large(limits)),
        Ok(P::Failed) => Pasted::Failed(NO_ANSWER.into()),
        Ok(P::Text(found)) => text(found),
        Ok(P::LongText) => Pasted::Failed(LONG_TEXT.into()),
        Ok(P::Other) => Pasted::Other,
        // The listener has ended.
        Err(_) => from_system().await,
    }
}

#[cfg(test)]
mod tests {
    use super::super::extras::tests::{app as base, nav};
    use super::*;

    fn app() -> (App, u32) {
        let mut app = base();
        app.screen = Screen::Main;
        let _ = app.update(Msg::OpenBeside(nav("b")));
        let id = app.lanes.extras()[0].0;
        (app, id)
    }

    fn picture() -> Pasted {
        Pasted::Picture(Attachable::bytes("pasted-image.png", vec![1, 2]))
    }

    fn uploading(app: &App, id: u32) -> (usize, usize) {
        (app.uploading, app.extras.get(id).unwrap().ui.uploading)
    }

    #[test]
    fn a_picture_goes_to_the_box_it_was_pasted_into() {
        let (mut app, id) = app();
        let _ = app.update(PasteMsg::Got(Place::Chat(nav("b")), picture()).into());
        assert_eq!(uploading(&app, id), (0, 1));
        let _ = app.update(PasteMsg::Got(Place::Chat(nav("a")), picture()).into());
        assert_eq!(uploading(&app, id), (1, 1));
        assert_eq!(app.place(DropTarget::Lane(id)), Some(Place::Chat(nav("b"))));
        assert_eq!(app.place(DropTarget::Main), Some(Place::Chat(nav("a"))));
        // The conversation was left while the other program took its time.
        let _ = app.update(PasteMsg::Got(Place::Chat(nav("c")), picture()).into());
        let _ = app.update(PasteMsg::Got(Place::Thread(ThreadId::new("t")), picture()).into());
        assert_eq!(uploading(&app, id), (1, 1));
    }

    #[test]
    fn the_box_keeps_the_focus_when_the_row_of_files_appears() {
        let (mut app, _) = app();
        let got = |found| PasteMsg::Got(Place::Chat(nav("a")), found).into();
        // The upload, and the focus, which the new row above the box takes away.
        assert_eq!(app.update(got(picture())).units(), 2);
        let none = Pasted::Files(Files::default());
        assert_eq!(app.update(got(none)).units(), 0);
    }

    #[test]
    fn files_are_attached_and_folders_are_not() {
        let (mut app, id) = app();
        let files = Files {
            paths: vec!["/tmp/a".into(), "/tmp/b".into()],
            folder: true,
        };
        let _ = app.update(PasteMsg::Got(Place::Chat(nav("a")), Pasted::Files(files)).into());
        assert_eq!(uploading(&app, id), (2, 0));
        assert!(app.toast.as_ref().unwrap().0.contains("Folders"));
    }

    #[test]
    fn a_message_takes_no_more_than_its_ten_files() {
        let (mut app, id) = app();
        app.uploading = crate::files::MAX_ATTACHMENTS;
        let _ = app.update(PasteMsg::Got(Place::Chat(nav("a")), picture()).into());
        assert_eq!(uploading(&app, id).0, crate::files::MAX_ATTACHMENTS);
        assert!(app.toast.is_some());
    }

    #[test]
    fn text_goes_in_at_the_cursor_of_the_same_box() {
        let (mut app, id) = app();
        let mut got = |ch: &str, found| {
            let _ = app.update(PasteMsg::Got(Place::Chat(nav(ch)), found).into());
        };
        got("b", text("lane".into()));
        got("a", text("main".into()));
        got("a", Pasted::Other);
        got("c", text("gone".into()));
        assert_eq!(app.composer.text().trim(), "main");
        assert_eq!(app.extras.get(id).unwrap().ui.draft.text().trim(), "lane");
        assert_eq!(uploading(&app, id), (0, 0));
    }

    #[test]
    fn too_long_a_text_is_refused_with_the_reason() {
        assert!(matches!(text("a".repeat(TEXT_MAX)), Pasted::Text(_)));
        assert_eq!(
            text("a".repeat(TEXT_MAX + 1)),
            Pasted::Failed(LONG_TEXT.into())
        );
        assert_eq!(text(String::new()), Pasted::Other);
    }

    #[test]
    fn a_program_that_does_not_answer_is_said() {
        let (mut app, id) = app();
        let failed = Pasted::Failed("No answer.".into());
        let _ = app.update(PasteMsg::Got(Place::Chat(nav("a")), failed).into());
        assert_eq!(uploading(&app, id), (0, 0));
        assert!(app.toast.is_some());
    }

    #[test]
    fn bare_pixels_become_a_png_and_a_wrong_size_is_refused() {
        let Pasted::Picture(Attachable::Bytes { name, data }) = encoded(2, 1, vec![9; 8]) else {
            panic!("not a picture");
        };
        assert_eq!(name, "pasted-image.png");
        assert_eq!(image::load_from_memory(&data).unwrap().width(), 2);
        assert!(matches!(encoded(3, 1, vec![9; 8]), Pasted::Failed(_)));
    }

    #[test]
    fn what_was_copied_is_not_in_the_debug_text() {
        let msg = PasteMsg::Got(Place::Chat(nav("a")), text("secret".into()));
        assert!(!format!("{msg:?}").contains("secret"));
    }
}
