// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The server rail: folders, dragging, the context menu and saving the layout.

use iced::widget::operation;
use iced::widget::scrollable::AbsoluteOffset;
use iced::{Point, Task};

use crate::backend::{CommunityId, FolderId};
use crate::rail::{Place, RailItem, Target};

use super::*;
use crate::refresh::Part;

/// How far the pointer goes before a press is a drag.
const DRAG_START: f32 = 4.0;
/// How near the top or bottom of a list the pointer scrolls it.
const SCROLL_EDGE: f32 = 40.0;
/// How far one step of that scrolling goes.
const SCROLL_STEP: f32 = 10.0;
/// The width of the rail, and of the open folder's column beside it.
pub const RAIL_WIDTH: f32 = 72.0;
/// Height of the back and forward strip at the top of the rail: it moves the slots down.
pub const NAV_ROW: f32 = 28.0;

/// A press on a rail item: a click, or a drag once the pointer has moved.
#[derive(Debug, Clone)]
pub struct RailDrag {
    pub item: RailItem,
    /// Where the press was.
    pub from: Point,
    /// Where the pointer is.
    pub at: Point,
    pub moving: bool,
    /// What the pointer is over.
    pub over: Option<Target>,
}

/// The side of a slot the line for a place is drawn at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Above,
    Below,
}

/// The line, if any, that the slot of `item` shows for `place`; `folder` is the list the slot
/// is in and `last` whether it ends that list.
pub fn line_at(
    place: &Place,
    item: &RailItem,
    folder: Option<&FolderId>,
    last: bool,
) -> Option<Edge> {
    match place {
        Place::At { folder: f, before } if f.as_ref() == folder => match before {
            Some(b) => (b == item).then_some(Edge::Above),
            None => last.then_some(Edge::Below),
        },
        _ => None,
    }
}

/// What ends a press on a rail item, wherever the pointer or finger is.
pub(super) fn drag_end(event: &iced::Event) -> Option<Msg> {
    match event {
        iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) => {
            Some(Msg::RailRelease)
        }
        iced::Event::Touch(iced::touch::Event::FingerLifted { .. }) => Some(Msg::RailRelease),
        iced::Event::Touch(iced::touch::Event::FingerLost { .. }) => Some(Msg::RailAbort),
        _ => None,
    }
}

impl App {
    /// The `HARMONY_MOCK_OPEN=rail-drag-*` hooks: a drag under way, for screenshots.
    pub(super) fn rail_mock_drag(&mut self, hook: &str) {
        let Some(chat) = &mut self.chat else {
            return;
        };
        let mut ids: Vec<CommunityId> = chat.communities.iter().map(|c| c.id.clone()).collect();
        if ids.len() < 3 {
            return;
        }
        chat.rail.set_layout(vec![], &ids);
        let dragged = ids.pop().map(RailItem::Community);
        let Some(dragged) = dragged else {
            return;
        };
        let on = |i: usize, at| Target::Item(RailItem::Community(ids[i].clone()), at);
        let (over, at) = match hook {
            "rail-drag-top" => (Target::Top, Point::new(44.0, 52.0)),
            "rail-drag-folder" => (on(1, 0.5), Point::new(44.0, 176.0)),
            "rail-drag-inside" => {
                if let Some(f) = chat.rail.group(&ids[0], &ids[1]) {
                    chat.rail.toggle_open(&f);
                }
                (on(1, 0.2), Point::new(116.0, 196.0))
            }
            _ => (on(1, 0.1), Point::new(44.0, 160.0)),
        };
        self.rail_drag = Some(RailDrag {
            item: dragged,
            from: Point::ORIGIN,
            at,
            moving: true,
            over: Some(over),
        });
    }

    pub(super) fn rail_press(&mut self, item: RailItem, at: Point) {
        self.rail_menu = None;
        // Over itself until the pointer says otherwise.
        let over = Some(Target::Item(item.clone(), 0.5));
        self.rail_drag = Some(RailDrag {
            item,
            from: at,
            at,
            moving: false,
            over,
        });
    }

