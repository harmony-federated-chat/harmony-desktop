// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The sidebar: direct messages, channels and the user panel.

use crate::backend::ChannelId;
use crate::chanlayout::row_actions_shown;
use crate::icons::{self, Look, Size, icon_button};
use iced::widget::{
    Column, button, column, container, mouse_area, row, rule, scrollable, space, text, tooltip,
};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::app::{App, Dialog, Form, Msg};
use crate::backend::{CategoryId, CommunityId, NO_CATEGORY};
use crate::chanlayout::{DragItem, DragRow, DropAt, Half, MenuTarget, Step};
use crate::communitymenu::{Action, MenuMsg, Open};
use crate::state::{Chat, Nav};
use crate::theme::{self};

use super::*;

pub(super) fn sidebar<'a>(app: &'a App, chat: &'a Chat, accent: Color) -> El<'a> {
    let list: El<'a> = match &chat.nav {
        Nav::Home | Nav::Dm(_) => dm_list(app, chat),
        Nav::Channel(g, _) => channel_list(app, chat, g, accent, app.now),
    };
    let mut bottom = Column::new();
    if let Some(p) = crate::view_voice::call_panel(app, accent) {
        bottom = bottom.push(p);
    }
    container(column![list, bottom, user_panel(app, chat, accent)])
        .width(SIDEBAR_W)
        .height(Length::Fill)
        .style(theme::bg(theme::t().bg_sidebar))
        .into()
}

pub(super) fn section_title<'a>(s: &str) -> El<'a> {
    text(s.to_uppercase())
        .size(11)
        .font(BOLD)
        .color(theme::t().text_faint)
        .into()
}

/// Opens the "Write to somebody" dialog.
pub(super) fn write_to_somebody() -> Msg {
    Msg::OpenDialog(Dialog::Write(crate::write::WriteForm::default()))
}

pub(super) fn dm_list<'a>(app: &App, chat: &'a Chat) -> El<'a> {
    let mut col = Column::new().spacing(2).padding([4, 8]);
    if !app.dm_requests.is_empty() {
        let waiting = app.dm_requests.iter().filter(|r| !r.ignored).count();
        let mut label = row![
            text("Message requests")
                .size(14)
                .font(BOLD)
                .width(Length::Fill)
        ]
        .align_y(Alignment::Center);
        if waiting > 0 {
            label = label.push(pill(u32::try_from(waiting).unwrap_or(u32::MAX)));
        }
        col = col.push(
            button(label)
                .width(Length::Fill)
                .padding([8, 10])
                .on_press(Msg::OpenDialog(Dialog::DmRequests))
                .style(theme::secondary),
        );
    }
    col = col.push(container(section_title("Direct messages")).padding([6, 8]));
    for d in chat.listed_dms() {
        let selected = chat.nav == Nav::Dm(d.id.clone());
        let unread = chat.dm_badge(d, app.now);
        let first = d.participants.first();
        let face = if d.is_group() {
            avatar(None, &d.title(), &d.id.0, 32.0, None)
        } else if let Some(u) = first {
            face_of(app, u, 32.0, Some(chat.presence_of(&u.id)))
        } else {
            avatar(None, "?", "?", 32.0, None)
        };
        let sub = if d.is_group() {
            format!("{} members", d.participants.len() + 1)
        } else {
            String::new()
        };
        let mut label = column![
            text(d.title())
                .size(14)
                .font(if unread > 0 { BOLD } else { crate::fonts::SANS })
                .color(if unread > 0 || selected {
                    theme::t().text
                } else {
                    theme::t().text_muted
                })
        ];
        if !sub.is_empty() {
            label = label.push(text(sub).size(11).color(theme::t().text_faint));
        }
        let mut r = row![face, label.width(Length::Fill)]
            .spacing(10)
            .align_y(Alignment::Center);
        if unread > 0 {
            r = r.push(pill(unread));
        }
        let target = crate::chanlayout::MenuTarget::Dm(d.id.clone());
        col = col.push(
            mouse_area(
                button(r)
                    .width(Length::Fill)
                    .padding([5, 8])
                    .on_press(Msg::SelectDm(d.id.clone()))
                    .style(theme::flat(selected, 6.0)),
            )
            .on_middle_press(Msg::OpenBeside(Nav::Dm(d.id.clone())))
            .on_right_press(Msg::ChannelMenu(target.clone())),
        );
        if chat.channel_menu.as_ref() == Some(&target) {
            col = col.push(menu_card(vec![menu_item(
                "Open beside",
                Msg::OpenBeside(Nav::Dm(d.id.clone())),
            )]));
        }
    }
    column![
        row![
            text("Messages").size(15).font(BOLD).width(Length::Fill),
            icon_button(
                icons::WRITE,
                "Write to somebody",
                Some(write_to_somebody()),
                Look::Plain,
                Size::Normal,
                tooltip::Position::Bottom,
            ),
        ]
        .align_y(Alignment::Center)
        .padding(Padding {
            top: 8.0,
            right: 8.0,
            bottom: 8.0,
            left: 16.0,
        }),
        rule::horizontal(1),
        scrollable(col).height(Length::Fill)
    ]
    .height(Length::Fill)
    .into()
}

