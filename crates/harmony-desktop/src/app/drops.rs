// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Files dragged onto the window: which composer they are for, the hint there, and the drop.
//! X11, Windows and macOS report a drag through winit, without a position; Wayland through
//! `harmony_drop`, with one, because the window hears nothing of the pointer during a drag.

use iced::advanced::widget::operation::Outcome;
use iced::advanced::widget::{Id, Operation, operate};
use iced::{Point, Rectangle};

use super::paste::Place;
use super::*;

/// Where dropped files go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropTarget {
    /// The picture of the open dialog.
    Picture,
    /// An extra lane.
    Lane(u32),
    Thread,
    Main,
}

/// The drag over the window.
#[derive(Debug, Default)]
pub struct DropUi {
    held: bool,
    /// Where the files would go: the hint shows there.
    pub target: Option<DropTarget>,
}

/// What a drop under Wayland gives.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
#[derive(Debug, Clone)]
pub enum Dropped {
    Paths(Vec<PathBuf>),
    /// The key of a transfer by the `FileTransfer` portal.
    Portal(String),
}

/// The files of a drop, and whether a folder was among them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Files {
    pub paths: Vec<PathBuf>,
    pub folder: bool,
}

#[derive(Debug, Clone)]
pub enum DropMsg {
    /// Files are held over the window; Wayland says where.
    Over(Option<Point>),
    /// What is under them.
    At(DropTarget),
    Left,
    /// They were let go (Wayland; winit's drops are [`Msg::FileDropped`]).
    #[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
    Let(Point, Dropped),
    /// They can be read now, and are for this box, wherever it stands by then; without one for
    /// the picture of the dialog.
    Ready(Option<Place>, Result<Files, String>),
    /// The window is there: listen to its drags.
    #[cfg(all(unix, not(target_os = "macos")))]
    Listen(window::Id),
    #[cfg(all(unix, not(target_os = "macos")))]
    Listening(Arc<harmony_drop::Listener>),
}

impl From<DropMsg> for Msg {
    fn from(m: DropMsg) -> Self {
        Msg::Drop(m)
    }
}

/// The events of the window that have to do with drags.
pub(super) fn window_event(event: &iced::Event, id: window::Id) -> Option<Msg> {
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    let _ = id;
    let iced::Event::Window(event) = event else {
        return None;
    };
    match event {
        window::Event::FileHovered(_) => Some(DropMsg::Over(None).into()),
        window::Event::FilesHoveredLeft => Some(DropMsg::Left.into()),
        #[cfg(all(unix, not(target_os = "macos")))]
        window::Event::Opened { .. } => Some(DropMsg::Listen(id).into()),
        // The app closes itself, so that the listener ends before the connection it uses
        // (`exit_on_close_request` in main.rs).
        #[cfg(all(unix, not(target_os = "macos")))]
        window::Event::CloseRequested => Some(Msg::Quit),
        _ => None,
    }
}

/// Finds the lane or panel at a point of the window.
struct Under {
    point: Point,
    places: Vec<(Id, DropTarget)>,
    found: DropTarget,
}

impl Operation<DropTarget> for Under {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<DropTarget>)) {
        operate(self);
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if let Some((_, target)) = self.places.iter().find(|(place, _)| Some(place) == id)
            && bounds.contains(self.point)
        {
            self.found = *target;
        }
    }

    fn finish(&self) -> Outcome<DropTarget> {
        Outcome::Some(self.found)
    }
}

pub(super) const NO_FOLDERS: &str = "Folders cannot be attached yet. Drop a file.";

