// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Startup and sign-in: the login screen's messages, the invite and code flows.

use std::sync::Arc;

use iced::Task;

use crate::backend::LoginStatus;
use crate::real::NO_SERVER;

use super::resume;
use super::*;

/// The server as typed, if something was.
fn typed_server(l: &Login) -> Option<String> {
    Some(l.server.trim().to_owned()).filter(|s| !s.is_empty())
}

/// The invite in the box, which "Sign in" is to join with.
fn invite_to_join(l: &Login) -> Option<String> {
    (l.invite.as_ref().map(|_| ()))
        // Still being looked at: it is meant all the same.
        .or(l.invite_busy.then_some(()))
        .map(|()| l.invite_input.trim().to_owned())
        .filter(|c| !c.is_empty())
}

/// Another server: the code's link has to be opened there again.
fn forget_opened_code(l: &mut Login) {
    if l.code_step != CodeStep::Closed {
        l.code_step = CodeStep::Entering;
    }
}

impl App {
    /// The sign-in screen. A backend with a default server starts with it filled in and shown.
    pub(super) fn new_login(&self, error: Option<String>) -> Login {
        let server = self.backend.default_server();
        Login {
            server: server.unwrap_or_default(),
            error,
            ..Login::default()
        }
    }

    /// Waits for the browser, so that "Cancel" can end the wait.
    fn browser_sign_in(&mut self) -> Task<Msg> {
        let Screen::Login(l) = &self.screen else {
            return Task::none();
        };
        let (n, server) = (l.attempt, Some(l.signing_server.clone()));
        let (task, handle) = self
            .call(
                move |b| Box::pin(async move { b.start_login(server).await }),
                move |r| Msg::LoginAnswered(n, r),
            )
            .abortable();
        if let Screen::Login(l) = &mut self.screen {
            l.waiting = Some(handle);
        }
        task
    }

    /// Shows an error toast.
    pub(crate) fn toast(&mut self, text: impl Into<String>) {
        self.toast_as(crate::theme::ToastKind::Error, text);
    }

    /// Shows a toast of the given kind (its colour says how serious it is).
    pub(crate) fn toast_as(&mut self, kind: crate::theme::ToastKind, text: impl Into<String>) {
        self.toast = Some((text.into(), self.now, kind));
    }

