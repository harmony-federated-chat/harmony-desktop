// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use std::sync::Arc;

use super::*;
use crate::app::{Dialog, Screen};
use crate::backend::{Backend, LoginStatus, OldRead};
use crate::mock::MockBackend;
use crate::state::Chat;

const DAY: Millis = 24 * 3_600_000;

/// The mock waits with tokio's timer.
fn block_on<T>(f: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(f)
}

fn app() -> App {
    let (mut app, _) = App::boot(
        Arc::new(MockBackend::new()),
        Arc::new(crate::picker::FixedPicker::default()),
    );
    app.chat = Some(Chat::new(crate::mock::seed_user()));
    app.screen = Screen::Main;
    app
}

/// An app and its backend.
fn app_and_backend() -> (App, Arc<MockBackend>) {
    let backend = Arc::new(MockBackend::new());
    let mut app = app();
    app.backend = backend.clone();
    (app, backend)
}

fn session(n: u8) -> SessionInfo {
    block_on(MockBackend::new().list_sessions()).unwrap()[usize::from(n) - 1].clone()
}

fn send(app: &mut App, m: DevicesMsg) {
    let _ = app.update(Msg::Devices(m));
}

fn flow(app: &App) -> &SignOutUi {
    app.devices.sign_out.as_ref().expect("the dialog")
}

fn approved(session: &str, current: bool) -> ApprovedDevice {
    ApprovedDevice {
        session_id: session.into(),
        approved_at: 0,
        current,
    }
}

fn report(key: KeyRemoval, backup: LostBackup) -> LostReport {
    LostReport {
        key,
        sessions: vec!["sid-2".into()],
        backup,
    }
}

fn info(needs_new_way: bool) -> BackupInfo {
    BackupInfo {
        exists: true,
        needs_new_way,
        ..BackupInfo::default()
    }
}

/// An app whose dialog asks about the second device, with the list loaded.
fn asking() -> App {
    let mut app = app();
    app.devices
        .names
        .insert("sid-3".into(), "Harmony Web on Android".into());
    send(&mut app, DevicesMsg::Ask(session(2)));
    app.devices.listed(None);
    app
}

#[test]
fn signing_out_asks_first_and_cancel_closes() {
    let mut app = asking();
    assert_eq!(flow(&app).step, Step::Ask);
    assert!(matches!(app.dialog, Some(Dialog::SignOutDevice)));
    send(&mut app, DevicesMsg::Cancel);
    assert!(app.devices.sign_out.is_none() && app.dialog.is_none());
}

#[test]
fn just_signing_out_says_what_happened_to_the_key() {
    let mut app = asking();
    send(&mut app, DevicesMsg::Just);
    assert!(flow(&app).busy);
    send(&mut app, DevicesMsg::JustDone(Ok(KeyRemoval::Pending)));
    assert!(app.devices.sign_out.is_none() && app.dialog.is_none());
    assert_eq!(app.toast.as_ref().unwrap().0, PENDING_TEXT);
}

#[test]
fn a_failed_sign_out_stays_with_its_error() {
    let mut app = asking();
    send(&mut app, DevicesMsg::Just);
    send(
        &mut app,
        DevicesMsg::JustDone(Err(BackendError("offline".into()))),
    );
    assert_eq!(flow(&app).error.as_deref(), Some("offline"));
    assert!(!flow(&app).busy);
}

#[test]
fn a_lost_device_asks_about_what_it_approved_and_keeps_only_the_ticked() {
    let mut app = asking();
    send(&mut app, DevicesMsg::Lost);
    send(
        &mut app,
        DevicesMsg::Found(Ok(vec![
            approved("sid-3", false),
            approved("sid-1", true),
            approved("gone", false),
        ])),
    );
    assert_eq!(flow(&app).step, Step::Yours);
    let names: Vec<_> = flow(&app).yours.iter().map(|y| y.name.as_str()).collect();
    assert_eq!(names, ["Harmony Web on Android", UNKNOWN_DEVICE]);
    assert_eq!(
        report_label(flow(&app)),
        "Sign out the lost device and 2 unticked ones"
    );
    send(&mut app, DevicesMsg::Keep("sid-3".into(), true));
    assert_eq!(
        report_label(flow(&app)),
        "Sign out the lost and the unticked device"
    );
    assert!(flow(&app).keep.contains("sid-3"));
    send(&mut app, DevicesMsg::Report);
    assert!(flow(&app).busy);
}

