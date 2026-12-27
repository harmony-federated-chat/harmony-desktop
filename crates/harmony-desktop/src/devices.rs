// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Signed-out and lost devices, and the key backup after a loss (harmony-chat §4.2.7): "Do you
//! still have this device?", "Are these yours?", the new way into the backup and its reminder,
//! the replaced backups and the device that was signed out. The widgets are in
//! [`crate::view_devices`]; the texts and the flow are those of the web app.

use std::collections::{BTreeSet, HashMap};

use iced::Task;

use crate::app::{App, Confirm, Dialog, Form, Msg, SettingsTab};
use crate::backend::{
    Approval, ApprovedDevice, BackendError, BackupInfo, Event, KeyRemoval, LostBackup, LostReport,
    Millis, OldBackup, OldRead, OldWay, Restored, SessionInfo, SignedOutBy,
};
use crate::state::{day_number, format_day};
use crate::theme::ToastKind;

type Res<T> = Result<T, BackendError>;

pub const UNKNOWN_DEVICE: &str = "A device that is no longer signed in";
/// A device whose name is in the list that is still being read.
pub const LOADING_DEVICE: &str = "A device (loading its name)";

/// The line of a signed-out device in the list while its key still counts.
pub const PENDING_TEXT: &str = "Signed out. Its key is still being taken away.";

/// A device approved through the lost one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Yours {
    pub session: String,
    pub name: String,
    pub approved_at: Millis,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Ask,
    Yours,
    Result,
}

/// "Sign out" at another device.
#[derive(Debug, Clone)]
pub struct SignOutUi {
    pub step: Step,
    pub target: SessionInfo,
    pub yours: Vec<Yours>,
    /// The ticked ones: those the user knows.
    pub keep: BTreeSet<String>,
    pub report: Option<LostReport>,
    pub busy: bool,
    /// Busy with a request that may wait for the user's confirmation in the browser, so it can
    /// be cancelled.
    pub confirming: bool,
    pub error: Option<String>,
}

/// The step "Your backup needs a new recovery code".
#[derive(Debug, Clone, Default)]
pub struct NewWay {
    /// A new code, kept until the user says it is saved.
    pub code: Option<String>,
    pub busy: bool,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct DevicesUi {
    pub sign_out: Option<SignOutUi>,
    pub new_way: NewWay,
    pub backup: Option<BackupInfo>,
    pub old_ways: Vec<OldWay>,
    /// Sessions that are signed out but whose keys still count.
    pub pending: Vec<String>,
    /// Names of devices seen in the list, for those that left it.
    pub names: HashMap<String, String>,
    /// The list is being read for the sign-out dialog.
    pub listing: bool,
    /// The backup may be open to a lost device, until it has a new key.
    pub at_risk: bool,
    pub reminder_put_off: bool,
    /// "Later" about there being no backup: `None` until it was looked up.
    pub no_backup_later: Option<bool>,
    /// A new backup key is being made.
    pub replacing: bool,
    /// The user cancelled the wait for the browser: the error that follows is nothing to say.
    pub cancelled: bool,
    /// The old recovery code as typed (Settings, Security).
    pub old_code: String,
    pub opening_old: bool,
    /// Who signed this device out.
    pub signed_out: Option<SignedOutBy>,
    /// The session ended: keep listening, the statement comes a little later.
    pub listening: bool,
    /// What logging out would lose is being looked up.
    pub checking: bool,
}

#[derive(Debug, Clone)]
pub enum DevicesMsg {
    Ask(SessionInfo),
    Cancel,
    Just,
    JustDone(Res<KeyRemoval>),
    Lost,
    Found(Res<Vec<ApprovedDevice>>),
    Keep(String, bool),
    Report,
    Reported(Res<LostReport>),
    /// The list after a loss: the result shows now.
    Listed(Res<Vec<SessionInfo>>),
    Done,
    /// What there is to fall back on after logging out: other approved devices and the backup.
    SignOutChecked(crate::wayout::LogoutRisk),
    SignOutAnyway,
    NewKey,
    NewKeyDone(Res<LostBackup>),
    OpenNewWay,
    MakeCode,
    CodeMade(Res<String>),
    /// The code of Settings, "New recovery code".
    SettingsCode(Res<String>),
    Later,
    CodeSaved,
    BackupLoaded(Res<BackupInfo>),
    OldWaysLoaded(Res<Vec<OldWay>>),
    PendingLoaded(Res<Vec<String>>),
    AtRiskLoaded(Res<bool>),
    PutOff,
    /// "Later" about there being no backup.
    PutOffNoBackup,
    LaterLoaded(Res<bool>),
    /// "Set up" of that reminder: Settings, Security.
    SetUpBackup,
    OldCodeInput(String),
    OpenOld,
    OldOpened(Res<Restored>),
    SignInAgain,
    /// "Start fresh to be safe": asks first.
    StartFresh,
    FreshDone(Res<()>),
    RemakeDone(Res<String>),
    /// This device signed out: what became of its key.
    LoggedOut(Res<KeyRemoval>),
    /// "Sign out" of this device; asks first while keys of others are still to be taken away.
    SignOutHere,
    /// From the question before logging out: the backup this device does not use.
    OpenBackup,
}

impl From<DevicesMsg> for Msg {
    fn from(m: DevicesMsg) -> Self {
        Msg::Devices(m)
    }
}

impl DevicesUi {
    /// Whether the reminder shows above the main view.
    pub fn remind(&self) -> bool {
        self.backup.as_ref().is_some_and(|b| b.needs_new_way) && !self.reminder_put_off
    }