pub(super) fn channel_list<'a>(
    app: &'a App,
    chat: &'a Chat,
    g: &'a CommunityId,
    accent: Color,
    now: crate::backend::Millis,
) -> El<'a> {
    let Some(detail) = chat.detail(g) else {
        let note = chat
            .unavailable_note(g)
            .unwrap_or_else(|| "Loading...".to_owned());
        return container(muted(note))
            .padding(16)
            .height(Length::Fill)
            .into();
    };
    let header = community_header(app, detail, g);
    let app_hovered = app.hovered_row.as_ref();
    let mut col = Column::new().spacing(1).padding([0, 8]);
    if let Some(note) = chat.unavailable_note(g) {
        col = col.push(container(muted(note)).padding([8, 6]));
    }
    // The user's pinned channels, in their order; they stay in their category too.
    let pinned = chat.pinned_channels(g);
    if !pinned.is_empty() {
        col = col.push(
            container(
                text("PINNED")
                    .size(11)
                    .font(BOLD)
                    .color(theme::t().text_faint),
            )
            .padding([8, 6]),
        );
        for ch in pinned {
            col = col.push(channel_entry(
                chat,
                g,
                detail,
                ch,
                None,
                &MenuTarget::Pinned(ch.id.clone()),
                app_hovered,
                accent,
                now,
            ));
        }
    }
    let at = drop_target(chat);
    let manage = detail.perms.manage_channels;
    // A channel dropped above the first category, when there is no group without a category yet.
    if at == Some(&DropAt::CategoryTop(CategoryId::new(NO_CATEGORY)))
        && !detail.categories.iter().any(|c| c.id.0 == NO_CATEGORY)
    {
        col = col.push(drop_line(accent));
    }
    for cat in &detail.categories {
        let collapsed = chat.is_collapsed(&cat.id);
        if at == Some(&DropAt::Category(cat.id.clone(), Half::Upper)) {
            col = col.push(drop_line(accent));
        }
        let title = row![
            icons::icon(
                if collapsed {
                    icons::RIGHT
                } else {
                    icons::CHEVRON
                },
                12.0,
                theme::t().text_faint
            ),
            text(cat.name.to_uppercase())
                .size(11)
                .font(BOLD)
                .color(theme::t().text_faint)
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        // With `manage_channels` the header is pressed like a row (see `channel_entry`).
        let toggle: El<'a> = if manage {
            container(title).width(Length::Fill).padding([8, 6]).into()
        } else {
            button(title)
                .width(Length::Fill)
                .padding([8, 6])
                .on_press(Msg::ToggleCategory(cat.id.clone()))
                .style(theme::flat(false, 4.0))
                .into()
        };
        let target = MenuTarget::Category(cat.id.clone());
        let shown = row_actions_shown(&target, app_hovered, false, chat.channel_menu.as_ref());
        let mut header = mouse_area(
            row![toggle]
                .extend(
                    (detail.perms.manage_channels && cat.id.0 != NO_CATEGORY)
                        .then(|| row_more(target.clone(), "Category actions", shown)),
                )
                .extend(detail.perms.manage_channels.then(|| {
                    if shown {
                        icon_button(
                            icons::PLUS,
                            "Create a channel",
                            Some(Msg::OpenDialog(Dialog::NewChannel(
                                g.clone(),
                                Form::default(),
                            ))),
                            Look::Plain,
                            Size::Small,
                            iced::widget::tooltip::Position::Top,
                        )
                    } else {
                        row_space()
                    }
                }))
                .align_y(Alignment::Center),
        )
        .on_enter(Msg::RowHover(target.clone()))
        .on_exit(Msg::RowUnhover(target.clone()));
        if manage {
            let item = DragItem::Category(cat.id.clone());
            header = header
                .on_press(Msg::ChanDragPress(item.clone()))
                .on_release(Msg::ChanDragRelease(item))
                .interaction(iced::mouse::Interaction::Pointer);
        }
        // Right click opens the same menu as the "..." button (only shown for real categories).
        if manage && cat.id.0 != NO_CATEGORY {
            header = header.on_right_press(Msg::ChannelMenu(MenuTarget::Category(cat.id.clone())));
        }
        if manage && chat.chan_drag.is_some() {
            let row = DragRow::Header(cat.id.clone());
            header = header.on_move(move |p| Msg::ChanDragHover(row.clone(), p.y < HALF_ROW));
        }
        col = col.push(header);
        if manage && chat.channel_menu == Some(MenuTarget::Category(cat.id.clone())) {
            col = col.push(category_menu(g, detail, cat));
        }
        if at == Some(&DropAt::CategoryTop(cat.id.clone())) {
            col = col.push(drop_line(accent));
        }
        for ch in &cat.channels {
            let selected = chat.nav == Nav::Channel(g.clone(), ch.id.clone());
            // Collapsed categories still show channels that need attention.
            if collapsed && !selected && chat.channel_badge(g, &ch.id, now) == (0, 0) {
                continue;
            }
            col = col.push(channel_entry(
                chat,
                g,
                detail,
                ch,
                Some(cat),
                &MenuTarget::Channel(ch.id.clone()),
                app_hovered,
                accent,
                now,
            ));
        }
        if at == Some(&DropAt::Category(cat.id.clone(), Half::Lower)) {
            col = col.push(drop_line(accent));
        }
    }
    if let Some(v) = crate::view_voice::channels(app, detail) {
        col = col.push(v);
    }
    if detail.perms.manage_channels {
        col = col.push(
            button(text("+ New category").size(12).color(theme::t().text_faint))
                .padding([8, 6])
                .on_press(Msg::OpenDialog(Dialog::NewCategory(
                    g.clone(),
                    Form::default(),
                )))
                .style(theme::flat(false, 4.0)),
        );
    }
    // The community's banner above the name, edge to edge, once its picture is in.
    let banner = detail
        .community
        .banner
        .as_deref()
        .and_then(|id| app.images.at(id, SIDEBAR_W, BANNER_H))
        .map(|h| {
            Element::from(
                iced::widget::image(h.clone())
                    .width(Length::Fill)
                    .height(BANNER_H)
                    .content_fit(iced::ContentFit::Cover),
            )
        });
    Column::new()
        .push(banner)
        .push(container(header).padding([10, 16]).width(Length::Fill))
        .push(rule::horizontal(1))
        .push(scrollable(col).height(Length::Fill))
        .height(Length::Fill)
        .into()
}

