// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The main area: the channel header, the timeline and a message with its toolbar.

use iced::widget::{
    Column, Row, button, center, column, container, mouse_area, row, rule, scrollable, space,
    stack, text, tooltip,
};
use iced::{Alignment, Color, Length, Padding};

use crate::app::{App, Dialog, Form, Msg, TIMELINE};
use crate::backend::{ChannelId, Delivery, DeviceMark, LOCKED_TEXT, Message};
use crate::icons::{self, Look, Size, icon_button};
use crate::lanes::Lane;
use crate::msgactions::{self, Action};
use crate::state::{Chat, Item, Nav, format_day, format_time};
use crate::theme::{self};

use super::*;

/// What stands where something is loading, and where a text is about to be.
const LOADING: &str = "Harmonizing...";

/// What an account without conversations and communities can do first.
fn first_screen(app: &App) -> El<'_> {
    let big = |label: &'static str, msg: Msg| {
        button(center(text(label).font(SEMI)))
            .width(260)
            .height(42)
            .on_press(msg)
    };
    let mut col = column![
        muted("You have no conversations or communities yet."),
        big(
            "Join with an invite",
            Msg::OpenDialog(Dialog::Join(Form::default()))
        )
        .style(theme::primary(theme::accent(app.accent))),
    ]
    .spacing(12)
    .align_x(Alignment::Center);
    if app.account.home_creation.as_ref().is_none_or(|c| c.allowed) {
        col = col.push(
            big(
                "Create a community",
                Msg::OpenDialog(Dialog::Create(Form::default())),
            )
            .style(theme::secondary),
        );
    }
    col = col.push(
        big("Write to somebody", super::navigation::write_to_somebody()).style(theme::secondary),
    );
    container(center(col)).width(Length::Fill).into()
}

