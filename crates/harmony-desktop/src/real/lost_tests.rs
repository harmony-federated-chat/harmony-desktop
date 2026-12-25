// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Lost devices and ended sessions against a real server: sessions, certificates and approvals
//! are its own, not stand-ins as in `real::tests`. Run with `make test-db-only`.

use std::sync::Arc;
use std::time::Duration;

use harmony_client::seal::MemoryVault;
use harmony_core::certs::{IdCert, IdCsr, Serial, ValidityPeriod};
use harmony_core::fid::Fid;
use harmony_core::keys::SigningKey;
use harmony_server::AppState;
use harmony_server::chat::{ChatSensitive, ChatServices, extension_with_handle};
use harmony_server::config::Config;
use harmony_server::federation::FederatedCerts;
use harmony_server::repo::ServiceRepo;
use harmony_server::repo::sessions::{NewCode, NewSession, SessionRepo};
use iced::futures::StreamExt as _;
use iced::futures::future::BoxFuture;
use iced::futures::stream::BoxStream;
use sqlx::postgres::PgPoolOptions;

use super::*;
use crate::backend::LoginStatus;

const DOMAIN: &str = "a.test";
const FID: &str = "alice@a.test";
const WAIT: Duration = Duration::from_secs(40);

struct EveryoneActive;

impl harmony_server::auth::ActorLookup for EveryoneActive {
    fn find_by_external_id<'a>(
        &'a self,
        _: &'a str,
    ) -> BoxFuture<'a, std::result::Result<Option<Fid>, harmony_server::ApiError>> {
        Box::pin(async { Ok(None) })
    }

    fn is_active<'a>(
        &'a self,
        _: &'a Fid,
    ) -> BoxFuture<'a, std::result::Result<bool, harmony_server::ApiError>> {
        Box::pin(async { Ok(true) })
    }
}

/// Whoever asks has confirmed.
struct Confirmed;

impl ChatSensitive for Confirmed {
    fn check<'a>(
        &'a self,
        _: &'a axum::http::HeaderMap,
    ) -> BoxFuture<'a, std::result::Result<(), axum::response::Response>> {
        Box::pin(async { Ok(()) })
    }
}

struct World {
    url: String,
    pool: sqlx::PgPool,
    root: tempfile::TempDir,
    vault: Arc<MemoryVault>,
}

/// One run of the app on a device.
struct Run {
    backend: RealBackend,
    events: BoxStream<'static, Event>,
}

impl World {
    async fn new() -> Option<Self> {
        let Ok(db) = std::env::var("HARMONY_TEST_DATABASE_URL") else {
            eprintln!("skipped: HARMONY_TEST_DATABASE_URL not set");
            return None;
        };
        let schema = format!("lost_{:x}", rand::random::<u64>());
        let admin = PgPoolOptions::new().connect(&db).await.unwrap();
        (sqlx::query(&format!("CREATE SCHEMA {schema}")).execute(&admin))
            .await
            .unwrap();
        admin.close().await;
        let pool = PgPoolOptions::new()
            .max_connections(5)
            .after_connect(move |conn, _| {
                let set = format!("SET search_path TO {schema}");
                Box::pin(async move { sqlx::query(&set).execute(conn).await.map(drop) })
            })
            .connect(&db)
            .await
            .unwrap();
        harmony_server::db::migrate(&pool).await.unwrap();
        let config = Config::from_sources(None, |name| match name {
            "HARMONY_DATABASE_URL" => Some(db.clone()),
            "HARMONY_DOMAIN" => Some(DOMAIN.to_owned()),
            "HARMONY_WEB_DIR" => Some("/nonexistent/harmony-web".to_owned()),
            _ => None,
        })
        .unwrap();
        let key = SigningKey::generate(&mut rand::rngs::OsRng);
        let now = u64::try_from(crate::backend::now_ms() / 1000).unwrap();
        let cert = IdCert::self_sign(
            &IdCsr::home_server(DOMAIN, &key).unwrap(),
            &key,
            Serial::try_from(1).unwrap(),
            ValidityPeriod {
                not_before: now - 60,
                not_after: now + 365 * 86400,
            },
        )
        .unwrap();
        let identity = harmony_server::identity::ServerIdentity::new(
            key,
            cert,
            DOMAIN,
            config.identity.clone(),
        );
        let state = AppState::new(config, pool.clone()).with_identity(Arc::new(identity));
        state.auth.set_actor_lookup(Arc::new(EveryoneActive));
        let certs = FederatedCerts::new(
            pool.clone(),
            DOMAIN.to_owned(),
            state.identity.clone(),
            Arc::clone(&state.federation.resolver),
        );
        let services = ChatServices::new(&state)
            .with_auth(state.tokens.clone())
            .with_certs(Arc::new(certs))
            .with_sensitive(Arc::new(Confirmed));
        let (chat, handle) = extension_with_handle(&state, services);
        handle.install(&state.gateway);
        let app = harmony_server::router_with(state, vec![chat]);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://localhost:{}", listener.local_addr().unwrap().port());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        ServiceRepo::new(pool.clone())
            .add(FID, "harmony-chat", &url, true)
            .await
            .unwrap();
        Some(Self {
            url,
            pool,
            root: tempfile::tempdir().unwrap(),
            vault: Arc::default(),
        })
    }

