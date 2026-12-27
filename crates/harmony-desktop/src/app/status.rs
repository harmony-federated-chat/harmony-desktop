// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The "Set status" dialog: opening it and its messages. The form and what it turns into are
//! in [`crate::status`], the widgets in [`crate::view_status`].

use iced::Task;

use super::*;
use crate::backend::Event;
use crate::status::{StatusEmoji, StatusMsg as S, UserStatus};

impl App {
    pub(super) fn update_status(&mut self, msg: Msg) -> Task<Msg> {
        let msg = match msg {
            Msg::OpenStatus => {
                let Some(chat) = &self.chat else {
                    return Task::none();
                };
                let form = crate::status::StatusForm::from_status(&chat.me.status);
                self.dialog = Some(Dialog::Status(Box::new(form)));
                return iced::widget::operation::focus("status-text");
            }
            Msg::Status(m) => m,
            _ => return Task::none(),
        };
        // The own status, loaded at sign-in or saved: shown at once, on every screen.
        if let S::Loaded(r) | S::Saved(r) = &msg {
            if let (Ok(status), Some(chat)) = (r, &mut self.chat) {
                let me = chat.me.id.clone();
                chat.on_event(
                    Event::StatusChanged {
                        user: me,
                        status: status.clone(),
                    },
                    self.now,
                );
            }
        }
        let (offset, now) = (self.tz_offset_min, self.now);
        // A custom emoji goes with its own community, whichever is open.
        let chat = self.chat.as_ref();
        let emoji_name = |text: &str| -> Option<StatusEmoji> {
            match crate::expressions::parse_token(text) {
                Some((name, id)) => Some(StatusEmoji::Custom {
                    community: chat?.emoji_community(id)?.0.clone(),
                    id: id.to_owned(),
                    name: name.to_owned(),
                    host: None,
                }),
                None => Some(StatusEmoji::Unicode(text.to_owned())),
            }
        };
        let picked = match &msg {
            S::PickEmoji(t) => emoji_name(t),
            _ => None,
        };
        let Some(Dialog::Status(f)) = &mut self.dialog else {
            return Task::none();
        };
        match msg {
            S::Text(t) => f.text = t,
            S::ToggleChooser => {
                f.choosing = !f.choosing;
                f.emoji_query.clear();
            }
            S::EmojiQuery(q) => f.emoji_query = q,
            S::PickEmoji(_) => {
                if picked.is_some() {
                    f.emoji = picked;
                }
                f.choosing = false;
            }
            S::ClearEmoji => f.emoji = None,
            S::Expiry(e) => f.expiry = e,
            S::Kind(k) => f.kind = k,
            S::ActivityText(t) => f.activity_text = t,
            S::Clear => {
                **f = crate::status::StatusForm {
                    busy: true,
                    ..Default::default()
                };
                return self.send_status(UserStatus::default());
            }
            S::Save if !f.busy => match f.to_status(now, offset) {
                Ok(s) => {
                    f.busy = true;
                    f.error = None;
                    return self.send_status(s);
                }
                Err(e) => f.error = Some(e),
            },
            S::Save | S::Loaded(_) => {}
            S::Saved(Ok(_)) => self.dialog = None,
            S::Saved(Err(e)) => {
                f.busy = false;
                f.error = Some(e.0);
            }
        }
        Task::none()
    }

    fn send_status(&self, status: UserStatus) -> Task<Msg> {
        self.call(
            move |b| Box::pin(async move { b.set_status(status).await }),
            |r| Msg::Status(S::Saved(r)),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::mock::MockBackend;
    use crate::state::Chat;
    use crate::status::{ActivityKind, Expiry};

    fn app() -> App {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let _ = app.update(Msg::LoggedIn(Ok(crate::mock::seed_user())));
        app.chat = Some(Chat::new(crate::mock::seed_user()));
        app
    }

    fn form(app: &App) -> &crate::status::StatusForm {
        let Some(Dialog::Status(f)) = &app.dialog else {
            panic!("no status dialog");
        };
        f
    }

    #[test]
    fn the_dialog_starts_with_the_current_status() {
        let mut app = app();
        let current = UserStatus {
            custom: Some(crate::status::CustomStatus {
                emoji: None,
                text: "Writing docs".into(),
                expires_at: None,
            }),
            activity: None,
        };
        let _ = app.update(Msg::Status(S::Loaded(Ok(current))));
        let _ = app.update(Msg::OpenStatus);
        assert_eq!(form(&app).text, "Writing docs");
    }

    #[test]
    fn saving_sends_the_form_and_shows_the_result() {
        let mut app = app();
        let _ = app.update(Msg::OpenStatus);
        let st = |m| Msg::Status(m);
        let _ = app.update(st(S::Text("Out".into())));
        let _ = app.update(st(S::Expiry(Expiry::Hour1)));
        let _ = app.update(st(S::Kind(Some(ActivityKind::Playing))));
        let _ = app.update(st(S::ActivityText("Chess".into())));
        let _ = app.update(st(S::PickEmoji("🙂".into())));
        let _ = app.update(st(S::Save));
        assert!(form(&app).busy);
        let saved = form(&app).to_status(app.now, app.tz_offset_min).unwrap();
        assert_eq!(saved.custom.as_ref().unwrap().text, "Out");
        let _ = app.update(st(S::Saved(Ok(saved.clone()))));
        assert!(app.dialog.is_none());
        let me = &app.chat.as_ref().unwrap().me;
        assert_eq!(me.status, saved);
        let smile = crate::status::StatusEmoji::Unicode("🙂".into());
        assert_eq!(
            me.status.parts(app.now),
            Some((Some(&smile), "Out".to_owned()))
        );
    }

    #[test]
    fn a_bad_form_shows_an_error_and_sends_nothing() {
        let mut app = app();
        let _ = app.update(Msg::OpenStatus);
        let _ = app.update(Msg::Status(S::Kind(Some(ActivityKind::Playing))));
        let _ = app.update(Msg::Status(S::Save));
        assert!(!form(&app).busy);
        assert!(form(&app).error.is_some());
    }

    #[test]
    fn a_failed_save_keeps_the_dialog() {
        let mut app = app();
        let _ = app.update(Msg::OpenStatus);
        let _ = app.update(Msg::Status(S::Save));
        let _ = app.update(Msg::Status(S::Saved(Err(crate::backend::BackendError(
            "no".into(),
        )))));
        assert!(!form(&app).busy);
        assert_eq!(form(&app).error.as_deref(), Some("no"));
    }

    #[test]
    fn clear_empties_the_form_and_sends_an_empty_status() {
        let mut app = app();
        let _ = app.update(Msg::OpenStatus);
        let _ = app.update(Msg::Status(S::Clear));
        assert!(form(&app).text.is_empty() && form(&app).busy);
        let _ = app.update(Msg::Status(S::Saved(Ok(UserStatus::default()))));
        assert_eq!(app.chat.as_ref().unwrap().me.status, UserStatus::default());
    }
}
