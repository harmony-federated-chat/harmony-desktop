// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Device approval in the app (harmony-chat §4.2.7): the new-sign-in notice with "Approve" and
//! "This wasn't me", the waiting screen of a device nobody approved yet (with the recovery code
//! and "Start fresh"), and the administrators' login links in Settings, Sessions. The widgets
//! are in [`crate::view_approval`].

use std::collections::HashMap;

use iced::Task;

use crate::app::{App, Msg};
use crate::backend::{AdminLinkInfo, Approval, BackendError, Event, SignInNotice};

type Res<T> = Result<T, BackendError>;

/// What the user is told before starting fresh.
pub const FRESH_WARNING: &str = "Starting fresh makes this device the only one you trust. \
    Your other devices are signed out of your messages, and your contacts see that you started \
    fresh. Old messages stay unreadable unless your key backup or other people have them.";

#[derive(Default)]
pub struct ApprovalUi {
    /// Whether this device may read.
    pub state: Approval,
    /// New sign-ins to show, newest first.
    pub notices: Vec<SignInNotice>,
    /// The recovery code as typed.
    pub recovery: String,
    pub busy: bool,
    pub error: Option<String>,
    /// "Start fresh" was clicked once and asks to be confirmed.
    pub fresh_armed: bool,
    /// Settings, Sessions: login links administrators made.
    pub admin_links: Option<Vec<AdminLinkInfo>>,
    /// The comparison codes of waiting sign-ins, by session, once the new device answered.
    pub codes: HashMap<String, String>,
    /// This waiting device's own comparison code, once an approving device asked.
    pub own_code: Option<String>,
}

#[derive(Debug, Clone)]
pub enum ApprovalMsg {
    Loaded(Res<Approval>),
    WaitingLoaded(Res<Vec<SignInNotice>>),
    /// Show the comparison code of a waiting sign-in.
    Compare(String),
    Compared(String, Res<String>),
    /// Approve it, once its code is shown.
    Approve(String),
    Approved(String, Res<()>),
    NotMe(String),
    Rejected(String, Res<()>),
    Dismiss(String),
    RecoveryInput(String),
    UseRecovery,
    RecoveryDone(Res<()>),
    StartFresh,
    FreshDone(Res<()>),
    AdminLinksLoaded(Res<Vec<AdminLinkInfo>>),
}

/// Whether [`App::approval_event`] handles `ev`.
pub(crate) fn is_approval_event(ev: &Event) -> bool {
    matches!(
        ev,
        Event::NewSignIn(_)
            | Event::SignInApproved(_)
            | Event::ApprovalChanged(_)
            | Event::OwnVerificationCode(_)
    )
}

impl App {
    /// What a signed-in app asks at start: its own approval and the sign-ins that wait.
    pub(crate) fn load_approval(&self) -> Task<Msg> {
        Task::batch([
            self.call(
                |b| Box::pin(async move { b.approval().await }),
                |r| Msg::Approval(ApprovalMsg::Loaded(r)),
            ),
            self.call(
                |b| Box::pin(async move { b.waiting_sign_ins().await }),
                |r| Msg::Approval(ApprovalMsg::WaitingLoaded(r)),
            ),
        ])
    }

    pub(crate) fn load_admin_links(&self) -> Task<Msg> {
        self.call(
            |b| Box::pin(async move { b.admin_login_links().await }),
            |r| Msg::Approval(ApprovalMsg::AdminLinksLoaded(r)),
        )
    }

    /// A backend event about approvals ([`is_approval_event`]).
    pub(crate) fn approval_event(&mut self, ev: Event) -> Task<Msg> {
        match ev {
            Event::NewSignIn(n) => self.add_notice(n),
            Event::SignInApproved(session) => self.mark_approved(&session),
            Event::OwnVerificationCode(code) => self.approval.own_code = Some(code),
            Event::ApprovalChanged(state) => {
                self.approval.state = state;
                if state == Approval::Approved {
                    self.approval.error = None;
                    self.approval.own_code = None;
                    self.approval.fresh_armed = false;
                }
            }
            _ => {}
        }
        Task::none()
    }

