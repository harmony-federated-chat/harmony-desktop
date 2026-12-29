// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Settings and account: tabs, sessions, presence and appearance.

use iced::Task;

use crate::autostart::AutostartMsg;
use crate::backend::Event;

use super::*;

impl App {
    pub(super) fn save_appearance(&self) {
        crate::prefs::save(crate::prefs::Appearance {
            theme: self.theme_mode,
            accent: self.accent,
        });
    }

    fn read_autostart(&mut self) {
        let Some(system) = &self.autostart.system else {
            return;
        };
        match system.enabled() {
            Ok(on) => self.autostart.on = on,
            Err(e) => {
                eprintln!("harmony-desktop: warning: starting at sign-in: {e}");
                self.autostart.on = false;
                self.autostart.problem = Some("Could not read this setting.");
            }
        }
    }

    pub(super) fn update_autostart(&mut self, msg: AutostartMsg) -> Task<Msg> {
        let Some(system) = self.autostart.system.clone() else {
            return Task::none();
        };
        match msg {
            AutostartMsg::Set(on) if !self.autostart.busy => {
                self.autostart.busy = true;
                self.autostart.problem = None;
                let done = system.set(on);
                return Task::perform(done, move |r| AutostartMsg::Done(on, r).into());
            }
            AutostartMsg::Set(_) => {}
            AutostartMsg::Done(wanted, result) => {
                self.autostart.busy = false;
                self.read_autostart();
                if let Err(e) = &result {
                    eprintln!("harmony-desktop: warning: starting at sign-in: {e}");
                }
                self.autostart.problem = (result.is_err() || self.autostart.on != wanted)
                    .then_some("The system did not change this setting.");
            }
        }
        Task::none()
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
                self.autostart.problem = None;
                self.read_autostart();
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
                    if tab == SettingsTab::Servers {
                        return self.open_servers();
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

    use std::sync::atomic::Ordering;

    use super::*;
    use crate::autostart::{AutostartMsg, Fake};
    use crate::backend::{LoginStatus, Presence};
    use crate::mock::MockBackend;

    fn booted() -> App {
        App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        )
        .0
    }

    #[test]
    fn the_start_at_sign_in_switch_shows_what_the_system_says() {
        let fake = Arc::new(Fake::default());
        let mut app = booted();
        app.autostart.system = Some(fake.clone());
        let _ = app.update(Msg::OpenSettings);
        assert!(!app.autostart.on);
        let _ = app.update(AutostartMsg::Set(true).into());
        assert!(fake.0.load(Ordering::SeqCst));
        let _ = app.update(AutostartMsg::Done(true, Ok(())).into());
        assert!(app.autostart.on && app.autostart.problem.is_none());
        // Turned off elsewhere: seen when the settings open again.
        fake.0.store(false, Ordering::SeqCst);
        let _ = app.update(Msg::OpenSettings);
        assert!(!app.autostart.on);
        // The system said no.
        let _ = app.update(AutostartMsg::Done(true, Ok(())).into());
        assert!(!app.autostart.on && app.autostart.problem.is_some());
        let _ = app.update(AutostartMsg::Done(false, Err("x".into())).into());
        assert!(app.autostart.problem.is_some());
    }

    #[test]
    fn a_second_app_started_at_sign_in_ends_quietly() {
        let mut app = booted();
        app.autostart.minimized = true;
        let task = app.update(Msg::LoginChecked(Ok(LoginStatus::AlreadyRunning)));
        assert!(task.units() > 0);
    }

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
