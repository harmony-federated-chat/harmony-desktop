// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! "Add a device" in Settings, one step at a time (web `add-device.ts`): the state, its
//! messages and what they do. The widgets are in [`crate::view_add_device`].
//!
//! What the app can see of the new device: its sign-in, which the server marks as made with a
//! new-device link, and its approval. A phone that only makes a passkey in its browser is not
//! seen.

use std::time::Duration;

use iced::{Task, widget::operation};

use crate::account::ShownLink;
use crate::app::{App, CodeStep, Dialog, Msg, Screen};
use crate::approval::ApprovalMsg;
use crate::backend::{AccessLink, BackendError, Page, now_ms};

type Res<T> = Result<T, BackendError>;

/// The one line shown with a code.
pub const SHARE_WARNING: &str = "Only for you: anyone who sees this can sign in as you.";

/// A device given the link is approved by itself in a moment; one given only the code is not,
/// and after this long the codes are compared.
pub const APPROVE_AFTER: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Step {
    #[default]
    Choose,
    Scan,
    Open,
    Code,
    Approve,
    Done,
}

impl Step {
    /// Of three: what to add, connecting it, finishing.
    pub fn number(self) -> u8 {
        match self {
            Step::Choose => 1,
            Step::Scan | Step::Open | Step::Code => 2,
            Step::Approve | Step::Done => 3,
        }
    }

    pub fn heading(self) -> &'static str {
        match self {
            Step::Choose => "What do you want to add?",
            Step::Scan => "Scan this with your phone's camera",
            Step::Open => "Open Harmony on the computer",
            Step::Code => "Enter this code there",
            Step::Approve => "Approve the new device",
            Step::Done => "Done, your new device is signed in",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Phone,
    Computer,
}

#[derive(Default)]
pub struct AddDevice {
    pub open: bool,
    pub step: Step,
    /// The choice the keyboard is on.
    pub computer: bool,
    /// The code on screen.
    pub link: Option<ShownLink>,
    /// The code is being made.
    pub busy: bool,
    pub error: Option<String>,
    /// The code ran out.
    pub expired: bool,
    /// The new device's session, once it signed in.
    pub session: Option<String>,
    /// Counts what is shown, so that late answers and timers are dropped.
    pub run: u64,
    /// Sign-ins seen before the code was made: none of them is the new device.
    pub(crate) known: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum AddMsg {
    Open,
    Choose(Kind),
    /// "Next": the computer is ready for the code.
    Next,
    Back,
    NewCode,
    Made(u64, Res<AccessLink>),
    Expired(u64),
    /// The new device was not approved by itself.
    ApproveDue(u64),
    /// "This wasn't me".
    NotMe,
    /// The Enter key: the step's main button, except the one that approves.
    Enter,
    /// Tab or an arrow: the other choice.
    Move,
    Cancelled(Res<()>),
}

impl From<AddMsg> for Msg {
    fn from(m: AddMsg) -> Self {
        Msg::AddDevice(m)
    }
}

impl App {
    pub(crate) fn update_add_device(&mut self, msg: AddMsg) -> Task<Msg> {
        use AddMsg as M;
        let open = self.add_device.open;
        match msg {
            M::Open => {
                let drop = self.drop_code();
                self.add_device = AddDevice {
                    open: true,
                    run: self.add_device.run,
                    ..AddDevice::default()
                };
                self.dialog = Some(Dialog::AddDevice);
                return Task::batch([drop, operation::focus("no-field")]);
            }
            M::Choose(Kind::Phone) if open => {
                self.add_device.step = Step::Scan;
                return self.make_code();
            }
            M::Choose(Kind::Computer) if open => {
                self.add_device.computer = true;
                self.add_device.step = Step::Open;
            }
            M::Next if open => {
                self.add_device.step = Step::Code;
                return self.make_code();
            }
            M::Back if open => {
                let to = if self.add_device.step == Step::Code {
                    Step::Open
                } else {
                    Step::Choose
                };
                let drop = self.drop_code();
                self.add_device.step = to;
                return drop;
            }
            M::NewCode if open => return self.make_code(),
            M::Made(run, r) => return self.code_made(run, r),
            M::Expired(run) => {
                let a = &mut self.add_device;
                if run == a.run && a.session.is_none() {
                    a.link = None;
                    a.expired = true;
                }
            }
            M::ApproveDue(run) => {
                let a = &mut self.add_device;
                if run == a.run && a.step != Step::Done && a.session.is_some() {
                    a.link = None;
                    a.step = Step::Approve;
                }
            }
            M::NotMe => {
                if let Some(session) = self.add_device.session.clone() {
                    let _ = self.update(Msg::CloseDialog);
                    return self.update_approval(ApprovalMsg::NotMe(session));
                }
            }
            M::Enter if open => return self.add_device_enter(),
            // The other stepper: Enter goes on there too.
            M::Enter if matches!(self.dialog, Some(Dialog::MoveAccount(_))) => {
                return self.update_account(crate::account::AccountMsg::MoveSubmit);
            }
            M::Move if open && self.add_device.step == Step::Choose => {
                self.add_device.computer = !self.add_device.computer;
            }
            M::Cancelled(Err(e)) => self.toast(format!(
                "The code could not be cancelled and works until it expires: {e}"
            )),
            _ => {}
        }
        Task::none()
    }

