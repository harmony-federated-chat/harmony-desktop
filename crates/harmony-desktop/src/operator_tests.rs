// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The administration's "Reports" and "Communities", and reporting a server, against the mock
//! backend. The answers are fed back by hand, as the tasks are not run here.

use std::sync::Arc;

use crate::account::AccountMsg;
use crate::app::{App, Dialog, Msg, SettingsTab};
use crate::backend::{Backend, LoginStatus, ReportKind, ReportStatus};
use crate::mock::MockBackend;
use crate::operator::{
    AdminTab, OperatorMsg as O, other_server, report_about, report_place, report_title,
};
use crate::servers::ServersMsg as S;
use crate::usermenu::Item;

async fn signed_in() -> (App, Arc<MockBackend>) {
    let backend = Arc::new(MockBackend::new());
    let (mut app, _) = App::boot(
        backend.clone(),
        Arc::new(crate::picker::FixedPicker::default()),
    );
    let user = backend.start_login(None).await.unwrap();
    let _ = app.update(Msg::LoginChecked(Ok(LoginStatus::SignedIn(user))));
    let list = backend.list_communities().await.unwrap();
    let detail = backend.community_detail(list[0].id.clone()).await.unwrap();
    let chat = app.chat.as_mut().unwrap();
    chat.set_communities(list);
    chat.set_detail(detail);
    (app, backend)
}

fn send(app: &mut App, m: O) {
    let _ = app.update(m.into());
}

async fn answer_reports(app: &mut App, backend: &MockBackend) {
    let r = &app.account.operator.reports;
    let (ask, closed, page) = (r.asked, r.closed, r.page);
    let list = backend.admin_reports(closed, page).await;
    send(app, O::Listed(ask, list));
}

async fn answer_communities(app: &mut App, backend: &MockBackend) {
    let c = &app.account.operator.communities;
    let (ask, search, page) = (c.asked, c.search.clone(), c.page);
    let list = backend.admin_communities(search, page).await;
    send(app, O::CommunitiesListed(ask, list));
}

/// Administration opened, with the reports answered.
async fn opened() -> (App, Arc<MockBackend>) {
    let (mut app, backend) = signed_in().await;
    let _ = app.update(Msg::OpenSettings);
    let _ = app.update(Msg::SettingsTab(SettingsTab::Admin));
    answer_reports(&mut app, &backend).await;
    (app, backend)
}

async fn show(app: &mut App, backend: &MockBackend, kind: ReportKind) {
    let list = app.account.operator.reports.list.clone().unwrap();
    let r = list.iter().find(|r| r.kind == kind).unwrap();
    send(app, O::Show(r.kind, r.id.clone()));
    let detail = backend.admin_report(r.kind, r.id.clone()).await;
    let shown = app.account.operator.reports.shown;
    send(app, O::Shown(shown, detail));
}

async fn set_status(app: &mut App, backend: &MockBackend, status: ReportStatus) {
    send(app, O::Status(status));
    let r = app
        .account
        .operator
        .reports
        .selected
        .clone()
        .unwrap()
        .report;
    let changed = backend.admin_set_report_status(r.kind, r.id, status).await;
    send(app, O::StatusSet(changed));
    answer_reports(app, backend).await;
}

#[test]
fn another_server_is_named_and_one_s_own_is_not() {
    let own = "mira@Harmony.example";
    assert_eq!(
        other_server("cy@chat.example.net", own).as_deref(),
        Some("chat.example.net")
    );
    assert_eq!(
        other_server("cy@B.test:8443", own).as_deref(),
        Some("b.test")
    );
    assert_eq!(other_server("ada@harmony.example", own), None);
    assert_eq!(other_server("u-ada", own), None);
    assert_eq!(other_server("cy@chat.example.net", ""), None);
}