    fn add_notice(&mut self, n: SignInNotice) {
        let notices = &mut self.approval.notices;
        match notices.iter_mut().find(|x| x.session == n.session) {
            Some(old) => old.approved |= n.approved,
            None => notices.insert(0, n),
        }
    }

    fn mark_approved(&mut self, session: &str) {
        for n in self
            .approval
            .notices
            .iter_mut()
            .filter(|n| n.session == session)
        {
            n.approved = true;
        }
        self.approval.codes.remove(session);
    }

    pub(crate) fn update_approval(&mut self, msg: ApprovalMsg) -> Task<Msg> {
        use ApprovalMsg as M;
        let ui = &mut self.approval;
        match msg {
            M::Loaded(Ok(state)) => ui.state = state,
            M::Loaded(Err(e)) => self.toast(format!("Could not check this device: {e}")),
            M::WaitingLoaded(Ok(list)) => {
                for n in list.into_iter().rev() {
                    self.add_notice(n);
                }
            }
            M::WaitingLoaded(Err(_)) => {}
            M::Compare(session) => {
                if ui.busy {
                    return Task::none();
                }
                ui.busy = true;
                let s2 = session.clone();
                return self.call(
                    move |b| Box::pin(async move { b.start_verification(session).await }),
                    move |r| Msg::Approval(M::Compared(s2.clone(), r)),
                );
            }
            M::Compared(session, r) => {
                ui.busy = false;
                match r {
                    Ok(code) => {
                        ui.codes.insert(session, code);
                    }
                    Err(e) => self.toast(e.0),
                }
            }
            M::Approve(session) => {
                if ui.busy || !ui.codes.contains_key(&session) {
                    return Task::none();
                }
                ui.busy = true;
                let s2 = session.clone();
                return self.call(
                    move |b| Box::pin(async move { b.approve_device(session).await }),
                    move |r| Msg::Approval(M::Approved(s2.clone(), r)),
                );
            }
            M::Approved(session, r) => {
                ui.busy = false;
                match r {
                    Ok(()) => self.mark_approved(&session),
                    Err(e) => self.toast(e.0),
                }
            }
            M::NotMe(session) => {
                ui.busy = true;
                let s2 = session.clone();
                return self.call(
                    move |b| Box::pin(async move { b.reject_sign_in(session).await }),
                    move |r| Msg::Approval(M::Rejected(s2.clone(), r)),
                );
            }
            M::Rejected(session, r) => {
                ui.busy = false;
                match r {
                    Ok(()) => ui.notices.retain(|n| n.session != session),
                    Err(e) => self.toast(e.0),
                }
            }
            M::Dismiss(session) => {
                ui.notices.retain(|n| n.session != session);
                ui.codes.remove(&session);
            }
            M::RecoveryInput(text) => {
                ui.recovery = text;
                ui.error = None;
            }
            M::UseRecovery => {
                let code = ui.recovery.trim().to_owned();
                if code.is_empty() || ui.busy {
                    return Task::none();
                }
                ui.busy = true;
                ui.error = None;
                return self.call(
                    move |b| Box::pin(async move { b.approve_with_recovery_code(code).await }),
                    |r| Msg::Approval(M::RecoveryDone(r)),
                );
            }
            M::RecoveryDone(r) => {
                ui.busy = false;
                match r {
                    Ok(()) => {
                        ui.state = Approval::Approved;
                        ui.recovery.clear();
                        ui.error = None;
                    }
                    Err(e) => ui.error = Some(e.0),
                }
            }
            M::StartFresh => {
                if ui.busy {
                    return Task::none();
                }
                if !ui.fresh_armed {
                    ui.fresh_armed = true;
                    return Task::none();
                }
                ui.busy = true;
                return self.call(
                    |b| Box::pin(async move { b.start_fresh().await }),
                    |r| Msg::Approval(M::FreshDone(r)),
                );
            }
            M::FreshDone(r) => {
                ui.busy = false;
                ui.fresh_armed = false;
                match r {
                    Ok(()) => {
                        ui.state = Approval::Approved;
                        ui.error = None;
                    }
                    Err(e) => ui.error = Some(e.0),
                }
            }
            M::AdminLinksLoaded(Ok(links)) => ui.admin_links = Some(links),
            M::AdminLinksLoaded(Err(_)) => ui.admin_links = Some(Vec::new()),
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{Presence, User, UserId};
    use crate::mock::MockBackend;
    use std::sync::Arc;

    fn signed_in() -> App {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let _ = app.update(Msg::LoggedIn(Ok(User {
            id: UserId::new("me@chat.example.org"),
            name: "Me".into(),
            handle: "me@chat.example.org".into(),
            presence: Presence::Online,
            status: crate::status::UserStatus::default(),
            avatar: None,
            bot: false,
            persona: None,
        })));
        app
    }

    fn notice(session: &str, approved: bool) -> SignInNotice {
        SignInNotice {
            session: session.into(),
            device: "Phone".into(),
            method: "admin_link".into(),
            at: 1_000,
            approved,
        }
    }

    #[test]
    fn a_new_sign_in_is_announced_and_approving_it_marks_it() {
        let mut app = signed_in();
        let _ = app.update(Msg::Event(Event::NewSignIn(notice("s1", false))));
        let _ = app.update(Msg::Event(Event::NewSignIn(notice("s2", true))));
        assert_eq!(
            app.approval
                .notices
                .iter()
                .map(|n| n.session.as_str())
                .collect::<Vec<_>>(),
            ["s2", "s1"],
            "newest first"
        );
        // Approving needs the codes compared first (harmony-chat §4.2.7).
        let _ = app.update(Msg::Approval(ApprovalMsg::Approve("s1".into())));
        assert!(!app.approval.busy, "no code shown, nothing approved");
        let _ = app.update(Msg::Approval(ApprovalMsg::Compare("s1".into())));
        assert!(app.approval.busy);
        let _ = app.update(Msg::Approval(ApprovalMsg::Compared(
            "s1".into(),
            Ok("471902".into()),
        )));
        assert!(!app.approval.busy);
        assert_eq!(
            app.approval.codes.get("s1").map(String::as_str),
            Some("471902")
        );
        let _ = app.update(Msg::Approval(ApprovalMsg::Approve("s1".into())));
        assert!(app.approval.busy);
        let _ = app.update(Msg::Approval(ApprovalMsg::Approved("s1".into(), Ok(()))));
        assert!(!app.approval.busy);
        assert!(app.approval.notices.iter().all(|n| n.approved));
        // Another device approved it: the same.
        let _ = app.update(Msg::Event(Event::NewSignIn(notice("s3", false))));
        let _ = app.update(Msg::Event(Event::SignInApproved("s3".into())));
        assert!(app.approval.notices.iter().all(|n| n.approved));
        // The same sign-in twice is one notice.
        let _ = app.update(Msg::Event(Event::NewSignIn(notice("s3", true))));
        assert_eq!(app.approval.notices.len(), 3);
        let _ = app.update(Msg::Approval(ApprovalMsg::Dismiss("s2".into())));
        assert_eq!(app.approval.notices.len(), 2);
    }

    #[test]
    fn this_was_not_me_ends_the_session_and_drops_the_notice() {
        let mut app = signed_in();
        let _ = app.update(Msg::Event(Event::NewSignIn(notice("s1", false))));
        let _ = app.update(Msg::Approval(ApprovalMsg::NotMe("s1".into())));
        let _ = app.update(Msg::Approval(ApprovalMsg::Rejected("s1".into(), Ok(()))));
        assert!(app.approval.notices.is_empty());
        let _ = app.update(Msg::Event(Event::NewSignIn(notice("s2", false))));
        let _ = app.update(Msg::Approval(ApprovalMsg::Rejected(
            "s2".into(),
            Err(BackendError("no".into())),
        )));
        assert_eq!(app.approval.notices.len(), 1, "kept when it failed");
        assert_eq!(app.toast.as_ref().map(|t| t.0.as_str()), Some("no"));
    }

    #[test]
    fn a_waiting_device_is_approved_with_the_recovery_code() {
        let mut app = signed_in();
        let _ = app.update(Msg::Approval(ApprovalMsg::Loaded(Ok(Approval::Waiting))));
        assert_eq!(app.approval.state, Approval::Waiting);
        let _ = app.update(Msg::Approval(ApprovalMsg::UseRecovery));
        assert!(!app.approval.busy, "nothing typed, nothing sent");
        let _ = app.update(Msg::Approval(ApprovalMsg::RecoveryInput(
            " ABCDE-FGHIJ ".into(),
        )));
        let _ = app.update(Msg::Approval(ApprovalMsg::UseRecovery));
        assert!(app.approval.busy);
        let _ = app.update(Msg::Approval(ApprovalMsg::RecoveryDone(Err(BackendError(
            "that recovery code is not right".into(),
        )))));
        assert_eq!(app.approval.state, Approval::Waiting);
        assert!(app.approval.error.as_deref().unwrap().contains("not right"));
        let _ = app.update(Msg::Approval(ApprovalMsg::UseRecovery));
        let _ = app.update(Msg::Approval(ApprovalMsg::RecoveryDone(Ok(()))));
        assert_eq!(app.approval.state, Approval::Approved);
        assert!(app.approval.recovery.is_empty(), "the code is not kept");
        assert!(app.approval.error.is_none());
    }

    #[test]
    fn a_waiting_device_shows_its_code_and_a_failed_comparison_is_told() {
        let mut app = signed_in();
        let _ = app.update(Msg::Approval(ApprovalMsg::Loaded(Ok(Approval::Waiting))));
        let _ = app.update(Msg::Event(Event::OwnVerificationCode("012345".into())));
        assert_eq!(app.approval.own_code.as_deref(), Some("012345"));
        let _ = app.update(Msg::Event(Event::NewSignIn(notice("s1", false))));
        let _ = app.update(Msg::Approval(ApprovalMsg::Compare("s1".into())));
        let _ = app.update(Msg::Approval(ApprovalMsg::Compared(
            "s1".into(),
            Err(BackendError("the new device did not answer".into())),
        )));
        assert!(!app.approval.busy);
        assert!(app.approval.codes.is_empty());
        assert!(
            app.toast
                .as_ref()
                .is_some_and(|t| t.0.contains("did not answer"))
        );
    }

    #[test]
    fn the_device_waits_again_after_another_started_fresh_and_can_start_fresh_itself() {
        let mut app = signed_in();
        let _ = app.update(Msg::Event(Event::ApprovalChanged(Approval::Waiting)));
        assert_eq!(app.approval.state, Approval::Waiting);
        let _ = app.update(Msg::Approval(ApprovalMsg::StartFresh));
        assert!(app.approval.fresh_armed && !app.approval.busy, "asks first");
        let _ = app.update(Msg::Approval(ApprovalMsg::StartFresh));
        assert!(app.approval.busy);
        let _ = app.update(Msg::Approval(ApprovalMsg::FreshDone(Ok(()))));
        assert_eq!(app.approval.state, Approval::Approved);
        assert!(!app.approval.fresh_armed);
    }

    #[test]
    fn administrators_links_are_kept_for_the_sessions_page() {
        let mut app = signed_in();
        let link = AdminLinkInfo {
            created_by: "boss@chat.example.org".into(),
            created_at: 1,
            expires_at: 2,
            used: true,
        };
        let _ = app.update(Msg::Approval(ApprovalMsg::AdminLinksLoaded(Ok(vec![
            link.clone(),
        ]))));
        assert_eq!(app.approval.admin_links, Some(vec![link]));
    }
}
