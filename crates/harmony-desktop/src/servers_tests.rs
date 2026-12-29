// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The two "Servers" pages against the mock backend. The answers are fed back by hand, as the
//! tasks of `update` are not run here.

use std::sync::Arc;

use crate::account::AccountMsg;
use crate::app::{App, Dialog, Msg, SettingsTab};
use crate::backend::{
    Backend, BackendError, Blocked, CommunityId, FederationMode, FederationPolicy, LoginStatus,
    ServerInfo, ServerList,
};
use crate::mock::MockBackend;
use crate::moderation::{ModMsg, ModTab, settings_tabs};
use crate::servers::{
    CommunityServersMsg as C, NOT_A_DOMAIN, ServersMsg as S, clean_domain, shut_out,
};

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

fn send(app: &mut App, m: S) {
    let _ = app.update(m.into());
}

fn community(app: &mut App, m: C) {
    let _ = app.update(m.into());
}

/// The page opened and its list answered.
async fn opened() -> (App, Arc<MockBackend>) {
    let (mut app, backend) = signed_in().await;
    let _ = app.update(Msg::OpenSettings);
    let _ = app.update(Msg::SettingsTab(SettingsTab::Admin));
    let _ =
        app.update(crate::operator::OperatorMsg::Tab(crate::operator::AdminTab::Servers).into());
    answer_list(&mut app, &backend).await;
    (app, backend)
}

async fn answer_list(app: &mut App, backend: &MockBackend) {
    let s = &app.account.servers;
    let (ask, search, page) = (s.asked, s.search.clone(), s.page);
    let list = backend.admin_servers(search, page).await;
    send(app, S::Loaded(ask, list));
}

fn domains(app: &App) -> Vec<&str> {
    let list = app.account.servers.list.as_ref().unwrap();
    list.iter().map(|s| s.domain.as_str()).collect()
}

fn server(app: &App, domain: &str) -> ServerInfo {
    let list = app.account.servers.list.as_ref().unwrap();
    list.iter().find(|s| s.domain == domain).unwrap().clone()
}

fn form(app: &App) -> &crate::servers::BlockForm {
    match &app.dialog {
        Some(Dialog::BlockServer(f)) => f,
        other => panic!("no block dialog: {}", other.is_some()),
    }
}

#[test]
fn a_typed_domain_is_cleaned_as_the_web_does() {
    for (typed, clean) in [
        (" Example.ORG ", "example.org"),
        ("https://example.org/", "example.org"),
        ("HTTP://chat.example.org:8443", "chat.example.org:8443"),
        ("bücher.example", "xn--bcher-kva.example"),
        ("my_host.example", "my_host.example"),
    ] {
        assert_eq!(clean_domain(typed).as_deref(), Some(clean), "{typed}");
    }
    for typed in [
        "",
        "example",
        "example.org/x",
        "a b.org",
        "user@example.org",
        "*.example.org",
        "-a.example.org",
        "example..org",
        "example.org:123456",
        "[::1]",
    ] {
        assert_eq!(clean_domain(typed), None, "{typed}");
    }
}

#[test]
fn only_members_a_save_would_shut_out_are_counted() {
    let policy = |mode, domains: &[&str]| FederationPolicy {
        mode,
        domains: domains.iter().map(|d| (*d).to_owned()).collect(),
    };
    let members: Vec<String> = ["home.test", "a.test", "a.test:8443", "b.test"]
        .map(str::to_owned)
        .to_vec();
    let open = FederationPolicy::default();
    let block = policy(FederationMode::Blocklist, &["a.test"]);
    let allow = policy(FederationMode::Allowlist, &["b.test"]);
    assert_eq!(shut_out(&members, "home.test", &open, &block), 2);
    assert_eq!(shut_out(&members, "home.test", &open, &allow), 2);
    assert_eq!(shut_out(&members, "home.test", &block, &block), 0);
    assert_eq!(shut_out(&members, "home.test", &block, &open), 0);
}

#[tokio::test]
async fn servers_are_listed_searched_and_opened() {
    let (mut app, backend) = opened().await;
    assert_eq!(
        domains(&app),
        [
            "spam.example",
            "elsewhere.example",
            "chat.example.net",
            "cdn.spam.example",
            "bad.example"
        ]
    );
    let first = app.account.servers.asked;
    send(&mut app, S::Search("spam".into()));
    // An answer to an earlier question is dropped.
    send(&mut app, S::Loaded(first, Ok(ServerList::default())));
    assert_eq!(domains(&app).len(), 5);
    answer_list(&mut app, &backend).await;
    assert_eq!(domains(&app), ["spam.example", "cdn.spam.example"]);
    let spam = server(&app, "spam.example");
    send(&mut app, S::Open(Some(spam.clone())));
    assert_eq!(app.account.servers.selected, Some(spam));
    let ask = app.account.servers.asked;
    send(&mut app, S::Loaded(ask, Err(BackendError("No.".into()))));
    assert_eq!(
        app.account.servers.notice.as_deref(),
        Some("Could not load the servers: No.")
    );
    send(&mut app, S::Open(None));
    assert_eq!(app.account.servers.notice, None);
}