#[test]
fn nothing_approved_through_it_skips_the_question() {
    let mut app = asking();
    send(&mut app, DevicesMsg::Lost);
    send(
        &mut app,
        DevicesMsg::Found(Ok(vec![approved("sid-1", true)])),
    );
    assert_eq!(flow(&app).step, Step::Ask);
    assert!(flow(&app).busy, "reporting already");
}

#[test]
fn a_cancelled_confirmation_leaves_the_question_as_it_was() {
    let mut app = asking();
    send(&mut app, DevicesMsg::Lost);
    send(
        &mut app,
        DevicesMsg::Found(Ok(vec![approved("sid-3", false)])),
    );
    send(&mut app, DevicesMsg::Report);
    send(
        &mut app,
        DevicesMsg::Reported(Err(BackendError("not confirmed".into()))),
    );
    assert_eq!(flow(&app).step, Step::Yours);
    assert_eq!(flow(&app).error.as_deref(), Some("not confirmed"));
}

#[test]
fn the_result_shows_only_once_it_can_be_closed() {
    let mut app = asking();
    send(&mut app, DevicesMsg::Lost);
    send(&mut app, DevicesMsg::Found(Ok(vec![])));
    let done = report(KeyRemoval::Revoked, LostBackup::NeedsNewWay);
    send(&mut app, DevicesMsg::Reported(Ok(done)));
    assert_ne!(flow(&app).step, Step::Result);
    // Escape, the scrim and Ctrl+K do nothing while it works.
    let _ = app.update(Msg::Escape);
    let _ = app.update(Msg::CloseDialog);
    assert!(matches!(app.dialog, Some(Dialog::SignOutDevice)));
    send(&mut app, DevicesMsg::Listed(Err(BackendError("x".into()))));
    assert_eq!(flow(&app).step, Step::Result);
    assert!(!flow(&app).busy);
    send(&mut app, DevicesMsg::Done);
    assert!(app.devices.sign_out.is_none());
    assert!(matches!(app.dialog, Some(Dialog::NewWay)), "the next step");
}

#[test]
fn a_backup_that_may_be_open_is_remembered_until_it_has_a_new_key() {
    let mut app = asking();
    send(&mut app, DevicesMsg::Lost);
    send(&mut app, DevicesMsg::Found(Ok(vec![])));
    let done = report(KeyRemoval::Revoked, LostBackup::Unchecked);
    send(&mut app, DevicesMsg::Reported(Ok(done)));
    assert!(app.devices.at_risk);
    send(&mut app, DevicesMsg::Listed(Ok(vec![session(1)])));
    send(&mut app, DevicesMsg::NewKey);
    send(&mut app, DevicesMsg::NewKeyDone(Ok(LostBackup::Unchecked)));
    assert!(app.devices.at_risk, "it could not be changed");
    send(&mut app, DevicesMsg::NewKey);
    send(
        &mut app,
        DevicesMsg::NewKeyDone(Ok(LostBackup::NeedsNewWay)),
    );
    assert!(!app.devices.at_risk);
    assert!(matches!(app.dialog, Some(Dialog::NewWay)));
}

#[test]
fn a_new_code_does_not_close_until_it_is_saved() {
    let mut app = app();
    send(&mut app, DevicesMsg::BackupLoaded(Ok(info(true))));
    assert!(app.devices.remind());
    send(&mut app, DevicesMsg::OpenNewWay);
    send(&mut app, DevicesMsg::MakeCode);
    send(&mut app, DevicesMsg::CodeMade(Ok("ABCDE".into())));
    let _ = app.update(Msg::Escape);
    let _ = app.update(Msg::CloseDialog);
    let _ = app.update(Msg::OpenDialog(Dialog::Switcher {
        query: String::new(),
        selected: 0,
    }));
    send(&mut app, DevicesMsg::Later);
    assert!(matches!(app.dialog, Some(Dialog::NewWay)));
    assert_eq!(app.devices.new_way.code.as_deref(), Some("ABCDE"));
    send(&mut app, DevicesMsg::CodeSaved);
    assert!(app.dialog.is_none());
    assert!(app.devices.new_way.code.is_none());
}

#[test]
fn the_code_of_settings_does_not_close_until_it_is_saved_either() {
    let mut app = app();
    app.dialog = Some(Dialog::Recovery(
        Some("ABCDE".into()),
        crate::app::Form::default(),
    ));
    let _ = app.update(Msg::Escape);
    let _ = app.update(Msg::CloseDialog);
    assert!(app.dialog.is_some());
    send(&mut app, DevicesMsg::CodeSaved);
    assert!(app.dialog.is_none());
}

