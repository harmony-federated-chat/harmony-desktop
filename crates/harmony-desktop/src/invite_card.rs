// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The cards under a message with invite links (as the web app's `invite-card.ts` and
//! `invite-cache.svelte.ts`): which links get one, which load by themselves, and the previews,
//! kept in memory by server and code.

use std::collections::{HashMap, HashSet};

use harmony_markdown::{Block, Inline};
use iced::Task;
use reqwest::Url;

use crate::app::{App, Msg};
use crate::backend::{BackendError, ChannelId, INVITE_GONE, InviteInfo};
use crate::state::Chat;

const MAX_CARDS: usize = 3;

/// An invite a message links to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteRef {
    /// `https://<server>/invite/<code>`, which previews and joins it.
    pub link: String,
    /// The server of the invite; `None`: the own one.
    pub host: Option<String>,
    pub code: String,
}

impl InviteRef {
    pub fn key(&self) -> String {
        format!("{} {}", self.host.as_deref().unwrap_or(""), self.code)
    }
}

/// The invites a message links to: each once, three at most. `homes`: the names of the own server.
pub fn invite_links(content: &str, homes: &[String]) -> Vec<InviteRef> {
    // Most messages have none, and are not parsed again for it.
    if !content.contains("/invite/") {
        return Vec::new();
    }
    let mut urls = Vec::new();
    links(&harmony_markdown::parse(content).blocks, &mut urls);
    let mut out: Vec<InviteRef> = Vec::new();
    for invite in urls.iter().filter_map(|u| invite_of(u, homes)) {
        if out.len() < MAX_CARDS && !out.iter().any(|i| i.key() == invite.key()) {
            out.push(invite);
        }
    }
    out
}

/// The targets of the links, in reading order. Code has none, and a spoiler's stay hidden.
fn links(blocks: &[Block], out: &mut Vec<String>) {
    fn inline(nodes: &[Inline], out: &mut Vec<String>) {
        for n in nodes {
            match n {
                Inline::Link { url, .. } => out.push(url.clone()),
                Inline::Em(c) | Inline::Strong(c) | Inline::Underline(c) | Inline::Strike(c) => {
                    inline(c, out);
                }
                _ => {}
            }
        }
    }
    for b in blocks {
        match b {
            Block::Paragraph(c) | Block::Heading { content: c, .. } => inline(c, out),
            Block::Quote(c) => links(c, out),
            Block::List { items, .. } => {
                for item in items {
                    inline(&item.content, out);
                    links(&item.sub, out);
                }
            }
            Block::CodeBlock { .. } => {}
        }
    }
}

/// `host` or `host:port` as the URL reads it, or `None` if it is more than that.
fn authority(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    Some(
        url.port()
            .map_or_else(|| host.clone(), |p| format!("{host}:{p}")),
    )
}

/// The invite of a link `https://<server>/invite/<code>[?host=]`.
fn invite_of(link: &str, homes: &[String]) -> Option<InviteRef> {
    let url = Url::parse(link).ok()?;
    let local = url
        .host_str()
        .is_some_and(|h| h == "localhost" || h.ends_with(".localhost"));
    let mut segments = url.path_segments()?;
    let (Some("invite"), Some(code), None | Some(""), None) = (
        segments.next(),
        segments.next(),
        segments.next(),
        segments.next(),
    ) else {
        return None;
    };
    if code.is_empty()
        || code.len() > 128
        || !code
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }
    let other = url.query_pairs().find(|(k, _)| k == "host").map(|(_, v)| v);
    let (scheme, server) = match other {
        Some(host) => {
            let parsed = Url::parse(&format!("https://{host}")).ok()?;
            let server = authority(&parsed)?;
            if !server.eq_ignore_ascii_case(&host) && parsed.port().is_some() {
                return None;
            }
            if parsed.path() != "/" || !parsed.username().is_empty() {
                return None;
            }
            ("https", server)
        }
        None => (url.scheme(), authority(&url)?),
    };
    let own = homes.iter().any(|h| h.eq_ignore_ascii_case(&server));
    // The same rule as for a typed server: https, but for localhost and the own one.
    if !(url.scheme() == "https" || url.scheme() == "http" && (local || own)) {
        return None;
    }
    Some(InviteRef {
        link: format!("{scheme}://{server}/invite/{code}"),
        host: (!own).then_some(server),
        code: code.to_owned(),
    })
}

