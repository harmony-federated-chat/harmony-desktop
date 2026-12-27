// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The check against a real compose stack (`scripts/desktop-smoke.sh` runs it): two profiles
//! that were signed in with `--enrol` talk to each other through `RealBackend`. Ignored
//! unless asked for, because it needs the stack.

use std::time::Duration;

use iced::futures::StreamExt as _;

use super::follow::follow;
use super::*;
use crate::backend::{Approval, Delivery};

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
    bob.set_reaction(channel.clone(), got.id.clone(), "👍".into(), None, true)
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
    // Someone new: opening the DM gives a draft, and the first message starts it, as a message
    // request when Bob doesn't accept DMs from Alice directly (harmony-chat §3.3.1). The app sends
    // it the same way (`send_first_message`).
    let draft = alice
        .open_dm(vec![UserId::new(&b_me.handle)])
        .await
        .unwrap();
    assert_eq!(draft.status, crate::backend::DmStatus::Draft);
    let dm = alice
        .send_first_message(
            UserId::new(&b_me.handle),
            "Psst, this one is only for you.".into(),
            None,
        )
        .await
        .unwrap();
    if dm.status == crate::backend::DmStatus::Waiting {
        // Bob sees the request with its text, and accepts it.
        let mut request = None;
        for _ in 0..50 {
            let all = bob.list_dm_requests().await.unwrap();
            request = all.into_iter().find(|r| r.channel == dm.id);
            if request.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let request = request.expect("Bob gets Alice's message request");
        assert_eq!(
            request.text.as_deref(),
            Some("Psst, this one is only for you.")
        );
        let opened = bob.accept_dm_request(request.id).await.unwrap();
        assert_eq!(opened.id, dm.id);
    }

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
    // Right after accepting, the keys for the DM may still be on their way (the welcome comes
    // through the gateway): the message reads as soon as they are in.
    let mut first = String::new();
    for _ in 0..75 {
        let page = bob.load_messages(dm.id.clone(), None, 50).await.unwrap();
        first = page.messages[0].content.clone();
        if first == "Psst, this one is only for you." {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(
        first, "Psst, this one is only for you.",
        "the keys never arrived"
    );
    assert_eq!(reply.delivery, Delivery::Sent);
    println!("real stack chat ok: {} messages read back", texts.len() + 1);
}

/// Waits for an event of `events` that `pick` accepts; the events seen meanwhile go into the
/// failure message.
async fn wait_for<T>(
    events: &mut (impl iced::futures::Stream<Item = Event> + Unpin),
    what: &str,
    secs: u64,
    mut pick: impl FnMut(&Event) -> Option<T>,
) -> T {
    let mut seen = Vec::new();
    let found = tokio::time::timeout(Duration::from_secs(secs), async {
        while let Some(e) = events.next().await {
            if let Some(v) = pick(&e) {
                return Some(v);
            }
            seen.push(format!("{e:?}").chars().take(160).collect::<String>());
        }
        None
    })
    .await;
    match found {
        Ok(Some(v)) => v,
        _ => panic!("no event for: {what}; events seen: {seen:#?}"),
    }
}

/// What the live deployment got wrong (found by testing the desktop app by hand): presence
/// never arrived, a joiner could not read what was said before, sending timed out. Everything
/// here is judged by the event streams, not by listing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a running stack: scripts/desktop-smoke.sh"]
async fn the_event_stream_carries_presence_live_messages_and_history() {
    let server = var("HARMONY_STACK_SERVER");
    let root = std::path::PathBuf::from(var("HARMONY_STACK_ROOT"));
    let (alice, a_me) = desktop(&root, "alice", &server).await;
    let (bob, b_me) = desktop(&root, "bob", &server).await;
    let mut alice_events = alice.events();
    let mut bob_events = bob.events();

    let club = alice.create_community("Events".into()).await.unwrap();
    let detail = alice.community_detail(club.id.clone()).await.unwrap();
    let channel = detail.categories[0].channels[0].id.clone();
    alice.focus(Some(club.id.clone()));
    // Sending completes, without a timeout, even right after the community was made.
    for (i, text) in ["before one", "before two"].iter().enumerate() {
        let sent = tokio::time::timeout(
            Duration::from_secs(30),
            alice.send_message(out(&channel, &format!("h{i}"), text)),
        )
        .await
        .unwrap_or_else(|_| panic!("sending {text:?} did not complete"))
        .unwrap_or_else(|e| panic!("sending {text:?} failed: {e}"));
        assert_eq!(sent.delivery, Delivery::Sent);
    }

    // Alice used another device and signed it out. Its leaf stays in the group until the host
    // removes it; a device that joins meanwhile must still be able to read.
    let (alice2, _) = desktop(&root, "alice2", &server).await;
    // A new device reads nothing until it is approved (harmony-chat §4.2.7). Approving from
    // the prompt needs the browser step-up, so here the recovery code approves it.
    assert_eq!(alice2.approval().await.unwrap(), Approval::Waiting);
    let code = alice.create_recovery_code().await.unwrap();
    let alone = group_epoch(&alice, &club.id, &channel).await;
    alice2
        .approve_with_recovery_code(code.clone())
        .await
        .unwrap();
    assert_eq!(alice2.approval().await.unwrap(), Approval::Approved);
    read_all(&alice2, &channel, 2).await;
    // It reads them from the key backup, maybe before it is in the group. One that signs out by
    // then never was a leaf, and there is nothing to remove.
    let before = epoch_after(alone, &alice, &club.id, &channel)
        .await
        .expect("the approved device was never added to the group");
    alice2.logout().await.unwrap();
    // Signing out makes the host have a member device remove the leaf within moments.
    epoch_after(before, &alice, &club.id, &channel)
        .await
        .expect("no commit removed the signed-out device");
    let (alice3, _) = desktop(&root, "alice3", &server).await;
    let mut new_device_events = alice3.events();
    alice3.approve_with_recovery_code(code).await.unwrap();

    let link = alice.create_invite(club.id.clone()).await.unwrap().code;
    bob.accept_invite(link).await.unwrap();
    bob.focus(Some(club.id.clone()));

    // Each sees the other online, though they connected before the community existed.
    let (a_id, b_id) = (UserId::new(&a_me.handle), UserId::new(&b_me.handle));
    wait_for(&mut bob_events, "alice online for bob", 30, |e| {
        matches!(e, Event::PresenceChanged { user, presence }
            if *user == a_id && *presence != Presence::Offline)
        .then_some(())
    })
    .await;
    wait_for(&mut alice_events, "bob online for alice", 30, |e| {
        matches!(e, Event::PresenceChanged { user, presence }
            if *user == b_id && *presence != Presence::Offline)
        .then_some(())
    })
    .await;

    // The joiner asks for the history; alice's device answers; the messages become readable.
    let page = bob.load_messages(channel.clone(), None, 50).await.unwrap();
    assert_eq!(page.messages.len(), 2);
    let mut unread: std::collections::HashSet<String> = page
        .messages
        .iter()
        .filter(|m| m.content != "before one" && m.content != "before two")
        .map(|m| m.id.0.clone())
        .collect();
    while !unread.is_empty() {
        let id = wait_for(
            &mut bob_events,
            "history keys for the old messages",
            60,
            |e| match e {
                Event::MessageReplaced(m) if unread.contains(&m.id.0) => Some(m.id.0.clone()),
                _ => None,
            },
        )
        .await;
        unread.remove(&id);
    }

    // The new device of alice, who joined while the signed-out one was still a leaf, reads too.
    let page = alice3
        .load_messages(channel.clone(), None, 50)
        .await
        .unwrap();
    let mut unread: std::collections::HashSet<String> = page
        .messages
        .iter()
        .filter(|m| m.content != "before one" && m.content != "before two")
        .map(|m| m.id.0.clone())
        .collect();
    while !unread.is_empty() {
        let id = wait_for(
            &mut new_device_events,
            "history keys for alice's new device",
            60,
            |e| match e {
                Event::MessageReplaced(m) if unread.contains(&m.id.0) => Some(m.id.0.clone()),
                _ => None,
            },
        )
        .await;
        unread.remove(&id);
    }

    // A message sent now arrives as an event, and alice's own sending completes.
    let sent = tokio::time::timeout(
        Duration::from_secs(30),
        alice.send_message(out(&channel, "live", "live message")),
    )
    .await
    .expect("sending did not complete")
    .unwrap();
    assert_eq!(sent.delivery, Delivery::Sent);
    let got = wait_for(&mut bob_events, "the live message", 30, |e| match e {
        Event::MessageNew(m) | Event::MessageReplaced(m) if m.content == "live message" => {
            Some(m.clone())
        }
        _ => None,
    })
    .await;
    assert_eq!(got.delivery, Delivery::Sent);

    // Alice's member list follows Bob's status live, moving him between the sections.
    let mut chat = crate::state::Chat::new(a_me.clone());
    chat.set_communities(alice.list_communities().await.unwrap());
    chat.set_detail(alice.community_detail(club.id.clone()).await.unwrap());
    let group_of = |chat: &crate::state::Chat| {
        chat.member_groups(&club.id)
            .into_iter()
            .find(|g| g.members.contains(&b_id))
            .map(|g| g.title)
    };
    assert_ne!(group_of(&chat).as_deref(), Some("Offline"));
    bob.set_presence(Presence::Offline).await.unwrap();
    follow(
        &mut alice_events,
        &alice,
        &mut chat,
        "bob going offline",
        |c| c.presence_of(&b_id) == Presence::Offline,
    )
    .await;
    assert_eq!(group_of(&chat).as_deref(), Some("Offline"));
    bob.set_presence(Presence::Dnd).await.unwrap();
    follow(
        &mut alice_events,
        &alice,
        &mut chat,
        "bob back, busy",
        |c| c.presence_of(&b_id) == Presence::Dnd,
    )
    .await;
    assert_ne!(group_of(&chat).as_deref(), Some("Offline"));
}

/// Polls until `backend` lists `count` readable messages (setup only; the checks use events).
async fn read_all(backend: &RealBackend, channel: &ChannelId, count: usize) {
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let page = backend
                .load_messages(channel.clone(), None, 50)
                .await
                .unwrap();
            if page.messages.len() == count
                && page
                    .messages
                    .iter()
                    .all(|m| m.content.starts_with("before"))
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    })
    .await
    .expect("the second device never read the messages");
}