/// While it is being made as well; and whatever closed the dialog, the code is shown.
#[test]
fn a_code_of_settings_that_is_being_made_is_not_lost() {
    let form = crate::app::Form::default;
    let mut app = app();
    let _ = app.update(Msg::OpenDialog(Dialog::Recovery(None, form())));
    let _ = app.update(Msg::Escape);
    let _ = app.update(Msg::CloseDialog);
    assert!(matches!(app.dialog, Some(Dialog::Recovery(None, _))));
    app.dialog = None;
    send(&mut app, DevicesMsg::SettingsCode(Ok("ABCDE".into())));
    assert!(matches!(&app.dialog, Some(Dialog::Recovery(Some(c), _)) if c == "ABCDE"));
    // One that could not be made can be closed.
    app.dialog = Some(Dialog::Recovery(None, form()));
    send(
        &mut app,
        DevicesMsg::SettingsCode(Err(BackendError("Offline.".into()))),
    );
    assert!(
        matches!(&app.dialog, Some(Dialog::Recovery(None, f)) if f.error.as_deref() == Some("Offline."))
    );
    let _ = app.update(Msg::Escape);
    assert!(app.dialog.is_none());
}

#[test]
fn later_hides_the_reminder_but_not_the_need() {
    let mut app = app();
    send(&mut app, DevicesMsg::BackupLoaded(Ok(info(true))));
    send(&mut app, DevicesMsg::OpenNewWay);
    send(&mut app, DevicesMsg::Later);
    assert!(app.dialog.is_none());
    assert!(
        app.devices.remind(),
        "Later in the dialog is not Later of the banner"
    );
    send(&mut app, DevicesMsg::PutOff);
    assert!(!app.devices.remind());
    assert!(app.devices.backup.as_ref().unwrap().needs_new_way);
    // Done on another device.
    let _ = app.update(Msg::Event(Event::BackupChanged(info(false))));
    assert!(!app.devices.backup.as_ref().unwrap().needs_new_way);
}

#[test]
fn a_signed_out_device_keeps_listening_and_says_who_did_it() {
    let mut app = app();
    let _ = app.update(Msg::Event(Event::SessionEnded("Sign in again.".into())));
    assert!(matches!(app.screen, Screen::Login(_)));
    assert!(app.devices.listening && app.devices.signed_out.is_none());
    // A second end of the same session does not replace the screen.
    if let Screen::Login(l) = &mut app.screen {
        l.unsent = vec!["kept".into()];
    }
    let _ = app.update(Msg::Event(Event::SessionEnded("Again.".into())));
    assert!(matches!(&app.screen, Screen::Login(l) if l.unsent == ["kept"]));
    let by = SignedOutBy {
        name: Some("Laptop".into()),
        at: 0,
    };
    let _ = app.update(Msg::Event(Event::SignedOut(by.clone())));
    assert_eq!(app.devices.signed_out, Some(by));
    // The real backend fills in the server last signed in to.
    let _ = app.update(Msg::ServerInput("chat.example.org".into()));
    send(&mut app, DevicesMsg::SignInAgain);
    assert!(!app.devices.listening && app.devices.signed_out.is_none());
    assert!(matches!(&app.screen, Screen::Login(l) if l.busy));
}

/// The app listens to the events of the new session, however it was signed in.
#[test]
fn every_way_of_signing_in_again_brings_a_new_event_stream() {
    use crate::app::CodeStep;
    use crate::automation::AutomationMsg;
    let me = crate::mock::seed_user;
    for way in ["browser", "code", "approved elsewhere"] {
        let mut app = app();
        let before = app.event_stream_id();
        assert!(before.is_some());
        let _ = app.update(Msg::Event(Event::SessionEnded("Sign in again.".into())));
        assert_eq!(app.event_stream_id(), before, "it goes on listening");
        // The real backend fills in the server last signed in to.
        let _ = app.update(Msg::ServerInput("chat.example.org".into()));
        match way {
            "browser" => drop(app.update(Msg::SignIn)),
            "code" => {
                if let Screen::Login(l) = &mut app.screen {
                    l.code_step = CodeStep::Opened;
                }
                let _ = app.update(Msg::LoginCodeContinue);
            }
            _ => drop(app.update(Msg::Automation(AutomationMsg::DeviceStart))),
        }
        let _ = app.update(match way {
            "approved elsewhere" => {
                Msg::Automation(AutomationMsg::DeviceDone(1, Ok(Box::new(me()))))
            }
            _ => Msg::LoggedIn(Ok(me())),
        });
        assert!(app.chat.is_some());
        let after = app.event_stream_id();
        assert!(after.is_some() && after != before, "{way}");
    }
}

