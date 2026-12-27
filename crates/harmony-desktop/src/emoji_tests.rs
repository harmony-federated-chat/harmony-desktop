// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Custom emoji of other communities (harmony-chat §2.16.6): what is offered, what is sent, how
//! it is drawn, and reactions told apart by their tag.

use std::sync::Arc;

use iced::widget::text_editor;

use crate::app::{App, Msg};
use crate::backend::*;
use crate::compose_keys::mention_popup_in;
use crate::expressions::{EmojiRef, ExprMsg, Pick, Resume, SendFrom};
use crate::mock::{MockBackend, mock_picture};
use crate::state::{Chat, Nav};

const AS_TEXT: &str = "An emoji was sent as text.";

fn emoji(id: &str, name: &str) -> CustomEmoji {
    CustomEmoji {
        id: id.into(),
        name: name.into(),
        animated: false,
    }
}

fn group(id: &str, own: bool, sendable: bool, list: &[(&str, &str)]) -> EmojiGroup {
    EmojiGroup {
        community: CommunityId::new(id),
        name: id.to_uppercase(),
        own,
        sendable,
        emoji: list.iter().map(|(i, n)| emoji(i, n)).collect(),
    }
}

fn community(id: &str) -> Community {
    Community {
        id: CommunityId::new(id),
        name: id.to_uppercase(),
        icon: None,
        banner: None,
        description: String::new(),
        host: String::new(),
    }
}

fn chan(id: &str) -> Channel {
    Channel {
        id: ChannelId::new(id),
        name: id.to_owned(),
        topic: String::new(),
        unread: 0,
        mentions: 0,
        slowmode: 0,
        kind: ChannelKind::Text,
        private: false,
    }
}

fn user(id: &str) -> User {
    User {
        id: UserId::new(id),
        name: id.into(),
        handle: format!("{id}@example.org"),
        presence: Presence::Online,
        status: crate::status::UserStatus::default(),
        avatar: None,
        bot: false,
        persona: None,
    }
}

/// Channel `c1` of community `g1` (emoji `own`), open; `g2` and `g3` are the others.
fn chat() -> Chat {
    let mut chat = Chat::new(user("me"));
    chat.set_communities(vec![community("g1"), community("g2"), community("g3")]);
    chat.set_detail(CommunityDetail {
        voice: vec![],
        community: community("g1"),
        categories: vec![Category {
            id: CategoryId::new("k"),
            name: "Text".into(),
            channels: vec![chan("c1")],
        }],
        roles: vec![],
        members: vec![],
        users: vec![user("me")],
        perms: ModPerms::default(),
        owner: None,
        my_persona: None,
        expressions: Expressions {
            emoji: vec![emoji("own", "party")],
            stickers: vec![],
        },
        integrations: Integrations::default(),
    });
    chat.nav = Nav::Channel(CommunityId::new("g1"), ChannelId::new("c1"));
    chat
}

fn usable() -> Vec<EmojiGroup> {
    vec![
        group("g1", true, true, &[("own", "party")]),
        group("g2", false, true, &[("fer", "ferris"), ("p2", "party")]),
        group("g3", false, false, &[("dice", "party_dice")]),
    ]
}

fn here() -> Nav {
    Nav::Channel(CommunityId::new("g1"), ChannelId::new("c1"))
}

fn c1() -> ChannelId {
    ChannelId::new("c1")
}

fn loaded() -> Chat {
    let mut c = chat();
    c.set_usable(c1(), usable());
    c
}

#[test]
fn the_emoji_of_all_communities_are_offered_the_own_first() {
    let c = loaded();
    let groups = c.emoji_groups(&here());
    let names: Vec<_> = groups
        .iter()
        .map(|g| (g.name.as_str(), g.sendable))
        .collect();
    assert_eq!(names, [("G1", true), ("G2", true), ("G3", false)]);
}

#[test]
fn the_own_emoji_are_offered_before_the_others_are_known() {
    let c = chat();
    let groups = c.emoji_groups(&here());
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].emoji, [emoji("own", "party")]);
}

