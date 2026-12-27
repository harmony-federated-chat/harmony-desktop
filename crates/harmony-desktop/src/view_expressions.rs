// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The widgets of custom emoji, stickers and pins: the picker, the pinned messages panel and
//! the "Emoji & stickers" tab. State and messages are in [`crate::expressions`].

use iced::widget::{
    Column, Row, button, column, container, image, row, scrollable, space, text, text_input,
    tooltip,
};
use iced::{Alignment, ContentFit, Length, Padding};

use crate::app::{App, Msg};
use crate::backend::{ChannelId, Expressions, Pin};
use crate::backend::{EmojiGroup, Message, Picture};
use crate::expressions::{
    DESCRIPTION_MAX, EMOJI_BYTES, ExprMsg as E, Kind, MAX_ANIMATED_EMOJI, MAX_STATIC_EMOJI,
    MAX_STICKERS, Pick, PickTab, STICKER_BYTES, parse_token, search_emoji, search_stickers,
};
use crate::fonts::EMOJI;
use crate::icons::{self, Look, Size, icon_button};
use crate::moderation::ModState;
use crate::state::Chat;
use crate::state::Nav;
use crate::theme;
use crate::view::{BOLD, El, muted};

fn msg(m: E) -> Msg {
    m.into()
}

/// A picture of an emoji or sticker: the image once loaded, else its name in colons.
pub fn picture<'a>(app: &App, id: &str, label: &str, size: f32) -> El<'a> {
    match app.images.at(id, size, size) {
        Some(h) => image(h.clone())
            .width(size)
            .height(size)
            .content_fit(ContentFit::Contain)
            .into(),
        None => container(
            text(label.to_owned())
                .size((size * 0.35).max(9.0))
                .color(theme::t().text_faint),
        )
        .width(size)
        .height(size)
        .center_x(size)
        .center_y(size)
        .into(),
    }
}

/// Said of emoji that cannot be used in the conversation.
pub const CANT_SEND: &str = "Can't send here";

/// [`picture`] of what cannot be used here, faded.
pub fn dimmed<'a>(app: &App, id: &str, label: &str, size: f32) -> El<'a> {
    match app.images.at(id, size, size) {
        Some(h) => image(h.clone())
            .width(size)
            .height(size)
            .content_fit(ContentFit::Contain)
            .opacity(0.4_f32)
            .into(),
        None => picture(app, id, label, size),
    }
}

/// A reaction's emoji at `size`: a Unicode emoji in the emoji font, a custom one as its picture.
/// `pictures` came with the reaction; `mine`: not confirmed yet, or one of this account's choices.
pub fn reaction_face<'a>(
    app: &App,
    chat: &Chat,
    nav: &Nav,
    emoji: &str,
    pictures: &[Picture],
    mine: bool,
    size: f32,
) -> El<'a> {
    let Some((name, id)) = parse_token(emoji) else {
        return text(emoji.to_owned()).font(EMOJI).size(size * 0.8).into();
    };
    match chat.emoji_ref(nav, id, pictures, mine).map(|r| r.key()) {
        Some(key) if !app.images.failed(&key) => picture(app, &key, &format!(":{name}:"), size),
        _ => text(format!(":{name}:")).size(size * 0.7).into(),
    }
}

/// `row` of the message `m`, saying when it is in or near view if it shows custom emoji, so
/// that their pictures are fetched.
pub fn watched<'a>(m: &Message, thread: bool, row: El<'a>) -> El<'a> {
    if !crate::expressions::has_custom_emoji(m) {
        return row;
    }
    let id = m.id.clone();
    iced::widget::sensor(row)
        .key((thread, m.id.clone()))
        .on_show(move |_| msg(E::Seen(thread, id.clone(), true)))
        .on_hide(msg(E::Seen(thread, m.id.clone(), false)))
        .anticipate(600)
        .into()
}

// ---- the picker ----

const COLUMNS: usize = 9;
const CELL: f32 = 36.0;

