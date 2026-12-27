// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Custom emoji of other communities (harmony-chat §2.16.6): what is offered, what is sent, how
//! it is drawn, and reactions told apart by their tag.

use std::sync::Arc;

use iced::widget::text_editor;

use crate::app::Dialog;
use crate::app::{App, Msg};
use crate::backend::*;
use crate::compose_keys::mention_popup_in;
use crate::expressions::{EmojiRef, ExprMsg, Pick, Resume, SendFrom};
use crate::mock::{MockBackend, mock_picture};
use crate::state::{Chat, Nav};
use crate::status::{CustomStatus, StatusEmoji, StatusMsg, UserStatus};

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
    assert!(
        loaded().needs_usable(&c1(), "hi :party_dice:"),
        "it could not be used when last asked"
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
fn a_name_refused_last_time_is_asked_about_once_more_and_then_sent() {
    for (now_sendable, expected) in [(true, "<:party_dice:dice>"), (false, ":party_dice:")] {
        let mut app = app();
        app.chat.as_mut().unwrap().set_usable(c1(), usable());
        app.composer = text_editor::Content::with_text(":party_dice:");
        let _ = app.update(Msg::Submit);
        assert_eq!(sent(&app), Vec::<String>::new());
        let mut groups = usable();
        groups[2].sendable = now_sendable;
        let _ = app.update(Msg::Expr(ExprMsg::Usable(
            c1(),
            Ok(groups),
            Some(Resume {
                from: SendFrom::Composer,
                text: app.composer.text(),
            }),
        )));
        assert_eq!(sent(&app), [expected]);
        assert!(
            (app.chat.as_ref().unwrap()).needs_usable(&c1(), ":party_dice:") != now_sendable,
            "the next send asks again only if it was refused"
        );
    }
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
    assert_eq!(reactions(chat), [(Some("tm".into()), 1, 0), (None, 1, 0)]);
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

fn refused(app: &mut App, done: crate::state::Toggled) {
    let err = Err(BackendError("there is no such reaction to join".into()));
    let _ = app.update(Msg::ReactionDone(c1(), MessageId::new("m"), done, err));
}

#[test]
fn a_refused_press_is_taken_back() {
    let pictures = vec![mock_picture("a")];
    let mut adas = reaction("t1", "<:ferris:fer>", &["ada"]);
    adas.pictures = pictures.clone();
    let mut app = app_with(vec![adas]);
    let done = crate::state::Toggled {
        emoji: "<:ferris:fer>".into(),
        tag: Some("t1".into()),
        added: true,
        pictures: pictures.clone(),
    };
    let _ = app.update(Msg::React(MessageId::new("m"), "t1".into()));
    // Ada takes hers back before mine arrives.
    react(app.chat.as_mut().unwrap(), "t1", "ada", vec![], false);
    refused(&mut app, done.clone());
    assert_eq!(reactions(app.chat.as_ref().unwrap()), []);

    // A refused removal comes back, pictures and all.
    let removal = crate::state::Toggled {
        added: false,
        ..done
    };
    refused(&mut app, removal);
    assert_eq!(
        reactions(app.chat.as_ref().unwrap()),
        [(Some("t1".into()), 1, 1)]
    );
}

#[test]
fn hostile_text_is_read_quickly() {
    let text = "<".repeat(400_000) + "> <:ferris:fer>";
    let start = std::time::Instant::now();
    let found: Vec<_> = crate::expressions::tokens(&text).collect();
    assert_eq!(found, [("ferris", "fer")]);
    // Looking through the rest at every `<` would take minutes; a busy machine takes seconds.
    let took = start.elapsed();
    assert!(took.as_secs() < 10, "{took:?}");
}

#[test]
fn a_time_of_day_is_no_name() {
    assert!(!crate::expressions::has_shortcode("at 12:30:45"));
    assert!(!crate::expressions::has_shortcode("a:bc:d"));
    assert!(crate::expressions::has_shortcode("12 :party:"));
}

#[tokio::test]
async fn a_list_that_takes_too_long_is_given_up() {
    let never = std::future::pending::<std::result::Result<(), BackendError>>();
    let limit = std::time::Duration::from_millis(10);
    assert!(crate::expressions::within(limit, never).await.is_err());
    assert!(crate::expressions::USABLE_WAIT.as_secs() <= 5);
}

/// An app with `n` messages, each with an emoji and a picture of its own.
fn app_with_pictures(n: usize) -> App {
    let mut app = app();
    let messages = (0..n)
        .map(|i| {
            let mut m = message(&format!("m{i}"), "<:x:x>");
            m.emoji_pictures = vec![Expression::emoji("x", "x", mock_picture(&format!("p{i}")))];
            m
        })
        .collect();
    let _ = app.chat.as_mut().unwrap().on_page(
        &c1(),
        MessagePage {
            messages,
            has_more: false,
        },
        false,
    );
    app
}

fn see(app: &mut App, i: usize, seen: bool) {
    let id = MessageId::new(format!("m{i}"));
    let _ = app.update(Msg::Expr(ExprMsg::Seen(false, id, seen)));
}

#[test]
fn pictures_are_fetched_for_messages_in_view_a_few_at_a_time() {
    let mut app = app_with_pictures(20);
    let before = app.images.emoji_loading();
    assert_eq!(app.emoji_refs(), []);
    for i in 0..9 {
        see(&mut app, i, true);
    }
    assert_eq!(app.emoji_refs().len(), 9);
    assert_eq!(app.images.emoji_loading(), 6, "had {before}");
    let first = app.emoji_refs()[0].key();
    let _ = app.update(Msg::ImageLoaded(first, Err("no".into())));
    assert_eq!(app.images.emoji_loading(), 6, "the next one began");
    see(&mut app, 0, false);
    assert_eq!(app.emoji_refs().len(), 8);
}

#[test]
fn the_picker_loads_the_groups_that_are_scrolled_to() {
    let mut app = app();
    app.chat.as_mut().unwrap().set_usable(c1(), usable());
    app.emoji_picker = Some(crate::expressions::Picker {
        target: crate::expressions::PickTarget::Composer,
        tab: crate::expressions::PickTab::Emoji,
        query: String::new(),
    });
    let asked = |app: &App, id: &str| {
        (app.emoji_refs().iter()).any(|r| matches!(r, EmojiRef::Community(_, e) if e == id))
    };
    assert!(!asked(&app, "fer"));
    let g2 = CommunityId::new("g2");
    let _ = app.update(Msg::Expr(ExprMsg::SeenGroup(g2)));
    assert!(asked(&app, "fer"));
    assert!(!asked(&app, "dice"));
}

// -- the emoji of a status ----------------------------------------------------

fn status_emoji(community: &str, id: &str) -> StatusEmoji {
    StatusEmoji::Custom {
        community: community.into(),
        id: id.into(),
        name: "ferris".into(),
        host: None,
    }
}

fn told_by(host: &str, community: &str, id: &str) -> StatusEmoji {
    let mut e = status_emoji(community, id);
    if let StatusEmoji::Custom { host: h, .. } = &mut e {
        *h = Some(host.into());
    }
    e
}

/// [`chat`] with the emoji of a second community.
fn two_communities() -> Chat {
    let mut c = chat();
    let mut detail = c.detail(&CommunityId::new("g1")).unwrap().clone();
    detail.community = community("g2");
    detail.expressions.emoji = vec![emoji("fer", "ferris")];
    c.set_detail(detail);
    c
}

#[test]
fn a_status_emoji_is_drawn_from_its_community_or_else_the_host_that_told() {
    let c = two_communities();
    let of = |e: StatusEmoji| c.status_emoji_ref(&e);
    let own = EmojiRef::Community(CommunityId::new("g2"), "fer".into());
    assert_eq!(of(told_by("b.example", "g2", "fer")), Some(own));
    assert_eq!(of(StatusEmoji::Unicode("x".into())), None);
    let asked = |scope: &str, id: &str| EmojiRef::Status(CommunityId::new(scope), id.into());
    // Not one of its emoji here: never under the key of the community's own.
    let other = of(told_by("b.example", "gone", "fer")).unwrap();
    assert_eq!(other, asked("b.example", "fer"));
    assert_eq!(other.key(), "status:b.example/fer");
    assert_eq!(of(status_emoji("gone", "fer")), Some(asked("gone", "fer")));
    assert_eq!(
        of(told_by("b.example", "g1", "new")),
        Some(asked("g1", "new"))
    );
}

#[test]
fn a_member_s_status_picture_is_drawn_and_a_far_one_is_said() {
    let mut app = app();
    app.chat = Some(two_communities());
    let emoji = told_by("b.example", "gone", "x");
    let chat = app.chat.as_ref().unwrap();
    assert!(crate::view::status_picture(&app, chat, &emoji, 14.0).is_none());
    let key = chat.status_emoji_ref(&emoji).unwrap().key();
    let mut png = std::io::Cursor::new(vec![]);
    image::RgbaImage::new(8, 8)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let decoded = crate::images::decode_picture(png.get_ref());
    let _ = app.update(Msg::ImageLoaded(key, decoded));
    let chat = app.chat.as_ref().unwrap();
    assert!(crate::view::status_picture(&app, chat, &emoji, 14.0).is_some());
    let mut far = community("g2");
    far.host = "far.example".into();
    let chat = app.chat.as_mut().unwrap();
    chat.set_communities(vec![community("g1"), far]);
    assert_eq!(chat.status_emoji_host(&emoji), None);
    assert_eq!(
        chat.status_emoji_host(&status_emoji("g2", "fer")),
        Some("far.example")
    );
    assert_eq!(chat.status_emoji_host(&status_emoji("g1", "own")), None);
}

#[test]
fn status_emoji_are_fetched_and_picked_with_their_own_community() {
    let mut app = app();
    app.chat = Some(two_communities());
    let asked = |app: &App, id: &str| {
        (app.emoji_refs().iter()).any(|r| matches!(r, EmojiRef::Community(_, e) if e == id))
    };
    assert!(!asked(&app, "fer"));
    let _ = app.update(Msg::OpenStatus);
    let _ = app.update(Msg::Status(StatusMsg::PickEmoji("<:ferris:fer>".into())));
    let Some(Dialog::Status(f)) = &app.dialog else {
        panic!("no status dialog");
    };
    assert_eq!(f.emoji, Some(status_emoji("g2", "fer")));
    assert!(asked(&app, "fer"), "the dialog's button");
    app.dialog = None;
    let status = UserStatus {
        custom: Some(CustomStatus {
            emoji: Some(status_emoji("g2", "fer")),
            text: String::new(),
            expires_at: None,
        }),
        activity: None,
    };
    let _ = app.update(Msg::Status(StatusMsg::Loaded(Ok(status))));
    assert!(asked(&app, "fer"), "the own panel");
}