#[test]
fn suggestions_list_what_can_be_sent_first() {
    let c = loaded();
    let picks = c.emoji_candidates_in(&here(), "party");
    let custom: Vec<_> = picks
        .iter()
        .filter_map(|p| match p {
            Pick::Custom(e) => Some((e.id.clone(), true)),
            Pick::Foreign(e, from) => Some((e.id.clone(), from.sendable)),
            Pick::Unicode(..) => None,
        })
        .collect();
    assert_eq!(
        custom,
        [
            ("own".to_owned(), true),
            ("p2".to_owned(), true),
            ("dice".to_owned(), false)
        ]
    );
    assert!(picks[2].blocked());
    assert!(!picks[1].blocked());
}

#[test]
fn a_blocked_suggestion_is_not_picked_by_enter() {
    let c = loaded();
    let content = {
        let mut t = text_editor::Content::with_text(":party_d");
        t.perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
        t
    };
    let pop = mention_popup_in(&c, &here(), &content).expect("suggestions");
    assert!(pop.emoji[0].blocked());
    assert_eq!(pop.picks_selected(), None);
}

#[test]
fn typed_names_become_tokens_the_own_community_winning() {
    let c = loaded();
    assert_eq!(
        c.expand_shortcodes_in(&here(), ":party: :ferris: :party_dice:"),
        "<:party:own> <:ferris:fer> :party_dice:"
    );
}

#[test]
fn a_name_not_loaded_yet_asks_for_the_list_first() {
    let c = chat();
    assert!(c.needs_usable(&c1(), "hi :ferris:"));
    assert!(!c.needs_usable(&c1(), "hi :party:"), "an own one is known");
    assert!(!c.needs_usable(&c1(), "no names: here"));
    assert!(
        !loaded().needs_usable(&c1(), "hi :ferris:"),
        "asked already"
    );
}

#[test]
fn others_emoji_are_drawn_only_from_what_came_with_the_message() {
    let c = loaded();
    let sent = [mock_picture("fer")];
    assert_eq!(
        c.emoji_ref(&here(), "own", &[], false),
        Some(EmojiRef::Community(CommunityId::new("g1"), "own".into()))
    );
    let from_message = c
        .emoji_ref(&here(), "fer", &sent, false)
        .expect("a picture");
    assert!(matches!(from_message, EmojiRef::Sent { .. }));
    assert_ne!(from_message.key(), "fer", "not the community's picture");
    // Never asked of its community, even though this account is in it.
    assert_eq!(c.emoji_ref(&here(), "fer", &[], false), None);
    // What is not confirmed yet may be drawn from any of this account's.
    assert_eq!(
        c.emoji_ref(&here(), "fer", &[], true),
        Some(EmojiRef::Community(CommunityId::new("g2"), "fer".into()))
    );
}

#[test]
fn the_same_picture_twice_is_one_key() {
    let c = chat();
    let one = c.emoji_ref(&here(), "x", &[mock_picture("x")], false);
    let two = c.emoji_ref(&here(), "x", &[mock_picture("x"), mock_picture("x")], false);
    assert_eq!(one.unwrap().key(), two.unwrap().key());
}

fn message(id: &str, content: &str) -> Message {
    Message {
        id: MessageId::new(id),
        channel: c1(),
        author: UserId::new("ada"),
        content: content.into(),
        timestamp: 1,
        edited: false,
        reply_to: None,
        reactions: vec![],
        attachments: vec![],
        emoji_pictures: vec![],
        dropped_pictures: vec![],
        delivery: Delivery::Sent,
        device: None,
        sticker: None,
        thread: None,
        webhook: None,
        command: None,
    }
}

fn react(c: &mut Chat, tag: &str, who: &str, pictures: Vec<Picture>, added: bool) {
    c.on_event(
        Event::Reaction {
            channel: c1(),
            id: MessageId::new("m"),
            emoji: "<:ferris:fer>".into(),
            tag: Some(tag.into()),
            pictures,
            user: UserId::new(who),
            added,
        },
        1,
    );
}

fn reactions(c: &Chat) -> Vec<(Option<String>, usize, usize)> {
    c.timeline(&c1()).unwrap().messages[0]
        .reactions
        .iter()
        .map(|r| (r.tag.clone(), r.users.len(), r.pictures.len()))
        .collect()
}

