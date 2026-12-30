// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! `RealBackend` driven through the `Backend` trait against the real server router, in-process
//! and with a real database (`HARMONY_TEST_DATABASE_URL`; the tests skip without it). Two
//! users, as two desktop profiles, talk to each other. Nothing here touches MLS or envelopes.

use harmony_client::chat::Limits;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::{Form, Path};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use harmony_client::login::Hsat;
use harmony_core::certs::{IdCert, IdCsr, Serial, ValidityPeriod};
use harmony_core::fid::Fid;
use harmony_core::keys::Ed25519Key;
use harmony_core::keys::SigningKey;
use harmony_core::session_id::SessionId as CoreSessionId;
use harmony_e2ee::signing::serial_to_uint64s;
use harmony_e2ee::{CertResolver, Lookup, SessionCerts};
use harmony_server::auth::{ActorLookup, IdpSettings, new_hsat};
use harmony_server::chat::{CertLookup, ChatServices, StaticCerts, testing::StaticTokens};
use harmony_server::gateway::BoxFuture;
use harmony_server::gateway::{GatewayState, StaticServices};
use harmony_server::idp::pocket_id::OidcEndpoints;
use harmony_server::repo::sessions::{NewCode, NewSession, SessionRepo};
use harmony_server::{ApiError, AppState, Config};
use iced::futures::StreamExt as _;
use iced::futures::stream::BoxStream;

use super::follow::follow;
use super::*;
use crate::backend::{Blocked, ProfileValues};
use crate::backend::{Delivery, Event};
use crate::state::{Chat, Nav};

const DOMAIN: &str = "example.org";
const WAIT: Duration = Duration::from_secs(40);

fn now_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn hex(n: usize) -> String {
    (0..n)
        .map(|_| char::from_digit(u32::from(rand::random::<u8>() % 16), 16).unwrap())
        .collect()
}

/// Certificates the test registered; approval statements (§4.2.7) come from the server.
#[derive(Default, Clone)]
struct Directory(
    Arc<RwLock<HashMap<(String, String), SessionCerts>>>,
    Arc<std::sync::OnceLock<harmony_client::certs::HttpCertResolver>>,
);

impl Directory {
    /// Fetches approvals from the chat server of `domain` at `url`.
    fn serve_approvals(&self, domain: &str, url: &str) {
        let _ = self.1.set(
            harmony_client::certs::HttpCertResolver::new(reqwest::Client::new())
                .with_server(domain, url),
        );
    }
}

impl CertResolver for Directory {
    fn approvals(
        &self,
        fid: &Fid,
        session: &CoreSessionId,
    ) -> Lookup<harmony_e2ee::approval::Statements> {
        self.1
            .get()
            .map_or(Lookup::NotFound, |r| r.approvals(fid, session))
    }

    fn forget_approvals(&self, fid: &Fid) {
        if let Some(r) = self.1.get() {
            r.forget_approvals(fid);
        }
    }

    fn session_certs(&self, fid: &Fid, session: &CoreSessionId) -> Lookup<SessionCerts> {
        match self
            .0
            .read()
            .unwrap()
            .get(&(fid.to_string(), session.to_string()))
        {
            Some(c) => Lookup::Found(c.clone()),
            None => Lookup::NotFound,
        }
    }
}

/// Every account of the test is an active one.
struct AllActors;

impl ActorLookup for AllActors {
    fn find_by_external_id<'a>(
        &'a self,
        external_id: &'a str,
    ) -> BoxFuture<'a, std::result::Result<Option<Fid>, ApiError>> {
        Box::pin(async move { Ok(Some(format!("{external_id}@{DOMAIN}").parse().unwrap())) })
    }

    fn is_active<'a>(
        &'a self,
        _fid: &'a Fid,
    ) -> BoxFuture<'a, std::result::Result<bool, ApiError>> {
        Box::pin(async { Ok(true) })
    }
}

struct World {
    url: String,
    home_key: SigningKey,
    home_cert: IdCert,
    serial: u64,
    tokens: Arc<StaticTokens>,
    certs: Arc<StaticCerts>,
    directory: Directory,
    pool: sqlx::PgPool,
    /// The identity provider of a world with accounts.
    idp: String,
    _attachments: tempfile::TempDir,
}

impl World {
    async fn new() -> Option<Self> {
        Self::build(false, false).await
    }

    /// A world whose server also runs voice (harmony-voice) with the real str0m SFU on
    /// 127.0.0.1.
    async fn with_voice() -> Option<Self> {
        Self::build(true, false).await
    }

    /// A world whose server also has accounts: an identity provider and its user directory.
    async fn with_accounts() -> Option<Self> {
        Self::build(false, true).await
    }

    async fn build(voice: bool, accounts: bool) -> Option<Self> {
        let Ok(db) = std::env::var("HARMONY_TEST_DATABASE_URL") else {
            eprintln!("skipped: HARMONY_TEST_DATABASE_URL not set");
            return None;
        };
        let pool = harmony_server::db::connect(&db, Duration::from_secs(30), 10)
            .await
            .unwrap();
        harmony_server::db::migrate(&pool).await.unwrap();
        let attachments = tempfile::tempdir().unwrap();
        let mut vars = vec![
            ("HARMONY_DATABASE_URL", db.clone()),
            ("HARMONY_DOMAIN", DOMAIN.to_owned()),
            ("HARMONY_WEB_DIR", "/nonexistent/harmony-web".to_owned()),
        ];
        // The coturn of `make test-turn`: joins hand out its TURN/TCP and TURN/TLS URLs.
        if let (true, Some((host, secret))) = (voice, test_turn()) {
            let urls = format!("turn:{host}:3478?transport=tcp,turns:{host}:5349?transport=tcp");
            vars.push(("HARMONY_VOICE_TURN_URLS", urls));
            vars.push(("HARMONY_VOICE_TURN_SECRET", secret));
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://localhost:{}", listener.local_addr().unwrap().port());
        let idp = if accounts {
            Some(identity_provider().await)
        } else {
            None
        };
        if let Some(idp) = &idp {
            let discovery = format!("{idp}/.well-known/openid-configuration");
            vars.extend([
                ("HARMONY_PUBLIC_URL", url.clone()),
                ("HARMONY_OIDC_DISCOVERY_URL", discovery),
                ("HARMONY_POCKET_ID_URL", idp.clone()),
                ("HARMONY_POCKET_ID_PUBLIC_URL", idp.clone()),
                ("HARMONY_POCKET_ID_API_KEY", "test-key".to_owned()),
            ]);
        }
        let config = Config::from_sources(None, |name| {
            vars.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.clone())
        })
        .unwrap();
        let tokens = Arc::new(StaticTokens::default());
        let certs = Arc::new(StaticCerts::default());
        let gateway = GatewayState::new(
            config.gateway.clone(),
            tokens.clone(),
            Arc::new(StaticServices::new(if voice {
                vec![
                    harmony_server::chat::SERVICE,
                    harmony_server::voice::SERVICE,
                ]
            } else {
                vec![harmony_server::chat::SERVICE]
            })),
        );
        let state = AppState::new(config, pool.clone()).with_gateway(gateway);
        let mut settings = state.config.chat.clone();
        settings.storage_dir = attachments.path().to_path_buf();
        let services = ChatServices::new(&state)
            .with_auth(tokens.clone())
            .with_certs(certs.clone())
            .with_settings(settings);
        let (extension, handle) = harmony_server::chat::extension_with_handle(&state, services);
        handle.install(&state.gateway);
        let mut extensions = vec![extension];
        if voice {
            let sfu = harmony_server::voice::media::MediaSfu::start(
                harmony_server::voice::media::MediaConfig {
                    bind: "127.0.0.1".parse().unwrap(),
                    port: 0,
                    public: Vec::new(),
                    ..harmony_server::voice::media::MediaConfig::default()
                },
            )
            .await
            .unwrap();
            let (extension, voice) = harmony_server::voice::extension_with_handle(
                &handle,
                harmony_server::voice::VoiceServices::new(&state).with_sfu(sfu),
            );
            voice.install(&state.gateway);
            extensions.push(extension);
        }
        let issuer = idp.clone().unwrap_or_default();
        if let Some(idp) = idp {
            extensions.push(harmony_server::admin::extension());
            state.auth.set_actor_lookup(Arc::new(AllActors));
            assert!(state.auth.set_idp(IdpSettings {
                endpoints: OidcEndpoints {
                    issuer: idp.clone(),
                    authorization: format!("{idp}/authorize"),
                    token: format!("{idp}/token"),
                    userinfo: String::new(),
                    jwks: format!("{idp}/jwks"),
                    end_session: String::new(),
                },
                client_id: "harmony".into(),
                client_secret: "secret".into(),
            }));
        }
        let app = harmony_server::router_with(state, extensions);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let home_key = SigningKey::generate(&mut rand::rngs::OsRng);
        let csr = IdCsr::home_server(DOMAIN, &home_key).unwrap();
        let home_cert = IdCert::self_sign(
            &csr,
            &home_key,
            Serial::try_from(1).unwrap(),
            ValidityPeriod {
                not_before: now_s() - 7200,
                not_after: now_s() + 365 * 86400,
            },
        )
        .unwrap();
        let directory = Directory::default();
        directory.serve_approvals(DOMAIN, &url);
        Some(Self {
            url,
            home_key,
            home_cert,
            serial: 1000,
            tokens,
            certs,
            directory,
            pool,
            idp: issuer,
            _attachments: attachments,
        })
    }

    /// A user's desktop: its own profile directory and backend, with a session the server knows.
    async fn desktop(&mut self, name: &str) -> (Desktop, String) {
        let fid = format!("{name}{}@{DOMAIN}", hex(6));
        // Core §7.2: the account offers chat at this server, which DMs look up.
        harmony_server::repo::ServiceRepo::new(self.pool.clone())
            .add(&fid, "harmony-chat", &self.url, true)
            .await
            .unwrap();
        let desktop = self.device(&fid, name);
        (desktop, fid)
    }

    /// Another device of the account `fid`: a session of its own.
    fn device(&mut self, fid: &str, name: &str) -> Desktop {
        self.device_with_token(fid, name, format!("tok-{}", hex(16)))
    }

    /// The desktop of a server administrator, whose session the account pages know too.
    async fn administrator(&mut self) -> Desktop {
        self.known_to_accounts("boss").await
    }

    /// A desktop whose session the account pages know. Only a `boss` is an administrator.
    async fn known_to_accounts(&mut self, who: &str) -> Desktop {
        let name = format!("{who}{}", hex(6));
        let fid = format!("{name}@{DOMAIN}");
        let (token, hash) = new_hsat();
        let repo = SessionRepo::new(self.pool.clone());
        let session = repo
            .create_pending_session(
                &NewSession {
                    actor_fid: &fid,
                    iss: &self.idp,
                    sub: &name,
                    sid: None,
                    scopes: "openid",
                    client_hint: Some("test"),
                },
                &NewCode {
                    code_hash: hex(32).as_bytes(),
                    redirect_uri: "http://127.0.0.1:1/callback",
                    code_challenge: &"c".repeat(43),
                    ttl_secs: 60,
                },
            )
            .await
            .unwrap();
        repo.set_token(session, &hash).await.unwrap().unwrap();
        let mut desktop = self.device_with_token(&fid, &name, token);
        desktop.name = name;
        desktop
    }

    fn device_with_token(&mut self, fid: &str, name: &str, token: String) -> Desktop {
        let fid = fid.to_owned();
        let session = format!("s{}", hex(6));
        let key = SigningKey::generate(&mut rand::rngs::OsRng);
        let csr = IdCsr::actor(
            &fid.parse::<Fid>().unwrap(),
            session.parse::<CoreSessionId>().unwrap(),
            &key,
        )
        .unwrap();
        self.serial += 1;
        let cert = IdCert::issue(
            &csr,
            &self.home_cert,
            &self.home_key,
            Serial::try_from(self.serial).unwrap(),
            ValidityPeriod {
                not_before: now_s() - 3600,
                not_after: now_s() + 30 * 86400,
            },
            now_s(),
        )
        .unwrap();
        self.tokens.insert(&token, &fid, &session);
        self.certs.insert(
            &fid,
            &session,
            &serial_to_uint64s(cert.serial()).unwrap(),
            CertLookup::Verified(key.verifying_key()),
        );
        self.directory
            .0
            .write()
            .unwrap()
            .entry((fid.clone(), session.clone()))
            .or_insert_with(|| SessionCerts {
                home_server: self.home_cert.clone(),
                certs: Vec::new(),
                revoked_at: None,
            })
            .certs
            .push(cert.clone());
        let saved =
            SavedSession::new(&self.url, &fid, &session, &Hsat::new(token), &key, &cert).unwrap();
        let root = tempfile::tempdir().unwrap();
        let backend = RealBackend::with_resolver(
            Profile::new(root.path(), name),
            Arc::new(self.directory.clone()),
        );
        Desktop {
            name: String::new(),
            backend,
            saved,
            events: None,
            _root: root,
        }
    }
}

struct Desktop {
    /// The account's name, for the administrator.
    name: String,
    backend: RealBackend,
    saved: SavedSession,
    events: Option<BoxStream<'static, Event>>,
    _root: tempfile::TempDir,
}

impl Desktop {
    async fn sign_in(&mut self) -> User {
        let me = Box::pin(self.backend.sign_in_with(self.saved.clone()))
            .await
            .unwrap();
        self.events = Some(self.backend.events());
        me
    }

    /// The next event `f` accepts; the others are skipped.
    async fn expect<T>(&mut self, what: &str, f: impl Fn(&Event) -> Option<T>) -> T {
        let events = self.events.as_mut().unwrap();
        let mut seen = Vec::new();
        let found = tokio::time::timeout(WAIT, async {
            while let Some(e) = events.next().await {
                if let Some(v) = f(&e) {
                    return Some(v);
                }
                seen.push(format!("{e:?}").chars().take(120).collect::<String>());
            }
            None
        })
        .await;
        match found {
            Ok(Some(v)) => v,
            _ => panic!("waiting for {what}; skipped events: {seen:#?}"),
        }
    }

    async fn expect_message(&mut self, text: &str) -> Message {
        let text = text.to_owned();
        self.expect(&format!("message {text:?}"), move |e| match e {
            Event::MessageNew(m) | Event::MessageReplaced(m) if m.content == text => {
                Some(m.clone())
            }
            _ => None,
        })
        .await
    }
}