    pub(crate) fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(Arc<dyn Backend>) -> iced::futures::future::BoxFuture<'static, Res<T>>
        + Send
        + 'static,
        map: impl Fn(Res<T>) -> Msg + Send + 'static,
    ) -> Task<Msg> {
        Task::perform(f(Arc::clone(&self.backend)), map)
    }

    /// Forgets what belongs to the account of before: every way a session ends goes
    /// through here, and so does the next sign-in.
    pub(crate) fn reset_session(&mut self) {
        // Nothing waits for the browser on behalf of the account that left.
        self.backend.cancel_confirmation(None);
        self.drop_notices();
        self.add_device = crate::add_device::AddDevice {
            run: self.add_device.run + 1,
            ..Default::default()
        };
        self.approval.comparing = None;
        self.passkey = crate::passkey_gate::PasskeyGate::default();
        self.search_hits.clear();
        self.approval.waiting = false;
        self.approval.comparison += 1;
        if self.approval.confirming.take().is_some() {
            self.approval.busy = false;
        }
        self.approval.confirm_run += 1;
        if self
            .toast
            .as_ref()
            .is_some_and(|t| t.0.starts_with("Connection lost"))
        {
            self.toast = None;
        }
        // A new epoch: late answers are dropped.
        self.account = crate::account::AccountState {
            epoch: self.account.epoch + 1,
            ..Default::default()
        };
        self.voice.records.clear();
        self.voice.records_asked.clear();
        self.files = crate::files::Files::default();
        self.invites.clear();
        self.own = self.own.next_account();
        self.settings = None;
        self.dialog = None;
    }

    pub(super) fn update_login(&mut self, msg: Msg) -> Task<Msg> {
        match &msg {
            Msg::LoginInviteSignup | Msg::LoginCodeToggle | Msg::LoginCodeOpen => self.stop_retry(),
            Msg::ServerInput(s) if matches!(&self.screen, Screen::Login(l) if l.server != *s) => {
                self.stop_retry();
            }
            _ => {}
        }
        match msg {
            Msg::LoginChecked(Ok(
                why @ (LoginStatus::Unreachable
                | LoginStatus::ClockWrong
                | LoginStatus::KeyStoreAway),
            )) => return self.start_retry(&why),
            Msg::LoginChecked(Ok(LoginStatus::KeyStoreLocked)) => self.key_store_locked(),
            Msg::SignIn if self.retrying_here() => {
                // What "Sign in and join" means is kept for when the session is up.
                if let Screen::Login(l) = &mut self.screen {
                    l.pending = invite_to_join(l);
                }
                return self.retry_now(true);
            }
            Msg::LoginChecked(Ok(LoginStatus::SignedIn(me))) | Msg::LoggedIn(Ok(me)) => {
                let mut offer = false;
                if let Screen::Login(l) = &mut self.screen {
                    self.pending_join = l.pending.take();
                    offer = l.via_code;
                }
                let task = self.start_main(me);
                if offer {
                    self.dialog = Some(Dialog::PasskeyOffer);
                }
                return task;
            }
            Msg::LoginChecked(Ok(LoginStatus::SignedOut)) => {
                self.screen = Screen::Login(self.new_login(None));
                self.demo_enter_code();
            }
            Msg::LoginChecked(Ok(LoginStatus::EndedBy(by))) => {
                self.screen = Screen::Login(self.new_login(None));
                self.demo_enter_code();
                self.devices.signed_out = Some(by);
            }
            // Nobody asked for a second window at sign-in.
            Msg::LoginChecked(Ok(LoginStatus::AlreadyRunning)) if self.autostart.minimized => {
                return self.quit();
            }
            Msg::LoginChecked(Ok(LoginStatus::AlreadyRunning)) => {
                self.screen = Screen::AlreadyRunning;
            }
            Msg::Quit => return self.quit(),
            Msg::LoginChecked(Err(e)) => {
                self.screen = Screen::Login(self.new_login(Some(e.0)));
            }
            Msg::ServerInput(s) => {
                if let Screen::Login(l) = &mut self.screen {
                    if l.server != s {
                        forget_opened_code(l);
                    }
                    l.server = s;
                }
            }
            Msg::CopyUnsent => {
                if let Screen::Login(l) = &self.screen {
                    return iced::clipboard::write(l.unsent.join("\n\n"));
                }
            }
            Msg::LoginInviteToggle => {
                if let Screen::Login(l) = &mut self.screen {
                    l.invite_open = !l.invite_open;
                }
            }
            Msg::LoginInviteInput(text) => {
                if let Screen::Login(l) = &mut self.screen {
                    l.invite_input = text;
                    l.invite = None;
                    l.note = None;
                }
            }
            Msg::LoginInviteCheck => {
                if let Screen::Login(l) = &mut self.screen
                    && !l.invite_busy
                {
                    l.invite_busy = true;
                    l.error = None;
                    l.note = None;
                    let (input, server) = (l.invite_input.clone(), typed_server(l));
                    return self.call(
                        move |b| Box::pin(async move { b.preview_invite(input, server).await }),
                        Msg::LoginInviteChecked,
                    );
                }
            }
            Msg::LoginInviteChecked(result) => {
                if let Screen::Login(l) = &mut self.screen {
                    l.invite_busy = false;
                    match result {
                        Ok(info) => {
                            // The account is made on the invite's server: sign in there.
                            // A sign-in under way keeps its own.
                            if !l.busy && l.server != info.server {
                                resume::stop(l);
                                forget_opened_code(l);
                                l.server.clone_from(&info.server);
                            }
                            if let Some(icon) = &info.icon {
                                self.images.loaded(&info.page_url, Ok(icon.clone()));
                            }
                            l.invite = Some(info);
                        }
                        Err(e) => {
                            l.invite = None;
                            l.error = Some(e.0);
                        }
                    }
                }
            }
            Msg::LoginInviteSignup => {
                if let Screen::Login(l) = &mut self.screen
                    && let Some(info) = &l.invite
                {
                    self.backend.open_url(info.page_url.clone());
                    l.note = Some(
                        "Finish creating your account in the browser, then press \"Sign in and join\" here."
                            .to_owned(),
                    );
                }
            }
            Msg::LoginCodeToggle => {
                if let Screen::Login(l) = &mut self.screen {
                    l.code_step = if l.code_step == CodeStep::Closed {
                        CodeStep::Entering
                    } else {
                        CodeStep::Closed
                    };
                    l.error = None;
                    if l.code_step == CodeStep::Entering {
                        let empty = l.server.trim().is_empty();
                        return iced::widget::operation::focus(if empty {
                            "login-server"
                        } else {
                            "login-code"
                        });
                    }
                }
            }
            Msg::LoginCodeInput(text) => {
                if let Screen::Login(l) = &mut self.screen
                    && l.code_step != CodeStep::Opening
                {
                    l.code_input = text;
                    l.error = None;
                    // A changed code needs its link opened again.
                    l.code_step = CodeStep::Entering;
                }
            }
            Msg::LoginCodeOpen => {
                if let Screen::Login(l) = &mut self.screen
                    && l.code_step == CodeStep::Entering
                    && !l.code_input.trim().is_empty()
                {
                    let Some(server) = typed_server(l) else {
                        l.error = Some(NO_SERVER.to_owned());
                        return Task::none();
                    };
                    l.code_step = CodeStep::Opening;
                    l.error = None;
                    l.code_server = Some(server.clone());
                    let input = l.code_input.clone();
                    return self.call(
                        move |b| {
                            Box::pin(async move { b.open_signin_code(Some(server), input).await })
                        },
                        Msg::LoginCodeOpened,
                    );
                }
            }
            Msg::LoginCodeOpened(result) => {
                if let Screen::Login(l) = &mut self.screen
                    && l.code_step == CodeStep::Opening
                {
                    match result {
                        Ok(()) => l.code_step = CodeStep::Opened,
                        Err(e) => {
                            l.code_step = CodeStep::Entering;
                            l.error = Some(e.0);
                        }
                    }
                }
            }
            Msg::LoginCodeContinue => {
                if let Screen::Login(l) = &mut self.screen
                    && l.code_step == CodeStep::Opened
                    && !l.busy
                    && let Some(server) = l.code_server.clone()
                {
                    resume::stop(l);
                    l.signing_server = server;
                    self.devices.listening = false;
                    self.devices.signed_out = None;
                    l.busy = true;
                    l.via_code = true;
                    l.error = None;
                    l.attempt += 1;
                    return self.browser_sign_in();
                }
            }
            Msg::PasskeyOfferAccept => {
                self.dialog = None;
                return self.call(
                    |b| Box::pin(async move { b.manage_passkeys().await }),
                    Msg::Ignored,
                );
            }
            Msg::SignIn => {
                if let Screen::Login(l) = &mut self.screen
                    && !l.busy
                {
                    let Some(server) = typed_server(l) else {
                        l.error = Some(NO_SERVER.to_owned());
                        return Task::none();
                    };
                    // Listening to the ended session stops before the next one begins.
                    self.devices.listening = false;
                    self.devices.signed_out = None;
                    resume::stop(l);
                    l.signing_server.clone_from(&server);
                    l.waiting = None;
                    l.busy = true;
                    l.checking = true;
                    l.via_code = false;
                    l.error = None;
                    l.attempt += 1;
                    l.pending = invite_to_join(l);
                    let n = l.attempt;
                    return self.call(
                        move |b| Box::pin(async move { b.check_server(server).await }),
                        move |r| Msg::ServerChecked(n, r),
                    );
                }
            }
            Msg::ServerChecked(n, result) => {
                if let Screen::Login(l) = &mut self.screen
                    && l.checking
                    && l.attempt == n
                {
                    l.checking = false;
                    match result {
                        Ok(()) => return self.browser_sign_in(),
                        Err(e) => {
                            l.busy = false;
                            l.error = Some(e.0);
                        }
                    }
                }
            }
            Msg::LoginAnswered(n, result) => {
                if let Screen::Login(l) = &self.screen
                    && l.busy
                    && l.attempt == n
                {
                    self.backend.sign_in_done();
                    return self.update_login(Msg::LoggedIn(result));
                }
            }
            Msg::SignInCancel => {
                if let Screen::Login(l) = &mut self.screen
                    && l.busy
                {
                    l.attempt += 1;
                    l.busy = false;
                    l.checking = false;
                    l.via_code = false;
                    l.pending = None;
                    if let Some(wait) = l.waiting.take() {
                        wait.abort();
                        // Also after it is over: its answer is dropped now.
                        self.backend.cancel_sign_in();
                    }
                }
            }
            Msg::LoggedIn(Err(e)) => {
                if let Screen::Login(l) = &mut self.screen {
                    l.busy = false;
                    l.error = Some(e.0);
                }
            }
            Msg::SignOut => {
                return self.call(
                    |b| Box::pin(async move { b.logout().await }),
                    |r| crate::devices::DevicesMsg::LoggedOut(r).into(),
                );
            }
            Msg::SignedOut => {
                self.reset_session();
                self.devices = crate::devices::DevicesUi::default();
                let back = self.end_call_ui();
                self.chat = None;
                self.screen = Screen::Login(self.new_login(None));
                return back;
            }

            _ => {}
        }
        Task::none()
    }
}