pub(super) fn main_area<'a>(app: &'a App, chat: &'a Chat, accent: Color) -> El<'a> {
    let Some(channel) = chat.current_channel().filter(|c| !c.0.is_empty()) else {
        if chat.nothing_yet() {
            return first_screen(app);
        }
        return container(center(
            column![
                text("Pick a conversation").size(20).font(SERIF),
                muted("Choose a channel or a direct message to get started.")
            ]
            .spacing(6)
            .align_x(Alignment::Center),
        ))
        .width(Length::Fill)
        .into();
    };
    let (title, topic, is_dm) = match &chat.nav {
        Nav::Channel(_, c) => {
            let ch = chat.channel(c);
            (
                format!(
                    "{} {}",
                    ch.map_or("#", |c| c.kind.glyph()),
                    ch.map_or("", |c| c.name.as_str())
                ),
                ch.map(|c| c.topic.clone()).unwrap_or_default(),
                false,
            )
        }
        Nav::Dm(c) => (
            chat.dm(c)
                .map(crate::backend::DmChannel::title)
                .unwrap_or_default(),
            String::new(),
            true,
        ),
        Nav::Home => (String::new(), String::new(), true),
    };
    let dm_person = match &chat.nav {
        Nav::Dm(c) => chat
            .dm(c)
            .filter(|d| !d.is_group())
            .and_then(|d| d.participants.first())
            .map(|u| u.id.clone()),
        _ => None,
    };
    let title_el: El<'_> = match dm_person {
        Some(u) => button(
            text(title)
                .size(18)
                .font(SERIF)
                .wrapping(text::Wrapping::None),
        )
        .padding(0)
        .on_press(Msg::OpenProfile(u))
        .style(theme::flat(false, 0.0))
        .into(),
        None => text(title)
            .size(18)
            .font(SERIF)
            .wrapping(text::Wrapping::None)
            .into(),
    };
    // The title and the topic are cut where the room ends; the buttons are laid out first.
    let mut name = row![title_el].spacing(8).align_y(Alignment::Center);
    if let Nav::Channel(_, c) = &chat.nav
        && chat.channel(c).is_some_and(|ch| ch.private)
    {
        name = name.push(crate::view::lock_button(app, c, false));
    }
    // In a narrow window the header has no room for the topic or the search box's words.
    let narrow = crate::pointer::window().width < 900.0;
    if !topic.is_empty() && !narrow {
        name = name.push(text("|").color(theme::t().text_faint));
        name = name.push(
            text(topic)
                .size(13)
                .color(theme::t().text_muted)
                .wrapping(text::Wrapping::None),
        );
    }
    let name = container(name).width(Length::Fill).clip(true);
    let mut head = row![name].spacing(8).align_y(Alignment::Center);
    if let Nav::Dm(c) = &chat.nav
        && let Some(label) = show_as(
            chat.dm(c).and_then(|d| d.my_persona.as_deref()),
            &app.personas,
            app.personas_listed,
        )
    {
        head = head.push(tip(
            button(text(label).size(12))
                .padding([5, 10])
                .on_press(Msg::AskPersona(crate::app::PersonaFor::Dm(c.clone())))
                .style(theme::flat(false, 6.0)),
            "Which of your identities this chat shows",
        ));
    }
    let lane_ctx = crate::view_lanes::ctx(chat, channel, matches!(chat.nav, Nav::Dm(_)));
    let mut set = app.lanes.clone();
    if lane_ctx == crate::lanes::Ctx::Dm {
        set.close(Lane::Members);
    }
    for (lane, open) in crate::lanes::header_lanes(&set, lane_ctx, App::lane_room()) {
        let unread = lane == Lane::Threads && !open && chat.threads.unread_in(channel) > 0;
        let (bytes, label, msg) = match lane {
            Lane::Threads => (
                icons::THREAD,
                if unread {
                    "Threads (new messages)".to_owned()
                } else {
                    "Threads".to_owned()
                },
                crate::threads::ThreadMsg::ToggleList.into(),
            ),
            Lane::Pins => (
                icons::PIN,
                match chat.pins(channel).len() {
                    0 => "Pinned messages".to_owned(),
                    n => format!("Pinned messages ({n})"),
                },
                crate::expressions::ExprMsg::TogglePins.into(),
            ),
            _ => (
                icons::PEOPLE,
                "Toggle member list".to_owned(),
                Msg::Lane(if app.lanes.is_shown(lane, App::lane_room()) {
                    crate::app::LaneMsg::Close(lane)
                } else {
                    crate::app::LaneMsg::Add(lane)
                }),
            ),
        };
        let button = icon_button(
            bytes,
            label,
            Some(msg),
            if open { Look::Active } else { Look::Plain },
            Size::Normal,
            tooltip::Position::Bottom,
        );
        head = head.push(if unread {
            let dot = container(crate::view_threads::dot())
                .padding(4)
                .align_right(Length::Fill);
            stack![button, dot].into()
        } else {
            button
        });
    }
    let search = Msg::OpenDialog(Dialog::Switcher {
        query: String::new(),
        selected: 0,
    });
    head = head.push(if narrow {
        icon_button(
            icons::SEARCH,
            "Search (Ctrl+K)",
            Some(search),
            Look::Plain,
            Size::Normal,
            tooltip::Position::Bottom,
        )
    } else {
        button(
            row![
                icons::icon(icons::SEARCH, 14.0, theme::t().text_muted),
                text("Search  Ctrl+K").size(12).color(theme::t().text_muted)
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([5, 10])
        .on_press(search)
        .style(theme::secondary)
        .into()
    });
    if let Nav::Dm(c) = &chat.nav {
        let open = app.conv_menu.as_ref() == Some(c);
        head = head.push(icon_button(
            icons::MORE,
            "Conversation menu",
            Some(Msg::ConvMenu),
            if open { Look::Active } else { Look::Plain },
            Size::Normal,
            tooltip::Position::Bottom,
        ));
        if let Some(call) = crate::view_voice::dm_call_control(app, c) {
            head = head.push(call);
        }
    }
    let header = container(head)
        .padding([10, 16])
        .width(Length::Fill)
        .height(52)
        .align_y(Alignment::Center);

    let mut timeline_col = column![].width(Length::Fill);
    let notes = chat.status_notes();
    if !notes.is_empty() {
        timeline_col = timeline_col.push(status_banner(&notes));
    }
    let forum = chat.kind_of(channel) == crate::backend::ChannelKind::Forum;
    let mut timeline_col = if forum {
        timeline_col.push(crate::view_threads::forum(app, chat, channel))
    } else {
        timeline_col.push(timeline(app, chat, channel, accent))
    };
    if !forum && let Some(back) = jump_to_present(chat, channel) {
        timeline_col = timeline_col.push(back);
    }
    if let Nav::Dm(c) = &chat.nav
        && let Some((of, said)) = &app.voice.watch.notice
        && of == c
    {
        timeline_col = timeline_col.push(crate::view_voice::call_notice(said));
    }
    let timeline_col = if forum {
        timeline_col
    } else if chat.can_post_in(channel) {
        timeline_col.push(composer(app, chat, channel, accent))
    } else {
        timeline_col.push(crate::view_threads::composer_note())
    };
    let mut middle = stack![
        timeline_col,
        mention_layer(app, chat),
        crate::view_expressions::picker_layer(app, chat, None)
    ]
    .width(Length::Fill);
    if let Nav::Dm(c) = &chat.nav
        && app.conv_menu.as_ref() == Some(c)
    {
        middle = middle.push(conversation_menu(chat, c));
    }
    let (beside, over) = crate::view_lanes::lanes(app, chat, channel, is_dm);
    if let Some(over) = over {
        middle = middle.push(container(over).width(Length::Fill).align_x(Alignment::End));
    }
    let mut body = row![middle];
    for lane in beside {
        body = body.push(lane);
    }
    let ctx = crate::view_lanes::ctx(chat, channel, is_dm);
    let body = crate::view_lanes::with_add(app, chat, channel, ctx, body.height(Length::Fill));
    column![header, rule::horizontal(1), body]
        .width(Length::Fill)
        .into()
}

/// A calm strip above the conversation: what is limited right now and why (core §11).
pub(super) fn status_banner<'a>(notes: &[String]) -> El<'a> {
    let mut col = column![].spacing(2);
    for note in notes {
        col = col.push(text(note.clone()).size(13).color(theme::t().text));
    }
    container(col)
        .padding([8, 16])
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(iced::Color {
                a: 0.18,
                ..theme::t().warning
            })),
            border: iced::Border {
                color: theme::t().warning,
                width: 0.0,
                radius: 0.0.into(),
            },
            ..container::Style::default()
        })
        .into()
}