#[test]
fn reactions_are_told_apart_by_tag_and_an_own_new_one_gets_its_tag() {
    let mut c = chat();
    let _ = c.on_page(
        &c1(),
        MessagePage {
            messages: vec![message("m", "hi")],
            has_more: false,
        },
        false,
    );
    let id = MessageId::new("m");
    let done = c.toggle_reaction(&c1(), &id, "<:ferris:fer>").unwrap();
    assert_eq!((done.tag.as_deref(), done.added), (None, true));
    assert_eq!(reactions(&c), [(None, 1, 0)]);

    react(&mut c, "t1", "me", vec![mock_picture("a")], true);
    assert_eq!(reactions(&c), [(Some("t1".into()), 1, 1)]);
    // Another one of the same look.
    react(&mut c, "t2", "bob", vec![], true);
    // Pictures are added once each.
    react(
        &mut c,
        "t1",
        "ada",
        vec![mock_picture("a"), mock_picture("b")],
        true,
    );
    assert_eq!(
        reactions(&c),
        [(Some("t1".into()), 2, 2), (Some("t2".into()), 1, 0)]
    );

    // Pressing the second joins it, by its tag.
    let done = c.toggle_reaction(&c1(), &id, "t2").unwrap();
    assert_eq!((done.tag.as_deref(), done.added), (Some("t2"), true));
    assert_eq!(done.emoji, "<:ferris:fer>");
    // Pressing its emoji takes back this account's own first.
    let done = c.toggle_reaction(&c1(), &id, "<:ferris:fer>").unwrap();
    assert!(!done.added);
}

fn app() -> App {
    let (mut app, _) = App::boot(
        Arc::new(MockBackend::new()),
        Arc::new(crate::picker::FixedPicker::default()),
    );
    app.chat = Some(chat());
    app.screen = crate::app::Screen::Main;
    app.lane_memory = crate::lanes::Memory::default();
    app.pending_extras.clear();
    app
}

fn sent(app: &App) -> Vec<String> {
    let chat = app.chat.as_ref().unwrap();
    chat.timeline(&c1()).map_or_else(Vec::new, |t| {
        t.messages.iter().map(|m| m.content.clone()).collect()
    })
}

#[test]
fn a_typed_name_is_sent_once_the_list_arrived() {
    let mut app = app();
    app.composer = text_editor::Content::with_text(":ferris:");
    let _ = app.update(Msg::Submit);
    assert_eq!(sent(&app), Vec::<String>::new());
    assert_eq!(app.composer.text().trim(), ":ferris:");
    let _ = app.update(Msg::Expr(ExprMsg::Usable(
        c1(),
        Ok(usable()),
        Some(Resume {
            from: SendFrom::Composer,
            text: app.composer.text(),
        }),
    )));
    assert_eq!(sent(&app), ["<:ferris:fer>"]);
}

#[test]
fn a_list_that_does_not_come_sends_the_text() {
    let mut app = app();
    app.composer = text_editor::Content::with_text(":ferris:");
    let _ = app.update(Msg::Submit);
    let _ = app.update(Msg::Expr(ExprMsg::Usable(
        c1(),
        Err(BackendError("no".into())),
        Some(Resume {
            from: SendFrom::Composer,
            text: app.composer.text(),
        }),
    )));
    assert_eq!(sent(&app), [":ferris:"]);
}

#[test]
fn a_changed_draft_is_not_sent_by_a_late_list() {
    let mut app = app();
    app.composer = text_editor::Content::with_text("something else");
    let _ = app.update(Msg::Expr(ExprMsg::Usable(
        c1(),
        Ok(usable()),
        Some(Resume {
            from: SendFrom::Composer,
            text: ":ferris:".into(),
        }),
    )));
    assert_eq!(sent(&app), Vec::<String>::new());
}

#[test]
fn an_emoji_sent_without_its_picture_is_said_so() {
    let mut app = app();
    let mut m = message("m9", "<:ferris:fer>");
    m.dropped_pictures = vec!["fer".into()];
    let _ = app.update(Msg::SendDone {
        channel: c1(),
        client_id: MessageId::new("local-1"),
        result: Ok(m),
    });
    assert_eq!(app.toast.as_ref().map(|t| t.0.as_str()), Some(AS_TEXT));
}