#[cfg(test)]
mod invite_tests {
    use super::*;
    use crate::mock::MockBackend;

    fn signed_out() -> App {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let _ = app.update(Msg::LoginChecked(Ok(LoginStatus::SignedOut)));
        app
    }

    fn info(signup: bool) -> InviteInfo {
        InviteInfo {
            description: String::new(),
            members: 0,
            community: None,
            dm: true,
            title: "Alice".into(),
            detail: "Alice invites you to chat.".into(),
            signup_available: signup,
            server: "https://chat.example.org".into(),
            page_url: "https://chat.example.org/invite/abc".into(),
            icon: None,
        }
    }

    fn login(app: &App) -> &Login {
        match &app.screen {
            Screen::Login(l) => l,
            _ => panic!("not on the sign-in screen"),
        }
    }

    #[test]
    fn a_previewed_invite_sets_the_server_and_waits_for_sign_in() {
        let mut app = signed_out();
        let _ = app.update(Msg::LoginInviteToggle);
        let _ = app.update(Msg::LoginInviteInput(
            "https://chat.example.org/invite/abc".into(),
        ));
        let _ = app.update(Msg::LoginInviteChecked(Ok(info(true))));
        let l = login(&app);
        assert!(l.invite_open && l.invite.is_some());
        assert_eq!(l.server, "https://chat.example.org");
        assert!(l.pending.is_none(), "nothing is joined before signing in");
        // Typing again forgets the preview.
        let _ = app.update(Msg::LoginInviteInput("other".into()));
        assert!(login(&app).invite.is_none());
    }