#[tokio::test]
async fn a_page_past_the_last_goes_back_to_the_last() {
    let (mut app, backend) = opened().await;
    send(&mut app, S::Turn(3));
    answer_list(&mut app, &backend).await;
    assert_eq!(app.account.servers.page, 1);
}

#[tokio::test]
async fn a_server_that_is_typed_in_is_blocked() {
    let (mut app, backend) = opened().await;
    send(&mut app, S::Ask(None));
    assert!(!form(&app).fixed && form(&app).subdomains);
    send(&mut app, S::Domain("nonsense".into()));
    send(&mut app, S::Submit);
    assert_eq!(form(&app).error.as_deref(), Some(NOT_A_DOMAIN));
    assert!(!app.account.servers.busy);
    send(&mut app, S::Domain("https://New.example/".into()));
    send(&mut app, S::Note("Spam".into()));
    send(&mut app, S::Submit);
    assert!(app.account.servers.busy && form(&app).busy && form(&app).error.is_none());
    // Closing while the browser is waited for ends the wait and keeps the dialog.
    let _ = app.update(Msg::CloseDialog);
    assert!(form(&app).busy);
    send(&mut app, S::Blocked(Err(BackendError("cancelled".into()))));
    assert_eq!(form(&app).error.as_deref(), Some("cancelled"));
    assert!(!app.account.servers.busy && !form(&app).busy);
    send(&mut app, S::Submit);
    let blocked = backend
        .admin_block_server("new.example".into(), true, "Spam".into())
        .await;
    send(&mut app, S::Blocked(blocked));
    assert!(app.dialog.is_none());
    let selected = app.account.servers.selected.clone().unwrap();
    assert_eq!(
        (selected.domain.as_str(), selected.blocked),
        ("new.example", Blocked::Admin)
    );
    answer_list(&mut app, &backend).await;
    assert_eq!(server(&app, "new.example").note.as_deref(), Some("Spam"));
}

#[tokio::test]
async fn a_server_is_blocked_from_its_details_and_unblocked_by_the_block_that_covers_it() {
    let (mut app, backend) = opened().await;
    send(&mut app, S::Ask(Some("elsewhere.example".into())));
    assert!(form(&app).fixed);
    assert_eq!(form(&app).domain, "elsewhere.example");
    let _ = app.update(Msg::CloseDialog);
    assert!(app.dialog.is_none());

    let below = server(&app, "cdn.spam.example");
    send(&mut app, S::Open(Some(below)));
    send(&mut app, S::Unblock);
    assert!(app.account.servers.busy);
    backend
        .admin_unblock_server("spam.example".into())
        .await
        .unwrap();
    // Never seen: it was only listed for the block.
    send(&mut app, S::Unblocked("cdn.spam.example".into(), Ok(None)));
    assert!(!app.account.servers.busy && app.account.servers.selected.is_none());
    answer_list(&mut app, &backend).await;
    assert_eq!(server(&app, "spam.example").blocked, Blocked::No);
}

#[tokio::test]
async fn an_answer_from_an_earlier_sign_in_is_dropped() {
    let (mut app, _) = opened().await;
    let epoch = app.account.epoch;
    let answer = AccountMsg::Servers(S::Blocked(Ok(ServerInfo::default())));
    let _ = app.update(Msg::Account(AccountMsg::Answer(
        epoch + 1,
        Box::new(answer),
    )));
    assert!(app.account.servers.selected.is_none());
}

/// The community settings open on "Servers" with the policy answered.
async fn community_opened(policy: FederationPolicy) -> (App, Arc<MockBackend>, CommunityId) {
    let (mut app, backend) = signed_in().await;
    let c = app.chat.as_ref().unwrap().communities[0].id.clone();
    let _ = app.update(ModMsg::OpenSettings(c.clone()).into());
    let _ = app.update(ModMsg::Tab(ModTab::Servers).into());
    community(&mut app, C::Loaded(c.clone(), Ok(policy)));
    (app, backend, c)
}

