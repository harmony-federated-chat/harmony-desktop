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
                    if tab == SettingsTab::Personas {
                        return self.call(
                            move |b| Box::pin(async move { b.security_info().await }),
                            Msg::SecurityLoaded,
                        );
                    }
                    if tab == SettingsTab::Security {
                        let info = self.call(
                            move |b| Box::pin(async move { b.security_info().await }),
                            Msg::SecurityLoaded,
                        );
                        return Task::batch([info, self.load_backup_settings()]);
                    }
                    if tab == SettingsTab::Sessions {
                        // Read again each time: devices come and go.
                        let sessions = self.call(
                            move |b| Box::pin(async move { b.list_sessions().await }),
                            Msg::SessionsLoaded,
                        );
                        return Task::batch([
                            sessions,
                            self.load_admin_links(),
                            self.load_pending_sign_outs(),
                        ]);
                    }
                }
            }
            Msg::SecurityLoaded(r) => match (r, &mut self.settings) {
                (Ok(info), Some(s)) => s.security = Some(info),
                (Err(e), _) => self.toast(format!("Could not load the key backup state: {e}")),
                _ => {}
            },
            Msg::SessionsLoaded(Ok(list)) => {
                self.devices.listed(Some(&list));
                if let Some(s) = &mut self.settings {
                    s.sessions = Some(list);
                }
            }
            Msg::SessionsLoaded(Err(e)) => {
                self.devices.listed(None);
                self.toast(format!("Could not load sessions: {e}"));
            }
            Msg::SetPresence(p) => {
                if let Some(chat) = &mut self.chat {
                    chat.choice = p;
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::backend::Presence;
    use crate::mock::MockBackend;

    #[test]
    fn the_status_menu_keeps_what_was_chosen_here() {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        app.chat = Some(crate::state::Chat::new(crate::mock::seed_user()));
        let _ = app.update(Msg::SetPresence(Presence::Offline));
        let chat = app.chat.as_mut().unwrap();
        // Another device is online: that is what others see.
        let me = chat.me.id.clone();
        chat.on_event(
            Event::PresenceChanged {
                user: me,
                presence: Presence::Online,
            },
            0,
        );
        assert_eq!(chat.choice, Presence::Offline);
        assert_eq!(chat.me.presence, Presence::Online);
    }
}
