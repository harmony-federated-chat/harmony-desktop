// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The check against two federated stacks (`scripts/desktop-fed-smoke.sh`): alice on server A
//! invites bob, who is on server B, by link; they chat both ways; bob's app restarts and the
//! community is back. Alice also starts a DM with bob across the servers (spec §3.3). Ignored unless asked for, because it needs the stacks.

use std::time::Duration;

use super::*;
use crate::backend::Delivery;

fn var(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

async fn desktop(root: &std::path::Path, name: &str, server: &str) -> (RealBackend, User) {
    let backend = RealBackend::new(Profile::new(root, name), Some(server));
    let LoginStatus::SignedIn(me) = backend.login_status().await.unwrap() else {
        panic!("{name} is not signed in");
    };
    (backend, me)
}

fn out(channel: &ChannelId, id: &str, text: &str) -> OutgoingMessage {
    OutgoingMessage {
        channel: channel.clone(),
        client_id: MessageId::new(id),
        content: text.to_owned(),
        reply_to: None,
        attachments: vec![],
        mentions: vec![],
        roles: vec![],
        everyone: false,
        command: None,
    }
}

/// Reads the channel until `text` is there, decrypted. A message sent before the joiner's
/// connection to the host was up reaches it by listing, not as an event.
async fn expect_text(backend: &RealBackend, channel: &ChannelId, text: &str) -> Message {
    let mut last = Vec::new();
    let found = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            if let Ok(page) = backend.load_messages(channel.clone(), None, 50).await {
                if let Some(m) = page.messages.iter().find(|m| m.content == text) {
                    return m.clone();
                }
                last = page.messages.iter().map(|m| m.content.clone()).collect();
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    })
    .await;
    found.unwrap_or_else(|_| panic!("never saw {text:?}; the channel shows {last:?}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs two running stacks: scripts/desktop-fed-smoke.sh"]
async fn bob_on_b_joins_alices_community_on_a() {
    let (server_a, server_b) = (var("HARMONY_FED_SERVER_A"), var("HARMONY_FED_SERVER_B"));
    let root = std::path::PathBuf::from(var("HARMONY_STACK_ROOT"));
    let (alice, a_me) = desktop(&root, "alice", &server_a).await;
    let (bob, b_me) = desktop(&root, "bob", &server_b).await;
    // The servers are named with their port when the stack runs without host port 443.
    let host = |url: &str| url.split_once("://").map_or(url, |(_, h)| h).to_owned();
    assert!(
        a_me.handle.ends_with(&format!("@{}", host(&server_a))),
        "{}",
        a_me.handle
    );
    assert!(
        b_me.handle.ends_with(&format!("@{}", host(&server_b))),
        "{}",
        b_me.handle
    );

    let club = alice.create_community("Federated".into()).await.unwrap();
    let detail = alice.community_detail(club.id.clone()).await.unwrap();
    let channel = detail.categories[0].channels[0].id.clone();
    let link = alice.create_invite(club.id.clone()).await.unwrap().code;
    assert!(link.starts_with(&format!("{server_a}/invite/")), "{link}");
    let joined = bob.accept_invite(link).await.unwrap();
    assert_eq!(joined.id, club.id);
    let b_detail = bob.community_detail(club.id.clone()).await.unwrap();
    assert_eq!(b_detail.members.len(), 2);
    assert!(b_detail.users.iter().any(|u| u.handle == a_me.handle));

    alice
        .send_message(out(&channel, "f1", "Hello from server A"))
        .await
        .unwrap();
    let got = expect_text(&bob, &channel, "Hello from server A").await;
    assert_eq!(got.delivery, Delivery::Sent);
    assert_eq!(got.author.0, a_me.handle);
    bob.send_message(out(&channel, "f2", "Hello from server B"))
        .await
        .unwrap();
    let got = expect_text(&alice, &channel, "Hello from server B").await;
    assert_eq!(got.author.0, b_me.handle);

    if std::env::var_os("HARMONY_FED_VOICE_AGAIN").is_some() {
        // Repeated runs on one stack (voice debugging): the DM is there from the first run.
        let dm = alice
            .open_dm(vec![UserId::new(&b_me.handle)])
            .await
            .unwrap();
        federated_voice(&alice, &a_me, &bob, &club.id.0, &dm.id).await;
        return;
    }
    // A DM across the servers: bob finds it through his inbox and both read each other.
    let dm = alice
        .open_dm(vec![UserId::new(&b_me.handle)])
        .await
        .unwrap();
    assert_eq!(dm.status, crate::backend::DmStatus::Draft);
    let dm = alice
        .send_first_message(
            UserId::new(&b_me.handle),
            "A direct message to server B".into(),
            None,
        )
        .await
        .unwrap();
    // It arrives as a message request: bob accepts it first (spec §3.3.1).
    let mut listed = false;
    for _ in 0..100 {
        if let Some(r) = bob
            .list_dm_requests()
            .await
            .unwrap()
            .into_iter()
            .find(|r| r.channel == dm.id)
        {
            bob.accept_dm_request(r.id).await.unwrap();
        }
        if bob.list_dms().await.unwrap().iter().any(|d| d.id == dm.id) {
            listed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    assert!(listed, "bob never got the DM through his inbox");
    expect_text(&bob, &dm.id, "A direct message to server B").await;
    bob.send_message(out(&dm.id, "f4", "Answer from server B"))
        .await
        .unwrap();
    expect_text(&alice, &dm.id, "Answer from server B").await;
    let again = bob.open_dm(vec![UserId::new(&a_me.handle)]).await.unwrap();
    assert_eq!(
        again.id, dm.id,
        "bob reuses the DM instead of making a second one"
    );

    // Bob's app is closed and started again: the community is found again on its own. It is in
    // the list at once, as a stand-in until its server has answered, so wait for its content.
    bob.logout_keep_profile();
    let (bob, _) = desktop(&root, "bob", &server_b).await;
    let mut back = false;
    for _ in 0..100 {
        if bob
            .list_communities()
            .await
            .unwrap()
            .iter()
            .any(|c| c.id == club.id)
            && bob.community_detail(club.id.clone()).await.is_ok()
        {
            back = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    assert!(
        back,
        "the foreign community did not come back after the restart"
    );
    assert!(
        bob.list_dms().await.unwrap().iter().any(|d| d.id == dm.id),
        "the foreign DM did not come back after the restart"
    );
    let page = bob.load_messages(channel.clone(), None, 50).await.unwrap();
    let texts: Vec<_> = page.messages.iter().map(|m| m.content.as_str()).collect();
    assert_eq!(texts, ["Hello from server A", "Hello from server B"]);
    assert!(page.messages.iter().all(|m| m.delivery == Delivery::Sent));
    println!("federated chat ok");

    federated_voice(&alice, &a_me, &bob, &club.id.0, &dm.id).await;
    println!("federated voice ok");
}

/// Voice across the servers (V1l; harmony-voice §9): bob (server B) joins a voice channel of
/// alice's community on A with the credentials A gave his FSAT, both with fake devices; each hears
/// the other, cameras and screen shares go both ways; then a DM call across the servers rings
/// bob and he answers.
#[allow(clippy::too_many_lines)]
async fn federated_voice(
    alice: &RealBackend,
    a_me: &User,
    bob: &RealBackend,
    club: &str,
    dm: &ChannelId,
) {
    use super::tests::{VoiceSide, until};
    use crate::backend::Backend;
    use crate::voice::CallPhase;
    use harmony_client::chat::{LayerChoice, NewChannel};
    use harmony_media::ScreenOptions;
    let (ac, bc) = (alice.chat_client().unwrap(), bob.chat_client().unwrap());
    let room = ac
        .create_channel(
            club,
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
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        bc.voice_available(&room).await,
        "bob (B) sees A's voice room"
    );

    let (a, a_config) = VoiceSide::new(440.0);
    let (b, b_config) = VoiceSide::new(660.0);
    let a_join = a.join(&ac, &room, a_config).await;
    let b_join = b.join(&bc, &room, b_config).await;
    let (a_conn, b_conn) = (a_join.state.connection_id, b_join.state.connection_id);
    assert_ne!(a_conn, b_conn);
    until("alice hears bob (B) in A's room", || a.hears(660.0)).await;
    until("bob (B) hears alice", || b.hears(440.0)).await;
    for s in [a.engine().stats(), b.engine().stats()] {
        assert!(s.decrypted > 0 && s.decrypt_failed == 0, "{s:?}");
    }

    // Cameras, both directions; each asks for the full layer of the other's.
    a.engine().start_camera(None).await.unwrap();
    b.engine().start_camera(None).await.unwrap();
    for (client, side, from, name) in [(&ac, &a, &b_conn, "bob"), (&bc, &b, &a_conn, "alice")] {
        // The host's default layer first: q. A camera of at most 640x360 sends only q (half the
        // picture, 320 wide) and h (the picture itself, 640 wide; spec 4.5), so "f" gets h.
        let end = std::time::Instant::now() + Duration::from_secs(30);
        while side.saw(from, "camera", 320).is_none() {
            assert!(
                std::time::Instant::now() < end,
                "timed out: {name}'s camera arrives at q (320 wide); widths seen {:?}; a {:?}; b {:?}",
                side.pictures_of("camera")
                    .iter()
                    .map(|p| p.0)
                    .collect::<std::collections::BTreeSet<_>>(),
                a.engine().stats(),
                b.engine().stats()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        eprintln!(
            "{name}'s camera arrives; a {:?}; b {:?}",
            a.engine().stats(),
            b.engine().stats()
        );
        // Until the subscribe the SFU forwards at most the default layer (voice 04-media).
        assert!(
            side.saw(from, "camera", 640).is_none(),
            "{name}'s camera arrived at f before the subscribe"
        );
        let mid = loop {
            if let Some(t) = client
                .voice_tracks(&room)
                .into_iter()
                .find(|t| &t.source == from && t.track == "camera")
            {
                break t.mid;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        let since = side.picture_count();
        client.voice_subscribe(
            &room,
            &[LayerChoice {
                mid,
                layer: "f".into(),
            }],
        );
        until(&format!("{name}'s camera arrives at f"), || {
            side.saw_since(from, "camera", 640, since).is_some()
        })
        .await;
    }
    // Screen shares, both directions.
    a.engine()
        .start_screen(ScreenOptions::default())
        .await
        .unwrap();
    b.engine()
        .start_screen(ScreenOptions::default())
        .await
        .unwrap();
    for (side, from, name) in [
        (&a, &b_conn, "bob's screen reaches alice"),
        (&b, &a_conn, "alice's screen reaches bob"),
    ] {
        let end = std::time::Instant::now() + Duration::from_secs(30);
        while side.saw_at_least(from, "screen", 160).is_none() {
            assert!(
                std::time::Instant::now() < end,
                "timed out: {name}; a {:?}; b {:?}",
                a.engine().stats(),
                b.engine().stats()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        eprintln!(
            "{name}; a {:?}; b {:?}",
            a.engine().stats(),
            b.engine().stats()
        );
    }
    a.engine().stop_screen();
    b.engine().stop_screen();
    ac.voice_leave(&room).await.unwrap();
    bc.voice_leave(&room).await.unwrap();

    // A DM call across the servers: alice rings bob; bob answers.
    let (a_side, a_config) = VoiceSide::new(440.0);
    alice.set_voice_config(std::sync::Arc::new(move |_| Ok(a_config.clone())));
    let (b_side, b_config) = VoiceSide::new(660.0);
    bob.set_voice_config(std::sync::Arc::new(move |_| Ok(b_config.clone())));
    alice.voice_join(dm.clone()).await.unwrap();
    until("bob is rung across the servers", || {
        let s = bob.voice_snapshot();
        s.rings.len() == 1 && s.rings[0].channel == *dm && s.rings[0].from.0 == a_me.handle
    })
    .await;
    bob.voice_join(dm.clone()).await.unwrap();
    until("both connected, bob no longer rung", || {
        let (x, y) = (alice.voice_snapshot(), bob.voice_snapshot());
        x.phase == CallPhase::Connected && y.phase == CallPhase::Connected && y.rings.is_empty()
    })
    .await;
    until("they hear each other in the DM call", || {
        a_side.hears(660.0) && b_side.hears(440.0)
    })
    .await;
    bob.voice_leave().await.unwrap();
    alice.voice_leave().await.unwrap();
}

/// Bob (B, fake devices, a 660 Hz tone) joins the voice channel of the web side's community on A:
/// the web side writes the invite link to `$HARMONY_MIXED_DIR/invite`. Returns once he hears the web
/// user's 440 Hz microphone through the SFU of A and decrypts it steadily.
async fn bob_joins_the_web_room(
    config: impl FnOnce(&mut harmony_media::EngineConfig),
) -> (
    RealBackend,
    Client,
    String,
    super::tests::VoiceSide,
    std::path::PathBuf,
) {
    use super::tests::{VoiceSide, until};
    let server_b = var("HARMONY_FED_SERVER_B");
    let dir = std::path::PathBuf::from(var("HARMONY_MIXED_DIR"));
    let root = std::path::PathBuf::from(var("HARMONY_STACK_ROOT"));
    let (bob, _) = desktop(&root, "bob", &server_b).await;
    let link = tokio::time::timeout(Duration::from_secs(240), async {
        loop {
            if let Ok(text) = std::fs::read_to_string(dir.join("invite")) {
                if !text.trim().is_empty() {
                    return text.trim().to_owned();
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    })
    .await
    .expect("the web side never wrote the invite link");
    let club = bob.accept_invite(link).await.unwrap();
    let detail = bob.community_detail(club.id.clone()).await.unwrap();
    let lounge = detail
        .voice
        .iter()
        .find(|c| c.name == "lounge")
        .expect("the web user's voice channel")
        .id
        .0
        .clone();
    let bc = bob.chat_client().unwrap();
    for _ in 0..200 {
        if bc.voice_available(&lounge).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (b, mut b_config) = VoiceSide::new(660.0);
    config(&mut b_config);
    b.join(&bc, &lounge, b_config).await;
    until("bob (desktop, B) hears the web user (A)", || b.hears(440.0)).await;
    // Frames sent under a key bob does not hold yet may fail while the room rekeys for his join;
    // what counts is that it settles: decrypted frames keep coming, failures stop.
    // It may take a few seconds (the web user's frames under the old key are still in flight).
    let mut s = b.engine().stats();
    assert!(s.decrypted > 0, "{s:?}");
    for attempt in 0.. {
        tokio::time::sleep(Duration::from_secs(3)).await;
        let t = b.engine().stats();
        if t.decrypted > s.decrypted && t.decrypt_failed == s.decrypt_failed {
            break;
        }
        assert!(attempt < 4, "{s:?} then {t:?}");
        s = t;
    }
    (bob, bc, lounge, b, dir)
}

/// Waits (up to `secs`) for the web side to write `name` to the shared directory.
async fn web_wrote(dir: &std::path::Path, name: &str, secs: u64) {
    tokio::time::timeout(Duration::from_secs(secs), async {
        while !dir.join(name).exists() {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the web side did not write {name}"));
}

/// A web user of A and a desktop user of B in one voice channel (V1l; `scripts/desktop-fed-smoke.sh`
/// with FED_SMOKE_MIXED_WEB, which runs the web side, `e2e-fed/mixed.spec.ts` of harmony-web, at the
/// same time). Bob joins ([`bob_joins_the_web_room`]), says so with `bob-in`, and stays until the
/// web side writes `web-done` (it checked that it decrypted bob's audio).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs two running stacks and the web side: scripts/desktop-fed-smoke.sh with FED_SMOKE_MIXED_WEB=1"]
async fn bob_on_b_is_in_a_voice_channel_with_a_web_user_of_a() {
    let (_bob, bc, lounge, _b, dir) = bob_joins_the_web_room(|_| {}).await;
    std::fs::write(dir.join("bob-in"), "1").unwrap();
    web_wrote(&dir, "web-done", 120).await;
    bc.voice_leave(&lounge).await.unwrap();
}

/// Bob shares his screen with its system audio to a web user of A (V1n; the smoke with
/// FED_SMOKE_MIXED_WEB=screen runs `e2e-fed/mixed-screen.spec.ts`, in Firefox and in Chromium).
/// The screen is a 1920x1080 picture at 30 fps whose bar moves every frame, its sound a 1000 Hz
/// tone. Each round (`share-<n>` from the web side) bob writes `screen-on-<n>` with the time the
/// share started (ms since the epoch) and shares until the web side writes `seen-<n>` (it measured
/// the picture and the sound). After `shares-done` the web user shares a screen and bob checks
/// the pictures he decodes (`bob-watched`), until `web-done`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs two running stacks and the web side: scripts/desktop-fed-smoke.sh with FED_SMOKE_MIXED_WEB=screen"]
async fn bob_on_b_shares_his_screen_with_a_web_user_of_a() {
    use harmony_media::ScreenOptions;
    use harmony_media::fake::FakeVideo;
    let (_bob, bc, lounge, b, dir) = bob_joins_the_web_room(|c| {
        c.screen = std::sync::Arc::new(FakeVideo::new(1920, 1080, 30).with_audio(1000.0));
    })
    .await;
    std::fs::write(dir.join("bob-in"), "1").unwrap();
    for round in 0.. {
        let go = format!("share-{round}");
        tokio::time::timeout(Duration::from_secs(300), async {
            while !dir.join(&go).exists() && !dir.join("shares-done").exists() {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
        .await
        .expect("the web side neither asked for a share nor finished");
        if dir.join("shares-done").exists() {
            break;
        }
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis();
        b.engine()
            .start_screen(ScreenOptions {
                audio: true,
                ..ScreenOptions::default()
            })
            .await
            .unwrap();
        std::fs::write(dir.join(format!("screen-on-{round}")), at.to_string()).unwrap();
        web_wrote(&dir, &format!("seen-{round}"), 120).await;
        eprintln!("share {round}: bob {:?}", b.engine().stats());
        b.engine().stop_screen();
        std::fs::write(dir.join(format!("screen-off-{round}")), "1").unwrap();
    }
    // The other way: the web user shares a picture of the same bars (dark left, bright right) with
    // noise in the middle (a video playing); bob checks every picture he decodes for garbage.
    web_wrote(&dir, "web-share-on", 120).await;
    let screen_audio_before = b.engine().stats().screen_audio_decoded;
    let seconds: u64 = std::env::var("HARMONY_MIXED_SECONDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(30);
    tokio::time::sleep(Duration::from_secs(seconds)).await;
    // The screen's sound (20 ms packets): most of them arrive and are decoded.
    let screen_audio = b.engine().stats().screen_audio_decoded - screen_audio_before;
    let heard = screen_audio > seconds * 40;
    let pictures = b.pictures_of("screen");
    let corrupt = pictures
        .iter()
        .filter(|(_, dark, bright)| (dark - 16.0).abs() > 30.0 || (bright - 219.0).abs() > 30.0)
        .count();
    // A change of size between pictures: the sender's layers mixed (or a layer switch).
    let switches = pictures.windows(2).filter(|w| w[0].0 != w[1].0).count();
    let st = b.engine().stats();
    let report = format!(
        "{{\"pictures\":{},\"corrupt\":{corrupt},\"widths\":{:?},\"switches\":{switches},\"skipped\":{},\"decode_failed\":{},\"keyframe_requests_sent\":{},\"decrypt_failed\":{},\"screen_audio_decoded\":{screen_audio}}}",
        pictures.len(),
        pictures
            .iter()
            .map(|p| p.0)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>(),
        st.video_skipped,
        st.video_decode_failed,
        st.keyframe_requests_sent,
        st.decrypt_failed
    );
    eprintln!("bob watched the web user's screen: {report}");
    std::fs::write(dir.join("bob-watched"), &report).unwrap();
    web_wrote(&dir, "web-done", 120).await;
    bc.voice_leave(&lounge).await.unwrap();
    // Firefox in the test container encodes the noisy 720p canvas at 14-18 fps.
    assert!(pictures.len() as u64 > seconds * 10, "{report}");
    assert_eq!(corrupt, 0, "{report}");
    assert!(heard, "{report}");
}