/// What the "Show as" button of a conversation reads: nothing for somebody without a persona.
/// `listed`: the list of personas has come.
fn show_as(
    selected: Option<&str>,
    personas: &[crate::backend::PersonaInfo],
    listed: bool,
) -> Option<String> {
    let name = match selected {
        None if personas.is_empty() => return None,
        None => "Your account",
        Some(_) if !listed => return Some("Show as".to_owned()),
        Some(pid) => personas
            .iter()
            .find(|p| p.pid == pid)
            .and_then(|p| p.display_name.as_deref())
            .unwrap_or("A persona"),
    };
    Some(format!("Show as: {name}"))
}

/// `content` with its tooltip below it.
pub(crate) fn tip<'a>(content: impl Into<El<'a>>, words: &'a str) -> El<'a> {
    iced::widget::tooltip(
        content,
        container(text(words).size(12))
            .padding([4, 8])
            .style(theme::card),
        iced::widget::tooltip::Position::Bottom,
    )
    .gap(4)
    .into()
}

/// The menu of a conversation, under its heading; a click beside it closes it.
fn conversation_menu<'a>(chat: &Chat, channel: &ChannelId) -> El<'a> {
    let outside =
        mouse_area(container(space::horizontal()).height(Length::Fill)).on_press(Msg::ConvMenu);
    let card = container(crate::view_receipts::dm_item(chat, channel))
        .padding(4)
        .style(theme::card);
    stack![
        outside,
        container(card).align_right(Length::Fill).padding([4, 12])
    ]
    .into()
}

/// The way back to the latest messages, under a chat that shows older ones after a jump.
pub(crate) fn jump_to_present<'a>(chat: &Chat, channel: &ChannelId) -> Option<El<'a>> {
    chat.timeline(channel).filter(|t| t.has_newer)?;
    Some(
        container(
            button(text("Jump to present").size(12))
                .padding([5, 12])
                .on_press(Msg::Locate(crate::app::JumpMsg::Present(channel.clone())))
                .style(theme::secondary),
        )
        .center_x(Length::Fill)
        .padding([4, 0])
        .into(),
    )
}

pub(super) fn timeline<'a>(
    app: &'a App,
    chat: &'a Chat,
    channel: &'a ChannelId,
    accent: Color,
) -> El<'a> {
    timeline_in(app, chat, channel, accent, None)
}

/// A channel's messages. `extra` is the id of the extra lane that shows them: its own scroll
/// position, older pages and message toolbar; none for the main chat.
pub(crate) fn timeline_in<'a>(
    app: &'a App,
    chat: &'a Chat,
    channel: &'a ChannelId,
    accent: Color,
    extra: Option<u32>,
) -> El<'a> {
    let Some(tl) = chat.timeline(channel).filter(|t| t.loaded) else {
        return container(center(muted(LOADING)))
            .height(Length::Fill)
            .into();
    };
    let mut col = Column::new().spacing(0).padding([12, 0]);
    if tl.loading_older {
        col = col.push(
            container(muted("Loading older messages..."))
                .center_x(Length::Fill)
                .padding(8),
        );
    } else if !tl.has_more {
        let name = match chat.channel(channel) {
            Some(c) => format!("{}{}", c.kind.glyph(), c.name),
            None => chat
                .dm(channel)
                .map(crate::backend::DmChannel::title)
                .unwrap_or_default(),
        };
        col = col.push(
            container(
                column![
                    text(format!("Welcome to {name}")).size(22).font(SERIF),
                    muted("This is the start of the conversation.")
                ]
                .spacing(4),
            )
            .padding([16, 20]),
        );
    }
    for t in chat.request_texts.get(channel).into_iter().flatten() {
        col = col.push(request_text(app, chat, channel, t));
    }
    let today = crate::state::day_number(app.now, app.tz_offset_min);
    let readers = chat.readers_under(channel);
    let call_lines = crate::view_voice::call_lines_of(app, chat, channel);
    for item in crate::state::group_timeline_in(
        &tl.messages,
        &call_lines,
        app.tz_offset_min,
        tl.has_more,
        tl.has_newer,
        &|m| chat.hides(m),
    ) {
        match item {
            Item::Blocked { first, count } => {
                let run = &tl.messages[first..first + count];
                let mut line = container(hidden_line(run)).padding([4, 20]);
                // A jump to a message behind this line goes to the line.
                if let Some(id) = tl.highlighted(app.now)
                    && run.iter().any(|m| &m.id == id)
                {
                    line = line.id(crate::search::row_id(id));
                }
                col = col.push(line);
            }
            Item::Call { index } => {
                col = col.push(crate::view_voice::call_line(
                    &call_lines[index],
                    app.tz_offset_min,
                ));
            }
            Item::Day(d) => {
                col = col.push(
                    container(
                        row![
                            rule::horizontal(1),
                            text(format_day(d, today))
                                .size(11)
                                .font(BOLD)
                                .color(theme::t().text_muted),
                            rule::horizontal(1)
                        ]
                        .spacing(10)
                        .align_y(Alignment::Center),
                    )
                    .padding([10, 20]),
                );
            }
            Item::Message { index, header } => {
                let m = &tl.messages[index];
                col = col.push(message(
                    app,
                    chat,
                    m,
                    header,
                    accent,
                    readers.get(&m.id).map(Vec::as_slice),
                    extra,
                ));
            }
        }
    }
    let list = scrollable(col).anchor_bottom();
    let list = match extra {
        Some(id) => list
            .id(crate::extras::timeline_id(id))
            .on_scroll(move |vp| Msg::Extra(crate::extras::ExtraMsg::Scrolled(id, vp))),
        None => list.id(TIMELINE).on_scroll(Msg::Scrolled),
    }
    .width(Length::Fill)
    .height(Length::Fill);
    crate::select::area::area(
        &app.marking,
        format!("{} {extra:?}", channel.0),
        true,
        |id| tl.get(id).map(|m| chat.author_name(m)),
        list,
    )
}

