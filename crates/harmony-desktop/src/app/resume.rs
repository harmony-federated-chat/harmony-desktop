// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! A saved session that could not be taken up at the start: its server did not answer (tried
//! again by itself), or the key store that opens it is locked (tried again on a button, as
//! asking may put up a password prompt). Neither ends or deletes anything.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use iced::Task;

use crate::backend::LoginStatus;

use super::*;

pub const UNREACHABLE: &str = "Cannot reach your server. Trying again...";
pub const LOCKED: &str = "The key store of this computer is locked.";

/// What the sign-in screen holds of it.
#[derive(Debug, Default)]
pub struct Resume {
    pub retry: Option<Retry>,
    pub locked: bool,
    pub unlocking: bool,
}

#[derive(Debug)]
pub struct Retry {
    /// Answers and timers with another number are of a retry that was stopped.
    pub id: u64,
    pub failed: u32,
    pub trying: bool,
    /// The server in the field when this began.
    pub server: String,
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum ResumeMsg {
    Due(u64),
    Answered(u64, Res<LoginStatus>),
    /// The button of the locked key store.
    Unlock,
    Unlocked(Res<()>),
}

impl From<ResumeMsg> for Msg {
    fn from(m: ResumeMsg) -> Self {
        Self::Resume(m)
    }
}

/// How long after the `failed`th failure the next try is: 2, 4, 8, 16, then 30 seconds.
pub fn delay(failed: u32) -> Duration {
    Duration::from_secs((1 << failed.min(5)).min(30))
}

fn next_id() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    LAST.fetch_add(1, Ordering::Relaxed) + 1
}

impl App {
    /// A start at sign-in: the window is minimised, so it is not the one in use. The system tells
    /// when it gets the focus.
    pub(crate) fn starts_minimized(&mut self) {
        self.autostart.minimized = true;
        self.focused = false;
    }

    fn resume_ui(&mut self) -> Option<&mut Resume> {
        match &mut self.screen {
            Screen::Login(l) => Some(&mut l.resume),
            _ => None,
        }
    }

    /// The server of the saved session did not answer: the sign-in screen says so and waits.
    pub(super) fn start_retry(&mut self) -> Task<Msg> {
        // Only the first answer of a start at sign-in may end the app.
        self.autostart.minimized = false;
        let mut login = self.new_login(Some(UNREACHABLE.to_owned()));
        let id = next_id();
        login.resume.retry = Some(Retry {
            id,
            failed: 1,
            trying: false,
            server: login.server.clone(),
        });
        self.screen = Screen::Login(login);
        wait(id, 1)
    }

    pub(super) fn key_store_locked(&mut self) {
        self.autostart.minimized = false;
        let mut login = self.new_login(Some(LOCKED.to_owned()));
        login.resume.locked = true;
        self.screen = Screen::Login(login);
    }

    /// The user signs in some other way, or somewhere else.
    pub(crate) fn stop_retry(&mut self) {
        if let Screen::Login(l) = &mut self.screen
            && l.resume.retry.take().is_some()
            && l.error.as_deref() == Some(UNREACHABLE)
        {
            l.error = None;
        }
    }

    /// Whether "Sign in" means the saved session's server, which is being waited for.
    pub(super) fn retrying_here(&self) -> bool {
        matches!(&self.screen, Screen::Login(l)
            if l.resume.retry.as_ref().is_some_and(|r| r.server == l.server))
    }

    /// Looks at the saved session again; `early` cuts a wait short, whose timer then counts for
    /// nothing.
    pub(super) fn retry_now(&mut self, early: bool) -> Task<Msg> {
        let Some(retry) = self.resume_ui().and_then(|r| r.retry.as_mut()) else {
            return Task::none();
        };
        if retry.trying {
            return Task::none();
        }
        if early {
            retry.id = next_id();
        }
        retry.trying = true;
        let id = retry.id;
        self.call(
            |b| Box::pin(async move { b.login_status().await }),
            move |r| ResumeMsg::Answered(id, r).into(),
        )
    }