pub(super) fn user_panel<'a>(app: &'a App, chat: &'a Chat, accent: Color) -> El<'a> {
    let me = &chat.me;
    let status = me
        .status
        .line(app.now)
        .unwrap_or_else(|| chat.choice.own_label().to_owned());
    let mut who = column![
        text(me.name.as_str()).size(14).font(BOLD),
        super::rich(chat, &status, 11.0, theme::t().text_muted, accent)
    ];
    if me.presence != chat.choice {
        let others = format!("{} on another device", me.presence.label());
        who = who.push(text(others).size(11).color(theme::t().text_muted));
    }
    container(
        row![
            // A click on the face or name shows the own profile, where the status can be set.
            mouse_area(
                row![
                    face(app, chat, &me.id, &me.name, 36.0, Some(me.presence)),
                    who
                ]
                .spacing(10)
                .align_y(Alignment::Center)
                .width(Length::Fill),
            )
            .on_press(Msg::OpenProfile(me.id.clone()))
            .interaction(iced::mouse::Interaction::Pointer),
            icon_button(
                icons::SMILE,
                "Set status",
                Some(Msg::OpenStatus),
                Look::Plain,
                Size::Normal,
                iced::widget::tooltip::Position::Top,
            ),
            icon_button(
                icons::SETTINGS,
                "Settings",
                Some(Msg::OpenSettings),
                Look::Plain,
                Size::Normal,
                iced::widget::tooltip::Position::Top,
            ),
        ]
        .spacing(4)
        .align_y(Alignment::Center),
    )
    .padding(10)
    .width(Length::Fill)
    .style(theme::bg(theme::t().bg_panel))
    .id_hint(app)
    .into()
}