/// The text of an accepted message request, in the place of a message that cannot be read yet:
/// plain, with no menu, reactions or reply.
fn request_text<'a>(
    app: &'a App,
    chat: &'a Chat,
    channel: &ChannelId,
    t: &'a crate::backend::RequestText,
) -> El<'a> {
    let nav = chat.nav_of(channel);
    let name = chat.user_name_in(&nav, &t.from);
    let picture = container(face_in(app, chat, &nav, &t.from, &name, 40.0, None))
        .width(68.0)
        .padding(Padding {
            left: 16.0,
            ..Padding::ZERO
        });
    let head = row![
        text(name).font(BOLD),
        text(format_time(t.sent_at, app.tz_offset_min))
            .size(11)
            .color(theme::t().text_faint),
        text("From the message request")
            .size(11)
            .color(theme::t().text_faint),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let body = column![head, text(t.text.as_str())]
        .spacing(3)
        .width(Length::Fill);
    container(row![picture, body])
        .padding(Padding {
            top: 14.0,
            bottom: 1.0,
            right: 20.0,
            left: 0.0,
        })
        .into()
}

/// The line in the place of hidden messages of one chat, with "Show".
pub(crate) fn hidden_line<'a>(run: &[Message]) -> El<'a> {
    let Some(first) = run.first() else {
        return space::horizontal().into();
    };
    row![
        muted(crate::wayout::blocked_line(run.len())).size(13),
        button(text("Show").size(12))
            .padding([2, 8])
            .on_press(
                crate::wayout::BlockMsg::Show(
                    first.channel.clone(),
                    run.iter().map(|m| m.id.clone()).collect(),
                )
                .into()
            )
            .style(theme::flat(false, 4.0)),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

/// Wraps the author's name or avatar so a right click opens the menu on them.
pub(crate) fn author_menu<'a>(m: &Message, content: impl Into<El<'a>>) -> El<'a> {
    iced::widget::mouse_area(content)
        .on_right_press(Msg::UserMenu(crate::usermenu::UserMenuMsg::OpenIn(
            m.author.clone(),
            m.channel.clone(),
        )))
        .into()
}

/// What is said about the device of a message, wherever its text is shown.
pub fn device_note<'a>(mark: DeviceMark) -> El<'a> {
    let (note, color) = match mark {
        DeviceMark::Unapproved => ("Sent from a device that isn't approved", theme::t().warning),
        DeviceMark::Unchecked => ("Couldn't check this device yet", theme::t().text_muted),
    };
    text(note).size(12).color(color).into()
}