    /// Enter does what the step's main button does, but never approves: that takes a press, after
    /// the numbers were compared.
    fn add_device_enter(&mut self) -> Task<Msg> {
        let a = &self.add_device;
        let msg: Msg = match a.step {
            Step::Choose if a.computer => AddMsg::Choose(Kind::Computer).into(),
            Step::Choose => AddMsg::Choose(Kind::Phone).into(),
            Step::Open => AddMsg::Next.into(),
            Step::Scan | Step::Code if a.error.is_some() || a.expired => AddMsg::NewCode.into(),
            Step::Code => match &a.link {
                Some(shown) => Msg::CopyText(shown.link.url.clone()),
                None => return Task::none(),
            },
            Step::Scan => return Task::none(),
            Step::Approve => {
                let Some(session) = a.session.clone() else {
                    return Task::none();
                };
                if self.approval.codes.contains_key(&session) {
                    return Task::none();
                }
                Msg::Approval(ApprovalMsg::Compare(session))
            }
            Step::Done => Msg::CloseDialog,
        };
        self.update(msg)
    }

    /// Makes the code: only after a press.
    fn make_code(&mut self) -> Task<Msg> {
        let drop = self.drop_code();
        let sign_ins = self.approval.notices.iter();
        self.add_device.known = sign_ins.map(|n| n.session.clone()).collect();
        self.add_device.busy = true;
        let run = self.add_device.run;
        let ask = self.call(
            |b| Box::pin(async move { b.new_device_link().await }),
            move |r| AddMsg::Made(run, r).into(),
        );
        Task::batch([drop, ask])
    }

    fn code_made(&mut self, run: u64, r: Res<AccessLink>) -> Task<Msg> {
        if run != self.add_device.run {
            // Nobody sees it any more.
            return r.map_or_else(|_| Task::none(), |link| self.cancel_code(link.code));
        }
        self.add_device.busy = false;
        match r {
            Ok(link) => {
                let left = link.expires_at.saturating_sub(now_ms());
                let left = Duration::from_millis(u64::try_from(left).unwrap_or(0));
                self.add_device.link = Some(ShownLink::new(link, None));
                Task::perform(async move { tokio::time::sleep(left).await }, move |()| {
                    AddMsg::Expired(run).into()
                })
            }
            Err(e) => {
                self.add_device.error = Some(format!("Could not make a code: {e}"));
                Task::none()
            }
        }
    }

    fn cancel_code(&self, code: String) -> Task<Msg> {
        self.call(
            move |b| Box::pin(async move { b.cancel_new_device_link(code).await }),
            |r| AddMsg::Cancelled(r).into(),
        )
    }

    /// Takes the code off the screen, and uses it up if no device did.
    fn drop_code(&mut self) -> Task<Msg> {
        let a = &mut self.add_device;
        a.run += 1;
        // The browser is still waited for.
        if std::mem::take(&mut a.busy) {
            self.backend.cancel_confirmation(Some(Page::Account));
        }
        let used = a.session.take().is_some();
        (a.error, a.expired) = (None, false);
        match a.link.take() {
            Some(shown) if !used => self.cancel_code(shown.link.code),
            _ => Task::none(),
        }
    }