    #[test]
    fn signing_in_with_an_invite_remembers_it_until_the_lists_are_loaded() {
        let mut app = signed_out();
        let link = "https://chat.example.org/invite/abc";
        let _ = app.update(Msg::LoginInviteInput(link.into()));
        let _ = app.update(Msg::LoginInviteChecked(Ok(info(false))));
        let _ = app.update(Msg::SignIn);
        assert_eq!(login(&app).pending.as_deref(), Some(link));
        let me = User {
            id: crate::backend::UserId::new("me@chat.example.org"),
            name: "Me".into(),
            handle: "me@chat.example.org".into(),
            presence: Presence::Online,
            status: crate::status::UserStatus::default(),
            avatar: None,
            bot: false,
            persona: None,
        };
        let _ = app.update(Msg::LoggedIn(Ok(me)));
        assert_eq!(app.pending_join.as_deref(), Some(link));
        assert!(matches!(app.screen, Screen::Main));
    }

    #[test]
    fn a_second_app_says_that_harmony_runs_and_only_closes() {
        let mut app = signed_out();
        let _ = app.update(Msg::LoginChecked(Ok(LoginStatus::AlreadyRunning)));
        assert!(matches!(app.screen, Screen::AlreadyRunning));
        assert!(app.update(Msg::Quit).units() > 0);
    }

    #[test]
    fn enter_and_escape_close_the_page_of_a_second_app() {
        use iced::keyboard::{Key, key::Named};
        let mut app = signed_out();
        let _ = app.update(Msg::LoginChecked(Ok(LoginStatus::AlreadyRunning)));
        assert!(app.update(Msg::Escape).units() > 0);
        assert!(crate::app::closes_the_second_app(&Key::Named(Named::Enter)));
        assert!(!crate::app::closes_the_second_app(&Key::Named(Named::Tab)));
    }

    #[test]
    fn signing_in_without_an_invite_joins_nothing() {
        let mut app = signed_out();
        let _ = app.update(Msg::SignIn);
        assert!(login(&app).pending.is_none());
    }

    #[test]
    fn the_signup_button_opens_the_browser_and_guides_the_user_back() {
        let mut app = signed_out();
        let _ = app.update(Msg::LoginInviteChecked(Ok(info(true))));
        let _ = app.update(Msg::LoginInviteSignup);
        assert!(
            login(&app)
                .note
                .as_deref()
                .is_some_and(|n| n.contains("browser"))
        );
    }

    #[test]
    fn the_picture_of_the_community_invited_to_is_ready_to_draw() {
        let mut app = signed_out();
        let mut with_icon = info(false);
        with_icon.icon = Some(vec![crate::images::Decoded {
            width: 64,
            height: 64,
            rgba: vec![255; 64 * 64 * 4],
        }]);
        let _ = app.update(Msg::LoginInviteToggle);
        let _ = app.update(Msg::LoginInviteChecked(Ok(with_icon)));
        let url = login(&app).invite.as_ref().unwrap().page_url.clone();
        assert!(app.images.at(&url, 48.0, 48.0).is_some());
    }

    #[test]
    fn the_card_of_an_invite_in_a_message_draws_the_picture_too() {
        use crate::invite_card::{CardState, InviteMsg, InviteRef};
        let mut app = signed_out();
        let mut with_icon = info(false);
        with_icon.icon = Some(vec![crate::images::Decoded {
            width: 64,
            height: 64,
            rgba: vec![255; 64 * 64 * 4],
        }]);
        let url = with_icon.page_url.clone();
        let invite = InviteRef {
            host: None,
            code: "abc".into(),
            link: "https://chat.example/invite/abc".into(),
        };
        let asked = app.invites.start(&invite, false).unwrap();
        let loaded = InviteMsg::Loaded(invite.key(), asked, Ok(with_icon));
        let _ = app.update(Msg::Invite(loaded));
        assert!(app.images.at(&url, 44.0, 44.0).is_some());
        // Kept once.
        assert!(matches!(app.invites.get(&invite), Some(CardState::Ok(i)) if i.icon.is_none()));
    }

    #[test]
    fn a_refused_preview_shows_the_error_and_keeps_the_box_open() {
        let mut app = signed_out();
        let _ = app.update(Msg::LoginInviteToggle);
        let _ = app.update(Msg::LoginInviteChecked(Err(BackendError(
            "That invite is not valid any more.".into(),
        ))));
        let l = login(&app);
        assert!(l.invite.is_none() && l.invite_open);
        assert_eq!(
            l.error.as_deref(),
            Some("That invite is not valid any more.")
        );
    }
}

#[cfg(test)]
mod code_tests {
    use super::*;
    use crate::mock::MockBackend;