/// Leaves out folders, which cannot be attached. Asks the disk, so not for the UI thread.
pub(super) fn sorted(paths: Vec<PathBuf>) -> Files {
    // A path that cannot be looked at is tried: the upload says what is wrong with it.
    let (folders, paths): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| p.is_dir());
    Files {
        paths,
        folder: !folders.is_empty(),
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
async fn from_portal(key: &str) -> Result<Vec<PathBuf>, String> {
    let ask = async {
        let portal = ashpd::documents::FileTransfer::new().await?;
        portal.retrieve_files(key).await
    };
    let paths = ask.await.map_err(|e| e.to_string())?;
    Ok(paths.into_iter().map(PathBuf::from).collect())
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
async fn from_portal(_: &str) -> Result<Vec<PathBuf>, String> {
    Err("there is no file portal here".into())
}

pub(super) async fn read(what: Dropped) -> Result<Files, String> {
    let paths = match what {
        Dropped::Paths(paths) => paths,
        Dropped::Portal(key) => from_portal(&key).await?,
    };
    tokio::task::spawn_blocking(|| sorted(paths))
        .await
        .map_err(|e| e.to_string())
}

impl App {
    /// Where files dropped now go, by what the pointer was over last.
    pub(super) fn drop_target(&mut self) -> Option<DropTarget> {
        if self.picture_form().is_some() {
            return Some(DropTarget::Picture);
        }
        let chat = self.chat.as_ref()?;
        if !matches!(self.screen, Screen::Main) {
            return None;
        }
        Some(if let Some(id) = self.extras.hover {
            DropTarget::Lane(id)
        } else if self.thread_ui.hover && chat.threads.open.is_some() {
            DropTarget::Thread
        } else {
            DropTarget::Main
        })
    }

    /// Where files dropped at `point` go, by where things are in the window.
    fn drop_target_at(&mut self, point: Point) -> Task<DropTarget> {
        match self.drop_target() {
            None => Task::none(),
            Some(DropTarget::Picture) => Task::done(DropTarget::Picture),
            Some(_) => operate(Under {
                point,
                places: self
                    .extras
                    .list
                    .iter()
                    .map(|x| (crate::extras::lane_id(x.id), DropTarget::Lane(x.id)))
                    .chain([(crate::threads::PANEL.into(), DropTarget::Thread)])
                    .collect(),
                found: DropTarget::Main,
            }),
        }
    }

    /// Every message box on screen, and what it is for.
    fn places(&self) -> Vec<(DropTarget, Place)> {
        let lanes = self.extras.list.iter().map(|x| DropTarget::Lane(x.id));
        [DropTarget::Main, DropTarget::Thread]
            .into_iter()
            .chain(lanes)
            .filter_map(|t| Some((t, self.place(t)?)))
            .collect()
    }

    /// Shows the hint at `target`, and nowhere else.
    fn hint_drop(&mut self, target: Option<DropTarget>) {
        self.drops.target = target;
        if let Some(form) = self.picture_form() {
            form.drop = target == Some(DropTarget::Picture);
        }
    }

    pub(super) fn drag_ended(&mut self) {
        self.drops.held = false;
        self.hint_drop(None);
    }

    /// Dropped files become the picture of the dialog, or attachments of the target.
    pub(super) fn drop_files(&mut self, target: DropTarget, paths: Vec<PathBuf>) -> Task<Msg> {
        match target {
            DropTarget::Picture => {
                // A picture dropped on the avatar or icon dialog is the choice.
                let (Some(f), Some(path)) = (self.picture_form(), paths.into_iter().next()) else {
                    return Task::none();
                };
                f.error = None;
                Task::perform(
                    async move { crate::picker::load_image(path).await.map(Some) },
                    Msg::ImagePicked,
                )
            }
            DropTarget::Lane(id) => self.attach_extra_paths(id, paths),
            DropTarget::Thread => self.attach_thread_paths(paths),
            DropTarget::Main => self.attach_paths(paths),
        }
    }

    /// Ends the app. The drag listener goes first: it uses the window's connection.
    pub(super) fn quit(&mut self) -> Task<Msg> {
        #[cfg(all(unix, not(target_os = "macos")))]
        drop(self.drop_listener.take());
        iced::exit()
    }

    pub(super) fn update_drops(&mut self, msg: DropMsg) -> Task<Msg> {
        match msg {
            DropMsg::Over(point) => {
                self.drops.held = true;
                if let Some(point) = point {
                    return self.drop_target_at(point).map(|t| DropMsg::At(t).into());
                }
                let target = self.drop_target();
                self.hint_drop(target);
            }
            // The answer may come after the drag has ended.
            DropMsg::At(target) if self.drops.held => self.hint_drop(Some(target)),
            DropMsg::At(_) => {}
            DropMsg::Left => self.drag_ended(),
            DropMsg::Let(point, what) => {
                self.drag_ended();
                // The boxes as they are now: another conversation may be opened meanwhile.
                let places = self.places();
                let mut what = Some(what);
                return self.drop_target_at(point).then(move |target| {
                    let Some(what) = what.take() else {
                        return Task::none();
                    };
                    let place = places.iter().find(|(t, _)| *t == target);
                    let place = place.map(|(_, place)| place.clone());
                    if place.is_none() && target != DropTarget::Picture {
                        return Task::none();
                    }
                    Task::perform(read(what), move |r| DropMsg::Ready(place.clone(), r).into())
                });
            }
            DropMsg::Ready(place, Ok(files)) => {
                let target = match place {
                    None => Some(DropTarget::Picture),
                    Some(place) => self.target_of(&place),
                };
                let Some(target) = target else {
                    return Task::none();
                };
                if files.folder {
                    self.toast(NO_FOLDERS);
                }
                return self.drop_files(target, files.paths);
            }
            DropMsg::Ready(_, Err(e)) => {
                self.toast(format!("Could not read the dropped files: {e}"));
            }
            #[cfg(all(unix, not(target_os = "macos")))]
            DropMsg::Listen(id) => return listen(id),
            #[cfg(all(unix, not(target_os = "macos")))]
            DropMsg::Listening(listener) => self.drop_listener = Some(listener),
        }
        Task::none()
    }
}

/// Listens to the drags over a window, if it is a Wayland one.
#[cfg(all(unix, not(target_os = "macos")))]
fn listen(id: window::Id) -> Task<Msg> {
    let sandboxed = std::path::Path::new("/.flatpak-info").exists();
    let (tx, rx) = iced::futures::channel::mpsc::unbounded();
    let mut rx = Some(rx);
    window::run(id, move |window| {
        harmony_drop::listen(window, sandboxed, move |event| {
            let _ = tx.unbounded_send(event);
        })
        .map(Arc::new)
    })
    .then(move |listener| {
        let (Some(listener), Some(rx)) = (listener, rx.take()) else {
            return Task::none();
        };
        Task::done(DropMsg::Listening(listener).into())
            .chain(Task::stream(rx.map(|event| from_wayland(event).into())))
    })
}

#[cfg(all(unix, not(target_os = "macos")))]
fn from_wayland(event: harmony_drop::Event) -> DropMsg {
    use harmony_drop::Event as E;
    match event {
        E::Over { x, y } => DropMsg::Over(Some(Point::new(x, y))),
        E::Left => DropMsg::Left,
        E::Dropped { x, y, what } => DropMsg::Let(Point::new(x, y), what.into()),
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
impl From<harmony_drop::Dropped> for Dropped {
    fn from(what: harmony_drop::Dropped) -> Self {
        match what {
            harmony_drop::Dropped::Files(paths) => Self::Paths(paths),
            harmony_drop::Dropped::Portal(key) => Self::Portal(key),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extras::{ExtraMsg, lane_id};

    /// An app with the lanes of channels "b" and "c" beside channel "a".
    fn app() -> (App, Vec<u32>) {
        let mut app = super::super::extras::tests::app();
        app.screen = Screen::Main;
        for ch in ["b", "c"] {
            let _ = app.update(Msg::OpenBeside(super::super::extras::tests::nav(ch)));
        }
        let ids = app.lanes.extras().iter().map(|e| e.0).collect();
        (app, ids)
    }

    fn at(ch: &str) -> Place {
        Place::Chat(super::super::extras::tests::nav(ch))
    }

    fn drops(app: &mut App, msg: DropMsg) -> Task<Msg> {
        app.update(msg.into())
    }

    #[test]
    fn the_lane_under_the_point_is_found_by_where_it_is_drawn() {
        use iced::advanced::widget::Tree;
        use iced::advanced::{Layout, layout};
        use iced::widget::{column, container, row, space};
        use iced::{Element, Size, Theme};

        let place = |id: Id, w: f32| container(space().width(w).height(100)).id(id);
        // The chat (200 wide), an extra lane over the thread panel, another extra lane.
        let mut view: Element<'_, (), Theme, ()> = row![
            space().width(200).height(200),
            column![
                place(lane_id(3), 100.0),
                place(crate::threads::PANEL.into(), 100.0)
            ],
            place(lane_id(4), 50.0),
        ]
        .into();
        let mut tree = Tree::new(&view);
        let limits = layout::Limits::new(Size::ZERO, Size::new(1000.0, 1000.0));
        let node = view.as_widget_mut().layout(&mut tree, &(), &limits);
        let mut at = |x: f32, y: f32| {
            let mut op = Under {
                point: Point::new(x, y),
                places: vec![
                    (lane_id(3), DropTarget::Lane(3)),
                    (lane_id(4), DropTarget::Lane(4)),
                    (crate::threads::PANEL.into(), DropTarget::Thread),
                ],
                found: DropTarget::Main,
            };
            view.as_widget_mut().operate(
                &mut tree,
                Layout::new(&node),
                &(),
                &mut iced::advanced::widget::operation::black_box(&mut op),
            );
            op.found
        };
        assert_eq!(at(199.0, 50.0), DropTarget::Main);
        assert_eq!(at(201.0, 50.0), DropTarget::Lane(3));
        assert_eq!(at(201.0, 150.0), DropTarget::Thread);
        assert_eq!(at(301.0, 50.0), DropTarget::Lane(4));
        assert_eq!(at(301.0, 150.0), DropTarget::Main);
    }

    #[test]
    fn without_a_position_the_hint_shows_where_the_file_will_go() {
        let (mut app, ids) = app();
        let _ = drops(&mut app, DropMsg::Over(None));
        assert_eq!(app.drops.target, Some(DropTarget::Main));
        let _ = app.update(Msg::Extra(ExtraMsg::Hover(ids[1], true)));
        let _ = drops(&mut app, DropMsg::Over(None));
        assert_eq!(app.drops.target, Some(DropTarget::Lane(ids[1])));
        let _ = app.update(Msg::FileDropped("/tmp/a.png".into()));
        assert_eq!(app.drops.target, None, "the drop ends the hint");
        assert_eq!(app.extras.get(ids[1]).unwrap().ui.uploading, 1);
    }

    #[test]
    fn with_a_position_the_window_is_asked_and_an_old_hover_does_not_count() {
        let (mut app, ids) = app();
        let _ = app.update(Msg::Extra(ExtraMsg::Hover(ids[1], true)));
        let task = drops(&mut app, DropMsg::Over(Some(Point::new(5.0, 5.0))));
        assert_eq!(task.units(), 1);
        assert_eq!(app.drops.target, None, "nothing is known yet");
        let _ = drops(&mut app, DropMsg::At(DropTarget::Lane(ids[0])));
        assert_eq!(app.drops.target, Some(DropTarget::Lane(ids[0])));
        let _ = drops(&mut app, DropMsg::Left);
        assert_eq!(app.drops.target, None);
        // The answer to the last position comes after the drag has left.
        let _ = drops(&mut app, DropMsg::At(DropTarget::Main));
        assert_eq!(app.drops.target, None);
    }

    #[test]
    fn the_files_of_a_drop_go_where_it_was_let_go() {
        let (mut app, ids) = app();
        let _ = app.update(Msg::Extra(ExtraMsg::Hover(ids[1], true)));
        let files = Files {
            paths: vec!["/tmp/a.png".into(), "/tmp/b.png".into()],
            folder: false,
        };
        let _ = drops(&mut app, DropMsg::Ready(Some(at("a")), Ok(files)));
        assert_eq!(app.uploading, 2);
        assert_eq!(app.extras.get(ids[1]).unwrap().ui.uploading, 0);
        assert!(app.toast.is_none());
    }

    #[test]
    fn a_drop_stays_with_its_conversation_when_another_is_opened() {
        let (mut app, ids) = app();
        let files = || {
            Ok(Files {
                paths: vec!["/tmp/a.png".into()],
                folder: true,
            })
        };
        let places = app.places();
        assert_eq!(places[0], (DropTarget::Main, at("a")));
        assert_eq!(places[2], (DropTarget::Lane(ids[1]), at("c")));
        // The disk took its time, and the main chat shows another conversation by then.
        app.chat.as_mut().unwrap().nav = super::super::extras::tests::nav("d");
        let _ = drops(&mut app, DropMsg::Ready(Some(at("a")), files()));
        assert_eq!(app.uploading, 0);
        assert!(app.toast.is_none());
        let thread = Place::Thread(crate::backend::ThreadId::new("t"));
        let _ = drops(&mut app, DropMsg::Ready(Some(thread), files()));
        assert_eq!(app.uploading, 0);
        // It is followed to where it stands.
        let _ = drops(&mut app, DropMsg::Ready(Some(at("c")), files()));
        assert_eq!(app.extras.get(ids[1]).unwrap().ui.uploading, 1);
    }

    #[test]
    fn a_folder_is_not_attached_and_that_is_said() {
        let (mut app, _) = app();
        let files = Files {
            paths: vec!["/tmp/a.png".into()],
            folder: true,
        };
        let _ = drops(&mut app, DropMsg::Ready(Some(at("a")), Ok(files)));
        assert_eq!(app.uploading, 1);
        assert!(app.toast.as_ref().unwrap().0.contains("Folders"));
    }

    #[tokio::test]
    async fn folders_are_told_from_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a b.txt");
        std::fs::write(&file, "x").unwrap();
        let gone = dir.path().join("gone");
        let paths = vec![dir.path().to_path_buf(), file.clone(), gone.clone()];
        let files = read(Dropped::Paths(paths)).await.unwrap();
        assert!(files.folder);
        assert_eq!(files.paths, [file, gone]);
    }

    #[test]
    fn a_picture_dialog_takes_the_drop_wherever_it_is() {
        let (mut app, _) = app();
        app.dialog = Some(Dialog::Avatar(Form::default()));
        let _ = drops(&mut app, DropMsg::Over(None));
        assert_eq!(app.drops.target, Some(DropTarget::Picture));
        assert!(app.picture_form().unwrap().drop);
        let _ = drops(&mut app, DropMsg::Left);
        assert!(!app.picture_form().unwrap().drop);
    }

    #[test]
    fn nothing_takes_files_before_signing_in() {
        let (mut app, _) = app();
        app.screen = Screen::Boot;
        let _ = drops(&mut app, DropMsg::Over(None));
        assert_eq!(app.drops.target, None);
        let task = drops(&mut app, DropMsg::Over(Some(Point::ORIGIN)));
        assert_eq!(task.units(), 0);
    }
}