fn general(d: &CommunityDetail) -> ChannelId {
    d.categories
        .iter()
        .flat_map(|c| c.channels.iter())
        .find(|c| c.name == "general")
        .unwrap_or_else(|| panic!("no general channel in {d:?}"))
        .id
        .clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn writing_to_somebody_through_the_backend() {
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, alice_fid) = world.desktop("alice").await;
    let (mut bob, bob_fid) = world.desktop("bob").await;
    alice.sign_in().await;
    bob.sign_in().await;
    let nobody = format!("nobody@{DOMAIN}");
    // A server answers for any name: the search for their chat provider decides.
    assert_eq!(
        alice
            .backend
            .lookup_account(UserId::new(&nobody))
            .await
            .unwrap(),
        crate::write::Lookup::Found
    );
    // Nothing is made when somebody cannot be asked.
    let e = alice
        .backend
        .open_group_dm(
            vec![UserId::new(&bob_fid), UserId::new(&nobody)],
            Some("Trip".into()),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(e.0, crate::write::peer_problem(&nobody, false));
    assert!(alice.backend.list_dms().await.unwrap().is_empty());
    // Bob asks first: writing to him is answering his request, not a second conversation.
    bob.backend
        .send_first_message(UserId::new(&alice_fid), "psst".into(), None)
        .await
        .unwrap();
    let e = alice
        .backend
        .open_dm(vec![UserId::new(&bob_fid)])
        .await
        .unwrap_err();
    assert_eq!(e.0, crate::backend::THEY_ASKED);
    assert_eq!(alice.backend.list_dm_requests().await.unwrap().len(), 1);
}

/// Blocking takes their request off the list and unblocking does not bring it back: they are
/// written to like anybody new, and the first message accepts.
#[tokio::test]
async fn writing_to_somebody_who_was_blocked_and_unblocked_accepts() {
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, alice_fid) = world.desktop("alice").await;
    let (mut bob, bob_fid) = world.desktop("bob").await;
    alice.sign_in().await;
    bob.sign_in().await;
    let theirs = bob
        .backend
        .send_first_message(UserId::new(&alice_fid), "psst".into(), None)
        .await
        .unwrap();
    let request = loop {
        if let Some(r) = alice.backend.list_dm_requests().await.unwrap().pop() {
            break r;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    alice
        .backend
        .block_dm_request(request.id, false)
        .await
        .unwrap();
    alice.backend.unblock(UserId::new(&bob_fid)).await.unwrap();
    // Opening accepts nothing.
    let opened = alice
        .backend
        .open_dm(vec![UserId::new(&bob_fid)])
        .await
        .unwrap();
    assert_eq!(opened.status, crate::backend::DmStatus::Draft);
    let written = alice
        .backend
        .send_first_message(UserId::new(&bob_fid), "sorry".into(), None)
        .await
        .unwrap();
    assert_eq!(written.id, theirs.id);
    assert!(written.pending.is_empty());
    bob.expect_message("sorry").await;
}

#[tokio::test]
async fn two_desktops_chat_end_to_end_through_the_backend_trait() {
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, alice_fid) = world.desktop("alice").await;
    let (mut bob, bob_fid) = world.desktop("bob").await;
    let a_me = alice.sign_in().await;
    let b_me = bob.sign_in().await;
    assert_eq!(a_me.id.0, alice_fid);
    assert!(
        a_me.name.starts_with("alice"),
        "named after the account: {a_me:?}"
    );
    assert_eq!(b_me.handle, bob_fid);

    // A community with its default channel, and an invite link that Bob follows.
    let club = alice.backend.create_community("Club".into()).await.unwrap();
    let detail = alice
        .backend
        .community_detail(club.id.clone())
        .await
        .unwrap();
    let channel = general(&detail);
    assert_eq!(detail.members.len(), 1);
    let link = alice
        .backend
        .create_invite(club.id.clone())
        .await
        .unwrap()
        .code;
    assert!(
        link.starts_with(&world.url) && link.contains("/invite/"),
        "{link}"
    );
    let joined = bob.backend.accept_invite(link).await.unwrap();
    assert_eq!(joined.id, club.id);
    let b_detail = bob.backend.community_detail(club.id.clone()).await.unwrap();
    assert_eq!(b_detail.members.len(), 2);
    assert_eq!(b_detail.users.len(), 2);
    assert_eq!(bob.backend.list_communities().await.unwrap().len(), 1);
    // Alice is told that someone joined.
    alice
        .expect("the community changing", |e| {
            matches!(e, Event::CommunityChanged(c) if *c == club.id).then_some(())
        })
        .await;

    // Alice writes, Bob reads it decrypted.
    let sent = alice
        .backend
        .send_message(OutgoingMessage {
            channel: channel.clone(),
            client_id: MessageId::new("local-1"),
            content: "hello bob".into(),
            reply_to: None,
            attachments: vec![],
            mentions: vec![],
            roles: vec![],
            everyone: false,
            command: None,
        })
        .await
        .unwrap();
    assert_eq!(sent.content, "hello bob");
    assert_eq!(sent.delivery, Delivery::Sent);
    let got = bob.expect_message("hello bob").await;
    assert_eq!(got.author.0, alice_fid);
    assert_eq!(got.delivery, Delivery::Sent);

    // Bob replies; the reply knows what it refers to. Then he edits, reacts and deletes.
    let reply = bob
        .backend
        .send_message(OutgoingMessage {
            channel: channel.clone(),
            client_id: MessageId::new("local-2"),
            content: "hi alice".into(),
            reply_to: Some(got.id.clone()),
            attachments: vec![],
            mentions: vec![],
            roles: vec![],
            everyone: false,
            command: None,
        })
        .await
        .unwrap();
    assert_eq!(reply.reply_to.as_ref().unwrap().snippet, "hello bob");
    let seen = alice.expect_message("hi alice").await;
    assert_eq!(seen.reply_to.as_ref().unwrap().id, got.id);
    bob.backend
        .edit_message(channel.clone(), reply.id.clone(), "hi alice!".into())
        .await
        .unwrap();
    alice
        .expect("the edit", |e| match e {
            Event::MessageEdited { content, .. } if content == "hi alice!" => Some(()),
            _ => None,
        })
        .await;
    bob.backend
        .set_reaction(channel.clone(), got.id.clone(), "👍".into(), None, true)
        .await
        .unwrap();
    alice
        .expect("the reaction", |e| match e {
            Event::Reaction {
                emoji, added: true, ..
            } if emoji == "👍" => Some(()),
            _ => None,
        })
        .await;
    let page = alice
        .backend
        .load_messages(channel.clone(), None, 50)
        .await
        .unwrap();
    let texts: Vec<_> = page.messages.iter().map(|m| m.content.as_str()).collect();
    assert_eq!(texts, ["hello bob", "hi alice!"]);
    assert_eq!(page.messages[0].reactions.len(), 1);
    assert!(page.messages.iter().all(|m| m.delivery == Delivery::Sent));
    bob.backend
        .set_reaction(channel.clone(), got.id.clone(), "👍".into(), None, false)
        .await
        .unwrap();
    alice
        .expect("the reaction going away", |e| {
            matches!(e, Event::Reaction { added: false, .. }).then_some(())
        })
        .await;
    bob.backend
        .delete_message(channel.clone(), reply.id.clone())
        .await
        .unwrap();
    alice
        .expect("the deletion", |e| {
            matches!(e, Event::MessageDeleted { id, .. } if *id == reply.id).then_some(())
        })
        .await;

    // A file travels encrypted and its description arrives.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.txt");
    std::fs::write(&path, "some notes").unwrap();
    let file = alice
        .backend
        .upload_attachment(path, Limits::default())
        .await
        .unwrap();
    assert_eq!(
        (file.name.as_str(), file.size, file.mime.as_str()),
        ("notes.txt", 10, "text/plain")
    );
    // Something pasted is held to the limit of the conversation's server too.
    let tiny = Limits {
        attachment_bytes: 64,
    };
    let refused = alice
        .backend
        .upload_bytes("pasted-image.png".into(), vec![0; 65], tiny)
        .await
        .unwrap_err();
    assert!(refused.0.contains("pasted-image.png"), "{refused:?}");
    alice
        .backend
        .send_message(OutgoingMessage {
            channel: channel.clone(),
            client_id: MessageId::new("local-3"),
            content: "see file".into(),
            reply_to: None,
            attachments: vec![file],
            mentions: vec![],
            roles: vec![],
            everyone: false,
            command: None,
        })
        .await
        .unwrap();
    let with_file = bob.expect_message("see file").await;
    assert_eq!(with_file.attachments[0].name, "notes.txt");

    // Typing, presence and read state go through without error. Typing and presence are
    // sent to those who look at the community.
    alice.backend.focus(Some(club.id.clone()));
    bob.backend.focus(Some(club.id.clone()));
    bob.backend.send_typing(channel.clone()).await.unwrap();
    alice
        .expect("typing", |e| {
            matches!(e, Event::Typing { user, .. } if user.0 == bob_fid).then_some(())
        })
        .await;
    bob.backend
        .mark_read(channel.clone(), with_file.id.clone())
        .await
        .unwrap();
    // The read receipt reaches Alice, who looks at the community, and loads with the channel.
    alice
        .expect("read receipt", |e| {
            matches!(e, Event::ReadReceipt { user, up_to: Some(id), .. }
                if user.0 == bob_fid && *id == with_file.id)
            .then_some(())
        })
        .await;
    let receipts = alice
        .backend
        .load_read_receipts(channel.clone())
        .await
        .unwrap();
    assert!(
        receipts
            .iter()
            .any(|r| r.user.0 == bob_fid && r.up_to == with_file.id)
    );
    // The setting round-trips through the host.
    bob.backend.set_receipts(false).await.unwrap();
    assert!(!bob.backend.receipt_settings().await.unwrap().send);
    bob.backend.set_receipts(true).await.unwrap();
    bob.backend.set_presence(Presence::Dnd).await.unwrap();
    alice
        .expect("presence", |e| {
            matches!(e, Event::PresenceChanged { user, presence: Presence::Dnd } if user.0 == bob_fid)
                .then_some(())
        })
        .await;

    // A custom status and an activity reach Alice through presence, and Bob's own devices.
    use crate::status::{Activity, ActivityKind, CustomStatus, StatusEmoji, UserStatus};
    let status = UserStatus {
        custom: Some(CustomStatus {
            emoji: Some(StatusEmoji::Unicode("🙂".into())),
            text: "Out for lunch".into(),
            expires_at: Some(crate::backend::now_ms() + 3_600_000),
        }),
        activity: Some(Activity {
            kind: ActivityKind::Playing,
            text: "Chess".into(),
        }),
    };
    let stored = bob.backend.set_status(status.clone()).await.unwrap();
    assert_eq!(stored, status);
    assert_eq!(bob.backend.load_status().await.unwrap(), status);
    alice
        .expect("status", |e| {
            matches!(e, Event::StatusChanged { user, status: s }
                if user.0 == bob_fid && *s == status)
            .then_some(())
        })
        .await;
    // Cleared again.
    bob.backend.set_status(UserStatus::default()).await.unwrap();
    alice
        .expect("status cleared", |e| {
            matches!(e, Event::StatusChanged { user, status: s }
                if user.0 == bob_fid && *s == UserStatus::default())
            .then_some(())
        })
        .await;

    // A new channel shows up in the detail.
    let made = alice
        .backend
        .create_channel(club.id.clone(), None, "Plans".into(), "what next".into())
        .await
        .unwrap();
    assert_eq!(made.name, "plans");
    let after = bob.backend.community_detail(club.id.clone()).await.unwrap();
    assert!(
        after
            .categories
            .iter()
            .flat_map(|c| &c.channels)
            .any(|c| c.name == "plans")
    );

    // Direct messages: Bob starts one, Alice is told and answers.
    // Someone new is a draft; the first message is sealed into the request (spec §3.3.1).
    let draft = bob
        .backend
        .open_dm(vec![UserId::new(&alice_fid)])
        .await
        .unwrap();
    assert_eq!(draft.status, crate::backend::DmStatus::Draft);
    assert_eq!(draft.participants[0].id.0, alice_fid);
    assert!(bob.backend.list_dms().await.unwrap().is_empty());
    let dm = bob
        .backend
        .send_first_message(UserId::new(&alice_fid), "psst".into(), None)
        .await
        .unwrap();
    assert_eq!(dm.status, crate::backend::DmStatus::Waiting);
    assert_eq!(
        bob.backend.list_dms().await.unwrap()[0].status,
        crate::backend::DmStatus::Waiting
    );
    // Alice sees a request, not a conversation, until she accepts (spec §3.3.1).
    alice
        .expect("the message request", |e| {
            matches!(e, Event::DmRequestsChanged).then_some(())
        })
        .await;
    assert!(alice.backend.list_dms().await.unwrap().is_empty());
    let requests = alice.backend.list_dm_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].from.handle, bob_fid);
    assert_eq!(requests[0].channel, dm.id);
    assert_eq!(
        requests[0].text.as_deref(),
        Some("psst"),
        "the sealed first message"
    );
    alice
        .backend
        .accept_dm_request(requests[0].id.clone())
        .await
        .unwrap();
    let dms = alice.backend.list_dms().await.unwrap();
    assert_eq!(dms.len(), 1);
    assert_eq!(dms[0].id, dm.id);
    let mut read = false;
    for _ in 0..100 {
        let page = alice
            .backend
            .load_messages(dm.id.clone(), None, 50)
            .await
            .unwrap();
        if page.messages.iter().any(|m| m.content == "psst") {
            read = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    assert!(read, "alice never read the first message");
    alice
        .backend
        .send_message(OutgoingMessage {
            channel: dm.id.clone(),
            client_id: MessageId::new("local-5"),
            content: "pssst".into(),
            reply_to: None,
            attachments: vec![],
            mentions: vec![],
            roles: vec![],
            everyone: false,
            command: None,
        })
        .await
        .unwrap();
    bob.expect_message("pssst").await;
}

#[tokio::test]
async fn a_backend_without_a_session_refuses_work_and_logout_forgets_the_profile() {
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, _) = world.desktop("alice").await;
    let err = alice.backend.list_communities().await.unwrap_err();
    assert!(err.0.contains("not signed in"), "{err}");
    assert_eq!(
        alice.backend.login_status().await.unwrap(),
        LoginStatus::SignedOut
    );
    alice.backend.profile.save(&alice.saved).unwrap();
    alice.sign_in().await;
    assert!(matches!(
        alice.backend.login_status().await.unwrap(),
        LoginStatus::SignedIn(_)
    ));
    // The logout call to the (stub-authenticated) server may be refused; the profile goes anyway.
    alice.backend.logout().await.unwrap();
    assert!(alice.backend.profile.load().unwrap().is_none());
    assert!(alice.backend.list_communities().await.is_err());
}

#[test]
fn servers_without_a_scheme_get_one() {
    assert_eq!(normalize_server("localhost:8080"), "http://localhost:8080");
    assert_eq!(normalize_server("LocalHost/"), "http://localhost");
    assert_eq!(
        normalize_server("HTTPS://Chat.Example.org/"),
        "https://chat.example.org"
    );
    assert_eq!(normalize_server("a.localhost"), "http://a.localhost");
    for other in [
        "127.0.0.1:8080",
        "[::1]:8080",
        "192.168.1.10",
        "localhost.example.org",
        "evil-localhost.com",
        "localhost@evil.example",
        "localhost:80@evil.example",
    ] {
        assert_eq!(normalize_server(other), format!("https://{other}"));
    }
    assert_eq!(
        normalize_server("chat.example.org/"),
        "https://chat.example.org"
    );
    assert_eq!(normalize_server("https://x.test"), "https://x.test");
    assert_eq!(normalize_server(" http://x.test:1/ "), "http://x.test:1");
}

#[test]
fn files_are_typed_by_their_extension() {
    assert_eq!(mime_of("a.PNG"), "image/png");
    assert_eq!(mime_of("a.txt"), "text/plain");
    assert_eq!(mime_of("noext"), "application/octet-stream");
}

#[tokio::test]
async fn a_desktop_that_restarted_before_being_invited_can_still_join() {
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, _) = world.desktop("alice").await;
    let (mut bob, _) = world.desktop("bob").await;
    alice.sign_in().await;
    bob.sign_in().await;
    // Bob's app is closed and started again: its keys come from the file.
    let old = lock(&bob.backend.live).take().unwrap();
    old.shutdown();
    bob.sign_in().await;
    let club = alice.backend.create_community("Club".into()).await.unwrap();
    let detail = alice
        .backend
        .community_detail(club.id.clone())
        .await
        .unwrap();
    let channel = general(&detail);
    let link = alice
        .backend
        .create_invite(club.id.clone())
        .await
        .unwrap()
        .code;
    bob.backend.accept_invite(link).await.unwrap();
    alice
        .backend
        .send_message(OutgoingMessage {
            channel,
            client_id: MessageId::new("l1"),
            content: "after the restart".into(),
            reply_to: None,
            attachments: vec![],
            mentions: vec![],
            roles: vec![],
            everyone: false,
            command: None,
        })
        .await
        .unwrap();
    bob.expect_message("after the restart").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_status_survives_a_restart_and_an_invisible_person_is_not_seen_online() {
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, _) = world.desktop("alice").await;
    let (mut bob, _) = world.desktop("bob").await;
    alice.sign_in().await;
    let bob_fid = bob.sign_in().await.id;
    let club = alice.backend.create_community("Club".into()).await.unwrap();
    let link = alice.backend.create_invite(club.id.clone()).await.unwrap();
    bob.backend.accept_invite(link.code).await.unwrap();
    alice.backend.focus(Some(club.id.clone()));
    let bob_shows = |fid: UserId| {
        move |e: &Event| match e {
            Event::PresenceChanged { user, presence } if *user == fid => Some(*presence),
            _ => None,
        }
    };
    while alice.expect("bob online", bob_shows(bob_fid.clone())).await != Presence::Online {}
    bob.backend.set_presence(Presence::Offline).await.unwrap();
    while alice.expect("bob hidden", bob_shows(bob_fid.clone())).await != Presence::Offline {}

    // Closed and started again.
    let old = lock(&bob.backend.live).take().unwrap();
    old.shutdown();
    assert_eq!(bob.sign_in().await.presence, Presence::Offline);
    bob.backend.focus(Some(club.id.clone()));
    tokio::time::sleep(Duration::from_secs(1)).await;
    bob.backend.set_presence(Presence::Dnd).await.unwrap();
    loop {
        match alice.expect("bob dnd", bob_shows(bob_fid.clone())).await {
            Presence::Offline => {}
            seen => {
                assert_eq!(seen, Presence::Dnd);
                break;
            }
        }
    }

    // Signing out, unlike an ended session, forgets the choice.
    assert_eq!(
        bob.backend.profile.status(&bob_fid.0).as_deref(),
        Some("dnd")
    );
    bob.backend.logout().await.unwrap();
    assert_eq!(bob.backend.profile.status(&bob_fid.0), None);
}

