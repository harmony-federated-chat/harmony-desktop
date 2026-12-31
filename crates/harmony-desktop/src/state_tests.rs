// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use super::*;
use crate::backend::*;

const MIN: Millis = 60_000;
const DAY: Millis = 86_400_000;
/// 2026-03-10 12:00 UTC.
const T0: Millis = 1_773_144_000_000;

fn uid(s: &str) -> UserId {
    UserId::new(s)
}

fn user(id: &str) -> User {
    User {
        id: uid(id),
        name: id.to_owned(),
        handle: format!("{id}@example.org"),
        presence: Presence::Online,
        status: crate::status::UserStatus::default(),
        avatar: None,
        bot: false,
        persona: None,
    }
}

fn msg(id: &str, author: &str, ts: Millis) -> Message {
    Message {
        dropped_pictures: vec![],
        emoji_pictures: vec![],
        id: MessageId::new(id),
        channel: ChannelId::new("c1"),
        author: uid(author),
        content: format!("text {id}"),
        timestamp: ts,
        edited: false,
        reply_to: None,
        reactions: vec![],
        attachments: vec![],
        delivery: Delivery::Sent,
        device: None,
        sticker: None,
        thread: None,
        webhook: None,
        command: None,
    }
}

fn channel(id: &str) -> Channel {
    Channel {
        id: ChannelId::new(id),
        name: id.to_owned(),
        topic: String::new(),
        unread: 0,
        mentions: 0,
        slowmode: 0,
        kind: crate::backend::ChannelKind::Text,
        private: false,
    }
}

fn chat() -> Chat {
    let mut chat = Chat::new(user("me"));
    chat.set_communities(vec![
        Community {
            id: CommunityId::new("g1"),
            name: "One".into(),
            icon: None,
            banner: None,
            description: String::new(),
            host: String::new(),
        },
        Community {
            id: CommunityId::new("g2"),
            name: "Two".into(),
            icon: None,
            banner: None,
            description: String::new(),
            host: String::new(),
        },
    ]);
    for (g, chans) in [("g1", ["c1", "c2"]), ("g2", ["c3", "c4"])] {
        chat.set_detail(CommunityDetail {
            voice: vec![],
            community: Community {
                id: CommunityId::new(g),
                name: g.into(),
                icon: None,
                banner: None,
                description: String::new(),
                host: String::new(),
            },
            categories: vec![Category {
                id: CategoryId::new(format!("cat-{g}")),
                name: "Text".into(),
                channels: chans.iter().map(|c| channel(c)).collect(),
            }],
            roles: vec![],
            members: vec![],
            users: vec![user("ada"), user("bob")],
            perms: ModPerms::default(),
            owner: None,
            my_persona: None,
            expressions: Expressions::default(),
            integrations: Integrations::default(),
        });
    }
    chat.set_dms(vec![DmChannel {
        host: None,
        id: ChannelId::new("d1"),
        participants: vec![user("ada")],
        group: false,
        name: None,
        unread: 0,
        last_activity: T0,
        status: crate::backend::DmStatus::Open,
        pending: vec![],
        my_persona: None,
    }]);
    chat
}

fn open(chat: &mut Chat, g: &str, c: &str) {
    chat.select_channel(&CommunityId::new(g), &ChannelId::new(c));
}

fn incoming(chat: &mut Chat, channel: &str, author: &str, content: &str, id: &str) -> Vec<Effect> {
    let mut m = msg(id, author, T0);
    m.channel = ChannelId::new(channel);
    m.content = content.to_owned();
    chat.on_event(Event::MessageNew(m), T0)
}

// ---- time formatting ----

#[test]
fn civil_dates() {
    assert_eq!(civil_from_days(0), (1970, 1, 1));
    assert_eq!(civil_from_days(day_number(T0, 0)), (2026, 3, 10));
    assert_eq!(civil_from_days(-1), (1969, 12, 31));
}

#[test]
fn day_number_respects_offset() {
    // 23:30 UTC is already the next day at UTC+2.
    let ts = T0 + 11 * 60 * MIN + 30 * MIN;
    assert_eq!(day_number(ts, 0) + 1, day_number(ts, 120));
}

#[test]
fn day_labels() {
    let today = day_number(T0, 0);
    assert_eq!(format_day(today, today), "Today");
    assert_eq!(format_day(today - 1, today), "Yesterday");
    assert_eq!(format_day(today - 3, today), "7 March 2026");
}

#[test]
fn clock_format() {
    assert_eq!(format_time(T0 + 5 * MIN, 0), "12:05");
    assert_eq!(format_time(T0, 120), "14:00");
}

// ---- grouping ----

#[test]
fn groups_same_author_within_window() {
    let ms = vec![
        msg("1", "ada", T0),
        msg("2", "ada", T0 + MIN),
        msg("3", "bob", T0 + 2 * MIN),
    ];
    let items = group_messages(&ms, 0);
    assert_eq!(
        items,
        vec![
            Item::Day(day_number(T0, 0)),
            Item::Message {
                index: 0,
                header: true
            },
            Item::Message {
                index: 1,
                header: false
            },
            Item::Message {
                index: 2,
                header: true
            },
        ]
    );
}

#[test]
fn call_lines_sit_in_time_order_among_the_messages_and_break_author_groups() {
    use crate::calls::CallLine;
    let line = |id: &str, at| CallLine {
        id: id.into(),
        timestamp: at,
        text: "Call, 5 minutes".into(),
    };
    let ms = vec![
        msg("1", "ada", T0),
        msg("2", "ada", T0 + 2 * MIN),
        msg("3", "ada", T0 + 4 * MIN),
    ];
    // One call between the first and second message, one after the last; one on the day before.
    let calls = vec![
        line("old", T0 - DAY),
        line("a", T0 + MIN),
        line("b", T0 + 5 * MIN),
    ];
    let items = group_timeline(&ms, &calls, 0);
    let (d0, d1) = (day_number(T0 - DAY, 0), day_number(T0, 0));
    assert_eq!(
        items,
        vec![
            Item::Day(d0),
            Item::Call { index: 0 },
            Item::Day(d1),
            Item::Message {
                index: 0,
                header: true
            },
            Item::Call { index: 1 },
            // A call line between two messages of one author starts a new group.
            Item::Message {
                index: 1,
                header: true
            },
            Item::Message {
                index: 2,
                header: false
            },
            Item::Call { index: 2 },
        ]
    );
    // Only calls: still a day and the line.
    assert_eq!(
        group_timeline(&[], &calls[1..2], 0),
        vec![Item::Day(d1), Item::Call { index: 0 }]
    );
}

#[test]
fn call_lines_outside_the_loaded_window_wait_for_their_page() {
    let line = |id: &str, at| crate::calls::CallLine {
        id: id.into(),
        timestamp: at,
        text: "Call, 5 minutes".into(),
    };
    let ms = vec![msg("1", "ada", T0), msg("2", "ada", T0 + 2 * MIN)];
    let calls = vec![
        line("old", T0 - DAY),
        line("a", T0 + MIN),
        line("new", T0 + 5 * MIN),
    ];
    let shown = |older, newer| -> Vec<usize> {
        group_timeline_in(&ms, &calls, 0, older, newer, &|_| false)
            .into_iter()
            .filter_map(|i| match i {
                Item::Call { index } => Some(index),
                _ => None,
            })
            .collect()
    };
    assert_eq!(shown(false, false), vec![0, 1, 2]);
    assert_eq!(
        shown(true, false),
        vec![1, 2],
        "older ones are above the page"
    );
    assert_eq!(
        shown(false, true),
        vec![0, 1],
        "newer ones are below the window"
    );
    assert_eq!(shown(true, true), vec![1]);
}

#[test]
fn new_header_after_long_gap_reply_and_day_change() {
    let mut reply = msg("3", "ada", T0 + 11 * MIN);
    reply.reply_to = Some(ReplyRef {
        id: "1".into(),
        author: uid("bob"),
        snippet: "x".into(),
        webhook: false,
    });
    let ms = vec![
        msg("1", "ada", T0),
        msg("2", "ada", T0 + 10 * MIN),
        reply,
        msg("4", "ada", T0 + DAY),
    ];
    let items = group_messages(&ms, 0);
    let headers: Vec<bool> = items
        .iter()
        .filter_map(|i| match i {
            Item::Message { header, .. } => Some(*header),
            Item::Day(_) | Item::Call { .. } | Item::Blocked { .. } => None,
        })
        .collect();
    assert_eq!(headers, vec![true, true, true, true]);
    assert_eq!(
        items.iter().filter(|i| matches!(i, Item::Day(_))).count(),
        2
    );
}

// ---- timeline: pagination ----

#[test]
fn initial_page_then_older_page_prepends() {
    let mut t = Timeline::default();
    assert_eq!(
        t.begin_load_older(),
        None,
        "nothing to page before the first load"
    );
    t.apply_initial(MessagePage {
        messages: vec![msg("3", "a", T0), msg("4", "a", T0)],
        has_more: true,
    });
    assert_eq!(t.begin_load_older(), Some("3".into()));
    assert_eq!(t.begin_load_older(), None, "a request is already in flight");
    t.apply_older(MessagePage {
        messages: vec![msg("1", "a", T0), msg("2", "a", T0)],
        has_more: false,
    });
    let ids: Vec<_> = t.messages.iter().map(|m| m.id.0.as_str()).collect();
    assert_eq!(ids, ["1", "2", "3", "4"]);
    assert_eq!(t.begin_load_older(), None, "no more history");
}

#[test]
fn older_page_skips_duplicates() {
    let mut t = Timeline::default();
    t.apply_initial(MessagePage {
        messages: vec![msg("2", "a", T0)],
        has_more: true,
    });
    t.begin_load_older();
    t.apply_older(MessagePage {
        messages: vec![msg("1", "a", T0), msg("2", "a", T0)],
        has_more: true,
    });
    assert_eq!(t.messages.len(), 2);
}

#[test]
fn failed_older_load_can_retry() {
    let mut t = Timeline::default();
    t.apply_initial(MessagePage {
        messages: vec![msg("2", "a", T0)],
        has_more: true,
    });
    t.begin_load_older();
    t.older_failed();
    assert!(t.begin_load_older().is_some());
}

// ---- timeline: optimistic send ----

#[test]
fn optimistic_send_reconciles_in_place() {
    let mut t = Timeline::default();
    t.apply_initial(MessagePage {
        messages: vec![msg("1", "a", T0)],
        has_more: false,
    });
    let mut local = msg("local-1", "me", T0 + MIN);
    local.delivery = Delivery::Sending;
    t.push_pending(local);
    let mut sent = msg("srv-9", "me", T0 + MIN + 5);
    sent.content = "text local-1".into();
    t.reconcile(&"local-1".into(), sent);
    assert_eq!(t.messages.len(), 2);
    assert_eq!(t.messages[1].id, MessageId::new("srv-9"));
    assert_eq!(t.messages[1].delivery, Delivery::Sent);
}

#[test]
fn event_before_reconcile_does_not_duplicate() {
    let mut t = Timeline::default();
    let mut local = msg("local-1", "me", T0);
    local.delivery = Delivery::Sending;
    t.push_pending(local);
    assert!(t.push_incoming(msg("srv-9", "me", T0)));
    t.reconcile(&"local-1".into(), msg("srv-9", "me", T0));
    assert_eq!(t.messages.len(), 1);
    assert_eq!(t.messages[0].id, MessageId::new("srv-9"));
}

#[test]
fn failed_send_is_marked_and_retriable() {
    let mut t = Timeline::default();
    let mut local = msg("local-1", "me", T0);
    local.delivery = Delivery::Sending;
    t.push_pending(local);
    t.mark_failed(&"local-1".into(), "offline".into());
    assert_eq!(t.messages[0].delivery, Delivery::Failed("offline".into()));
    t.restart_send(&"local-1".into());
    assert_eq!(t.messages[0].delivery, Delivery::Sending);
}

#[test]
fn incoming_duplicate_ignored() {
    let mut t = Timeline::default();
    assert!(t.push_incoming(msg("1", "a", T0)));
    assert!(!t.push_incoming(msg("1", "a", T0)));
}

#[test]
fn edit_and_delete() {
    let mut t = Timeline::default();
    t.push_incoming(msg("1", "a", T0));
    t.edit(&"1".into(), "new".into());
    assert_eq!(t.messages[0].content, "new");
    assert!(t.messages[0].edited);
    t.delete(&"1".into());
    assert!(t.messages.is_empty());
}

// ---- reactions ----

#[test]
fn reaction_toggle_adds_then_removes() {
    let mut t = Timeline::default();
    t.push_incoming(msg("1", "a", T0));
    assert_eq!(
        t.toggle_reaction(&"1".into(), "+1", &uid("me"))
            .map(|t| t.added),
        Some(true)
    );
    assert_eq!(
        t.messages[0].reactions,
        vec![Reaction {
            pictures: vec![],
            tag: None,
            emoji: "+1".into(),
            users: vec![uid("me")]
        }]
    );
    t.apply_reaction(&"1".into(), "+1", &uid("bob"), true);
    assert_eq!(t.messages[0].reactions[0].users.len(), 2);
    assert_eq!(
        t.toggle_reaction(&"1".into(), "+1", &uid("me"))
            .map(|t| t.added),
        Some(false)
    );
    assert_eq!(t.messages[0].reactions[0].users, vec![uid("bob")]);
    t.apply_reaction(&"1".into(), "+1", &uid("bob"), false);
    assert!(
        t.messages[0].reactions.is_empty(),
        "empty reactions disappear"
    );
}

#[test]
fn reaction_event_is_idempotent() {
    let mut t = Timeline::default();
    t.push_incoming(msg("1", "a", T0));
    t.apply_reaction(&"1".into(), "x", &uid("bob"), true);
    t.apply_reaction(&"1".into(), "x", &uid("bob"), true);
    assert_eq!(t.messages[0].reactions[0].users.len(), 1);
}

// ---- navigation and unread ----

#[test]
fn incoming_in_other_channel_counts_unread_and_mentions() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    incoming(&mut c, "c3", "ada", "hello", "m1");
    incoming(&mut c, "c3", "ada", "hey <@me> look", "m2");
    let ch = c.channel(&ChannelId::new("c3")).unwrap();
    assert_eq!((ch.unread, ch.mentions), (2, 1));
    assert_eq!(c.community_badge(&CommunityId::new("g2"), 0), (2, 1));
    assert_eq!(c.community_badge(&CommunityId::new("g1"), 0), (0, 0));
}

fn empty_page() -> MessagePage {
    MessagePage {
        messages: vec![],
        has_more: false,
    }
}

#[test]
fn a_channel_in_an_unfolded_extra_lane_is_read_like_the_open_one() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    incoming(&mut c, "c3", "ada", "before", "m0");
    let c3 = ChannelId::new("c3");
    // Unfolding it opens it: unread clears, its messages load.
    let fx = c.set_watching([c3.clone()].into());
    assert!(fx.contains(&Effect::LoadMessages {
        channel: c3.clone(),
        before: None
    }));
    assert_eq!(c.channel(&c3).unwrap().unread, 0);
    c.on_page(&c3, empty_page(), false);
    let fx = incoming(&mut c, "c3", "ada", "hi", "m1");
    assert!(fx.contains(&Effect::MarkRead {
        channel: c3.clone(),
        up_to: "m1".into()
    }));
    assert_eq!(c.channel(&c3).unwrap().unread, 0);
    // Folded: nothing is marked read, the unread count (the strip's dot) grows.
    assert!(c.set_watching(HashSet::new()).is_empty());
    let fx = incoming(&mut c, "c3", "ada", "again", "m2");
    assert!(fx.is_empty());
    assert!(c.has_news(&c3));
    // Unfolded again: read up to the newest.
    let fx = c.set_watching([c3.clone()].into());
    assert!(fx.contains(&Effect::MarkRead {
        channel: c3.clone(),
        up_to: "m2".into()
    }));
    assert!(!c.has_news(&c3));
}

#[test]
fn a_message_sent_in_a_watched_channel_is_marked_read_and_found_by_its_channel() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    let c3 = ChannelId::new("c3");
    c.set_watching([c3.clone()].into());
    c.on_page(&c3, empty_page(), false);
    let out = c.send_in(&c3, "hello", None, vec![], T0).unwrap();
    assert_eq!(out.channel, c3);
    assert_eq!(c.channel_of_message(&out.client_id), Some(c3.clone()));
    // The open channel's timeline got nothing.
    assert!(
        c.timeline(&"c1".into())
            .is_none_or(|t| t.messages.is_empty())
    );
}

#[test]
fn own_messages_never_count_as_unread() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    incoming(&mut c, "c2", "me", "from another device", "m1");
    assert_eq!(c.channel(&ChannelId::new("c2")).unwrap().unread, 0);
}

#[test]
fn selecting_clears_unread_and_requests_history_and_read_marker() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    incoming(&mut c, "c2", "ada", "hello", "m1");
    let fx = c.select_channel(&CommunityId::new("g1"), &ChannelId::new("c2"));
    assert_eq!(c.channel(&ChannelId::new("c2")).unwrap().unread, 0);
    assert!(fx.contains(&Effect::LoadMessages {
        channel: "c2".into(),
        before: None
    }));
    // The page arrives later; only then is there something to mark read.
    let fx = c.on_page(
        &"c2".into(),
        MessagePage {
            messages: vec![msg("a", "ada", T0), msg("b", "ada", T0)],
            has_more: false,
        },
        false,
    );
    assert!(fx.contains(&Effect::MarkRead {
        channel: "c2".into(),
        up_to: "b".into()
    }));
}

#[test]
fn incoming_in_open_channel_appends_and_marks_read() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    c.on_page(
        &"c1".into(),
        MessagePage {
            messages: vec![],
            has_more: false,
        },
        false,
    );
    let fx = incoming(&mut c, "c1", "ada", "hi", "m1");
    assert_eq!(c.timeline(&"c1".into()).unwrap().messages.len(), 1);
    assert!(fx.contains(&Effect::MarkRead {
        channel: "c1".into(),
        up_to: "m1".into()
    }));
    assert_eq!(c.channel(&ChannelId::new("c1")).unwrap().unread, 0);
}

#[test]
fn dm_unread_counts_and_home_badge() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    incoming(&mut c, "d1", "ada", "psst", "m1");
    assert_eq!(c.dm_unread_total(0), 1);
    c.select_dm(&"d1".into());
    assert_eq!(c.dm_unread_total(0), 0);
    assert_eq!(c.nav, Nav::Dm("d1".into()));
}

#[test]
fn navigation_state() {
    let mut c = chat();
    assert_eq!(c.nav, Nav::Home);
    open(&mut c, "g2", "c4");
    assert_eq!(c.nav, Nav::Channel("g2".into(), "c4".into()));
    c.go_home();
    assert_eq!(c.nav, Nav::Home);
    // Selecting a community remembers the last channel and defaults to the first.
    let fx = c.select_community(&"g1".into());
    assert_eq!(c.nav, Nav::Channel("g1".into(), "c1".into()));
    assert!(!fx.is_empty());
    c.select_community(&"g2".into());
    assert_eq!(c.nav, Nav::Channel("g2".into(), "c4".into()));
}