pub(super) fn message<'a>(
    app: &'a App,
    chat: &'a Chat,
    m: &'a Message,
    header: bool,
    accent: Color,
    readers: Option<&[crate::receipts::Reader]>,
    extra: Option<u32>,
) -> El<'a> {
    let nav = chat.nav_of(&m.channel);
    let hovered = app.message_marked(&m.id, extra);
    let jumped = chat
        .timeline(&m.channel)
        .and_then(|t| t.highlighted(app.now))
        == Some(&m.id);
    let pinned = chat.is_pinned(&m.channel, &m.id);
    // The picture (40) with its margin, and space before the name.
    let gutter = 68.0;
    let name_color = chat.author_colour(m).map_or(theme::t().text, |[r, g, b]| {
        theme::readable(Color::from_rgb8(r, g, b), theme::t().bg_main)
    });

    let mut body = Column::new().spacing(3).width(Length::Fill);
    if let Some(r) = &m.reply_to
        && !r.webhook
        && r.author != chat.me.id
        && chat.is_blocked(&r.author)
        && !chat.is_shown(&m.channel, &r.id)
    {
        body = body.push(
            row![
                icons::icon(icons::REPLY, 12.0, theme::t().text_faint),
                muted(crate::wayout::blocked_line(1)).size(12),
                button(text("Show").size(12))
                    .padding([0, 6])
                    .on_press(
                        crate::wayout::BlockMsg::Show(m.channel.clone(), vec![r.id.clone()]).into()
                    )
                    .style(theme::flat(false, 4.0)),
            ]
            .spacing(6),
        );
    } else if let Some(r) = &m.reply_to {
        body = body.push(
            button(
                row![
                    icons::icon(icons::REPLY, 12.0, theme::t().text_faint),
                    text(chat.user_name_in(&nav, &r.author))
                        .size(12)
                        .font(BOLD)
                        .color(theme::t().text_muted),
                    text(
                        if r.snippet == LOCKED_TEXT && app.waiting.quiet(&r.id, app.now) {
                            LOADING.to_string()
                        } else {
                            chat.name_links(&r.snippet)
                        }
                    )
                    .size(12)
                    .color(theme::t().text_faint),
                ]
                .spacing(6),
            )
            .padding(0)
            .on_press(Msg::Locate(crate::app::JumpMsg::In(
                m.channel.clone(),
                r.id.clone(),
            )))
            .style(theme::flat(false, 0.0)),
        );
    }
    if header {
        // A webhook is not an account: no profile card and no user menu (harmony-chat §2.20.2).
        let who: El<'a> = if m.webhook.is_some() {
            text(chat.author_name(m))
                .size(15)
                .font(BOLD)
                .color(name_color)
                .into()
        } else {
            author_menu(
                m,
                button(
                    text(chat.user_name_in(&nav, &m.author))
                        .size(15)
                        .font(BOLD)
                        .color(name_color),
                )
                .padding(0)
                .on_press(Msg::OpenProfileIn(m.author.clone(), m.channel.clone()))
                .style(theme::flat(false, 0.0)),
            )
        };
        let mut h = row![
            who,
            text(format_time(m.timestamp, app.tz_offset_min))
                .size(11)
                .color(theme::t().text_faint),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        if chat.user_in(&nav, &m.author).is_some_and(|u| u.bot) {
            h = h.push(crate::view_profile::chip("BOT", accent));
        }
        if m.webhook.is_some() {
            h = h.push(
                text("Webhook · not encrypted")
                    .size(11)
                    .color(theme::t().warning),
            );
        }
        if let Some(p) = chat
            .user_in(&nav, &m.author)
            .and_then(|u| u.persona.clone())
            .filter(|p| !p.pid.is_empty())
        {
            h = h.push(crate::view_profile::chip(
                format!("persona {}", p.pid),
                accent,
            ));
        }
        if m.edited {
            h = h.push(text("(edited)").size(11).color(theme::t().text_faint));
        }
        if pinned {
            h = h.push(pin_mark());
        }
        body = body.push(h);
    }
    if let Some(s) = &m.sticker {
        let label = chat.sticker(s).map_or("sticker", |x| x.name.as_str());
        body = body.push(crate::view_expressions::picture(app, s, label, 140.0));
    }
    if let Some(c) = &m.command {
        body = body.push(
            text(format!(
                "/{} used by {}",
                c.name,
                chat.user_name_in(&nav, &m.author)
            ))
            .size(12)
            .color(theme::t().text_muted),
        );
    }
    let locked = crate::app::is_locked(m);
    if !locked {
        app.waiting.readable(&m.id);
    }
    match &m.delivery {
        Delivery::Problem(_) if locked && app.waiting.quiet(&m.id, app.now) => {
            body = body.push(text(LOADING).color(theme::t().text_faint));
        }
        Delivery::Problem(reason) => {
            body = body.push(
                text(format!("[!] {reason}"))
                    .size(13)
                    .color(theme::t().warning),
            );
        }
        _ if !m.content.is_empty() => {
            let color = if m.delivery == Delivery::Sending {
                theme::t().text_faint
            } else {
                theme::t().text
            };
            let ctx = crate::mdview::Ctx {
                chat,
                nav: nav.clone(),
                images: &app.images,
                message: &m.id,
                pictures: &m.emoji_pictures,
                mine: matches!(m.delivery, Delivery::Sending),
                revealed: &app.revealed,
                size: 15.0,
                color,
                accent,
            };
            let mut line = row![crate::mdview::render(&ctx, &m.content)];
            if m.edited && !header {
                line = line.push(text(" (edited)").size(11).color(theme::t().text_faint));
            }
            body = body.push(line);
            for invite in app.invites_in(chat, &m.content) {
                body = body.push(crate::view_invite::card(app, chat, m, &invite));
            }
        }
        _ => {}
    }
    if m.delivery == Delivery::Unverified {
        body = body.push(
            text("unverified for now")
                .size(11)
                .color(theme::t().warning),
        );
    }
    body = body.push(chat.device_mark(m).map(device_note));
    if let Delivery::Failed(reason) = &m.delivery {
        body = body.push(
            row![
                text(format!("Not sent: {reason}"))
                    .size(12)
                    .color(theme::t().danger),
                button(text("Retry").size(12))
                    .padding([2, 8])
                    .on_press(Msg::Retry(m.id.clone()))
                    .style(theme::secondary),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    }
    if let Some(files) = message_files(app, &m.attachments, accent) {
        body = body.push(files);
    }
    if let Some(link) = crate::view_threads::thread_link(chat, m) {
        body = body.push(link);
    }
    if !m.reactions.is_empty() {
        body = body.push(reactions_row(app, chat, m, accent));
    }
    if let Some(readers) = readers {
        body = body.push(crate::view_receipts::row_under(app, chat, m, readers));
    }

    let left: El<'a> = if header {
        let picture: El<'a> = if let Some(w) = &m.webhook {
            let pic = w
                .avatar_url
                .as_deref()
                .and_then(|u| app.images.at(u, 40.0, 40.0));
            avatar(pic, &w.name, &w.id, 40.0, None)
        } else {
            author_menu(
                m,
                button(face_in(
                    app,
                    chat,
                    &nav,
                    &m.author,
                    &chat.user_name_in(&nav, &m.author),
                    40.0,
                    None,
                ))
                .padding(0)
                .on_press(Msg::OpenProfileIn(m.author.clone(), m.channel.clone()))
                .style(theme::flat(false, 20.0)),
            )
        };
        container(picture)
            .width(gutter)
            .padding(Padding {
                left: 16.0,
                ..Padding::ZERO
            })
            .into()
    } else {
        let t: El<'a> = if hovered {
            text(format_time(m.timestamp, app.tz_offset_min))
                .size(10)
                .color(theme::t().text_faint)
                .into()
        } else if pinned {
            pin_mark()
        } else {
            space::horizontal().into()
        };
        container(t)
            .width(gutter)
            .padding(Padding {
                left: 16.0,
                ..Padding::ZERO
            })
            .align_x(Alignment::Start)
            .into()
    };
    let row_ = row![left, body].spacing(0).width(Length::Fill);
    let row_pad = Padding {
        // More air between the messages of different people, as in the web.
        top: if header { 14.0 } else { 1.0 },
        bottom: 1.0,
        right: 20.0,
        left: 0.0,
    };
    let mut base = container(row_)
        .padding(row_pad)
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: if jumped {
                Some(theme::t().warning.scale_alpha(0.22).into())
            } else {
                hovered.then(|| theme::t().bg_hover.scale_alpha(0.55).into())
            },
            ..container::Style::default()
        });

    if jumped {
        base = base.id(crate::search::row_id(&m.id));
    }
    let mut layered = stack![base];
    if hovered && m.delivery != Delivery::Sending {
        layered = layered.push(
            container(toolbar(app, chat, m, extra, extra.map(Lane::Extra)))
                .width(Length::Fill)
                .align_x(Alignment::End)
                .padding(Padding {
                    right: 24.0,
                    top: 0.0,
                    ..Padding::ZERO
                }),
        );
    }
    let row = mouse_area(layered)
        .on_enter(Msg::Hover(Some(m.id.clone())))
        .on_exit(Msg::Unhover(m.id.clone()))
        .on_right_press(Msg::MessageMenu(Some((
            m.channel.clone(),
            m.id.clone(),
            extra,
        ))));
    crate::view_expressions::watched(m, false, row.into())
}