    /// Looked up, and there is no backup. One that needs a new way has its own words.
    pub fn no_backup(&self) -> bool {
        self.backup
            .as_ref()
            .is_some_and(|b| !b.exists && !b.needs_new_way)
    }

    /// Everything about the account that ended; who signed this device out stays.
    pub fn reset(&mut self) {
        let signed_out = self.signed_out.take();
        *self = Self {
            signed_out,
            ..Self::default()
        };
    }

    /// The names of the listed devices, for when they have left the list.
    pub fn note_names(&mut self, sessions: &[SessionInfo]) {
        for s in sessions {
            if let Some(id) = &s.session_id {
                self.names.insert(id.clone(), s.device.clone());
            }
        }
    }

    /// The warning while the backup may be open to a lost device.
    pub fn risk_notice(&self) -> Option<&'static str> {
        self.at_risk.then(|| {
            if self.offers_new_key() {
                "Your backup may still be open to the lost device."
            } else {
                "Your backup may still be open to the lost device. This server can't take the old backup key away yet. Once it is updated, you can make a new backup here."
            }
        })
    }

    /// Whether a new backup key can help at all.
    pub fn offers_new_key(&self) -> bool {
        !self.backup.as_ref().is_some_and(|b| b.no_revocations)
    }

    pub fn name_of(&self, session: &str) -> String {
        let unknown = if self.listing {
            LOADING_DEVICE
        } else {
            UNKNOWN_DEVICE
        };
        self.names
            .get(session)
            .map_or_else(|| unknown.to_owned(), Clone::clone)
    }

    /// Whether the dialog does not know yet which device it asks about: it was not active when
    /// the dialog was opened, and may be by now.
    pub fn target_unknown(&self) -> bool {
        self.listing
            && self
                .sign_out
                .as_ref()
                .is_some_and(|f| f.target.session_id.is_none())
    }

    /// The list arrived, or cannot be had: the dialog goes by what there is now.
    pub fn listed(&mut self, sessions: Option<&[SessionInfo]>) {
        self.listing = false;
        if let Some(sessions) = sessions {
            self.note_names(sessions);
        }
        let Some(flow) = &mut self.sign_out else {
            return;
        };
        if flow.target.session_id.is_none()
            && !flow.busy
            && let Some(s) = sessions.and_then(|l| l.iter().find(|s| s.id == flow.target.id))
        {
            flow.target = s.clone();
        }
        for y in &mut flow.yours {
            y.name = (self.names.get(&y.session))
                .map_or_else(|| UNKNOWN_DEVICE.to_owned(), Clone::clone);
        }
    }
}

/// What to say about the key of a signed-out device; `None` when it is gone.
pub fn key_text(key: KeyRemoval, lost: bool) -> Option<&'static str> {
    match key {
        KeyRemoval::Pending => Some(PENDING_TEXT),
        KeyRemoval::Unsupported if lost => Some(
            "Your server cannot take away this device's key yet. Use \"Trust only this device\" to be safe.",
        ),
        KeyRemoval::Unsupported => Some("Your server cannot take away this device's key yet."),
        KeyRemoval::NotApproved => Some(
            "This device isn't approved yet, so the other device's key still counts. It is taken away once this device is approved.",
        ),
        KeyRemoval::Revoked | KeyRemoval::NoKey => None,
    }
}

/// The button under "Are these yours?": it signs the unticked ones out as well.
pub fn report_label(flow: &SignOutUi) -> String {
    let unticked = (flow.yours.iter())
        .filter(|y| !flow.keep.contains(&y.session))
        .count();
    match unticked {
        0 => "Sign out the lost device".to_owned(),
        1 => "Sign out the lost and the unticked device".to_owned(),
        n => format!("Sign out the lost device and {n} unticked ones"),
    }
}