#[tokio::test]
async fn the_mock_shows_emoji_of_other_communities() {
    let b = MockBackend::new();
    let channel = ChannelId::new("g-hq-welcome");
    let groups = b.usable_emoji(channel.clone()).await.unwrap();
    assert!(groups[0].own);
    assert!(groups.iter().any(|g| !g.own && g.sendable));
    assert!(groups.iter().any(|g| !g.own && !g.sendable));
    let page = b.load_messages(channel.clone(), None, 50).await.unwrap();
    let m = page
        .messages
        .iter()
        .find(|m| !m.emoji_pictures.is_empty())
        .expect("a message with another community's emoji");
    assert!(
        m.reactions.iter().any(|r| !r.pictures.is_empty())
            || page
                .messages
                .iter()
                .any(|m| m.reactions.iter().any(|r| !r.pictures.is_empty()))
    );
    let e = &m.emoji_pictures[0];
    let bytes = b
        .emoji_image(channel, e.id.clone(), vec![e.picture.clone()])
        .await
        .unwrap();
    assert!(crate::images::decode_picture(&bytes).is_ok());
}

/// An app with one message `m` in the open channel.
fn app_with(reactions: Vec<Reaction>) -> App {
    let mut app = app();
    let mut m = message("m", "hi");
    m.reactions = reactions;
    let _ = app.chat.as_mut().unwrap().on_page(
        &c1(),
        MessagePage {
            messages: vec![m],
            has_more: false,
        },
        false,
    );
    app
}

fn reaction(tag: &str, emoji: &str, users: &[&str]) -> Reaction {
    Reaction {
        emoji: emoji.into(),
        users: users.iter().map(|u| UserId::new(*u)).collect(),
        tag: Some(tag.into()),
        pictures: vec![],
    }
}

#[test]
fn hovering_a_reaction_asks_who_and_joining_keeps_the_unnamed() {
    let mut app = app_with(vec![reaction("t1", "+1", &["someone-t1-0"])]);
    let id = MessageId::new("m");
    let _ = app.update(Msg::ReactionHover(id.clone(), "t1".into()));
    assert!(app.asking.contains(&(id.clone(), "t1".into())));

    let chat = app.chat.as_mut().unwrap();
    chat.toggle_reaction(&c1(), &id, "t1").unwrap();
    assert_eq!(reactions(chat), [(Some("t1".into()), 2, 0)]);
}

#[test]
fn pictures_of_one_emoji_in_other_files_are_all_kept() {
    let c = chat();
    let mut other = mock_picture("x");
    other.id = "att-other".into();
    let got = c.emoji_ref(&here(), "x", &[mock_picture("x"), other], false);
    let Some(EmojiRef::Sent { pictures, .. }) = got else {
        panic!("sent pictures");
    };
    assert_eq!(pictures.len(), 2);
}

#[test]
fn my_choice_of_an_emoji_does_not_join_anothers_picture() {
    let mut app = app_with(vec![reaction("tm", "<:ferris:fer>", &["mallory"])]);
    let chat = app.chat.as_mut().unwrap();
    let id = MessageId::new("m");
    let done = chat.toggle_reaction(&c1(), &id, "<:ferris:fer>").unwrap();
    assert_eq!((done.tag, done.added), (None, true));
    assert_eq!(
        reactions(chat),
        [(Some("tm".into()), 1, 0), (None, 1, 0)]
    );
    // The server says it is the same one after all: counted once, in that one.
    react(chat, "tm", "me", vec![], true);
    assert_eq!(reactions(chat), [(Some("tm".into()), 2, 0)]);
}

#[test]
fn an_unconfirmed_own_reaction_is_not_anothers() {
    let mut app = app_with(vec![]);
    let chat = app.chat.as_mut().unwrap();
    let id = MessageId::new("m");
    chat.toggle_reaction(&c1(), &id, "<:ferris:fer>").unwrap();
    react(chat, "t2", "bob", vec![], true);
    assert_eq!(reactions(chat), [(None, 1, 0), (Some("t2".into()), 1, 0)]);
    react(chat, "t1", "me", vec![], true);
    assert_eq!(
        reactions(chat),
        [(Some("t1".into()), 1, 0), (Some("t2".into()), 1, 0)]
    );
}