/// The reaction chips under a message (also used in the thread panel).
pub(crate) fn reactions_row<'a>(app: &App, chat: &Chat, m: &Message, accent: Color) -> El<'a> {
    let mut rs = Row::new().spacing(6);
    let nav = chat.nav_of(&m.channel);
    for r in &m.reactions {
        let mine = r.users.contains(&chat.me.id);
        let chip = button(
            row![
                crate::view_expressions::reaction_face(
                    app,
                    chat,
                    &nav,
                    &r.emoji,
                    &r.pictures,
                    r.tag.is_none(),
                    18.0
                ),
                text(format!(" {}", r.users.len())).size(13),
            ]
            .align_y(Alignment::Center),
        )
        .padding([2, 8])
        .on_press(Msg::React(m.id.clone(), r.key().to_owned()))
        .style(move |_, status| {
            let hot = matches!(status, button::Status::Hovered);
            iced::widget::button::Style {
                background: Some(
                    if mine {
                        theme::with_alpha(accent, 0.22)
                    } else if hot {
                        theme::t().bg_selected
                    } else {
                        theme::t().bg_raised
                    }
                    .into(),
                ),
                text_color: theme::t().text,
                border: iced::Border {
                    color: if mine { accent } else { theme::t().bg_raised },
                    width: 1.0,
                    radius: 10.0.into(),
                },
                ..iced::widget::button::Style::default()
            }
        });
        let who = chat.reactor_names(&chat.nav_of(&m.channel), r);
        let tip = container(if who.is_empty() {
            text("Nobody").size(12).into()
        } else {
            rich(
                chat,
                &format!(
                    "{who} reacted with {}",
                    crate::expressions::emoji_label(&r.emoji)
                ),
                12.0,
                theme::t().text,
                accent,
            )
        })
        .padding([4, 8])
        .style(theme::card);
        rs = rs.push(
            tooltip(
                mouse_area(chip).on_enter(Msg::ReactionHover(m.id.clone(), r.key().to_owned())),
                tip,
                tooltip::Position::Top,
            )
            .gap(4),
        );
    }
    rs.wrap().into()
}