#[test]
fn category_collapse_toggles() {
    let mut c = chat();
    let id = CategoryId::new("cat-g1");
    assert!(!c.is_collapsed(&id));
    c.toggle_category(&id);
    assert!(c.is_collapsed(&id));
    c.toggle_category(&id);
    assert!(!c.is_collapsed(&id));
}

// ---- sending through Chat ----

#[test]
fn send_creates_optimistic_message_with_reply_snippet() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    c.on_page(
        &"c1".into(),
        MessagePage {
            messages: vec![msg("1", "ada", T0)],
            has_more: false,
        },
        false,
    );
    let out = c
        .send("  hello  ", Some("1".into()), vec![], T0 + MIN)
        .unwrap();
    assert_eq!(out.content, "hello");
    assert_eq!(out.reply_to, Some("1".into()));
    let t = c.timeline(&"c1".into()).unwrap();
    let m = t.messages.last().unwrap();
    assert_eq!(m.id, out.client_id);
    assert_eq!(m.delivery, Delivery::Sending);
    assert_eq!(m.reply_to.as_ref().unwrap().author, uid("ada"));
    assert_eq!(m.reply_to.as_ref().unwrap().snippet, "text 1");
}

#[test]
fn empty_send_without_attachments_is_ignored() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    assert!(c.send("   \n ", None, vec![], T0).is_none());
    let att = Attachment {
        id: "att1".into(),
        name: "a.png".into(),
        size: 3,
        mime: "image/png".into(),
    };
    assert!(c.send("", None, vec![att], T0).is_some());
}

#[test]
fn send_result_reconciles_or_fails() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    let a = c.send("one", None, vec![], T0).unwrap();
    let b = c.send("two", None, vec![], T0).unwrap();
    assert_ne!(a.client_id, b.client_id);
    let mut stored = msg("srv-1", "me", T0);
    stored.content = "one".into();
    let fx = c.send_result(&a.channel, &a.client_id, Ok(stored));
    assert!(fx.contains(&Effect::MarkRead {
        channel: "c1".into(),
        up_to: "srv-1".into()
    }));
    c.send_result(&b.channel, &b.client_id, Err(BackendError("boom".into())));
    let t = c.timeline(&"c1".into()).unwrap();
    assert_eq!(t.messages[0].id, MessageId::new("srv-1"));
    assert_eq!(t.messages[1].delivery, Delivery::Failed("boom".into()));
}

/// The host's own message event may come before the answer to the send, or instead of it.
#[test]
fn a_sent_message_is_shown_once_and_keeps_its_name() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    let out = c.send("one", None, vec![], T0).unwrap();
    // 16 random bytes in base64url, the same for every try.
    let name = out.client_id.0.strip_prefix("local-").unwrap().to_owned();
    assert_eq!(name.len(), 22, "{name}");
    let other = c.send("two", None, vec![], T0).unwrap();
    assert_ne!(out.client_id, other.client_id);
    let mut stored = msg("srv-1", "me", T0);
    stored.content = "one".into();
    c.on_event(
        Event::MessageEcho {
            channel: out.channel.clone(),
            client_id: out.client_id.clone(),
        },
        T0,
    );
    c.on_event(Event::MessageNew(stored.clone()), T0);
    let ids = |c: &Chat| -> Vec<String> {
        let t = c.timeline(&"c1".into()).unwrap();
        t.messages.iter().map(|m| m.id.0.clone()).collect()
    };
    assert_eq!(ids(&c), [other.client_id.0.clone(), "srv-1".into()]);
    // The answer is lost: nothing is left to send again.
    c.send_result(
        &out.channel,
        &out.client_id,
        Err(BackendError("lost".into())),
    );
    assert_eq!(ids(&c).len(), 2);
    assert!(c.retry(&out.channel, &out.client_id).is_none());
}

// ---- typing ----

#[test]
fn typing_expires_and_ignores_self() {
    let mut c = chat();
    c.on_event(
        Event::Typing {
            channel: "c1".into(),
            user: uid("ada"),
        },
        T0,
    );
    c.on_event(
        Event::Typing {
            channel: "c1".into(),
            user: uid("me"),
        },
        T0,
    );
    assert_eq!(
        c.typing_names(&"c1".into(), T0 + 1_000),
        vec!["ada".to_owned()]
    );
    assert!(c.typing_names(&"c1".into(), T0 + 10_000).is_empty());
}

#[test]
fn incoming_message_clears_that_users_typing() {
    let mut c = chat();
    c.on_event(
        Event::Typing {
            channel: "c1".into(),
            user: uid("ada"),
        },
        T0,
    );
    incoming(&mut c, "c1", "ada", "done", "m1");
    assert!(c.typing_names(&"c1".into(), T0).is_empty());
}

#[test]
fn own_typing_is_throttled() {
    let mut c = chat();
    assert!(c.should_send_typing(T0));
    assert!(!c.should_send_typing(T0 + 1_000));
    // The host allows one typing notice per 5 s per channel (chat spec §7); stay clear of it.
    assert!(!c.should_send_typing(T0 + 5_000));
    assert!(c.should_send_typing(T0 + 5_500));
}

#[test]
fn a_typing_notice_stays_visible_until_the_next_one_arrives() {
    // Notices are valid 8 s (chat spec §2.10) and come every 5.5 s, so the indicator doesn't flicker.
    const { assert!(TYPING_TTL_MS >= 8_000) };
    const { assert!(TYPING_SEND_INTERVAL_MS + 2_000 <= TYPING_TTL_MS) };
}

#[test]
fn typing_text_variants() {
    assert_eq!(typing_text(&[]), None);
    assert_eq!(typing_text(&["ada".into()]).unwrap(), "ada is typing...");
    assert_eq!(
        typing_text(&["ada".into(), "bob".into()]).unwrap(),
        "ada and bob are typing..."
    );
    assert_eq!(
        typing_text(&["a".into(), "b".into(), "c".into()]).unwrap(),
        "Several people are typing..."
    );
}

// ---- presence ----

#[test]
fn presence_events_update_users() {
    let mut c = chat();
    c.on_event(
        Event::PresenceChanged {
            user: uid("ada"),
            presence: Presence::Offline,
        },
        T0,
    );
    assert_eq!(c.user(&uid("ada")).unwrap().presence, Presence::Offline);
}

// ---- quick switcher ----

#[test]
fn switcher_matches_channels_communities_and_dms() {
    let c = chat();
    let hits = c.switcher_results("c3");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].label, "c3");
    let all = c.switcher_results("");
    assert!(all.len() >= 5);
    let ada = c.switcher_results("ada");
    assert!(ada.iter().any(|h| matches!(h.target, Nav::Dm(_))));
}

#[test]
fn empty_search_lists_recent_visits_without_the_current_one() {
    let mut c = chat();
    assert!(c.switcher_results("").len() >= 5);
    c.visit(|c| c.select_channel(&CommunityId::new("g1"), &ChannelId::new("c1")));
    c.visit(|c| c.select_channel(&CommunityId::new("g1"), &ChannelId::new("c2")));
    c.visit(|c| c.select_channel(&CommunityId::new("g2"), &ChannelId::new("c3")));
    let hits = c.switcher_results("");
    let ids: Vec<_> = hits.iter().map(|h| h.target.clone()).collect();
    assert_eq!(
        ids,
        vec![
            Nav::Channel(CommunityId::new("g1"), ChannelId::new("c2")),
            Nav::Channel(CommunityId::new("g1"), ChannelId::new("c1")),
        ]
    );
    assert_eq!(hits[1].context, "g1");
    // A query still searches everything.
    assert_eq!(c.switcher_results("c3").len(), 1);
}

// ---- member list ----

#[test]
fn member_groups_by_hoisted_role_then_online_then_offline() {
    let mut c = Chat::new(user("me"));
    let role = |id: &str, rank, hoisted| Role {
        id: RoleId::new(id),
        name: id.to_owned(),
        color: Some([1, 2, 3]),
        rank,
        hoisted,
        mentionable: false,
    };
    let mut users = vec![user("zed"), user("amy"), user("bo"), user("cy")];
    users[3].presence = Presence::Offline; // cy is an offline admin
    c.set_detail(CommunityDetail {
        voice: vec![],
        community: Community {
            id: "g1".into(),
            name: "One".into(),
            icon: None,
            banner: None,
            description: String::new(),
            host: String::new(),
        },
        categories: vec![],
        roles: vec![role("member", 1, false), role("admin", 3, true)],
        members: vec![
            Member {
                user: uid("zed"),
                roles: vec!["admin".into()],
                nick: None,
            },
            Member {
                user: uid("amy"),
                roles: vec!["member".into()],
                nick: None,
            },
            Member {
                user: uid("bo"),
                roles: vec!["admin".into()],
                nick: None,
            },
            Member {
                user: uid("cy"),
                roles: vec!["admin".into()],
                nick: None,
            },
        ],
        users,
        perms: ModPerms::default(),
        owner: None,
        my_persona: None,
        expressions: Expressions::default(),
        integrations: Integrations::default(),
    });
    let groups = c.member_groups(&"g1".into());
    let shape: Vec<(String, Vec<String>)> = groups
        .iter()
        .map(|g| {
            (
                g.title.clone(),
                g.members.iter().map(|u| u.0.clone()).collect(),
            )
        })
        .collect();
    assert_eq!(
        shape,
        vec![
            ("admin".to_owned(), vec!["bo".to_owned(), "zed".to_owned()]),
            ("Online".to_owned(), vec!["amy".to_owned()]),
            ("Offline".to_owned(), vec!["cy".to_owned()]),
        ]
    );
}

#[test]
fn a_member_is_grouped_under_their_highest_hoisted_role_even_below_an_unhoisted_one() {
    let mut c = Chat::new(user("me"));
    let role = |id: &str, rank, hoisted, color| Role {
        id: RoleId::new(id),
        name: id.to_owned(),
        color,
        rank,
        hoisted,
        mentionable: false,
    };
    c.set_detail(CommunityDetail {
        voice: vec![],
        community: Community {
            id: "g1".into(),
            name: "One".into(),
            icon: None,
            banner: None,
            description: String::new(),
            host: String::new(),
        },
        categories: vec![],
        roles: vec![
            // "vip" is the highest role but is not shown separately and has no colour.
            role("vip", 5, false, None),
            role("staff", 3, true, Some([10, 20, 30])),
            role("helper", 2, false, Some([40, 50, 60])),
        ],
        members: vec![
            Member {
                user: uid("amy"),
                roles: vec!["vip".into(), "staff".into()],
                nick: None,
            },
            Member {
                user: uid("bo"),
                roles: vec!["helper".into()],
                nick: None,
            },
            Member {
                user: uid("cy"),
                roles: vec![],
                nick: None,
            },
        ],
        users: vec![user("amy"), user("bo"), user("cy")],
        perms: ModPerms::default(),
        owner: None,
        my_persona: None,
        expressions: Expressions::default(),
        integrations: Integrations::default(),
    });
    let g: CommunityId = "g1".into();
    let shape: Vec<(String, Vec<String>)> = c
        .member_groups(&g)
        .iter()
        .map(|g| {
            (
                g.title.clone(),
                g.members.iter().map(|u| u.0.clone()).collect(),
            )
        })
        .collect();
    assert_eq!(
        shape,
        vec![
            ("staff".to_owned(), vec!["amy".to_owned()]),
            ("Online".to_owned(), vec!["bo".to_owned(), "cy".to_owned()]),
        ]
    );
    // Names take the colour of the highest role that has one, hoisted or not.
    assert_eq!(c.role_color(&g, &uid("amy")), Some([10, 20, 30]));
    assert_eq!(c.role_color(&g, &uid("bo")), Some([40, 50, 60]));
    assert_eq!(c.role_color(&g, &uid("cy")), None);
}

#[test]
fn relative_time_labels() {
    assert_eq!(format_ago(T0 + 20_000, T0), "just now");
    assert_eq!(format_ago(T0 + 5 * MIN, T0), "5 minutes ago");
    assert_eq!(format_ago(T0 + 61 * MIN, T0), "1 hour ago");
    assert_eq!(format_ago(T0 + 3 * DAY, T0), "3 days ago");
}

#[test]
fn a_changed_dm_list_asks_for_a_reload_and_notices_change_no_chat_state() {
    let mut c = chat();
    assert_eq!(c.on_event(Event::DmsChanged, T0), vec![Effect::LoadDms]);
    assert!(c.on_event(Event::Notice("hi".into()), T0).is_empty());
    assert!(c.on_event(Event::SessionEnded("bye".into()), T0).is_empty());
}

#[test]
fn a_message_request_asks_for_a_reload_of_the_lists() {
    let mut c = chat();
    assert_eq!(
        c.on_event(Event::DmRequestsChanged, T0),
        vec![Effect::LoadDms]
    );
}

#[test]
fn reloaded_dms_keep_their_timelines_and_add_the_new_people() {
    let mut c = chat();
    let before = c.dms.len();
    let mut dms = c.dms.clone();
    dms.push(DmChannel {
        host: None,
        id: ChannelId::new("dm-new"),
        participants: vec![user("newcomer")],
        group: false,
        name: None,
        unread: 1,
        last_activity: T0,
        status: crate::backend::DmStatus::Open,
        pending: vec![],
        my_persona: None,
    });
    c.set_dms(dms);
    assert_eq!(c.dms.len(), before + 1);
    assert_eq!(c.user_name(&uid("newcomer")), "newcomer");
}

#[test]
fn a_message_that_becomes_readable_replaces_its_placeholder_without_an_edit_mark() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    let mut waiting = msg("m1", "ada", T0);
    waiting.content = "Waiting for the keys".into();
    waiting.delivery = Delivery::Problem("cannot be read yet".into());
    c.on_event(Event::MessageNew(waiting), T0);
    let mut readable = msg("m1", "ada", T0);
    readable.content = "the real text".into();
    c.on_event(Event::MessageReplaced(readable), T0);
    let m = c
        .timeline(&ChannelId::new("c1"))
        .unwrap()
        .get(&MessageId::new("m1"))
        .unwrap();
    assert_eq!(m.content, "the real text");
    assert_eq!(m.delivery, Delivery::Sent);
    assert!(!m.edited);
}

// ---- reactions: who reacted ----

fn placeholders(n: usize) -> Vec<UserId> {
    (0..n).map(|i| uid(&format!("someone-tag-{i}"))).collect()
}

#[test]
fn a_named_reactor_replaces_a_placeholder_instead_of_adding_to_the_count() {
    let mut t = Timeline::default();
    let mut m = msg("1", "a", T0);
    m.reactions = vec![Reaction {
        pictures: vec![],
        tag: None,
        emoji: "x".into(),
        users: placeholders(2),
    }];
    t.push_incoming(m);
    assert!(t.messages[0].reactions[0].unresolved());
    t.apply_reaction(&"1".into(), "x", &uid("bob"), true);
    assert_eq!(t.messages[0].reactions[0].users.len(), 2);
    // Someone leaves whom we never named: the other placeholder goes.
    t.apply_reaction(&"1".into(), "x", &uid("zed"), false);
    assert_eq!(t.messages[0].reactions[0].users, vec![uid("bob")]);
}

#[test]
fn fetched_reactors_replace_the_placeholders_and_are_named() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    let mut m = msg("1", "ada", T0);
    m.reactions = vec![Reaction {
        pictures: vec![],
        tag: None,
        emoji: "x".into(),
        users: placeholders(2),
    }];
    c.on_page(
        &"c1".into(),
        MessagePage {
            messages: vec![m],
            has_more: false,
        },
        false,
    );
    let carol = user("carol");
    c.set_reactors(
        &"c1".into(),
        &"1".into(),
        "x",
        vec![carol.clone(), user("bob")],
    );
    let r = &c.timeline(&"c1".into()).unwrap().messages[0].reactions[0];
    assert_eq!(r.users, vec![uid("carol"), uid("bob")]);
    assert!(!r.unresolved());
    assert_eq!(c.user_name(&uid("carol")), "carol");
}

#[test]
fn reaction_names_say_you_for_me() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    let r = Reaction {
        pictures: vec![],
        tag: None,
        emoji: "x".into(),
        users: vec![uid("me"), uid("bob"), uid("someone-t-0")],
    };
    assert_eq!(c.reactor_names(&c.nav, &r), "You, bob and 1 other");
    let r = Reaction {
        pictures: vec![],
        tag: None,
        emoji: "x".into(),
        users: vec![uid("bob")],
    };
    assert_eq!(c.reactor_names(&c.nav, &r), "bob");
}

// ---- leaving a community ----

fn removed(community: &str, reason: &str) -> Event {
    Event::CommunityRemoved {
        community: community.into(),
        reason: reason.to_owned(),
    }
}

#[test]
fn a_removed_community_leaves_the_sidebar_and_the_open_one_goes_home() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    let fx = c.on_event(removed("g1", "kicked"), T0);
    assert!(fx.is_empty());
    assert_eq!(c.nav, Nav::Home);
    assert_eq!(c.communities.len(), 1);
    assert!(c.detail(&"g1".into()).is_none());
}

#[test]
fn removing_a_community_that_is_not_open_keeps_the_view() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    c.on_event(removed("g2", "kicked"), T0);
    assert_eq!(c.nav, Nav::Channel("g1".into(), "c1".into()));
    assert_eq!(c.communities.len(), 1);
    assert!(c.channel(&"c3".into()).is_none());
}

#[test]
fn a_deleted_community_goes_from_the_rail_and_its_folder_and_the_view_goes_home() {
    let mut c = chat();
    let f = folder_of_both(&mut c);
    open(&mut c, "g1", "c1");
    let fx = c.on_event(
        Event::CommunityDeleted {
            community: "g1".into(),
            name: "One".into(),
        },
        T0,
    );
    assert!(fx.is_empty());
    assert_eq!(c.nav, Nav::Home);
    assert!(c.detail(&"g1".into()).is_none());
    assert_eq!(c.rail.folder(&f).unwrap().communities, ["g2".into()]);
    c.remove_community(&"g2".into());
    assert!(c.rail.folder(&f).is_none(), "an empty folder goes away");
}

#[test]
fn deleting_a_community_that_is_not_open_keeps_the_view() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    c.remove_community(&"g2".into());
    assert_eq!(c.nav, Nav::Channel("g1".into(), "c1".into()));
    assert_eq!(c.communities.len(), 1);
}

#[test]
fn a_renamed_community_shows_its_new_name_after_the_update_event() {
    let mut c = chat();
    let fx = c.on_event(Event::CommunityChanged("g1".into()), T0);
    assert!(fx.contains(&Effect::LoadCommunity("g1".into())));
    let mut d = c.detail(&"g1".into()).unwrap().clone();
    d.community.name = "Renamed".into();
    d.community.description = "About us".into();
    c.set_detail(d);
    let shown = c.communities.iter().find(|x| x.id == "g1".into()).unwrap();
    assert_eq!(shown.name, "Renamed");
    assert_eq!(
        c.detail(&"g1".into()).unwrap().community.description,
        "About us"
    );
}

// ---- catching up ----

fn page(ids: &[(&str, Millis)]) -> MessagePage {
    MessagePage {
        messages: ids.iter().map(|(i, t)| msg(i, "ada", *t)).collect(),
        has_more: true,
    }
}

