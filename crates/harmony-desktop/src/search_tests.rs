// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use std::sync::Arc;

use super::*;
use crate::app::{Dialog, JumpMsg};
use crate::backend::*;
use crate::mock::MockBackend;
use crate::state::Nav;

const NOW: Millis = 1_798_200_000_000;

fn marked<'a>(text: &'a str, query: &str) -> Vec<&'a str> {
    matches(text, query).into_iter().map(|r| &text[r]).collect()
}

#[test]
fn every_occurrence_is_found_ignoring_case() {
    assert_eq!(marked("Tea, TEA and tea", " tea "), ["Tea", "TEA", "tea"]);
    assert!(matches("tea", "").is_empty());
    assert!(matches("tea", "   ").is_empty());
    assert_eq!(marked("aaaa", "aa"), ["aa", "aa"]);
}

#[test]
fn case_is_ignored_without_slicing_inside_a_letter() {
    // "İ" grows when lowercased, so the places in a lowercased copy do not fit the text.
    assert_eq!(marked("İİ 🎉 Kafé", "kafé"), ["Kafé"]);
    assert_eq!(marked("İstanbul 🎉", "i"), ["İ"]);
    assert_eq!(marked("x İİİİ 🎉🎉 end", "🎉"), ["🎉", "🎉"]);
    assert_eq!(marked("ΟΔΟΣ", "οδος"), ["ΟΔΟΣ"]);
    assert_eq!(marked("straße ẞ", "ß"), ["ß", "ẞ"]);
}

#[test]
fn a_long_text_is_cut_around_the_first_match() {
    let short = "a".repeat(76) + " tea";
    assert_eq!(piece(&short, "tea").0, short);
    let long = format!("{} tea {}", "İ".repeat(60), "🎉".repeat(60));
    let (cut, marks) = piece(&long, "tea");
    assert_eq!(
        cut,
        format!("...{} tea {}...", "İ".repeat(39), "🎉".repeat(39))
    );
    assert_eq!(
        marks.iter().map(|r| &cut[r.clone()]).collect::<Vec<_>>(),
        ["tea"]
    );
    assert_eq!(piece("two\nlines", "two").0, "two lines");
}

#[test]
fn the_time_today_else_the_date() {
    // 2026-12-24 23:30 UTC.
    let at = 1_798_155_000_000;
    assert_eq!(when_label(at, at + 60_000, 0), "23:30");
    assert_eq!(when_label(at, at + 3_600_000, 0), "24 Dec 2026");
    assert_eq!(when_label(at, at + 3_600_000, 60), "00:30");
}

#[test]
fn a_row_out_of_view_is_scrolled_to() {
    assert_eq!(keep_in_view(100.0, 20.0, 30.0, 0.0), None);
    assert_eq!(keep_in_view(100.0, 90.0, 30.0, 0.0), Some(20.0));
    assert_eq!(keep_in_view(100.0, 10.0, 30.0, 50.0), Some(10.0));
}

fn user(id: &str, name: &str) -> User {
    User {
        id: UserId::new(id),
        name: name.to_owned(),
        handle: format!("{id}@example.org"),
        presence: Presence::Online,
        status: crate::status::UserStatus::default(),
        avatar: None,
        bot: false,
        persona: None,
    }
}