#[tokio::test]
async fn the_tab_is_for_those_who_manage_the_community() {
    let (app, _) = signed_in().await;
    let c = app.chat.as_ref().unwrap().communities[0].id.clone();
    let mut perms = app.chat.as_ref().unwrap().detail(&c).unwrap().perms;
    perms.manage_community = true;
    assert!(settings_tabs(perms).contains(&ModTab::Servers));
    perms.manage_community = false;
    assert!(!settings_tabs(perms).contains(&ModTab::Servers));
}

#[tokio::test]
async fn servers_are_listed_for_a_community_and_saved() {
    let (mut app, backend, c) = community_opened(FederationPolicy::default()).await;
    let tab = |app: &App| {
        let t = &app.moderation.as_ref().unwrap().servers;
        (t.dirty(), t.can_save())
    };
    assert_eq!(tab(&app), (false, false));
    community(&mut app, C::Choose(FederationMode::Blocklist));
    assert_eq!(tab(&app), (true, true));
    community(&mut app, C::Type("nonsense".into()));
    community(&mut app, C::Add);
    let error = |app: &App| app.moderation.as_ref().unwrap().servers.error.clone();
    assert_eq!(error(&app).as_deref(), Some(NOT_A_DOMAIN));
    community(&mut app, C::Type("Bad.example".into()));
    community(&mut app, C::Add);
    community(&mut app, C::Type("bad.example".into()));
    community(&mut app, C::Add);
    community(&mut app, C::Type("old.example".into()));
    community(&mut app, C::Add);
    community(&mut app, C::Remove("old.example".into()));
    assert_eq!(error(&app), None);
    // What is not saved stays when the tab is chosen again.
    community(
        &mut app,
        C::Loaded(c.clone(), Ok(FederationPolicy::default())),
    );
    assert_eq!(
        app.moderation.as_ref().unwrap().servers.domains,
        ["bad.example"]
    );
    // A domain still in the field is meant too.
    community(&mut app, C::Type("worse.example".into()));
    community(&mut app, C::Save);
    assert!(app.moderation.as_ref().unwrap().servers.busy);
    let policy = app.moderation.as_ref().unwrap().servers.draft();
    assert_eq!(policy.domains, ["bad.example", "worse.example"]);
    backend
        .set_federation_policy(c.clone(), policy.clone())
        .await
        .unwrap();
    community(&mut app, C::Saved(c.clone(), policy.clone(), Ok(())));
    let t = &app.moderation.as_ref().unwrap().servers;
    assert_eq!((t.note.as_deref(), t.dirty()), (Some("Saved."), false));
    assert_eq!(backend.federation_policy(c.clone()).await.unwrap(), policy);

    community(&mut app, C::Choose(FederationMode::Open));
    community(&mut app, C::Reset);
    let t = &app.moderation.as_ref().unwrap().servers;
    assert_eq!((t.mode, t.dirty()), (FederationMode::Blocklist, false));
}

#[tokio::test]
async fn a_policy_that_cannot_be_loaded_or_saved_says_so() {
    let (mut app, _, c) = community_opened(FederationPolicy::default()).await;
    community(&mut app, C::Choose(FederationMode::Allowlist));
    community(&mut app, C::Save);
    let policy = app.moderation.as_ref().unwrap().servers.draft();
    community(
        &mut app,
        C::Saved(c.clone(), policy, Err(BackendError("No.".into()))),
    );
    let t = &app.moderation.as_ref().unwrap().servers;
    assert_eq!((t.error.as_deref(), t.busy), (Some("No."), false));
    community(&mut app, C::Reset);
    community(&mut app, C::Loaded(c, Err(BackendError("No.".into()))));
    let t = &app.moderation.as_ref().unwrap().servers;
    assert_eq!(t.error.as_deref(), Some("Could not load the servers: No."));
}

#[tokio::test]
async fn the_line_about_shut_out_members_counts_the_community_s_members() {
    let (mut app, _, c) = community_opened(FederationPolicy::default()).await;
    let chat = app.chat.as_mut().unwrap();
    let mut detail = chat.detail(&c).unwrap().clone();
    let foreign = detail.members[1].user.clone();
    for u in &mut detail.users {
        if u.id == foreign {
            u.handle = "eve@elsewhere.example".into();
        }
    }
    chat.set_detail(detail);
    community(&mut app, C::Choose(FederationMode::Allowlist));
    let shut = |app: &App| {
        let chat = app.chat.as_ref().unwrap();
        crate::view_servers::members_shut_out(chat, app.moderation.as_ref().unwrap())
    };
    assert_eq!(shut(&app), 1);
    community(&mut app, C::Type("elsewhere.example".into()));
    community(&mut app, C::Add);
    assert_eq!(shut(&app), 0);
}
