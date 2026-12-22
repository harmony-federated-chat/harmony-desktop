// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The server rail: folders, dragging, the context menu and saving the layout.

use iced::Task;
use iced::widget::operation;

use crate::rail::RailItem;

use super::*;
use crate::refresh::Part;

impl App {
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
            Msg::RailPress(item) => {
                self.rail_menu = None;
                self.drag_over = None;
                self.drag = Some(item);
            }
            Msg::RailEnter(item) => {
                if self.drag.is_some() {
                    self.drag_over = Some(item);
                }
            }
            Msg::RailRelease(item) => {
                self.drag_over = None;
                let Some(from) = self.drag.take() else {
                    return Task::none();
                };
                if from == item {
                    // No drag: a click.
                    return match item {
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
                    .is_some_and(|chat| chat.rail.drop_on(&from, &item));
                if dropped {
                    return self.save_rail();
                }
            }
            Msg::RailReleaseEnd => {
                self.drag_over = None;
                let Some(from) = self.drag.take() else {
                    return Task::none();
                };
                let dropped = self
                    .chat
                    .as_mut()
                    .is_some_and(|chat| chat.rail.drop_at_end(&from));
                if dropped {
                    return self.save_rail();
                }
            }
            Msg::RailCancelDrag => {
                if let Some(chat) = &mut self.chat {
                    chat.chan_drag = None;
                }
                self.drag = None;
                self.drag_over = None;
            }
            Msg::RailMenu(item, y) => {
                self.drag = None;
                self.drag_over = None;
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
