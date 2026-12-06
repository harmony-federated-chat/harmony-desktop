// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Settings and account: tabs, sessions, presence and appearance.

use iced::Task;

use crate::backend::Event;

use super::*;

impl App {
    pub(super) fn save_appearance(&self) {
        crate::prefs::save(crate::prefs::Appearance {
            theme: self.theme_mode,
            accent: self.accent,
        });
    }

    pub(super) fn update_settings(&mut self, msg: Msg) -> Task<Msg> {
        match msg {
            Msg::OpenSettings => {
                self.settings = Some(Settings {
                    tab: SettingsTab::Account,
                    sessions: None,
                    security: None,
                });
                self.dialog = None;
                return self.load_account();
            }
            Msg::Account(m) => return self.update_account(m),
            Msg::Automation(m) => return self.update_automation(m),
            Msg::Moderation(m) => return self.update_moderation(m),
            Msg::MemberRoles(m) => return self.update_member_roles(m),
            Msg::Approval(m) => return self.update_approval(m),
            Msg::CloseSettings => self.settings = None,
            Msg::SettingsTab(tab) => {
                if let Some(s) = &mut self.settings {
                    s.tab = tab;
                    if tab == SettingsTab::Admin {
                        return self.load_admin();
                    }
                    if tab == SettingsTab::Account {
                        return self.load_account();
                    }
                    if tab == SettingsTab::Bots {
                        return self.load_bots();
                    }
                    if tab == SettingsTab::Security {
                        return self.call(
                            move |b| Box::pin(async move { b.security_info().await }),
                            Msg::SecurityLoaded,
                        );
                    }
                    if tab == SettingsTab::Sessions && s.sessions.is_none() {
                        let sessions = self.call(
                            move |b| Box::pin(async move { b.list_sessions().await }),
                            Msg::SessionsLoaded,
                        );
                        return Task::batch([sessions, self.load_admin_links()]);
                    }
                }
            }
            Msg::SecurityLoaded(r) => match (r, &mut self.settings) {
                (Ok(info), Some(s)) => s.security = Some(info),
                (Err(e), _) => self.toast(format!("Could not load the key backup state: {e}")),
                _ => {}
            },
            Msg::SessionsLoaded(r) => match (r, &mut self.settings) {
                (Ok(list), Some(s)) => s.sessions = Some(list),
                (Err(e), _) => self.toast(format!("Could not load sessions: {e}")),
                _ => {}
            },
            Msg::Revoke(id) => {
                let id2 = id.clone();
                return self.call(
                    move |b| Box::pin(async move { b.revoke_session(id).await }),
                    move |r| Msg::Revoked(id2.clone(), r),
                );
            }
            Msg::Revoked(id, r) => match r {
                Ok(()) => {
                    if let Some(list) = self.settings.as_mut().and_then(|s| s.sessions.as_mut()) {
                        list.retain(|x| x.id != id);
                    }
                }
                Err(e) => self.toast(e.0),
            },
            Msg::SetPresence(p) => {
                if let Some(chat) = &mut self.chat {
                    let me = chat.me.id.clone();
                    chat.on_event(
                        Event::PresenceChanged {
                            user: me,
                            presence: p,
                        },
                        self.now,
                    );
                }
                return self.call(
                    move |b| Box::pin(async move { b.set_presence(p).await }),
                    Msg::Ignored,
                );
            }
            Msg::SetAccent(i) => {
                self.accent = i;
                self.save_appearance();
            }
            Msg::SetThemeMode(m) => {
                self.theme_mode = m;
                crate::theme::set_mode(m);
                self.save_appearance();
            }
            _ => {}
        }
        Task::none()
    }
}