#[test]
fn a_start_with_a_session_signed_out_elsewhere_says_so() {
    let mut app = app();
    app.chat = None;
    let by = SignedOutBy { name: None, at: 0 };
    let _ = app.update(Msg::LoginChecked(Ok(LoginStatus::EndedBy(by.clone()))));
    assert!(matches!(app.screen, Screen::Login(_)));
    assert_eq!(app.devices.signed_out, Some(by));
}

/// The dialog said that the unticked ones are signed out too: it says so if one is not.
#[test]
fn an_unticked_device_that_stayed_signed_in_is_named() {
    let mut app = asking();
    send(&mut app, DevicesMsg::Lost);
    let found = vec![approved("sid-3", false), approved("sid-4", false)];
    send(&mut app, DevicesMsg::Found(Ok(found)));
    send(&mut app, DevicesMsg::Keep("sid-4".into(), true));
    send(&mut app, DevicesMsg::Report);
    let done = report(KeyRemoval::Unsupported, LostBackup::None);
    send(&mut app, DevicesMsg::Reported(Ok(done)));
    assert_eq!(still_signed_in(flow(&app)), ["Harmony Web on Android"]);
    let flow = app.devices.sign_out.as_mut().unwrap();
    (flow.report.as_mut().unwrap().sessions).push("sid-3".into());
    assert!(still_signed_in(flow).is_empty());
}

/// Nobody goes on with what this device still has to take away.
#[test]
fn signing_out_warns_while_a_removal_is_pending() {
    use crate::app::Confirm;
    let mut app = app();
    send(&mut app, DevicesMsg::SignOutHere);
    assert!(app.dialog.is_none(), "nothing to ask");
    assert!(app.devices.checking, "but what would be lost is looked up");
    send(&mut app, checked(crate::wayout::LogoutRisk::None));
    assert!(app.dialog.is_none() && !app.devices.checking);
    send(
        &mut app,
        DevicesMsg::PendingLoaded(Ok(vec!["sid-2".into()])),
    );
    send(&mut app, DevicesMsg::SignOutHere);
    assert!(matches!(
        app.dialog,
        Some(Dialog::Confirm(Confirm::SignOutPending, _))
    ));
    let _ = app.update(Msg::Escape);
    assert!(app.dialog.is_none() && app.chat.is_some());
    send(&mut app, DevicesMsg::SignOutHere);
    let _ = app.update(Msg::DialogSubmit);
    assert!(app.dialog.is_none() && app.devices.checking);
}

fn checked(risk: crate::wayout::LogoutRisk) -> DevicesMsg {
    DevicesMsg::SignOutChecked(risk)
}

#[test]
fn signing_out_on_the_only_device_without_a_backup_asks() {
    use crate::wayout::LogoutRisk;
    let mut app = app();
    send(&mut app, DevicesMsg::SignOutHere);
    send(&mut app, checked(LogoutRisk::Lose));
    assert!(matches!(
        app.dialog,
        Some(Dialog::SignOutRisk(LogoutRisk::Lose))
    ));
    // Enter does not log out, Esc closes.
    let _ = app.update(Msg::DialogSubmit);
    assert!(matches!(app.dialog, Some(Dialog::SignOutRisk(_))));
    let _ = app.update(Msg::Escape);
    assert!(app.dialog.is_none() && app.chat.is_some());

    send(&mut app, DevicesMsg::SignOutHere);
    send(&mut app, checked(LogoutRisk::Unknown));
    assert!(matches!(
        app.dialog,
        Some(Dialog::SignOutRisk(LogoutRisk::Unknown))
    ));
    send(&mut app, DevicesMsg::SignOutAnyway);
    assert!(app.dialog.is_none());
}

#[test]
fn an_answer_nobody_asked_for_signs_nobody_out() {
    let mut app = app();
    send(&mut app, checked(crate::wayout::LogoutRisk::Lose));
    assert!(app.dialog.is_none());
}