#[test]
fn a_catch_up_page_adds_missed_messages_in_order_without_duplicates() {
    let mut t = Timeline::default();
    t.apply_initial(page(&[("1", T0), ("2", T0 + MIN)]));
    t.push_pending({
        let mut m = msg("local-1", "me", T0 + 9 * MIN);
        m.delivery = Delivery::Sending;
        m
    });
    let mut edited = msg("2", "ada", T0 + MIN);
    edited.content = "changed".into();
    t.merge_recent(MessagePage {
        messages: vec![
            edited,
            msg("3", "bob", T0 + 2 * MIN),
            msg("4", "bob", T0 + 3 * MIN),
        ],
        has_more: true,
    });
    let ids: Vec<&str> = t.messages.iter().map(|m| m.id.0.as_str()).collect();
    assert_eq!(ids, ["1", "2", "3", "4", "local-1"]);
    assert_eq!(t.messages[1].content, "changed");
    // What was known about older history stays.
    assert!(t.has_more);
}

#[test]
fn a_resync_lists_the_open_and_the_loaded_channels_again() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    c.on_page(&"c1".into(), page(&[("1", T0)]), false);
    c.on_page(&"c2".into(), page(&[("5", T0)]), false);
    let mut fx = c.on_event(Event::Resync(None), T0);
    fx.retain(|f| matches!(f, Effect::CatchUp { .. }));
    assert_eq!(
        fx,
        vec![
            Effect::CatchUp {
                channel: "c1".into()
            },
            Effect::CatchUp {
                channel: "c2".into()
            }
        ]
    );
    // The result merges and marks the open channel read.
    let fx = c.on_caught_up(&"c1".into(), page(&[("1", T0), ("9", T0 + MIN)]));
    assert_eq!(c.timeline(&"c1".into()).unwrap().messages.len(), 2);
    assert!(fx.contains(&Effect::MarkRead {
        channel: "c1".into(),
        up_to: "9".into()
    }));
}

#[test]
fn a_resync_of_one_server_lists_only_what_belongs_to_it() {
    let mut c = chat();
    let mut communities = c.communities.clone();
    communities[1].host = "other.org".into();
    c.set_communities(communities);
    open(&mut c, "g1", "c1");
    for id in ["c1", "c3", "d1"] {
        c.on_page(&id.into(), page(&[("1", T0)]), false);
    }
    c.threads.set_list(&"c1".into(), vec![]);
    c.threads.set_list(&"c3".into(), vec![]);

    let catch_up = |id: &str| Effect::CatchUp { channel: id.into() };
    assert_eq!(
        c.on_event(Event::Resync(Some("other.org".into())), T0),
        vec![catch_up("c3"), Effect::LoadThreads("c3".into())]
    );
    assert_eq!(
        c.on_event(Event::Resync(None), T0),
        vec![
            catch_up("c1"),
            catch_up("d1"),
            Effect::LoadThreads("c1".into()),
            Effect::LoadNotifications,
            Effect::ListCommunities
        ]
    );
}

/// A chat whose second community is kept by another server, both in one folder.
fn chat_with_a_foreign_community() -> Chat {
    let mut c = chat();
    let mut communities = c.communities.clone();
    communities[1].host = "other.org".into();
    c.set_communities(communities);
    c.set_rail_layout(vec![folder(&["g2", "g1"])]);
    c
}

fn folder(ids: &[&str]) -> crate::backend::RailEntry {
    crate::backend::RailEntry::Folder(crate::backend::Folder {
        id: crate::backend::FolderId::new("f1"),
        name: None,
        color: None,
        communities: ids.iter().map(|i| CommunityId::new(*i)).collect(),
    })
}

#[test]
fn a_community_of_an_unanswering_server_keeps_its_place_and_says_why() {
    let mut c = chat_with_a_foreign_community();
    let g2 = CommunityId::new("g2");
    let fx = c.on_event(Event::HostUnavailable("other.org".into()), T0);
    assert_eq!(fx, vec![Effect::ListCommunities]);
    // The list leaves it out.
    let home = vec![c.communities[0].clone()];
    let (gone, _) = c.take_communities(home);
    assert_eq!(gone, None);
    assert_eq!(c.communities.len(), 2);
    assert_eq!(c.rail.entries(), [folder(&["g2", "g1"])]);
    assert_eq!(
        c.unavailable_note(&g2).as_deref(),
        Some("The server other.org is not answering. This community comes back by itself.")
    );
    assert_eq!(c.unavailable_note(&"g1".into()), None);
    // It answers again.
    c.on_event(Event::HostAvailable("other.org".into()), T0);
    assert_eq!(c.unavailable_note(&g2), None);
}

#[test]
fn an_unanswering_community_not_loaded_yet_can_be_selected() {
    let mut c = chat();
    let mut list = c.communities.clone();
    list.push(Community {
        id: CommunityId::new("g3"),
        name: "Community on other.org".into(),
        icon: None,
        banner: None,
        description: String::new(),
        host: "other.org".into(),
    });
    c.set_down(vec!["other.org".into()]);
    let (_, fx) = c.take_communities(list);
    assert!(fx.is_empty(), "nothing to load from it: {fx:?}");
    assert!(c.select_community(&"g3".into()).is_empty());
    assert_eq!(c.current_community(), Some(&CommunityId::new("g3")));
}

#[test]
fn a_community_no_longer_listed_by_an_answering_server_goes() {
    let mut c = chat_with_a_foreign_community();
    open(&mut c, "g2", "c3");
    let home = vec![c.communities[0].clone()];
    let (gone, _) = c.take_communities(home);
    assert!(gone.is_some());
    assert_eq!(c.communities.len(), 1);
    assert_ne!(c.current_community(), Some(&CommunityId::new("g2")));
}

#[test]
fn conversations_with_an_unanswering_server_stay_listed() {
    let mut c = chat();
    let mut dms = c.dms.clone();
    dms[0].participants[0].handle = "ada@other.org".into();
    c.set_dms(dms);
    c.set_down(vec!["other.org".into()]);
    c.set_dms(vec![]);
    assert!(c.dm(&"d1".into()).is_some());
    c.set_down(vec![]);
    c.set_dms(vec![]);
    assert!(c.dm(&"d1".into()).is_none());
}

#[test]
fn a_conversation_stays_listed_by_the_server_that_keeps_it() {
    let mut c = chat();
    let mut dms = c.dms.clone();
    // Kept on a third server: nobody in it is from there.
    dms[0].host = Some("third.org".into());
    c.set_dms(dms);
    c.set_down(vec!["third.org".into()]);
    c.set_dms(vec![]);
    assert!(c.dm(&"d1".into()).is_some());
}

/// The open channel c1 with the messages 1 to 3, about to be listed again after a break.
fn after_a_break() -> Chat {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    c.on_page(
        &"c1".into(),
        page(&[("1", T0), ("2", T0 + MIN), ("3", T0 + 2 * MIN)]),
        false,
    );
    c.on_event(Event::Resync(None), T0);
    c
}

fn shown(c: &Chat) -> Vec<(String, String)> {
    let t = c.timeline(&"c1".into()).unwrap();
    t.messages
        .iter()
        .map(|m| (m.id.0.clone(), m.content.clone()))
        .collect()
}

fn ids(c: &Chat) -> Vec<String> {
    shown(c).into_iter().map(|(i, _)| i).collect()
}

const NEWER: [(&str, Millis); 2] = [("10", T0 + 10 * MIN), ("11", T0 + 11 * MIN)];

#[test]
fn after_more_than_a_page_was_missed_no_unmarked_gap_is_left() {
    let mut c = after_a_break();
    // One arrives live before the page does: it says nothing about the gap.
    incoming(&mut c, "c1", "ada", "live", "11");
    c.on_caught_up(&"c1".into(), page(&NEWER));
    assert_eq!(ids(&c), ["10", "11"]);
    // Scrolling up asks for what comes before the newest page.
    assert_eq!(
        c.request_older(&"c1".into()),
        vec![Effect::LoadMessages {
            channel: "c1".into(),
            before: Some("10".into())
        }]
    );
}

#[test]
fn an_older_page_asked_for_before_the_gap_is_dropped() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    c.on_page(&"c1".into(), page(&[("3", T0 + 2 * MIN)]), false);
    c.request_older(&"c1".into());
    c.on_event(Event::Resync(None), T0);
    c.on_caught_up(&"c1".into(), page(&NEWER));
    c.on_page(&"c1".into(), page(&[("2", T0 + MIN)]), true);
    assert_eq!(ids(&c), ["10", "11"]);
}

#[test]
fn messages_deleted_during_a_break_disappear() {
    let mut c = after_a_break();
    c.on_caught_up(&"c1".into(), page(&[("1", T0), ("3", T0 + 2 * MIN)]));
    assert_eq!(ids(&c), ["1", "3"]);
}

#[test]
fn what_happens_during_a_refresh_wins_over_the_older_page() {
    let mut c = after_a_break();
    c.on_event(
        Event::MessageEdited {
            pictures: vec![],
            channel: "c1".into(),
            id: "2".into(),
            author: uid("ada"),
            content: "new".into(),
            device: None,
        },
        T0,
    );
    c.on_event(
        Event::MessageDeleted {
            channel: "c1".into(),
            id: "3".into(),
        },
        T0,
    );
    let older = page(&[("1", T0), ("2", T0 + MIN), ("3", T0 + 2 * MIN)]);
    let fx = c.on_caught_up(&"c1".into(), older);
    assert_eq!(
        shown(&c),
        [("1".into(), "text 1".into()), ("2".into(), "new".into())]
    );
    assert!(!fx.iter().any(|f| matches!(f, Effect::CatchUp { .. })));
}

/// Only the mark or the reactions of a message changed while the page was on its way: the text
/// of the page is the newer one.
#[test]
fn a_mark_or_a_reaction_during_a_refresh_keeps_no_old_text() {
    let mut c = after_a_break();
    let device = Some(DeviceMark::Unapproved);
    let check = |id: &str| Event::MessageChecked {
        channel: "c1".into(),
        id: id.into(),
        device,
    };
    c.on_event(check("1"), T0);
    c.on_event(check("3"), T0);
    c.on_event(
        Event::Reaction {
            pictures: vec![],
            tag: None,
            channel: "c1".into(),
            id: "2".into(),
            emoji: "x".into(),
            user: uid("ada"),
            added: true,
        },
        T0,
    );
    let mut newer = page(&[("1", T0), ("2", T0 + MIN), ("3", T0 + 2 * MIN)]);
    for m in &mut newer.messages[..2] {
        m.content = "edited".into();
    }
    c.on_caught_up(&"c1".into(), newer);
    let messages = &c.timeline(&"c1".into()).unwrap().messages;
    assert_eq!(messages[0].content, "edited");
    assert_eq!(messages[1].content, "edited");
    assert_eq!(messages[1].reactions.len(), 1);
    assert_eq!(messages[0].device, device);
    assert_eq!(messages[2].device, device);
}

/// A message that waited for its key is shown as it arrived, without an edit made during the
/// break: the page has it. An edit seen here stays.
#[test]
fn a_message_read_late_during_a_refresh_does_not_hide_its_edit() {
    let mut c = after_a_break();
    c.on_event(Event::MessageReplaced(msg("1", "ada", T0)), T0);
    c.on_event(
        Event::MessageEdited {
            pictures: vec![],
            channel: "c1".into(),
            id: "2".into(),
            author: uid("ada"),
            content: "newest".into(),
            device: None,
        },
        T0,
    );
    let mut newer = page(&[("1", T0), ("2", T0 + MIN)]);
    for m in &mut newer.messages {
        m.content = "edited".into();
        m.edited = true;
    }
    c.on_caught_up(&"c1".into(), newer);
    let messages = &c.timeline(&"c1".into()).unwrap().messages;
    assert_eq!(messages[0].content, "edited");
    assert_eq!(messages[1].content, "newest");
}

/// E10: the mark comes and goes without a new message, and an edit brings its own.
/// A mark can come before the page, the pins or the thread with its message are shown.
#[test]
fn a_mark_that_comes_before_its_message_is_kept() {
    let mut c = chat();
    let check = |c: &mut Chat, channel: &str, device| {
        let event = Event::MessageChecked {
            channel: channel.into(),
            id: "late".into(),
            device,
        };
        c.on_event(event, T0);
    };
    let mut late = msg("late", "ada", T0);
    late.device = None;
    check(
        &mut c,
        late.channel.0.clone().as_str(),
        Some(DeviceMark::Unapproved),
    );
    assert_eq!(c.device_mark(&late), Some(DeviceMark::Unapproved));
    // The same id in another channel is another message, maybe another server's.
    let elsewhere = Message {
        channel: "elsewhere".into(),
        ..late.clone()
    };
    assert_eq!(c.device_mark(&elsewhere), None);
    // Nothing is made milder.
    check(
        &mut c,
        late.channel.0.clone().as_str(),
        Some(DeviceMark::Unchecked),
    );
    let marked = Message {
        device: Some(DeviceMark::Unapproved),
        ..late.clone()
    };
    assert_eq!(c.device_mark(&marked), Some(DeviceMark::Unapproved));
    assert_eq!(c.device_mark(&late), Some(DeviceMark::Unchecked));
    check(&mut c, late.channel.0.clone().as_str(), None);
    assert_eq!(c.device_mark(&late), None);
}

#[test]
fn the_mark_for_a_device_comes_and_goes() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    c.on_event(Event::MessageNew(msg("m1", "ada", T0)), T0);
    let mark = |c: &Chat| c.timelines[&"c1".into()].get(&"m1".into()).unwrap().device;
    let before = shown(&c);
    for device in [
        Some(DeviceMark::Unchecked),
        Some(DeviceMark::Unapproved),
        None,
    ] {
        let fx = c.on_event(
            Event::MessageChecked {
                channel: "c1".into(),
                id: "m1".into(),
                device,
            },
            T0,
        );
        assert_eq!(mark(&c), device);
        assert!(fx.is_empty());
    }
    assert_eq!(shown(&c), before);
    // An edit adds a mark, and takes none away: the message itself may have it.
    for (device, then) in [
        (None, None),
        (Some(DeviceMark::Unchecked), Some(DeviceMark::Unchecked)),
        (Some(DeviceMark::Unapproved), Some(DeviceMark::Unapproved)),
        (Some(DeviceMark::Unchecked), Some(DeviceMark::Unapproved)),
        (None, Some(DeviceMark::Unapproved)),
    ] {
        c.on_event(
            Event::MessageEdited {
                pictures: vec![],
                channel: "c1".into(),
                id: "m1".into(),
                author: uid("ada"),
                content: "x".into(),
                device,
            },
            T0,
        );
        assert_eq!(mark(&c), then);
    }
}

/// A host can name anybody as the author of a message when it announces an edit.
#[test]
fn an_edit_by_somebody_else_changes_nothing() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    c.on_event(Event::MessageNew(msg("m1", "ada", T0)), T0);
    let edit = |author: &str| Event::MessageEdited {
        pictures: vec![],
        channel: "c1".into(),
        id: "m1".into(),
        author: uid(author),
        content: format!("by {author}"),
        device: None,
    };
    c.on_event(edit("ada"), T0);
    c.on_event(edit("mallory"), T0);
    assert_eq!(shown(&c)[0].1, "by ada");
}

#[test]
fn a_change_to_a_message_not_yet_listed_lists_once_more() {
    let mut c = after_a_break();
    c.on_event(
        Event::MessageEdited {
            pictures: vec![],
            channel: "c1".into(),
            id: "4".into(),
            author: uid("ada"),
            content: "new".into(),
            device: None,
        },
        T0,
    );
    let fx = c.on_caught_up(&"c1".into(), page(&[("3", T0 + 2 * MIN)]));
    assert_eq!(
        fx,
        vec![Effect::CatchUp {
            channel: "c1".into()
        }]
    );
}

#[test]
fn a_conversation_is_not_marked_read_before_it_was_listed_again() {
    let mut c = after_a_break();
    let read = Effect::MarkRead {
        channel: "c1".into(),
        up_to: "3".into(),
    };
    assert!(c.holds_back(&read));
    c.catch_up_failed(&"c1".into());
    assert!(c.holds_back(&read));
    // The next break asks again.
    assert!(
        c.on_event(Event::Resync(None), T0)
            .contains(&Effect::CatchUp {
                channel: "c1".into()
            })
    );
    c.on_caught_up(&"c1".into(), page(&[("3", T0 + 2 * MIN)]));
    assert!(!c.holds_back(&read));
}

#[test]
fn conversations_not_listed_again_load_afresh() {
    let mut c = chat();
    let all = ["c1", "c2", "c3", "c4", "d1", "d2", "d3", "d4", "d5"];
    for id in all {
        c.on_page(&id.into(), page(&[("1", T0)]), false);
    }
    let fx = c.resync_all();
    let listed = fx
        .iter()
        .filter(|f| matches!(f, Effect::CatchUp { .. }))
        .count();
    assert_eq!(listed, 8);
    assert!(!c.timeline(&"d5".into()).unwrap().loaded);
}

// ---- mentions ----

#[test]
fn a_mention_of_me_by_id_raises_the_badge() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    incoming(&mut c, "c3", "ada", "see <@me>", "m1");
    incoming(&mut c, "c3", "ada", "see <@bob>", "m2");
    incoming(&mut c, "c3", "ada", "@everyone meeting", "m3");
    let ch = c.channel(&"c3".into()).unwrap();
    assert_eq!((ch.unread, ch.mentions), (3, 2));
}

#[test]
fn sending_turns_names_into_mentions_and_the_edit_view_turns_them_back() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    let out = c.send("hi @ada and @bob", None, vec![], T0).unwrap();
    assert_eq!(out.content, "hi <@ada> and <@bob>");
    assert_eq!(out.mentions, vec![uid("ada"), uid("bob")]);
    assert!(!out.everyone);
    let shown = &c.timeline(&"c1".into()).unwrap().messages[0];
    assert_eq!(shown.content, "hi <@ada> and <@bob>");
    assert_eq!(c.mention_text("hi <@ada>"), "hi @ada");
    let again = c.retry(&"c1".into(), &out.client_id).unwrap();
    assert_eq!(again.mentions, vec![uid("ada"), uid("bob")]);
}

#[test]
fn mention_suggestions_come_from_the_open_community_without_me() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    let names: Vec<String> = c
        .mention_candidates("")
        .iter()
        .map(|m| m.name.clone())
        .collect();
    assert_eq!(names, ["ada", "bob"]);
    assert_eq!(
        c.mention_candidates("bo")[0].kind,
        crate::richtext::MentionKind::User(uid("bob"))
    );
}

fn role_chat(perms: ModPerms) -> Chat {
    let mut c = chat();
    let mut d = c.detail(&"g1".into()).unwrap().clone();
    let role = |id: &str, name: &str, mentionable| Role {
        id: RoleId::new(id),
        name: name.to_owned(),
        color: Some([10, 20, 30]),
        rank: 1,
        hoisted: false,
        mentionable,
    };
    d.roles = vec![role("r1", "Mods", true), role("r2", "Staff", false)];
    d.members = vec![Member {
        user: uid("me"),
        roles: vec![RoleId::new("r1")],
        nick: None,
    }];
    d.perms = perms;
    c.set_detail(d);
    open(&mut c, "g1", "c1");
    c
}

fn offered(c: &Chat, q: &str) -> Vec<String> {
    c.mention_candidates(q)
        .iter()
        .map(|m| m.name.clone())
        .collect()
}