pub(super) trait IdHint<'a> {
    fn id_hint(self, app: &App) -> Self;
}

impl<'a> IdHint<'a> for iced::widget::Container<'a, Msg> {
    fn id_hint(self, _: &App) -> Self {
        self
    }
}

/// The lock of a private channel.
/// The width of the sidebar.
const SIDEBAR_W: f32 = 244.0;

/// The height of the community banner above the channel list.
const BANNER_H: f32 = 96.0;

/// About half the height of a channel row or category header, in pixels: above it in a row is
/// the upper half.
const HALF_ROW: f32 = 14.0;

/// Where a drop would land, while a drag is under way.
fn drop_target(chat: &Chat) -> Option<&DropAt> {
    chat.chan_drag
        .as_ref()
        .filter(|d| d.active)
        .and_then(|d| d.at.as_ref())
}

/// The thin line that shows where a dragged channel or category will land.
fn drop_line<'a>(accent: Color) -> El<'a> {
    container(space::horizontal())
        .width(Length::Fill)
        .height(2)
        .style(theme::round(accent, 1.0))
        .into()
}

pub(crate) fn lock_mark<'a>() -> El<'a> {
    private_tip(lock_icon(12.0, theme::t().text_faint))
}

/// `content` (a lock) with its tooltip.
fn private_tip<'a>(content: impl Into<El<'a>>) -> El<'a> {
    iced::widget::tooltip(
        content,
        container(text("Private channel").size(12))
            .padding([4, 8])
            .style(theme::card),
        iced::widget::tooltip::Position::Bottom,
    )
    .gap(4)
    .into()
}

fn lock_icon<'a>(size: f32, color: Color) -> El<'a> {
    icons::icon(icons::LOCK, size, color)
}

/// The lock in the header of a private channel: opens who can read it. `voice`: in the call
/// view.
pub(crate) fn lock_button<'a>(app: &App, channel: &ChannelId, voice: bool) -> El<'a> {
    let open = app
        .readers
        .open
        .as_ref()
        .is_some_and(|o| &o.channel == channel);
    private_tip(
        button(lock_icon(15.0, theme::t().text_muted))
            .padding([5, 7])
            .on_press(Msg::Readers(crate::app::ReadersMsg::Toggle(
                channel.clone(),
                voice,
            )))
            .style(theme::flat(open, 6.0)),
    )
}

/// The small crossed-out bell on the row of a muted channel.
fn bell_off_mark<'a>() -> El<'a> {
    let color = theme::t().text_faint;
    iced::widget::svg(iced::widget::svg::Handle::from_memory(icons::BELL_OFF))
        .width(12)
        .height(12)
        .style(move |_, _| iced::widget::svg::Style { color: Some(color) })
        .into()
}