/// The unticked devices that a loss did not sign out, though the question said so.
pub fn still_signed_in(flow: &SignOutUi) -> Vec<&str> {
    let Some(report) = &flow.report else {
        return Vec::new();
    };
    (flow.yours.iter())
        .filter(|y| !flow.keep.contains(&y.session) && !report.sessions.contains(&y.session))
        .map(|y| y.name.as_str())
        .collect()
}

/// What a loss leaves to say about the backup, and whether a new backup key helps.
pub fn backup_after_loss(report: &LostReport) -> (&'static str, bool) {
    match report.backup {
        // An old server cannot stop the lost device from knowing the new one either.
        LostBackup::Known | LostBackup::Unchecked => (
            "Your backup may still be open to the lost device.",
            !(report.backup == LostBackup::Known && report.key == KeyRemoval::Unsupported),
        ),
        LostBackup::Replaced => (
            "Your backup has a new key. There is nothing more to do.",
            false,
        ),
        LostBackup::NeedsNewWay => ("Next, your backup needs a new recovery code.", false),
        LostBackup::None => ("", false),
    }
}

/// `3 January 2026`, or `3 January` without the year.
pub fn date(at: Millis, offset_min: i32, year: bool) -> String {
    let day = day_number(at, offset_min);
    // Far from today, so that it is never "Today" or "Yesterday".
    let full = format_day(day, day + 2);
    match full.rsplit_once(' ') {
        Some((short, _)) if !year => short.to_owned(),
        _ => full,
    }
}

pub fn signed_out_text(by: &SignedOutBy, offset_min: i32) -> String {
    let who = by.name.as_deref().unwrap_or("another of your devices");
    format!(
        "This device was signed out by {who} on {}. If that wasn't you, sign in again and choose \"Continue without old messages\".",
        date(by.at, offset_min, false)
    )
}

/// The lines about one replaced backup.
pub fn old_backup_lines(old: &OldBackup, offset_min: i32) -> Vec<String> {
    let opens = match (old.recovery_code, old.passkey) {
        (true, true) => Some("recovery code or passkey"),
        (true, false) => Some("recovery code"),
        (false, true) => Some("passkey"),
        (false, false) => None,
    };
    let keys = if old.records == 1 {
        "1 key".to_owned()
    } else {
        format!("{} keys", old.records)
    };
    let mut lines = vec![format!(
        "Messages from before {} ({keys}).",
        date(old.frozen_at, offset_min, true)
    )];
    if let Some(opens) = opens {
        lines.push(format!("Opens with your old {opens}."));
    }
    lines.push(match old.read {
        Some(OldRead::Read) => "This device has read all of it.".to_owned(),
        Some(OldRead::Partly) => "This device could only read part of it.".to_owned(),
        Some(OldRead::Unread) => "This device has not read it yet.".to_owned(),
        None => format!(
            "This device cannot read it yet. Open it with your old {}.",
            opens.unwrap_or("recovery code or passkey")
        ),
    });
    if let Some(at) = old.goes_at {
        lines.push(format!(
            "The old backup is deleted on {}.",
            date(at, offset_min, true)
        ));
    }
    lines
}

/// Whether [`App::devices_event`] handles `ev`.
pub(crate) fn is_devices_event(ev: &Event) -> bool {
    matches!(
        ev,
        Event::SignedOut(_) | Event::SignOutsPending(_) | Event::BackupChanged(_)
    )
}

impl App {
    /// Whether to say that there is no key backup.
    pub(crate) fn no_backup(&self) -> bool {
        self.devices.no_backup()
            && self.passkey.looked
            && self.approval.state == crate::backend::Approval::Approved
            && !self.passkey.missing
    }

    /// The same as a bar over the main view, which "Later" puts off.
    pub(crate) fn remind_no_backup(&self) -> bool {
        self.no_backup() && self.devices.no_backup_later == Some(false)
    }

    /// Starting fresh from the dialogs here is for a device that may read already; one that
    /// waits for approval has it on its own screen.
    pub(crate) fn may_start_fresh(&self) -> bool {
        self.approval.state == Approval::Approved
    }