#[test]
fn mentionable_roles_are_offered_to_everyone() {
    let c = role_chat(ModPerms::default());
    assert_eq!(offered(&c, ""), ["ada", "bob", "Mods"]);
    assert_eq!(offered(&c, "sta"), Vec::<String>::new());
    assert_eq!(offered(&c, "e"), Vec::<String>::new());
}

#[test]
fn all_roles_and_everyone_need_the_mention_everyone_permission() {
    let c = role_chat(ModPerms {
        mention_everyone: true,
        ..ModPerms::default()
    });
    assert_eq!(offered(&c, ""), ["ada", "bob", "Mods", "Staff", "everyone"]);
    assert_eq!(offered(&c, "e")[0], "everyone");
}

#[test]
fn dms_have_no_roles_or_everyone() {
    let mut c = role_chat(ModPerms::all());
    c.nav = Nav::Dm(ChannelId::new("d1"));
    assert_eq!(offered(&c, ""), ["ada"]);
}

#[test]
fn sending_a_role_mention_and_editing_it_back() {
    let mut c = role_chat(ModPerms::default());
    let out = c.send("hi @Mods", None, vec![], T0).unwrap();
    assert_eq!(out.content, "hi <@&r1>");
    assert_eq!(out.roles, vec![RoleId::new("r1")]);
    assert_eq!(c.mention_text("hi <@&r1> <@&zz>"), "hi @Mods <@&zz>");
    let again = c.retry(&"c1".into(), &out.client_id).unwrap();
    assert_eq!(again.roles, vec![RoleId::new("r1")]);
    // A role the sender may not mention is left as plain text.
    let out = c.send("@Staff", None, vec![], T0).unwrap();
    assert_eq!(out.content, "@Staff");
    assert!(out.roles.is_empty());
}

#[test]
fn a_message_mentioning_a_role_i_have_counts_as_a_mention() {
    let mut c = role_chat(ModPerms::default());
    open(&mut c, "g1", "c1");
    incoming(&mut c, "c2", "ada", "hey <@&r1>", "m1");
    incoming(&mut c, "c2", "ada", "hey <@&r2>", "m2");
    let ch = c.channel(&"c2".into()).unwrap();
    assert_eq!((ch.unread, ch.mentions), (2, 1));
}

// ---- rail folders and pictures ----

fn folder_of_both(chat: &mut Chat) -> FolderId {
    chat.rail
        .group(&CommunityId::new("g1"), &CommunityId::new("g2"))
        .unwrap()
}

#[test]
fn a_folder_sums_the_badges_of_its_communities() {
    let mut chat = chat();
    open(&mut chat, "g1", "c1");
    incoming(&mut chat, "c3", "ada", "hi", "m1");
    incoming(&mut chat, "c4", "ada", "hi @me", "m2");
    incoming(&mut chat, "c2", "ada", "x", "m3");
    let f = folder_of_both(&mut chat);
    let folder = chat.rail.folder(&f).unwrap().clone();
    // c2 (g1) and c3, c4 (g2) are unread; one of them mentions.
    assert_eq!(chat.folder_badge(&folder, 0), (3, 1));
    chat.select_channel(&CommunityId::new("g2"), &ChannelId::new("c3"));
    assert_eq!(chat.folder_badge(&folder, 0), (2, 1));
}

#[test]
fn leaving_a_community_takes_it_out_of_its_folder() {
    let mut chat = chat();
    let f = folder_of_both(&mut chat);
    chat.remove_community(&CommunityId::new("g2"));
    assert_eq!(chat.rail.folder(&f).unwrap().communities.len(), 1);
    chat.remove_community(&CommunityId::new("g1"));
    assert!(chat.rail.folder(&f).is_none(), "an empty folder goes away");
}

#[test]
fn a_rail_layout_from_another_device_replaces_ours() {
    let mut chat = chat();
    let layout = vec![RailEntry::Folder(Folder {
        id: FolderId::new("f9"),
        name: Some("Work".into()),
        color: None,
        communities: vec![CommunityId::new("g2"), CommunityId::new("g1")],
    })];
    chat.on_event(Event::RailChanged(layout), T0);
    let f = chat.rail.folder(&FolderId::new("f9")).unwrap();
    assert_eq!(f.name.as_deref(), Some("Work"));
    assert_eq!(f.communities[0], CommunityId::new("g2"));
}

#[test]
fn the_open_communitys_banner_is_wanted() {
    let mut chat = chat();
    let mut detail = chat.detail(&CommunityId::new("g1")).unwrap().clone();
    detail.community.banner = Some("ban-1".into());
    chat.set_detail(detail);
    // Shown above the channel list: wanted while the community is open.
    open(&mut chat, "g1", "c1");
    assert!(
        chat.wanted_images()
            .contains(&(Some(CommunityId::new("g1")), "ban-1".to_owned()))
    );
}

#[test]
fn a_changed_icon_or_avatar_is_picked_up() {
    let mut chat = chat();
    assert!(chat.wanted_images().is_empty());
    let mut detail = chat.detail(&CommunityId::new("g1")).unwrap().clone();
    detail.community.icon = Some("img-1".into());
    chat.set_detail(detail.clone());
    assert_eq!(
        chat.wanted_images(),
        vec![(Some(CommunityId::new("g1")), "img-1".to_owned())]
    );
    // The icon changes on another device: a new id is wanted.
    detail.community.icon = Some("img-2".into());
    chat.set_detail(detail);
    assert_eq!(chat.communities[0].icon.as_deref(), Some("img-2"));
    assert_eq!(chat.wanted_images()[0].1, "img-2");
    chat.on_event(
        Event::AvatarChanged {
            user: UserId::new("ada"),
            avatar: Some("av-1".into()),
        },
        T0,
    );
    assert_eq!(chat.avatar_of(&UserId::new("ada")), Some("av-1"));
    assert!(chat.wanted_images().contains(&(None, "av-1".to_owned())));
}

// ---- continuity (core §11) ----

#[test]
fn a_host_that_limits_the_account_is_explained_calmly_and_the_note_goes_with_it() {
    let mut chat = chat();
    assert!(chat.status_notes().is_empty());
    chat.on_event(
        Event::HostStatus {
            host: "a.example".into(),
            mode: HostMode::Restricted,
        },
        T0,
    );
    let notes = chat.status_notes();
    assert_eq!(notes.len(), 1);
    assert!(
        notes[0].starts_with("a.example is read-only right now"),
        "{notes:?}"
    );
    // A later state replaces the earlier one; normal removes it.
    chat.on_event(
        Event::HostStatus {
            host: "a.example".into(),
            mode: HostMode::Availability,
        },
        T0,
    );
    assert!(chat.status_notes()[0].contains("unverified"));
    chat.on_event(
        Event::HostStatus {
            host: "a.example".into(),
            mode: HostMode::Normal,
        },
        T0,
    );
    assert!(chat.status_notes().is_empty());
}

#[test]
fn unverified_messages_in_view_are_noted_and_resolve_when_replaced() {
    let mut chat = chat();
    open(&mut chat, "g1", "c1");
    let mut m = msg("m1", "ada", T0);
    m.delivery = Delivery::Unverified;
    chat.on_event(Event::MessageNew(m.clone()), T0);
    assert_eq!(chat.status_notes().len(), 1);
    assert!(chat.status_notes()[0].starts_with("Can't verify some messages yet"));
    m.delivery = Delivery::Sent;
    chat.on_event(Event::MessageReplaced(m), T0);
    assert!(chat.status_notes().is_empty());
}

// ---- slow mode ----

fn slow_chat(perms: ModPerms) -> Chat {
    let mut c = chat();
    let mut d = c.detail(&"g1".into()).unwrap().clone();
    d.categories[0].channels[0].slowmode = 30;
    d.perms = perms;
    c.set_detail(d);
    open(&mut c, "g1", "c1");
    c
}

#[test]
fn slow_mode_counts_down_after_a_send_and_clears() {
    let mut c = slow_chat(ModPerms::default());
    let ch = ChannelId::new("c1");
    assert_eq!(c.slow_remaining(&ch, T0), 0);
    let out = c.send("hi", None, vec![], T0).unwrap();
    let sent = msg("m1", "me", T0);
    c.send_result(&ch, &out.client_id, Ok(sent));
    c.note_sent(&ch, T0);
    assert_eq!(c.slow_remaining(&ch, T0 + 1_000), 29);
    assert_eq!(c.slow_remaining(&ch, T0 + 29_001), 1);
    assert_eq!(c.slow_remaining(&ch, T0 + 30_000), 0);
    // Other channels are not held.
    assert_eq!(c.slow_remaining(&ChannelId::new("c2"), T0 + 1_000), 0);
}

#[test]
fn moderators_are_not_held_by_slow_mode() {
    let mut c = slow_chat(ModPerms {
        bypass_slowmode: true,
        ..ModPerms::default()
    });
    let ch = ChannelId::new("c1");
    c.note_sent(&ch, T0);
    assert_eq!(c.slow_remaining(&ch, T0 + 1_000), 0);
}

#[test]
fn a_refused_send_sets_the_wait_the_host_named() {
    let mut c = slow_chat(ModPerms::default());
    let ch = ChannelId::new("c1");
    c.note_refused(&ch, "Slow mode: wait 12 seconds.", T0);
    assert_eq!(c.slow_remaining(&ch, T0), 12);
    // Unrelated errors change nothing.
    c.note_refused(&ChannelId::new("c2"), "boom", T0);
    assert_eq!(c.slow_remaining(&ChannelId::new("c2"), T0), 0);
}

// ---- read receipts ----

fn receipt(channel: &str, user: &str, up_to: Option<&str>) -> Event {
    Event::ReadReceipt {
        channel: ChannelId::new(channel),
        user: uid(user),
        up_to: up_to.map(MessageId::new),
        at: up_to.map(|_| T0 + MIN),
    }
}

/// c1 with messages m1 (ada), m2 (me), m3 (ada), m4 (bob).
fn chat_with_messages() -> Chat {
    let mut chat = chat();
    open(&mut chat, "g1", "c1");
    for (id, author) in [("m1", "ada"), ("m2", "me"), ("m3", "ada"), ("m4", "bob")] {
        chat.on_event(Event::MessageNew(msg(id, author, T0)), T0);
    }
    chat
}

fn under(chat: &Chat, channel: &str) -> Vec<(String, Vec<String>)> {
    let mut v: Vec<_> = chat
        .readers_under(&ChannelId::new(channel))
        .into_iter()
        .map(|(m, rs)| (m.0, rs.into_iter().map(|r| r.user.0).collect::<Vec<_>>()))
        .collect();
    v.sort();
    v
}

#[test]
fn opening_a_channel_asks_for_its_read_receipts() {
    let mut chat = chat();
    let fx = chat.select_channel(&CommunityId::new("g1"), &ChannelId::new("c1"));
    assert!(fx.contains(&Effect::LoadReceipts {
        channel: ChannelId::new("c1")
    }));
    let fx = chat.select_dm(&ChannelId::new("d1"));
    assert!(fx.contains(&Effect::LoadReceipts {
        channel: ChannelId::new("d1")
    }));
}

#[test]
fn a_reader_sits_under_the_message_they_stopped_at_and_moves_down() {
    let mut chat = chat_with_messages();
    chat.on_event(receipt("c1", "bob", Some("m2")), T0);
    assert_eq!(
        under(&chat, "c1"),
        [("m2".to_owned(), vec!["bob".to_owned()])]
    );
    chat.on_event(receipt("c1", "bob", Some("m4")), T0);
    // m4 is bob's own message: his own position never shows under it.
    assert!(under(&chat, "c1").is_empty());
    // Positions never move back: a late older update changes nothing.
    chat.on_event(receipt("c1", "bob", Some("m3")), T0);
    assert!(under(&chat, "c1").is_empty());
    // A reader further up moves down.
    chat.on_event(receipt("c1", "ada", Some("m2")), T0);
    assert_eq!(
        under(&chat, "c1"),
        [("m2".to_owned(), vec!["ada".to_owned()])]
    );
    chat.on_event(receipt("c1", "ada", Some("m4")), T0);
    assert_eq!(
        under(&chat, "c1"),
        [("m4".to_owned(), vec!["ada".to_owned()])]
    );
}

#[test]
fn receipts_stack_and_exclude_me_and_retractions_remove_them() {
    let mut chat = chat_with_messages();
    chat.on_event(receipt("c1", "ada", Some("m2")), T0);
    chat.on_event(receipt("c1", "bob", Some("m2")), T0);
    chat.on_event(receipt("c1", "me", Some("m2")), T0);
    let got = under(&chat, "c1");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, "m2");
    let mut who = got[0].1.clone();
    who.sort();
    assert_eq!(who, ["ada", "bob"], "never me");
    chat.on_event(receipt("c1", "ada", None), T0);
    assert_eq!(under(&chat, "c1")[0].1, ["bob"]);
}

#[test]
fn a_position_on_a_missing_message_snaps_to_the_latest_older_one() {
    let mut chat = chat_with_messages();
    // m2a does not exist (deleted): ids order like ULIDs, so it sits between m2 and m3.
    chat.on_event(receipt("c1", "bob", Some("m2a")), T0);
    assert_eq!(
        under(&chat, "c1"),
        [("m2".to_owned(), vec!["bob".to_owned()])]
    );
    // Older than everything loaded: not shown.
    chat.on_event(receipt("c1", "ada", Some("m0")), T0);
    assert_eq!(under(&chat, "c1").len(), 1);
}

#[test]
fn loaded_receipts_replace_the_old_ones_and_events_for_other_channels_stay_apart() {
    let mut chat = chat_with_messages();
    chat.on_event(receipt("c1", "ada", Some("m2")), T0);
    chat.on_event(receipt("c2", "ada", Some("m1")), T0);
    chat.set_receipts(
        &ChannelId::new("c1"),
        vec![ReadReceipt {
            user: uid("bob"),
            up_to: MessageId::new("m1"),
            at: Some(T0),
        }],
    );
    assert_eq!(
        under(&chat, "c1"),
        [("m1".to_owned(), vec!["bob".to_owned()])]
    );
    assert!(under(&chat, "c2").is_empty(), "c2 has no timeline loaded");
}

#[test]
fn readers_carry_the_read_time_for_the_hover_and_split_for_big_channels() {
    let mut chat = chat_with_messages();
    chat.on_event(receipt("c1", "ada", Some("m2")), T0);
    let readers = &chat.readers_under(&ChannelId::new("c1"))[&MessageId::new("m2")];
    assert_eq!(readers[0].at, Some(T0 + MIN));
    let many: Vec<crate::receipts::Reader> = (0..8)
        .map(|i| crate::receipts::Reader {
            user: uid(&format!("u{i}")),
            at: None,
        })
        .collect();
    let (shown, more) = crate::receipts::split(&many, true);
    assert_eq!((shown.len(), more), (5, 3));
    let (shown, more) = crate::receipts::split(&many, false);
    assert_eq!((shown.len(), more), (8, 0), "DMs show everyone");
    let (shown, more) = crate::receipts::split(&many[..5], true);
    assert_eq!((shown.len(), more), (5, 0));
}

#[test]
fn the_receipt_settings_are_remembered_per_dm() {
    let mut chat = chat();
    assert!(chat.receipts.send);
    assert_eq!(chat.receipt_choice(&ChannelId::new("d1")), None);
    chat.set_receipt_settings(crate::backend::ReceiptSettings {
        send: false,
        overrides: [(ChannelId::new("d1"), true)].into(),
    });
    assert!(!chat.receipts.send);
    assert_eq!(chat.receipt_choice(&ChannelId::new("d1")), Some(true));
    assert!(chat.sends_receipts_in(&ChannelId::new("d1")));
    assert!(!chat.sends_receipts_in(&ChannelId::new("c1")));
}

#[test]
fn snippets_strip_the_formatting() {
    use crate::state::{snippet, snippet_with};
    assert_eq!(snippet("**bold** _it_ ~~x~~ `code`"), "bold it x code");
    assert_eq!(snippet("a ||secret|| b"), "a ▮▮▮ b");
    assert_eq!(snippet("# Title\nsecond line"), "Title second line");
    assert_eq!(
        snippet("[docs](https://example.org/d)"),
        "docs (https://example.org/d)"
    );
    assert_eq!(snippet("```rust\nlet x = 1;\n```"), "let x = 1;");
    assert_eq!(snippet("- a\n- b"), "• a • b");
    let long = "word ".repeat(40);
    assert!(snippet(&long).ends_with("..."));
    assert_eq!(snippet(&long).chars().count(), 83);
    let name = |f: &str| (f == "u-ada").then(|| "Ada".to_owned());
    assert_eq!(snippet_with("hi <@u-ada> <@u-x>", &name), "hi @Ada @u-x");
}

// ---- personas and profiles (harmony-chat §2.11) ----

fn as_persona(mut u: User, pid: &str, name: &str, avatar: &str) -> User {
    u.persona = Some(crate::backend::PersonaMark {
        pid: pid.into(),
        root_name: u.name.clone(),
        root_avatar: u.avatar.clone(),
    });
    u.name = name.into();
    u.avatar = Some(avatar.into());
    u
}

#[test]
fn a_persona_shows_only_in_the_community_that_presents_it() {
    let mut chat = chat();
    let mut detail = chat.detail(&CommunityId::new("g1")).unwrap().clone();
    detail.users = vec![
        as_persona(user("ada"), "work", "Ada (work)", "pic-work"),
        user("bob"),
    ];
    chat.set_detail(detail);
    open(&mut chat, "g1", "c1");
    assert_eq!(chat.user_name(&uid("ada")), "Ada (work)");
    assert_eq!(chat.avatar_of(&uid("ada")), Some("pic-work"));
    assert_eq!(chat.user_name(&uid("bob")), "bob");
    // In another community, and at home, the account's own name shows.
    open(&mut chat, "g2", "c3");
    assert_eq!(chat.user_name(&uid("ada")), "ada");
    assert_eq!(chat.avatar_of(&uid("ada")), None);
}

#[test]
fn an_opened_chat_asks_whether_it_is_held() {
    let mut c = chat();
    let dm = c.dms[0].id.clone();
    assert!(c.select_dm(&dm).contains(&Effect::LoadHeld(dm.clone())));
    let channel = ChannelId::new("c1");
    let fx = c.select_channel(&CommunityId::new("g1"), &channel);
    assert!(fx.contains(&Effect::LoadHeld(channel.clone())));
    c.note_held(channel.clone(), Some("why".into()));
    assert_eq!(c.held.get(&channel).map(String::as_str), Some("why"));
    c.note_held(channel.clone(), None);
    assert!(c.held.is_empty());
}

#[test]
fn the_dm_with_the_newest_message_is_first() {
    let mut c = chat();
    let dm = |id: &str, at: Millis| DmChannel {
        id: ChannelId::new(id),
        last_activity: at,
        ..c.dms[0].clone()
    };
    let list = vec![dm("a", 1), dm("b", 3), dm("c", 2)];
    let order = |c: &Chat| -> Vec<String> { c.dms.iter().map(|d| d.id.to_string()).collect() };
    c.set_dms(list);
    assert_eq!(order(&c), ["b", "c", "a"]);
    let mut m = msg("m9", "ada", 9);
    m.channel = ChannelId::new("a");
    c.on_event(Event::MessageNew(m.clone()), T0);
    assert_eq!(order(&c), ["a", "b", "c"]);
    // One that comes late does not move it.
    m.id = MessageId::new("m2");
    m.timestamp = 2;
    m.channel = ChannelId::new("c");
    c.on_event(Event::MessageNew(m), T0);
    assert_eq!(order(&c), ["a", "b", "c"]);
}