    /// Ends the drag when what it holds is no longer in the rail: left, or signed out.
    pub(super) fn sync_rail_drag(&mut self) {
        let chat = &self.chat;
        if self
            .rail_drag
            .as_ref()
            .is_some_and(|d| !chat.as_ref().is_some_and(|c| c.rail.holds(&d.item)))
        {
            self.rail_drag = None;
        }
    }

    /// Where the dragged item would land now.
    pub fn rail_place(&self) -> Place {
        match (&self.rail_drag, &self.chat) {
            (Some(d), Some(chat)) if d.moving => d
                .over
                .as_ref()
                .map_or(Place::Nothing, |over| chat.rail.place(&d.item, over)),
            _ => Place::Nothing,
        }
    }

    /// The width of the rail with the open folder's column.
    fn rail_width(&self) -> f32 {
        let open = self
            .chat
            .as_ref()
            .is_some_and(|c| c.rail.open_folder().is_some());
        if open {
            RAIL_WIDTH * 2.0 + 1.0
        } else {
            RAIL_WIDTH
        }
    }

    fn rail_pointer(&mut self, at: Point) {
        let width = self.rail_width();
        let Some(drag) = &mut self.rail_drag else {
            return;
        };
        drag.at = at;
        drag.moving |= drag.from.distance(at) > DRAG_START;
        if at.x >= width {
            drag.over = None;
        }
    }

    fn rail_scroll(&mut self) -> Task<Msg> {
        let height = crate::pointer::window().height;
        let width = self.rail_width();
        let Some(drag) = self.rail_drag.as_ref().filter(|d| d.moving) else {
            return Task::none();
        };
        let y = if drag.at.x >= width {
            return Task::none();
        } else if drag.at.y < NAV_ROW + SCROLL_EDGE || drag.over == Some(Target::Top) {
            -SCROLL_STEP
        } else if drag.at.y > height - SCROLL_EDGE {
            SCROLL_STEP
        } else {
            return Task::none();
        };
        let list = if drag.at.x < RAIL_WIDTH {
            "rail-list"
        } else {
            "rail-folder-list"
        };
        operation::scroll_by(list, AbsoluteOffset { x: 0.0, y })
    }

    fn rail_release(&mut self) -> Task<Msg> {
        let place = self.rail_place();
        let Some(drag) = self.rail_drag.take() else {
            return Task::none();
        };
        // Let go on itself, however the pointer moved in between: a click.
        let own = matches!(&drag.over, Some(Target::Item(i, _)) if *i == drag.item);
        if !drag.moving || own {
            return match drag.item {
                RailItem::Community(c) => self.update_msg(Msg::SelectCommunity(c)),
                RailItem::Folder(f) => {
                    if let Some(chat) = &mut self.chat {
                        chat.rail.toggle_open(&f);
                    }
                    Task::none()
                }
            };
        }
        let dropped = self
            .chat
            .as_mut()
            .is_some_and(|chat| chat.rail.drop_to(&drag.item, &place));
        if dropped {
            return self.save_rail();
        }
        Task::none()
    }

    /// Saves the arrangement of the rail; one save at a time.
    pub(super) fn save_rail(&mut self) -> Task<Msg> {
        let Some(chat) = &self.chat else {
            return Task::none();
        };
        if !self.rail_fresh {
            self.toast("Your servers are not arranged as they are on your other devices yet, so this change was not saved. Try again in a moment.");
            return self.call(
                |b| Box::pin(async move { b.load_rail().await }),
                Msg::RailLoaded,
            );
        }
        if self.rail_saving {
            self.rail_dirty = true;
            return Task::none();
        }
        self.rail_saving = true;
        let layout = chat.rail.layout();
        self.call(
            move |b| Box::pin(async move { b.save_rail(layout).await }),
            Msg::RailSaved,
        )
    }