/// Loading tells the server the reader's address: by itself only for the own server and the
/// connected ones, and never for a message request or a blocked person.
pub fn loads_alone(
    invite: &InviteRef,
    connected: &HashSet<String>,
    request: bool,
    blocked: bool,
) -> bool {
    !request && !blocked && invite.host.as_ref().is_none_or(|h| connected.contains(h))
}

#[derive(Debug, Clone, PartialEq)]
pub enum CardState {
    Loading(u64),
    Ok(InviteInfo),
    Gone,
    Failed,
}

#[derive(Debug, Default)]
pub struct Invites {
    cards: HashMap<String, CardState>,
    channel: Option<ChannelId>,
    asked: u64,
}

impl Invites {
    pub fn get(&self, invite: &InviteRef) -> Option<&CardState> {
        self.cards.get(&invite.key())
    }

    /// The number of the request to make now; `None` if the answer is there or on its way.
    /// `retry`: the person pressed "Try again".
    pub fn start(&mut self, invite: &InviteRef, retry: bool) -> Option<u64> {
        match self.get(invite) {
            None => {}
            Some(CardState::Failed) if retry => {}
            Some(_) => return None,
        }
        self.asked += 1;
        self.cards
            .insert(invite.key(), CardState::Loading(self.asked));
        Some(self.asked)
    }

    pub fn finish(&mut self, key: &str, asked: u64, result: Result<InviteInfo, BackendError>) {
        let Some(card) = self.cards.get_mut(key) else {
            return;
        };
        if *card == CardState::Loading(asked) {
            *card = match result {
                Ok(info) => CardState::Ok(info),
                Err(e) if e.0 == INVITE_GONE => CardState::Gone,
                Err(_) => CardState::Failed,
            };
        }
    }

    /// The conversation on screen: when another is opened, what failed may be asked again.
    pub fn viewing(&mut self, channel: &ChannelId) {
        if self.channel.as_ref() != Some(channel) {
            self.channel = Some(channel.clone());
            self.cards.retain(|_, c| *c != CardState::Failed);
        }
    }

    pub fn clear(&mut self) {
        self.cards.clear();
    }
}

#[derive(Debug, Clone)]
pub enum InviteMsg {
    /// A card came into view, or "Show invite" or "Try again" was pressed (`retry`).
    Load(InviteRef, bool),
    Loaded(String, u64, Result<InviteInfo, BackendError>),
}

impl App {
    /// The invites a message links to.
    pub(crate) fn invites_in(&self, chat: &Chat, content: &str) -> Vec<InviteRef> {
        if !content.contains("/invite/") {
            return Vec::new();
        }
        let mut homes = self.backend.home_hosts();
        homes.extend(chat.me.id.0.split_once('@').map(|(_, d)| d.to_owned()));
        invite_links(content, &homes)
    }