#[test]
fn a_dm_asks_who_came_and_left_when_opened_and_when_it_changes() {
    let mut c = chat();
    let dm = c.dms[0].id.clone();
    assert!(c.select_dm(&dm).contains(&Effect::LoadPeople(dm.clone())));
    assert_eq!(
        c.on_event(Event::PeopleChanged(dm.clone()), T0),
        vec![Effect::LoadPeople(dm)]
    );
    let fx = c.select_channel(&CommunityId::new("g1"), &ChannelId::new("c1"));
    assert!(!fx.iter().any(|e| matches!(e, Effect::LoadPeople(_))));
}

#[test]
fn the_texts_of_a_request_are_asked_for_until_they_are_gone() {
    let mut c = chat();
    let dm = c.dms[0].id.clone();
    let load = Effect::LoadRequestTexts(dm.clone());
    assert!(c.select_dm(&dm).contains(&load));
    let mut m = msg("m1", "hi", 1);
    m.channel = dm.clone();
    assert!(!c.on_event(Event::MessageNew(m.clone()), T0).contains(&load));
    let text = crate::backend::RequestText {
        from: c.dms[0].participants[0].id.clone(),
        text: "are you there".into(),
        sent_at: 1,
    };
    c.request_texts.insert(dm.clone(), vec![text]);
    // A message that becomes readable may be the one the text stands for.
    assert!(
        c.on_event(Event::MessageReplaced(m.clone()), T0)
            .contains(&load)
    );
    m.id = MessageId::new("m2");
    assert!(c.on_event(Event::MessageNew(m), T0).contains(&load));
}

#[test]
fn a_persona_shows_in_the_dm_that_presents_it() {
    let mut chat = chat();
    let dm = DmChannel {
        host: None,
        id: ChannelId::new("d2"),
        participants: vec![as_persona(user("cy"), "play", "Cy the bard", "pic-play")],
        group: false,
        name: None,
        unread: 0,
        last_activity: T0,
        pending: vec![],
        my_persona: None,
        status: crate::backend::DmStatus::Open,
    };
    chat.add_dm(dm);
    chat.select_dm(&ChannelId::new("d2"));
    assert_eq!(chat.user_name(&uid("cy")), "Cy the bard");
    open(&mut chat, "g1", "c1");
    assert_eq!(chat.user_name(&uid("cy")), "cy");
}

#[test]
fn pictures_of_other_servers_are_asked_of_their_own_server() {
    let mut chat = chat();
    let mut detail = chat.detail(&CommunityId::new("g1")).unwrap().clone();
    let mut far = user("zoe");
    far.handle = "zoe@b.test:8443".into();
    far.avatar = Some("far-pic".into());
    detail.users = vec![
        far,
        as_persona(user("ada"), "work", "Ada (work)", "pic-work"),
    ];
    chat.set_detail(detail);
    let wanted = chat.wanted_images();
    assert!(
        wanted.contains(&(
            Some(CommunityId::new("@zoe@b.test:8443")),
            "far-pic".to_owned()
        )),
        "{wanted:?}"
    );
    assert!(
        wanted.contains(&(None, "pic-work".to_owned())),
        "a persona picture of an account of this server: {wanted:?}"
    );
}

#[test]
fn a_draft_or_waiting_dm_loads_and_shows_no_read_receipts() {
    for status in [
        crate::backend::DmStatus::Draft,
        crate::backend::DmStatus::Waiting,
    ] {
        let mut c = chat();
        c.add_dm(DmChannel {
            host: None,
            id: ChannelId::new("d-req"),
            participants: vec![user("newcomer")],
            group: false,
            name: None,
            unread: 0,
            last_activity: T0,
            status,
            pending: vec![],
            my_persona: None,
        });
        let fx = c.select_dm(&ChannelId::new("d-req"));
        assert!(
            !fx.iter().any(|e| matches!(e, Effect::LoadReceipts { .. })),
            "{status:?}: {fx:?}"
        );
        assert!(c.readers_under(&ChannelId::new("d-req")).is_empty());
    }
    // An ordinary DM still loads them.
    let mut c = chat();
    let fx = c.select_dm(&ChannelId::new("d1"));
    assert!(fx.iter().any(|e| matches!(e, Effect::LoadReceipts { .. })));
}

// ---- custom emoji, stickers and pins (harmony-chat §2.16, §2.17) ----

fn party() -> CustomEmoji {
    CustomEmoji {
        id: "E1".into(),
        name: "party".into(),
        animated: false,
    }
}

fn wave() -> Sticker {
    Sticker {
        id: "S1".into(),
        name: "wave".into(),
        description: "A wave".into(),
        animated: false,
    }
}

/// Chat with g1 owning a custom emoji and a sticker, and `perms` there.
fn chat_with_expressions(perms: ModPerms) -> Chat {
    let mut c = chat();
    let mut detail = c.detail(&CommunityId::new("g1")).unwrap().clone();
    detail.perms = perms;
    detail.expressions = Expressions {
        emoji: vec![party()],
        stickers: vec![wave()],
    };
    c.set_detail(detail);
    c
}

#[test]
fn custom_emoji_belong_to_the_community_of_the_open_channel() {
    let mut c = chat_with_expressions(ModPerms::default());
    assert!(c.custom_emoji("E1").is_none(), "nothing is open yet");
    open(&mut c, "g1", "c1");
    assert_eq!(c.custom_emoji("E1"), Some(&party()));
    assert_eq!(c.sticker("S1"), Some(&wave()));
    assert!(c.custom_emoji("E2").is_none());
    // Another community cannot use them (not part of v0.2), and neither can a DM.
    open(&mut c, "g2", "c3");
    assert!(c.custom_emoji("E1").is_none() && c.sticker("S1").is_none());
    c.select_dm(&ChannelId::new("d1"));
    assert!(c.custom_emoji("E1").is_none());
    assert!(
        c.current_expressions().is_none_or(|e| e.emoji.is_empty())
            && c.picker_stickers().is_empty()
    );
}

#[test]
fn shortcodes_of_known_emoji_become_tokens_when_sending() {
    let mut c = chat_with_expressions(ModPerms::default());
    open(&mut c, "g1", "c1");
    assert_eq!(
        c.expand_shortcodes("hi :party: and :nope: <:party:E1> :party:x"),
        "hi <:party:E1> and :nope: <:party:E1> <:party:E1>x"
    );
    let out = c.send(":party:", None, vec![], T0).unwrap();
    assert_eq!(out.content, "<:party:E1>");
    // A time like 12:30:45 is left alone.
    assert_eq!(c.expand_shortcodes("at 12:30:45"), "at 12:30:45");
}

#[test]
fn a_sticker_goes_out_as_a_message_without_text() {
    let mut c = chat_with_expressions(ModPerms::default());
    open(&mut c, "g1", "c1");
    assert!(c.send_sticker("S9", T0).is_none(), "not a sticker here");
    let (channel, client_id) = c.send_sticker("S1", T0).unwrap();
    assert_eq!(channel, ChannelId::new("c1"));
    let local = c.timeline(&channel).unwrap().get(&client_id).unwrap();
    assert_eq!(local.sticker.as_deref(), Some("S1"));
    assert!(local.content.is_empty());
    assert_eq!(local.delivery, Delivery::Sending);
    let mut sent = msg("m9", "me", T0);
    sent.content = String::new();
    sent.sticker = Some("S1".into());
    c.send_result(&channel, &client_id, Ok(sent));
    let tl = c.timeline(&channel).unwrap();
    assert!(tl.get(&client_id).is_none());
    assert_eq!(
        tl.get(&MessageId::new("m9")).unwrap().sticker.as_deref(),
        Some("S1")
    );
    assert_eq!(
        c.snippet_of(tl.get(&MessageId::new("m9")).unwrap()),
        "[sticker]"
    );
}

#[test]
fn pins_follow_permissions_events_and_deleted_messages() {
    let mine = ModPerms {
        pin_messages: true,
        ..ModPerms::default()
    };
    let c = chat_with_expressions(ModPerms::default());
    // Members without the permission cannot pin; in a DM everybody can.
    assert!(!c.can_pin(&ChannelId::new("c1")));
    assert!(c.can_pin(&ChannelId::new("d1")));
    let mut c = chat_with_expressions(mine);
    assert!(c.can_pin(&ChannelId::new("c1")));
    assert!(!c.can_pin(&ChannelId::new("c3")), "g2 grants nothing");
    // Opening a channel asks for its pins.
    let fx = c.select_channel(&CommunityId::new("g1"), &ChannelId::new("c1"));
    assert!(fx.contains(&Effect::LoadPins(ChannelId::new("c1"))));
    // The host says they changed.
    let fx = c.on_event(Event::PinsChanged(ChannelId::new("c1")), T0);
    assert_eq!(fx, vec![Effect::LoadPins(ChannelId::new("c1"))]);
    let pin = |id: &str| Pin {
        message: msg(id, "ada", T0),
        pinned_by: uid("bob"),
        pinned_at: T0,
    };
    c.set_pins(&ChannelId::new("c1"), vec![pin("m1"), pin("m2")]);
    assert!(c.is_pinned(&ChannelId::new("c1"), &MessageId::new("m2")));
    assert!(!c.is_pinned(&ChannelId::new("c1"), &MessageId::new("m3")));
    assert!(!c.is_pinned(&ChannelId::new("c2"), &MessageId::new("m2")));
    assert_eq!(c.pins(&ChannelId::new("c1")).len(), 2);
    // What is said about its device changes there too.
    c.on_event(
        Event::MessageChecked {
            channel: ChannelId::new("c1"),
            id: MessageId::new("m1"),
            device: Some(DeviceMark::Unapproved),
        },
        T0,
    );
    let marks = |c: &Chat| -> Vec<_> {
        let pins = c.pins(&ChannelId::new("c1"));
        pins.iter().map(|p| p.message.device).collect()
    };
    assert_eq!(marks(&c), [Some(DeviceMark::Unapproved), None]);
    // A deleted message is not pinned any more.
    c.on_event(
        Event::MessageDeleted {
            channel: ChannelId::new("c1"),
            id: MessageId::new("m1"),
        },
        T0,
    );
    assert_eq!(c.pins(&ChannelId::new("c1")).len(), 1);
}

#[test]
fn the_picker_lists_custom_emoji_first_and_searches_by_name() {
    let custom = vec![
        party(),
        CustomEmoji {
            id: "E2".into(),
            name: "sad_cat".into(),
            animated: true,
        },
    ];
    let all = crate::expressions::search_emoji("", &custom);
    assert!(matches!(&all[0], crate::expressions::Pick::Custom(e) if e.name == "party"));
    assert!(all.len() > 100, "the Unicode emoji follow");
    let cat = crate::expressions::search_emoji("cat", &custom);
    assert!(matches!(&cat[0], crate::expressions::Pick::Custom(e) if e.name == "sad_cat"));
    assert!(
        cat.iter()
            .any(|p| matches!(p, crate::expressions::Pick::Unicode(g, _) if *g == "🐱"))
    );
    assert!(crate::expressions::search_emoji("zzzzqx", &custom).is_empty());
    // Case and colons do not matter.
    assert_eq!(
        crate::expressions::search_emoji(":PARTY:", &custom).len(),
        crate::expressions::search_emoji("party", &custom).len()
    );
}

#[test]
fn the_channel_menu_opens_toggles_and_closes() {
    use crate::chanlayout::MenuTarget;
    let mut chat = chat();
    let t = MenuTarget::Channel(ChannelId::new("c1"));
    chat.toggle_channel_menu(t.clone());
    assert_eq!(chat.channel_menu, Some(t.clone()));
    chat.toggle_channel_menu(MenuTarget::Category(CategoryId::new("cat-g1")));
    assert!(matches!(chat.channel_menu, Some(MenuTarget::Category(_))));
    chat.toggle_channel_menu(MenuTarget::Category(CategoryId::new("cat-g1")));
    assert_eq!(chat.channel_menu, None);
}

#[test]
fn a_new_channel_order_replaces_the_categories_and_keeps_counters() {
    let mut chat = chat();
    let g = CommunityId::new("g1");
    chat.channel_mut(&ChannelId::new("c2")).unwrap().unread = 1;
    let mut cats = chat.detail(&g).unwrap().categories.clone();
    cats[0].channels.reverse();
    chat.set_categories(&g, cats);
    let ids: Vec<_> = chat.detail(&g).unwrap().categories[0]
        .channels
        .iter()
        .map(|c| c.id.0.clone())
        .collect();
    assert_eq!(ids, ["c2", "c1"]);
    assert_eq!(chat.channel(&ChannelId::new("c2")).unwrap().unread, 1);
}

#[test]
fn deleting_the_open_channel_selects_another_one() {
    let mut chat = chat();
    let g = CommunityId::new("g1");
    open(&mut chat, "g1", "c1");
    // Nothing is missing yet.
    assert!(chat.reselect_if_gone(&g).is_none());
    let cats = crate::chanlayout::remove_channel(
        &chat.detail(&g).unwrap().categories,
        &ChannelId::new("c1"),
    );
    chat.set_categories(&g, cats);
    chat.reselect_if_gone(&g).expect("selected another");
    assert_eq!(chat.nav, Nav::Channel(g, ChannelId::new("c2")));
}

#[test]
fn a_menu_for_a_channel_that_is_gone_is_closed_by_a_refresh() {
    use crate::chanlayout::MenuTarget;
    let mut chat = chat();
    let g = CommunityId::new("g1");
    chat.toggle_channel_menu(MenuTarget::Channel(ChannelId::new("c1")));
    let cats = crate::chanlayout::remove_channel(
        &chat.detail(&g).unwrap().categories,
        &ChannelId::new("c1"),
    );
    chat.set_categories(&g, cats);
    assert_eq!(chat.channel_menu, None);
}

// ---- jump to message ----

fn around(ids: &[&str], older: bool, newer: bool) -> AroundPage {
    AroundPage {
        messages: ids
            .iter()
            .enumerate()
            .map(|(i, id)| msg(id, "ada", T0 + i as Millis * MIN))
            .collect(),
        has_older: older,
        has_newer: newer,
    }
}

#[test]
fn a_message_already_loaded_is_scrolled_to_and_highlighted() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    c.on_page(
        &"c1".into(),
        page(&[("1", T0), ("2", T0 + MIN), ("3", T0 + 2 * MIN)]),
        false,
    );
    // A loaded message is not fetched.
    assert_eq!(c.jump_to(&"c1".into(), &"2".into(), T0), Jump::Show);
    let tl = c.timeline(&"c1".into()).unwrap();
    assert_eq!(tl.highlighted(T0 + 1000), Some(&MessageId::new("2")));
}

#[test]
fn a_message_not_loaded_asks_for_the_page_around_it() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    c.on_page(&"c1".into(), page(&[("5", T0)]), false);
    assert!(matches!(
        c.jump_to(&"c1".into(), &"2".into(), T0),
        Jump::Load
    ));
}

#[test]
fn the_around_page_replaces_the_loaded_window_and_keeps_paging() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    c.on_page(&"c1".into(), page(&[("8", T0), ("9", T0 + MIN)]), false);
    let y = c.on_around(
        &"c1".into(),
        &"2".into(),
        around(&["1", "2", "3", "4"], true, true),
        T0 + 5 * MIN,
    );
    assert!(y);
    let tl = c.timeline(&"c1".into()).unwrap();
    let ids: Vec<&str> = tl.messages.iter().map(|m| m.id.0.as_str()).collect();
    assert_eq!(ids, ["1", "2", "3", "4"]);
    assert!(tl.has_more && tl.has_newer);
    assert_eq!(tl.highlighted(T0 + 5 * MIN), Some(&MessageId::new("2")));
    // Older pages still load from the first message of the window.
    let fx = c.request_older(&"c1".into());
    assert_eq!(
        fx,
        vec![Effect::LoadMessages {
            channel: "c1".into(),
            before: Some("1".into())
        }]
    );
}

#[test]
fn the_highlight_fades_after_three_seconds() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    c.on_page(&"c1".into(), page(&[("1", T0), ("2", T0 + MIN)]), false);
    let _ = c.jump_to(&"c1".into(), &"1".into(), T0);
    let tl = c.timeline(&"c1".into()).unwrap();
    assert!(tl.highlighted(T0 + 2_999).is_some());
    assert!(tl.highlighted(T0 + 3_000).is_none());
}

#[test]
fn an_around_page_without_the_message_means_it_is_gone() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    c.on_page(&"c1".into(), page(&[("8", T0)]), false);
    let y = c.on_around(
        &"c1".into(),
        &"2".into(),
        around(&["5", "6"], true, true),
        T0,
    );
    assert!(!y);
    // The loaded window is left alone.
    let tl = c.timeline(&"c1".into()).unwrap();
    assert_eq!(tl.messages.len(), 1);
    assert!(!tl.has_newer);
}

#[test]
fn the_latest_page_ends_the_around_window() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    c.on_around(
        &"c1".into(),
        &"2".into(),
        around(&["1", "2"], false, true),
        T0,
    );
    assert!(c.timeline(&"c1".into()).unwrap().has_newer);
    // Live messages are not appended after a gap.
    incoming(&mut c, "c1", "ada", "later", "m9");
    assert_eq!(c.timeline(&"c1".into()).unwrap().messages.len(), 2);
    c.apply_latest(&"c1".into(), page(&[("8", T0), ("9", T0 + MIN)]));
    let tl = c.timeline(&"c1".into()).unwrap();
    let ids: Vec<&str> = tl.messages.iter().map(|m| m.id.0.as_str()).collect();
    assert_eq!(ids, ["8", "9"]);
    assert!(!tl.has_newer);
    assert!(tl.highlighted(T0).is_none());
}

fn cid(s: &str) -> ChannelId {
    ChannelId::new(s)
}

#[test]
fn pinning_puts_a_channel_in_the_pinned_section_and_returns_what_to_save() {
    let mut chat = chat();
    let g = CommunityId::new("g1");
    assert_eq!(chat.pin_channel(&g, &cid("c2")), Some(vec![cid("c2")]));
    assert_eq!(
        chat.pin_channel(&g, &cid("c1")),
        Some(vec![cid("c2"), cid("c1")])
    );
    assert_eq!(chat.pin_channel(&g, &cid("c1")), None, "already pinned");
    let names: Vec<&str> = chat
        .pinned_channels(&g)
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(names, ["c2", "c1"]);
    // The channel stays in its category, and other communities are not affected.
    assert_eq!(chat.detail(&g).unwrap().categories[0].channels.len(), 2);
    assert!(chat.pinned_channels(&CommunityId::new("g2")).is_empty());
}