/// Whether the open picker belongs to the main chat (`lane` is `None`) or to extra lane `lane`.
pub fn picker_belongs_to(target: &crate::expressions::PickTarget, lane: Option<u32>) -> bool {
    match (target, lane) {
        (crate::expressions::PickTarget::Extra(t), Some(l)) => *t == l,
        (crate::expressions::PickTarget::Extra(_), None) | (_, Some(_)) => false,
        _ => true,
    }
}

/// The picker floating above the composer, when open: the main chat's, or that of extra lane
/// `lane`, which opens at that lane's composer.
pub fn picker_layer<'a>(app: &'a App, chat: &'a Chat, lane: Option<u32>) -> El<'a> {
    let Some(p) = app
        .emoji_picker
        .as_ref()
        .filter(|p| picker_belongs_to(&p.target, lane))
    else {
        return space::vertical().height(0).into();
    };
    let expr = chat.current_expressions();
    let has_stickers = expr.is_some();
    let mut tabs = row![
        button(text("Emoji").size(13))
            .padding([5, 12])
            .on_press(msg(E::Tab(PickTab::Emoji)))
            .style(theme::flat(p.tab == PickTab::Emoji, 6.0)),
    ]
    .spacing(4)
    .align_y(Alignment::Center);
    if has_stickers {
        tabs = tabs.push(
            button(text("Stickers").size(13))
                .padding([5, 12])
                .on_press(msg(E::Tab(PickTab::Stickers)))
                .style(theme::flat(p.tab == PickTab::Stickers, 6.0)),
        );
    }
    let tabs = tabs
        .push(space::horizontal())
        .push(icon_button(
            icons::CLOSE,
            "Close",
            Some(msg(E::ClosePicker)),
            Look::Plain,
            Size::Small,
            iced::widget::tooltip::Position::Top,
        ))
        .spacing(4)
        .align_y(Alignment::Center);
    let search = text_input(
        match p.tab {
            PickTab::Emoji => "Search emoji",
            PickTab::Stickers => "Search stickers",
        },
        &p.query,
    )
    .id("emoji-search")
    .on_input(|s| msg(E::Query(s)))
    .padding(8)
    .size(13)
    .style(theme::input(theme::accent(app.accent)));
    let body: El<'a> = match p.tab {
        PickTab::Emoji => emoji_grid(app, chat, &app.picker_nav(chat, &p.target), &p.query),
        PickTab::Stickers => sticker_grid(app, chat, &p.query),
    };
    let card = container(column![tabs, search, body].spacing(8))
        .padding(10)
        .width(CELL * 9.0 + 52.0)
        .style(theme::card);
    // A click anywhere outside the card closes it; the card itself takes its own clicks.
    let outside = iced::widget::mouse_area(
        container(space::horizontal())
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .on_press(msg(E::ClosePicker));
    let placed = container(iced::widget::opaque(card))
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::End)
        .align_y(Alignment::End)
        .padding(if lane.is_some() {
            Padding {
                right: 4.0,
                bottom: 64.0,
                ..Padding::ZERO
            }
        } else {
            Padding {
                right: 16.0,
                bottom: 100.0,
                ..Padding::ZERO
            }
        });
    iced::widget::stack![outside, placed].into()
}