    pub(crate) fn update_invite(&mut self, msg: InviteMsg) -> Task<Msg> {
        match msg {
            InviteMsg::Load(invite, retry) => {
                let Some(asked) = self.invites.start(&invite, retry) else {
                    return Task::none();
                };
                let (key, link) = (invite.key(), invite.link);
                self.call(
                    move |b| Box::pin(async move { b.preview_invite(link, None).await }),
                    move |r| Msg::Invite(InviteMsg::Loaded(key.clone(), asked, r)),
                )
            }
            InviteMsg::Loaded(key, asked, mut result) => {
                if let Ok(info) = &mut result {
                    if let Some(icon) = info.icon.take() {
                        self.images.loaded(&info.page_url, Ok(icon));
                    }
                }
                self.invites.finish(&key, asked, result);
                Task::none()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn homes() -> Vec<String> {
        vec!["chat.example".into(), "localhost:8080".into()]
    }

    fn of(content: &str) -> Vec<(Option<String>, String)> {
        invite_links(content, &homes())
            .into_iter()
            .map(|i| (i.host, i.code))
            .collect()
    }

    fn own(code: &str) -> (Option<String>, String) {
        (None, code.into())
    }

    fn at(host: &str, code: &str) -> (Option<String>, String) {
        (Some(host.into()), code.into())
    }

    #[test]
    fn an_invite_of_the_own_server_or_of_another_one() {
        assert_eq!(of("https://chat.example/invite/abc"), [own("abc")]);
        assert_eq!(
            of("join https://CHAT.example/invite/abc/ now"),
            [own("abc")]
        );
        assert_eq!(of("http://localhost:8080/invite/abc"), [own("abc")]);
        assert_eq!(
            of("https://other.example:8443/invite/abc"),
            [at("other.example:8443", "abc")]
        );
        assert_eq!(
            of("https://chat.example/invite/abc?host=other.example"),
            [at("other.example", "abc")]
        );
        let i = &invite_links(
            "https://chat.example/invite/abc?host=other.example",
            &homes(),
        )[0];
        assert_eq!(i.link, "https://other.example/invite/abc");
        assert_eq!(
            invite_links("[here](https://other.example/invite/abc)", &homes())[0].link,
            "https://other.example/invite/abc"
        );
    }

    #[test]
    fn nothing_else_is_an_invite() {
        for content in [
            "http://other.example/invite/abc",
            "https://chat.example/invite/abc/signup",
            "https://chat.example/invites/abc",
            "https://chat.example/",
            "https://chat.example/invite/a%2Fb",
            "`https://chat.example/invite/abc`",
            "```\nhttps://chat.example/invite/abc\n```",
            "||https://chat.example/invite/abc||",
        ] {
            assert_eq!(of(content), [], "{content}");
        }
    }

    #[test]
    fn lists_quotes_and_formatting_are_looked_into_once_each_and_three_at_most() {
        let l = |c: &str| format!("https://chat.example/invite/{c}");
        let content = format!(
            "> **{}**\n\n- {}\n  - {}\n\n{} {}",
            l("a"),
            l("b"),
            l("a"),
            l("c"),
            l("d")
        );
        assert_eq!(of(&content), [own("a"), own("b"), own("c")]);
    }

    fn invite(host: Option<&str>) -> InviteRef {
        InviteRef {
            link: "https://x.example/invite/a".into(),
            host: host.map(str::to_owned),
            code: "a".into(),
        }
    }

    #[test]
    fn loads_by_itself_only_for_the_own_and_the_connected_servers() {
        let connected = HashSet::from(["friend.example".to_owned()]);
        let alone = |h, request, blocked| loads_alone(&invite(h), &connected, request, blocked);
        assert!(alone(None, false, false));
        assert!(alone(Some("friend.example"), false, false));
        assert!(!alone(Some("other.example"), false, false));
        assert!(!alone(None, true, false));
        assert!(!alone(None, false, true));
    }

    fn info() -> InviteInfo {
        InviteInfo {
            icon: None,
            dm: false,
            title: "Garden".into(),
            detail: String::new(),
            description: String::new(),
            members: 2,
            community: None,
            signup_available: false,
            server: String::new(),
            page_url: String::new(),
        }
    }

    #[test]
    fn one_request_for_the_same_server_and_code() {
        let mut cards = Invites::default();
        let i = invite(None);
        let asked = cards.start(&i, false).unwrap();
        assert_eq!(cards.start(&i, false), None);
        cards.finish(&i.key(), asked, Ok(info()));
        assert_eq!(cards.start(&i, false), None);
        assert_eq!(cards.get(&i), Some(&CardState::Ok(info())));
        assert!(cards.start(&invite(Some("other.example")), false).is_some());
    }

    #[test]
    fn a_failure_is_kept_until_a_new_view_or_a_press_and_gone_for_good() {
        let mut cards = Invites::default();
        let (failed, gone) = (invite(None), invite(Some("other.example")));
        cards.viewing(&ChannelId::new("a"));
        let n = cards.start(&failed, false).unwrap();
        cards.finish(
            &failed.key(),
            n,
            Err(BackendError("Cannot reach that server.".into())),
        );
        let n = cards.start(&gone, false).unwrap();
        cards.finish(&gone.key(), n, Err(BackendError(INVITE_GONE.into())));
        assert_eq!(cards.get(&failed), Some(&CardState::Failed));
        assert_eq!(cards.get(&gone), Some(&CardState::Gone));
        cards.viewing(&ChannelId::new("a"));
        assert_eq!(cards.start(&failed, false), None);
        assert!(cards.start(&failed, true).is_some());
        let n = cards.asked;
        cards.finish(&failed.key(), n, Err(BackendError("no".into())));
        cards.viewing(&ChannelId::new("b"));
        assert_eq!(cards.get(&failed), None);
        assert_eq!(cards.get(&gone), Some(&CardState::Gone));
    }

    #[test]
    fn an_answer_after_clearing_is_dropped() {
        let mut cards = Invites::default();
        let i = invite(None);
        let old = cards.start(&i, false).unwrap();
        cards.clear();
        cards.finish(&i.key(), old, Ok(info()));
        assert_eq!(cards.get(&i), None);
    }
}