/// The buttons that appear over a hovered message. `extra` is the extra lane it is in: its replies
/// and edits go to that lane's composer. `lane` is the lane it is drawn in, if any: a narrow one has
/// no room for all the favourites, which are in the picker too.
pub(crate) fn toolbar<'a>(
    app: &App,
    chat: &Chat,
    m: &Message,
    extra: Option<u32>,
    lane: Option<Lane>,
) -> El<'a> {
    let offered = msgactions::actions(caps(chat, m));
    // "Add reaction", the actions themselves, and "More" when there is a menu.
    let others = 1
        + offered.iter().filter(|a| !a.in_menu()).count()
        + usize::from(offered.iter().any(|a| a.in_menu()));
    let favourites = lane.map_or(usize::MAX, |l| favourites_in(app.lanes.width(l), others));
    let tip = |label: String, msg: Msg, bytes: &'static [u8], look: Look| {
        icon_button(
            bytes,
            label,
            Some(msg),
            look,
            Size::Small,
            tooltip::Position::Top,
        )
    };
    let mut r = Row::new().spacing(2).align_y(Alignment::Center);
    // The user's three favourites (custom emoji only where they can be used).
    let nav = chat.nav_of(&m.channel);
    let usable = chat.sendable_emoji(&nav);
    let quick = app.emoji_usage.quick(app.now, |e| {
        crate::expressions::parse_token(e).is_none_or(|(_, id)| usable.iter().any(|c| c.id == id))
    });
    for e in quick.into_iter().take(favourites) {
        let side = Size::Small.sides().0;
        r = r.push(crate::icons::tip(
            button(
                container(crate::view_expressions::reaction_face(
                    app,
                    chat,
                    &nav,
                    &e,
                    &[],
                    true,
                    16.0,
                ))
                .center_x(side)
                .center_y(side),
            )
            .padding(0)
            .on_press(Msg::React(m.id.clone(), e.clone()))
            .style(theme::flat(false, 6.0)),
            format!("React with {}", crate::expressions::emoji_label(&e)),
            tooltip::Position::Top,
        ));
    }
    r = r.push(tip(
        "Add reaction".into(),
        Msg::Expr(crate::expressions::ExprMsg::OpenPicker(
            crate::expressions::PickTarget::React(m.id.clone()),
        )),
        icons::SMILE,
        Look::Plain,
    ));
    for a in offered.iter().filter(|a| !a.in_menu()) {
        let (bytes, look) = match a {
            Action::Reply => (icons::REPLY, Look::Plain),
            Action::StartThread => (icons::THREAD, Look::Plain),
            Action::Pin => (icons::PIN, Look::Plain),
            Action::Unpin => (icons::PIN, Look::Active),
            _ => (icons::EDIT, Look::Plain),
        };
        r = r.push(tip(
            a.label().into(),
            action_msg(chat, m, extra, *a),
            bytes,
            look,
        ));
    }
    if offered.iter().any(|a| a.in_menu()) {
        r = r.push(tip(
            "More".into(),
            Msg::MessageMenu(Some((m.channel.clone(), m.id.clone(), extra))),
            icons::MORE,
            if app.message_menu.as_ref().is_some_and(|o| o.message == m.id) {
                Look::Active
            } else {
                Look::Plain
            },
        ));
    }
    container(r)
        .padding(2)
        .style(|_| container::Style {
            background: Some(theme::t().bg_sidebar.into()),
            border: iced::Border {
                color: theme::t().border_strong,
                width: 1.0,
                radius: 8.0.into(),
            },
            ..container::Style::default()
        })
        .into()
}

/// How many favourite reactions fit in the toolbar of a message in a lane `width` wide, beside
/// `others` buttons.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)] // a handful of buttons
fn favourites_in(width: f32, others: usize) -> usize {
    // A button and the gap after it; the space right of the toolbar, its padding and its border.
    let button = Size::Small.sides().0 + 2.0;
    let room = width - 32.0 - others as f32 * button;
    (room / button).floor().max(0.0) as usize
}

fn caps(chat: &Chat, m: &Message) -> msgactions::Caps {
    let sent = m.delivery == Delivery::Sent;
    msgactions::Caps {
        own: m.author == chat.me.id,
        sent,
        in_thread: m.thread.is_some(),
        can_start_thread: crate::view_threads::can_start(chat, m),
        can_pin: chat.can_pin(&m.channel),
        pinned: chat.is_pinned(&m.channel, &m.id),
        can_delete_others: chat.can_delete_others(&m.channel),
        has_text: !m.content.is_empty(),
    }
}