    fn signed_out() -> App {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let _ = app.update(Msg::LoginChecked(Ok(LoginStatus::SignedOut)));
        let _ = app.update(Msg::ServerInput("chat.example.org".into()));
        app
    }

    fn login(app: &App) -> &Login {
        match &app.screen {
            Screen::Login(l) => l,
            _ => panic!("not on the sign-in screen"),
        }
    }

    fn me() -> User {
        User {
            id: crate::backend::UserId::new("me@chat.example.org"),
            name: "Me".into(),
            handle: "me@chat.example.org".into(),
            presence: Presence::Online,
            status: crate::status::UserStatus::default(),
            avatar: None,
            bot: false,
            persona: None,
        }
    }

    #[test]
    fn the_code_box_opens_and_closes() {
        let mut app = signed_out();
        assert_eq!(login(&app).code_step, CodeStep::Closed);
        let _ = app.update(Msg::LoginCodeToggle);
        assert_eq!(login(&app).code_step, CodeStep::Entering);
        let _ = app.update(Msg::LoginCodeToggle);
        assert_eq!(login(&app).code_step, CodeStep::Closed);
    }

    #[test]
    fn nothing_is_opened_without_a_code() {
        let mut app = signed_out();
        let _ = app.update(Msg::LoginCodeToggle);
        let _ = app.update(Msg::LoginCodeInput("   ".into()));
        let _ = app.update(Msg::LoginCodeOpen);
        assert_eq!(login(&app).code_step, CodeStep::Entering);
    }

    #[test]
    fn opening_the_link_waits_for_the_user_to_continue() {
        let mut app = signed_out();
        let _ = app.update(Msg::LoginCodeToggle);
        let _ = app.update(Msg::LoginCodeInput("BBmjB5".into()));
        let _ = app.update(Msg::LoginCodeOpen);
        assert_eq!(login(&app).code_step, CodeStep::Opening);
        // The login does not start before the browser has the link.
        let _ = app.update(Msg::LoginCodeContinue);
        assert!(!login(&app).busy);
        let _ = app.update(Msg::LoginCodeOpened(Ok(())));
        assert_eq!(login(&app).code_step, CodeStep::Opened);
        let _ = app.update(Msg::LoginCodeContinue);
        let l = login(&app);
        assert!(l.busy && l.via_code);
    }

    #[test]
    fn a_refused_code_shows_the_error_and_lets_the_user_try_again() {
        let mut app = signed_out();
        let _ = app.update(Msg::LoginCodeToggle);
        let _ = app.update(Msg::LoginCodeInput("bad".into()));
        let _ = app.update(Msg::LoginCodeOpen);
        let _ = app.update(Msg::LoginCodeOpened(Err(BackendError("No.".into()))));
        let l = login(&app);
        assert_eq!(l.code_step, CodeStep::Entering);
        assert_eq!(l.error.as_deref(), Some("No."));
        let _ = app.update(Msg::LoginCodeInput("good".into()));
        assert!(login(&app).error.is_none());
    }

    #[test]
    fn a_changed_code_must_be_opened_again() {
        let mut app = signed_out();
        let _ = app.update(Msg::LoginCodeInput("one".into()));
        let _ = app.update(Msg::LoginCodeOpen);
        let _ = app.update(Msg::LoginCodeOpened(Ok(())));
        let _ = app.update(Msg::LoginCodeInput("two".into()));
        assert_eq!(login(&app).code_step, CodeStep::Entering);
    }

    /// Signed in on an approved device whose account has no passkey.
    fn without_passkey() -> App {
        use crate::passkey_gate::PasskeyMsg;
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let _ = app.update(Msg::LoggedIn(Ok(me())));
        let n = app.sign_ins;
        let task = app.update(Msg::Passkey(PasskeyMsg::Answered(n, Ok(true))));
        assert!(task.units() > 0, "the focus is taken away");
        assert!(app.passkey_gate_open());
        app
    }

    #[test]
    fn the_passkey_is_asked_about_once_the_device_is_known_to_be_approved() {
        use crate::approval::ApprovalMsg;
        use crate::backend::Approval;
        for (state, asked) in [(Approval::Waiting, false), (Approval::Approved, true)] {
            let (mut app, _) = App::boot(
                Arc::new(MockBackend::new()),
                Arc::new(crate::picker::FixedPicker::default()),
            );
            let _ = app.update(Msg::LoggedIn(Ok(me())));
            assert!(!app.passkey.asked);
            let _ = app.update(Msg::Approval(ApprovalMsg::Loaded(Ok(state))));
            assert_eq!(app.passkey.asked, asked);
        }
    }