/// The community's name, which opens its menu, and the invite icon for who may invite.
fn community_header<'a>(
    app: &App,
    detail: &'a crate::backend::CommunityDetail,
    g: &CommunityId,
) -> El<'a> {
    let open = app.community_menu.is_some();
    let name = button(
        row![
            text(detail.community.name.as_str())
                .size(17)
                .font(SERIF)
                .width(Length::Fill),
            icons::icon(icons::CHEVRON, 14.0, theme::t().text_muted),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([4, 8])
    .on_press(MenuMsg::Toggle(g.clone()).into())
    .style(theme::flat(open, 6.0));
    let invite = detail.perms.create_invite.then(|| {
        Element::from(
            iced::widget::tooltip(
                button(icons::icon(icons::LINK, 16.0, theme::t().text_muted))
                    .padding([6, 7])
                    .on_press(Msg::OpenDialog(Dialog::Invite(g.clone(), None)))
                    .style(theme::flat(false, 6.0)),
                container(text("Invite people").size(12))
                    .padding([4, 8])
                    .style(theme::card),
                iced::widget::tooltip::Position::Bottom,
            )
            .gap(4),
        )
    });
    row![name]
        .extend(invite)
        .spacing(4)
        .align_y(Alignment::Center)
        .into()
}

/// The menu under the community's name, over everything else: a click outside closes it.
pub(super) fn community_menu<'a>(chat: &'a Chat, open: &Open) -> Option<El<'a>> {
    let detail = chat.detail(&open.community)?;
    let actions = crate::communitymenu::actions(detail.perms);
    // The rail, and the column of an open folder, are left of the sidebar.
    let left = if chat.rail.open_folder().is_some() {
        154.0
    } else {
        78.0
    };
    let entry = |a: Action| -> El<'a> {
        let item = button(text(a.label()).size(13))
            .width(Length::Fill)
            .padding([6, 12])
            .on_press(MenuMsg::Choose(a).into());
        if a == Action::Leave {
            item.style(theme::danger_item).into()
        } else {
            item.style(theme::flat(false, 6.0)).into()
        }
    };
    // Room for every entry, so the menu stays inside a low window.
    #[allow(clippy::cast_precision_loss)]
    let height = actions.len() as f32 * 31.0 + 16.0;
    let window = crate::pointer::window().height;
    let top = (open.y + 18.0).min(window - height).max(8.0);
    let card = container(
        Column::with_children(actions.into_iter().map(entry))
            .spacing(2)
            .width(228),
    )
    .padding(6)
    .style(theme::card);
    Some(
        iced::widget::stack![
            mouse_area(space().width(Length::Fill).height(Length::Fill))
                .on_press(MenuMsg::Close.into())
                .on_right_press(MenuMsg::Close.into()),
            container(iced::widget::opaque(card)).padding(iced::Padding {
                left,
                top,
                ..iced::Padding::ZERO
            }),
        ]
        .into(),
    )
}

/// The "more" button of a channel, category or conversation row. While it is not `shown` its
/// place stays, so nothing moves when it appears.
pub(super) fn row_more<'a>(target: MenuTarget, label: &'static str, shown: bool) -> El<'a> {
    if !shown {
        return row_space();
    }
    icon_button(
        icons::MORE,
        label,
        Some(Msg::ChannelMenu(target)),
        Look::Plain,
        Size::Small,
        iced::widget::tooltip::Position::Top,
    )
}

/// The place of a row button that is not shown.
fn row_space<'a>() -> El<'a> {
    let side = Size::Small.sides().0;
    space().width(side).height(side).into()
}

/// The menu under a row, in the style of the rail's context menu.
fn menu_card<'a>(items: Vec<El<'a>>) -> El<'a> {
    container(
        container(Column::with_children(items).spacing(2))
            .padding(6)
            .style(theme::card),
    )
    .padding([2, 8])
    .into()
}