#[test]
fn the_question_leads_to_the_backup_this_device_does_not_use() {
    let mut app = app();
    let _ = app.update(Msg::OpenSettings);
    send(&mut app, DevicesMsg::SignOutHere);
    send(&mut app, checked(crate::wayout::LogoutRisk::Unopened));
    send(&mut app, DevicesMsg::OpenBackup);
    assert!(app.dialog.is_none());
    assert_eq!(
        app.settings.as_ref().map(|s| s.tab),
        Some(crate::app::SettingsTab::Security)
    );
}

#[test]
fn the_texts_are_those_of_the_web() {
    assert_eq!(key_text(KeyRemoval::Revoked, true), None);
    assert_eq!(key_text(KeyRemoval::Pending, false), Some(PENDING_TEXT));
    assert!(
        key_text(KeyRemoval::Unsupported, true)
            .unwrap()
            .contains("Trust only this device")
    );
    let open = "Your backup may still be open to the lost device.";
    let after = |key, backup| backup_after_loss(&report(key, backup));
    assert_eq!(
        after(KeyRemoval::Revoked, LostBackup::Unchecked),
        (open, true)
    );
    assert_eq!(after(KeyRemoval::Revoked, LostBackup::Known), (open, true));
    assert_eq!(
        after(KeyRemoval::Unsupported, LostBackup::Known),
        (open, false)
    );
    assert_eq!(after(KeyRemoval::Revoked, LostBackup::None), ("", false));
    let by = SignedOutBy {
        name: Some("Laptop".into()),
        at: 357 * DAY,
    };
    assert_eq!(
        signed_out_text(&by, 0),
        "This device was signed out by Laptop on 24 December. If that wasn't you, sign in again and choose \"Continue without old messages\"."
    );
    let old = OldBackup {
        frozen_at: 0,
        records: 1,
        recovery_code: true,
        passkey: false,
        goes_at: Some(31 * DAY),
        read: Some(OldRead::Partly),
    };
    assert_eq!(
        old_backup_lines(&old, 0),
        [
            "Messages from before 1 January 1970 (1 key).",
            "Opens with your old recovery code.",
            "This device could only read part of it.",
            "The old backup is deleted on 1 February 1970.",
        ]
    );
}

#[test]
fn the_mock_reports_what_was_not_kept() {
    let b = MockBackend::new();
    let through = block_on(b.approved_through(vec!["sid-2".into()])).unwrap();
    assert_eq!(through.len(), 1);
    let done = block_on(b.report_lost(vec!["sid-2".into()], vec![])).unwrap();
    assert_eq!(done.sessions, ["sid-2", "sid-3"]);
    assert_eq!(block_on(b.list_sessions()).unwrap().len(), 1);
}

/// An app whose dialog waits for the browser with a loss to report.
fn confirming() -> (App, Arc<MockBackend>) {
    let (mut app, backend) = app_and_backend();
    send(&mut app, DevicesMsg::Ask(session(2)));
    send(&mut app, DevicesMsg::Lost);
    send(&mut app, DevicesMsg::Found(Ok(Vec::new())));
    assert!(flow(&app).busy);
    (app, backend)
}

fn denied() -> BackendError {
    BackendError("not confirmed".into())
}

#[test]
fn cancel_ends_the_wait_for_the_browser() {
    let (mut app, backend) = confirming();
    send(&mut app, DevicesMsg::Cancel);
    assert_eq!(backend.cancelled(), 1);
    assert!(app.devices.sign_out.is_some(), "it may have been sent");
    send(&mut app, DevicesMsg::Reported(Err(denied())));
    assert!(app.devices.sign_out.is_none() && app.dialog.is_none());
    assert!(app.toast.is_none());
}

#[test]
fn what_was_sent_before_cancel_still_shows_its_result() {
    let (mut app, _) = confirming();
    send(&mut app, DevicesMsg::Cancel);
    let done = report(KeyRemoval::Revoked, LostBackup::None);
    send(&mut app, DevicesMsg::Reported(Ok(done)));
    send(&mut app, DevicesMsg::Listed(Ok(Vec::new())));
    assert_eq!(flow(&app).step, Step::Result);
}

#[test]
fn there_is_no_cancel_where_no_browser_is_waited_for() {
    let (mut app, backend) = app_and_backend();
    send(&mut app, DevicesMsg::Ask(session(2)));
    send(&mut app, DevicesMsg::Lost);
    send(&mut app, DevicesMsg::Cancel);
    assert!(flow(&app).busy);
    assert_eq!(backend.cancelled(), 0);
}