    #[test]
    fn an_account_without_a_passkey_is_asked_for_one_it_cannot_close() {
        use crate::passkey_gate::PasskeyMsg;
        let mut app = without_passkey();
        let n = app.sign_ins;
        // The answer for an account that has left.
        let _ = app.update(Msg::Passkey(PasskeyMsg::Answered(n - 1, Ok(false))));
        assert!(app.passkey_gate_open());
        // A recovery code, shown once, stays underneath.
        app.dialog = Some(Dialog::Recovery(
            Some("CODE".into()),
            crate::app::Form::default(),
        ));
        for msg in [
            Msg::Escape,
            Msg::CloseDialog,
            Msg::DialogPressedOutside,
            Msg::OpenDialog(Dialog::Switcher {
                query: String::new(),
                selected: 0,
            }),
        ] {
            let _ = app.update(msg);
            assert!(app.passkey_gate_open());
            assert!(matches!(app.dialog, Some(Dialog::Recovery(..))));
        }
        let _ = app.update(Msg::Composer(iced::widget::text_editor::Action::Edit(
            iced::widget::text_editor::Edit::Insert('a'),
        )));
        assert!(app.composer.text().trim().is_empty());
        for msg in [
            Msg::FileDropped("/nonexistent/file".into()),
            Msg::Paste(crate::app::PasteMsg::Ask(crate::app::DropTarget::Main)),
            Msg::Submit,
        ] {
            assert!(app.under_passkey_gate(&msg), "{msg:?}");
        }
        app.approval.state = crate::backend::Approval::Waiting;
        assert!(!app.passkey_gate_open(), "a device that waits is not asked");
        app.approval.state = crate::backend::Approval::Approved;
        // Enter presses the button.
        let _ = app.update(Msg::AddDevice(crate::add_device::AddMsg::Enter));
        assert!(app.passkey.waiting);
        let _ = app.update(Msg::Passkey(PasskeyMsg::Opened(
            n,
            Err(crate::backend::BackendError("no browser".into())),
        )));
        assert!(app.passkey.no_browser);
        let _ = app.update(Msg::Passkey(PasskeyMsg::Answered(n, Ok(false))));
        assert!(!app.passkey_gate_open());
    }

    #[test]
    fn a_passkey_is_offered_once_after_signing_in_with_a_code() {
        let mut app = signed_out();
        let _ = app.update(Msg::LoginCodeInput("BBmjB5".into()));
        let _ = app.update(Msg::LoginCodeOpen);
        let _ = app.update(Msg::LoginCodeOpened(Ok(())));
        let _ = app.update(Msg::LoginCodeContinue);
        let _ = app.update(Msg::LoggedIn(Ok(me())));
        assert!(matches!(app.dialog, Some(Dialog::PasskeyOffer)));
        // "Not now" just closes it, and it does not come back.
        let _ = app.update(Msg::CloseDialog);
        assert!(app.dialog.is_none());
    }

    #[test]
    fn a_normal_sign_in_offers_no_passkey() {
        let mut app = signed_out();
        let _ = app.update(Msg::SignIn);
        let _ = app.update(Msg::LoggedIn(Ok(me())));
        assert!(app.dialog.is_none());
    }

    #[test]
    fn accepting_the_offer_closes_it() {
        let mut app = signed_out();
        app.dialog = Some(Dialog::PasskeyOffer);
        let _ = app.update(Msg::PasskeyOfferAccept);
        assert!(app.dialog.is_none());
    }
}

#[cfg(test)]
mod server_tests {
    use super::*;
    use crate::mock::MockBackend;

    fn signed_out() -> App {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let _ = app.update(Msg::LoginChecked(Ok(LoginStatus::SignedOut)));
        app
    }

    fn login(app: &App) -> &Login {
        match &app.screen {
            Screen::Login(l) => l,
            _ => panic!("not on the sign-in screen"),
        }
    }

    fn typed(server: &str) -> App {
        let mut app = signed_out();
        let _ = app.update(Msg::ServerInput(server.into()));
        app
    }

    #[test]
    fn an_empty_field_asks_for_the_address() {
        let mut app = signed_out();
        assert!(login(&app).server.is_empty(), "a newcomer starts empty");
        for msg in [
            Msg::SignIn,
            Msg::Automation(crate::automation::AutomationMsg::DeviceStart),
        ] {
            let _ = app.update(msg);
            let l = login(&app);
            assert!(!l.busy && app.automation.device.is_none());
            assert_eq!(l.error.as_deref(), Some("Enter your server's address"));
        }
        let _ = app.update(Msg::LoginCodeToggle);
        let _ = app.update(Msg::LoginCodeInput("BBmjB5".into()));
        let _ = app.update(Msg::LoginCodeOpen);
        assert_eq!(login(&app).code_step, CodeStep::Entering);
        assert_eq!(
            login(&app).error.as_deref(),
            Some("Enter your server's address")
        );
        // It can be given right there, and the code stays.
        let _ = app.update(Msg::ServerInput("chat.example".into()));
        assert_eq!(login(&app).code_step, CodeStep::Entering);
        assert_eq!(login(&app).code_input, "BBmjB5");
        let _ = app.update(Msg::LoginCodeOpen);
        assert_eq!(login(&app).code_step, CodeStep::Opening);
        assert_eq!(login(&app).error, None);
    }