    /// The app of `device` starts.
    fn start(&self, device: &str) -> RealBackend {
        let (profile, _) = Profile::protected(self.root.path(), device, self.vault.clone());
        RealBackend::new(profile, Some(&self.url))
    }

    /// What the sign-in page does: a session, whose token the app gets.
    async fn token(&self, device: &str) -> String {
        let repo = SessionRepo::new(self.pool.clone());
        let (hsat, hash) = harmony_server::auth::new_hsat();
        let code = harmony_server::auth::hash_secret(&format!("{:x}", rand::random::<u128>()));
        let record = repo
            .create_pending_session(
                &NewSession {
                    actor_fid: FID,
                    iss: "https://idp.test",
                    sub: "alice",
                    sid: None,
                    scopes: "",
                    client_hint: Some(device),
                },
                &NewCode {
                    code_hash: &code,
                    redirect_uri: "http://127.0.0.1/cb",
                    code_challenge: "x",
                    ttl_secs: 60,
                },
            )
            .await
            .unwrap();
        repo.set_token(record, &hash).await.unwrap().unwrap();
        hsat
    }

    /// Signs `device` in, from its sign-in screen.
    async fn sign_in(&self, backend: RealBackend, device: &str) -> Run {
        let token = self.token(device).await;
        Box::pin(backend.enrol_with_hsat(&self.url, &token))
            .await
            .unwrap();
        let events = backend.events();
        Run { backend, events }
    }

    /// `device` signs in and `by` approves it.
    async fn approved(&self, backend: RealBackend, device: &str, by: &Run) -> Run {
        let run = self.sign_in(backend, device).await;
        let id = run.id();
        until("the codes are compared", async || {
            by.backend.start_verification(id.clone()).await.is_ok()
        })
        .await;
        by.backend.approve_device(id).await.unwrap();
        until("it is approved", async || {
            run.backend.approval().await.unwrap() == crate::backend::Approval::Approved
        })
        .await;
        run
    }
}

impl Run {
    fn id(&self) -> String {
        self.backend.live().unwrap().saved.session_id.clone()
    }

    async fn hears<T>(&mut self, what: &str, f: impl Fn(Event) -> Option<T>) -> T {
        let found = tokio::time::timeout(WAIT, async {
            while let Some(e) = self.events.next().await {
                if let Some(found) = f(e) {
                    return found;
                }
            }
            panic!("the events ended before {what}");
        });
        found
            .await
            .unwrap_or_else(|_| panic!("never heard of {what}"))
    }

    async fn is_signed_out(&mut self) {
        self.hears("the end of the session", |e| {
            matches!(e, Event::SessionEnded(_)).then_some(())
        })
        .await;
    }

    async fn hears_by(&mut self) -> Option<String> {
        self.hears("who did it", |e| match e {
            Event::SignedOut(by) => Some(by.name),
            _ => None,
        })
        .await
    }
}