#[test]
fn a_new_backup_key_can_be_cancelled_in_settings() {
    let (mut app, backend) = app_and_backend();
    send(&mut app, DevicesMsg::NewKey);
    send(&mut app, DevicesMsg::Cancel);
    assert_eq!(backend.cancelled(), 1);
    send(&mut app, DevicesMsg::NewKeyDone(Err(denied())));
    assert!(!app.devices.replacing && app.toast.is_none());
}

#[test]
fn deleting_the_backup_can_be_cancelled() {
    use crate::app::Confirm;
    let (mut app, backend) = app_and_backend();
    let ask = Dialog::Confirm(Confirm::DeleteBackup, crate::app::Form::default());
    let _ = app.update(Msg::OpenDialog(ask));
    let _ = app.update(Msg::CloseDialog);
    assert!(app.dialog.is_none(), "nothing was waited for");
    assert_eq!(backend.cancelled(), 0);
    let ask = Dialog::Confirm(Confirm::DeleteBackup, crate::app::Form::default());
    let _ = app.update(Msg::OpenDialog(ask));
    let _ = app.update(Msg::DialogSubmit);
    let _ = app.update(Msg::CloseDialog);
    assert_eq!(backend.cancelled(), 1);
    assert!(app.dialog.is_some());
    let _ = app.update(Msg::DialogDone(Err(denied())));
    assert!(app.dialog.is_none() && app.toast.is_none());
}

#[test]
fn a_new_backup_key_is_not_offered_where_the_server_takes_none_away() {
    let mut app = app();
    assert!(app.devices.offers_new_key());
    send(
        &mut app,
        DevicesMsg::BackupLoaded(Ok(BackupInfo {
            no_revocations: true,
            ..info(false)
        })),
    );
    assert!(!app.devices.offers_new_key());
}

/// An app that was asked to confirm a fresh start and confirmed it.
fn starting_fresh(at_risk: bool) -> App {
    use crate::app::Confirm;
    let mut app = asking();
    send(&mut app, DevicesMsg::AtRiskLoaded(Ok(at_risk)));
    send(&mut app, DevicesMsg::StartFresh);
    assert!(app.devices.sign_out.is_none());
    assert!(matches!(
        app.dialog,
        Some(Dialog::Confirm(Confirm::StartFresh, _))
    ));
    let _ = app.update(Msg::DialogSubmit);
    assert!(matches!(&app.dialog, Some(Dialog::Confirm(_, f)) if f.busy));
    app
}

#[test]
fn starting_fresh_asks_first_and_that_is_all_without_a_risk() {
    let mut app = starting_fresh(false);
    send(&mut app, DevicesMsg::FreshDone(Ok(())));
    assert!(app.dialog.is_none());
    assert_eq!(
        app.toast.as_ref().unwrap().0,
        "This device is now the only one you trust."
    );
}

#[test]
fn a_failed_fresh_start_stays_with_its_error() {
    let mut app = starting_fresh(true);
    send(&mut app, DevicesMsg::FreshDone(Err(denied())));
    assert!(matches!(&app.dialog, Some(Dialog::Confirm(_, f)) if !f.busy && f.error.is_some()));
    assert!(app.devices.at_risk);
}

#[test]
fn after_a_fresh_start_a_backup_at_risk_can_be_made_anew() {
    use crate::app::Confirm;
    let mut app = starting_fresh(true);
    send(&mut app, DevicesMsg::FreshDone(Ok(())));
    assert!(matches!(
        app.dialog,
        Some(Dialog::Confirm(Confirm::RemakeBackup, _))
    ));
    let _ = app.update(Msg::DialogSubmit);
    send(
        &mut app,
        DevicesMsg::RemakeDone(Err(BackendError("offline".into()))),
    );
    assert!(matches!(&app.dialog, Some(Dialog::Confirm(_, f)) if f.error.is_some()));
    let _ = app.update(Msg::DialogSubmit);
    send(&mut app, DevicesMsg::RemakeDone(Ok("CODE-1".into())));
    assert!(matches!(app.dialog, Some(Dialog::NewWay)));
    assert_eq!(app.devices.new_way.code.as_deref(), Some("CODE-1"));
    assert!(!app.devices.at_risk);
}