    pub(super) fn update_resume(&mut self, msg: ResumeMsg) -> Task<Msg> {
        match msg {
            ResumeMsg::Due(id) => {
                let due = matches!(&self.screen, Screen::Login(l) if !l.busy
                    && l.resume.retry.as_ref().is_some_and(|r| r.id == id));
                if due {
                    return self.retry_now(false);
                }
            }
            ResumeMsg::Answered(id, result) => return self.answered(id, result),
            ResumeMsg::Unlock => {
                if let Some(r) = self.resume_ui()
                    && r.locked
                    && !r.unlocking
                {
                    r.unlocking = true;
                    return self.call(
                        |b| Box::pin(async move { b.unlock_key_store().await }),
                        |r| ResumeMsg::Unlocked(r).into(),
                    );
                }
            }
            ResumeMsg::Unlocked(result) => {
                if let Screen::Login(l) = &mut self.screen
                    && l.resume.unlocking
                {
                    l.resume.unlocking = false;
                    match result {
                        Ok(()) => {
                            l.resume.locked = false;
                            l.error = None;
                            return self.sign_in_status();
                        }
                        Err(e) => l.error = Some(format!("{LOCKED} {e}")),
                    }
                }
            }
        }
        Task::none()
    }

    fn answered(&mut self, id: u64, result: Res<LoginStatus>) -> Task<Msg> {
        let Screen::Login(l) = &mut self.screen else {
            return Task::none();
        };
        // One that was stopped meanwhile says nothing, unless the session is up after all.
        let Some(retry) = l.resume.retry.as_mut().filter(|r| r.id == id) else {
            return match result {
                Ok(status @ LoginStatus::SignedIn(_)) if !l.busy => {
                    self.update_login(Msg::LoginChecked(Ok(status)))
                }
                _ => Task::none(),
            };
        };
        match result {
            Ok(LoginStatus::Unreachable) => {
                retry.trying = false;
                retry.failed += 1;
                wait(id, retry.failed)
            }
            Ok(status) => self.update_login(Msg::LoginChecked(Ok(status))),
            Err(e) => {
                l.resume.retry = None;
                l.error = Some(e.0);
                Task::none()
            }
        }
    }
}