/// The group of the member list that `user` is in.
fn list_group(chat: &Chat, community: &CommunityId, user: &str) -> Option<String> {
    chat.member_groups(community)
        .into_iter()
        .find(|g| g.members.iter().any(|m| m.0 == user))
        .map(|g| g.title)
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn members_files_reactions_and_mentions_reach_the_ui_state() {
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, alice_fid) = world.desktop("alice").await;
    let (mut bob, bob_fid) = world.desktop("bob").await;
    let (mut carol, carol_fid) = world.desktop("carol").await;
    let a_me = alice.sign_in().await;
    let b_me = bob.sign_in().await;
    carol.sign_in().await;
    let club = alice.backend.create_community("Club".into()).await.unwrap();
    let detail = alice
        .backend
        .community_detail(club.id.clone())
        .await
        .unwrap();
    let channel = general(&detail);
    let link = alice
        .backend
        .create_invite(club.id.clone())
        .await
        .unwrap()
        .code;
    bob.backend.accept_invite(link.clone()).await.unwrap();
    alice
        .expect("bob joining", |e| {
            matches!(e, Event::CommunityChanged(_)).then_some(())
        })
        .await;
    alice.backend.focus(Some(club.id.clone()));
    bob.backend.focus(Some(club.id.clone()));

    // Alice's member list follows Bob's status, live and without reloading.
    let mut chat = Chat::new(a_me);
    chat.set_communities(alice.backend.list_communities().await.unwrap());
    chat.set_detail(
        alice
            .backend
            .community_detail(club.id.clone())
            .await
            .unwrap(),
    );
    let mut events = alice.events.take().unwrap();
    let bob_group = |chat: &Chat| list_group(chat, &club.id, &bob_fid);
    follow(&mut events, &alice.backend, &mut chat, "bob online", |c| {
        c.presence_of(&UserId::new(&bob_fid)) == Presence::Online
    })
    .await;
    assert_ne!(bob_group(&chat).as_deref(), Some("Offline"));
    bob.backend.set_presence(Presence::Idle).await.unwrap();
    follow(&mut events, &alice.backend, &mut chat, "bob idle", |c| {
        c.presence_of(&UserId::new(&bob_fid)) == Presence::Idle
    })
    .await;
    assert_ne!(bob_group(&chat).as_deref(), Some("Offline"));
    bob.backend.set_presence(Presence::Offline).await.unwrap();
    follow(&mut events, &alice.backend, &mut chat, "bob offline", |c| {
        c.presence_of(&UserId::new(&bob_fid)) == Presence::Offline
    })
    .await;
    assert_eq!(bob_group(&chat).as_deref(), Some("Offline"));
    bob.backend.set_presence(Presence::Online).await.unwrap();
    follow(&mut events, &alice.backend, &mut chat, "bob back", |c| {
        c.presence_of(&UserId::new(&bob_fid)) == Presence::Online
    })
    .await;
    assert_ne!(bob_group(&chat).as_deref(), Some("Offline"));

    // Alice's own entry is online (she had no community when she connected) and follows her
    // own status changes in her own list.
    let me_group = |chat: &Chat| list_group(chat, &club.id, &alice_fid);
    follow(
        &mut events,
        &alice.backend,
        &mut chat,
        "alice online",
        |c| c.presence_of(&UserId::new(&alice_fid)) == Presence::Online,
    )
    .await;
    assert_ne!(me_group(&chat).as_deref(), Some("Offline"));
    alice.backend.set_presence(Presence::Dnd).await.unwrap();
    follow(&mut events, &alice.backend, &mut chat, "alice dnd", |c| {
        c.presence_of(&UserId::new(&alice_fid)) == Presence::Dnd
    })
    .await;
    assert_ne!(me_group(&chat).as_deref(), Some("Offline"));
    alice.backend.set_presence(Presence::Offline).await.unwrap();
    follow(
        &mut events,
        &alice.backend,
        &mut chat,
        "alice invisible",
        |c| c.presence_of(&UserId::new(&alice_fid)) == Presence::Offline,
    )
    .await;
    assert_eq!(me_group(&chat).as_deref(), Some("Offline"));
    alice.backend.set_presence(Presence::Online).await.unwrap();
    follow(&mut events, &alice.backend, &mut chat, "alice back", |c| {
        c.presence_of(&UserId::new(&alice_fid)) == Presence::Online
    })
    .await;
    assert_ne!(me_group(&chat).as_deref(), Some("Offline"));

    // A join shows up in the list, and so does a removal.
    carol.backend.accept_invite(link).await.unwrap();
    follow(
        &mut events,
        &alice.backend,
        &mut chat,
        "carol in the list",
        |c| list_group(c, &club.id, &carol_fid).is_some(),
    )
    .await;
    let mut carol_chat = Chat::new(carol.backend.live().unwrap().me());
    carol_chat.set_communities(carol.backend.list_communities().await.unwrap());
    carol_chat.set_detail(
        carol
            .backend
            .community_detail(club.id.clone())
            .await
            .unwrap(),
    );
    carol_chat.select_channel(&club.id, &channel);
    let mut carol_events = carol.events.take().unwrap();
    let live = alice.backend.live().unwrap();
    live.client
        .kick_member(&club.id.0, &carol_fid)
        .await
        .unwrap();
    follow(
        &mut events,
        &alice.backend,
        &mut chat,
        "carol out of the list",
        |c| list_group(c, &club.id, &carol_fid).is_none(),
    )
    .await;

    // Carol was removed: her sidebar loses the community and the open channel is left.
    follow(
        &mut carol_events,
        &carol.backend,
        &mut carol_chat,
        "carol losing the community",
        |c| c.communities.is_empty(),
    )
    .await;
    assert_eq!(carol_chat.nav, Nav::Home);

    // A message with a mention and a file. The host gets the cleartext hint (so Bob's unread
    // mention count rises), and Bob can download and decrypt the file.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.txt");
    std::fs::write(&path, "some notes").unwrap();
    let file = alice
        .backend
        .upload_attachment(path, Limits::default())
        .await
        .unwrap();
    alice
        .backend
        .send_message(OutgoingMessage {
            channel: channel.clone(),
            client_id: MessageId::new("m1"),
            content: format!("look <@{bob_fid}>"),
            reply_to: None,
            attachments: vec![file],
            mentions: vec![UserId::new(&bob_fid)],
            roles: vec![],
            everyone: false,
            command: None,
        })
        .await
        .unwrap();
    let got = bob.expect_message(&format!("look <@{bob_fid}>")).await;
    let states = bob
        .backend
        .live()
        .unwrap()
        .client
        .list_read_states()
        .await
        .unwrap();
    let state = states
        .iter()
        .find(|s| s.channel_id == channel.0)
        .expect("a read state");
    assert_eq!(state.mention_count, 1, "the host counted the mention hint");
    let attachment = got.attachments[0].clone();
    assert!(!attachment.id.is_empty());
    let bytes = bob
        .backend
        .download_attachment(attachment.clone())
        .await
        .unwrap();
    assert_eq!(bytes, b"some notes");
    let mut unknown = attachment;
    unknown.id = "no-such-file".into();
    assert!(bob.backend.download_attachment(unknown).await.is_err());

    // Who reacted: both names come back.
    for d in [&bob, &alice] {
        d.backend
            .set_reaction(channel.clone(), got.id.clone(), "👍".into(), None, true)
            .await
            .unwrap();
    }
    let who = alice
        .backend
        .reaction_users(channel.clone(), got.id.clone(), "👍".into())
        .await
        .unwrap();
    let mut ids: Vec<String> = who.iter().map(|u| u.id.0.clone()).collect();
    ids.sort();
    let mut want = vec![alice_fid.clone(), bob_fid.clone()];
    want.sort();
    assert_eq!(ids, want);
    assert!(
        who.iter()
            .all(|u| u.name.starts_with("alice") || u.name.starts_with("bob"))
    );
    let _ = b_me;

    // After a reconnect the UI is told to list its channels again.
    let again = alice
        .backend
        .live()
        .unwrap()
        .translate(connected(DOMAIN, true))
        .await;
    assert!(again.contains(&Event::Resync(None)), "{again:?}");
    let other = alice
        .backend
        .live()
        .unwrap()
        .translate(connected("other.org", false))
        .await;
    assert_eq!(
        other,
        [
            Event::HostAvailable("other.org".into()),
            Event::Resync(Some("other.org".into()))
        ]
    );
    let lost = alice
        .backend
        .live()
        .unwrap()
        .translate(harmony_client::chat::Event::Disconnected {
            host: "other.org".into(),
            home: false,
            reason: "gone".into(),
        })
        .await;
    assert_eq!(lost, [Event::HostUnavailable("other.org".into())]);
    assert_eq!(alice.backend.unavailable_hosts(), ["other.org"]);
}

fn connected(host: &str, home: bool) -> harmony_client::chat::Event {
    harmony_client::chat::Event::Connected {
        host: host.to_owned(),
        home,
        resumed: false,
    }
}

/// A PNG on disk, for icons and avatars.
fn picture(dir: &std::path::Path, name: &str, rgb: [u8; 3]) -> std::path::PathBuf {
    let path = dir.join(name);
    image::RgbaImage::from_pixel(16, 16, image::Rgba([rgb[0], rgb[1], rgb[2], 255]))
        .save(&path)
        .unwrap();
    path
}

#[tokio::test]
async fn pinned_channels_reach_the_users_other_devices() {
    use crate::backend::RailEntry;
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut phone, fid) = world.desktop("alice").await;
    let mut desk = world.device(&fid, "alice-desk");
    phone.sign_in().await;
    let club = phone.backend.create_community("Club".into()).await.unwrap();
    let one = phone
        .backend
        .create_channel(club.id.clone(), None, "one".into(), String::new())
        .await
        .unwrap();
    let two = phone
        .backend
        .create_channel(club.id.clone(), None, "two".into(), String::new())
        .await
        .unwrap();
    desk.sign_in().await;

    // Pins made on one device arrive live on the other, in order.
    let pins = vec![two.id.clone(), one.id.clone()];
    phone
        .backend
        .save_pinned_channels(club.id.clone(), pins.clone())
        .await
        .unwrap();
    let live = desk
        .expect("the pins arriving", |e| match e {
            Event::PinnedChannelsChanged(p) if p.contains_key(&club.id) => Some(p.clone()),
            _ => None,
        })
        .await;
    assert_eq!(live[&club.id], pins);
    // A device that signs in later loads them, and a new rail arrangement does not lose them.
    assert_eq!(
        desk.backend.load_pinned_channels().await.unwrap()[&club.id],
        pins
    );
    phone
        .backend
        .save_rail(vec![RailEntry::Community(club.id.clone())])
        .await
        .unwrap();
    assert_eq!(
        desk.backend.load_pinned_channels().await.unwrap()[&club.id],
        pins
    );
    // Unpinning everything leaves nothing behind.
    phone
        .backend
        .save_pinned_channels(club.id.clone(), vec![])
        .await
        .unwrap();
    assert!(
        desk.backend
            .load_pinned_channels()
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn folders_icons_and_avatars_reach_the_other_devices_and_clients() {
    use crate::backend::{Folder, FolderId, RailEntry};
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut phone, fid) = world.desktop("alice").await;
    let (mut bob, _) = world.desktop("bob").await;
    let mut desk = world.device(&fid, "alice-desk");
    let me = phone.sign_in().await;
    bob.sign_in().await;
    let club = phone.backend.create_community("Club".into()).await.unwrap();
    let other = phone
        .backend
        .create_community("Other".into())
        .await
        .unwrap();
    let link = phone
        .backend
        .create_invite(club.id.clone())
        .await
        .unwrap()
        .code;
    bob.backend.accept_invite(link).await.unwrap();
    desk.sign_in().await;

    // A folder made on one device shows up on the other, live and after a reload.
    let folder = Folder {
        id: FolderId::new(crate::rail::new_folder_id().0),
        name: Some("Games".into()),
        color: Some([0x5b, 0x8d, 0xef]),
        communities: vec![club.id.clone(), other.id.clone()],
    };
    let layout = vec![RailEntry::Folder(folder.clone())];
    phone.backend.save_rail(layout.clone()).await.unwrap();
    let live = desk
        .expect("the folder arriving", |e| match e {
            Event::RailChanged(l)
                if l.iter()
                    .any(|e| matches!(e, RailEntry::Folder(f) if f.communities.len() == 2)) =>
            {
                Some(l.clone())
            }
            _ => None,
        })
        .await;
    assert_eq!(live, layout);
    assert_eq!(desk.backend.load_rail().await.unwrap(), layout);
    // Dissolving it (an empty arrangement) takes the folder away, and the communities stay.
    let loose = vec![
        RailEntry::Community(other.id.clone()),
        RailEntry::Community(club.id.clone()),
    ];
    phone.backend.save_rail(loose.clone()).await.unwrap();
    assert_eq!(desk.backend.load_rail().await.unwrap(), loose);
    assert_eq!(desk.backend.list_communities().await.unwrap().len(), 2);

    // A new community icon: the other member's state carries the new id, and the bytes load.
    let dir = tempfile::tempdir().unwrap();
    phone
        .backend
        .set_community_icon(
            club.id.clone(),
            picture(dir.path(), "icon.png", [200, 20, 20]),
        )
        .await
        .unwrap();
    bob.expect("the icon changing", |e| {
        matches!(e, Event::CommunityChanged(c) if *c == club.id).then_some(())
    })
    .await;
    let detail = bob.backend.community_detail(club.id.clone()).await.unwrap();
    let icon = detail.community.icon.expect("the icon id arrives");
    let bytes = bob
        .backend
        .load_image(Some(club.id.clone()), icon.clone())
        .await
        .unwrap();
    assert!(crate::images::decode(&bytes).is_ok());
    // Changing it again gives another id.
    phone
        .backend
        .set_community_icon(
            club.id.clone(),
            picture(dir.path(), "icon2.png", [20, 20, 200]),
        )
        .await
        .unwrap();
    let again = bob.backend.community_detail(club.id.clone()).await.unwrap();
    assert_ne!(again.community.icon, Some(icon));

    // An avatar set on one device reaches the account's other device at once.
    let made = phone
        .backend
        .upload_picture(picture(dir.path(), "me.png", [20, 200, 20]))
        .await
        .unwrap();
    phone
        .backend
        .save_profile(crate::backend::ProfileValues {
            avatar: Some(made.id),
            ..Default::default()
        })
        .await
        .unwrap();
    let avatar = desk
        .expect("the avatar changing", |e| match e {
            Event::AvatarChanged { user, avatar } if *user == me.id => Some(avatar.clone()),
            _ => None,
        })
        .await
        .expect("an avatar id");
    let bytes = desk.backend.load_image(None, avatar.clone()).await.unwrap();
    assert!(crate::images::decode(&bytes).is_ok());

    // A device that signs in afterwards shows the account's own picture too.
    let mut laptop = world.device(&fid, "alice-laptop");
    let me_there = laptop.sign_in().await;
    assert_eq!(me_there.avatar.as_deref(), Some(avatar.as_str()));
    let chat = crate::state::Chat::new(me_there);
    assert!(
        chat.wanted_images().iter().any(|(_, id)| *id == avatar),
        "the own picture is fetched"
    );
}

/// A personal invite link, signed out and signed in: the preview needs no session, joining opens
/// the DM with the inviter, the list shows the link until it is revoked.
#[tokio::test]
async fn a_personal_invite_link_opens_a_dm_and_can_be_previewed_signed_out() {
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, alice_fid) = world.desktop("alice").await;
    let (mut bob, bob_fid) = world.desktop("bob").await;
    let (stranger, _) = world.desktop("stranger").await;
    alice.sign_in().await;
    bob.sign_in().await;

    let invite = alice.backend.create_dm_invite().await.unwrap();
    assert!(
        invite.link.starts_with(&world.url) && invite.link.contains("/invite/"),
        "{}",
        invite.link
    );
    assert_eq!(
        alice.backend.list_dm_invites().await.unwrap(),
        vec![invite.clone()]
    );

    // Nobody is signed in on `stranger`: the preview still works, and offers signup.
    let info = stranger
        .backend
        .preview_invite(invite.link.clone(), None)
        .await
        .unwrap();
    assert!(info.dm && info.signup_available, "{info:?}");
    assert!(info.title.starts_with("alice"), "{info:?}");
    assert_eq!(info.page_url, invite.link);
    assert_eq!(info.server, world.url);
    // A bare code is looked up on the given server.
    let bare = stranger
        .backend
        .preview_invite(invite.code.clone(), Some(world.url.clone()))
        .await
        .unwrap();
    assert_eq!(bare, info);
    assert!(
        stranger
            .backend
            .preview_invite("nonexistentcode".into(), Some(world.url.clone()))
            .await
            .is_err()
    );

    match bob.backend.join_invite(invite.link.clone()).await.unwrap() {
        Joined::Dm(dm) => {
            assert_eq!(dm.participants.len(), 1);
            assert_eq!(dm.participants[0].id.0, alice_fid);
            assert_eq!(bob.backend.list_dms().await.unwrap().len(), 1);
        }
        other @ Joined::Community(_) => panic!("expected a DM, got {other:?}"),
    }
    // Alice sees the DM with Bob in her list: her own invite is consent, so her client accepts
    // it by itself, a moment after Bob's client posted it (spec §3.3.1).
    let mut alice_dms = Vec::new();
    for _ in 0..100 {
        alice_dms = alice.backend.list_dms().await.unwrap();
        if !alice_dms.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    assert_eq!(alice_dms.len(), 1);
    assert_eq!(alice_dms[0].participants[0].id.0, bob_fid);

    alice
        .backend
        .revoke_dm_invite(invite.code.clone())
        .await
        .unwrap();
    assert!(alice.backend.list_dm_invites().await.unwrap().is_empty());
    assert!(
        stranger
            .backend
            .preview_invite(invite.link, None)
            .await
            .is_err()
    );
}

/// A community invite still joins a community through `join_invite`.
#[tokio::test]
async fn join_invite_still_joins_community_invites() {
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, _) = world.desktop("alice").await;
    let (mut bob, _) = world.desktop("bob").await;
    alice.sign_in().await;
    bob.sign_in().await;
    let club = alice.backend.create_community("Club".into()).await.unwrap();
    let link = alice
        .backend
        .create_invite(club.id.clone())
        .await
        .unwrap()
        .code;
    let info = bob
        .backend
        .preview_invite(link.clone(), None)
        .await
        .unwrap();
    assert!(!info.dm);
    assert_eq!(info.title, "Club");
    match bob.backend.join_invite(link).await.unwrap() {
        Joined::Community(c) => assert_eq!(c.id, club.id),
        other @ Joined::Dm(_) => panic!("expected a community, got {other:?}"),
    }
}

/// A second device restores the key backup with the recovery code through the backend trait,
/// and the code of a wrong or missing backup is refused.
#[tokio::test]
async fn a_new_device_restores_the_key_backup_with_the_recovery_code() {
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut one, fid) = world.desktop("alice").await;
    one.sign_in().await;
    let mut two = world.device(&fid, "alice2");
    two.sign_in().await;
    let err = two
        .backend
        .restore_from_recovery_code("AAAAA-AAAAA-AAAAA-AAAAA-AAAAA".into())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("no key backup"), "{err}");
    assert!(!one.backend.security_info().await.unwrap().backup_exists);
    // Something to back up: a community has keys of its own.
    one.backend.create_community("Club".into()).await.unwrap();
    let code = one.backend.create_recovery_code().await.unwrap();
    assert!(one.backend.security_info().await.unwrap().backup_exists);
    let err = two
        .backend
        .restore_from_recovery_code("AAAAA-AAAAA-AAAAA-AAAAA-AAAAA".into())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not right"), "{err}");
    let restored = two
        .backend
        .restore_from_recovery_code(format!(" {code} "))
        .await
        .unwrap();
    assert!(restored.keys >= 1, "{restored:?}");
}

fn outgoing(channel: &ChannelId, text: &str, n: u32) -> OutgoingMessage {
    OutgoingMessage {
        channel: channel.clone(),
        client_id: MessageId::new(format!("local-{n}")),
        content: text.into(),
        reply_to: None,
        attachments: vec![],
        mentions: vec![],
        roles: vec![],
        everyone: false,
        command: None,
    }
}

/// A sticker keeps the name of its waiting copy, and a page says which waiting copy a message of
/// this account takes the place of: after a new connection no event does.
#[tokio::test(flavor = "multi_thread")]
async fn a_page_and_a_sticker_keep_the_names_of_waiting_copies() {
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, _) = world.desktop("alice").await;
    let (mut bob, _) = world.desktop("bob").await;
    alice.sign_in().await;
    bob.sign_in().await;
    let club = alice.backend.create_community("Club".into()).await.unwrap();
    let channel = general(
        &alice
            .backend
            .community_detail(club.id.clone())
            .await
            .unwrap(),
    );
    let link = alice
        .backend
        .create_invite(club.id.clone())
        .await
        .unwrap()
        .code;
    bob.backend.accept_invite(link).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wave.png");
    image::RgbaImage::from_pixel(32, 32, image::Rgba([20, 200, 20, 255]))
        .save(&path)
        .unwrap();
    let sticker = alice
        .backend
        .create_sticker(club.id.clone(), "wave".into(), "Wave".into(), path)
        .await
        .unwrap();
    let name = MessageId::new("local-AAECAwQFBgcICQoLDA0ODw");
    let send = || {
        alice
            .backend
            .send_sticker(channel.clone(), name.clone(), sticker.id.clone())
    };
    let first = send().await.unwrap();
    assert_eq!(
        send().await.unwrap().id,
        first.id,
        "the sticker is stored once"
    );
    let id = first.id.clone();
    alice
        .expect("the sticker", |e| {
            matches!(e, Event::MessageNew(m) if m.id == id).then_some(())
        })
        .await;
    alice
        .backend
        .load_messages(channel.clone(), None, 50)
        .await
        .unwrap();
    alice
        .expect("the echo of the page", |e| {
            matches!(e, Event::MessageEcho { client_id, .. } if *client_id == name).then_some(())
        })
        .await;
    // For another account the names mean nothing.
    bob.backend
        .load_messages(channel.clone(), None, 50)
        .await
        .unwrap();
    alice
        .backend
        .send_message(outgoing(&channel, "after", 1))
        .await
        .unwrap();
    let echoed = bob
        .expect("the message", |e| match e {
            Event::MessageEcho { .. } => Some(true),
            // It may come before the certificate of its author, and is readable a moment later.
            Event::MessageNew(m) | Event::MessageReplaced(m) if m.content == "after" => Some(false),
            _ => None,
        })
        .await;
    assert!(!echoed, "bob was told of a waiting copy");
}