#[tokio::test]
async fn the_inbox_lists_the_open_ones_and_counts_them() {
    let (app, _) = opened().await;
    assert_eq!(app.account.operator.tab, AdminTab::People);
    let r = &app.account.operator.reports;
    let list = r.list.as_ref().unwrap();
    assert_eq!(r.open, list.len() as u64);
    for kind in [ReportKind::Message, ReportKind::Request, ReportKind::Server] {
        assert!(list.iter().any(|x| x.kind == kind), "{kind:?}");
    }
    let spam = list.iter().find(|x| x.id == "or-1").unwrap();
    assert_eq!(
        [
            report_title(spam).as_str(),
            report_about(spam),
            report_place(spam)
        ],
        ["Spam", "gus@elsewhere.example", "Fediverse Café"]
    );
    let request = list.iter().find(|x| x.kind == ReportKind::Request).unwrap();
    assert_eq!(report_title(request), "Message request");
    assert_eq!(report_place(request), "Direct message");
    let server = list.iter().find(|x| x.kind == ReportKind::Server).unwrap();
    assert_eq!(report_about(server), "elsewhere.example");
    assert_eq!(report_place(server), "The whole server");
}

#[tokio::test]
async fn a_report_is_closed_and_opened_again() {
    let (mut app, backend) = opened().await;
    send(&mut app, O::Tab(AdminTab::Reports));
    answer_reports(&mut app, &backend).await;
    let before = app.account.operator.reports.open;
    show(&mut app, &backend, ReportKind::Request).await;
    let detail = app.account.operator.reports.selected.clone().unwrap();
    assert!(detail.sealed && detail.messages.is_empty());
    set_status(&mut app, &backend, ReportStatus::Resolved).await;
    let r = &app.account.operator.reports;
    assert_eq!(r.open, before - 1);
    assert!(!r.busy);
    assert_eq!(
        r.selected.as_ref().unwrap().report.status,
        ReportStatus::Resolved
    );

    send(&mut app, O::View(true));
    assert!(app.account.operator.reports.selected.is_none());
    answer_reports(&mut app, &backend).await;
    show(&mut app, &backend, ReportKind::Request).await;
    set_status(&mut app, &backend, ReportStatus::Open).await;
    assert_eq!(app.account.operator.reports.open, before);
}

#[tokio::test]
async fn an_older_answer_does_not_replace_a_newer_one() {
    let (mut app, backend) = opened().await;
    let old = app.account.operator.reports.asked;
    send(&mut app, O::View(true));
    send(
        &mut app,
        O::Listed(old, backend.admin_reports(false, 1).await),
    );
    assert!(app.account.operator.reports.list.is_none());
    // Back to the list before a report was answered.
    send(&mut app, O::Show(ReportKind::Message, "or-1".into()));
    let shown = app.account.operator.reports.shown;
    send(&mut app, O::Back);
    let late = backend
        .admin_report(ReportKind::Message, "or-1".into())
        .await;
    send(&mut app, O::Shown(shown, late));
    assert!(app.account.operator.reports.selected.is_none());
}

#[tokio::test]
async fn a_server_is_blocked_from_its_report() {
    let (mut app, backend) = opened().await;
    send(&mut app, O::Tab(AdminTab::Reports));
    show(&mut app, &backend, ReportKind::Server).await;
    let _ = app.update(S::Ask(Some("elsewhere.example".into())).into());
    let _ = app.update(S::Submit.into());
    let done = backend
        .admin_block_server("elsewhere.example".into(), true, String::new())
        .await;
    let _ = app.update(S::Blocked(done).into());
    assert!(app.dialog.is_none());
    assert_eq!(
        app.account.operator.reports.done.as_deref(),
        Some("Blocked elsewhere.example.")
    );
}

#[tokio::test]
async fn show_person_opens_them_under_people() {
    let (mut app, backend) = opened().await;
    send(&mut app, O::Tab(AdminTab::Reports));
    send(&mut app, O::Person("ada".into()));
    assert_eq!(app.account.operator.tab, AdminTab::People);
    assert_eq!(app.account.admin.search, "ada");
    let users = backend.admin_users("ada".into()).await;
    send(&mut app, O::PersonFound("ada".into(), users));
    assert_eq!(app.account.admin.picked.as_deref(), Some("u5"));
}

fn selected_community(app: &App) -> crate::backend::AdminCommunityInfo {
    app.account.operator.communities.selected.clone().unwrap()
}

async fn communities() -> (App, Arc<MockBackend>) {
    let (mut app, backend) = opened().await;
    send(&mut app, O::Tab(AdminTab::Communities));
    answer_communities(&mut app, &backend).await;
    (app, backend)
}