/// A channel's row in the list, with its menu under it when open. `cat` is the category of a
/// row inside one; the "Pinned" section has none. A right click opens the menu as well.
#[allow(clippy::too_many_arguments)]
fn channel_entry<'a>(
    chat: &'a Chat,
    g: &CommunityId,
    detail: &'a crate::backend::CommunityDetail,
    ch: &'a crate::backend::Channel,
    category: Option<&'a crate::backend::Category>,
    target: &MenuTarget,
    hovered: Option<&MenuTarget>,
    accent: Color,
    now: crate::backend::Millis,
) -> El<'a> {
    let selected = chat.nav == Nav::Channel(g.clone(), ch.id.clone());
    // Muted channels and channels set to "Nothing" show no unread, only mentions.
    let (unread, mentions) = chat.channel_badge(g, &ch.id, now);
    let muted_ch = chat.channel_muted(g, &ch.id, now);
    let strong = unread > 0 || selected;
    let mut r = row![
        text(ch.kind.glyph()).size(16).color(theme::t().text_faint),
        text(ch.name.as_str())
            .size(14)
            .font(if unread > 0 { BOLD } else { crate::fonts::SANS })
            .color(if muted_ch && !selected {
                theme::t().text_faint
            } else if strong {
                theme::t().text
            } else {
                theme::t().text_muted
            })
            .width(Length::Fill),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    if ch.private {
        r = r.push(lock_mark());
    }
    if muted_ch {
        r = r.push(bell_off_mark());
    }
    if mentions > 0 {
        r = r.push(pill(mentions));
    } else if unread > 0 {
        r = r.push(
            container(space::horizontal())
                .width(8)
                .height(8)
                .style(theme::round(theme::t().text, 4.0)),
        );
    }
    // With `manage_channels` the row is not a button: a press may start a drag, and the release
    // then selects the channel if nothing was dragged.
    let drag_in = category.filter(|_| detail.perms.manage_channels);
    let body: El<'a> = if drag_in.is_some() {
        container(r)
            .width(Length::Fill)
            .padding([5, 10])
            .style(theme::round(
                if selected {
                    theme::t().bg_selected
                } else {
                    Color::TRANSPARENT
                },
                6.0,
            ))
            .into()
    } else {
        button(r)
            .width(Length::Fill)
            .padding([5, 10])
            .on_press(Msg::SelectChannel(g.clone(), ch.id.clone()))
            .style(theme::flat(selected, 6.0))
            .into()
    };
    let body: El<'a> = iced::widget::tooltip(
        body,
        container(text("Ctrl+click to open beside").size(12))
            .padding([4, 8])
            .style(theme::card),
        iced::widget::tooltip::Position::Right,
    )
    .gap(6)
    .into();
    let shown = row_actions_shown(target, hovered, selected, chat.channel_menu.as_ref());
    let more = row_more(target.clone(), "Channel actions", shown);
    let mut line = mouse_area(row![body, more].align_y(Alignment::Center))
        .on_enter(Msg::RowHover(target.clone()))
        .on_exit(Msg::RowUnhover(target.clone()))
        .on_right_press(Msg::ChannelMenu(target.clone()))
        .on_middle_press(Msg::OpenBeside(Nav::Channel(g.clone(), ch.id.clone())));
    if let Some(cat) = drag_in {
        let item = DragItem::Channel(ch.id.clone());
        line = line
            .on_press(Msg::ChanDragPress(item.clone()))
            .on_release(Msg::ChanDragRelease(item))
            .interaction(iced::mouse::Interaction::Pointer);
        if chat.chan_drag.is_some() {
            let row = DragRow::Channel(ch.id.clone(), cat.id.clone());
            line = line.on_move(move |p| Msg::ChanDragHover(row.clone(), p.y < HALF_ROW));
        }
    }
    let at = drop_target(chat);
    let mut col = Column::new();
    if at == Some(&DropAt::Channel(ch.id.clone(), Half::Upper)) {
        col = col.push(drop_line(accent));
    }
    col = col.push(line);
    if at == Some(&DropAt::Channel(ch.id.clone(), Half::Lower)) {
        col = col.push(drop_line(accent));
    }
    if chat.channel_menu.as_ref() == Some(target) {
        let is_pinned = chat.pinned_channels(g).iter().any(|c| c.id == ch.id);
        col = col.push(channel_menu(g, detail, category, ch, target, is_pinned));
    }
    col.into()
}

fn channel_menu<'a>(
    g: &CommunityId,
    detail: &'a crate::backend::CommunityDetail,
    category: Option<&'a crate::backend::Category>,
    ch: &'a crate::backend::Channel,
    menu: &MenuTarget,
    is_pinned: bool,
) -> El<'a> {
    let pinned = matches!(menu, MenuTarget::Pinned(_));
    let mut items = vec![
        menu_item(
            "Open beside",
            Msg::OpenBeside(Nav::Channel(g.clone(), ch.id.clone())),
        ),
        menu_item(
            "Notifications...",
            Msg::OpenNotifications(crate::notif::Scope::Channel, ch.id.0.clone()),
        ),
    ];
    if pinned {
        items.push(menu_item(
            "Move up",
            Msg::MovePinned(g.clone(), ch.id.clone(), Step::Up),
        ));
        items.push(menu_item(
            "Move down",
            Msg::MovePinned(g.clone(), ch.id.clone(), Step::Down),
        ));
        items.push(menu_item(
            "Unpin",
            Msg::UnpinChannel(g.clone(), ch.id.clone()),
        ));
    } else {
        // Pinning is the user's own, so everyone has it; the rest needs manage_channels.
        items.push(if is_pinned {
            menu_item("Unpin", Msg::UnpinChannel(g.clone(), ch.id.clone()))
        } else {
            menu_item("Pin to top", Msg::PinChannel(g.clone(), ch.id.clone()))
        });
        if let (true, Some(category)) = (detail.perms.manage_channels, category) {
            items.extend(manage_items(g, detail, category, ch));
        }
    }
    menu_card(items)
}

