// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The card under a message with an invite link (as the web app's `InviteCard.svelte`).

use std::collections::HashSet;

use iced::widget::{button, column, container, row, sensor, space, text};
use iced::{Alignment, Color, Length};

use crate::app::{App, Dialog, Form, Msg};
use crate::backend::{InviteInfo, Message};
use crate::invite_card::{CardState, InviteMsg, InviteRef, loads_alone};
use crate::state::Chat;
use crate::theme::{self};
use crate::view::{El, avatar, muted};

/// Until the preview arrives and without a description, so that the messages seldom move.
const HEIGHT: f32 = 114.0;
/// Two lines of description.
const DESCRIPTION: f32 = 36.0;

/// A name or description from a server, cut so that it cannot fill the card.
fn clip(text: &str, max: usize) -> String {
    let t = text.trim();
    match t.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &t[..end]),
        None => t.to_owned(),
    }
}

/// The own server's domain, and the other servers that keep a community of the person's.
fn connected(chat: &Chat) -> (String, HashSet<String>) {
    let own = chat
        .me
        .id
        .0
        .split_once('@')
        .map_or_else(String::new, |(_, d)| d.to_ascii_lowercase());
    let others = chat
        .communities
        .iter()
        .map(|c| c.host.to_ascii_lowercase())
        .filter(|h| !h.is_empty() && *h != own)
        .collect();
    (own, others)
}

fn press<'a>(label: &'a str, msg: Msg, main: Option<Color>) -> El<'a> {
    let b = button(container(text(label).size(13)).center_x(Length::Fill))
        .width(Length::Fill)
        .padding([6, 12])
        .on_press(msg);
    match main {
        Some(accent) => b.style(theme::primary(accent)).into(),
        None => b.style(theme::secondary).into(),
    }
}

fn note<'a>(words: String) -> El<'a> {
    container(muted(words)).center(Length::Fill).into()
}

fn preview<'a>(app: &App, chat: &Chat, own: &str, invite: &InviteRef, info: &InviteInfo) -> El<'a> {
    let name = clip(&info.title, 80);
    let mut below = if info.dm {
        "invites you to chat".to_owned()
    } else if info.members == 1 {
        "1 member".to_owned()
    } else {
        format!("{} members", info.members)
    };
    if let Some(host) = &invite.host {
        below = format!("{below} · on {host}");
    }
    let head = row![
        avatar(
            app.images.at(&info.page_url, 44.0, 44.0),
            &name,
            &invite.code,
            44.0,
            None
        ),
        column![
            container(
                text(name)
                    .size(15)
                    .font(crate::view::BOLD)
                    .wrapping(text::Wrapping::None)
            )
            .clip(true),
            container(muted(below).size(12).wrapping(text::Wrapping::None)).clip(true),
        ]
        .width(Length::Fill),
    ]
    .spacing(10)
    .align_y(Alignment::Center);
    let member = chat.communities.iter().find(|c| {
        Some(&c.id) == info.community.as_ref()
            && match &invite.host {
                Some(h) => c.host.eq_ignore_ascii_case(h),
                None => c.host.is_empty() || c.host.eq_ignore_ascii_case(own),
            }
    });
    let join = Msg::OpenDialog(Dialog::Join(Form {
        a: invite.link.clone(),
        ..Form::default()
    }));
    let accent = theme::accent(app.accent);
    let action = if info.dm {
        press("Message", join, Some(accent))
    } else if let Some(c) = member {
        press("Open", Msg::SelectCommunity(c.id.clone()), None)
    } else {
        press("Join", join, Some(accent))
    };
    // Without a description this is only the space between the two.
    let description = container(muted(clip(&info.description, 200)).size(13))
        .width(Length::Fill)
        .height(Length::Fill)
        .padding([8, 0])
        .clip(true);
    column![head, description, action].into()
}

pub(crate) fn card<'a>(app: &App, chat: &Chat, m: &Message, invite: &InviteRef) -> El<'a> {
    let (own, others) = connected(chat);
    let own = app.backend.home_hosts().into_iter().next().unwrap_or(own);
    let request = app.dm_requests.iter().any(|r| r.channel == m.channel);
    let blocked = crate::wayout::is_blocked_message(m, chat.blocked(), &chat.me.id);
    let alone = loads_alone(invite, &others, request, blocked);
    let state = app.invites.get(invite);
    let load = |retry| Msg::Invite(InviteMsg::Load(invite.clone(), retry));
    let inside: El<'a> = match state {
        Some(CardState::Ok(info)) => preview(app, chat, &own, invite, info),
        Some(CardState::Gone) => note("This invite has run out or was withdrawn.".into()),
        Some(CardState::Failed) => column![
            note("Could not load this invite".into()),
            press("Try again", load(true), None)
        ]
        .into(),
        Some(CardState::Loading(_)) => note("Looking up the invite…".into()),
        None if alone => note("Looking up the invite…".into()),
        None => column![
            note(format!(
                "Invite on {}",
                invite.host.as_deref().unwrap_or(&own)
            )),
            press("Show invite", load(true), None)
        ]
        .into(),
    };
    let height = match state {
        Some(CardState::Ok(info)) if !info.description.trim().is_empty() => HEIGHT + DESCRIPTION,
        _ => HEIGHT,
    };
    let boxed = container(inside)
        .max_width(380)
        .width(Length::Fill)
        .height(height)
        .padding(12)
        .clip(true)
        .style(theme::inline_card);
    let card: El<'a> = if state.is_none() && alone {
        // Asked for when the card is on the screen.
        let seen = load(false);
        sensor(boxed)
            .key(format!("{} {}", m.id.0, invite.key()))
            .on_show(move |_| seen.clone())
            .into()
    } else {
        boxed.into()
    };
    column![space().height(3), card].into()
}