    /// One line, while a lost device may still know the key of the backup.
    pub(crate) fn at_risk_line(&self) -> Option<&'static str> {
        self.devices.at_risk.then(|| {
            if self.devices.offers_new_key() {
                "The lost device may still open your key backup. Afterwards you can make a new one."
            } else {
                "The lost device may still open your key backup."
            }
        })
    }

    /// What the reminder goes by, asked at sign-in.
    pub(crate) fn load_backup_info(&self) -> Task<Msg> {
        Task::batch([
            self.call(
                |b| Box::pin(async move { b.backup_info().await }),
                |r| DevicesMsg::BackupLoaded(r).into(),
            ),
            self.call(
                |b| Box::pin(async move { b.no_backup_later().await }),
                |r| DevicesMsg::LaterLoaded(r).into(),
            ),
            self.call(
                |b| Box::pin(async move { b.backup_at_risk().await }),
                |r| DevicesMsg::AtRiskLoaded(r).into(),
            ),
        ])
    }

    /// The same, and what opens the replaced backups (Settings, Security).
    pub(crate) fn load_backup_settings(&self) -> Task<Msg> {
        Task::batch([
            self.load_backup_info(),
            self.call(
                |b| Box::pin(async move { b.old_backup_ways().await }),
                |r| DevicesMsg::OldWaysLoaded(r).into(),
            ),
        ])
    }

    pub(crate) fn load_pending_sign_outs(&self) -> Task<Msg> {
        self.call(
            |b| Box::pin(async move { b.pending_sign_outs().await }),
            |r| DevicesMsg::PendingLoaded(r).into(),
        )
    }

    fn list_again(&self) -> Task<Msg> {
        self.call(
            |b| Box::pin(async move { b.list_sessions().await }),
            Msg::SessionsLoaded,
        )
    }

    /// Whether the open dialog must stay: it works, or it shows a code that is shown only once.
    pub(crate) fn dialog_locked(&self) -> bool {
        match &self.dialog {
            Some(Dialog::SignOutDevice) => self.devices.sign_out.as_ref().is_some_and(|f| f.busy),
            Some(Dialog::NewWay) => {
                self.devices.new_way.busy || self.devices.new_way.code.is_some()
            }
            Some(Dialog::Recovery(code, f)) => code.is_some() || f.error.is_none(),
            _ => false,
        }
    }

    /// Closes the open dialog because of something from elsewhere, unless it must stay.
    pub(crate) fn leave_dialog(&mut self) {
        if !self.dialog_locked() {
            self.dialog = None;
        }
    }

    fn close_sign_out(&mut self) {
        self.devices.sign_out = None;
        if matches!(self.dialog, Some(Dialog::SignOutDevice)) {
            self.dialog = None;
        }
    }

    /// Looks up what logging out here would lose, and then asks or logs out.
    pub(crate) fn check_sign_out(&mut self) -> Task<Msg> {
        if std::mem::replace(&mut self.devices.checking, true) {
            return Task::none();
        }
        self.call(
            |b| {
                Box::pin(async move {
                    use crate::wayout::{LOOKUP_LIMIT, UPLOAD_LIMIT, ask_logout_risk};
                    Ok(ask_logout_risk(
                        async { b.approved_elsewhere().await.ok() },
                        async { b.backup_info().await.ok() },
                        async { b.back_up_keys().await.is_ok() },
                        LOOKUP_LIMIT,
                        UPLOAD_LIMIT,
                    )
                    .await)
                })
            },
            |r: Res<crate::wayout::LogoutRisk>| {
                DevicesMsg::SignOutChecked(r.unwrap_or(crate::wayout::LogoutRisk::Unknown)).into()
            },
        )
    }

    fn open_new_way(&mut self) {
        // A code that was not saved yet shows again.
        self.devices.new_way.error = None;
        self.dialog = Some(Dialog::NewWay);
    }

    fn set_at_risk(&mut self, on: bool) -> Task<Msg> {
        self.devices.at_risk = on;
        self.call(
            move |b| Box::pin(async move { b.set_backup_at_risk(on).await }),
            Msg::Ignored,
        )
    }

    /// The flow in the sign-out dialog, if it is not busy already.
    fn idle_sign_out(&mut self) -> Option<&mut SignOutUi> {
        let flow = self.devices.sign_out.as_mut().filter(|f| !f.busy)?;
        flow.error = None;
        Some(flow)
    }

    /// Reports the device lost with the ticks as they are.
    fn report_lost(&mut self) -> Task<Msg> {
        let Some(flow) = self.idle_sign_out() else {
            return Task::none();
        };
        let Some(id) = flow.target.session_id.clone() else {
            return Task::none();
        };
        flow.busy = true;
        flow.confirming = true;
        self.devices.cancelled = false;
        let Some(flow) = &self.devices.sign_out else {
            return Task::none();
        };
        let keep = (flow.yours.iter())
            .map(|y| y.session.clone())
            .filter(|s| flow.keep.contains(s))
            .collect();
        self.call(
            move |b| Box::pin(async move { b.report_lost(vec![id], keep).await }),
            |r| DevicesMsg::Reported(r).into(),
        )
    }

    /// "Yes, just sign it out". A device that never became active has no key: its session is
    /// revoked as it is.
    fn just_sign_out(&mut self) -> Task<Msg> {
        let Some(flow) = self.idle_sign_out() else {
            return Task::none();
        };
        flow.busy = true;
        let (id, session) = (flow.target.id.clone(), flow.target.session_id.clone());
        self.call(
            move |b| {
                Box::pin(async move {
                    match session {
                        Some(session) => b.sign_out_device(session).await,
                        None => b.revoke_session(id).await.map(|()| KeyRemoval::NoKey),
                    }
                })
            },
            |r| DevicesMsg::JustDone(r).into(),
        )
    }

    pub(crate) fn cancel_confirmation(&mut self) {
        self.devices.cancelled = true;
        self.backend
            .cancel_confirmation(Some(crate::backend::Page::Devices));
    }

    /// A confirmed step failed: the question stays with the error, unless it was cancelled.
    fn confirm_failed(&mut self, e: BackendError) {
        if std::mem::take(&mut self.devices.cancelled) {
            self.dialog = None;
            return;
        }
        match &mut self.dialog {
            Some(Dialog::Confirm(_, f)) => {
                f.busy = false;
                f.error = Some(e.0);
            }
            _ => self.toast(e.0),
        }
    }

    fn sign_out_failed(&mut self, e: BackendError) {
        if let Some(flow) = &mut self.devices.sign_out {
            flow.busy = false;
            flow.confirming = false;
            flow.error = Some(e.0);
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn update_devices(&mut self, msg: DevicesMsg) -> Task<Msg> {
        use DevicesMsg as M;
        match msg {
            M::Ask(target) => {
                self.devices.sign_out = Some(SignOutUi {
                    step: Step::Ask,
                    target,
                    yours: Vec::new(),
                    keep: BTreeSet::new(),
                    report: None,
                    busy: false,
                    confirming: false,
                    error: None,
                });
                self.dialog = Some(Dialog::SignOutDevice);
                self.devices.listing = true;
                // Read again: the names of what was approved come from it.
                return self.list_again();
            }
            M::Cancel => match &mut self.devices.sign_out {
                Some(f) if !f.busy => self.close_sign_out(),
                // What was sent already goes on: the dialog stays until the answer.
                Some(f) if f.confirming => {
                    f.confirming = false;
                    self.cancel_confirmation();
                }
                None if self.devices.replacing => self.cancel_confirmation(),
                _ => {}
            },
            M::Just | M::Lost if self.devices.target_unknown() => {}
            M::Just => return self.just_sign_out(),
            M::JustDone(Ok(key)) => {
                self.close_sign_out();
                match key_text(key, false) {
                    Some(t) => self.toast_as(ToastKind::Warning, t),
                    None => self.toast_as(ToastKind::Success, "Signed out."),
                }
                return Task::batch([self.list_again(), self.load_pending_sign_outs()]);
            }
            M::JustDone(Err(e)) | M::Found(Err(e)) => self.sign_out_failed(e),
            M::Reported(Err(e)) => {
                if std::mem::take(&mut self.devices.cancelled) {
                    self.close_sign_out();
                    return Task::batch([self.list_again(), self.load_pending_sign_outs()]);
                }
                self.sign_out_failed(e);
            }
            M::Lost => {
                let Some(flow) = self.idle_sign_out() else {
                    return Task::none();
                };
                // A session that never became active has no key and approved nothing.
                let Some(id) = flow.target.session_id.clone() else {
                    return self.just_sign_out();
                };
                flow.busy = true;
                return self.call(
                    move |b| Box::pin(async move { b.approved_through(vec![id]).await }),
                    |r| M::Found(r).into(),
                );
            }
            M::Found(Ok(found)) => {
                let yours: Vec<Yours> = (found.into_iter())
                    .filter(|d| !d.current)
                    .map(|d| Yours {
                        name: self.devices.name_of(&d.session_id),
                        session: d.session_id,
                        approved_at: d.approved_at,
                    })
                    .collect();
                let Some(flow) = &mut self.devices.sign_out else {
                    return Task::none();
                };
                flow.busy = false;
                flow.keep.clear();
                flow.yours = yours;
                if flow.yours.is_empty() {
                    return self.report_lost();
                }
                flow.step = Step::Yours;
            }
            M::Keep(session, on) => {
                if let Some(flow) = &mut self.devices.sign_out
                    && !flow.busy
                {
                    if on {
                        flow.keep.insert(session);
                    } else {
                        flow.keep.remove(&session);
                    }
                }
            }
            M::Report => return self.report_lost(),
            M::Reported(Ok(report)) => {
                let backup = report.backup;
                let Some(flow) = &mut self.devices.sign_out else {
                    return Task::none();
                };
                flow.confirming = false;
                self.devices.cancelled = false;
                // Still busy: the result shows once the list is read and it can be closed.
                flow.report = Some(report);
                let risk = match backup {
                    LostBackup::Known | LostBackup::Unchecked => self.set_at_risk(true),
                    LostBackup::Replaced | LostBackup::NeedsNewWay => self.set_at_risk(false),
                    LostBackup::None => Task::none(),
                };
                let listed = self.call(
                    |b| Box::pin(async move { b.list_sessions().await }),
                    |r| M::Listed(r).into(),
                );
                return Task::batch([risk, listed]);
            }
            M::Listed(listed) => {
                if let Some(flow) = &mut self.devices.sign_out {
                    flow.busy = false;
                    flow.step = Step::Result;
                }
                // The loss is done, whether or not the list could be read.
                let mut tasks = vec![self.load_pending_sign_outs(), self.load_backup_info()];
                if listed.is_ok() {
                    tasks.push(self.update(Msg::SessionsLoaded(listed)));
                }
                return Task::batch(tasks);
            }
            M::Done => {
                let needed = (self.devices.sign_out.as_ref())
                    .and_then(|f| f.report.as_ref())
                    .is_some_and(|r| r.backup == LostBackup::NeedsNewWay);
                self.close_sign_out();
                if needed {
                    self.open_new_way();
                }
            }
            M::NewKey => {
                if self.devices.replacing {
                    return Task::none();
                }
                self.devices.replacing = true;
                self.devices.cancelled = false;
                if let Some(flow) = &mut self.devices.sign_out {
                    flow.busy = true;
                    flow.confirming = true;
                    flow.error = None;
                }
                return self.call(
                    |b| Box::pin(async move { b.replace_backup_key().await }),
                    |r| M::NewKeyDone(r).into(),
                );
            }
            M::NewKeyDone(Ok(result)) => {
                self.devices.replacing = false;
                self.devices.cancelled = false;
                self.close_sign_out();
                if matches!(result, LostBackup::Known | LostBackup::Unchecked) {
                    self.toast(
                        "The backup key could not be changed from this device. Try again from another of your devices.",
                    );
                    return Task::none();
                }
                let risk = self.set_at_risk(false);
                if result == LostBackup::NeedsNewWay {
                    self.open_new_way();
                } else if result == LostBackup::Replaced {
                    self.toast_as(ToastKind::Success, "Your backup has a new key.");
                }
                return Task::batch([risk, self.load_backup_info()]);
            }
            M::NewKeyDone(Err(e)) => {
                self.devices.replacing = false;
                if std::mem::take(&mut self.devices.cancelled) {
                    self.close_sign_out();
                } else if matches!(self.dialog, Some(Dialog::SignOutDevice)) {
                    self.sign_out_failed(e);
                } else {
                    self.toast(e.0);
                }
            }
            M::OpenNewWay => self.open_new_way(),
            M::MakeCode => {
                let way = &mut self.devices.new_way;
                if way.busy {
                    return Task::none();
                }
                way.busy = true;
                way.error = None;
                return self.call(
                    |b| Box::pin(async move { b.create_recovery_code().await }),
                    |r| M::CodeMade(r).into(),
                );
            }
            M::CodeMade(r) => {
                let way = &mut self.devices.new_way;
                way.busy = false;
                match r {
                    Ok(code) => {
                        way.code = Some(code);
                        // It must be seen, also if something closed the dialog meanwhile.
                        self.dialog = Some(Dialog::NewWay);
                    }
                    Err(e) => way.error = Some(e.0),
                }
            }
            M::SettingsCode(Ok(code)) => {
                // Shown whatever became of the dialog: it exists only here.
                self.dialog = Some(Dialog::Recovery(Some(code), Form::default()));
            }
            M::SettingsCode(Err(e)) => match &mut self.dialog {
                Some(Dialog::Recovery(None, f)) => f.error = Some(e.0),
                _ => self.toast(e.0),
            },
            M::Later => {
                let way = &self.devices.new_way;
                if !way.busy && way.code.is_none() {
                    self.dialog = None;
                }
            }
            M::CodeSaved => {
                let of_settings = matches!(self.dialog, Some(Dialog::Recovery(..)));
                self.devices.new_way = NewWay::default();
                self.dialog = None;
                if of_settings && self.settings.is_some() {
                    // The Security page shows the new state.
                    return self.update(Msg::SettingsTab(SettingsTab::Security));
                }
                return self.load_backup_info();
            }
            M::BackupLoaded(Ok(info)) => self.devices.backup = Some(info),
            M::OldWaysLoaded(Ok(ways)) => self.devices.old_ways = ways,
            M::PendingLoaded(Ok(list)) => self.devices.pending = list,
            M::AtRiskLoaded(Ok(on)) => self.devices.at_risk = on,
            // Nothing to show: the settings say when the backup cannot be read.
            M::BackupLoaded(Err(_))
            | M::OldWaysLoaded(Err(_))
            | M::PendingLoaded(Err(_))
            | M::AtRiskLoaded(Err(_))
            | M::LaterLoaded(Err(_)) => {}
            M::LaterLoaded(Ok(on)) => self.devices.no_backup_later = Some(on),
            M::PutOffNoBackup => {
                self.devices.no_backup_later = Some(true);
                return self.call(
                    |b| Box::pin(async move { b.put_off_no_backup().await }),
                    Msg::Ignored,
                );
            }
            M::SetUpBackup => {
                let open = self.update(Msg::OpenSettings);
                let tab = self.update(Msg::SettingsTab(crate::app::SettingsTab::Security));
                return Task::batch([open, tab]);
            }
            M::PutOff => self.devices.reminder_put_off = true,
            M::OldCodeInput(s) => self.devices.old_code = s,
            M::OpenOld => {
                let code = self.devices.old_code.trim().to_owned();
                if code.is_empty() || self.devices.opening_old {
                    return Task::none();
                }
                self.devices.opening_old = true;
                return self.call(
                    move |b| Box::pin(async move { b.restore_from_recovery_code(code).await }),
                    |r| M::OldOpened(r).into(),
                );
            }
            M::OldOpened(r) => {
                self.devices.opening_old = false;
                match r {
                    Ok(done) => {
                        self.devices.old_code.clear();
                        self.toast_as(ToastKind::Success, done.text());
                        let mut tasks = vec![self.load_backup_settings()];
                        // Messages that could not be read before may decrypt now.
                        if let Some(chat) = &mut self.chat {
                            let fx = chat.resync_all();
                            tasks.push(self.run_effects(fx));
                        }
                        return Task::batch(tasks);
                    }
                    Err(e) => self.toast(e.0),
                }
            }
            M::SignOutHere => {
                if self.devices.pending.is_empty() {
                    return self.check_sign_out();
                }
                self.dialog = Some(Dialog::Confirm(Confirm::SignOutPending, Form::default()));
            }
            M::SignOutChecked(risk) => {
                if !std::mem::take(&mut self.devices.checking) {
                    return Task::none();
                }
                if risk == crate::wayout::LogoutRisk::None {
                    return self.update(Msg::SignOut);
                }
                self.dialog = Some(Dialog::SignOutRisk(risk));
            }
            M::OpenBackup => {
                self.dialog = None;
                return self.update(Msg::SettingsTab(crate::app::SettingsTab::Security));
            }
            M::SignOutAnyway => {
                self.dialog = None;
                return self.update(Msg::SignOut);
            }
            M::StartFresh => {
                if self.devices.sign_out.as_ref().is_some_and(|f| f.busy) {
                    return Task::none();
                }
                self.close_sign_out();
                self.dialog = Some(Dialog::Confirm(Confirm::StartFresh, Form::default()));
            }
            M::FreshDone(Ok(())) => {
                self.devices.cancelled = false;
                self.dialog = None;
                self.toast_as(
                    ToastKind::Success,
                    "This device is now the only one you trust.",
                );
                // What the lost device may know of the backup is still good for it.
                if self.devices.at_risk && self.devices.offers_new_key() {
                    self.dialog = Some(Dialog::Confirm(Confirm::RemakeBackup, Form::default()));
                }
                return Task::batch([
                    self.list_again(),
                    self.load_pending_sign_outs(),
                    self.load_backup_info(),
                ]);
            }
            M::FreshDone(Err(e)) | M::RemakeDone(Err(e)) => self.confirm_failed(e),
            M::RemakeDone(Ok(code)) => {
                self.devices.cancelled = false;
                self.devices.new_way = NewWay {
                    code: Some(code),
                    ..NewWay::default()
                };
                self.open_new_way();
                return Task::batch([self.set_at_risk(false), self.load_backup_info()]);
            }
            M::LoggedOut(key) => {
                let back = self.update(Msg::SignedOut);
                // Nobody tries again once the keys here are deleted.
                match key {
                    Ok(KeyRemoval::Pending | KeyRemoval::NotApproved) => self.toast_as(
                        ToastKind::Warning,
                        "Signed out, but this device's key still counts.",
                    ),
                    Ok(KeyRemoval::Unsupported) => self.toast_as(
                        ToastKind::Warning,
                        "Signed out. Your server cannot take away this device's key yet.",
                    ),
                    Err(e) => self.toast_as(
                        ToastKind::Warning,
                        format!(
                            "Signed out, but the keys on this computer could not be deleted: {e}"
                        ),
                    ),
                    Ok(KeyRemoval::Revoked | KeyRemoval::NoKey) => {}
                }
                return back;
            }
            M::SignInAgain => {
                self.devices.signed_out = None;
                self.devices.listening = false;
                return self.update(Msg::SignIn);
            }
        }
        Task::none()
    }

    /// A backend event about devices and the backup ([`is_devices_event`]).
    pub(crate) fn devices_event(&mut self, ev: Event) {
        match ev {
            Event::SignedOut(by) => self.devices.signed_out = Some(by),
            Event::SignOutsPending(list) => self.devices.pending = list,
            Event::BackupChanged(info) => self.devices.backup = Some(info),
            _ => {}
        }
    }
}

impl App {
    /// `HARMONY_MOCK_OPEN` hooks of this file, for screenshots of the mock.
    pub(crate) fn demo_devices(&mut self, what: &str) -> Task<Msg> {
        let sessions = crate::mock::demo_sessions();
        self.devices.note_names(&sessions);
        let target = sessions[1].clone();
        let settings = |app: &mut App, tab| {
            let open = app.update(Msg::OpenSettings);
            Task::batch([open, app.update(Msg::SettingsTab(tab))])
        };
        let report = LostReport {
            key: KeyRemoval::Revoked,
            sessions: vec!["sid-2".into(), "sid-3".into()],
            backup: LostBackup::Unchecked,
        };
        let step = |step| SignOutUi {
            step,
            target: target.clone(),
            yours: vec![Yours {
                session: "sid-3".into(),
                name: "Harmony Web on Android".into(),
                approved_at: self.now - 3 * 24 * 3_600_000,
            }],
            keep: BTreeSet::new(),
            report: Some(report.clone()),
            busy: false,
            confirming: false,
            error: None,
        };
        match what {
            "devices-ask" | "devices-yours" | "devices-result" => {
                let flow = step(match what {
                    "devices-ask" => Step::Ask,
                    "devices-yours" => Step::Yours,
                    _ => Step::Result,
                });
                let task = settings(self, SettingsTab::Sessions);
                self.devices.sign_out = Some(flow);
                self.dialog = Some(Dialog::SignOutDevice);
                return task;
            }
            "new-way" | "new-way-code" => {
                if what == "new-way-code" {
                    self.devices.new_way.code = Some("7H2KQ-9XM4D-PT8WA-C3N6R-E5VYB".into());
                }
                self.dialog = Some(Dialog::NewWay);
            }
            "fresh-ask" | "remake-backup" | "sessions-fresh" => {
                let task = settings(self, SettingsTab::Sessions);
                let what = match what {
                    "fresh-ask" => Some(Confirm::StartFresh),
                    "remake-backup" => Some(Confirm::RemakeBackup),
                    _ => None,
                };
                self.dialog = what.map(|w| Dialog::Confirm(w, Form::default()));
                return task;
            }
            "devices-result-old" => {
                let mut flow = step(Step::Result);
                flow.report = Some(LostReport {
                    key: KeyRemoval::Unsupported,
                    sessions: vec!["sid-2".into()],
                    backup: LostBackup::Known,
                });
                let task = settings(self, SettingsTab::Sessions);
                self.devices.sign_out = Some(flow);
                self.dialog = Some(Dialog::SignOutDevice);
                return task;
            }
            "logged-out-key" => {
                return self.update(DevicesMsg::LoggedOut(Ok(KeyRemoval::Pending)).into());
            }
            "old-backup" => return settings(self, SettingsTab::Security),
            "devices-pending" => {
                self.devices
                    .names
                    .insert("sid-old".into(), "Harmony Desktop on Windows".into());
                return settings(self, SettingsTab::Sessions);
            }
            "backup-reminder" => return self.load_backup_info(),
            _ => {
                let by = SignedOutBy {
                    name: Some("Firefox on Windows".into()),
                    at: self.now,
                };
                let ended = self.update(Msg::Event(Event::SessionEnded(
                    "Your session is no longer valid on the server.".into(),
                )));
                self.devices.signed_out = Some(by);
                return ended;
            }
        }
        Task::none()
    }
}

#[cfg(test)]
#[path = "devices_tests.rs"]
mod tests;