fn wait(id: u64, failed: u32) -> Task<Msg> {
    // Made inside the future: a timer needs the runtime it is made on.
    let pause = async move { tokio::time::sleep(delay(failed)).await };
    Task::perform(pause, move |()| ResumeMsg::Due(id).into())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::automation::AutomationMsg;
    use crate::backend::{BackendError, User};
    use crate::mock::MockBackend;

    fn booted() -> (App, Arc<MockBackend>) {
        let mock = Arc::new(MockBackend::new());
        let picker = Arc::new(crate::picker::FixedPicker::default());
        (App::boot(mock.clone(), picker).0, mock)
    }

    fn ask(mock: &MockBackend) -> Res<LoginStatus> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(mock.login_status())
    }

    fn login(app: &App) -> &Login {
        match &app.screen {
            Screen::Login(l) => l,
            _ => panic!("not the sign-in screen"),
        }
    }

    fn retry(app: &App) -> Option<&Retry> {
        login(app).resume.retry.as_ref()
    }

    fn waiting() -> (App, Arc<MockBackend>) {
        let (mut app, mock) = booted();
        let _ = app.update(Msg::LoginChecked(Ok(LoginStatus::Unreachable)));
        // The mock has no server of its own.
        if let Screen::Login(l) = &mut app.screen {
            l.server = "chat.example.org".into();
            l.resume
                .retry
                .as_mut()
                .unwrap()
                .server
                .clone_from(&l.server);
        }
        (app, mock)
    }

    fn me() -> User {
        crate::mock::seed_user()
    }

    #[test]
    fn the_waits_double_up_to_half_a_minute() {
        let waits: Vec<u64> = (1..8).map(|n| delay(n).as_secs()).collect();
        assert_eq!(waits, [2, 4, 8, 16, 30, 30, 30]);
    }

    #[test]
    fn a_server_that_answers_the_third_time_signs_in() {
        let (mut app, mock) = booted();
        mock.answer_logins([
            LoginStatus::Unreachable,
            LoginStatus::Unreachable,
            LoginStatus::SignedIn(me()),
        ]);
        let _ = app.update(Msg::LoginChecked(ask(&mock)));
        assert_eq!(login(&app).error.as_deref(), Some(UNREACHABLE));
        for failed in 1..=2 {
            let r = retry(&app).unwrap();
            assert_eq!((r.failed, r.trying), (failed, false));
            let id = r.id;
            assert!(app.update(ResumeMsg::Due(id).into()).units() > 0);
            assert!(retry(&app).unwrap().trying);
            let _ = app.update(ResumeMsg::Answered(id, ask(&mock)).into());
        }
        assert!(matches!(app.screen, Screen::Main));
    }

    #[test]
    fn sign_in_there_tries_at_once_and_opens_no_browser() {
        let (mut app, _) = waiting();
        let before = retry(&app).unwrap().id;
        assert!(app.update(Msg::SignIn).units() > 0);
        let r = retry(&app).unwrap();
        assert!(r.trying && r.id != before);
        assert!(!login(&app).busy);
        // The timer of the wait that was cut short does nothing.
        assert_eq!(app.update(ResumeMsg::Due(before).into()).units(), 0);
    }

    #[test]
    fn another_server_or_another_way_in_stops_it() {
        for msg in [
            Msg::ServerInput("other.example.org".into()),
            Msg::LoginCodeToggle,
            Msg::LoginInviteSignup,
            Msg::Automation(AutomationMsg::DeviceStart),
        ] {
            let (mut app, _) = waiting();
            let id = retry(&app).unwrap().id;
            let what = format!("{msg:?}");
            let _ = app.update(msg);
            assert_eq!(app.update(ResumeMsg::Due(id).into()).units(), 0, "{what}");
            if matches!(app.screen, Screen::Login(_)) {
                assert!(retry(&app).is_none(), "{what}");
                assert_ne!(login(&app).error.as_deref(), Some(UNREACHABLE), "{what}");
            }
        }
    }

    #[test]
    fn a_session_that_is_over_ends_the_retry() {
        let over = "Your session on this device has ended. Sign in again to continue.";
        let (mut app, _) = waiting();
        let id = retry(&app).unwrap().id;
        let _ = app.update(ResumeMsg::Due(id).into());
        let _ = app.update(ResumeMsg::Answered(id, Err(BackendError(over.into()))).into());
        assert!(retry(&app).is_none());
        assert_eq!(login(&app).error.as_deref(), Some(over));
    }

    #[test]
    fn a_locked_key_store_waits_for_the_button() {
        let (mut app, mock) = booted();
        let task = app.update(Msg::LoginChecked(Ok(LoginStatus::KeyStoreLocked)));
        assert_eq!(task.units(), 0);
        assert!(login(&app).resume.locked && retry(&app).is_none());
        assert_eq!(login(&app).error.as_deref(), Some(LOCKED));
        assert!(app.update(ResumeMsg::Unlock.into()).units() > 0);
        assert!(login(&app).resume.unlocking);
        // One prompt at a time.
        assert_eq!(app.update(ResumeMsg::Unlock.into()).units(), 0);
        let still = BackendError("it did not answer".into());
        let _ = app.update(ResumeMsg::Unlocked(Err(still)).into());
        assert!(login(&app).resume.locked && !login(&app).resume.unlocking);
        assert!(login(&app).error.as_deref().unwrap().starts_with(LOCKED));
        let _ = app.update(ResumeMsg::Unlock.into());
        assert!(app.update(ResumeMsg::Unlocked(Ok(())).into()).units() > 0);
        mock.answer_logins([LoginStatus::SignedIn(me())]);
        let _ = app.update(Msg::LoginChecked(ask(&mock)));
        assert!(matches!(app.screen, Screen::Main));
    }
}