async fn until(what: &str, mut f: impl AsyncFnMut() -> bool) {
    let done = tokio::time::timeout(WAIT, async {
        while !f().await {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    done.await.unwrap_or_else(|_| panic!("never: {what}"));
}

fn ended_by(status: LoginStatus) -> Option<String> {
    match status {
        LoginStatus::EndedBy(by) => by.name,
        other => panic!("not signed out by another device: {other:?}"),
    }
}

/// The desktop reports the laptop lost. The laptop hears who did it and has no keys any more. It signs in again without being closed, gets live events, and the
/// start after that opens the new session.
#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_refused_after_enrolment_ends_its_device() {
    let Some(world) = World::new().await else {
        return;
    };
    let backend = world.start("laptop");
    let profile = backend.profile.clone();
    let token = world.token("laptop").await;
    let sessions = SessionsClient::new(
        reqwest::Client::new(),
        &world.url,
        harmony_client::login::Hsat::new(&token),
    )
    .unwrap();
    // The sign-in waits here with the server's answer, while another app saves its session.
    let held = profile.exclusive().unwrap();
    let url = world.url.clone();
    let sign_in = tokio::spawn(async move { backend.enrol_with_hsat(&url, &token).await });
    until("the device is enrolled", async || {
        (sessions.list().await.unwrap().iter()).any(|r| r.current && r.session_id.is_some())
    })
    .await;
    let other = tempfile::tempdir().unwrap();
    let theirs = Profile::new(other.path(), "laptop");
    theirs
        .save(&SavedSession {
            server: world.url.clone(),
            fid: FID.into(),
            session_id: "theirs".into(),
            hsat: "hsat_theirs".into(),
            key_pem: "k".into(),
            cert_pem: "c".into(),
        })
        .unwrap();
    std::fs::copy(
        theirs.dir().join("session.json"),
        profile.dir().join("session.json"),
    )
    .unwrap();
    drop(held);
    assert_eq!(
        sign_in.await.unwrap(),
        Err(BackendError(ALREADY_RUNNING.into()))
    );
    assert_eq!(profile.load().unwrap().unwrap().session_id, "theirs");
    assert!(sessions.list().await.is_err(), "its token is dead");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_device_says_who_signed_it_out_and_can_sign_in_again() {
    let Some(w) = World::new().await else {
        return;
    };
    let desktop = w.sign_in(w.start("desktop"), "The desktop").await;
    let mut laptop = w.approved(w.start("laptop"), "The laptop", &desktop).await;
    // The laptop reads the names when it connects.
    laptop.backend.logout_keep_profile();
    let backend = w.start("laptop");
    assert!(matches!(
        backend.login_status().await.unwrap(),
        LoginStatus::SignedIn(_)
    ));
    laptop.events = backend.events();
    laptop.backend = backend;
    tokio::time::sleep(Duration::from_secs(2)).await;

    let id = laptop.id();
    let report = desktop.backend.report_lost(vec![id.clone()], vec![]).await;
    let report = report.unwrap();
    assert_eq!(report.key, KeyRemoval::Revoked);
    assert_eq!(report.sessions, vec![id]);
    laptop.is_signed_out().await;
    assert_eq!(laptop.hears_by().await.as_deref(), Some("The desktop"));
    let keys = w.root.path().join("laptop/keys");
    // Something that saves the keys, in the client that is still there.
    let _ = (laptop.backend.chat_client().unwrap().set_keeper(true)).await;
    assert!(!keys.exists(), "the open client wrote its keys back");
    let status = laptop.backend.profile.signed_out_note();
    assert!(matches!(status, Some(SignedOutNote::By { name: Some(n), .. }) if n == "The desktop"));

    // The same app goes on: no other start in between.
    let mut laptop = w.approved(laptop.backend, "The laptop", &desktop).await;
    let club = desktop.backend.create_community("Club".into()).await;
    let club = club.unwrap().id;
    laptop
        .hears("the new community", |e| match e {
            Event::CommunityChanged(c) => (c == club).then_some(()),
            Event::Resync(None) => Some(()),
            _ => None,
        })
        .await;
    let id = laptop.id();
    laptop.backend.logout_keep_profile();
    let again = w.start("laptop");
    let status = again.login_status().await.unwrap();
    assert!(matches!(status, LoginStatus::SignedIn(_)), "{status:?}");
    assert_eq!(again.live().unwrap().saved.session_id, id);
}

impl World {
    /// The server ends every session of `device` without a word to anybody.
    async fn revoke(&self, session: &str) {
        sqlx::query("UPDATE sessions SET revoked_at = now() WHERE session_id = $1")
            .bind(session)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    fn has_keys(&self, device: &str) -> bool {
        self.root.path().join(device).join("keys").exists()
    }
}

/// Q2: one answer of the server does not delete the profile, a second one half a minute later
/// does. Nobody says who did it: the session just ended.
#[tokio::test(flavor = "multi_thread")]
async fn the_keys_go_after_the_second_answer() {
    let Some(w) = World::new().await else {
        return;
    };
    let desktop = w.sign_in(w.start("desktop"), "The desktop").await;
    // Not approved, so there is no key to take away and no statement.
    let mut laptop = w.sign_in(w.start("laptop"), "The laptop").await;
    let id = laptop.id();
    desktop.backend.sign_out_device(id).await.unwrap();
    laptop.is_signed_out().await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(w.has_keys("laptop"), "one answer deleted the keys");
    until("the keys are gone", async || !w.has_keys("laptop")).await;
    assert!(laptop.backend.profile.load().unwrap().is_none());
}

/// T2: the user signs in again right after the first answer. The keys of the session before go then.
#[tokio::test(flavor = "multi_thread")]
async fn signing_in_again_deletes_the_keys_of_the_session_before() {
    let Some(w) = World::new().await else {
        return;
    };
    let laptop = w.sign_in(w.start("laptop"), "The laptop").await;
    let id = laptop.id();
    laptop.backend.logout_keep_profile();
    w.revoke(&id).await;
    let start = w.start("laptop");
    start.login_status().await.unwrap_err();
    assert!(w.has_keys("laptop"));
    let again = w.sign_in(start, "The laptop").await;
    let keys = w.root.path().join("laptop/keys");
    let files: Vec<String> = (std::fs::read_dir(keys).unwrap())
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(files.iter().any(|f| f.contains(&again.id())), "{files:?}");
    assert!(!files.iter().any(|f| f.contains(&id)), "{files:?}");
}

/// Q1: the session was ended while the app was closed. The second answer may come at a later
/// start.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_ended_while_the_app_was_closed_goes_at_a_later_start() {
    let Some(w) = World::new().await else {
        return;
    };
    let laptop = w.sign_in(w.start("laptop"), "The laptop").await;
    let id = laptop.id();
    laptop.backend.logout_keep_profile();
    w.revoke(&id).await;
    for _ in 0..2 {
        let err = w.start("laptop").login_status().await.unwrap_err();
        assert!(err.0.contains("has ended. Sign in again"), "{err:?}");
        assert!(w.has_keys("laptop"));
    }
    // Half a minute goes by.
    let noted = w.root.path().join("laptop/session-end.json");
    let mut check: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&noted).unwrap()).unwrap();
    let first = check["check"]["first"].as_u64().unwrap();
    check["check"]["first"] = (first - 31_000).into();
    std::fs::write(&noted, serde_json::to_vec(&check).unwrap()).unwrap();
    let err = w.start("laptop").login_status().await.unwrap_err();
    assert!(err.0.contains("has ended. Sign in again"), "{err:?}");
    assert!(!w.has_keys("laptop") && !noted.exists());
    let status = w.start("laptop").login_status().await.unwrap();
    assert!(matches!(status, LoginStatus::SignedOut), "{status:?}");
}

/// Q3: the server accepts connections and answers nothing: the keys go at once all the same.
#[tokio::test(flavor = "multi_thread")]
async fn signing_out_deletes_the_keys_before_the_server_answers() {
    let Some(w) = World::new().await else {
        return;
    };
    let laptop = w.sign_in(w.start("laptop"), "The laptop").await;
    // The requests of the sign-out wait for the database.
    let mut held = w.pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE sessions IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *held)
        .await
        .unwrap();
    let since = std::time::Instant::now();
    let out = laptop.backend.logout();
    let gone = async {
        until("the keys are gone", async || !w.has_keys("laptop")).await;
        since.elapsed()
    };
    let (key, gone) = tokio::join!(out, gone);
    assert!(gone < Duration::from_secs(3), "{gone:?}");
    assert_eq!(key.unwrap(), KeyRemoval::Pending);
    assert!(since.elapsed() < Duration::from_secs(12));
    held.rollback().await.unwrap();
}