    #[test]
    fn the_server_is_looked_at_before_the_browser() {
        let mut app = typed("nowhere.example");
        let _ = app.update(Msg::SignIn);
        let l = login(&app);
        assert!(l.busy && l.checking && l.waiting.is_none());
        let n = l.attempt;
        let _ = app.update(Msg::ServerChecked(n, Err(BackendError("x".into()))));
        let l = login(&app);
        assert!(!l.busy && !l.checking);
        assert_eq!(l.error.as_deref(), Some("x"));
        let _ = app.update(Msg::SignIn);
        let n = login(&app).attempt;
        let _ = app.update(Msg::ServerChecked(n, Ok(())));
        let l = login(&app);
        assert!(l.busy && !l.checking && l.waiting.is_some());
    }

    #[test]
    fn late_answers_after_cancel_are_ignored() {
        let mut app = typed("chat.example.org");
        let _ = app.update(Msg::SignIn);
        let n = login(&app).attempt;
        let _ = app.update(Msg::SignInCancel);
        assert!(!login(&app).busy && !login(&app).checking);
        let _ = app.update(Msg::ServerChecked(n, Ok(())));
        assert!(!login(&app).busy && login(&app).waiting.is_none());
        let _ = app.update(Msg::SignIn);
        let n = login(&app).attempt;
        let _ = app.update(Msg::ServerChecked(n, Ok(())));
        let _ = app.update(Msg::SignInCancel);
        assert!(!login(&app).busy && login(&app).waiting.is_none());
        let _ = app.update(Msg::LoginAnswered(n, Err(BackendError("late".into()))));
        assert!(login(&app).error.is_none());
        let _ = app.update(Msg::LoginAnswered(n, Ok(crate::mock::seed_user())));
        assert!(matches!(app.screen, Screen::Login(_)));
    }

    #[test]
    fn the_answer_of_the_current_attempt_signs_in() {
        let mut app = typed("chat.example.org");
        let _ = app.update(Msg::SignIn);
        let n = login(&app).attempt;
        let _ = app.update(Msg::ServerChecked(n, Ok(())));
        let _ = app.update(Msg::LoginAnswered(n, Ok(crate::mock::seed_user())));
        assert!(matches!(app.screen, Screen::Main));
    }

    #[test]
    fn no_connection_line_on_the_sign_in_screen() {
        let mut app = signed_out();
        let _ = app.update(Msg::Event(crate::backend::Event::Notice(
            "Connection lost. Reconnecting...".into(),
        )));
        assert!(app.toast.is_none());
    }
}

impl Login {
    /// What signing in again costs, when an earlier session ended. A session that merely could
    /// not be resumed (the server did not answer) is taken up by signing in, as it is.
    pub fn sign_in_again_note(&self) -> Option<&'static str> {
        self.error
            .as_deref()
            .filter(|e| e.contains("Sign in again"))
            .filter(|e| {
                !e.starts_with("Could not resume your session") || e.contains("refused the session")
            })
            .map(|_| {
                "Signing in again sets this computer up as a new device. To keep reading older \
                 messages, then approve it from another of your signed-in devices or enter your \
                 recovery code. Without either they cannot be read here any more."
            })
    }

    pub fn unsent_note(&self) -> Option<&'static str> {
        (!self.unsent.is_empty())
            .then_some("Messages that were not sent are lost when you sign in again.")
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::backend::Event;
    use crate::mock::MockBackend;

    #[test]
    fn an_ended_session_says_what_signing_in_again_costs_and_keeps_the_unsent_texts() {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let mut chat = Chat::new(crate::mock::seed_user());
        chat.nav = Nav::Dm(ChannelId::new("d1"));
        let out = chat.send("not sent yet", None, vec![], 1).unwrap();
        chat.send_result(
            &out.channel,
            &out.client_id,
            Err(crate::backend::BackendError("down".into())),
        );
        app.chat = Some(chat);
        let _ = app.update(Msg::Event(Event::SessionEnded(
            "Your certificate expired and could not be renewed. Sign in again to continue.".into(),
        )));
        let Screen::Login(login) = &app.screen else {
            panic!("not the sign-in screen");
        };
        assert_eq!(login.unsent, ["not sent yet"]);
        let note = login.sign_in_again_note().expect("a note");
        assert!(
            note.contains("sets this computer up as a new device"),
            "{note}"
        );
        assert!(login.unsent_note().is_some());
    }

    #[test]
    fn a_session_that_may_still_resume_does_not_warn_of_a_new_device() {
        let note = |error: &str| {
            Login {
                error: Some(error.into()),
                ..Login::default()
            }
            .sign_in_again_note()
        };
        assert!(note(
            "Could not resume your session (The server did not answer in time.). Sign in again to continue."
        )
        .is_none());
        assert!(note(
            "Could not resume your session (The server refused the session (x).). Sign in again to continue."
        )
        .is_some());
        assert!(note("Your session has ended. Sign in again.").is_some());
    }

    #[test]
    fn a_first_sign_in_has_nothing_to_warn_about() {
        let login = Login::default();
        assert!(login.sign_in_again_note().is_none());
        assert!(login.unsent_note().is_none());
    }
}