fn emoji_grid<'a>(app: &'a App, chat: &'a Chat, nav: &Nav, query: &str) -> El<'a> {
    let groups = chat.emoji_groups(nav);
    let custom: Vec<(&EmojiGroup, Vec<Pick>)> = (groups.iter())
        .filter_map(|g| {
            let found: Vec<Pick> = search_emoji(query, &g.emoji)
                .into_iter()
                .filter(|p| matches!(p, Pick::Custom(_)))
                .collect();
            (!found.is_empty()).then_some((g, found))
        })
        .collect();
    let unicode = search_emoji(query, &[]);
    if custom.is_empty() && unicode.is_empty() {
        return container(muted("No emoji match that."))
            .height(280)
            .padding(8)
            .into();
    }
    let mut col = Column::new().spacing(2);
    // With nothing typed, the user's own favourites come first (two rows).
    if query.trim().is_empty() {
        let usable = chat.sendable_emoji(nav);
        let frequent: Vec<Pick> = app
            .emoji_usage
            .top(COLUMNS * 2, app.now, |_| true)
            .into_iter()
            .filter_map(|e| match parse_token(&e) {
                Some((_, id)) => usable
                    .iter()
                    .find(|c| c.id == id)
                    .cloned()
                    .map(Pick::Custom),
                None => crate::emoji_data::UNICODE
                    .iter()
                    .find(|(g, _)| *g == e)
                    .map(|(g, w)| Pick::Unicode(g, w)),
            })
            .collect();
        if !frequent.is_empty() {
            col = col.push(section("Frequently used"));
            col = push_rows(app, col, &frequent.iter().collect::<Vec<_>>(), true);
        }
    }
    for (group, found) in &custom {
        let mut part = Column::new().spacing(2).push(section(&group.name));
        if !group.sendable {
            part = part.push(container(muted(CANT_SEND).size(11)).padding([0, 4]));
        }
        part = push_rows(app, part, &found.iter().collect::<Vec<_>>(), group.sendable);
        let community = group.community.clone();
        col = col.push(
            iced::widget::sensor(part)
                .key(community.clone())
                .on_show(move |_| msg(E::SeenGroup(community.clone())))
                .anticipate(100),
        );
    }
    if !unicode.is_empty() {
        col = col.push(section("Emoji"));
        col = push_rows(app, col, &unicode.iter().collect::<Vec<_>>(), true);
    }
    scrollable(col.padding(Padding {
        right: 10.0,
        ..Padding::ZERO
    }))
    .height(280)
    .into()
}

fn section<'a>(title: &str) -> El<'a> {
    container(
        text(title.to_owned())
            .size(11)
            .font(BOLD)
            .color(theme::t().text_faint),
    )
    .padding([6, 4])
    .into()
}

fn push_rows<'a>(
    app: &'a App,
    mut col: Column<'a, Msg>,
    picks: &[&Pick],
    sendable: bool,
) -> Column<'a, Msg> {
    for chunk in picks.chunks(COLUMNS) {
        let mut r = Row::new().spacing(2);
        for p in chunk {
            let (face, tip): (El<'a>, String) = match p {
                Pick::Custom(e) | Pick::Foreign(e, _) => (
                    if sendable {
                        picture(app, &e.id, &format!(":{}:", e.name), 26.0)
                    } else {
                        dimmed(app, &e.id, &format!(":{}:", e.name), 26.0)
                    },
                    format!(":{}:", e.name),
                ),
                Pick::Unicode(g, words) => (
                    text((*g).to_owned()).font(EMOJI).size(22).into(),
                    (*words).split(' ').next().unwrap_or_default().to_owned(),
                ),
            };
            let b = button(container(face).center_x(CELL - 8.0).center_y(CELL - 8.0))
                .width(CELL)
                .height(CELL)
                .padding(2)
                .on_press_maybe(sendable.then(|| msg(E::PickEmoji(p.text()))))
                .style(theme::flat(false, 6.0));
            r = r.push(
                tooltip(
                    b,
                    container(text(tip).size(12))
                        .padding([4, 8])
                        .style(theme::card),
                    tooltip::Position::Top,
                )
                .gap(2),
            );
        }
        col = col.push(r);
    }
    col
}

