// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Notification settings (harmony-chat §2.21.3): loading them, the dialog's choices and saving.
//! The rules are in [`crate::notif`], the dialog in [`crate::view_notif`].

use iced::Task;

use super::*;
use crate::notif::{Change, Choice, Level, MuteFor, Scope, update_for};

impl App {
    /// Loads every setting (at sign-in and after a resync).
    pub(super) fn load_notifications(&self) -> Task<Msg> {
        self.call(
            |b| Box::pin(async move { b.load_notification_settings().await }),
            Msg::NotifLoaded,
        )
    }

    pub(super) fn update_notif(&mut self, msg: Msg) -> Task<Msg> {
        match msg {
            Msg::OpenNotifications(scope, id) => {
                if let Some(chat) = &mut self.chat {
                    chat.channel_menu = None;
                }
                self.rail_menu = None;
                self.dialog = Some(Dialog::Notifications(scope, id));
            }
            Msg::NotifLoaded(Ok(all)) => {
                if let Some(chat) = &mut self.chat {
                    chat.notif = all;
                }
            }
            Msg::NotifLoaded(Err(_)) => {}
            Msg::NotifChoose(scope, id, choice) => {
                let update = update_for(choice, self.now);
                let id2 = id.clone();
                return self.call(
                    move |b| Box::pin(async move { b.set_notifications(scope, id2, update).await }),
                    move |r| Msg::NotifSaved(scope, id.clone(), r),
                );
            }
            Msg::NotifSaved(scope, id, Ok(setting)) => {
                if let Some(chat) = &mut self.chat {
                    chat.notif.apply(&Change { scope, id, setting });
                }
            }
            Msg::NotifSaved(_, _, Err(e)) => {
                self.toast(format!("Could not save the notification setting: {e}"));
            }
            _ => {}
        }
        Task::none()
    }

    /// `HARMONY_MOCK_OPEN=notifications`: one channel muted, another on "Nothing", and the
    /// choices of the second open.
    pub(super) fn open_notifications_hook(&mut self) -> Task<Msg> {
        let Some(chat) = &self.chat else {
            return Task::none();
        };
        let ids: Vec<String> = chat
            .current_community()
            .and_then(|g| chat.detail(g))
            .into_iter()
            .flat_map(|d| d.categories.iter().flat_map(|c| c.channels.iter()))
            .map(|c| c.id.0.clone())
            .collect();
        let (Some(a), Some(b)) = (ids.get(1).cloned(), ids.get(2).cloned()) else {
            return Task::none();
        };
        let b2 = b.clone();
        Task::batch([
            self.update(Msg::NotifChoose(
                Scope::Channel,
                a,
                Choice::Mute(MuteFor::Forever),
            )),
            self.update(Msg::NotifChoose(
                Scope::Channel,
                b,
                Choice::Level(Some(Level::None)),
            )),
        ])
        .chain(Task::done(Msg::OpenNotifications(Scope::Channel, b2)))
    }
}