    pub(super) fn rail_action(&mut self, action: RailAction) -> Task<Msg> {
        let Some(chat) = &mut self.chat else {
            return Task::none();
        };
        let changed = match action {
            RailAction::NewFolder(c) => chat.rail.new_folder(&c).is_some(),
            RailAction::AddTo(c, f) => chat.rail.add_to_folder(&c, &f, None),
            RailAction::RemoveFromFolder(c) => chat.rail.remove_from_folder(&c),
            RailAction::Move(item, delta) => chat.rail.move_item(&item, delta),
            RailAction::ToTop(item) => chat.rail.move_to_top(&item),
            RailAction::Color(f, color) => chat.rail.recolor(&f, color),
            RailAction::Dissolve(f) => chat.rail.dissolve(&f),
            RailAction::Rename(f) => {
                let name = chat.rail.folder(&f).and_then(|f| f.name.clone());
                self.dialog = Some(Dialog::FolderName(
                    f,
                    Form {
                        a: name.unwrap_or_default(),
                        ..Form::default()
                    },
                ));
                return operation::focus("dialog-input");
            }
        };
        if changed {
            return self.save_rail();
        }
        Task::none()
    }

    pub(super) fn update_rail(&mut self, msg: Msg) -> Task<Msg> {
        match msg {
            Msg::RailPress(item) => self.rail_press(item, crate::pointer::position()),
            Msg::RailOver(target) => {
                if let Some(drag) = &mut self.rail_drag {
                    drag.over = Some(target);
                }
            }
            Msg::RailPointer(at) => self.rail_pointer(at),
            Msg::RailScroll => return self.rail_scroll(),
            Msg::RailRelease => return self.rail_release(),
            Msg::RailAbort => self.rail_drag = None,
            Msg::RailCancelDrag => {
                if let Some(chat) = &mut self.chat {
                    chat.chan_drag = None;
                }
            }
            Msg::RailMenu(item, y) => {
                self.rail_drag = None;
                self.rail_menu = Some(RailMenuState { item, y });
            }
            Msg::CloseRailMenu => self.rail_menu = None,
            Msg::RailAction(action) => {
                self.rail_menu = None;
                return self.rail_action(action);
            }
            Msg::RailLoaded(Err(_)) => self.load_failed(Part::Rail, None),
            Msg::RailLoaded(Ok(layout)) => {
                self.retries.ok(&Part::Rail);
                // One that may predate the save under way is not taken over, so what is
                // shown is not fresh by it.
                if self.rail_saving {
                    self.rail_outdated = true;
                } else if let Some(chat) = &mut self.chat {
                    self.rail_fresh = true;
                    chat.set_rail_layout(layout);
                }
            }
            Msg::RailSaved(result) => {
                self.rail_saving = false;
                if let Err(e) = result {
                    self.toast(format!("Could not save the folders: {e}"));
                    // What another device did is newer than what failed to be saved.
                    if self.rail_outdated {
                        self.rail_fresh = false;
                    }
                }
                if std::mem::take(&mut self.rail_dirty) {
                    return self.save_rail();
                }
                if std::mem::take(&mut self.rail_outdated) {
                    return self.call(
                        |b| Box::pin(async move { b.load_rail().await }),
                        Msg::RailLoaded,
                    );
                }
            }
            _ => {}
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::backend::Event;
    use crate::mock::MockBackend;

    fn app() -> App {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        app.chat = Some(Chat::new(crate::mock::seed_user()));
        app
    }

    /// An app with the rail `[a] b c`, and the folder's id.
    fn arranged() -> (App, FolderId) {
        let mut app = app();
        let ids: Vec<CommunityId> = ["a", "b", "c"].map(CommunityId::new).into();
        let rail = &mut app.chat.as_mut().unwrap().rail;
        rail.set_layout(vec![], &ids);
        let folder = rail.new_folder(&ids[0]).unwrap();
        (app, folder)
    }

    fn order(app: &App) -> Vec<RailItem> {
        let rail = &app.chat.as_ref().unwrap().rail;
        rail.entries().iter().map(crate::rail::item_of).collect()
    }

    fn community(id: &str) -> RailItem {
        RailItem::Community(CommunityId::new(id))
    }

    #[test]
    fn a_press_and_release_with_a_wobble_is_a_click() {
        let (mut app, f) = arranged();
        app.rail_press(RailItem::Folder(f.clone()), Point::new(30.0, 100.0));
        let _ = app.update(Msg::RailPointer(Point::new(32.0, 102.0)));
        let _ = app.update(Msg::RailOver(Target::Top));
        assert_eq!(app.rail_place(), Place::Nothing, "nothing is shown");
        let _ = app.update(Msg::RailRelease);
        assert!(app.chat.as_ref().unwrap().rail.open_folder().is_some());
        assert_eq!(order(&app)[0], RailItem::Folder(f));
        assert!(!app.rail_saving);
    }

    #[test]
    fn a_drag_lands_where_it_was_shown_and_is_saved() {
        let (mut app, _) = arranged();
        app.rail_press(community("c"), Point::new(30.0, 250.0));
        let _ = app.update(Msg::RailPointer(Point::new(30.0, 40.0)));
        let _ = app.update(Msg::RailOver(Target::Top));
        let place = app.rail_place();
        assert!(matches!(place, Place::At { .. }));
        let _ = app.update(Msg::RailRelease);
        assert_eq!(order(&app)[0], community("c"));
        assert!(app.rail_drag.is_none());
        assert!(app.rail_saving);
    }

    #[test]
    fn escape_and_a_release_outside_the_rail_change_nothing() {
        let (mut app, _) = arranged();
        let before = order(&app);
        for leave in [Msg::Escape, Msg::RailPointer(Point::new(600.0, 40.0))] {
            app.rail_press(community("c"), Point::new(30.0, 250.0));
            let _ = app.update(Msg::RailPointer(Point::new(30.0, 40.0)));
            let _ = app.update(Msg::RailOver(Target::Top));
            let _ = app.update(leave);
            let _ = app.update(Msg::RailRelease);
            assert_eq!(order(&app), before);
            assert!(!app.rail_saving);
        }
    }

    #[test]
    fn a_release_on_the_held_icon_is_a_click_however_the_pointer_moved() {
        let (mut app, f) = arranged();
        let folder = RailItem::Folder(f);
        app.rail_press(folder.clone(), Point::new(30.0, 100.0));
        let _ = app.update(Msg::RailPointer(Point::new(30.0, 106.0)));
        let _ = app.update(Msg::RailOver(Target::Item(folder, 0.6)));
        let _ = app.update(Msg::RailPointer(Point::new(30.0, 100.0)));
        let _ = app.update(Msg::RailRelease);
        assert!(app.chat.as_ref().unwrap().rail.open_folder().is_some());
        assert!(!app.rail_saving);
    }

    #[test]
    fn a_finger_ends_a_press_as_the_mouse_does() {
        use iced::{Event, mouse, touch, window};
        let lifted = |e| matches!(drag_end(&e), Some(Msg::RailRelease));
        let gone = |e| matches!(drag_end(&e), Some(Msg::RailAbort));
        let id = touch::Finger(1);
        let position = Point::ORIGIN;
        assert!(lifted(Event::Mouse(mouse::Event::ButtonReleased(
            mouse::Button::Left
        ))));
        assert!(lifted(Event::Touch(touch::Event::FingerLifted {
            id,
            position
        })));
        assert!(gone(Event::Touch(touch::Event::FingerLost {
            id,
            position
        })));
        assert!(drag_end(&Event::Window(window::Event::Focused)).is_none());
    }

    #[test]
    fn a_drag_ends_when_what_it_holds_or_the_session_is_gone() {
        let (mut app, _) = arranged();
        app.rail_press(community("c"), Point::new(30.0, 250.0));
        let _ = app.update(Msg::Tick);
        assert!(app.rail_drag.is_some());
        app.chat
            .as_mut()
            .unwrap()
            .rail
            .forget(&CommunityId::new("c"));
        let _ = app.update(Msg::Tick);
        assert!(app.rail_drag.is_none(), "the community was left");

        app.rail_press(community("b"), Point::new(30.0, 250.0));
        app.chat = None;
        let _ = app.update(Msg::Tick);
        assert!(app.rail_drag.is_none(), "signed out");
    }

    #[test]
    fn a_place_is_one_line() {
        let before_b = Place::At {
            folder: None,
            before: Some(community("b")),
        };
        let last = Place::At {
            folder: None,
            before: None,
        };
        let f = FolderId::new("F");
        assert_eq!(
            line_at(&before_b, &community("b"), None, false),
            Some(Edge::Above)
        );
        assert_eq!(line_at(&before_b, &community("a"), None, false), None);
        assert_eq!(line_at(&before_b, &community("b"), Some(&f), false), None);
        assert_eq!(
            line_at(&last, &community("a"), None, true),
            Some(Edge::Below)
        );
        assert_eq!(line_at(&last, &community("a"), Some(&f), true), None);
    }

    #[test]
    fn an_arrangement_not_loaded_since_a_break_is_not_saved() {
        let mut app = app();
        let _ = app.update(Msg::Event(Event::Resync(None)));
        let _ = app.save_rail();
        assert!(!app.rail_saving, "the stale arrangement is not sent");
        assert!(
            app.toast
                .as_ref()
                .is_some_and(|t| t.0.contains("not saved"))
        );
        // Loaded again: saving works.
        let _ = app.update(Msg::RailLoaded(Ok(vec![])));
        let _ = app.save_rail();
        assert!(app.rail_saving);
    }

    #[test]
    fn an_arrangement_thrown_away_during_a_save_is_loaded_again_after_it() {
        let mut app = app();
        let _ = app.save_rail();
        let _ = app.update(Msg::Event(Event::Resync(None)));
        let _ = app.update(Msg::RailLoaded(Ok(vec![])));
        assert!(!app.rail_fresh, "not taken over, so not fresh");
        let failed = crate::backend::BackendError("down".into());
        let task = app.update(Msg::RailSaved(Err(failed)));
        assert_eq!(task.units(), 1, "loaded again");
        let _ = app.update(Msg::RailLoaded(Ok(vec![])));
        assert!(app.rail_fresh);
    }

    #[test]
    fn pins_not_loaded_are_not_saved() {
        let mut app = app();
        app.pins_loaded = false;
        let (g, c) = (CommunityId::new("g1"), ChannelId::new("c1"));
        let task = app.update(Msg::PinChannel(g.clone(), c));
        assert_eq!(task.units(), 1, "only loading them again");
        assert!(
            app.toast
                .as_ref()
                .is_some_and(|t| t.0.contains("not saved"))
        );
        let _ = app.update(Msg::PinnedChannelsLoaded(Ok(
            std::collections::HashMap::new(),
        )));
        assert!(app.pins_loaded);
    }

    #[test]
    fn pins_that_fail_at_the_start_are_tried_again() {
        let mut app = app();
        let _ = app.update(Msg::Initial(Ok(Initial {
            communities: vec![],
            details: vec![],
            dms: vec![],
            rail: Some(vec![]),
            unlisted: None,
            pins: None,
            down: vec![],
        })));
        assert!(!app.pins_loaded);
        let due = app
            .retries
            .due(crate::backend::now_ms() + crate::refresh::RETRY_FIRST);
        assert!(due.contains(&Part::Pins), "{due:?}");
    }

    #[test]
    fn a_change_from_another_device_is_a_fresh_arrangement() {
        let mut app = app();
        let _ = app.update(Msg::Event(Event::Resync(None)));
        let _ = app.update(Msg::Event(Event::RailChanged(vec![])));
        let _ = app.save_rail();
        assert!(app.rail_saving);
    }
}