fn msg(channel: &str, id: &str, author: &str, ts: Millis, content: &str) -> Message {
    Message {
        dropped_pictures: vec![],
        emoji_pictures: vec![],
        id: MessageId::new(id),
        channel: ChannelId::new(channel),
        author: UserId::new(author),
        content: content.to_owned(),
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

fn dm(id: &str, with: User) -> DmChannel {
    DmChannel {
        host: None,
        id: ChannelId::new(id),
        participants: vec![with],
        group: false,
        name: None,
        unread: 0,
        last_activity: NOW,
        status: DmStatus::Open,
        pending: vec![],
        my_persona: None,
    }
}

/// A community "One" with #c1 and #c2, and DMs with Ada and with Bob.
fn chat() -> Chat {
    let community = Community {
        id: CommunityId::new("g1"),
        name: "One".into(),
        icon: None,
        banner: None,
        description: String::new(),
        host: String::new(),
    };
    let channel = |id: &str| Channel {
        id: ChannelId::new(id),
        name: id.to_owned(),
        topic: String::new(),
        unread: 0,
        mentions: 0,
        slowmode: 0,
        kind: ChannelKind::Text,
        private: false,
    };
    let mut chat = Chat::new(user("me", "Me"));
    chat.set_communities(vec![community.clone()]);
    chat.set_detail(CommunityDetail {
        voice: vec![],
        community,
        categories: vec![Category {
            id: CategoryId::new("cat"),
            name: "Text".into(),
            channels: vec![channel("c1"), channel("c2")],
        }],
        roles: vec![],
        members: vec![],
        users: vec![user("ada", "Ada"), user("bob", "Bob")],
        perms: ModPerms::default(),
        owner: None,
        my_persona: None,
        expressions: Expressions::default(),
        integrations: Integrations::default(),
    });
    chat.set_dms(vec![
        dm("d1", user("ada", "Ada")),
        dm("d2", user("bob", "Bob")),
    ]);
    chat
}

fn say(chat: &mut Chat, m: Message) {
    let channel = m.channel.clone();
    let page = MessagePage {
        messages: vec![m],
        has_more: false,
    };
    let mut all = chat
        .timeline(&channel)
        .map_or_else(Vec::new, |t| t.messages.clone());
    all.extend(page.messages);
    let _ = chat.on_page(
        &channel,
        MessagePage {
            messages: all,
            has_more: false,
        },
        false,
    );
}

fn ids(hits: &[MessageHit]) -> Vec<&str> {
    hits.iter().map(|h| h.id.0.as_str()).collect()
}

#[test]
fn messages_are_found_newest_first_with_who_where_and_when() {
    let mut c = chat();
    say(
        &mut c,
        msg("c1", "m1", "ada", NOW - 90_000_000, "**Tea** at four"),
    );
    say(
        &mut c,
        msg("d1", "m2", "bob", NOW - 1_000, "more tea, <@ada>?"),
    );
    say(&mut c, msg("c2", "m3", "ada", NOW - 2_000, "coffee"));
    let hits = c.search_messages(" tea", NOW, 0);
    assert_eq!(ids(&hits), ["m2", "m1"]);
    assert_eq!(
        (hits[0].author.as_str(), hits[0].place.as_str()),
        // Bob is not in the conversation with Ada: nothing of his account is taken for it.
        ("bob", "Ada")
    );
    assert_eq!(hits[0].piece, "more tea, @Ada?");
    assert_eq!(hits[1].place, "#c1, One");
    assert_eq!(hits[1].piece, "Tea at four");
    assert!(hits[1].when.ends_with("2026"), "{}", hits[1].when);
    assert_eq!(hits[0].when.len(), 5);
    assert_eq!(ids(&c.search_messages("@ada", NOW, 0)), ["m2"]);
    assert!(c.search_messages("**", NOW, 0).is_empty());
    assert!(c.search_messages("  ", NOW, 0).is_empty());
}

#[test]
fn at_most_fifty_messages() {
    let mut c = chat();
    for i in 0..60 {
        say(&mut c, msg("c1", &format!("m{i}"), "ada", NOW + i, "tea"));
    }
    let hits = c.search_messages("tea", NOW, 0);
    assert_eq!(hits.len(), 50);
    assert_eq!(hits[0].id.0, "m59");
}

#[test]
fn blocked_unsent_and_stickers_are_left_out() {
    let mut c = chat();
    say(&mut c, msg("c1", "from-bob", "bob", NOW, "tea"));
    say(&mut c, msg("d2", "in-bobs-dm", "me", NOW, "tea"));
    for (id, delivery) in [
        ("sending", Delivery::Sending),
        ("failed", Delivery::Failed("no".into())),
        ("problem", Delivery::Problem("no".into())),
        ("unverified", Delivery::Unverified),
    ] {
        let mut m = msg("c1", id, "me", NOW, "tea");
        m.delivery = delivery;
        say(&mut c, m);
    }
    let mut sticker = msg("c1", "sticker", "ada", NOW, "");
    sticker.sticker = Some("tea".into());
    sticker.attachments = vec![Attachment {
        id: "f".into(),
        name: "tea.png".into(),
        size: 1,
        mime: "image/png".into(),
    }];
    say(&mut c, sticker);
    let mut marked = msg("c1", "marked", "ada", NOW - 1, "tea");
    marked.device = Some(DeviceMark::Unapproved);
    say(&mut c, marked);
    c.set_block(&UserId::new("bob"), true);
    let hits = c.search_messages("tea", NOW, 0);
    assert_eq!(ids(&hits), ["marked"]);
    assert_eq!(hits[0].device, Some(DeviceMark::Unapproved));
}

fn thread_info() -> ThreadInfo {
    ThreadInfo {
        id: ThreadId::new("t"),
        channel: ChannelId::new("c1"),
        name: "Kettle".into(),
        owner: UserId::new("ada"),
        origin: None,
        archived: false,
        locked: false,
        auto_archive_minutes: 1440,
        last_activity: NOW,
        last_message: None,
        message_count: 2,
        created_at: NOW,
        last_read: None,
        mention_count: 0,
    }
}

fn with_thread(c: &mut Chat) {
    c.threads.upsert(thread_info());
    c.threads.open(&ChannelId::new("c1"), &ThreadId::new("t"));
    let mut a = msg("c1", "t1", "ada", NOW - 5, "tea in a thread");
    a.thread = Some(ThreadId::new("t"));
    let mut b = msg("c1", "t2", "ada", NOW - 4, "biscuits");
    b.thread = Some(ThreadId::new("t"));
    let _ = c.threads.on_page(
        &ThreadId::new("t"),
        MessagePage {
            messages: vec![a, b],
            has_more: false,
        },
    );
}

#[test]
fn the_loaded_thread_is_searched_under_its_name() {
    let mut c = chat();
    with_thread(&mut c);
    let hits = c.search_messages("tea", NOW, 0);
    assert_eq!(ids(&hits), ["t1"]);
    assert_eq!(hits[0].place, "Kettle");
    assert_eq!(hits[0].thread, Some(ThreadId::new("t")));
}

fn app() -> App {
    let (mut app, _) = App::boot(
        Arc::new(MockBackend::new()),
        Arc::new(crate::picker::FixedPicker::default()),
    );
    let mut c = chat();
    say(&mut c, msg("c1", "m1", "ada", NOW - 30, "tea one"));
    say(&mut c, msg("c1", "m2", "ada", NOW - 20, "other"));
    say(&mut c, msg("d1", "m3", "ada", NOW - 10, "tea two"));
    app.chat = Some(c);
    app.lane_memory = crate::lanes::Memory::default();
    app.pending_extras.clear();
    let _ = app.update(Msg::SelectChannel(
        CommunityId::new("g1"),
        ChannelId::new("c1"),
    ));
    app
}

fn search_for(app: &mut App, query: &str) {
    let _ = app.update(Msg::OpenDialog(Dialog::Switcher {
        query: String::new(),
        selected: 0,
    }));
    let _ = app.update(Msg::SwitcherQuery(query.to_owned()));
}

fn highlighted<'a>(app: &'a App, channel: &str) -> Option<&'a str> {
    let c = app.chat.as_ref().unwrap();
    c.timeline(&ChannelId::new(channel))?
        .highlight
        .as_ref()
        .map(|(id, _)| id.0.as_str())
}

