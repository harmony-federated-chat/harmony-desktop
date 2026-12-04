// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The check against a real compose stack (`scripts/desktop-smoke.sh` runs it): two profiles
//! that were signed in with `--enrol` talk to each other through `RealBackend`. Ignored
//! unless asked for, because it needs the stack.

use std::time::Duration;

use iced::futures::StreamExt as _;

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
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a running stack: scripts/desktop-smoke.sh"]
async fn two_profiles_chat_on_the_real_stack() {
    let server = var("HARMONY_STACK_SERVER");
    let root = std::path::PathBuf::from(var("HARMONY_STACK_ROOT"));
    let (alice, a_me) = desktop(&root, "alice", &server).await;
    let (bob, b_me) = desktop(&root, "bob", &server).await;
    println!("alice is {}, bob is {}", a_me.handle, b_me.handle);
    let mut bob_events = bob.events();

    let club = alice.create_community("Real stack".into()).await.unwrap();
    let detail = alice.community_detail(club.id.clone()).await.unwrap();
    let channel = detail.categories[0].channels[0].id.clone();
    let link = alice.create_invite(club.id.clone()).await.unwrap().code;
    println!("invite: {link}");
    bob.accept_invite(link).await.unwrap();
    assert_eq!(
        bob.community_detail(club.id.clone())
            .await
            .unwrap()
            .members
            .len(),
        2
    );

    alice
        .send_message(out(
            &channel,
            "l1",
            "Hello Bob, this travels end to end encrypted.",
        ))
        .await
        .unwrap();
    let mut seen = Vec::new();
    let got = tokio::time::timeout(Duration::from_secs(40), async {
        while let Some(e) = bob_events.next().await {
            if let Event::MessageNew(m) | Event::MessageReplaced(m) = &e
                && m.content.starts_with("Hello Bob")
            {
                return m.clone();
            }
            seen.push(format!("{e:?}").chars().take(200).collect::<String>());
        }
        panic!("the event stream ended");
    })
    .await
    .unwrap_or_else(|_| panic!("bob never saw alice's message; events: {seen:#?}"));
    assert_eq!(got.delivery, Delivery::Sent);
    let reply = bob
        .send_message(OutgoingMessage {
            reply_to: Some(got.id.clone()),
            ..out(&channel, "l2", "Got it, Alice. Nobody else can read this.")
        })
        .await
        .unwrap();
    bob.set_reaction(channel.clone(), got.id.clone(), "👍".into(), true)
        .await
        .unwrap();
    alice
        .send_message(out(
            &channel,
            "l3",
            "Great. Now a file and a direct message.",
        ))
        .await
        .unwrap();
    let dm = alice
        .open_dm(vec![UserId::new(&b_me.handle)])
        .await
        .unwrap();
    alice
        .send_message(out(&dm.id, "l4", "Psst, this one is only for you."))
        .await
        .unwrap();

    // Everything reads back from the server, decrypted, on both sides.
    let page = alice
        .load_messages(channel.clone(), None, 50)
        .await
        .unwrap();
    let texts: Vec<_> = page.messages.iter().map(|m| m.content.as_str()).collect();
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert!(texts[1].starts_with("Got it"));
    assert!(page.messages.iter().all(|m| m.delivery == Delivery::Sent));
    assert_eq!(page.messages[1].reply_to.as_ref().unwrap().id, got.id);
    let page = bob.load_messages(dm.id.clone(), None, 50).await.unwrap();
    assert_eq!(page.messages[0].content, "Psst, this one is only for you.");
    assert_eq!(reply.delivery, Delivery::Sent);
    println!("real stack chat ok: {} messages read back", texts.len() + 1);
}