    /// After every message: a closed dialog cancels the code, and new sign-ins move it on.
    pub(crate) fn sync_add_device(&mut self) -> Task<Msg> {
        if !self.add_device.open {
            return Task::none();
        }
        if !matches!(self.dialog, Some(Dialog::AddDevice)) {
            let drop = self.drop_code();
            self.add_device.open = false;
            return drop;
        }
        let a = &mut self.add_device;
        let notices = &self.approval.notices;
        let approved = |id: &str| notices.iter().any(|n| n.session == id && n.approved);
        if let Some(session) = &a.session {
            if approved(session) {
                (a.link, a.step) = (None, Step::Done);
            }
            return Task::none();
        }
        if a.link.is_none() {
            return Task::none();
        }
        let Some(new) = notices
            .iter()
            .find(|n| n.method == "new_device_link" && !a.known.contains(&n.session))
        else {
            return Task::none();
        };
        a.session = Some(new.session.clone());
        if new.approved {
            (a.link, a.step) = (None, Step::Done);
            return Task::none();
        }
        let run = a.run;
        Task::perform(
            async move { tokio::time::sleep(APPROVE_AFTER).await },
            move |()| AddMsg::ApproveDue(run).into(),
        )
    }
}

/// `HARMONY_MOCK_OPEN` hooks, for screenshots of the mock.
impl App {
    /// `add-choose`, `add-phone`, `add-computer`, `add-code`, `add-compare`, `add-done`.
    pub(crate) fn demo_add_device(&mut self, what: &str) -> Task<Msg> {
        let open = self.update(Msg::OpenSettings);
        let start = self.update(AddMsg::Open.into());
        let a = &mut self.add_device;
        a.step = match what {
            "add-phone" => Step::Scan,
            "add-computer" => Step::Open,
            "add-code" => Step::Code,
            "add-compare" => Step::Approve,
            "add-done" => Step::Done,
            _ => Step::Choose,
        };
        if matches!(a.step, Step::Scan | Step::Code) {
            let link = AccessLink {
                url: "https://id.example.org/lc/Q7x2Kd".into(),
                code: "Q7x2Kd".into(),
                expires_at: now_ms() + 900_000,
            };
            a.link = Some(ShownLink::new(link, None));
        }
        if a.step == Step::Approve {
            a.session = Some("demo".into());
            self.approval.codes.insert("demo".into(), "123456".into());
        }
        Task::batch([open, start])
    }