fn selected(app: &App) -> usize {
    match app.dialog {
        Some(Dialog::Switcher { selected, .. }) => selected,
        _ => panic!("the search is not open"),
    }
}

#[test]
fn hits_are_found_when_the_query_changes_and_forgotten_on_closing() {
    let mut app = app();
    search_for(&mut app, "tea");
    assert_eq!(ids(&app.search_hits), ["m3", "m1"]);
    let _ = app.update(Msg::CloseDialog);
    assert!(app.search_hits.is_empty());
}

#[test]
fn the_arrows_go_through_places_and_messages_as_one_list() {
    let mut app = app();
    search_for(&mut app, "c");
    let places = app.chat.as_ref().unwrap().switcher_results("c").len();
    assert!(places >= 2);
    search_for(&mut app, "tea");
    let _ = app.update(Msg::SwitcherMove(-1));
    assert_eq!(selected(&app), 1, "no places: the last message");
    let _ = app.update(Msg::SwitcherMove(1));
    assert_eq!(selected(&app), 0);
}

#[test]
fn picking_a_message_opens_its_chat_and_goes_to_it() {
    let mut app = app();
    search_for(&mut app, "tea");
    let _ = app.update(Msg::SwitcherMove(1));
    let _ = app.update(Msg::DialogSubmit);
    assert!(app.dialog.is_none());
    assert_eq!(highlighted(&app, "c1"), Some("m1"));
}