/// The app is closed when its session ends, or closed before anybody said who ended it: the next
/// start shows it, and the one after that as well.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_with_a_dead_session_shows_who_ended_it() {
    let Some(w) = World::new().await else {
        return;
    };
    let desktop = w.sign_in(w.start("desktop"), "The desktop").await;
    for closed_first in [true, false] {
        let mut laptop = w.approved(w.start("laptop"), "The laptop", &desktop).await;
        laptop.backend.logout_keep_profile();
        laptop.backend = w.start("laptop");
        laptop.backend.login_status().await.unwrap();
        laptop.events = laptop.backend.events();
        tokio::time::sleep(Duration::from_secs(2)).await;
        let id = laptop.id();
        if closed_first {
            laptop.backend.logout_keep_profile();
        }
        desktop.backend.sign_out_device(id).await.unwrap();
        if !closed_first {
            laptop.is_signed_out().await;
            laptop.backend.logout_keep_profile();
        }
        for _ in 0..2 {
            let next = w.start("laptop").login_status().await.unwrap();
            assert_eq!(ended_by(next).as_deref(), Some("The desktop"));
        }
    }
}

/// Runs `sign_in` up to the first of its waits at which `there` holds, and leaves it there,
/// as "Cancel" does.
async fn stop_at<T: std::fmt::Debug>(
    sign_in: impl Future<Output = T>,
    what: &str,
    mut there: impl FnMut() -> bool,
) {
    let mut sign_in = std::pin::pin!(sign_in);
    let stopped = std::future::poll_fn(|cx| {
        if let std::task::Poll::Ready(done) = sign_in.as_mut().poll(cx) {
            panic!("it was over before {what}: {done:?}");
        }
        if there() {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    });
    tokio::time::timeout(WAIT, stopped)
        .await
        .unwrap_or_else(|_| panic!("never: {what}"));
}

impl World {
    fn sessions(&self, token: &str) -> SessionsClient {
        let token = harmony_client::login::Hsat::new(token);
        SessionsClient::new(reqwest::Client::new(), &self.url, token).unwrap()
    }
}

/// "Cancel" while the server makes the device, while the client waits for the account's state,
/// and after the sign-in was over: nothing stays behind, and the next sign-in works.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_sign_in_leaves_nothing_behind() {
    let Some(w) = World::new().await else {
        return;
    };
    let backend = w.start("laptop");
    for when in [
        "the device is made",
        "the client waits",
        "the sign-in is over",
    ] {
        let token = w.token("laptop").await;
        let sessions = w.sessions(&token);
        let hsat = harmony_client::login::Hsat::new(&token);
        let attempt = backend.new_sign_in();
        let sign_in = Box::pin(backend.finish_login(&w.url, &hsat, FID, &attempt));
        match when {
            "the device is made" => {
                stop_at(sign_in, when, || lock(&attempt).token.is_some()).await;
            }
            "the client waits" => stop_at(sign_in, when, || lock(&attempt).live.is_some()).await,
            _ => {
                sign_in.await.unwrap();
            }
        }
        backend.cancel_sign_in();
        assert!(backend.live().is_err(), "{when}: signed in");
        assert!(backend.profile.load().unwrap().is_none(), "{when}: stored");
        assert!(!backend.profile.keys_in_use(None), "{when}: keys locked");
        until("the session is ended", async || {
            sessions.list().await.is_err()
        })
        .await;
    }
    // Approved in the moment of the cancel.
    let token = w.token("laptop").await;
    let hsat = harmony_client::login::Hsat::new(&token);
    let attempt = backend.new_sign_in();
    backend.cancel_sign_in();
    let late = Box::pin(backend.finish_login(&w.url, &hsat, FID, &attempt)).await;
    assert!(late.is_err());
    assert!(w.sessions(&token).list().await.is_err(), "session kept");
    // And "Sign in" again, without closing the app.
    let token = w.token("laptop").await;
    let hsat = harmony_client::login::Hsat::new(&token);
    let attempt = backend.new_sign_in();
    Box::pin(backend.finish_login(&w.url, &hsat, FID, &attempt))
        .await
        .unwrap();
    backend.sign_in_done();
    backend.cancel_sign_in();
    assert!(backend.live().is_ok(), "a taken answer is not cancelled");
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_keeps_the_session_that_was_stored_before() {
    let Some(w) = World::new().await else {
        return;
    };
    let first = w.sign_in(w.start("laptop"), "laptop").await;
    let before = first.id();
    first.backend.logout_keep_profile();
    let backend = w.start("laptop");
    let stored = |b: &RealBackend| b.profile.load().unwrap().map(|s| s.session_id);
    // Resuming it, from "Sign in" with its server.
    stop_at(
        backend.start_login(Some(w.url.clone())),
        "the client waits",
        || {
            lock(&backend.signing_in)
                .as_ref()
                .is_some_and(|a| lock(a).live.is_some())
        },
    )
    .await;
    backend.cancel_sign_in();
    assert!(backend.live().is_err());
    assert_eq!(stored(&backend).as_ref(), Some(&before));
    // A new session that was about to replace it.
    let token = w.token("laptop").await;
    let hsat = harmony_client::login::Hsat::new(&token);
    let attempt = backend.new_sign_in();
    stop_at(
        Box::pin(backend.finish_login(&w.url, &hsat, FID, &attempt)),
        "the client waits",
        || lock(&attempt).live.is_some(),
    )
    .await;
    backend.cancel_sign_in();
    assert_eq!(stored(&backend), Some(before));
    assert!(matches!(
        backend.login_status().await.unwrap(),
        LoginStatus::SignedIn(_)
    ));
}