/// Reports with their evidence, the audit log, slow mode and the encrypted content rules, as a
/// moderator and a member see them through the backend trait.
#[tokio::test(flavor = "multi_thread")]
async fn moderation_reports_audit_slow_mode_and_content_rules_work_through_the_backend() {
    use crate::backend::{ReportAction, RuleSpec};
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, _) = world.desktop("alice").await;
    let (mut bob, _) = world.desktop("bob").await;
    alice.sign_in().await;
    bob.sign_in().await;
    let club = alice.backend.create_community("Club".into()).await.unwrap();
    let channel = general(
        &alice
            .backend
            .community_detail(club.id.clone())
            .await
            .unwrap(),
    );
    let link = alice
        .backend
        .create_invite(club.id.clone())
        .await
        .unwrap()
        .code;
    bob.backend.accept_invite(link).await.unwrap();
    let (a, b) = (
        alice
            .backend
            .community_detail(club.id.clone())
            .await
            .unwrap(),
        bob.backend.community_detail(club.id.clone()).await.unwrap(),
    );
    assert!(
        a.perms.audit_log && a.perms.reports && a.perms.manage_community,
        "{:?}",
        a.perms
    );
    assert!(!b.perms.audit_log && !b.perms.reports);
    assert!(bob.backend.audit_log(club.id.clone(), None).await.is_err());

    // Slow mode: the second message of a member is refused with the wait.
    alice
        .backend
        .set_slowmode(channel.clone(), 30)
        .await
        .unwrap();
    bob.backend
        .send_message(outgoing(&channel, "first", 1))
        .await
        .unwrap();
    let err = bob
        .backend
        .send_message(outgoing(&channel, "second", 2))
        .await
        .unwrap_err();
    assert!(err.0.starts_with("Slow mode: wait "), "{err}");
    alice
        .backend
        .set_slowmode(channel.clone(), 0)
        .await
        .unwrap();
    assert_eq!(
        alice
            .backend
            .community_detail(club.id.clone())
            .await
            .unwrap()
            .categories[0]
            .channels[0]
            .slowmode,
        0
    );

    // Content rules: Bob's app refuses a blocked message once it has read the rules.
    alice
        .backend
        .set_content_rules(
            club.id.clone(),
            vec![RuleSpec {
                id: "r1".into(),
                name: "No spam word".into(),
                regex: false,
                patterns: vec!["forbidden".into()],
                block: true,
                flag: true,
            }],
        )
        .await
        .unwrap();
    assert_eq!(
        alice
            .backend
            .content_rules(club.id.clone())
            .await
            .unwrap()
            .len(),
        1
    );
    let mut blocked = None;
    for n in 0..40 {
        match bob
            .backend
            .send_message(outgoing(&channel, "this is forbidden", 10 + n))
            .await
        {
            Err(e) if e.0.contains("No spam word") => {
                blocked = Some(e);
                break;
            }
            _ => tokio::time::sleep(Duration::from_millis(250)).await,
        }
    }
    assert!(blocked.is_some(), "Bob's app never enforced the rule");

    // A report with its evidence; the moderator acts on it and the audit log records it.
    let msg = bob
        .backend
        .send_message(outgoing(&channel, "buy my stuff", 99))
        .await
        .unwrap();
    let mut got = alice.expect_message("buy my stuff").await;
    got.id = msg.id.clone();
    bob.backend
        .report_message(
            channel.clone(),
            msg.id.clone(),
            "spam".into(),
            "an advert".into(),
        )
        .await
        .unwrap();
    let report = alice
        .backend
        .list_reports(club.id.clone())
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.evidence.as_deref() == Some("buy my stuff"))
        .expect("the report with its evidence");
    assert!(report.open() && report.author.is_some());
    alice
        .backend
        .act_on_report(report.clone(), ReportAction::DeleteMessage)
        .await
        .unwrap();
    let log = alice
        .backend
        .audit_log(club.id.clone(), None)
        .await
        .unwrap();
    let actions: Vec<&str> = log.items.iter().map(|i| i.action.as_str()).collect();
    for want in ["message.delete", "report.update", "channel.update"] {
        assert!(actions.contains(&want), "{want} in {actions:?}");
    }
}

/// The Roles tab through the backend trait: an owner makes, edits, orders, assigns and deletes
/// roles, and a manager below the owner runs into the hierarchy.
#[tokio::test(flavor = "multi_thread")]
async fn roles_are_made_edited_ordered_assigned_and_deleted_through_the_backend() {
    use crate::backend::{ProfileScope, RolePatch};
    const SEND: u64 = 1 << 1;
    const MANAGE_MESSAGES: u64 = 1 << 7;
    const MANAGE_ROLES: u64 = 1 << 9;
    const BAN: u64 = 1 << 13;
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, _) = world.desktop("alice").await;
    let (mut bob, bob_fid) = world.desktop("bob").await;
    alice.sign_in().await;
    bob.sign_in().await;
    let club = alice.backend.create_community("Club".into()).await.unwrap();
    let link = alice
        .backend
        .create_invite(club.id.clone())
        .await
        .unwrap()
        .code;
    bob.backend.accept_invite(link).await.unwrap();
    let bob_user = UserId::new(&bob_fid);
    let patch = |name: &str, permissions: u64| RolePatch {
        name: name.into(),
        color: Some([255, 128, 0]),
        permissions,
        hoist: true,
        mentionable: true,
    };

    // The owner starts with @everyone and sees all of it.
    let set = alice.backend.roles(club.id.clone()).await.unwrap();
    assert!(set.owner && set.roles.len() == 1 && set.is_everyone(&set.roles[0]));
    assert!(
        alice
            .backend
            .community_detail(club.id.clone())
            .await
            .unwrap()
            .perms
            .manage_roles
    );
    assert!(
        !bob.backend
            .community_detail(club.id.clone())
            .await
            .unwrap()
            .perms
            .manage_roles
    );

    // Make two roles; the newer one sits at the bottom.
    let helpers = alice
        .backend
        .create_role(club.id.clone(), "Helpers".into())
        .await
        .unwrap();
    alice
        .backend
        .create_role(club.id.clone(), "Mods".into())
        .await
        .unwrap();
    alice
        .backend
        .save_role(
            club.id.clone(),
            helpers.clone(),
            patch("Helpers", SEND | MANAGE_MESSAGES),
        )
        .await
        .unwrap();
    let set = alice.backend.roles(club.id.clone()).await.unwrap();
    let names: Vec<&str> = set.roles.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["Helpers", "Mods", "@everyone"], "{names:?}");
    let h = set.get(&helpers).unwrap();
    assert_eq!(h.permissions, SEND | MANAGE_MESSAGES);
    assert_eq!(
        (h.color, h.hoist, h.mentionable),
        (Some([255, 128, 0]), true, true)
    );
    // @everyone's name stays, its permissions can change.
    let everyone = RoleId::new(club.id.0.clone());
    alice
        .backend
        .save_role(club.id.clone(), everyone.clone(), patch("@everyone", SEND))
        .await
        .unwrap();
    assert_eq!(
        alice
            .backend
            .roles(club.id.clone())
            .await
            .unwrap()
            .get(&everyone)
            .unwrap()
            .permissions,
        SEND
    );

    // Reorder with the positions the UI computes.
    let moved = set.moved(&helpers, false).unwrap();
    alice
        .backend
        .move_roles(club.id.clone(), moved)
        .await
        .unwrap();
    let after = alice.backend.roles(club.id.clone()).await.unwrap();
    let names: Vec<&str> = after.roles.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["Mods", "Helpers", "@everyone"], "{names:?}");

    // Assign roles to Bob and see them on the profile and in the member list.
    alice
        .backend
        .set_member_roles(club.id.clone(), bob_user.clone(), vec![helpers.clone()])
        .await
        .unwrap();
    let view = alice
        .backend
        .profile_of(
            bob_user.clone(),
            ProfileScope {
                community: Some(club.id.clone()),
                dm: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        view.roles.iter().map(|r| r.id.clone()).collect::<Vec<_>>(),
        std::slice::from_ref(&helpers)
    );
    let detail = alice
        .backend
        .community_detail(club.id.clone())
        .await
        .unwrap();
    assert_eq!(
        detail
            .members
            .iter()
            .find(|m| m.user == bob_user)
            .unwrap()
            .roles,
        std::slice::from_ref(&helpers)
    );

    // A manager below the owner: Bob gets MANAGE_ROLES through a role that sits above Helpers.
    let boss = alice
        .backend
        .create_role(club.id.clone(), "Boss".into())
        .await
        .unwrap();
    alice
        .backend
        .save_role(
            club.id.clone(),
            boss.clone(),
            patch("Boss", SEND | MANAGE_ROLES),
        )
        .await
        .unwrap();
    let top = alice.backend.roles(club.id.clone()).await.unwrap();
    // Boss is at the bottom; move it above Helpers and Mods by trading with each.
    let mut set = top;
    for _ in 0..2 {
        let step = set.moved(&boss, true).unwrap();
        alice
            .backend
            .move_roles(club.id.clone(), step)
            .await
            .unwrap();
        set = alice.backend.roles(club.id.clone()).await.unwrap();
    }
    assert_eq!(set.roles[0].id, boss);
    alice
        .backend
        .set_member_roles(
            club.id.clone(),
            bob_user.clone(),
            vec![boss.clone(), helpers.clone()],
        )
        .await
        .unwrap();
    let bset = bob.backend.roles(club.id.clone()).await.unwrap();
    assert!(!bset.owner && bset.position == set.get(&boss).unwrap().position);
    assert!(bset.can_edit(bset.get(&helpers).unwrap()));
    assert!(
        !bset.can_edit(bset.get(&boss).unwrap()),
        "their own highest role"
    );
    assert!(!bset.can_grant(BAN));
    // The host refuses what the UI greys out: the manager's own role, and permissions they lack.
    assert!(
        bob.backend
            .save_role(club.id.clone(), boss.clone(), patch("Boss", SEND))
            .await
            .is_err()
    );
    assert!(
        bob.backend
            .save_role(
                club.id.clone(),
                helpers.clone(),
                patch("Helpers", SEND | BAN)
            )
            .await
            .is_err()
    );
    // Within the rules it works: a role below Bob's, given to Alice's... no one but Bob.
    let low = bob
        .backend
        .create_role(club.id.clone(), "Low".into())
        .await
        .unwrap();
    bob.backend.delete_role(club.id.clone(), low).await.unwrap();

    // Delete: the owner removes Helpers; Bob loses it.
    alice
        .backend
        .delete_role(club.id.clone(), helpers.clone())
        .await
        .unwrap();
    let detail = alice
        .backend
        .community_detail(club.id.clone())
        .await
        .unwrap();
    assert!(!detail.roles.iter().any(|r| r.id == helpers));
    assert_eq!(
        detail
            .members
            .iter()
            .find(|m| m.user == bob_user)
            .unwrap()
            .roles,
        std::slice::from_ref(&boss)
    );
    assert!(
        alice
            .backend
            .delete_role(club.id.clone(), everyone)
            .await
            .is_err()
    );
}

/// A role mention sent through the backend: the host counts it for members of a mentionable
/// role, and the sender's permission decides what the UI offers.
#[tokio::test(flavor = "multi_thread")]
async fn a_role_mention_is_counted_for_its_members_and_offered_by_permission() {
    use crate::backend::RolePatch;
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, _) = world.desktop("alice").await;
    let (mut bob, bob_fid) = world.desktop("bob").await;
    alice.sign_in().await;
    bob.sign_in().await;
    let club = alice.backend.create_community("Club".into()).await.unwrap();
    let detail = alice
        .backend
        .community_detail(club.id.clone())
        .await
        .unwrap();
    let channel = general(&detail);
    let link = alice
        .backend
        .create_invite(club.id.clone())
        .await
        .unwrap()
        .code;
    bob.backend.accept_invite(link).await.unwrap();
    let crew = alice
        .backend
        .create_role(club.id.clone(), "Crew".into())
        .await
        .unwrap();
    alice
        .backend
        .save_role(
            club.id.clone(),
            crew.clone(),
            RolePatch {
                name: "Crew".into(),
                color: Some([255, 128, 0]),
                permissions: 1 << 1,
                hoist: false,
                mentionable: true,
            },
        )
        .await
        .unwrap();
    alice
        .backend
        .set_member_roles(club.id.clone(), UserId::new(&bob_fid), vec![crew.clone()])
        .await
        .unwrap();
    // The role arrives as mentionable; the owner may mention everyone, the member may not.
    let detail = alice
        .backend
        .community_detail(club.id.clone())
        .await
        .unwrap();
    let role = detail.roles.iter().find(|r| r.id == crew).unwrap();
    assert!(role.mentionable);
    assert!(detail.perms.mention_everyone);
    assert!(
        !bob.backend
            .community_detail(club.id.clone())
            .await
            .unwrap()
            .perms
            .mention_everyone
    );

    let text = format!("hello <@&{}>", crew.0);
    alice
        .backend
        .send_message(OutgoingMessage {
            roles: vec![crew.clone()],
            content: text.clone(),
            ..outgoing(&channel, &text, 1)
        })
        .await
        .unwrap();
    let got = bob.expect_message(&text).await;
    assert_eq!(got.content, text);
    let states = bob
        .backend
        .live()
        .unwrap()
        .client
        .list_read_states()
        .await
        .unwrap();
    let state = states
        .iter()
        .find(|s| s.channel_id == channel.0)
        .expect("a read state");
    assert_eq!(state.mention_count, 1, "the host counted the role hint");
}

/// Custom emoji, stickers and pins through the backend trait: the owner makes them, a member
/// sees them in the community detail, uses them and cannot change them.
#[tokio::test(flavor = "multi_thread")]
async fn emoji_stickers_and_pins_work_through_the_backend() {
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, _) = world.desktop("alice").await;
    let (mut bob, _) = world.desktop("bob").await;
    alice.sign_in().await;
    bob.sign_in().await;
    let club = alice.backend.create_community("Club".into()).await.unwrap();
    let channel = general(
        &alice
            .backend
            .community_detail(club.id.clone())
            .await
            .unwrap(),
    );
    let link = alice
        .backend
        .create_invite(club.id.clone())
        .await
        .unwrap()
        .code;
    bob.backend.accept_invite(link).await.unwrap();

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("party.png");
    let img = image::RgbaImage::from_pixel(32, 32, image::Rgba([200, 20, 20, 255]));
    img.save(&path).unwrap();

    let a = alice
        .backend
        .community_detail(club.id.clone())
        .await
        .unwrap();
    assert!(a.perms.manage_expressions && a.perms.pin_messages);
    let b = bob.backend.community_detail(club.id.clone()).await.unwrap();
    assert!(!b.perms.manage_expressions && !b.perms.pin_messages);
    assert!(
        bob.backend
            .create_emoji(club.id.clone(), "mine".into(), path.clone())
            .await
            .is_err()
    );

    let emoji = alice
        .backend
        .create_emoji(club.id.clone(), "party".into(), path.clone())
        .await
        .unwrap();
    let sticker = alice
        .backend
        .create_sticker(club.id.clone(), "hello".into(), "Hi there".into(), path)
        .await
        .unwrap();
    let seen = bob.backend.community_detail(club.id.clone()).await.unwrap();
    assert_eq!(seen.expressions.emoji, vec![emoji.clone()]);
    assert_eq!(seen.expressions.stickers, vec![sticker.clone()]);
    let picture = bob
        .backend
        .load_image(Some(club.id.clone()), emoji.id.clone())
        .await
        .unwrap();
    assert!(!picture.is_empty());

    // Text, reaction and sticker.
    let text = format!("hi {}", emoji.token());
    let sent = alice
        .backend
        .send_message(outgoing(&channel, &text, 1))
        .await
        .unwrap();
    bob.backend
        .set_reaction(channel.clone(), sent.id.clone(), emoji.token(), None, true)
        .await
        .unwrap();
    let st = alice
        .backend
        .send_sticker(
            channel.clone(),
            MessageId::new("local-2"),
            sticker.id.clone(),
        )
        .await
        .unwrap();
    assert_eq!(st.sticker.as_deref(), Some(sticker.id.as_str()));

    // Pins: the owner pins, the member sees it and cannot pin.
    alice
        .backend
        .set_pinned(channel.clone(), sent.id.clone(), true)
        .await
        .unwrap();
    let pins = bob.backend.pins(channel.clone()).await.unwrap();
    assert_eq!(pins.len(), 1);
    assert_eq!(pins[0].message.content, text);
    assert!(
        bob.backend
            .set_pinned(channel.clone(), st.id.clone(), true)
            .await
            .is_err()
    );
    alice
        .backend
        .set_pinned(channel.clone(), sent.id.clone(), false)
        .await
        .unwrap();
    assert!(bob.backend.pins(channel).await.unwrap().is_empty());

    alice
        .backend
        .delete_emoji(club.id.clone(), emoji.id.clone())
        .await
        .unwrap();
    assert!(
        alice
            .backend
            .community_detail(club.id.clone())
            .await
            .unwrap()
            .expressions
            .emoji
            .is_empty()
    );
}

/// The one message `id` of a conversation as the server lists it.
async fn listed(d: &Desktop, channel: &ChannelId, id: &MessageId) -> Message {
    let page = d
        .backend
        .load_messages(channel.clone(), None, 50)
        .await
        .unwrap();
    let found = page.messages.into_iter().find(|m| &m.id == id);
    found.expect("the message is listed")
}

/// The next reaction change of `who` on `id`: its tag and pictures.
async fn reacted(
    d: &mut Desktop,
    id: &MessageId,
    who: &str,
    on: bool,
) -> (String, Vec<crate::backend::Picture>) {
    let (id, who) = (id.clone(), UserId::new(who));
    d.expect("a reaction change", move |e| match e {
        Event::Reaction {
            id: at,
            tag,
            pictures,
            user,
            added,
            ..
        } if *at == id && *user == who && *added == on => {
            Some((tag.clone().expect("a tag"), pictures.clone()))
        }
        _ => None,
    })
    .await
}