#[test]
fn a_message_of_a_dm_is_shown_beside_the_channel() {
    let mut app = app();
    search_for(&mut app, "two");
    let _ = app.update(Msg::PickHit(0));
    let c = app.chat.as_ref().unwrap();
    assert_eq!(c.current_channel(), Some(&ChannelId::new("c1")));
    assert!(app.extras.find(&Nav::Dm(ChannelId::new("d1"))).is_some());
    assert_eq!(highlighted(&app, "d1"), Some("m3"));
}

#[test]
fn picking_a_thread_message_shows_the_thread_at_it() {
    let mut app = app();
    with_thread(app.chat.as_mut().unwrap());
    app.lanes.close(crate::lanes::Lane::Threads);
    search_for(&mut app, "in a thread");
    let _ = app.update(Msg::PickHit(0));
    assert!(app.lanes.is_open(crate::lanes::Lane::Threads));
    let open = app.chat.as_ref().unwrap().threads.open.as_ref().unwrap();
    assert_eq!(
        open.highlight.as_ref().map(|(id, _)| id.0.as_str()),
        Some("t1")
    );
}

#[test]
fn a_jump_to_a_loaded_message_highlights_it_and_scrolls() {
    let mut app = app();
    let task = app.update(Msg::Locate(JumpMsg::To(MessageId::new("m1"))));
    assert_eq!(highlighted(&app, "c1"), Some("m1"));
    assert_eq!(task.units(), 1, "the list is asked to scroll");
}

/// Where the list is scrolled to, from its top, and where the row stands in it.
#[derive(Default)]
struct Seen {
    offset: f32,
    content_top: f32,
    row: Option<iced::Rectangle>,
}

impl iced::advanced::widget::Operation for Seen {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn iced::advanced::widget::Operation)) {
        operate(self);
    }

    fn container(&mut self, id: Option<&iced::widget::Id>, bounds: iced::Rectangle) {
        if id == Some(&row_id(&MessageId::new("t"))) {
            self.row = Some(bounds);
        }
    }

    fn scrollable(
        &mut self,
        _id: Option<&iced::widget::Id>,
        _bounds: iced::Rectangle,
        content_bounds: iced::Rectangle,
        translation: iced::Vector,
        _state: &mut dyn iced::advanced::widget::operation::Scrollable,
    ) {
        self.content_top = content_bounds.y;
        self.offset = translation.y;
    }
}

/// Ten high messages and forty low ones in a list that starts at its end, as a timeline does.
#[test]
fn a_jump_goes_by_where_the_message_is() {
    use iced::advanced::widget::operation::{self, Outcome};
    use iced::advanced::widget::{Operation, Tree};
    use iced::advanced::{Layout, layout};
    use iced::widget::{Column, container, scrollable, space};
    use iced::{Element, Size, Theme};

    const VIEW: f32 = 600.0;
    for target in [0, 4, 10, 30, 49] {
        let mut list = Column::<(), Theme, ()>::new();
        for i in 0..50 {
            let row = space().height(if i < 10 { 300 } else { 24 }).width(10);
            list = list.push(if i == target {
                Element::from(container(row).id(row_id(&MessageId::new("t"))))
            } else {
                row.into()
            });
        }
        let mut list: Element<'_, (), Theme, ()> = scrollable(list)
            .id(crate::app::TIMELINE)
            .anchor_bottom()
            .into();
        let mut tree = Tree::new(&list);
        let limits = layout::Limits::new(Size::ZERO, Size::new(100.0, VIEW));
        let node = list.as_widget_mut().layout(&mut tree, &(), &limits);
        let mut run = |op: &mut dyn Operation| {
            list.as_widget_mut()
                .operate(&mut tree, Layout::new(&node), &(), op);
        };
        let mut reach = Reach::new(crate::app::TIMELINE.into(), row_id(&MessageId::new("t")));
        run(&mut operation::black_box(&mut reach));
        let Outcome::Some(y) = reach.finish() else {
            panic!("the message was not found");
        };
        run(&mut operation::scrollable::scroll_to::<()>(
            crate::app::TIMELINE.into(),
            scrollable::AbsoluteOffset {
                x: None,
                y: Some(y),
            },
        ));
        let mut seen = Seen::default();
        run(&mut seen);
        let row = seen.row.unwrap();
        let top = row.y - seen.content_top - seen.offset;
        assert!(
            top >= -0.5 && top + row.height <= VIEW + 0.5,
            "message {target} is at {top} of the view"
        );
        if target == 49 {
            assert!(
                y.abs() < 0.5,
                "the newest message keeps the list at its end"
            );
        }
    }
}