#[test]
fn pins_are_moved_and_unpinned() {
    let mut chat = chat();
    let g = CommunityId::new("g1");
    chat.pin_channel(&g, &cid("c1"));
    chat.pin_channel(&g, &cid("c2"));
    assert_eq!(
        chat.move_pinned(&g, &cid("c2"), crate::chanlayout::Step::Up),
        Some(vec![cid("c2"), cid("c1")])
    );
    assert_eq!(
        chat.move_pinned(&g, &cid("c2"), crate::chanlayout::Step::Up),
        None
    );
    assert_eq!(chat.unpin_channel(&g, &cid("c2")), Some(vec![cid("c1")]));
    assert_eq!(chat.unpin_channel(&g, &cid("c2")), None);
}

#[test]
fn deleted_channels_drop_out_of_the_pinned_section() {
    let mut chat = chat();
    let g = CommunityId::new("g1");
    chat.on_event(
        Event::PinnedChannelsChanged(HashMap::from([(g.clone(), vec![cid("gone"), cid("c2")])])),
        T0,
    );
    let names: Vec<&str> = chat
        .pinned_channels(&g)
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(names, ["c2"]);
    // What is saved next has no dead entries either.
    assert_eq!(
        chat.pin_channel(&g, &cid("c1")),
        Some(vec![cid("c2"), cid("c1")])
    );
}

#[test]
fn pins_from_another_device_replace_ours() {
    let mut chat = chat();
    let g = CommunityId::new("g2");
    chat.pin_channel(&g, &cid("c3"));
    chat.on_event(
        Event::PinnedChannelsChanged(HashMap::from([(g.clone(), vec![cid("c4")])])),
        T0,
    );
    let names: Vec<&str> = chat
        .pinned_channels(&g)
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(names, ["c4"]);
}

// ---- threads (harmony-chat §2.18) ----

fn thread_info(id: &str, channel: &str) -> crate::backend::ThreadInfo {
    crate::backend::ThreadInfo {
        id: crate::backend::ThreadId::new(id),
        channel: ChannelId::new(channel),
        name: id.to_owned(),
        owner: UserId::new("ada"),
        origin: Some(MessageId::new("m1")),
        archived: false,
        locked: false,
        auto_archive_minutes: 1440,
        last_activity: T0,
        last_message: None,
        message_count: 0,
        created_at: T0,
        last_read: None,
        mention_count: 0,
    }
}

fn thread_msg(id: &str, channel: &str, thread: &str, author: &str) -> Message {
    let mut m = msg(id, author, T0 + MIN);
    m.channel = ChannelId::new(channel);
    m.thread = Some(crate::backend::ThreadId::new(thread));
    m
}

#[test]
fn thread_messages_stay_out_of_the_timeline_and_the_unread_count() {
    let mut c = chat();
    open(&mut c, "g1", "c2");
    c.on_page(&"c1".into(), page(&[("1", T0)]), false);
    c.on_event(Event::ThreadChanged(thread_info("t1", "c1")), T0);
    c.on_event(Event::MessageNew(thread_msg("m5", "c1", "t1", "ada")), T0);
    assert_eq!(c.timeline(&"c1".into()).unwrap().messages.len(), 1);
    assert_eq!(c.channel(&"c1".into()).unwrap().unread, 0);
    // The thread knows, and shows a dot.
    let t = c.threads.get(&"c1".into(), &"t1".into()).unwrap();
    assert_eq!(t.message_count, 1);
    assert!(t.is_unread());
}

#[test]
fn thread_events_update_the_list() {
    let mut c = chat();
    c.on_event(Event::ThreadChanged(thread_info("t1", "c1")), T0);
    c.on_event(Event::ThreadChanged(thread_info("t2", "c1")), T0);
    assert_eq!(c.threads.of(&"c1".into()).len(), 2);
    c.on_event(
        Event::ThreadRemoved {
            channel: "c1".into(),
            thread: "t1".into(),
        },
        T0,
    );
    assert_eq!(c.threads.of(&"c1".into()).len(), 1);
    assert_eq!(
        c.threads.of_message(&"c1".into(), &"m1".into()).unwrap().id,
        "t2".into()
    );
}

#[test]
fn an_open_thread_is_marked_read_when_a_message_arrives() {
    let mut c = chat();
    c.on_event(Event::ThreadChanged(thread_info("t1", "c1")), T0);
    c.threads.open(&"c1".into(), &"t1".into());
    let fx = c.on_event(Event::MessageNew(thread_msg("m5", "c1", "t1", "ada")), T0);
    assert_eq!(
        fx,
        vec![Effect::MarkThreadRead {
            channel: "c1".into(),
            thread: "t1".into(),
            up_to: "m5".into(),
        }]
    );
    assert_eq!(c.threads.unread_in(&"c1".into()), 0);
}

#[test]
fn opening_a_channel_lists_its_threads() {
    let mut c = chat();
    let fx = c.select_channel(&CommunityId::new("g1"), &ChannelId::new("c1"));
    assert!(fx.contains(&Effect::LoadThreads("c1".into())));
}

#[test]
fn announcements_need_post_announcements_and_forums_take_no_messages() {
    use crate::backend::ChannelKind;
    let mut c = chat();
    let mut detail = c.detail(&CommunityId::new("g1")).unwrap().clone();
    detail.categories[0].channels[0].kind = ChannelKind::Announcement;
    detail.categories[0].channels[1].kind = ChannelKind::Forum;
    c.set_detail(detail.clone());
    assert!(!c.can_post_in(&"c1".into()));
    assert!(!c.can_post_in(&"c2".into()));
    detail.perms.post_announcements = true;
    c.set_detail(detail);
    assert!(c.can_post_in(&"c1".into()));
    assert!(!c.can_post_in(&"c2".into()));
}

// ---- back and forward ----

fn visit(c: &mut Chat, g: &str, ch: &str) {
    c.visit(|c| c.select_channel(&CommunityId::new(g), &ChannelId::new(ch)));
}

fn at(g: &str, ch: &str) -> Nav {
    Nav::Channel(CommunityId::new(g), ChannelId::new(ch))
}

#[test]
fn back_and_forward_step_through_visits() {
    let mut c = chat();
    visit(&mut c, "g1", "c1");
    visit(&mut c, "g1", "c2");
    assert!(c.can_back() && !c.can_forward());
    assert!(c.go_back().is_some());
    assert_eq!(c.nav, at("g1", "c1"));
    assert!(c.can_forward());
    assert!(c.go_forward().is_some());
    assert_eq!(c.nav, at("g1", "c2"));
    assert!(c.go_forward().is_none());
}

#[test]
fn back_and_forward_do_not_push_and_revisiting_the_same_place_is_not_a_visit() {
    let mut c = chat();
    visit(&mut c, "g1", "c1");
    visit(&mut c, "g1", "c1");
    visit(&mut c, "g1", "c2");
    c.go_back();
    c.go_back();
    assert_eq!(c.nav, Nav::Home);
    assert!(!c.can_back());
    c.go_forward();
    c.go_forward();
    assert_eq!(c.nav, at("g1", "c2"));
}

#[test]
fn a_new_visit_after_going_back_clears_forward() {
    let mut c = chat();
    visit(&mut c, "g1", "c1");
    visit(&mut c, "g1", "c2");
    c.go_back();
    c.visit(|c| c.select_dm(&ChannelId::new("d1")));
    assert!(!c.can_forward());
    c.go_back();
    assert_eq!(c.nav, at("g1", "c1"));
}

#[test]
fn a_deleted_channel_is_skipped_going_back() {
    let mut c = chat();
    visit(&mut c, "g1", "c1");
    visit(&mut c, "g1", "c2");
    visit(&mut c, "g2", "c3");
    let mut detail = c.detail(&CommunityId::new("g1")).unwrap().clone();
    detail.categories[0].channels.retain(|ch| ch.id.0 != "c2");
    c.set_detail(detail);
    c.go_back();
    assert_eq!(c.nav, at("g1", "c1"));
}

// Opening and closing the thread panel are steps too.
fn thread_step(c: &mut Chat, open: Option<&str>) {
    c.visit(|c| {
        match open {
            Some(t) => c.threads.open(&"c1".into(), &t.into()),
            None => c.threads.close(),
        }
        vec![]
    });
}

fn chat_with_threads() -> Chat {
    let mut c = chat();
    c.on_event(Event::ThreadChanged(thread_info("t1", "c1")), T0);
    c.on_event(Event::ThreadChanged(thread_info("t2", "c1")), T0);
    visit(&mut c, "g1", "c1");
    c
}

#[test]
fn opening_a_thread_is_a_step_back_closes_it_and_forward_reopens_it() {
    let mut c = chat_with_threads();
    thread_step(&mut c, Some("t1"));
    assert!(c.can_back());
    let fx = c.go_back().unwrap();
    assert!(c.threads.open.is_none());
    assert_eq!(c.nav, at("g1", "c1"));
    assert!(!fx.contains(&Effect::OpenThread("c1".into(), "t1".into())));
    let fx = c.go_forward().unwrap();
    assert_eq!(c.threads.open.as_ref().unwrap().id, "t1".into());
    assert!(fx.contains(&Effect::OpenThread("c1".into(), "t1".into())));
}

#[test]
fn closing_the_panel_is_a_step_and_back_reopens_it() {
    let mut c = chat_with_threads();
    thread_step(&mut c, Some("t1"));
    thread_step(&mut c, None);
    let fx = c.go_back().unwrap();
    assert_eq!(c.threads.open.as_ref().unwrap().id, "t1".into());
    assert!(fx.contains(&Effect::OpenThread("c1".into(), "t1".into())));
}

#[test]
fn going_back_to_another_thread_switches_and_leaving_the_channel_closes_it() {
    let mut c = chat_with_threads();
    thread_step(&mut c, Some("t1"));
    thread_step(&mut c, Some("t2"));
    c.go_back();
    assert_eq!(c.threads.open.as_ref().unwrap().id, "t1".into());
    visit(&mut c, "g1", "c2");
    c.go_back();
    assert_eq!(c.nav, at("g1", "c1"));
    assert_eq!(c.threads.open.as_ref().unwrap().id, "t1".into());
}

#[test]
fn a_deleted_thread_is_skipped_going_back() {
    let mut c = chat_with_threads();
    thread_step(&mut c, Some("t1"));
    visit(&mut c, "g1", "c2");
    c.threads.remove(&"c1".into(), &"t1".into());
    c.go_back();
    // The thread is gone: the channel itself is the nearest place that exists.
    assert_eq!(c.nav, at("g1", "c1"));
    assert!(c.threads.open.is_none());
}

#[test]
fn a_right_click_menu_opens_for_a_member_without_manage_channels() {
    let mut chat = chat();
    assert!(
        !chat
            .detail(&CommunityId::new("g1"))
            .unwrap()
            .perms
            .manage_channels
    );
    // The right-click message (`Msg::ChannelMenu`) toggles the menu of the channel.
    let t = crate::chanlayout::MenuTarget::Channel(cid("c1"));
    chat.toggle_channel_menu(t.clone());
    assert_eq!(chat.channel_menu, Some(t));
}

#[test]
fn a_right_click_on_a_category_opens_its_menu_and_a_second_closes_it() {
    let mut chat = chat();
    // The header's right-click sends `Msg::ChannelMenu(MenuTarget::Category(..))`.
    let t = crate::chanlayout::MenuTarget::Category(crate::backend::CategoryId::new("k1"));
    chat.toggle_channel_menu(t.clone());
    assert_eq!(chat.channel_menu, Some(t.clone()));
    chat.toggle_channel_menu(t);
    assert_eq!(chat.channel_menu, None);
}

#[test]
fn status_events_update_users_and_me() {
    use crate::status::{CustomStatus, UserStatus};
    let mut c = chat();
    let s = UserStatus {
        custom: Some(CustomStatus {
            emoji: None,
            text: "Lunch".into(),
            expires_at: None,
        }),
        activity: None,
    };
    c.on_event(
        Event::StatusChanged {
            user: uid("ada"),
            status: s.clone(),
        },
        T0,
    );
    assert_eq!(c.user(&uid("ada")).unwrap().status, s);
    let me = c.me.id.clone();
    c.on_event(
        Event::StatusChanged {
            user: me,
            status: s.clone(),
        },
        T0,
    );
    assert_eq!(c.me.status, s);
    // Cleared again (a presence update of an offline person has none).
    c.on_event(
        Event::StatusChanged {
            user: uid("ada"),
            status: UserStatus::default(),
        },
        T0,
    );
    assert_eq!(c.user(&uid("ada")).unwrap().status, UserStatus::default());
}

fn thread_receipt(thread: &str, user: &str, up_to: Option<&str>) -> Event {
    Event::ThreadReadReceipt {
        thread: crate::backend::ThreadId::new(thread),
        user: uid(user),
        up_to: up_to.map(MessageId::new),
    }
}

fn thread_under(chat: &Chat) -> Vec<(String, Vec<String>)> {
    let mut v: Vec<_> = chat
        .thread_readers_under()
        .into_iter()
        .map(|(m, rs)| (m.0, rs.into_iter().map(|r| r.user.0).collect::<Vec<_>>()))
        .collect();
    v.sort();
    v
}

#[test]
fn thread_receipts_hang_under_the_message_in_the_open_thread() {
    let mut c = chat();
    c.threads.open(&"c1".into(), &"t1".into());
    c.threads.on_page(
        &"t1".into(),
        MessagePage {
            messages: vec![
                thread_msg("m5", "c1", "t1", "ada"),
                thread_msg("m6", "c1", "t1", "me"),
                thread_msg("m7", "c1", "t1", "ada"),
            ],
            has_more: false,
        },
    );
    c.set_thread_receipts(
        &"t1".into(),
        vec![crate::backend::ReadReceipt {
            user: uid("bob"),
            up_to: MessageId::new("m6"),
            at: None,
        }],
    );
    assert_eq!(
        thread_under(&c),
        [("m6".to_owned(), vec!["bob".to_owned()])]
    );
    // Positions only move forward, a new one moves the avatar, a retraction removes it.
    c.on_event(thread_receipt("t1", "bob", Some("m7")), T0);
    c.on_event(thread_receipt("t1", "bob", Some("m5")), T0);
    assert_eq!(
        thread_under(&c),
        [("m7".to_owned(), vec!["bob".to_owned()])]
    );
    // Not me, and not another thread's readers.
    c.on_event(thread_receipt("t1", "me", Some("m7")), T0);
    c.on_event(thread_receipt("t2", "ada", Some("m7")), T0);
    assert_eq!(thread_under(&c).len(), 1);
    c.on_event(thread_receipt("t1", "bob", None), T0);
    assert!(thread_under(&c).is_empty());
}

// ---- webhooks and commands (harmony-chat §2.20) ----

fn bot_cmd(bot: &str, name: &str) -> BotCommandInfo {
    BotCommandInfo {
        bot: uid(bot),
        name: name.to_owned(),
        description: String::new(),
        options: vec![CommandOptionInfo {
            name: "sides".into(),
            description: String::new(),
            kind: CommandOptionKind::Number,
            required: false,
        }],
    }
}

#[test]
fn command_events_keep_the_commands_of_the_community_live() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    c.on_event(
        Event::CommandsUpdated {
            community: "g1".into(),
            bot: uid("ada"),
            commands: vec![bot_cmd("ada", "roll")],
        },
        T0,
    );
    let names = |c: &Chat, q: &str| -> Vec<String> {
        c.command_candidates(q)
            .into_iter()
            .map(|x| x.name)
            .collect()
    };
    assert_eq!(names(&c, "ro"), ["roll"]);
    // Another community is not affected.
    open(&mut c, "g2", "c3");
    assert!(names(&c, "").is_empty());
}

#[test]
fn commands_of_a_bot_that_left_are_dropped() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    c.on_event(
        Event::CommandsUpdated {
            community: "g1".into(),
            bot: uid("ghost"),
            commands: vec![bot_cmd("ghost", "boo")],
        },
        T0,
    );
    // "ghost" is not among the members of the community.
    assert!(c.command_candidates("").is_empty());
    assert!(c.parse_command("/boo").is_none());
}

#[test]
fn webhook_events_update_the_list() {
    let mut c = chat();
    let hook = |name: &str| WebhookInfo {
        id: "w1".into(),
        community: "g1".into(),
        channel: "c1".into(),
        name: name.into(),
        avatar_url: None,
    };
    c.on_event(Event::WebhookUpdated(hook("CI")), T0);
    c.on_event(Event::WebhookUpdated(hook("Builds")), T0);
    assert_eq!(
        c.detail(&"g1".into()).unwrap().integrations.webhooks.len(),
        1
    );
    assert_eq!(
        c.detail(&"g1".into()).unwrap().integrations.webhooks[0].name,
        "Builds"
    );
    c.on_event(
        Event::WebhookDeleted {
            community: "g1".into(),
            id: "w1".into(),
        },
        T0,
    );
    assert!(
        c.detail(&"g1".into())
            .unwrap()
            .integrations
            .webhooks
            .is_empty()
    );
}

#[test]
fn a_command_is_sent_as_a_command_and_unknown_text_as_text() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    c.on_event(
        Event::CommandsUpdated {
            community: "g1".into(),
            bot: uid("ada"),
            commands: vec![bot_cmd("ada", "roll")],
        },
        T0,
    );
    let out = c.send("/roll sides:6", None, vec![], T0).unwrap();
    let cmd = out.command.expect("a command");
    assert_eq!((cmd.bot, cmd.name.as_str()), (uid("ada"), "roll"));
    assert_eq!(out.content, "/roll sides:6");
    let shown = c
        .timeline(&"c1".into())
        .unwrap()
        .get(&out.client_id)
        .unwrap()
        .clone();
    assert!(shown.command.is_some());
    let plain = c.send("/unknown thing", None, vec![], T0).unwrap();
    assert!(plain.command.is_none());
    assert_eq!(plain.content, "/unknown thing");
}

#[test]
fn a_webhook_has_a_name_but_no_profile() {
    let c = chat();
    let mut m = msg("m1", "webhook:w1", T0);
    m.webhook = Some(WebhookSource {
        id: "w1".into(),
        name: "CI".into(),
        avatar_url: None,
    });
    assert_eq!(c.author_name(&m), "CI");
    assert_eq!(c.user_name(&uid("webhook:w1")), "Webhook");
    m.webhook = None;
    m.author = uid("ada");
    assert_eq!(c.author_name(&m), "ada");
}

#[test]
fn webhook_pictures_are_never_fetched() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    let mut m = msg("m1", "webhook:w1", T0);
    m.webhook = Some(WebhookSource {
        id: "w1".into(),
        name: "CI".into(),
        avatar_url: Some("https://ci.example/logo.png".into()),
    });
    c.on_event(Event::MessageNew(m), T0);
    // Fetching it would tell any web host the reader's address (spec §2.20.1): a letter instead.
    assert!(
        c.wanted_images()
            .iter()
            .all(|(_, id)| !id.starts_with("https://"))
    );
}