/// What the button or menu entry of `a` does.
pub(crate) fn action_msg(chat: &Chat, m: &Message, extra: Option<u32>, a: Action) -> Msg {
    let (channel, id) = (m.channel.clone(), m.id.clone());
    match a {
        Action::Reply => match extra {
            Some(x) => Msg::Extra(crate::extras::ExtraMsg::Reply(x, id)),
            None => Msg::Reply(id),
        },
        Action::StartThread => Msg::OpenDialog(Dialog::StartThread(channel, id, Form::default())),
        Action::Pin | Action::Unpin => {
            Msg::Expr(crate::expressions::ExprMsg::SetPin(id, a == Action::Pin))
        }
        Action::Edit => match extra {
            Some(x) => Msg::Extra(crate::extras::ExtraMsg::Edit(x, id)),
            None => Msg::Edit(id),
        },
        // The menu knows what is marked; the message alone copies as a whole.
        Action::Copy | Action::CopySelection => {
            Msg::CopyText(chat.mention_text_in(&chat.nav_of(&channel), &m.content))
        }
        Action::Delete if m.author == chat.me.id => Msg::Delete(id),
        Action::Delete => Msg::UserMenu(crate::usermenu::UserMenuMsg::DeleteMessage(channel, id)),
        Action::Report => Msg::OpenDialog(Dialog::Report {
            channel,
            id,
            reason: 0,
            form: Form::default(),
        }),
    }
}

/// The "more" menu of a message, over everything: a click outside closes it.
pub(crate) fn message_menu<'a>(
    chat: &'a Chat,
    open: &msgactions::Open,
    marked: Option<&str>,
) -> Option<El<'a>> {
    let m = chat
        .threads
        .message(&open.message)
        .or_else(|| chat.timeline(&open.channel)?.get(&open.message))?;
    let entries = msgactions::menu(caps(chat, m), marked.is_some());
    let mut col = Column::new().spacing(2).padding(6);
    for a in &entries {
        col = col.push(
            button(text(a.label()).size(13).color(if a.dangerous() {
                theme::t().danger
            } else {
                theme::t().text
            }))
            .width(Length::Fill)
            .padding([6, 12])
            .on_press(Msg::MessagePick(Box::new(match (a, marked) {
                (Action::CopySelection, Some(t)) => Msg::CopyText(t.to_owned()),
                _ => action_msg(chat, m, open.extra, *a),
            })))
            .style(theme::flat(false, 6.0)),
        );
    }
    const WIDTH: f32 = 180.0;
    #[allow(clippy::cast_precision_loss)]
    let height = entries.len() as f32 * 31.0 + 14.0;
    let window = crate::pointer::window();
    let left = (open.at.x - WIDTH).min(window.width - WIDTH - 8.0).max(8.0);
    let top = (open.at.y + 14.0)
        .min(window.height - height - 8.0)
        .max(8.0);
    let card = container(col).width(WIDTH).style(theme::card);
    Some(iced::widget::opaque(
        mouse_area(
            container(iced::widget::opaque(card))
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(Padding {
                    left,
                    top,
                    ..Padding::ZERO
                }),
        )
        .on_press(Msg::MessageMenu(None))
        .on_right_press(Msg::MessageMenu(None)),
    ))
}

/// The small pin that marks a pinned message.
fn pin_mark<'a>() -> El<'a> {
    tooltip(
        icons::icon(icons::PIN, 12.0, theme::t().text_faint),
        container(text("Pinned").size(12))
            .padding([4, 8])
            .style(theme::card),
        tooltip::Position::Top,
    )
    .gap(2)
    .into()
}

#[cfg(test)]
mod show_as_tests {
    use super::show_as;
    use crate::backend::PersonaInfo;

    fn persona(pid: &str, name: &str) -> PersonaInfo {
        PersonaInfo {
            pid: pid.into(),
            display_name: Some(name.into()),
            bio: None,
            avatar: None,
            banner: None,
        }
    }

    #[test]
    fn show_as_is_there_only_for_those_with_a_persona() {
        assert_eq!(show_as(None, &[], true), None);
        assert_eq!(show_as(None, &[], false), None);
        let work = [persona("p1", "Work")];
        let said = |sel, list: &[PersonaInfo], came| show_as(sel, list, came).unwrap();
        assert_eq!(said(None, &work, true), "Show as: Your account");
        assert_eq!(said(Some("p1"), &work, true), "Show as: Work");
        // In use here, so never "Your account": deleted since (it can still be switched off),
        // or without a name.
        assert_eq!(said(Some("gone"), &work, true), "Show as: A persona");
        assert_eq!(said(Some("gone"), &[], true), "Show as: A persona");
        let mut nameless = persona("p2", "");
        nameless.display_name = None;
        assert_eq!(said(Some("p2"), &[nameless], true), "Show as: A persona");
        // The list has not come, or did not come: no name.
        assert_eq!(said(Some("p1"), &[], false), "Show as");
    }
}

#[cfg(test)]
mod toolbar_tests {
    use super::favourites_in;

    #[test]
    fn a_narrow_lane_has_fewer_favourites_in_the_toolbar() {
        // As wide as a lane is at first: the three favourites beside six buttons.
        assert!(favourites_in(crate::lanes::EXTRA_WIDTH, 6) >= 3);
        assert_eq!(favourites_in(260.0, 6), 2);
        assert_eq!(favourites_in(crate::lanes::MIN_WIDTH, 6), 0);
        // What is always there fits in the narrowest lane.
        const { assert!(6.0 * 28.0 + 32.0 <= crate::lanes::MIN_WIDTH) };
    }
}