fn sticker_grid<'a>(app: &'a App, chat: &'a Chat, query: &str) -> El<'a> {
    let found = search_stickers(query, chat.picker_stickers());
    if found.is_empty() {
        return container(muted(if chat.picker_stickers().is_empty() {
            "This community has no stickers yet."
        } else {
            "No stickers match that."
        }))
        .height(280)
        .padding(8)
        .into();
    }
    let mut col = Column::new().spacing(6);
    for chunk in found.chunks(3) {
        let mut r = Row::new().spacing(6);
        for s in chunk {
            let b = button(
                column![
                    picture(app, &s.id, &s.name, 84.0),
                    text(s.name.clone()).size(11).color(theme::t().text_muted)
                ]
                .spacing(2)
                .align_x(Alignment::Center),
            )
            .padding(4)
            .width(104)
            .on_press(msg(E::PickSticker(s.id.clone())))
            .style(theme::flat(false, 8.0));
            let tip = if s.description.is_empty() {
                s.name.clone()
            } else {
                s.description.clone()
            };
            r = r.push(
                tooltip(
                    b,
                    container(text(tip).size(12))
                        .padding([4, 8])
                        .style(theme::card),
                    tooltip::Position::Top,
                )
                .gap(2),
            );
        }
        col = col.push(r);
    }
    scrollable(col).height(280).into()
}

/// The emoji button next to the composer.
pub fn composer_button<'a>(app: &App, target: crate::expressions::PickTarget) -> El<'a> {
    let open = app
        .emoji_picker
        .as_ref()
        .is_some_and(|p| p.target == target);
    icon_button(
        icons::SMILE,
        "Emoji and stickers",
        Some(msg(E::OpenPicker(target))),
        if open { Look::Active } else { Look::Plain },
        Size::Normal,
        tooltip::Position::Top,
    )
}

// ---- pins ----

/// The panel of pinned messages beside the conversation.
pub fn pins_panel<'a>(app: &'a App, chat: &'a Chat, channel: &'a ChannelId) -> El<'a> {
    let pins = chat.pins(channel);
    let can = chat.can_pin(channel);
    let mut list = Column::new().spacing(8).padding(Padding {
        right: 8.0,
        ..Padding::ZERO
    });
    if pins.is_empty() {
        list = list.push(muted(if can {
            "Nothing is pinned yet. Pin a message from the menu that appears when you point at it."
        } else {
            "Nothing is pinned yet."
        }));
    }
    for p in pins {
        list = list.push(pin_entry(app, chat, p, can));
    }
    crate::view_lanes::frame(
        crate::lanes::Lane::Pins,
        crate::view_lanes::title("Pinned messages"),
        Some(
            muted(format!("{} of {}", pins.len(), crate::backend::MAX_PINS))
                .size(12)
                .into(),
        ),
        crate::select::area::area(
            &app.marking,
            format!("pins {}", channel.0),
            false,
            |id| {
                let pin = pins.iter().find(|p| p.message.id == *id)?;
                Some(chat.author_name(&pin.message))
            },
            scrollable(list).height(Length::Fill),
        ),
    )
}

fn pin_entry<'a>(app: &'a App, chat: &'a Chat, p: &'a Pin, can: bool) -> El<'a> {
    let m = &p.message;
    if chat.hides(m) {
        return container(crate::view::timeline::hidden_line(std::slice::from_ref(m)))
            .padding(8)
            .width(Length::Fill)
            .style(theme::chip)
            .into();
    }
    let body: El<'a> = if let Some(s) = &m.sticker {
        picture(app, s, "sticker", 72.0)
    } else {
        let ctx = crate::mdview::Ctx {
            chat,
            nav: chat.nav_of(&m.channel),
            images: &app.images,
            message: &m.id,
            pictures: &m.emoji_pictures,
            mine: false,
            revealed: &app.revealed,
            size: 13.0,
            color: theme::t().text,
            accent: theme::accent(app.accent),
        };
        crate::mdview::render(&ctx, &m.content)
    };
    let mut foot = row![
        muted(format!(
            "Pinned by {}",
            chat.user_name_in(&chat.nav_of(&m.channel), &p.pinned_by)
        ))
        .size(11),
        space::horizontal()
    ]
    .align_y(Alignment::Center);
    if can {
        foot = foot.push(
            button(text("Unpin").size(11))
                .padding([2, 8])
                .on_press(msg(E::SetPin(m.id.clone(), false)))
                .style(theme::flat(false, 6.0)),
        );
    }
    let head = button(
        row![
            text(chat.author_name(m)).size(13).font(BOLD),
            text(crate::state::format_time(m.timestamp, app.tz_offset_min))
                .size(11)
                .color(theme::t().text_faint),
            space::horizontal(),
            text("Jump").size(11).color(theme::t().text_muted),
        ]
        .spacing(8),
    )
    .padding(0)
    .width(Length::Fill)
    .on_press(Msg::Locate(crate::app::JumpMsg::To(m.id.clone())))
    .style(theme::flat(false, 0.0));
    let note = chat.device_mark(m).map(crate::view::timeline::device_note);
    container(column![head, body].push(note).push(foot).spacing(4))
        .padding(10)
        .width(Length::Fill)
        .style(theme::inline_card)
        .into()
}