/// The list is laid out without a window and asked what the app asks it.
#[test]
fn the_chosen_row_is_scrolled_into_view() {
    use iced::advanced::widget::{Operation, Tree, operation, operation::Outcome};
    use iced::advanced::{Layout, layout};
    use iced::widget::{Column, container, scrollable, space};
    use iced::{Element, Size, Theme};

    let scrolled = |chosen: usize| {
        let mut list = Column::<(), Theme, ()>::new();
        for i in 0..10 {
            let row = space().height(30).width(10);
            list = list.push(if i == chosen {
                Element::from(container(row).id(CHOSEN))
            } else {
                row.into()
            });
        }
        let mut list: Element<'_, (), Theme, ()> = scrollable(list).id(LIST).into();
        let mut tree = Tree::new(&list);
        let limits = layout::Limits::new(Size::ZERO, Size::new(100.0, 100.0));
        let node = list.as_widget_mut().layout(&mut tree, &(), &limits);
        let mut op = InView {
            list: None,
            row: None,
        };
        list.as_widget_mut().operate(
            &mut tree,
            Layout::new(&node),
            &(),
            &mut operation::black_box(&mut op),
        );
        match op.finish() {
            Outcome::Some(y) => Some(y),
            _ => None,
        }
    };
    assert_eq!(scrolled(0), None);
    assert_eq!(scrolled(2), None);
    assert_eq!(scrolled(7), Some(140.0));
}

#[test]
fn a_hit_names_people_as_the_chat_it_is_in_does_whatever_is_open() {
    let mut c = chat();
    let fox = User {
        name: "Fox".to_owned(),
        persona: Some(PersonaMark {
            pid: "p1".into(),
            root_name: "Ada".into(),
            root_avatar: None,
        }),
        ..user("ada", "Ada")
    };
    let mut detail = c.detail(&CommunityId::new("g1")).unwrap().clone();
    detail.users = vec![fox, user("bob", "Bob")];
    c.set_detail(detail);
    say(&mut c, msg("c1", "m1", "ada", NOW, "tea, <@ada>"));
    say(&mut c, msg("d1", "m2", "ada", NOW - 1, "tea, <@ada>"));
    for nav in [
        Nav::Home,
        Nav::Channel(CommunityId::new("g1"), ChannelId::new("c1")),
        Nav::Dm(ChannelId::new("d1")),
    ] {
        c.nav = nav;
        let hits = c.search_messages("tea", NOW, 0);
        let named: Vec<(&str, &str)> = hits
            .iter()
            .map(|h| (h.author.as_str(), h.piece.as_str()))
            .collect();
        assert_eq!(
            named,
            [("Fox", "tea, @Fox"), ("Ada", "tea, @Ada")],
            "{:?}",
            c.nav
        );
        assert_eq!(c.search_messages("@fox", NOW, 0).len(), 1);
    }
}

#[test]
fn a_webhook_cannot_pass_for_a_person() {
    let mut c = chat();
    let mut m = msg("c1", "m1", "webhook:w1", NOW, "tea");
    m.webhook = Some(WebhookSource {
        id: "w1".into(),
        name: "Ada".into(),
        avatar_url: None,
    });
    say(&mut c, m);
    assert_eq!(c.search_messages("tea", NOW, 0)[0].author, "Ada (webhook)");
}