#[test]
fn the_new_backup_can_be_put_off_and_its_wait_cancelled() {
    let (mut app, backend) = app_and_backend();
    send(&mut app, DevicesMsg::AtRiskLoaded(Ok(true)));
    send(&mut app, DevicesMsg::StartFresh);
    let _ = app.update(Msg::DialogSubmit);
    send(&mut app, DevicesMsg::FreshDone(Ok(())));
    let _ = app.update(Msg::CloseDialog);
    assert!(app.dialog.is_none() && app.devices.at_risk, "Later");
    app.toast = None;
    send(&mut app, DevicesMsg::StartFresh);
    let _ = app.update(Msg::DialogSubmit);
    let _ = app.update(Msg::CloseDialog);
    assert_eq!(backend.cancelled(), 1);
    send(&mut app, DevicesMsg::FreshDone(Err(denied())));
    assert!(app.dialog.is_none() && app.toast.is_none());
}

/// A session the list had not activated yet when the dialog was opened.
fn asking_early() -> App {
    let mut app = app();
    let target = SessionInfo {
        session_id: None,
        ..session(2)
    };
    send(&mut app, DevicesMsg::Ask(target));
    app
}

#[test]
fn the_target_is_taken_from_the_fresh_list() {
    let mut app = asking_early();
    send(&mut app, DevicesMsg::Just);
    send(&mut app, DevicesMsg::Lost);
    assert!(!flow(&app).busy, "the list says which device it is");
    let list = block_on(MockBackend::new().list_sessions()).unwrap();
    let _ = app.update(Msg::SessionsLoaded(Ok(list)));
    assert_eq!(flow(&app).target.session_id, session(2).session_id);
    send(&mut app, DevicesMsg::Lost);
    assert!(flow(&app).busy);
}

#[test]
fn a_list_that_cannot_be_loaded_does_not_hold_the_question() {
    let mut app = asking_early();
    let _ = app.update(Msg::SessionsLoaded(Err(BackendError("offline".into()))));
    send(&mut app, DevicesMsg::Just);
    assert!(flow(&app).busy);
}

/// A name that is not there yet is not that of a device that left.
#[test]
fn a_name_comes_when_the_list_is_loaded() {
    let mut app = app();
    send(&mut app, DevicesMsg::Ask(session(2)));
    send(&mut app, DevicesMsg::Lost);
    send(
        &mut app,
        DevicesMsg::Found(Ok(vec![approved("sid-3", false)])),
    );
    assert_ne!(flow(&app).yours[0].name, UNKNOWN_DEVICE);
    let list = block_on(MockBackend::new().list_sessions()).unwrap();
    let want = list[2].device.clone();
    let _ = app.update(Msg::SessionsLoaded(Ok(list)));
    assert_eq!(flow(&app).yours[0].name, want);
}

#[test]
fn signing_out_says_that_the_key_still_counts() {
    for (key, said) in [
        (KeyRemoval::Revoked, false),
        (KeyRemoval::NoKey, false),
        (KeyRemoval::Pending, true),
        (KeyRemoval::Unsupported, true),
    ] {
        let mut app = app();
        send(&mut app, DevicesMsg::LoggedOut(Ok(key)));
        assert!(matches!(app.screen, Screen::Login(_)));
        assert_eq!(app.toast.is_some(), said, "{key:?}");
    }
}

#[test]
fn signing_out_says_that_the_keys_could_not_be_deleted() {
    let mut app = app();
    let failed = Err(BackendError("the disk is full".into()));
    send(&mut app, DevicesMsg::LoggedOut(failed));
    assert!(matches!(app.screen, Screen::Login(_)));
    let (text, ..) = app.toast.as_ref().unwrap();
    assert!(text.contains("the disk is full"), "{text}");
}