/// Alice uses the emoji of a community Bob is not in, in a channel and a DM they share: Bob sees
/// the pictures from what was sent along, joins the reaction and takes it back.
#[tokio::test(flavor = "multi_thread")]
async fn an_emoji_of_another_community_is_seen_by_who_is_not_in_it() {
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, alice_fid) = world.desktop("alice").await;
    let (mut bob, bob_fid) = world.desktop("bob").await;
    let a_me = alice.sign_in().await;
    let b_me = bob.sign_in().await;
    let den = alice.backend.create_community("Den".into()).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ferris.png");
    image::RgbaImage::from_pixel(32, 24, image::Rgba([200, 90, 20, 255]))
        .save(&path)
        .unwrap();
    let emoji = alice
        .backend
        .create_emoji(den.id.clone(), "ferris".into(), path)
        .await
        .unwrap();

    // A channel and a DM both are in.
    let club = alice.backend.create_community("Club".into()).await.unwrap();
    let detail = alice.backend.community_detail(club.id.clone()).await;
    let channel = general(&detail.unwrap());
    let link = alice.backend.create_invite(club.id).await.unwrap().code;
    bob.backend.accept_invite(link).await.unwrap();
    let dm = alice
        .backend
        .send_first_message(UserId::new(&bob_fid), "psst".into(), None)
        .await
        .unwrap();
    let request = loop {
        if let Some(r) = bob.backend.list_dm_requests().await.unwrap().pop() {
            break r;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    bob.backend.accept_dm_request(request.id).await.unwrap();

    for (n, at) in [(1, channel), (2, dm.id)] {
        let groups = alice.backend.usable_emoji(at.clone()).await.unwrap();
        let group = groups.iter().find(|g| g.community == den.id).unwrap();
        assert!(!group.own && group.sendable, "{group:?}");
        assert_eq!(group.emoji, std::slice::from_ref(&emoji));
        // Bob has none to offer.
        assert!(
            bob.backend
                .usable_emoji(at.clone())
                .await
                .unwrap()
                .is_empty()
        );

        // The message brings its picture, to the writer as well.
        let text = format!("look {n} {}", emoji.token());
        let sent = alice.backend.send_message(outgoing(&at, &text, n)).await;
        let sent = sent.unwrap();
        assert!(sent.dropped_pictures.is_empty());
        let got = bob.expect_message(&text).await;
        for m in [&sent, &got] {
            assert_eq!(m.emoji_pictures.len(), 1);
            assert_eq!(m.emoji_pictures[0].id, emoji.id);
        }
        let pictures = crate::expressions::pictures_of(&got, &emoji.id);
        let bytes = bob
            .backend
            .emoji_image(at.clone(), emoji.id.clone(), pictures)
            .await
            .unwrap();
        let drawn = crate::images::decode_picture(&bytes).unwrap();
        assert_eq!((drawn[0].width, drawn[0].height), (32, 24));
        assert_eq!(drawn[0].rgba[..4], [200, 90, 20, 255]);

        // So does the reaction.
        let (id, token) = (sent.id.clone(), emoji.token());
        let dropped = alice
            .backend
            .set_reaction(at.clone(), id.clone(), token.clone(), None, true)
            .await
            .unwrap();
        assert!(dropped.is_empty());
        let (tag, pictures) = reacted(&mut bob, &id, &alice_fid, true).await;
        assert_eq!(pictures.len(), 1);
        let bytes = bob
            .backend
            .emoji_image(at.clone(), emoji.id.clone(), pictures)
            .await
            .unwrap();
        assert!(crate::images::decode_picture(&bytes).is_ok());

        // Bob presses what he sees, then takes it back.
        for (on, count) in [(true, 2), (false, 1)] {
            bob.backend
                .set_reaction(at.clone(), id.clone(), token.clone(), Some(tag.clone()), on)
                .await
                .unwrap();
            assert_eq!(reacted(&mut alice, &id, &bob_fid, on).await.0, tag);
            for (d, me, in_it) in [(&alice, &a_me, true), (&bob, &b_me, on)] {
                let m = listed(d, &at, &id).await;
                let [r] = &m.reactions[..] else {
                    panic!("one reaction, not {:?}", m.reactions);
                };
                assert_eq!(r.tag.as_deref(), Some(tag.as_str()));
                assert_eq!(r.users.len(), count);
                assert_eq!(r.users.contains(&me.id), in_it);
                assert!(!r.pictures.is_empty());
            }
            let who = bob
                .backend
                .reaction_users(at.clone(), id.clone(), tag.clone())
                .await
                .unwrap();
            assert_eq!(who.len(), count);
        }
        // Alice takes hers back without its tag: none is left.
        alice
            .backend
            .set_reaction(at.clone(), id.clone(), token, None, false)
            .await
            .unwrap();
        assert_eq!(reacted(&mut bob, &id, &alice_fid, false).await.0, tag);
        assert!(listed(&bob, &at, &id).await.reactions.is_empty());
    }
}

/// A community is renamed (another member sees it) and deleted (it goes for both).
#[tokio::test(flavor = "multi_thread")]
async fn a_community_is_renamed_and_deleted_through_the_backend() {
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, _) = world.desktop("alice").await;
    let (mut bob, _) = world.desktop("bob").await;
    alice.sign_in().await;
    bob.sign_in().await;
    let club = alice.backend.create_community("Club".into()).await.unwrap();
    let link = alice
        .backend
        .create_invite(club.id.clone())
        .await
        .unwrap()
        .code;
    bob.backend.accept_invite(link).await.unwrap();
    let mine = alice
        .backend
        .community_detail(club.id.clone())
        .await
        .unwrap();
    assert!(mine.perms.owner && mine.perms.manage_community);
    let theirs = bob.backend.community_detail(club.id.clone()).await.unwrap();
    assert!(!theirs.perms.owner && !theirs.perms.manage_community);
    // Only the owner may delete.
    assert!(bob.backend.delete_community(club.id.clone()).await.is_err());

    alice
        .backend
        .update_community(club.id.clone(), "Society".into(), "Chess night".into())
        .await
        .unwrap();
    let id = club.id.clone();
    bob.expect("rename seen", move |e| {
        matches!(e, Event::CommunityChanged(c) if *c == id).then_some(())
    })
    .await;
    let seen = bob.backend.community_detail(club.id.clone()).await.unwrap();
    assert_eq!(seen.community.name, "Society");
    assert_eq!(seen.community.description, "Chess night");

    alice
        .backend
        .delete_community(club.id.clone())
        .await
        .unwrap();
    let id = club.id.clone();
    let name = bob
        .expect("delete seen", move |e| match e {
            Event::CommunityDeleted { community, name } if *community == id => Some(name.clone()),
            _ => None,
        })
        .await;
    assert_eq!(name, "Society");
    assert!(
        !bob.backend
            .list_communities()
            .await
            .unwrap()
            .iter()
            .any(|c| c.id == club.id)
    );
}

/// Channel management through the backend trait: categories are made, channels moved between
/// them and reordered, renamed and deleted; another member is told each time.
#[tokio::test(flavor = "multi_thread")]
async fn channels_and_categories_are_made_moved_renamed_and_deleted_through_the_backend() {
    use crate::chanlayout::{Step, layout, move_category, move_channel_to};
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, _) = world.desktop("alice").await;
    let (mut bob, _) = world.desktop("bob").await;
    alice.sign_in().await;
    bob.sign_in().await;
    let club = alice.backend.create_community("Club".into()).await.unwrap();
    let link = alice
        .backend
        .create_invite(club.id.clone())
        .await
        .unwrap()
        .code;
    bob.backend.accept_invite(link).await.unwrap();
    let names = |d: &CommunityDetail| -> Vec<(String, Vec<String>)> {
        d.categories
            .iter()
            .map(|c| {
                (
                    c.name.clone(),
                    c.channels.iter().map(|x| x.name.clone()).collect(),
                )
            })
            .collect()
    };
    let changed = |club: CommunityId| {
        move |e: &Event| matches!(e, Event::CommunityChanged(c) if *c == club).then_some(())
    };

    // A category and a channel in it.
    let voice = alice
        .backend
        .create_category(club.id.clone(), "Fun".into())
        .await
        .unwrap();
    assert_eq!(voice.name, "Fun");
    alice
        .backend
        .create_channel(
            club.id.clone(),
            Some(voice.id.clone()),
            "memes".into(),
            String::new(),
        )
        .await
        .unwrap();
    bob.expect("category seen", changed(club.id.clone())).await;
    let detail = alice
        .backend
        .community_detail(club.id.clone())
        .await
        .unwrap();
    assert_eq!(
        names(&detail).last().unwrap(),
        &("Fun".into(), vec!["memes".into()])
    );

    // Move "general" into "Fun" (after "memes"), then the new category to the top.
    let g = general(&detail);
    let moved = move_channel_to(&detail.categories, &g, &voice.id).unwrap();
    let moved = move_category(&moved, &voice.id, Step::Up).unwrap();
    alice
        .backend
        .set_channel_layout(club.id.clone(), layout(&moved))
        .await
        .unwrap();
    bob.expect("layout seen", changed(club.id.clone())).await;
    let seen = bob.backend.community_detail(club.id.clone()).await.unwrap();
    let fun = seen.categories.iter().find(|c| c.name == "Fun").unwrap();
    assert_eq!(
        fun.channels
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["memes", "general"]
    );

    // Rename the channel and the category.
    alice
        .backend
        .rename_channel(g.0.clone(), "lobby".into())
        .await
        .unwrap();
    alice
        .backend
        .rename_channel(voice.id.0.clone(), "Games".into())
        .await
        .unwrap();
    let detail = alice
        .backend
        .community_detail(club.id.clone())
        .await
        .unwrap();
    let games = detail.categories.iter().find(|c| c.id == voice.id).unwrap();
    assert_eq!(games.name, "Games");
    assert!(games.channels.iter().any(|c| c.name == "lobby"));

    // Deleting a category frees its channels; deleting a channel removes it.
    alice
        .backend
        .delete_channel(voice.id.0.clone())
        .await
        .unwrap();
    let detail = alice
        .backend
        .community_detail(club.id.clone())
        .await
        .unwrap();
    assert!(detail.categories.iter().all(|c| c.id != voice.id));
    let loose = detail
        .categories
        .iter()
        .find(|c| c.id.0 == crate::backend::NO_CATEGORY)
        .expect("channels without a category");
    assert_eq!(loose.channels.len(), 2);
    alice.backend.delete_channel(g.0.clone()).await.unwrap();
    bob.expect("delete seen", changed(club.id.clone())).await;
    let seen = bob.backend.community_detail(club.id.clone()).await.unwrap();
    assert!(
        seen.categories
            .iter()
            .flat_map(|c| &c.channels)
            .all(|c| c.id != g)
    );
}

/// A private channel (`@everyone` denied `VIEW_CHANNEL`, one role let in) is hidden from a member
/// without the role and shown with it. The host also moves the member in and out of the
/// channel's MLS group when this changes, so a channel never encrypts to someone who cannot see it.
#[tokio::test(flavor = "multi_thread")]
async fn a_private_channel_is_hidden_from_members_without_the_role_and_shown_with_it() {
    use crate::chanperms::{Kind, Overwrite, Patch};
    const VIEW: u64 = 1;
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, _) = world.desktop("alice").await;
    let (mut bob, bob_fid) = world.desktop("bob").await;
    alice.sign_in().await;
    bob.sign_in().await;
    let club = alice.backend.create_community("Club".into()).await.unwrap();
    let link = alice
        .backend
        .create_invite(club.id.clone())
        .await
        .unwrap()
        .code;
    bob.backend.accept_invite(link).await.unwrap();
    let insiders = alice
        .backend
        .create_role(club.id.clone(), "Insiders".into())
        .await
        .unwrap();
    let secret = alice
        .backend
        .create_channel(club.id.clone(), None, "secret".into(), String::new())
        .await
        .unwrap();
    let sees = |d: &CommunityDetail| {
        d.categories
            .iter()
            .flat_map(|c| &c.channels)
            .any(|c| c.id == secret.id)
    };
    let private = |d: &CommunityDetail| {
        d.categories
            .iter()
            .flat_map(|c| &c.channels)
            .find(|c| c.id == secret.id)
            .is_some_and(|c| c.private)
    };
    assert!(sees(
        &bob.backend.community_detail(club.id.clone()).await.unwrap()
    ));

    // Private, with the role let in.
    let perms = alice
        .backend
        .channel_perms(club.id.clone(), secret.id.0.clone())
        .await
        .unwrap();
    // New channels sit in the default category and are synced with it.
    assert!(perms.overwrites.is_empty() && perms.has_parent && perms.inherit);
    let ow = |kind, id: &str, allow, deny| Overwrite {
        kind,
        id: id.into(),
        allow,
        deny,
    };
    let list = vec![
        ow(Kind::Role, &club.id.0, 0, VIEW),
        ow(Kind::Role, &insiders.0, VIEW, 0),
    ];
    alice
        .backend
        .set_channel_perms(
            secret.id.0.clone(),
            Patch {
                overwrites: Some(list.clone()),
                inherit: Some(false),
            },
        )
        .await
        .unwrap();
    let back = alice
        .backend
        .channel_perms(club.id.clone(), secret.id.0.clone())
        .await
        .unwrap();
    assert!(!back.inherit);
    assert_eq!(back.overwrites.len(), 2);
    assert!(back.overwrites.contains(&list[0]) && back.overwrites.contains(&list[1]));
    let owner = alice
        .backend
        .community_detail(club.id.clone())
        .await
        .unwrap();
    assert!(sees(&owner) && private(&owner), "the owner sees the lock");
    assert!(!sees(
        &bob.backend.community_detail(club.id.clone()).await.unwrap()
    ));

    // With the role he sees it, without it he does not.
    let bob_user = UserId::new(&bob_fid);
    alice
        .backend
        .set_member_roles(club.id.clone(), bob_user.clone(), vec![insiders.clone()])
        .await
        .unwrap();
    assert!(sees(
        &bob.backend.community_detail(club.id.clone()).await.unwrap()
    ));
    alice
        .backend
        .set_member_roles(club.id.clone(), bob_user, vec![])
        .await
        .unwrap();
    assert!(!sees(
        &bob.backend.community_detail(club.id.clone()).await.unwrap()
    ));

    // Public again.
    alice
        .backend
        .set_channel_perms(
            secret.id.0.clone(),
            Patch {
                overwrites: Some(vec![]),
                inherit: None,
            },
        )
        .await
        .unwrap();
    let public = bob.backend.community_detail(club.id.clone()).await.unwrap();
    assert!(sees(&public) && !private(&public));
}

/// The page around a message comes from the server's `around` query, with the flags for older
/// and newer history; a message that does not exist is not in its page.
#[tokio::test(flavor = "multi_thread")]
async fn messages_around_lists_the_page_around_a_message() {
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, _) = world.desktop("alice").await;
    alice.sign_in().await;
    let club = alice.backend.create_community("Club".into()).await.unwrap();
    let channel = general(
        &alice
            .backend
            .community_detail(club.id.clone())
            .await
            .unwrap(),
    );
    let mut ids = Vec::new();
    for n in 0..5 {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let sent = alice
            .backend
            .send_message(outgoing(&channel, &format!("line {n}"), n))
            .await
            .unwrap();
        ids.push(sent.id);
    }
    let page = alice
        .backend
        .messages_around(channel.clone(), ids[1].clone(), 4)
        .await
        .unwrap();
    assert!(page.messages.iter().any(|m| m.id == ids[1]));
    assert!(page.messages.len() <= 4, "{}", page.messages.len());
    assert!(page.has_newer, "newer messages exist");
    let page = alice
        .backend
        .messages_around(channel.clone(), ids[4].clone(), 4)
        .await
        .unwrap();
    assert!(!page.has_newer);
    assert!(page.has_older);
    let gone = alice
        .backend
        .messages_around(channel.clone(), MessageId::new("nope"), 4)
        .await;
    assert!(gone.is_err() || gone.unwrap().messages.iter().all(|m| m.id.0 != "nope"));
}

/// Threads, forum posts and announcement channels through the backend trait (§2.18): a thread
/// started from a message, a message in it that stays out of the channel's timeline, a forum
/// post, and the permissions the community detail reports.
#[tokio::test(flavor = "multi_thread")]
async fn threads_and_forum_posts_work_through_the_backend() {
    use crate::backend::{ChannelKind, ThreadEdit};
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, _) = world.desktop("alice").await;
    let (mut bob, bob_fid) = world.desktop("bob").await;
    alice.sign_in().await;
    bob.sign_in().await;
    let club = alice.backend.create_community("Club".into()).await.unwrap();
    let channel = general(
        &alice
            .backend
            .community_detail(club.id.clone())
            .await
            .unwrap(),
    );
    let link = alice
        .backend
        .create_invite(club.id.clone())
        .await
        .unwrap()
        .code;
    bob.backend.accept_invite(link).await.unwrap();

    let a = alice
        .backend
        .community_detail(club.id.clone())
        .await
        .unwrap();
    assert!(a.perms.create_threads && a.perms.manage_threads && a.perms.post_announcements);
    let b = bob.backend.community_detail(club.id.clone()).await.unwrap();
    assert!(!b.perms.post_announcements, "not in the defaults");

    // A thread from a message.
    let origin = alice
        .backend
        .send_message(outgoing(&channel, "Let's plan the release", 1))
        .await
        .unwrap();
    let thread = alice
        .backend
        .start_thread(channel.clone(), origin.id.clone(), "Release".into())
        .await
        .unwrap();
    assert_eq!(thread.origin, Some(origin.id.clone()));
    let reply = alice
        .backend
        .send_thread_message(thread.id.clone(), outgoing(&channel, "Thursday?", 1))
        .await
        .unwrap();
    assert_eq!(reply.thread, Some(thread.id.clone()));
    // Bob has just joined: his device gets the keys a moment later.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let page = loop {
        let page = bob
            .backend
            .thread_messages(channel.clone(), thread.id.clone(), None)
            .await
            .unwrap();
        assert_eq!(page.messages.len(), 1);
        if page.messages[0].content == "Thursday?" || std::time::Instant::now() > deadline {
            break page;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(page.messages[0].content, "Thursday?");
    // The channel's own history has only the origin message.
    let main = bob
        .backend
        .load_messages(channel.clone(), None, 50)
        .await
        .unwrap();
    assert!(main.messages.iter().all(|m| m.thread.is_none()));
    assert_eq!(main.messages.len(), 1);
    let listed = bob.backend.threads(channel.clone(), None).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].message_count, 1);

    // A file sent into the thread is downloaded and decrypted by another member.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("plan.txt");
    std::fs::write(&path, "thread file").unwrap();
    let file = alice
        .backend
        .upload_attachment(path, Limits::default())
        .await
        .unwrap();
    let with_file = alice
        .backend
        .send_thread_message(
            thread.id.clone(),
            OutgoingMessage {
                attachments: vec![file],
                ..outgoing(&channel, "see file", 2)
            },
        )
        .await
        .unwrap();
    assert_eq!(with_file.attachments[0].name, "plan.txt");
    let page = bob
        .backend
        .thread_messages(channel.clone(), thread.id.clone(), None)
        .await
        .unwrap();
    let got = page
        .messages
        .iter()
        .find(|m| m.content == "see file")
        .expect("the message with the file");
    let bytes = bob
        .backend
        .download_attachment(got.attachments[0].clone())
        .await
        .unwrap();
    assert_eq!(bytes, b"thread file");

    // A mention in the thread carries its hint: the member's mention count there rises.
    alice
        .backend
        .send_thread_message(
            thread.id.clone(),
            OutgoingMessage {
                mentions: vec![UserId::new(&bob_fid)],
                ..outgoing(&channel, &format!("<@{bob_fid}> ping"), 4)
            },
        )
        .await
        .unwrap();
    let listed = bob.backend.threads(channel.clone(), None).await.unwrap();
    assert_eq!(
        listed[0].mention_count, 1,
        "the host counted the thread mention"
    );

    // Archive and lock.
    let locked = alice
        .backend
        .update_thread(
            channel.clone(),
            thread.id.clone(),
            ThreadEdit {
                locked: Some(true),
                archived: Some(true),
                ..ThreadEdit::default()
            },
        )
        .await
        .unwrap();
    assert!(locked.locked && locked.archived);
    assert!(
        bob.backend
            .send_thread_message(thread.id.clone(), outgoing(&channel, "late", 3))
            .await
            .is_err(),
        "a locked thread takes no messages from members"
    );

    // A forum and a post in it.
    let forum = alice
        .backend
        .create_channel_kind(
            club.id.clone(),
            None,
            "ideas".into(),
            String::new(),
            ChannelKind::Forum,
        )
        .await
        .unwrap();
    assert_eq!(forum.kind, ChannelKind::Forum);
    let post = alice
        .backend
        .create_forum_post(
            forum.id.clone(),
            crate::state::local_id(),
            "A first idea".into(),
            "Details".into(),
        )
        .await
        .unwrap();
    assert_eq!(post.origin, None);
    let posts = alice.backend.threads(forum.id.clone(), None).await.unwrap();
    assert_eq!(posts.len(), 1);
    let seen = alice
        .backend
        .community_detail(club.id.clone())
        .await
        .unwrap();
    let kinds: Vec<ChannelKind> = seen
        .categories
        .iter()
        .flat_map(|c| c.channels.iter().map(|ch| ch.kind))
        .collect();
    assert!(kinds.contains(&ChannelKind::Forum));

    // Deleting removes it.
    alice
        .backend
        .delete_thread(channel.clone(), thread.id.clone())
        .await
        .unwrap();
    assert!(
        alice
            .backend
            .threads(channel, None)
            .await
            .unwrap()
            .is_empty()
    );
}