// ---- the Emoji & stickers tab ----

fn button_small<'a>(label: &'a str, m: Option<Msg>) -> iced::widget::Button<'a, Msg> {
    button(text(label).size(13))
        .padding([6, 12])
        .on_press_maybe(m)
        .style(theme::secondary)
}

pub fn tab<'a>(app: &'a App, chat: &'a Chat, m: &'a ModState) -> El<'a> {
    let t = &m.expr;
    let empty = Expressions::default();
    let have = chat.detail(&m.community).map_or(&empty, |d| &d.expressions);
    let emoji_kind = t.kind == Kind::Emoji;
    let head = column![
        text("Emoji & stickers").size(22).font(BOLD),
        muted("Everyone who can see this community, and its server, can see these. The pictures are public and not encrypted. Use them in messages and reactions as :name:."),
    ]
    .spacing(6);
    let kinds = row![
        button(text(format!("Emoji ({})", have.emoji.len())).size(13))
            .padding([6, 14])
            .on_press(msg(E::SetKind(Kind::Emoji)))
            .style(theme::flat(emoji_kind, 6.0)),
        button(text(format!("Stickers ({})", have.stickers.len())).size(13))
            .padding([6, 14])
            .on_press(msg(E::SetKind(Kind::Sticker)))
            .style(theme::flat(!emoji_kind, 6.0)),
    ]
    .spacing(6);

    // Upload.
    let preview: El<'a> = match &t.chosen {
        Some((_, h)) => image(h.clone())
            .width(56)
            .height(56)
            .content_fit(ContentFit::Contain)
            .into(),
        None => container(muted("No picture"))
            .width(56)
            .height(56)
            .center_x(56)
            .center_y(56)
            .style(theme::chip)
            .into(),
    };
    let file_name = t
        .chosen
        .as_ref()
        .and_then(|(p, _)| p.file_name())
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let limit = if emoji_kind {
        EMOJI_BYTES
    } else {
        STICKER_BYTES
    } / 1024;
    let mut upload = Column::new().spacing(8).push(
        row![
            preview,
            column![
                row![
                    button_small("Choose picture", Some(msg(E::ChoosePicture))),
                    muted(file_name)
                ]
                .spacing(10)
                .align_y(Alignment::Center),
                muted(format!("PNG, GIF or WebP, up to {limit} KB.")).size(12),
            ]
            .spacing(4),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    );
    if t.typed_path {
        upload = upload.push(
            row![
                text_input("/path/to/picture.png", &t.path_text)
                    .on_input(|s| msg(E::PathText(s)))
                    .on_submit(msg(E::UsePath))
                    .padding(8)
                    .style(theme::input(theme::accent(app.accent))),
                button_small("Use", Some(msg(E::UsePath))),
            ]
            .spacing(8),
        );
    }
    upload = upload.push(
        text_input(
            if emoji_kind {
                "Name, like party_parrot"
            } else {
                "Name, like wave"
            },
            &t.name,
        )
        .on_input(|s| msg(E::Name(s)))
        .on_submit(msg(E::Upload))
        .padding(8)
        .style(theme::input(theme::accent(app.accent))),
    );
    if !emoji_kind {
        upload = upload.push(
            text_input(
                &format!("What it shows (optional, up to {DESCRIPTION_MAX} characters)"),
                &t.description,
            )
            .on_input(|s| msg(E::Description(s)))
            .padding(8)
            .style(theme::input(theme::accent(app.accent))),
        );
    }
    let counts = if emoji_kind {
        let animated = have.emoji.iter().filter(|e| e.animated).count();
        format!(
            "{} of {MAX_STATIC_EMOJI} static and {animated} of {MAX_ANIMATED_EMOJI} animated emoji in use.",
            have.emoji.len() - animated
        )
    } else {
        format!("{} of {MAX_STICKERS} stickers in use.", have.stickers.len())
    };
    upload = upload.push(
        row![
            button(text(if t.busy { "Adding..." } else { "Add" }).size(13))
                .padding([6, 16])
                .on_press_maybe((!t.busy).then(|| msg(E::Upload)))
                .style(theme::primary(theme::accent(app.accent))),
            muted(counts).size(12),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    );
    let upload = container(upload).padding(14).style(theme::chip);

    // The list.
    let mut list = Column::new().spacing(6);
    if emoji_kind {
        if have.emoji.is_empty() {
            list = list.push(muted("No custom emoji yet."));
        }
        for e in &have.emoji {
            let label = format!(":{}:", e.name);
            list = list.push(entry(app, m, &e.id, &label, e.animated, ""));
        }
    } else {
        if have.stickers.is_empty() {
            list = list.push(muted("No stickers yet."));
        }
        for s in &have.stickers {
            list = list.push(entry(app, m, &s.id, &s.name, s.animated, &s.description));
        }
    }
    let mut out = Column::new()
        .spacing(16)
        .push(head)
        .push(kinds)
        .push(upload);
    if let Some(n) = &t.notice {
        out = out.push(text(n.clone()).size(13).color(theme::t().text_muted));
    }
    out.push(list).into()
}

fn entry<'a>(
    app: &'a App,
    m: &'a ModState,
    id: &str,
    label: &str,
    animated: bool,
    description: &str,
) -> El<'a> {
    let t = &m.expr;
    let pic = picture(app, id, label, 40.0);
    if let Some(e) = t.editing.as_ref().filter(|e| e.id == id) {
        let mut col = Column::new().spacing(6).push(
            text_input("Name", &e.name)
                .on_input(|s| msg(E::EditName(s)))
                .on_submit(msg(E::SaveEdit))
                .padding(6)
                .style(theme::input(theme::accent(app.accent))),
        );
        if t.kind == Kind::Sticker {
            col = col.push(
                text_input("What it shows", &e.description)
                    .on_input(|s| msg(E::EditDescription(s)))
                    .padding(6)
                    .style(theme::input(theme::accent(app.accent))),
            );
        }
        return container(
            row![
                pic,
                col.width(Length::Fill),
                button_small("Save", Some(msg(E::SaveEdit))),
                button_small("Cancel", Some(msg(E::CancelEdit))),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .padding(8)
        .style(theme::inline_card)
        .into();
    }
    let confirming = t.confirm_delete.as_deref() == Some(id);
    let mut names = Column::new().push(text(label.to_owned()).size(14).font(BOLD));
    if !description.is_empty() {
        names = names.push(muted(description.to_owned()).size(12));
    }
    let mut r = row![pic, names.width(Length::Fill)]
        .spacing(10)
        .align_y(Alignment::Center);
    if animated {
        r = r.push(muted("animated").size(11));
    }
    r = r.push(button_small(
        "Rename",
        Some(msg(E::StartEdit(id.to_owned()))),
    ));
    r = r.push(
        button(
            text(if confirming {
                "Really delete?"
            } else {
                "Delete"
            })
            .size(13),
        )
        .padding([6, 12])
        .on_press(msg(E::Delete(id.to_owned())))
        .style(theme::danger),
    );
    container(r).padding(8).style(theme::inline_card).into()
}