/// At a server that cannot take the old key away the warning stays, says so and offers nothing,
/// also after a fresh start. Once the server can, the new key is offered.
#[test]
fn at_an_old_server_the_warning_offers_no_new_backup() {
    let server = |no_revocations| {
        DevicesMsg::BackupLoaded(Ok(BackupInfo {
            no_revocations,
            ..info(false)
        }))
    };
    let not_yet = "This server can't take the old backup key away yet. Once it is updated, you can make a new backup here.";
    let mut app = starting_fresh(true);
    send(&mut app, server(true));
    send(&mut app, DevicesMsg::FreshDone(Ok(())));
    assert!(app.dialog.is_none());
    assert!(app.devices.risk_notice().unwrap().ends_with(not_yet));
    assert!(!app.devices.offers_new_key());

    // The next start reads what was remembered.
    let (mut app, backend) = app_and_backend();
    assert_eq!(app.devices.risk_notice(), None);
    block_on(backend.set_backup_at_risk(true)).unwrap();
    send(
        &mut app,
        DevicesMsg::AtRiskLoaded(block_on(backend.backup_at_risk())),
    );
    send(&mut app, server(true));
    assert!(app.devices.risk_notice().unwrap().ends_with(not_yet));
    send(&mut app, server(false));
    assert!(!app.devices.risk_notice().unwrap().contains(not_yet));
    assert!(app.devices.offers_new_key());
}

/// R2: the key of the backup was not touched, so no new code is offered for it, and the warning
/// stays when the device is approved and the rest is made up for.
#[test]
fn a_loss_from_an_unapproved_device_keeps_the_warning() {
    let mut app = asking();
    send(&mut app, DevicesMsg::Lost);
    send(&mut app, DevicesMsg::Found(Ok(vec![])));
    let done = report(KeyRemoval::NotApproved, LostBackup::Known);
    send(&mut app, DevicesMsg::Reported(Ok(done)));
    send(&mut app, DevicesMsg::Listed(Ok(vec![session(1)])));
    send(&mut app, DevicesMsg::Done);
    assert!(app.dialog.is_none(), "no new code for the same key");
    send(&mut app, DevicesMsg::PendingLoaded(Ok(vec![])));
    assert!(app.devices.risk_notice().is_some());
    assert!(app.devices.offers_new_key());
}

/// R3: "Cancel" came too late, the new key was made. The next failure is not taken for cancelled.
#[test]
fn a_late_cancel_does_not_hide_the_next_failure() {
    use crate::app::Confirm;
    let ask = || Dialog::Confirm(Confirm::DeleteBackup, crate::app::Form::default());
    let mut app = app();
    send(&mut app, DevicesMsg::NewKey);
    send(&mut app, DevicesMsg::Cancel);
    send(&mut app, DevicesMsg::NewKeyDone(Ok(LostBackup::Replaced)));
    assert!(!app.devices.cancelled);
    // Whatever left it on: a deletion starts without it.
    app.devices.cancelled = true;
    let _ = app.update(Msg::OpenDialog(ask()));
    let _ = app.update(Msg::DialogSubmit);
    let _ = app.update(Msg::DialogDone(Err(denied())));
    assert!(matches!(&app.dialog, Some(Dialog::Confirm(_, f)) if f.error.is_some()));
}

#[test]
fn a_missing_backup_is_reminded_of_until_put_off_or_made() {
    let mut app = app();
    let none = BackupInfo::default();
    send(&mut app, DevicesMsg::BackupLoaded(Ok(none.clone())));
    assert!(
        !app.remind_no_backup(),
        "not before \"Later\" was looked up"
    );
    send(&mut app, DevicesMsg::LaterLoaded(Ok(false)));
    assert!(
        !app.remind_no_backup(),
        "not before the passkey was looked up: its dialog would cover the bar"
    );
    app.passkey.looked = true;
    assert!(app.remind_no_backup());
    // Not beside the passkey dialog, nor on a device that waits for approval.
    app.passkey.missing = true;
    assert!(!app.remind_no_backup());
    app.passkey.missing = false;
    app.approval.state = crate::backend::Approval::Waiting;
    assert!(!app.remind_no_backup());
    app.approval.state = crate::backend::Approval::Approved;
    send(&mut app, DevicesMsg::PutOffNoBackup);
    assert!(!app.remind_no_backup());
    assert!(app.no_backup(), "the note in the settings stays");
    send(&mut app, DevicesMsg::LaterLoaded(Ok(false)));
    assert!(app.remind_no_backup());
    // Made on another device.
    let _ = app.update(Msg::Event(Event::BackupChanged(info(false))));
    assert!(!app.remind_no_backup());
    assert!(!app.no_backup());
}

#[test]
fn a_backup_that_cannot_be_looked_up_is_not_called_missing() {
    let mut app = app();
    send(&mut app, DevicesMsg::LaterLoaded(Ok(false)));
    send(
        &mut app,
        DevicesMsg::BackupLoaded(Err(crate::backend::BackendError("offline".into()))),
    );
    assert!(!app.no_backup());
    assert!(!app.remind_no_backup());
}