    /// `enter-code` and `enter-code-opened`, on the sign-in page.
    pub(crate) fn demo_enter_code(&mut self) {
        let step = match std::env::var("HARMONY_MOCK_OPEN").as_deref() {
            Ok("enter-code") => CodeStep::Entering,
            Ok("enter-code-opened") => CodeStep::Opened,
            _ => return,
        };
        if let Screen::Login(l) = &mut self.screen {
            l.code_step = step;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::backend::{Event, SignInNotice};
    use crate::mock::MockBackend;

    fn app() -> App {
        let (app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        app
    }

    fn send(app: &mut App, m: AddMsg) {
        let _ = app.update(m.into());
    }

    fn link() -> AccessLink {
        AccessLink {
            url: "http://id/lc/abc123".into(),
            code: "abc123".into(),
            expires_at: crate::backend::now_ms() + 900_000,
        }
    }

    /// The answer to the request that is under way.
    fn made(app: &mut App) {
        let run = app.add_device.run;
        send(app, AddMsg::Made(run, Ok(link())));
    }

    fn signs_in(app: &mut App, session: &str, method: &str, approved: bool) {
        let n = SignInNotice {
            session: session.into(),
            device: "Phone".into(),
            method: method.into(),
            at: 0,
            approved,
        };
        let _ = app.update(Msg::Event(Event::NewSignIn(n)));
    }

    fn on_code(app: &mut App) {
        send(app, AddMsg::Open);
        send(app, AddMsg::Choose(Kind::Computer));
        send(app, AddMsg::Next);
        made(app);
    }

    #[test]
    fn opening_makes_no_code() {
        let mut app = app();
        send(&mut app, AddMsg::Open);
        assert!(matches!(app.dialog, Some(Dialog::AddDevice)));
        let a = &app.add_device;
        assert!(a.open && a.step == Step::Choose && !a.busy && a.link.is_none());
    }

    #[test]
    fn a_phone_gets_the_code_at_once_and_a_computer_on_next() {
        let mut app = app();
        send(&mut app, AddMsg::Open);
        send(&mut app, AddMsg::Choose(Kind::Phone));
        assert!(app.add_device.step == Step::Scan && app.add_device.busy);
        made(&mut app);
        assert!(app.add_device.link.is_some());
        send(&mut app, AddMsg::Back);
        assert!(app.add_device.step == Step::Choose && app.add_device.link.is_none());
        send(&mut app, AddMsg::Choose(Kind::Computer));
        assert!(app.add_device.step == Step::Open && !app.add_device.busy);
        send(&mut app, AddMsg::Next);
        made(&mut app);
        assert!(app.add_device.step == Step::Code && app.add_device.link.is_some());
        send(&mut app, AddMsg::Back);
        assert!(app.add_device.step == Step::Open && app.add_device.link.is_none());
    }

    #[test]
    fn the_keys_choose_go_on_and_leave() {
        let mut app = app();
        send(&mut app, AddMsg::Enter);
        assert!(!app.add_device.open, "Enter elsewhere does nothing");
        send(&mut app, AddMsg::Open);
        send(&mut app, AddMsg::Move);
        send(&mut app, AddMsg::Enter);
        assert_eq!(app.add_device.step, Step::Open);
        send(&mut app, AddMsg::Enter);
        assert_eq!(app.add_device.step, Step::Code);
        made(&mut app);
        let _ = app.update(Msg::Escape);
        assert!(app.dialog.is_none() && !app.add_device.open && app.add_device.link.is_none());
    }

    #[test]
    fn closing_drops_the_code_and_one_that_comes_late() {
        let mut app = app();
        on_code(&mut app);
        let _ = app.update(Msg::CloseDialog);
        assert!(!app.add_device.open && app.add_device.link.is_none());
        send(&mut app, AddMsg::Open);
        send(&mut app, AddMsg::Choose(Kind::Phone));
        let run = app.add_device.run;
        let _ = app.update(Msg::CloseDialog);
        send(&mut app, AddMsg::Made(run, Ok(link())));
        assert!(app.add_device.link.is_none() && !app.add_device.busy);
    }

    #[test]
    fn a_failed_code_and_one_that_ran_out_can_be_made_again() {
        let mut app = app();
        send(&mut app, AddMsg::Open);
        send(&mut app, AddMsg::Choose(Kind::Phone));
        let run = app.add_device.run;
        send(&mut app, AddMsg::Made(run, Err(BackendError("no".into()))));
        assert_eq!(
            app.add_device.error.as_deref(),
            Some("Could not make a code: no")
        );
        send(&mut app, AddMsg::Enter);
        assert!(app.add_device.busy && app.add_device.error.is_none());
        made(&mut app);
        let run = app.add_device.run;
        send(&mut app, AddMsg::Expired(run));
        assert!(app.add_device.expired && app.add_device.link.is_none());
        send(&mut app, AddMsg::NewCode);
        assert!(app.add_device.busy && !app.add_device.expired);
    }

    #[test]
    fn a_device_approved_by_itself_finishes_it() {
        let mut app = app();
        on_code(&mut app);
        signs_in(&mut app, "s1", "new_device_link", false);
        assert_eq!(app.add_device.step, Step::Code);
        let _ = app.update(Msg::Event(Event::SignInApproved("s1".into())));
        assert!(app.add_device.step == Step::Done && app.add_device.link.is_none());
        let run = app.add_device.run;
        send(&mut app, AddMsg::ApproveDue(run));
        assert_eq!(app.add_device.step, Step::Done);
        send(&mut app, AddMsg::Enter);
        assert!(app.dialog.is_none() && !app.add_device.open);
    }

    #[test]
    fn one_that_is_not_approved_by_itself_is_compared() {
        let mut app = app();
        on_code(&mut app);
        signs_in(&mut app, "s1", "new_device_link", false);
        let run = app.add_device.run;
        send(&mut app, AddMsg::ApproveDue(run));
        assert_eq!(app.add_device.step, Step::Approve);
        send(&mut app, AddMsg::Enter);
        assert_eq!(app.approval.comparing.as_deref(), Some("s1"));
        let run = app.approval.comparison;
        let code = Msg::Approval(ApprovalMsg::Compared(run, "s1".into(), Ok("123456".into())));
        let _ = app.update(code);
        send(&mut app, AddMsg::Enter);
        send(&mut app, AddMsg::Enter);
        assert!(!app.approval.busy, "only a press approves");
        assert_eq!(app.add_device.step, Step::Approve);
        let _ = app.update(Msg::Event(Event::SignInApproved("s1".into())));
        assert_eq!(app.add_device.step, Step::Done);
    }

    #[test]
    fn takes_no_earlier_sign_in_and_no_other_kind() {
        let mut app = app();
        signs_in(&mut app, "early", "new_device_link", true);
        on_code(&mut app);
        signs_in(&mut app, "admin", "admin_link", true);
        signs_in(&mut app, "web", "browser", true);
        assert!(app.add_device.step == Step::Code && app.add_device.session.is_none());
    }
}