#[cfg(test)]
mod one_sign_in_tests {
    use super::*;
    use crate::backend::Event;
    use crate::mock::MockBackend;

    const A: &str = "https://a.example";
    const B: &str = "https://b.example";

    fn signed_out() -> (App, Arc<MockBackend>) {
        let backend = Arc::new(MockBackend::new());
        let (mut app, _) = App::boot(
            backend.clone(),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let _ = app.update(Msg::LoginChecked(Ok(LoginStatus::SignedOut)));
        (app, backend)
    }

    fn login(app: &App) -> &Login {
        match &app.screen {
            Screen::Login(l) => l,
            _ => panic!("not on the sign-in screen"),
        }
    }

    fn invite_of_b() -> InviteInfo {
        InviteInfo {
            description: String::new(),
            members: 0,
            community: None,
            dm: true,
            title: "Bob".into(),
            detail: String::new(),
            signup_available: false,
            server: B.into(),
            page_url: format!("{B}/invite/x"),
            icon: None,
        }
    }

    fn press(app: &mut App, server: &str) {
        let _ = app.update(Msg::ServerInput(server.into()));
        let _ = app.update(Msg::SignIn);
    }

    #[test]
    fn a_second_end_of_the_session_keeps_the_sign_in_and_the_unsent_texts() {
        let (mut app, _) = signed_out();
        let mut chat = Chat::new(crate::mock::seed_user());
        chat.nav = Nav::Dm(ChannelId::new("d1"));
        let out = chat.send("not sent yet", None, vec![], 1).unwrap();
        chat.send_result(
            &out.channel,
            &out.client_id,
            Err(crate::backend::BackendError("down".into())),
        );
        app.chat = Some(chat);
        let _ = app.update(Msg::Event(Event::SessionEnded("removed".into())));
        press(&mut app, A);
        let _ = app.update(Msg::Event(Event::SessionEnded("closed".into())));
        let l = login(&app);
        assert!(l.busy && l.checking);
        assert_eq!(l.server, A);
        assert_eq!(l.unsent, ["not sent yet"]);
    }

    #[test]
    fn an_invite_answer_during_the_sign_in_does_not_change_its_server() {
        let (mut app, _) = signed_out();
        let _ = app.update(Msg::LoginInviteInput(format!("{B}/invite/x")));
        let _ = app.update(Msg::LoginInviteCheck);
        press(&mut app, A);
        let _ = app.update(Msg::LoginInviteChecked(Ok(invite_of_b())));
        let _ = app.update(Msg::ServerChecked(1, Ok(())));
        let l = login(&app);
        assert_eq!(l.server, A);
        assert_eq!(l.signing_server, A);
        assert_eq!(l.pending, Some(format!("{B}/invite/x")));
    }

    fn open_code(app: &mut App, server: &str) {
        let _ = app.update(Msg::ServerInput(server.into()));
        let _ = app.update(Msg::LoginCodeToggle);
        let _ = app.update(Msg::LoginCodeInput("BBmjB5".into()));
        let _ = app.update(Msg::LoginCodeOpen);
        let _ = app.update(Msg::LoginCodeOpened(Ok(())));
    }

    #[test]
    fn continue_after_a_code_goes_to_the_server_the_code_was_opened_for() {
        let (mut app, _) = signed_out();
        open_code(&mut app, A);
        let _ = app.update(Msg::LoginCodeContinue);
        assert_eq!(login(&app).signing_server, A);
    }

    #[test]
    fn another_server_in_the_field_asks_for_the_code_to_be_opened_again() {
        for change in [
            Msg::ServerInput(B.into()),
            Msg::ServerInput(String::new()),
            Msg::LoginInviteChecked(Ok(invite_of_b())),
        ] {
            let (mut app, _) = signed_out();
            open_code(&mut app, A);
            let _ = app.update(change);
            assert!(matches!(login(&app).code_step, CodeStep::Entering));
            let _ = app.update(Msg::LoginCodeContinue);
            assert!(!login(&app).busy);
        }
    }

    #[test]
    fn cancel_and_a_taken_answer_are_said_to_the_backend() {
        let (mut app, backend) = signed_out();
        press(&mut app, A);
        // Nothing has been started while the server is looked at.
        let _ = app.update(Msg::SignInCancel);
        assert!(backend.sign_in_ends().is_empty());
        let _ = app.update(Msg::SignIn);
        let n = login(&app).attempt;
        let _ = app.update(Msg::ServerChecked(n, Ok(())));
        let _ = app.update(Msg::SignInCancel);
        assert_eq!(backend.sign_in_ends(), ["cancelled"]);
        let _ = app.update(Msg::SignIn);
        let n = login(&app).attempt;
        let _ = app.update(Msg::ServerChecked(n, Ok(())));
        let _ = app.update(Msg::LoginAnswered(
            n,
            Err(crate::backend::BackendError("no".into())),
        ));
        assert_eq!(backend.sign_in_ends(), ["cancelled", "done"]);
    }
}