fn listed(app: &App, name: &str) -> crate::backend::AdminCommunityInfo {
    let list = app.account.operator.communities.list.as_ref().unwrap();
    list.iter().find(|c| c.name == name).unwrap().clone()
}

#[tokio::test]
async fn a_community_is_closed_with_a_note_and_opened_again() {
    let (mut app, backend) = communities().await;
    let c = listed(&app, "Free Prizes and Giveaways Every Single Day");
    send(&mut app, O::Open(Some(c.clone())));
    send(&mut app, O::AskClose(c.id.clone(), c.name.clone()));
    send(&mut app, O::Note("scam".into()));
    send(&mut app, O::Close);
    assert!(matches!(&app.dialog, Some(Dialog::CloseCommunity(f)) if f.busy));
    let closed = backend
        .admin_close_community(c.id.clone(), "scam".into())
        .await;
    send(&mut app, O::Closed(closed));
    assert!(app.dialog.is_none());
    let note = selected_community(&app).closed.unwrap().note;
    assert_eq!(note.as_deref(), Some("scam"));

    send(&mut app, O::Reopen);
    assert!(app.account.operator.communities.busy);
    let opened = backend.admin_open_community(c.id.clone()).await;
    send(&mut app, O::Reopened(c.id.clone(), opened));
    assert!(!app.account.operator.communities.busy);
    assert!(selected_community(&app).closed.is_none());
}

#[tokio::test]
async fn one_without_an_owner_stays_closed() {
    let (app, backend) = communities().await;
    let c = listed(&app, "Left Behind");
    assert!(c.owner.is_empty());
    assert!(backend.admin_open_community(c.id).await.is_err());
}

#[tokio::test]
async fn a_closed_community_is_deleted_only_with_its_name_typed() {
    let (mut app, backend) = communities().await;
    let c = listed(&app, "Coin Doubling");
    send(&mut app, O::Open(Some(c.clone())));
    send(&mut app, O::AskDelete);
    send(&mut app, O::Typed("something else".into()));
    send(&mut app, O::Delete);
    assert!(matches!(&app.dialog, Some(Dialog::DeleteForGood(f)) if !f.busy));
    send(&mut app, O::Typed(c.name.clone()));
    send(&mut app, O::Delete);
    let gone = backend.admin_delete_community(c.id.clone()).await;
    send(&mut app, O::Deleted(gone));
    assert!(app.dialog.is_none());
    assert!(app.account.operator.communities.selected.is_none());
    answer_communities(&mut app, &backend).await;
    let list = app.account.operator.communities.list.as_ref().unwrap();
    assert!(list.iter().all(|x| x.id != c.id));
}

#[tokio::test]
async fn a_server_is_reported_from_the_menu_on_somebody_from_there() {
    let (mut app, backend) = opened().await;
    let _ = app.update(Msg::CloseSettings);
    let chat = app.chat.as_mut().unwrap();
    let nav = crate::state::Nav::Dm(crate::backend::ChannelId::new("d"));
    let other = crate::backend::UserId::new("cy@chat.example.net");
    assert!(
        crate::usermenu::items(&chat.menu_subject_in(&nav, &other)).contains(&Item::ReportServer)
    );
    let me = chat.me.id.clone();
    assert!(
        !crate::usermenu::items(&chat.menu_subject_in(&nav, &me)).contains(&Item::ReportServer)
    );

    send(&mut app, O::ReportServer("new.example".into()));
    send(&mut app, O::Reason(1));
    send(&mut app, O::Comment(" ads ".into()));
    send(&mut app, O::SendServerReport);
    assert!(matches!(&app.dialog, Some(Dialog::ReportServer(f)) if f.busy));
    let before = app.account.operator.reports.open;
    let sent = backend
        .report_server("new.example".into(), "harassment".into(), "ads".into())
        .await;
    let _ = app.update(AccountMsg::Operator(O::ServerReported(sent)).into());
    assert!(app.dialog.is_none());
    assert_eq!(app.toast.as_ref().unwrap().0, "Reported.");
    let after = backend.admin_reports(false, 1).await.unwrap().open;
    assert_eq!(after, before + 1);
}

#[test]
fn a_closed_community_is_told() {
    assert_eq!(
        crate::wayout::removed_text("closed", "Books").as_deref(),
        Some("Books was closed by the server's administrator.")
    );
}