/// Waits until the epoch of the channel's MLS group is past `epoch`; the new one, or `None`
/// after 15 seconds.
async fn epoch_after(
    epoch: u64,
    backend: &RealBackend,
    community: &CommunityId,
    channel: &ChannelId,
) -> Option<u64> {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let now = group_epoch(backend, community, channel).await;
            if now > epoch {
                return now;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .ok()
}

/// The epoch of the channel's MLS group, as the server has it.
async fn group_epoch(backend: &RealBackend, community: &CommunityId, channel: &ChannelId) -> u64 {
    let live = backend.live().unwrap();
    let view = live.client.get_community(&community.0).await.unwrap();
    let group = view
        .channels
        .iter()
        .find(|c| c.id == channel.0)
        .and_then(|c| c.group_id.clone())
        .expect("the channel has a group");
    let url = format!(
        "{}/.p2/harmony-chat/v0/mls/groups/{group}",
        live.saved.server.trim_end_matches('/')
    );
    let body: serde_json::Value = live
        .http
        .get(url)
        .bearer_auth(&live.saved.hsat)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    body["epoch"]
        .as_u64()
        .unwrap_or_else(|| panic!("no epoch in {body}"))
}

/// (Runs last: the DM it makes has no encryption group until bob's client is up, which would
/// confuse the chat test, whose pair is the same.)
/// A personal invite link on the real stack: previewed without a session (what the sign-in
/// screen does), then used by another user, which opens the DM.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a running stack: scripts/desktop-smoke.sh"]
async fn zz_personal_invite_link_opens_a_dm_on_the_real_stack() {
    let server = var("HARMONY_STACK_SERVER");
    let root = std::path::PathBuf::from(var("HARMONY_STACK_ROOT"));
    let (alice, a_me) = desktop(&root, "alice", &server).await;
    let (bob, _) = desktop(&root, "bob", &server).await;
    let invite = alice.create_dm_invite().await.unwrap();
    let signed_out = RealBackend::new(Profile::new(&root, "nobody"), Some(&server));
    let info = signed_out
        .preview_invite(invite.link.clone(), None)
        .await
        .unwrap();
    assert!(info.dm && info.signup_available, "{info:?}");
    match bob.join_invite(invite.link.clone()).await.unwrap() {
        Joined::Dm(dm) => assert!(dm.participants.iter().any(|p| p.id == a_me.id), "{dm:?}"),
        other @ Joined::Community(_) => panic!("expected a DM, got {other:?}"),
    }
    alice.revoke_dm_invite(invite.code).await.unwrap();
    assert!(signed_out.preview_invite(invite.link, None).await.is_err());
}

/// Deleting a persona that a community shows takes it out of there: the community shows the
/// account again (it used to be renewed instead, just before the delete).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a running stack: scripts/desktop-smoke.sh"]
async fn deleting_a_persona_in_use_shows_the_account_again() {
    let server = var("HARMONY_STACK_SERVER");
    let root = std::path::PathBuf::from(var("HARMONY_STACK_ROOT"));
    let (alice, _) = desktop(&root, "alice", &server).await;
    alice
        .create_persona("masked".into(), "Masked Alice".into())
        .await
        .unwrap();
    let club = alice.create_community("Masks".into()).await.unwrap();
    alice
        .set_community_persona(club.id.clone(), Some("masked".into()))
        .await
        .unwrap();
    let detail = alice.community_detail(club.id.clone()).await.unwrap();
    assert_eq!(detail.my_persona.as_deref(), Some("masked"));
    alice.delete_persona("masked".into()).await.unwrap();
    let detail = alice.community_detail(club.id.clone()).await.unwrap();
    assert_eq!(
        detail.my_persona, None,
        "the deleted persona is still shown"
    );
    assert!(
        alice
            .personas()
            .await
            .unwrap()
            .iter()
            .all(|p| p.pid != "masked")
    );
}