#[test]
fn live_reactions_edits_and_deletes_reach_the_open_thread() {
    let mut c = chat();
    c.on_event(Event::ThreadChanged(thread_info("t1", "c1")), T0);
    c.threads.open(&"c1".into(), &"t1".into());
    c.on_event(Event::MessageNew(thread_msg("m5", "c1", "t1", "ada")), T0);
    c.on_event(Event::MessageNew(thread_msg("m6", "c1", "t1", "ada")), T0);
    c.on_event(
        Event::Reaction {
            pictures: vec![],
            tag: None,
            channel: "c1".into(),
            id: "m5".into(),
            emoji: "x".into(),
            user: uid("bob"),
            added: true,
        },
        T0,
    );
    c.on_event(
        Event::MessageEdited {
            pictures: vec![],
            channel: "c1".into(),
            id: "m6".into(),
            author: uid("ada"),
            content: "new".into(),
            device: None,
        },
        T0,
    );
    let msgs = |c: &Chat| c.threads.open.as_ref().unwrap().messages.clone();
    assert_eq!(msgs(&c)[0].reactions[0].users, [uid("bob")]);
    assert_eq!(msgs(&c)[1].content, "new");
    c.on_event(
        Event::MessageDeleted {
            channel: "c1".into(),
            id: "m5".into(),
        },
        T0,
    );
    assert_eq!(msgs(&c).len(), 1);
}

#[test]
fn my_reaction_on_a_thread_message_is_toggled_locally() {
    let mut c = chat();
    c.threads.open(&"c1".into(), &"t1".into());
    c.threads.on_page(
        &"t1".into(),
        MessagePage {
            messages: vec![thread_msg("m5", "c1", "t1", "ada")],
            has_more: false,
        },
    );
    assert_eq!(
        c.toggle_reaction(&"c1".into(), &"m5".into(), "x")
            .map(|t| t.added),
        Some(true)
    );
    assert_eq!(
        c.threads.open.as_ref().unwrap().messages[0].reactions.len(),
        1
    );
    assert_eq!(
        c.toggle_reaction(&"c1".into(), &"m5".into(), "x")
            .map(|t| t.added),
        Some(false)
    );
}

#[test]
fn each_channel_kind_has_its_own_glyph() {
    use crate::backend::ChannelKind as K;
    let g = [K::Text, K::Announcement, K::Forum].map(K::glyph);
    assert_eq!(g[0], "#");
    assert!(g[0] != g[1] && g[1] != g[2] && g[0] != g[2]);
}

// ---- notification settings (§2.21.3) ----

fn notif(
    scope: crate::notif::Scope,
    id: &str,
    level: Option<crate::notif::Level>,
    until: Option<i64>,
) -> Event {
    Event::NotificationSettingsUpdated(crate::notif::Change {
        scope,
        id: id.into(),
        setting: crate::notif::Setting {
            level,
            muted_until: until,
        },
    })
}

#[test]
fn muted_community_hides_unread_but_not_mentions() {
    use crate::notif::Scope;
    let mut c = chat();
    open(&mut c, "g1", "c1");
    incoming(&mut c, "c3", "ada", "hello", "m1");
    incoming(&mut c, "c3", "ada", "hey <@me> look", "m2");
    c.on_event(notif(Scope::Community, "g2", None, Some(1000)), 0);
    assert_eq!(c.community_badge(&CommunityId::new("g2"), 500), (0, 1));
    // The mute ends by time.
    assert_eq!(c.community_badge(&CommunityId::new("g2"), 1000), (2, 1));
    assert_eq!(
        c.channel_badge(&CommunityId::new("g2"), &ChannelId::new("c3"), 500),
        (0, 1)
    );
    assert!(c.community_muted(&CommunityId::new("g2"), 500));
    assert!(c.channel_muted(&CommunityId::new("g2"), &ChannelId::new("c3"), 500));
}

#[test]
fn channel_set_to_nothing_hides_its_unread() {
    use crate::notif::{Level, Scope};
    let mut c = chat();
    open(&mut c, "g1", "c1");
    incoming(&mut c, "c3", "ada", "hello", "m1");
    let (g, ch) = (CommunityId::new("g2"), ChannelId::new("c3"));
    assert_eq!(c.channel_badge(&g, &ch, 0), (1, 0));
    c.on_event(notif(Scope::Channel, "c3", Some(Level::None), None), 0);
    assert_eq!(c.channel_badge(&g, &ch, 0), (0, 0));
    assert_eq!(c.community_badge(&g, 0), (0, 0));
    // The community says nothing, the channel overrides it with all.
    c.on_event(notif(Scope::Community, "g2", Some(Level::None), None), 0);
    c.on_event(notif(Scope::Channel, "c3", Some(Level::All), None), 0);
    assert_eq!(c.channel_badge(&g, &ch, 0), (1, 0));
    // Back to the default: the setting is gone.
    c.on_event(notif(Scope::Channel, "c3", None, None), 0);
    assert_eq!(c.channel_badge(&g, &ch, 0), (0, 0));
}

#[test]
fn dm_unread_follows_its_setting() {
    use crate::notif::{Level, Scope};
    let mut c = chat();
    open(&mut c, "g1", "c1");
    incoming(&mut c, "d1", "ada", "psst", "m1");
    assert_eq!(c.dm_unread_total(0), 1);
    c.on_event(notif(Scope::Channel, "d1", None, Some(100)), 0);
    assert_eq!(c.dm_unread_total(50), 0);
    assert_eq!(c.dm_unread_total(100), 1);
    c.on_event(notif(Scope::Channel, "d1", Some(Level::None), None), 0);
    assert_eq!(c.dm_unread_total(0), 0);
}

#[test]
fn settings_are_loaded_again_on_resync() {
    let mut c = chat();
    assert!(c.resync(None).contains(&Effect::LoadNotifications));
}

#[test]
fn colon_suggestions_list_custom_emoji_first_then_unicode() {
    let mut c = chat_with_expressions(ModPerms::default());
    c.nav = Nav::Channel("g1".into(), "c1".into());
    let got = c.emoji_candidates_in(&c.nav, "par");
    assert!(matches!(&got[0], crate::expressions::Pick::Custom(e) if e.name == "party"));
    assert!(got.len() > 1 && matches!(got[1], crate::expressions::Pick::Unicode(..)));
    assert!(got.len() <= 8);
}

#[test]
fn colon_suggestions_in_a_dm_are_unicode_only() {
    let mut c = chat_with_expressions(ModPerms::default());
    c.nav = Nav::Dm(ChannelId::new("d1"));
    let got = c.emoji_candidates_in(&c.nav, "par");
    assert!(!got.is_empty());
    assert!(
        got.iter()
            .all(|p| matches!(p, crate::expressions::Pick::Unicode(..)))
    );
}

#[test]
fn picking_a_colon_suggestion_replaces_the_typed_query() {
    use iced::widget::text_editor::{Action, Content, Motion};
    let mut c = chat_with_expressions(ModPerms::default());
    c.nav = Nav::Channel("g1".into(), "c1".into());
    let mut content = Content::with_text("hi :par");
    content.perform(Action::Move(Motion::DocumentEnd));
    let pop = crate::compose_keys::mention_popup(&c, &content).expect("popup");
    assert!(!pop.emoji.is_empty());
    assert!(crate::compose_keys::complete_mention(&mut content, &pop, 0));
    assert_eq!(content.text().trim_end(), "hi <:party:E1>");
    // A time is no query.
    let mut content = Content::with_text("at 10:30");
    content.perform(Action::Move(Motion::DocumentEnd));
    assert!(crate::compose_keys::mention_popup(&c, &content).is_none());
}

// ---- the review of the G1b fixes (D1-D8) ----