/// Webhooks through the backend trait: an owner makes one (the link shows once), her list follows
/// the events, a post to the link reaches a member's state as a labelled webhook message, and a
/// member without `MANAGE_WEBHOOKS` can neither make one nor see the list.
#[tokio::test(flavor = "multi_thread")]
async fn a_webhook_post_reaches_the_desktop_state_as_a_labelled_message() {
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, _) = world.desktop("alice").await;
    let (mut bob, _) = world.desktop("bob").await;
    let a_me = alice.sign_in().await;
    let b_me = bob.sign_in().await;
    let club = alice.backend.create_community("Club".into()).await.unwrap();
    let detail = alice
        .backend
        .community_detail(club.id.clone())
        .await
        .unwrap();
    assert!(detail.perms.manage_webhooks);
    let channel = general(&detail);
    let link = alice
        .backend
        .create_invite(club.id.clone())
        .await
        .unwrap()
        .code;
    bob.backend.accept_invite(link).await.unwrap();
    alice.backend.focus(Some(club.id.clone()));
    bob.backend.focus(Some(club.id.clone()));

    let mut alice_chat = Chat::new(a_me);
    alice_chat.set_communities(alice.backend.list_communities().await.unwrap());
    alice_chat.set_detail(detail);
    let mut bob_chat = Chat::new(b_me);
    bob_chat.set_communities(bob.backend.list_communities().await.unwrap());
    let seen = bob.backend.community_detail(club.id.clone()).await.unwrap();
    assert!(!seen.perms.manage_webhooks);
    assert!(seen.integrations.webhooks.is_empty());
    bob_chat.set_detail(seen);
    bob_chat.select_channel(&club.id, &channel);
    assert!(
        bob.backend
            .create_webhook(club.id.clone(), channel.clone(), "Nope".into(), None)
            .await
            .is_err()
    );

    let made = alice
        .backend
        .create_webhook(club.id.clone(), channel.clone(), "CI".into(), None)
        .await
        .unwrap();
    assert!(made.url.contains(&made.webhook.id));
    let mut alice_events = alice.events.take().unwrap();
    follow(
        &mut alice_events,
        &alice.backend,
        &mut alice_chat,
        "the webhook in the list",
        |c| {
            c.detail(&club.id)
                .is_some_and(|d| d.integrations.webhooks.iter().any(|h| h.name == "CI"))
        },
    )
    .await;
    let renamed = alice
        .backend
        .rename_webhook(club.id.clone(), made.webhook.id.clone(), "Builds".into())
        .await
        .unwrap();
    assert_eq!(renamed.name, "Builds");

    // The link is on the host's own address in the test; only its path matters.
    let path = &made.url[made.url.find("/.p2/").expect("a path")..];
    harmony_client::chat::post_webhook(
        &reqwest::Client::new(),
        &format!("{}{path}", world.url),
        &harmony_client::chat::WebhookPost {
            content: "deploy done".into(),
            ..harmony_client::chat::WebhookPost::default()
        },
    )
    .await
    .unwrap();
    let mut bob_events = bob.events.take().unwrap();
    follow(
        &mut bob_events,
        &bob.backend,
        &mut bob_chat,
        "the webhook message",
        |c| {
            c.timeline(&channel)
                .is_some_and(|t| t.messages.iter().any(|m| m.webhook.is_some()))
        },
    )
    .await;
    let m = bob_chat
        .timeline(&channel)
        .unwrap()
        .messages
        .iter()
        .find(|m| m.webhook.is_some())
        .unwrap()
        .clone();
    assert_eq!(m.content, "deploy done");
    assert!(m.author.0.starts_with("webhook:"), "{:?}", m.author);
    assert_eq!(bob_chat.author_name(&m), m.webhook.as_ref().unwrap().name);

    alice
        .backend
        .delete_webhook(club.id.clone(), made.webhook.id.clone())
        .await
        .unwrap();
    follow(
        &mut alice_events,
        &alice.backend,
        &mut alice_chat,
        "the webhook gone",
        |c| {
            c.detail(&club.id)
                .is_some_and(|d| d.integrations.webhooks.is_empty())
        },
    )
    .await;
}

#[tokio::test]
async fn notification_settings_reach_the_users_other_devices() {
    use crate::notif::{Choice, Level, MuteFor, Scope, update_for};
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut phone, fid) = world.desktop("alice").await;
    let mut desk = world.device(&fid, "alice-desk");
    phone.sign_in().await;
    let club = phone.backend.create_community("Club".into()).await.unwrap();
    let one = phone
        .backend
        .create_channel(club.id.clone(), None, "one".into(), String::new())
        .await
        .unwrap();
    desk.sign_in().await;

    let now = crate::backend::now_ms();
    phone
        .backend
        .set_notifications(
            Scope::Channel,
            one.id.0.clone(),
            update_for(Choice::Level(Some(Level::None)), now),
        )
        .await
        .unwrap();
    let ch = desk
        .expect("the channel setting arriving", |e| match e {
            Event::NotificationSettingsUpdated(c) if c.id == one.id.0 => Some(c.clone()),
            _ => None,
        })
        .await;
    assert_eq!(
        (ch.scope, ch.setting.level),
        (Scope::Channel, Some(Level::None))
    );
    phone
        .backend
        .set_notifications(
            Scope::Community,
            club.id.0.clone(),
            update_for(Choice::Mute(MuteFor::Hours(1)), now),
        )
        .await
        .unwrap();
    let g = desk
        .expect("the mute arriving", |e| match e {
            Event::NotificationSettingsUpdated(c) if c.id == club.id.0 => Some(c.clone()),
            _ => None,
        })
        .await;
    assert_eq!(g.scope, Scope::Community);
    assert!(g.setting.muted(now));
    // A device that signs in later loads both.
    let all = desk.backend.load_notification_settings().await.unwrap();
    assert_eq!(all.channel(&one.id.0).level, Some(Level::None));
    assert!(all.community(&club.id.0).muted(now));
}

/// A decoded picture: sender, track, width, height, luma of the darkest and brightest bar.
type Picture = (String, String, u32, u32, f64, f64);

/// One desktop's voice: the media engine over its chat client with fake devices (a tone, a
/// test-pattern camera), and what it decoded.
pub(super) struct VoiceSide {
    audio: Arc<harmony_media::fake::FakeAudio>,
    engine: Arc<std::sync::Mutex<Option<harmony_media::MediaEngine>>>,
    /// Decoded pictures: (sender, track, width, height, luma of the darkest and brightest bar).
    pictures: Arc<std::sync::Mutex<Vec<Picture>>>,
}

impl VoiceSide {
    pub(super) fn new(freq: f64) -> (Self, harmony_media::EngineConfig) {
        use harmony_media::fake::{FakeAudio, FakeVideo};
        let audio = Arc::new(FakeAudio::tone(freq));
        let video = Arc::new(FakeVideo::new(640, 360, 30));
        let mut config = harmony_media::EngineConfig::new(
            audio.clone(),
            video.clone(),
            video,
            harmony_media::codec::native().unwrap(),
        );
        // Pure tones: noise suppression would fade them.
        config.processing = harmony_media::AudioProcessing::off();
        config.bind = "127.0.0.1".parse().unwrap();
        let side = Self {
            audio,
            engine: Arc::default(),
            pictures: Arc::default(),
        };
        (side, config)
    }

    fn factory(
        &self,
        client: &crate::real::Client,
        config: harmony_media::EngineConfig,
    ) -> harmony_client::chat::MediaFactory {
        let engine = self.engine.clone();
        let pictures = self.pictures.clone();
        harmony_media::glue::factory(
            client.clone(),
            config,
            Arc::new(move |_, e| *engine.lock().unwrap() = Some(e)),
            Arc::new(move |e| {
                if let harmony_media::EngineEvent::Video {
                    connection_id,
                    track,
                    frame,
                } = e
                {
                    let (w, h) = (frame.width, frame.height);
                    let dark = frame.mean_luma(w / 64, h / 20, w / 8 - w / 64, h * 3 / 4);
                    let bright = frame.mean_luma(w - w / 8 + w / 64, h / 20, w - w / 64, h * 3 / 4);
                    pictures
                        .lock()
                        .unwrap()
                        .push((connection_id, track, w, h, dark, bright));
                }
            }),
        )
    }

    /// Joins `room`; its MLS group may still be on its way (`GROUP_PENDING`), so retry.
    pub(super) async fn join(
        &self,
        client: &crate::real::Client,
        room: &str,
        config: harmony_media::EngineConfig,
    ) -> harmony_client::chat::JoinInfo {
        for _ in 0..100 {
            let opts = harmony_client::chat::JoinOptions::default();
            match client
                .voice_join(room, opts, self.factory(client, config.clone()))
                .await
            {
                Ok(j) => return j,
                // A room just made on another server: until its event is here, the own server is
                // asked, which does not know it.
                Err(e)
                    if ["GroupPending", "NotFound"]
                        .iter()
                        .any(|c| format!("{e:?}").contains(c)) =>
                {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(e) => panic!("joining the room: {e:?}"),
            }
        }
        panic!("the room's group never came")
    }

    pub(super) fn engine(&self) -> harmony_media::MediaEngine {
        self.engine.lock().unwrap().clone().expect("an engine")
    }

    pub(super) fn hears(&self, freq: f64) -> bool {
        let tail = self.audio.played_tail(9600);
        (harmony_media::frame::tone_frequency(&tail) - freq).abs() < 15.0
    }

    /// A picture of `track` from `from` at `width` or wider: which simulcast layer the SFU sends
    /// without a choice depends on its bandwidth estimate for the receiver (q, h or f).
    pub(super) fn saw_at_least(&self, from: &str, track: &str, width: u32) -> Option<(f64, f64)> {
        self.pictures
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|p| p.0 == from && p.1 == track && p.2 >= width)
            .map(|p| (p.4, p.5))
    }

    /// Every decoded picture of `track` (any sender) so far: width, and the luma of the darkest
    /// and brightest bar.
    pub(super) fn pictures_of(&self, track: &str) -> Vec<(u32, f64, f64)> {
        self.pictures
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.1 == track)
            .map(|p| (p.2, p.4, p.5))
            .collect()
    }

    /// How many pictures of all tracks arrived so far (a mark for `saw_since`).
    pub(super) fn picture_count(&self) -> usize {
        self.pictures.lock().unwrap().len()
    }

    /// A picture of `track` from `from` at exactly `width` that arrived after the first `since`
    /// pictures (see `picture_count`).
    pub(super) fn saw_since(
        &self,
        from: &str,
        track: &str,
        width: u32,
        since: usize,
    ) -> Option<(f64, f64)> {
        self.pictures
            .lock()
            .unwrap()
            .iter()
            .skip(since)
            .find(|p| p.0 == from && p.1 == track && p.2 == width)
            .map(|p| (p.4, p.5))
    }

    pub(super) fn saw(&self, from: &str, track: &str, width: u32) -> Option<(f64, f64)> {
        self.pictures
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|p| p.0 == from && p.1 == track && p.2 == width)
            .map(|p| (p.4, p.5))
    }
}

/// The coturn of `make test-turn` (address, shared secret), if the tests run next to one.
fn test_turn() -> Option<(String, String)> {
    Some((
        std::env::var("HARMONY_TEST_TURN_HOST").ok()?,
        std::env::var("HARMONY_TEST_TURN_SECRET").ok()?,
    ))
}

pub(super) async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(std::time::Instant::now() < end, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_desktop_engines_exchange_audio_and_video_through_the_sfu() {
    let Some(world) = World::with_voice().await else {
        return;
    };
    let ice = harmony_media::IceOptions::default();
    let (a, _) = sfu_call(world, ice.clone(), ice).await;
    let st = a.engine().stats();
    assert!(st.sent_udp > 0, "{st:?}");
}

/// UDP blocked (the engines open no UDP socket): ICE-TCP to the SFU's TCP candidate carries
/// the call.
#[tokio::test(flavor = "multi_thread")]
async fn two_desktop_engines_talk_over_ice_tcp_with_udp_blocked() {
    let Some(world) = World::with_voice().await else {
        return;
    };
    let ice = harmony_media::IceOptions {
        udp: false,
        ..harmony_media::IceOptions::default()
    };
    let (a, b) = sfu_call(world, ice.clone(), ice).await;
    // Under `make test-turn` the join also hands out TURN servers: ICE may check (not use)
    // relayed pairs too.
    for s in [a.engine().stats(), b.engine().stats()] {
        assert!(s.sent_tcp > 10 * s.sent_relayed.max(1), "{s:?}");
        assert_eq!(s.sent_udp, 0, "{s:?}");
    }
}

/// UDP blocked and no host candidates: both reach the SFU only through the TURN relay (over
/// TCP and TLS, the URLs of the join response), with the TURN credentials the host issues.
#[tokio::test(flavor = "multi_thread")]
async fn two_desktop_engines_talk_through_the_turn_relay_only() {
    let Some(ca) = std::env::var("HARMONY_TEST_TURN_CA").ok() else {
        eprintln!("skipped: no TURN server (make test-turn)");
        return;
    };
    let Some(world) = World::with_voice().await else {
        return;
    };
    let pem = std::fs::read_to_string(ca).unwrap();
    let ca = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        pem.lines()
            .filter(|l| !l.starts_with("-----"))
            .collect::<String>(),
    )
    .unwrap();
    let ice = harmony_media::IceOptions {
        udp: false,
        relay_only: true,
        tls_roots: vec![ca],
        ..harmony_media::IceOptions::default()
    };
    let (a, b) = sfu_call(world, ice.clone(), ice).await;
    for s in [a.engine().stats(), b.engine().stats()] {
        assert!(s.relay_allocations >= 1 && s.sent_relayed > 0, "{s:?}");
        assert_eq!((s.sent_udp, s.sent_tcp), (0, 0), "{s:?}");
    }
}

