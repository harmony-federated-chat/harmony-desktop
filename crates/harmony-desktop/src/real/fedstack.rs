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
    let backend = RealBackend::new(Profile::new(root, name), server);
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

    // Bob's app is closed and started again: the community is found again on its own.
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
}
