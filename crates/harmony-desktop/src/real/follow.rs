// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Test helper: feeds a backend's events to the UI's chat state the way the app does, so tests
//! can assert on what the user would see (the member list, the sidebar) and not only on events.

use std::time::Duration;

use iced::futures::StreamExt as _;
use iced::futures::stream::BoxStream;

use super::RealBackend;
use crate::backend::{Backend, Event};
use crate::state::{Chat, Effect};

/// Applies events (and the loads they ask for) to `chat` until `done` holds.
pub async fn follow(
    events: &mut BoxStream<'static, Event>,
    backend: &RealBackend,
    chat: &mut Chat,
    what: &str,
    done: impl Fn(&Chat) -> bool,
) {
    let mut seen = Vec::new();
    let result = tokio::time::timeout(Duration::from_secs(40), async {
        while !done(chat) {
            let Some(event) = events.next().await else {
                return false;
            };
            seen.push(format!("{event:?}").chars().take(100).collect::<String>());
            for fx in chat.on_event(event, 0) {
                run(backend, chat, fx).await;
            }
        }
        true
    })
    .await;
    assert!(
        matches!(result, Ok(true)),
        "waiting for {what}; events seen: {seen:#?}"
    );
}

async fn run(backend: &RealBackend, chat: &mut Chat, fx: Effect) {
    match fx {
        Effect::LoadCommunity(id) => {
            if let Ok(detail) = backend.community_detail(id).await {
                chat.add_community(detail.community.clone());
                chat.set_detail(detail);
            }
        }
        Effect::CatchUp { channel } => {
            if let Ok(page) = backend.load_messages(channel.clone(), None, 40).await {
                chat.on_caught_up(&channel, page);
            }
        }
        Effect::LoadReceipts { channel } => {
            if let Ok(list) = backend.load_read_receipts(channel.clone()).await {
                chat.set_receipts(&channel, list);
            }
        }
        Effect::LoadNotifications => {
            if let Ok(all) = backend.load_notification_settings().await {
                chat.notif = all;
            }
        }
        Effect::LoadDms
        | Effect::LoadMessages { .. }
        | Effect::MarkRead { .. }
        | Effect::LoadPeople(_)
        | Effect::LoadRequestTexts(_)
        | Effect::LoadHeld(_)
        | Effect::LoadPins(_)
        | Effect::LoadThreads(_)
        | Effect::ReloadThread(..)
        | Effect::ListCommunities
        | Effect::OpenThread(..)
        | Effect::MarkThreadRead { .. } => {}
    }
}