/// The desktop backend's own voice path (what the UI calls): alice joins through `Backend`
/// with fake devices, bob through the raw client. Snapshot, camera tile, self mute, server
/// mute by the owner, and leaving.
#[tokio::test(flavor = "multi_thread")]
async fn the_backend_joins_a_voice_channel_with_fake_devices() {
    use crate::backend::Backend;
    use crate::voice::CallPhase;
    use harmony_client::chat::NewChannel;
    let Some(mut world) = World::with_voice().await else {
        return;
    };
    let (mut alice, _) = world.desktop("alice").await;
    let (mut bob, _) = world.desktop("bob").await;
    alice.sign_in().await;
    bob.sign_in().await;
    let club = alice.backend.create_community("Club".into()).await.unwrap();
    let link = alice
        .backend
        .create_invite(club.id.clone())
        .await
        .unwrap()
        .code;
    bob.backend.accept_invite(link).await.unwrap();
    let (ac, bc) = (
        alice.backend.chat_client().unwrap(),
        bob.backend.chat_client().unwrap(),
    );
    let room = ac
        .create_channel(
            &club.id.0,
            &NewChannel {
                kind: "voice".into(),
                name: "lounge".into(),
                topic: None,
                parent_id: None,
            },
        )
        .await
        .unwrap()
        .id;
    for _ in 0..200 {
        if bc.voice_available(&room).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The community lists the room as a voice channel, apart from the text ones.
    let detail = alice
        .backend
        .community_detail(club.id.clone())
        .await
        .unwrap();
    assert_eq!(
        detail
            .voice
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["lounge"]
    );
    assert!(
        detail.perms.mute_members && detail.perms.move_members,
        "the owner may moderate voice"
    );

    // A voice channel made through the New channel dialog's path is listed with the voice ones.
    let made = alice
        .backend
        .create_channel_kind(
            club.id.clone(),
            None,
            "Stand Up".into(),
            String::new(),
            crate::backend::ChannelKind::Voice,
        )
        .await
        .unwrap();
    assert_eq!(made.kind, crate::backend::ChannelKind::Voice);
    let detail = alice
        .backend
        .community_detail(club.id.clone())
        .await
        .unwrap();
    assert!(detail.voice.iter().any(|c| c.name == "stand-up"));

    let (a_side, a_config) = VoiceSide::new(440.0);
    alice
        .backend
        .set_voice_config(Arc::new(move |_| Ok(a_config.clone())));
    let ch = crate::backend::ChannelId::new(&room);
    alice.backend.voice_join(ch.clone()).await.unwrap();
    let (b, b_config) = VoiceSide::new(660.0);
    b.join(&bc, &room, b_config).await;
    until("alice's snapshot: two in the room, connected", || {
        let s = alice.backend.voice_snapshot();
        s.phase == CallPhase::Connected && s.rooms.get(&ch).is_some_and(|r| r.len() == 2)
    })
    .await;
    until("alice hears bob", || a_side.hears(660.0)).await;
    let snap = alice.backend.voice_snapshot();
    assert_eq!(snap.channel, Some(ch.clone()));
    assert_eq!(snap.channel_name, "lounge");
    assert!(snap.rooms[&ch].iter().any(|m| m.is_me));

    // Bob's camera becomes a tile with a picture.
    b.engine().start_camera(None).await.unwrap();
    until("a camera tile with a picture", || {
        alice
            .backend
            .voice_snapshot()
            .tiles
            .iter()
            .any(|t| t.picture.is_some())
    })
    .await;

    // Alice's own camera shows as a local tile, and is gone with the camera.
    alice.backend.voice_camera(true).await.unwrap();
    until("a local preview tile with a picture", || {
        alice
            .backend
            .voice_snapshot()
            .tiles
            .iter()
            .any(|t| t.tile.local && t.picture.is_some())
    })
    .await;
    alice.backend.voice_camera(false).await.unwrap();
    until("the preview is gone", || {
        !alice
            .backend
            .voice_snapshot()
            .tiles
            .iter()
            .any(|t| t.tile.local)
    })
    .await;

    // Other devices chosen in the call take effect at once.
    assert_eq!(a_side.audio.opened_input(), None);
    alice
        .backend
        .voice_set_devices(
            crate::voice::ChosenDevices {
                mic: "usb".into(),
                speaker: "hdmi".into(),
                camera: String::new(),
            },
            1,
        )
        .await
        .unwrap();
    assert_eq!(a_side.audio.opened_input().as_deref(), Some("usb"));
    assert_eq!(a_side.audio.opened_output().as_deref(), Some("hdmi"));
    until("alice still hears bob on the new speakers", || {
        a_side.hears(660.0)
    })
    .await;

    // Mute through the backend: alice's state in the room follows.
    alice.backend.voice_set_self(true, false).await.unwrap();
    until("alice muted in the room", || {
        let s = alice.backend.voice_snapshot();
        s.self_mute && s.rooms[&ch].iter().any(|m| m.is_me && m.muted)
    })
    .await;

    // The owner server-mutes bob.
    let bob_user = alice.backend.voice_snapshot().rooms[&ch]
        .iter()
        .find(|m| !m.is_me)
        .unwrap()
        .user
        .clone();
    alice
        .backend
        .voice_moderate(ch.clone(), bob_user, Some(true), None)
        .await
        .unwrap();
    until("bob server muted", || {
        alice.backend.voice_snapshot().rooms[&ch]
            .iter()
            .any(|m| !m.is_me && m.server_muted)
    })
    .await;

    alice.backend.voice_leave().await.unwrap();
    until("alice left", || {
        alice.backend.voice_snapshot().channel.is_none()
    })
    .await;
}

/// Alice alone in a voice room of her own community, through the backend with fake devices.
async fn alice_in_a_call() -> Option<(World, Desktop, VoiceSide)> {
    use crate::backend::Backend;
    use harmony_client::chat::NewChannel;
    let mut world = World::with_voice().await?;
    let (mut alice, _) = world.desktop("alice").await;
    alice.sign_in().await;
    let club = alice.backend.create_community("Club".into()).await.unwrap();
    let room = alice
        .backend
        .chat_client()
        .unwrap()
        .create_channel(
            &club.id.0,
            &NewChannel {
                kind: "voice".into(),
                name: "lounge".into(),
                topic: None,
                parent_id: None,
            },
        )
        .await
        .unwrap()
        .id;
    let (side, config) = VoiceSide::new(440.0);
    alice
        .backend
        .set_voice_config(Arc::new(move |_| Ok(config.clone())));
    alice
        .backend
        .voice_join(crate::backend::ChannelId::new(&room))
        .await
        .unwrap();
    until("alice has an engine", || {
        alice.backend.voice.engine().is_some()
    })
    .await;
    Some((world, alice, side))
}

/// Signing out during a call closes the engine (microphone, camera and screen with it) and the
/// session's event stream ends, so the old client is not kept alive.
#[tokio::test(flavor = "multi_thread")]
async fn signing_out_during_a_call_closes_the_engine_and_ends_the_event_stream() {
    use crate::backend::Backend;
    use harmony_client::chat::{MediaState, PeerMedia};
    let Some((_world, mut alice, _side)) = alice_in_a_call().await else {
        return;
    };
    let engine = alice.backend.voice.engine().unwrap();
    let weak = Arc::downgrade(&alice.backend.live().unwrap());
    let mut events = alice.events.take().unwrap();
    alice.backend.logout().await.unwrap();
    assert_eq!(
        engine.state(),
        MediaState::Closed,
        "the devices are released"
    );
    assert!(alice.backend.voice.engine().is_none());
    assert!(alice.backend.voice_snapshot().channel.is_none());
    let ended = tokio::time::timeout(WAIT, async { while events.next().await.is_some() {} }).await;
    assert!(ended.is_ok(), "the event stream ends after sign-out");
    until("the old session is dropped", || weak.upgrade().is_none()).await;
}

/// A session that ends during a call ends the call (what `events()` starts on `SessionEnded`).
#[tokio::test(flavor = "multi_thread")]
async fn an_ended_session_during_a_call_closes_the_engine() {
    use harmony_client::chat::{MediaState, PeerMedia};
    let Some((_world, alice, _side)) = alice_in_a_call().await else {
        return;
    };
    let engine = alice.backend.voice.engine().unwrap();
    let live = alice.backend.live().unwrap();
    assert!(live.client.voice_call().is_some());
    alice
        .backend
        .voice
        .session_ender()
        .run(Some(live.clone()))
        .await;
    assert_eq!(engine.state(), MediaState::Closed);
    assert!(alice.backend.voice.engine().is_none());
    assert!(live.client.voice_call().is_none(), "core left the call");
}

/// Alice and bob join a voice room with these ICE options: each hears the other, bob's camera
/// arrives at alice in two layers; they leave. Gives both sides (their engines keep the stats).
async fn sfu_call(
    mut world: World,
    alice_ice: harmony_media::IceOptions,
    bob_ice: harmony_media::IceOptions,
) -> (VoiceSide, VoiceSide) {
    use harmony_client::chat::{LayerChoice, NewChannel, PeerMedia};
    let (mut alice, _) = world.desktop("alice").await;
    let (mut bob, _) = world.desktop("bob").await;
    alice.sign_in().await;
    bob.sign_in().await;
    let club = alice.backend.create_community("Club".into()).await.unwrap();
    let link = alice
        .backend
        .create_invite(club.id.clone())
        .await
        .unwrap()
        .code;
    bob.backend.accept_invite(link).await.unwrap();
    let (ac, bc) = (
        alice.backend.chat_client().unwrap(),
        bob.backend.chat_client().unwrap(),
    );
    let room = ac
        .create_channel(
            &club.id.0,
            &NewChannel {
                kind: "voice".into(),
                name: "lounge".into(),
                topic: None,
                parent_id: None,
            },
        )
        .await
        .unwrap()
        .id;
    for _ in 0..200 {
        if bc.voice_available(&room).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(bc.voice_available(&room).await, "bob sees the voice room");

    let (a, mut a_config) = VoiceSide::new(440.0);
    let (b, mut b_config) = VoiceSide::new(660.0);
    a_config.ice = alice_ice;
    b_config.ice = bob_ice;
    let a_join = a.join(&ac, &room, a_config).await;
    let b_join = b.join(&bc, &room, b_config).await;
    let (a_conn, b_conn) = (a_join.state.connection_id, b_join.state.connection_id);

    // Audio both ways, SFrame-encrypted under the room's keys: each hears the other's tone.
    until("alice hears bob's 660 Hz", || a.hears(660.0)).await;
    until("bob hears alice's 440 Hz", || b.hears(440.0)).await;
    let st = a.engine().stats();
    assert!(
        st.audio_sent > 0 && st.decrypted > 0 && st.decrypt_failed == 0,
        "{st:?}"
    );

    // Bob's camera is 640x360, so it has two layers: h is the picture and q half of it. Alice
    // gets the host's default (q) ...
    b.engine().start_camera(None).await.unwrap();
    until("alice sees bob's camera at q", || {
        a.saw(&b_conn, "camera", 320).is_some()
    })
    .await;
    // ... and the whole picture once she asks for the best layer, though it has no f.
    let mid = ac
        .voice_tracks(&room)
        .into_iter()
        .find(|t| t.source == b_conn && t.track == "camera")
        .expect("bob's camera in rtc.tracks")
        .mid;
    ac.voice_subscribe(
        &room,
        &[LayerChoice {
            mid,
            layer: "f".into(),
        }],
    );
    until("alice sees bob's camera at f", || {
        a.saw(&b_conn, "camera", 640).is_some()
    })
    .await;
    let (dark, bright) = a.saw(&b_conn, "camera", 640).unwrap();
    assert!(
        (dark - 16.0).abs() < 20.0 && (bright - 219.0).abs() < 20.0,
        "the test pattern's bars: {dark} {bright}"
    );
    assert!(b.engine().stats().video_sent > 0);
    // Bob decoded nothing of alice's video: she sends none.
    assert!(b.pictures.lock().unwrap().iter().all(|p| p.0 != a_conn));

    ac.voice_leave(&room).await.unwrap();
    bc.voice_leave(&room).await.unwrap();
    assert_eq!(a.engine().state(), harmony_client::chat::MediaState::Closed);
    (a, b)
}

async fn until_records(
    b: &RealBackend,
    ch: &crate::backend::ChannelId,
    what: &str,
    ok: impl Fn(&[crate::calls::CallInfo]) -> bool,
) {
    use crate::backend::Backend;
    let end = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let r = b.call_records(ch.clone()).await.unwrap_or_default();
        if ok(&r) {
            return;
        }
        assert!(std::time::Instant::now() < end, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A DM call through the desktop backend (what the UI calls): alice rings bob, bob declines and
/// the call ends with a record; alice rings again and bob accepts. Fake devices, real server.
#[tokio::test(flavor = "multi_thread")]
async fn a_dm_call_rings_is_declined_and_then_answered_through_the_backend() {
    use crate::backend::Backend;
    use crate::voice::CallPhase;
    let Some(mut world) = World::with_voice().await else {
        return;
    };
    let (mut alice, alice_fid) = world.desktop("alice").await;
    let (mut bob, _) = world.desktop("bob").await;
    alice.sign_in().await;
    bob.sign_in().await;
    // Bob writes first; alice accepts the request: they have a DM (spec §3.3.1).
    bob.backend
        .open_dm(vec![UserId::new(&alice_fid)])
        .await
        .unwrap();
    let dm = bob
        .backend
        .send_first_message(UserId::new(&alice_fid), "psst".into(), None)
        .await
        .unwrap();
    alice
        .expect("the message request", |e| {
            matches!(e, Event::DmRequestsChanged).then_some(())
        })
        .await;
    let request = alice.backend.list_dm_requests().await.unwrap().remove(0);
    alice.backend.accept_dm_request(request.id).await.unwrap();
    let (a_side, a_config) = VoiceSide::new(440.0);
    alice
        .backend
        .set_voice_config(Arc::new(move |_| Ok(a_config.clone())));
    let (b_side, b_config) = VoiceSide::new(660.0);
    bob.backend
        .set_voice_config(Arc::new(move |_| Ok(b_config.clone())));
    let ch = dm.id.clone();

    // Alice calls: bob is rung, with a sound, from alice.
    alice.backend.voice_join(ch.clone()).await.unwrap();
    until("bob is rung", || {
        let s = bob.backend.voice_snapshot();
        s.rings.len() == 1 && s.rings[0].channel == ch && s.rings[0].from.0 == alice_fid
    })
    .await;
    assert!(!bob.backend.voice_snapshot().rings[0].muted);
    until("bob sees the live call", || {
        bob.backend
            .voice_snapshot()
            .calls
            .iter()
            .any(|c| c.channel == ch)
    })
    .await;

    // Bob declines: the ring is gone; alice gives up and the call ends with a record.
    bob.backend.call_decline(ch.clone()).await.unwrap();
    until("bob's ring is gone", || {
        bob.backend.voice_snapshot().rings.is_empty()
    })
    .await;
    alice.backend.voice_leave().await.unwrap();
    until_records(&alice.backend, &ch, "the declined call is on record", |r| {
        r.iter()
            .any(|c| c.declined.iter().any(|u| u.0 != alice_fid))
    })
    .await;

    // Alice calls again; bob accepts by joining.
    alice.backend.voice_join(ch.clone()).await.unwrap();
    until("bob is rung again", || {
        bob.backend.voice_snapshot().rings.len() == 1
    })
    .await;
    bob.backend.voice_join(ch.clone()).await.unwrap();
    until("both connected in the room, bob no longer rung", || {
        let (a, b) = (alice.backend.voice_snapshot(), bob.backend.voice_snapshot());
        a.phase == CallPhase::Connected
            && b.phase == CallPhase::Connected
            && a.rooms.get(&ch).is_some_and(|r| r.len() == 2)
            && b.rings.is_empty()
    })
    .await;
    until("they hear each other", || {
        a_side.hears(660.0) && b_side.hears(440.0)
    })
    .await;
    bob.backend.voice_leave().await.unwrap();
    alice.backend.voice_leave().await.unwrap();
    until_records(
        &alice.backend,
        &ch,
        "two records, the newer one answered",
        |r| r.len() == 2 && r[0].joined.len() == 2,
    )
    .await;
}

#[test]
fn the_sign_in_screen_starts_with_the_given_or_the_last_server() {
    let dir = tempfile::tempdir().unwrap();
    let profile = || Profile::new(dir.path(), "alice");
    assert_eq!(RealBackend::new(profile(), None).default_server(), None);
    profile().remember_server("https://chat.example.org");
    // Signing out keeps it.
    profile().forget(None, None).unwrap();
    assert_eq!(
        RealBackend::new(profile(), None)
            .default_server()
            .as_deref(),
        Some("https://chat.example.org")
    );
    assert_eq!(
        RealBackend::new(profile(), Some("localhost:8080"))
            .default_server()
            .as_deref(),
        Some("http://localhost:8080")
    );
}

#[tokio::test]
async fn a_server_that_does_not_answer_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let backend = RealBackend::new(Profile::new(dir.path(), "alice"), None);
    let err = backend
        .check_server("localhost:1".into())
        .await
        .unwrap_err();
    assert_eq!(
        err.0,
        "Could not reach localhost:1. Check the address and try again."
    );
}

/// A local web server that answers every request with `response`; its address.
async fn answering(
    response: impl axum::response::IntoResponse + Clone + Send + Sync + 'static,
) -> String {
    let app = axum::Router::new().fallback(move || std::future::ready(response.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://localhost:{}", listener.local_addr().unwrap().port());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

#[tokio::test]
async fn only_what_answers_with_capabilities_is_a_server() {
    use axum::http::{StatusCode, header};
    let dir = tempfile::tempdir().unwrap();
    let backend = RealBackend::new(Profile::new(dir.path(), "alice"), None);
    let json = [(header::CONTENT_TYPE, "application/json")];
    // Nothing here sends a sign-in elsewhere: the sign-in page may be on the server itself.
    let server = answering((
        json.clone(),
        r#"{"capabilities":[{"namespace":"urn:oid:1.3.6.1.4.1.61536.1.1","versions":["1.0.0"]}],"endpoints":[]}"#,
    ))
    .await;
    backend.check_server(server).await.unwrap();
    let website = answering((
        [(header::CONTENT_TYPE, "text/html")],
        "<html>Welcome</html>",
    ))
    .await;
    let moved = answering((StatusCode::FOUND, [(header::LOCATION, website.clone())])).await;
    let other_json = answering((json, "{}")).await;
    let missing = answering(StatusCode::NOT_FOUND).await;
    for not_one in [website, moved, other_json, missing] {
        assert!(
            backend.check_server(not_one.clone()).await.is_err(),
            "{not_one}"
        );
    }
}

const INSECURE_WORDS: &str = "This address is not secure. Use https://.";

/// A listener that nothing may connect to, and its address as plain http.
fn silent_server() -> (std::net::TcpListener, String) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    (listener, url)
}

fn nothing_was_sent(listener: &std::net::TcpListener) {
    let got = listener.accept().map(drop).map_err(|e| e.kind());
    assert_eq!(got, Err(std::io::ErrorKind::WouldBlock));
}

#[tokio::test]
async fn a_plain_http_address_is_refused_before_anything_is_sent() {
    fn refused<T: std::fmt::Debug>(what: &str, result: Result<T>) {
        assert_eq!(result.unwrap_err().0, INSECURE_WORDS, "{what}");
    }
    let (listener, url) = silent_server();
    let dir = tempfile::tempdir().unwrap();
    let profile = profile::Profile::new(dir.path(), "d");
    let backend = RealBackend::new(profile.clone(), Some(&url));
    let server = || Some(url.clone());
    let link = format!("{url}/invite/abcdefgh");
    refused("look", backend.check_server(url.clone()).await);
    refused("sign in", backend.start_login(server()).await);
    // With `--server`.
    refused("the flag", backend.start_login(None).await);
    refused("code", backend.start_device_sign_in(None).await);
    refused(
        "one-time",
        backend.open_signin_code(server(), "abcd-efgh".into()).await,
    );
    refused(
        "invite link",
        backend
            .preview_invite(link, Some("chat.example.org".into()))
            .await,
    );
    refused(
        "bare code",
        backend.preview_invite("abcdefgh".into(), server()).await,
    );
    refused("script", backend.enrol_with_hsat(&url, "hsat_x").await);
    nothing_was_sent(&listener);
}

#[tokio::test]
async fn a_saved_session_on_a_plain_http_server_stays_as_it_is() {
    let (listener, url) = silent_server();
    let dir = tempfile::tempdir().unwrap();
    let profile = profile::Profile::new(dir.path(), "d");
    let saved = profile::SavedSession {
        server: url.clone(),
        fid: "ada@a.test".into(),
        session_id: "s1".into(),
        hsat: "hsat_x".into(),
        key_pem: "k".into(),
        cert_pem: "c".into(),
    };
    profile.save(&saved).unwrap();
    let keys = profile.ensure_keys_dir().unwrap();
    std::fs::write(keys.join("kept"), b"keys").unwrap();
    let file = std::fs::read(profile.dir().join("session.json")).unwrap();
    let backend = RealBackend::new(profile.clone(), None);
    for _ in 0..2 {
        let status = backend.login_status().await;
        assert_eq!(status.unwrap_err().0, INSECURE_WORDS);
    }
    // The sign-in screen starts with the address, so that another can be typed.
    assert_eq!(backend.default_server(), Some(url));
    assert_eq!(
        std::fs::read(profile.dir().join("session.json")).unwrap(),
        file
    );
    assert_eq!(std::fs::read(keys.join("kept")).unwrap(), b"keys");
    assert_eq!(std::fs::read_dir(&keys).unwrap().count(), 1);
    // Signing out is possible without asking the server.
    backend.logout().await.unwrap();
    assert!(profile.load().unwrap().is_none());
    nothing_was_sent(&listener);
}

/// A session saved for an address that is refused now is taken over to the accepted address of
/// the same machine: the same device with the same keys, no new sign-in.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_saved_session_resumes_at_the_secure_address_of_the_same_host() {
    let Some(mut world) = World::new().await else {
        return;
    };
    let (alice, _) = world.desktop("alice").await;
    let old = SavedSession {
        server: world.url.replace("localhost", "127.0.0.1"),
        ..alice.saved.clone()
    };
    let profile = alice.backend.profile.clone();
    profile.save(&old).unwrap();
    let keys = profile.ensure_keys_dir().unwrap();
    let file = FileStore::path_for(&keys, &old.fid, &old.session_id);
    assert_eq!(
        alice.backend.login_status().await.unwrap_err().0,
        INSECURE_WORDS
    );

    let signed_in = tokio::time::timeout(
        WAIT,
        alice.backend.start_login(Some(world.url.to_uppercase())),
    )
    .await
    .expect("no browser sign-in")
    .unwrap();
    assert_eq!(signed_in.id, UserId::new(&old.fid));
    let kept = profile.load().unwrap().unwrap();
    assert_eq!(kept.server, world.url);
    assert_eq!(kept.session_id, old.session_id);
    assert!(file.exists(), "{}", file.display());
}

#[tokio::test]
async fn a_saved_token_goes_to_no_other_host() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    let app = axum::Router::new().fallback(move |request: axum::extract::Request| {
        log.lock().unwrap().push(format!("{request:?}"));
        std::future::ready(axum::http::StatusCode::NOT_FOUND)
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://localhost:{}", listener.local_addr().unwrap().port());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let profile = Profile::new(dir.path(), "d");
    let saved = profile::SavedSession {
        server: "http://192.168.1.10:8080".into(),
        fid: "ada@a.test".into(),
        session_id: "s1".into(),
        hsat: "hsat_not_for_others".into(),
        key_pem: "k".into(),
        cert_pem: "c".into(),
    };
    profile.save(&saved).unwrap();
    let backend = RealBackend::new(profile.clone(), None);
    // It goes on to the sign-in in the browser, which nobody completes here.
    let asked = tokio::time::timeout(Duration::from_secs(3), backend.start_login(Some(url)));
    assert!(!matches!(asked.await, Ok(Ok(_))));
    for request in seen.lock().unwrap().iter() {
        assert!(!request.contains("hsat_not_for_others"), "{request}");
    }
    assert_eq!(
        profile.load().unwrap().unwrap().server,
        "http://192.168.1.10:8080"
    );
}

#[test]
fn only_the_same_host_is_taken_for_the_same_server() {
    for (saved, typed) in [
        ("http://192.168.1.10:8080", "https://192.168.1.10"),
        ("http://Chat.example.org", "https://chat.example.org:8443"),
        ("http://127.0.0.1:1", "http://localhost:2"),
        ("http://[::1]:1", "https://127.0.0.1"),
    ] {
        assert!(same_host(saved, typed), "{saved} {typed}");
    }
    for (saved, typed) in [
        ("http://chat.example.org", "https://chat.example.com"),
        ("http://192.168.1.10", "http://localhost"),
        ("http://127.0.0.2", "http://localhost"),
        ("http://a.localhost", "http://localhost"),
        ("nonsense", "nonsense"),
    ] {
        assert!(!same_host(saved, typed), "{saved} {typed}");
    }
}

/// A server that sends on to plain http is refused in the same words as a typed address.
#[tokio::test]
async fn a_redirect_to_plain_http_says_to_use_https() {
    use axum::http::{StatusCode, header};
    let moved = answering((
        StatusCode::TEMPORARY_REDIRECT,
        [(header::LOCATION, "http://192.0.2.1/")],
    ))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let backend = RealBackend::new(Profile::new(dir.path(), "alice"), None);
    let said = |r: Result<()>| r.unwrap_err().0;
    assert_eq!(
        said(backend.check_server(moved.clone()).await),
        INSECURE_WORDS
    );
    let code = backend.open_signin_code(Some(moved.clone()), "abcd-efgh".into());
    assert_eq!(said(code.await), INSECURE_WORDS);
    let script = backend.enrol_with_hsat(&moved, "hsat_x").await;
    assert_eq!(script.unwrap_err().0, INSECURE_WORDS);
}

/// Signed profiles (harmony-chat §2.11.7): what a device put into the profile is asked about
/// once that device is signed out, and not again after the yes.
#[tokio::test]
async fn a_profile_changed_by_a_signed_out_device_is_asked_about_once() {
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut laptop, fid) = world.desktop("carol").await;
    laptop.sign_in().await;
    let dir = tempfile::tempdir().unwrap();
    let made = laptop
        .backend
        .upload_picture(picture(dir.path(), "me.png", [20, 200, 20]))
        .await
        .unwrap();
    assert!(crate::images::decode(&made.bytes).is_ok());
    let saved = laptop
        .backend
        .save_profile(ProfileValues {
            name: Some("Set on the laptop".into()),
            bio: Some(String::new()),
            avatar: Some(made.id),
            banner: Some(String::new()),
        })
        .await
        .unwrap();
    assert_eq!(saved.to_confirm, None);
    assert_eq!(saved.display_name, "Set on the laptop");

    // An edit of only the name keeps the bio changed on the other device since it was loaded.
    let mut desk = world.device(&fid, "carol-desk");
    desk.sign_in().await;
    desk.backend.own_profile().await.unwrap();
    let change = |name: Option<&str>, bio: Option<&str>| ProfileValues {
        name: name.map(str::to_owned),
        bio: bio.map(str::to_owned),
        ..ProfileValues::default()
    };
    laptop
        .backend
        .save_profile(change(None, Some("Newer bio")))
        .await
        .unwrap();
    let named = desk
        .backend
        .save_profile(change(Some("Named at the desk"), None))
        .await
        .unwrap();
    assert_eq!(named.fields.bio.as_deref(), Some("Newer bio"));
    // The laptop's word again, the last before it is signed out.
    laptop
        .backend
        .save_profile(change(Some("Set on the laptop"), None))
        .await
        .unwrap();

    for ((actor, _), certs) in world.directory.0.write().unwrap().iter_mut() {
        if *actor == fid {
            certs.revoked_at = Some(now_s());
        }
    }
    let mut phone = world.device(&fid, "carol-phone");
    phone.sign_in().await;
    let own = phone.backend.own_profile().await.unwrap();
    let asked = own.to_confirm.clone().expect("the question");
    assert_eq!(asked.name.as_deref(), Some("Set on the laptop"));
    assert_eq!(own.display_name, "Set on the laptop");
    // Having seen it is not a yes.
    let avatar = asked.avatar.clone().expect("the picture is asked about");
    let bytes = phone.backend.load_image(None, avatar).await.unwrap();
    assert!(crate::images::decode(&bytes).is_ok());
    let shown = phone
        .backend
        .own_profile_shown(own.fields.clone())
        .await
        .unwrap();
    assert!(shown.to_confirm.is_some());
    // Nor is an edit of only the name: the rest stays asked about.
    let edited = phone
        .backend
        .save_profile(change(Some("Named on the phone"), None))
        .await
        .unwrap();
    let open = edited.to_confirm.expect("the question stays");
    assert_eq!(open.bio.as_deref(), Some("Newer bio"));
    assert!(open.avatar.is_some());
    let asked = open;

    let after = phone.backend.confirm_profile(asked).await.unwrap();
    assert_eq!(after.to_confirm, None);
    let again = phone.backend.own_profile().await.unwrap();
    assert_eq!(again.to_confirm, None);
    assert_eq!(again.display_name, "Named on the phone");
    let again = phone.backend.own_profile_shown(again.fields).await.unwrap();
    assert_eq!(again.to_confirm, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_voice_order_is_saved_and_leaves_categories_and_text_alone() {
    use crate::backend::ChannelKind;
    let Some(mut world) = World::new().await else {
        return;
    };
    let (mut alice, _) = world.desktop("alice").await;
    alice.sign_in().await;
    let b = &alice.backend;
    let club = b.create_community("Club".into()).await.unwrap().id;
    let rooms = b.create_category(club.clone(), "Rooms".into()).await;
    let rooms = rooms.unwrap().id;
    let make = |name: &str, kind| {
        b.create_channel_kind(
            club.clone(),
            Some(rooms.clone()),
            name.into(),
            String::new(),
            kind,
        )
    };
    make("talk", ChannelKind::Text).await.unwrap();
    let one = make("one", ChannelKind::Voice).await.unwrap().id;
    let two = make("two", ChannelKind::Voice).await.unwrap().id;
    let parents = async || -> Vec<(String, Option<String>)> {
        // Of this community: the tests share a database.
        sqlx::query_as(
            "SELECT id, parent_id FROM chat_channels WHERE community_id = $1 ORDER BY id",
        )
        .bind(club.0.as_str())
        .fetch_all(&world.pool)
        .await
        .unwrap()
    };
    let before = b.community_detail(club.clone()).await.unwrap();
    let parents_before = parents().await;

    b.set_voice_order(club.clone(), vec![two.clone(), one.clone()])
        .await
        .unwrap();

    let after = b.community_detail(club.clone()).await.unwrap();
    let voice: Vec<_> = after.voice.into_iter().map(|c| c.id).collect();
    assert_eq!(voice, [two, one]);
    assert_eq!(after.categories, before.categories);
    assert_eq!(parents().await, parents_before);
}

/// The identity provider and its user directory, as far as a confirmation and the
/// administration need them: whoever it is asked about is an administrator, except a `plain` one.
async fn identity_provider() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://localhost:{}", listener.local_addr().unwrap().port());
    let key = Arc::new(Ed25519Key::from_seed(rand::random()));
    let jwks = serde_json::json!({ "keys": [{
        "kty": "OKP", "crv": "Ed25519", "alg": "EdDSA", "use": "sig", "kid": "k",
        "x": URL_SAFE_NO_PAD.encode(key.public_bytes()),
    }] });
    let issuer = url.clone();
    // The browser of the test puts the nonce in the code, and who signs in before it.
    let token = move |Form(form): Form<HashMap<String, String>>| {
        let (sub, nonce) = form["code"].split_once('.').unwrap();
        let now = now_s();
        let part = |v: serde_json::Value| URL_SAFE_NO_PAD.encode(v.to_string());
        let signed = format!(
            "{}.{}",
            part(serde_json::json!({ "alg": "EdDSA", "typ": "JWT", "kid": "k" })),
            part(serde_json::json!({
                "iss": issuer, "aud": "harmony", "sub": sub, "nonce": nonce,
                "iat": now, "exp": now + 300, "auth_time": now,
            })),
        );
        let signature = URL_SAFE_NO_PAD.encode(key.sign(signed.as_bytes()));
        let id_token = format!("{signed}.{signature}");
        async move {
            Json(serde_json::json!({
                "id_token": id_token, "access_token": "a", "token_type": "Bearer",
            }))
        }
    };
    let user = |Path(id): Path<String>| async move {
        Json(serde_json::json!({
            "id": id, "username": id, "email": format!("{id}@{DOMAIN}"), "emailVerified": true,
            "firstName": id, "lastName": "", "displayName": id,
            "isAdmin": !id.starts_with("plain"), "disabled": false, "customClaims": [], "userGroups": [],
        }))
    };
    let app = Router::new()
        .route("/jwks", get(move || async move { Json(jwks) }))
        .route("/token", post(token))
        .route("/api/users/{id}", get(user));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

/// Who signs in at the next confirmation.
static CONFIRMS_AS: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// The browser of a confirmation: signs in at once and comes back to the server's callback,
/// which sends it on to the app.
fn confirm_at_once(authorize_url: &str) {
    let url = reqwest::Url::parse(authorize_url).unwrap();
    let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
    let mut back = reqwest::Url::parse(&query["redirect_uri"]).unwrap();
    let code = format!("{}.{}", CONFIRMS_AS.lock().unwrap(), query["nonce"]);
    back.query_pairs_mut()
        .append_pair("code", &code)
        .append_pair("state", &query["state"]);
    tokio::spawn(async move { reqwest::get(back).await.unwrap() });
}

#[tokio::test(flavor = "multi_thread")]
async fn an_administrator_blocks_a_server_sees_it_and_unblocks_it() {
    let Some(mut world) = World::with_accounts().await else {
        return;
    };
    let mut boss = world.administrator().await;
    boss.sign_in().await;
    let name = boss.name.clone();
    CONFIRMS_AS.lock().unwrap().clone_from(&name);
    boss.backend.test_browser.set(confirm_at_once).unwrap();

    let domain = format!("bad{}.test", hex(8));
    let listed = |search: String| boss.backend.admin_servers(search, 1);
    assert!(listed(domain.clone()).await.unwrap().servers.is_empty());

    let blocked = (boss.backend)
        .admin_block_server(domain.clone(), true, " Spam ".into())
        .await
        .unwrap();
    assert_eq!(blocked.blocked, Blocked::Admin);
    assert_eq!(blocked.covered_by.as_deref(), Some(domain.as_str()));
    assert_eq!(blocked.note.as_deref(), Some("Spam"));
    let list = listed(domain.clone()).await.unwrap();
    assert_eq!(list.servers, [blocked]);

    boss.backend
        .admin_unblock_server(domain.clone())
        .await
        .unwrap();
    assert!(listed(domain).await.unwrap().servers.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::too_many_lines)]
async fn an_administrator_handles_reports_and_closes_opens_and_deletes_a_community() {
    use crate::backend::{ReportKind, ReportStatus};
    let Some(mut world) = World::with_accounts().await else {
        return;
    };
    let mut boss = world.administrator().await;
    let mut plain = world.known_to_accounts("plain").await;
    let (mut alice, alice_fid) = world.desktop("alice").await;
    let (mut bob, bob_fid) = world.desktop("bob").await;
    boss.sign_in().await;
    plain.sign_in().await;
    alice.sign_in().await;
    bob.sign_in().await;
    CONFIRMS_AS.lock().unwrap().clone_from(&boss.name);
    boss.backend.test_browser.set(confirm_at_once).unwrap();

    let name = format!("Club {}", hex(8));
    let club = alice.backend.create_community(name.clone()).await.unwrap();
    let detail = alice.backend.community_detail(club.id.clone()).await;
    let channel = general(&detail.unwrap());
    let link = alice.backend.create_invite(club.id.clone()).await.unwrap();
    bob.backend.accept_invite(link.code).await.unwrap();
    bob.backend.community_detail(club.id.clone()).await.unwrap();

    let msg = bob
        .backend
        .send_message(outgoing(&channel, "buy my stuff", 1))
        .await
        .unwrap();
    alice.expect_message("buy my stuff").await;
    alice
        .backend
        .report_message(
            channel.clone(),
            msg.id.clone(),
            "spam".into(),
            "an advert".into(),
        )
        .await
        .unwrap();
    let domain = format!("bad{}.test", hex(8));
    alice
        .backend
        .report_server(domain.clone(), "spam".into(), String::new())
        .await
        .unwrap();

    // An ordinary person is refused all of it.
    let p = &plain.backend;
    assert!(p.admin_reports(false, 1).await.is_err());
    assert!(p.admin_communities(name.clone(), 1).await.is_err());
    assert!(
        p.admin_close_community(club.id.clone(), String::new())
            .await
            .is_err()
    );
    assert!(p.admin_open_community(club.id.clone()).await.is_err());
    assert!(p.admin_delete_community(club.id.clone()).await.is_err());

    let admin = &boss.backend;
    let open = admin.admin_reports(false, 1).await.unwrap();
    let of_alice = |r: &&crate::backend::ReportInfo| r.reporter == alice_fid;
    let message = (open.reports.iter().filter(of_alice))
        .find(|r| r.kind == ReportKind::Message)
        .expect("the message report")
        .clone();
    assert_eq!(message.reason.as_deref(), Some("spam"));
    assert_eq!(message.author.as_deref(), Some(bob_fid.as_str()));
    assert_eq!(message.community.as_ref().unwrap().name, name);
    let server = (open.reports.iter().filter(of_alice))
        .find(|r| r.kind == ReportKind::Server)
        .expect("the server report");
    assert_eq!(server.domain.as_deref(), Some(domain.as_str()));
    assert!(open.open >= 2);
    assert!(
        p.admin_report(ReportKind::Message, message.id.clone())
            .await
            .is_err()
    );
    assert!(
        p.admin_set_report_status(
            ReportKind::Message,
            message.id.clone(),
            ReportStatus::Resolved
        )
        .await
        .is_err()
    );

    let read = admin
        .admin_report(ReportKind::Message, message.id.clone())
        .await
        .unwrap();
    assert_eq!(read.comment.as_deref(), Some("an advert"));
    assert!(!read.sealed);
    assert_eq!(read.messages.len(), 1, "{:?}", read.messages);
    assert_eq!(read.messages[0].text, "buy my stuff");
    let done = admin
        .admin_set_report_status(
            ReportKind::Message,
            message.id.clone(),
            ReportStatus::Resolved,
        )
        .await
        .unwrap();
    assert_eq!(done.report.status, ReportStatus::Resolved);
    let listed = |closed| async move {
        let page = admin.admin_reports(closed, 1).await.unwrap();
        page.reports.into_iter().map(|r| r.id).collect::<Vec<_>>()
    };
    assert!(!listed(false).await.contains(&message.id));
    assert!(listed(true).await.contains(&message.id));
    let again = admin
        .admin_set_report_status(ReportKind::Message, message.id.clone(), ReportStatus::Open)
        .await
        .unwrap();
    assert_eq!(again.report.status, ReportStatus::Open);
    assert!(listed(false).await.contains(&message.id));

    let found = |name: String| async move {
        let page = admin.admin_communities(name, 1).await.unwrap();
        page.communities
    };
    let before = found(name.clone()).await;
    assert_eq!(before.len(), 1);
    assert_eq!((before[0].members, before[0].reports), (2, 1));
    assert!(before[0].closed.is_none());
    assert!(
        admin.admin_delete_community(club.id.clone()).await.is_err(),
        "an open community was deleted"
    );

    let closed = admin
        .admin_close_community(club.id.clone(), " Spam ".into())
        .await
        .unwrap();
    assert_eq!(closed.closed.unwrap().note.as_deref(), Some("Spam"));
    let reason = bob
        .expect("the community to go", |e| match e {
            Event::CommunityRemoved { community, reason } if *community == club.id => {
                Some(reason.clone())
            }
            _ => None,
        })
        .await;
    assert_eq!(reason, "closed");
    assert!(bob.backend.community_detail(club.id.clone()).await.is_err());

    admin.admin_open_community(club.id.clone()).await.unwrap();
    bob.expect("the community to come back", |e| {
        matches!(e, Event::CommunityChanged(c) if *c == club.id).then_some(())
    })
    .await;
    bob.backend.community_detail(club.id.clone()).await.unwrap();
    assert!(found(name.clone()).await[0].closed.is_none());

    admin
        .admin_close_community(club.id.clone(), String::new())
        .await
        .unwrap();
    admin.admin_delete_community(club.id.clone()).await.unwrap();
    assert!(found(name).await.is_empty());
}