/// The channel management entries of a channel menu.
fn manage_items<'a>(
    g: &CommunityId,
    detail: &'a crate::backend::CommunityDetail,
    cat: &'a crate::backend::Category,
    ch: &'a crate::backend::Channel,
) -> Vec<El<'a>> {
    let target = MenuTarget::Channel(ch.id.clone());
    let mv = |step| Msg::ChannelMove(g.clone(), target.clone(), step);
    let mut items = vec![
        menu_item("Move up", mv(Step::Up)),
        menu_item("Move down", mv(Step::Down)),
    ];
    if cat.id.0 != NO_CATEGORY {
        items.push(menu_item(
            "Move out of its category",
            Msg::ChannelMoveTo(g.clone(), ch.id.clone(), CategoryId::new(NO_CATEGORY)),
        ));
    }
    for other in detail
        .categories
        .iter()
        .filter(|c| c.id != cat.id && c.id.0 != NO_CATEGORY)
    {
        items.push(menu_item(
            format!("Move to {}", other.name),
            Msg::ChannelMoveTo(g.clone(), ch.id.clone(), other.id.clone()),
        ));
    }
    items.push(menu_item(
        "Rename...",
        Msg::OpenDialog(Dialog::RenameChannel(
            g.clone(),
            ch.id.0.clone(),
            Form {
                a: ch.name.clone(),
                ..Form::default()
            },
        )),
    ));
    if detail.perms.manage_roles {
        items.push(menu_item(
            "Permissions...",
            Msg::OpenChanPerms(g.clone(), ch.id.0.clone(), ch.name.clone(), false),
        ));
    }
    items.push(menu_item(
        "Delete channel...",
        Msg::OpenDialog(Dialog::DeleteChannel {
            community: g.clone(),
            id: ch.id.0.clone(),
            title: format!("Delete #{}?", ch.name),
            body:
                "The channel and all its messages are deleted for everyone. This cannot be undone."
                    .to_owned(),
            form: Form::default(),
        }),
    ));
    items
}

fn category_menu<'a>(
    g: &CommunityId,
    detail: &'a crate::backend::CommunityDetail,
    cat: &'a crate::backend::Category,
) -> El<'a> {
    let target = MenuTarget::Category(cat.id.clone());
    let mv = |step| Msg::ChannelMove(g.clone(), target.clone(), step);
    let body = if cat.channels.is_empty() {
        "The category is deleted.".to_owned()
    } else {
        format!(
            "Its {} channel(s) are kept and move out of the category.",
            cat.channels.len()
        )
    };
    let mut items = vec![
        menu_item("Move up", mv(Step::Up)),
        menu_item("Move down", mv(Step::Down)),
        menu_item(
            "Rename...",
            Msg::OpenDialog(Dialog::RenameChannel(
                g.clone(),
                cat.id.0.clone(),
                Form {
                    a: cat.name.clone(),
                    ..Form::default()
                },
            )),
        ),
    ];
    if detail.perms.manage_roles {
        items.push(menu_item(
            "Permissions...",
            Msg::OpenChanPerms(g.clone(), cat.id.0.clone(), cat.name.clone(), true),
        ));
    }
    items.push(menu_item(
        "Delete category...",
        Msg::OpenDialog(Dialog::DeleteChannel {
            community: g.clone(),
            id: cat.id.0.clone(),
            title: format!("Delete {}?", cat.name),
            body,
            form: Form::default(),
        }),
    ));
    menu_card(items)
}