fn catch_ups(fx: &[Effect]) -> Vec<String> {
    fx.iter()
        .filter_map(|f| match f {
            Effect::CatchUp { channel } => Some(channel.0.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_resync_never_unloads_what_is_looked_at() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    let others: Vec<ChannelId> = (0..10).map(|i| ChannelId::new(format!("x{i}"))).collect();
    for id in &others {
        c.on_page(id, page(&[("1", T0)]), false);
    }
    c.set_watching([others[9].clone()].into());
    c.on_page(&others[9], page(&[("1", T0)]), false);
    let fx = c.on_event(Event::Resync(None), T0);
    assert!(catch_ups(&fx).contains(&"x9".to_owned()), "{fx:?}");
    assert!(c.timeline(&others[9]).unwrap().loaded);
    assert_eq!(catch_ups(&fx).len(), 8, "the limit stays for the rest");
    // More of them looked at than the limit allows: none goes.
    let mut c = chat();
    for id in &others {
        c.on_page(id, page(&[("1", T0)]), false);
    }
    c.set_watching(others.iter().cloned().collect());
    let fx = c.on_event(Event::Resync(None), T0);
    assert_eq!(catch_ups(&fx).len(), 10);
}

fn failed_msg(id: &str, ts: Millis) -> Message {
    let mut m = msg(id, "me", ts);
    m.delivery = Delivery::Failed("down".into());
    m
}

fn ids_of(t: &Timeline) -> Vec<&str> {
    t.messages.iter().map(|m| m.id.0.as_str()).collect()
}

#[test]
fn a_failed_message_does_not_block_what_was_missed() {
    let mut t = Timeline::default();
    t.apply_initial(page(&[("1", T0)]));
    t.push_pending(failed_msg("local-3", T0 + MIN));
    t.merge_recent(page(&[("80", T0 + 9 * MIN), ("81", T0 + 10 * MIN)]));
    assert_eq!(ids_of(&t), ["80", "81", "local-3"]);
    assert_eq!(t.begin_load_older(), Some("80".into()));
    // A failed message at the top is passed over too.
    let mut t = Timeline::default();
    t.apply_initial(page(&[("80", T0 + 9 * MIN)]));
    t.messages.insert(0, failed_msg("local-3", T0));
    assert_eq!(t.begin_load_older(), Some("80".into()));
}

#[test]
fn a_channel_that_was_empty_has_older_messages_after_a_long_break() {
    let mut t = Timeline::default();
    t.apply_initial(MessagePage {
        messages: vec![],
        has_more: false,
    });
    t.merge_recent(page(&[("80", T0)]));
    assert!(t.has_more);
}

fn folder_named(id: &str, ids: &[&str]) -> RailEntry {
    RailEntry::Folder(Folder {
        id: FolderId::new(id),
        name: None,
        color: None,
        communities: ids.iter().map(|i| CommunityId::new(*i)).collect(),
    })
}

fn community(id: &str) -> Community {
    Community {
        id: CommunityId::new(id),
        name: id.to_owned(),
        icon: None,
        banner: None,
        description: String::new(),
        host: String::new(),
    }
}

#[test]
fn a_folder_waits_for_a_community_not_known_yet() {
    let mut c = chat();
    c.set_rail_layout(vec![
        folder(&["g9"]),
        folder_named("f2", &["g1", "g8", "g2"]),
    ]);
    // Unknown ones are not shown but saved unchanged.
    assert_eq!(c.rail.entries(), [folder_named("f2", &["g1", "g2"])]);
    assert_eq!(
        c.rail.layout(),
        [folder(&["g9"]), folder_named("f2", &["g1", "g8", "g2"])]
    );
    c.add_community(community("g9"));
    assert_eq!(
        c.rail.entries(),
        [folder(&["g9"]), folder_named("f2", &["g1", "g2"])]
    );
    c.add_community(community("g8"));
    assert_eq!(
        c.rail.entries(),
        [folder(&["g9"]), folder_named("f2", &["g1", "g8", "g2"])]
    );
}

#[test]
fn a_community_left_is_not_kept_in_the_arrangement() {
    let mut c = chat();
    c.set_rail_layout(vec![folder_named("f2", &["g1", "g8", "g2"])]);
    c.remove_community(&"g2".into());
    // One never seen here is dropped too when leaving it is reported.
    c.remove_community(&"g8".into());
    assert_eq!(c.rail.layout(), [folder_named("f2", &["g1"])]);
}

#[test]
fn dissolving_a_folder_frees_what_is_hidden_in_it() {
    let mut c = chat();
    c.set_rail_layout(vec![folder_named("f2", &["g1", "g8"])]);
    assert!(c.rail.dissolve(&FolderId::new("f2")));
    let layout = c.rail.layout();
    assert!(
        !layout.iter().any(|e| matches!(e, RailEntry::Folder(_))),
        "{layout:?}"
    );
    c.add_community(community("g8"));
    assert_eq!(c.rail.entries().len(), 3);
}

#[test]
fn a_reconnect_lists_the_communities_again_and_loads_new_ones() {
    let mut c = chat();
    assert!(c.resync(None).contains(&Effect::ListCommunities));
    assert!(
        !c.resync(Some("other.org"))
            .contains(&Effect::ListCommunities)
    );
    let mut list = c.communities.clone();
    list.push(community("g9"));
    let (_, fx) = c.take_communities(list);
    assert_eq!(fx, [Effect::LoadCommunity("g9".into())]);
}

#[test]
fn a_second_break_drops_what_arrived_between_the_two() {
    let mut c = after_a_break();
    c.catch_up_failed(&"c1".into());
    incoming(&mut c, "c1", "ada", "between", "7");
    c.on_event(Event::Resync(None), T0);
    c.on_caught_up(&"c1".into(), page(&[("80", T0 + 90 * MIN)]));
    assert_eq!(ids(&c), ["80"]);
}

#[test]
fn an_edit_before_the_second_break_does_not_beat_the_newer_page() {
    let mut c = after_a_break();
    c.catch_up_failed(&"c1".into());
    c.on_event(
        Event::MessageEdited {
            pictures: vec![],
            channel: "c1".into(),
            id: "2".into(),
            author: uid("ada"),
            content: "seen live".into(),
            device: None,
        },
        T0,
    );
    c.on_event(Event::Resync(None), T0);
    let mut newer = page(&[("1", T0), ("2", T0 + MIN), ("3", T0 + 2 * MIN)]);
    newer.messages[1].content = "edited again".into();
    c.on_caught_up(&"c1".into(), newer);
    assert_eq!(shown(&c)[1].1, "edited again");
}

fn older_under_way() -> Timeline {
    let mut t = Timeline::default();
    t.apply_initial(page(&[("50", T0 + 5 * MIN)]));
    assert!(t.begin_load_older().is_some());
    t
}

#[test]
fn an_older_page_that_fails_after_a_gap_leaves_the_next_one_alone() {
    let mut t = older_under_way();
    t.merge_recent(page(&[("80", T0 + 9 * MIN)]));
    t.older_failed();
    assert!(t.begin_load_older().is_some());
    t.apply_older(page(&[("79", T0 + 8 * MIN)]));
    assert_eq!(ids_of(&t), ["79", "80"]);
}

#[test]
fn an_older_page_for_an_unloaded_conversation_is_dropped() {
    let mut t = older_under_way();
    t.unload();
    t.apply_older(page(&[("49", T0)]));
    assert!(t.messages.is_empty());
}

// ---- blocked people ----

fn block(c: &mut Chat, who: &str) {
    c.set_block(&uid(who), true);
}

#[test]
fn hidden_messages_in_a_row_are_one_line_and_a_day_breaks_the_run() {
    let messages = vec![
        msg("1", "bob", T0),
        msg("2", "ada", T0 + 1),
        msg("3", "eve", T0 + 2),
        msg("4", "ada", T0 + DAY),
        msg("5", "bob", T0 + DAY + 1),
    ];
    let hidden = |m: &Message| m.author.0 != "bob";
    let items = group_timeline_in(&messages, &[], 0, false, false, &hidden);
    assert_eq!(
        items[1..],
        [
            Item::Message {
                index: 0,
                header: true
            },
            Item::Blocked { first: 1, count: 2 },
            Item::Day(day_number(T0 + DAY, 0)),
            Item::Blocked { first: 3, count: 1 },
            Item::Message {
                index: 4,
                header: true
            },
        ]
    );
}

#[test]
fn a_blocked_persons_message_is_hidden_until_shown_and_until_the_chat_is_left() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    block(&mut c, "ada");
    let m = msg("m1", "ada", T0);
    assert!(c.hides(&m));
    assert!(!c.hides(&msg("m2", "bob", T0)));
    let webhook = Message {
        webhook: Some(crate::backend::WebhookSource {
            id: "w".into(),
            name: "hook".into(),
            avatar_url: None,
        }),
        ..msg("m3", "ada", T0)
    };
    assert!(!c.hides(&webhook));
    c.show_blocked(&m.channel, [m.id.clone()]);
    assert!(!c.hides(&m));
    open(&mut c, "g1", "c1");
    assert!(!c.hides(&m), "opening the same chat again keeps it");
    open(&mut c, "g1", "c2");
    open(&mut c, "g1", "c1");
    assert!(c.hides(&m));
}

#[test]
fn blocked_messages_give_no_unread_mark_mention_or_typing() {
    let mut c = chat();
    open(&mut c, "g1", "c2");
    block(&mut c, "ada");
    incoming(&mut c, "c1", "ada", "hi @me", "m1");
    assert_eq!(c.community_badge(&"g1".into(), T0), (0, 0));
    c.on_event(
        Event::Typing {
            channel: "c2".into(),
            user: uid("ada"),
        },
        T0,
    );
    assert!(c.typing_names(&"c2".into(), T0).is_empty());
    incoming(&mut c, "c1", "bob", "hi", "m2");
    assert_eq!(c.community_badge(&"g1".into(), T0).0, 1);
}

#[test]
fn a_conversation_with_only_a_blocked_person_is_not_listed_and_is_left() {
    let mut c = chat();
    let group = DmChannel {
        id: ChannelId::new("group"),
        participants: vec![user("ada"), user("bob")],
        group: true,
        ..c.dm(&"d1".into()).unwrap().clone()
    };
    // A group stays a group when all but one have left it.
    let left = DmChannel {
        id: ChannelId::new("left"),
        participants: vec![user("ada")],
        ..group.clone()
    };
    c.add_dm(group);
    c.add_dm(left);
    c.select_dm(&"d1".into());
    incoming(&mut c, "d1", "ada", "hi", "m1");
    block(&mut c, "ada");
    assert_eq!(c.nav, Nav::Home, "blocked while it was open");
    assert_eq!(
        c.listed_dms().map(|d| d.id.0.as_str()).collect::<Vec<_>>(),
        ["left", "group"]
    );
    assert!(
        c.switcher_results("ada")
            .iter()
            .all(|h| h.target != Nav::Dm("d1".into()))
    );
    assert!(!c.nav_exists(&Nav::Dm("d1".into())));
    c.select_dm(&"d1".into());
    assert_eq!(c.nav, Nav::Home);
    c.set_block(&uid("ada"), false);
    assert_eq!(c.listed_dms().count(), 3);
    assert_eq!(
        c.timeline(&"d1".into()).unwrap().messages.len(),
        1,
        "its messages stay"
    );
}

#[test]
fn an_account_with_nothing_is_told_apart_once_its_conversations_are_read() {
    let mut c = Chat::new(user("me"));
    assert!(!c.nothing_yet(), "not read yet");
    c.set_dms(vec![]);
    assert!(c.nothing_yet());
    assert!(!chat().nothing_yet());
}

#[test]
fn the_request_note_stands_in_a_conversation_until_everybody_accepted() {
    let mut c = Chat::new(user("me"));
    let mut dm = crate::app::test_dm("d", &["ada", "bob"]);
    dm.pending = vec![UserId::new("bob")];
    c.set_dms(vec![dm.clone()]);
    assert_eq!(
        c.request_note(&ChannelId::new("d")).unwrap(),
        "bob sees this as a request until they accept"
    );
    let d = ChannelId::new("d");
    assert_eq!(c.not_asked_line(&d), None);
    c.not_asked.insert(d.clone(), vec![UserId::new("bob")]);
    assert_eq!(c.request_note(&d), None, "he sees nothing yet");
    assert_eq!(c.not_asked_line(&d).unwrap(), "bob has not been asked yet");
    dm.pending = vec![];
    c.set_dms(vec![dm]);
    assert_eq!(c.request_note(&ChannelId::new("d")), None);
    assert_eq!(c.not_asked_line(&d), None, "he is in");
}

#[test]
fn a_typed_address_means_the_person_one_knows() {
    let mut c = chat();
    let mut ada = user("ada");
    ada.handle = "Ada@x.org".into();
    c.add_dm(crate::app::test_dm_of("d", vec![ada]));
    assert_eq!(c.typed_target("ada@x.org"), Some(UserId::new("ada")));
    assert_eq!(c.typed_target("zed@x.org"), Some(UserId::new("zed@x.org")));
    assert_eq!(c.typed_target("ada"), None);
    assert_eq!(c.write_suggestions(&[], "ada").len(), 1);
}

#[test]
fn the_quick_search_offers_to_write_to_an_address_first() {
    let c = chat();
    let hits = c.switcher_results(" Zed@x.org ");
    assert_eq!(hits[0].label, "Write to zed@x.org");
    assert_eq!(hits[0].write.as_deref(), Some("zed@x.org"));
    assert!(c.switcher_results("c3").iter().all(|h| h.write.is_none()));
}

// ---- somebody else's persona: nothing of the account shows where it is presented ----

/// `g1` presents ada as "Ada (work)", and it has a voice channel.
fn masked() -> Chat {
    let mut chat = chat();
    let mut detail = chat.detail(&CommunityId::new("g1")).unwrap().clone();
    detail.users = vec![
        as_persona(user("ada"), "work", "Ada (work)", "pic-work"),
        user("bob"),
    ];
    detail.voice = vec![channel("v1")];
    chat.set_detail(detail);
    chat
}

#[test]
fn a_voice_channel_belongs_to_its_community() {
    let chat = masked();
    let v = ChannelId::new("v1");
    assert_eq!(
        chat.user_name_in(&chat.nav_of(&v), &uid("ada")),
        "Ada (work)"
    );
}

#[test]
fn typing_and_snippets_name_the_persona() {
    let mut chat = masked();
    open(&mut chat, "g1", "c1");
    assert_eq!(chat.snippet("hi <@ada>"), "hi @Ada (work)");
    chat.on_event(
        Event::Typing {
            channel: ChannelId::new("c1"),
            user: uid("ada"),
        },
        T0,
    );
    // Asked for while somewhere else is open, as for a lane beside the main chat.
    open(&mut chat, "g2", "c3");
    assert_eq!(
        chat.typing_names(&ChannelId::new("c1"), T0),
        ["Ada (work)".to_owned()]
    );
}

#[test]
fn the_colour_of_a_persona_is_its_own() {
    let mut chat = masked();
    open(&mut chat, "g1", "c1");
    assert_eq!(chat.seed_of(&uid("ada")), "persona:work");
    assert_eq!(chat.seed_of(&uid("bob")), "bob");
}

#[test]
fn the_time_is_written_as_the_locale_does() {
    // LC_ALL wins over LC_TIME, which wins over LANG; an empty one is unset.
    let twelve = |a, t, l| twelve_hour_locale([a, t, l].map(|v: Option<&str>| v));
    assert!(twelve(None, None, Some("en_US.UTF-8")));
    assert!(!twelve(None, Some("de_DE.UTF-8"), Some("en_US.UTF-8")));
    assert!(!twelve(Some("nb_NO.UTF-8"), Some("en_US.UTF-8"), None));
    assert!(twelve(Some(""), Some("en_AU@euro"), None));
    // Unknown is 24 hours.
    assert!(!twelve(None, None, None));
    assert!(!twelve(None, None, Some("C.UTF-8")));
    assert!(!twelve(None, None, Some("en_DK.UTF-8")));

    assert_eq!(clock(9 * 3_600_000 + 10 * 60_000, true), "9:10 AM");
    assert_eq!(clock(5 * 60_000, true), "12:05 AM");
    assert_eq!(clock(12 * 3_600_000, true), "12:00 PM");
    assert_eq!(clock(23 * 3_600_000 + 59 * 60_000, true), "11:59 PM");
    assert_eq!(clock(9 * 3_600_000 + 10 * 60_000, false), "09:10");
}

#[test]
fn one_word_for_each_presence() {
    assert_eq!(Presence::Idle.label(), "Idle");
    assert_eq!(Presence::Offline.label(), "Offline");
    assert_eq!(Presence::Offline.own_label(), "Invisible");
    assert_eq!(Presence::Dnd.own_label(), "Do not disturb");
}

#[test]
fn a_ring_and_a_call_name_the_persona() {
    let mut chat = masked();
    let ring = crate::calls::Ring {
        call_id: "k".into(),
        channel: ChannelId::new("v1"),
        from: uid("ada"),
        muted: false,
    };
    open(&mut chat, "g2", "c3");
    assert_eq!(chat.caller_name(&ring), "Ada (work)");

    let member = |user: &str, connection: &str| crate::voice::RoomMember {
        user: uid(user),
        connection_id: connection.into(),
        name: format!("account {user}"),
        speaking: false,
        muted: false,
        deafened: false,
        server_muted: false,
        server_deaf: false,
        camera: true,
        screen: false,
        unverified: false,
        is_me: false,
    };
    let mut snap = crate::voice::VoiceSnapshot::default();
    snap.rooms.insert(
        ChannelId::new("v1"),
        vec![member("ada", "1"), member("bob", "2")],
    );
    snap.tiles.push(crate::voice::VideoTile {
        tile: crate::voice::TileRef {
            id: "t".into(),
            kind: crate::voice::TileKind::Camera,
            connection_id: "1".into(),
            local: false,
        },
        name: "account ada".into(),
        picture: None,
    });
    chat.name_participants(&mut snap);
    let names: Vec<&str> = snap.rooms[&ChannelId::new("v1")]
        .iter()
        .map(|m| m.name.as_str())
        .collect();
    assert_eq!(names, ["Ada (work)", "bob"]);
    assert_eq!(snap.tiles[0].name, "Ada (work)");
}

#[test]
fn a_call_in_a_place_not_known_yet_never_names_the_account() {
    let chat = masked();
    let member = |user: &str, connection: &str| crate::voice::RoomMember {
        user: uid(user),
        connection_id: connection.into(),
        name: format!("account {user}"),
        is_me: user == "me",
        ..crate::voice::RoomMember::default()
    };
    let tile = |connection: &str| crate::voice::VideoTile {
        tile: crate::voice::TileRef {
            id: connection.into(),
            kind: crate::voice::TileKind::Camera,
            connection_id: connection.into(),
            local: false,
        },
        name: "account gone".into(),
        picture: None,
    };
    let mut snap = crate::voice::VoiceSnapshot::default();
    // No community known has `v9`, and `zed` is nobody the chat has met.
    snap.rooms.insert(
        ChannelId::new("v9"),
        vec![member("zed", "1"), member("me", "2")],
    );
    snap.tiles = vec![tile("1"), tile("7")];
    chat.name_participants(&mut snap);
    let members = &snap.rooms[&ChannelId::new("v9")];
    let names: Vec<&str> = members.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["zed", "me"], "in the order they joined");
    assert!(members[1].is_me);
    assert_eq!(snap.tiles[0].name, "zed");
    // A picture whose sender the room does not list (yet).
    assert_eq!(snap.tiles[1].name, "Someone");
}

// ---- a chat beside the main one, people who left, and nicks ----

/// [`masked`] with ada also in a conversation `d1`, where she is herself, and `g1` open.
fn beside() -> Chat {
    let mut chat = masked();
    open(&mut chat, "g1", "c1");
    chat
}

fn detail_of(chat: &Chat, g: &str) -> CommunityDetail {
    chat.detail(&CommunityId::new(g)).unwrap().clone()
}

fn in_g1() -> Nav {
    Nav::Channel(CommunityId::new("g1"), ChannelId::new("c1"))
}

#[test]
fn a_message_beside_the_main_chat_names_people_by_its_own_place() {
    let chat = beside();
    let mut m = msg("m1", "ada", T0);
    m.channel = ChannelId::new("d1");
    assert_eq!(chat.author_name(&m), "ada");
    m.content = "hi <@ada>".into();
    assert_eq!(chat.snippet_of(&m), "hi @ada");
}

#[test]
fn whoever_leaves_keeps_the_persona_last_seen() {
    let mut chat = beside();
    let mut detail = detail_of(&chat, "g1");
    detail.users.retain(|u| u.id != uid("ada"));
    chat.set_detail(detail);
    assert_eq!(chat.user_name_in(&in_g1(), &uid("ada")), "Ada (work)");
    assert_eq!(chat.seed_of(&uid("ada")), "persona:work");
    assert_eq!(chat.avatar_of(&uid("ada")), Some("pic-work"));
}

#[test]
fn somebody_of_whom_a_place_knows_nothing_shows_by_address() {
    let mut chat = beside();
    let mut zed = user("zed@x.org");
    zed.name = "Zed Account".into();
    zed.avatar = Some("pic-zed".into());
    chat.add_dm(crate::app::test_dm_of("d9", vec![zed]));
    assert_eq!(chat.user_name_in(&in_g1(), &uid("zed@x.org")), "zed");
    assert_eq!(chat.avatar_of(&uid("zed@x.org")), None);
    // In the conversation with them they are there, and so is one's own name everywhere.
    let dm = Nav::Dm(ChannelId::new("d9"));
    assert_eq!(chat.user_name_in(&dm, &uid("zed@x.org")), "Zed Account");
    assert_eq!(chat.user_name_in(&in_g1(), &uid("me")), "me");
}

#[test]
fn somebody_who_left_a_group_keeps_the_persona_last_seen() {
    let mut chat = chat();
    let group = |who: Vec<User>| {
        let mut d = crate::app::test_dm_of("gr", who);
        d.group = true;
        d
    };
    let ada = as_persona(user("ada"), "work", "Ada (work)", "pic-work");
    chat.set_dms(vec![group(vec![ada, user("bob")])]);
    chat.set_dms(vec![group(vec![user("bob")])]);
    let nav = Nav::Dm(ChannelId::new("gr"));
    assert_eq!(chat.user_name_in(&nav, &uid("ada")), "Ada (work)");
}

#[test]
fn a_nick_belongs_to_the_member_in_its_community() {
    let mut chat = beside();
    let mut detail = detail_of(&chat, "g1");
    detail.members = vec![
        Member {
            user: uid("ada"),
            roles: vec![],
            nick: Some("Countess".into()),
        },
        Member {
            user: uid("bob"),
            roles: vec![],
            nick: Some("Bobby".into()),
        },
    ];
    chat.set_detail(detail);
    // Over the persona's name, with the persona's picture and colour.
    assert_eq!(chat.user_name_in(&in_g1(), &uid("ada")), "Countess");
    assert_eq!(chat.seed_of(&uid("ada")), "persona:work");
    assert_eq!(chat.avatar_of(&uid("ada")), Some("pic-work"));
    assert_eq!(chat.user_name_in(&in_g1(), &uid("bob")), "Bobby");
    // Nowhere else.
    let g2 = Nav::Channel(CommunityId::new("g2"), ChannelId::new("c3"));
    assert_eq!(chat.user_name_in(&g2, &uid("bob")), "bob");
    assert_eq!(chat.user_name_in(&Nav::Home, &uid("bob")), "bob");
}

#[test]
fn the_profile_of_somebody_who_is_not_there_shows_what_the_place_knows() {
    let mut chat = beside();
    let nav = in_g1();
    assert!(chat.gone_as(&nav, &uid("ada")).is_none(), "she is there");
    assert!(chat.gone_as(&nav, &uid("me")).is_none());
    let (stranger, masked) = chat.gone_as(&nav, &uid("zed@x.org")).unwrap();
    assert_eq!((stranger.name.as_str(), masked), ("zed", true));
    let mut detail = detail_of(&chat, "g1");
    detail.users.clear();
    chat.set_detail(detail);
    let (ada, masked) = chat.gone_as(&nav, &uid("ada")).unwrap();
    assert_eq!((ada.name.as_str(), masked), ("Ada (work)", true));
    let (bob, masked) = chat.gone_as(&nav, &uid("bob")).unwrap();
    assert_eq!((bob.name.as_str(), masked), ("bob", false));
}

#[test]
fn a_name_beside_the_main_chat_takes_no_role_colour_from_it() {
    let mut chat = beside();
    let mut detail = detail_of(&chat, "g1");
    detail.roles = vec![Role {
        id: RoleId::new("red"),
        name: "red".into(),
        color: Some([255, 0, 0]),
        rank: 1,
        hoisted: false,
        mentionable: false,
    }];
    detail.members = vec![Member {
        user: uid("ada"),
        roles: vec![RoleId::new("red")],
        nick: None,
    }];
    chat.set_detail(detail);
    let mut m = msg("m1", "ada", T0);
    assert_eq!(chat.author_colour(&m), Some([255, 0, 0]));
    m.channel = ChannelId::new("d1");
    assert_eq!(chat.author_colour(&m), None);
}

#[test]
fn a_hash_suggests_channels_and_the_picked_one_is_linked() {
    use iced::widget::text_editor::{Action, Content, Motion};
    let mut c = chat();
    c.select_channel(&CommunityId::new("g1"), &ChannelId::new("c1"));
    let mut content = Content::with_text("go #c");
    content.perform(Action::Move(Motion::DocumentEnd));
    let pop = crate::compose_keys::mention_popup(&c, &content).expect("popup");
    let names: Vec<&str> = pop.candidates.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["c1", "c2"]);
    assert!(crate::compose_keys::complete_mention(&mut content, &pop, 1));
    assert_eq!(content.text().trim_end(), "go #c2");
    assert_eq!(c.resolve_mentions("go #c2").text, "go <#c2>");
    // Another community's channels are not offered or linked; a DM has none.
    assert_eq!(c.resolve_mentions("#c3").text, "#c3");
    c.select_dm(&ChannelId::new("d1"));
    assert!(crate::compose_keys::mention_popup(&c, &content).is_none());
    assert_eq!(c.resolve_mentions("#c2").text, "#c2");
}

#[test]
fn editing_shows_the_channel_name_and_previews_name_it() {
    let mut c = chat();
    c.select_channel(&CommunityId::new("g1"), &ChannelId::new("c1"));
    assert_eq!(c.mention_text("in <#c2> <#zz>"), "in #c2 <#zz>");
    assert_eq!(c.snippet("in <#c2> <#zz>"), "in #c2 #unknown");
    // Without names a preview keeps the link, to be named where it is drawn.
    assert_eq!(snippet("in <#c2>"), "in <#c2>");
    assert_eq!(c.name_links("in <#c2> <#zz>"), "in #c2 #unknown");
}

#[test]
fn a_cut_preview_leaves_no_half_channel_link() {
    let long = format!("{} <#abcdefghijklmnop> end", "x".repeat(70));
    assert_eq!(snippet(&long), format!("{} ...", "x".repeat(70)));
}

#[test]
fn an_edit_names_only_links_that_become_links_again() {
    let mut c = chat();
    c.select_channel(&CommunityId::new("g1"), &ChannelId::new("c1"));
    let nav = c.nav.clone();
    // Another community's channel and links glued to what is around stay as they are.
    assert_eq!(
        c.edit_text_in(&nav, "<#c2> <#c3> **<#c2>** x<#c2> <#c2>s (<#c2>)"),
        "#c2 <#c3> **<#c2>** x<#c2> <#c2>s (#c2)"
    );
    c.select_dm(&ChannelId::new("d1"));
    let nav = c.nav.clone();
    assert_eq!(c.edit_text_in(&nav, "<#c2>"), "<#c2>");
}

#[test]
fn suggestions_tell_same_named_channels_apart() {
    let mut c = chat();
    let g = CommunityId::new("g1");
    let mut d = c.detail(&g).unwrap().clone();
    let mut twin = d.categories[0].channels[0].clone();
    twin.id = ChannelId::new("twin");
    let mut room = twin.clone();
    room.id = ChannelId::new("room");
    d.categories[0].channels.push(twin);
    d.voice = vec![room];
    let category = d.categories[0].name.clone();
    c.set_detail(d);
    c.select_channel(&g, &ChannelId::new("c1"));
    let nav = c.nav.clone();
    let hint = |id: &str| c.channel_hint(&nav, &ChannelId::new(id));
    assert_eq!(hint("twin"), (false, Some(category)));
    assert_eq!(hint("c2"), (false, None));
    assert_eq!(hint("room"), (true, None));
}

fn read_elsewhere(c: &mut Chat, up_to: &str, mentions: u32, newest: Option<&str>) {
    let event = Event::ReadElsewhere {
        channel: ChannelId::new("c3"),
        up_to: Some(MessageId::new(up_to)),
        mentions,
        newest: newest.map(MessageId::new),
    };
    c.on_event(event, T0);
}

fn c3(c: &Chat) -> (u32, u32) {
    let ch = c.channel(&ChannelId::new("c3")).unwrap();
    (ch.unread, ch.mentions)
}

#[test]
fn read_elsewhere_up_to_the_newest_clears_a_channel_never_opened() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    incoming(&mut c, "c3", "ada", "hello", "m1");
    incoming(&mut c, "c3", "ada", "hey <@me> look", "m2");
    read_elsewhere(&mut c, "m2", 0, None);
    assert_eq!(c3(&c), (0, 0));
}

#[test]
fn read_elsewhere_never_raises_the_mentions() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    incoming(&mut c, "c3", "ada", "hello", "m1");
    // The server counts the mention that has not come in here.
    read_elsewhere(&mut c, "m1", 1, None);
    incoming(&mut c, "c3", "ada", "hey <@me> look", "m2");
    assert_eq!(c3(&c), (1, 1));
}

#[test]
fn read_elsewhere_behind_the_newest_keeps_the_badge() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    incoming(&mut c, "c3", "ada", "hey <@me> look", "m1");
    incoming(&mut c, "c3", "ada", "hello", "m2");
    read_elsewhere(&mut c, "m1", 0, None);
    assert_eq!(c3(&c), (2, 0));
}

#[test]
fn read_elsewhere_knows_the_newest_from_the_start() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    c.channel_mut(&ChannelId::new("c3")).unwrap().unread = 1;
    read_elsewhere(&mut c, "m4", 0, Some("m5"));
    assert_eq!(c3(&c), (1, 0));
    read_elsewhere(&mut c, "m5", 0, Some("m5"));
    assert_eq!(c3(&c), (0, 0));
}

#[test]
fn read_elsewhere_then_a_new_message_counts_and_an_older_read_changes_nothing() {
    let mut c = chat();
    open(&mut c, "g1", "c1");
    incoming(&mut c, "c3", "ada", "hello", "m2");
    read_elsewhere(&mut c, "m2", 0, None);
    incoming(&mut c, "c3", "ada", "read before it got here", "m1");
    assert_eq!(c3(&c), (0, 0));
    incoming(&mut c, "c3", "ada", "hey <@me>", "m3");
    assert_eq!(c3(&c), (1, 1));
    read_elsewhere(&mut c, "m1", 0, None);
    assert_eq!(c3(&c), (1, 1));
}
