// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The lanes beside the chat: one frame for all of them (icon, title, collapse and close in the
//! same spot, a border), and the strip a collapsed lane becomes. The model is in
//! [`crate::lanes`], the messages in [`crate::app`].

use iced::widget::{
    button, column, container, mouse_area, row, rule, space, stack, svg, text, tooltip,
};
use iced::{Alignment, Length};

use crate::app::{App, LaneMsg, Msg};
use crate::backend::ChannelId;
use crate::lanes::{ADD_W, Ctx, Lane, STRIP, addable, plus_dot};
use crate::state::Chat;
use crate::theme;
use crate::view::{BOLD, El, SERIF};

/// The line icon of a lane, tinted `color` (the SVGs are black).
pub fn icon<'a>(lane: Lane, size: f32, color: iced::Color) -> El<'a> {
    let bytes: &'static [u8] = match lane {
        Lane::Threads | Lane::Extra(_) => include_bytes!("../assets/icons/thread.svg"),
        Lane::Pins => include_bytes!("../assets/icons/pin.svg"),
        Lane::Members => include_bytes!("../assets/icons/people.svg"),
        Lane::Voice => include_bytes!("../assets/icons/voice.svg"),
    };
    svg_icon(bytes, size, color)
}

fn svg_icon<'a>(bytes: &'static [u8], size: f32, color: iced::Color) -> El<'a> {
    svg(svg::Handle::from_memory(bytes))
        .width(size)
        .height(size)
        .style(move |_, _| svg::Style { color: Some(color) })
        .into()
}

/// The send button of a composer: a paper-plane icon on the accent; `on_press` is `None` while sending
/// is not allowed (slow mode). `label` is its tooltip ("Send", "Save").
pub fn send_button<'a>(
    accent: iced::Color,
    label: &'static str,
    on_press: Option<crate::app::Msg>,
    size: f32,
) -> El<'a> {
    let b = iced::widget::button(svg_icon(
        include_bytes!("../assets/icons/send.svg"),
        size,
        theme::t().text_on_accent,
    ))
    .padding([(size * 0.4).round(), (size * 0.5).round()])
    .on_press_maybe(on_press)
    .style(theme::primary(accent));
    iced::widget::tooltip(
        b,
        container(iced::widget::text(label).size(12))
            .padding([4, 8])
            .style(theme::card),
        iced::widget::tooltip::Position::Top,
    )
    .gap(4)
    .into()
}

pub(crate) fn lane_style(_: &iced::Theme) -> container::Style {
    let t = theme::t();
    container::Style {
        background: Some(t.bg_panel.into()),
        border: iced::Border {
            color: t.border_strong,
            width: 1.0,
            radius: 0.0.into(),
        },
        ..container::Style::default()
    }
}

pub(crate) fn head_button<'a>(label: &'static str, m: LaneMsg) -> El<'a> {
    head_button_with(text(label).size(14), Msg::Lane(m))
}

/// A lane header button: one fixed height with the label centred, so a row of them lines up
/// whatever their text size.
pub(crate) fn head_button_with<'a>(label: iced::widget::Text<'a>, m: Msg) -> El<'a> {
    button(
        container(label.line_height(iced::widget::text::LineHeight::Relative(1.0)))
            .center_y(Length::Fill),
    )
    .height(24)
    .padding([0, 8])
    .on_press(m)
    .style(theme::flat(false, 6.0))
    .into()
}

/// A lane: header (icon, `title`, `extra` tools, collapse, close), a rule, then `body`.
pub fn frame<'a>(lane: Lane, title: El<'a>, extra: Option<El<'a>>, body: El<'a>) -> El<'a> {
    let mut head = row![
        icon(lane, 16.0, theme::t().text_muted),
        container(title).width(Length::Fill)
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    if let Some(e) = extra {
        head = head.push(e);
    }
    head = head
        .push(head_button("\u{203A}", LaneMsg::Collapse(lane)))
        .push(head_button("\u{D7}", LaneMsg::Close(lane)));
    container(
        column![
            container(head).padding([8, 10]),
            rule::horizontal(1),
            container(body).padding(10).height(Length::Fill)
        ]
        .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .style(lane_style)
    .into()
}

/// The plain title of a lane without a breadcrumb.
pub fn title<'a>(s: impl text::IntoFragment<'a>) -> El<'a> {
    text(s).size(16).font(SERIF).into()
}

/// A collapsed lane: its icon and a count, one click to expand.
pub fn strip<'a>(lane: Lane, badge: usize) -> El<'a> {
    strip_with(lane, icon(lane, 18.0, theme::t().text_muted), badge, false)
}

/// A collapsed lane with `top` (an icon or avatar) over the expand arrow, then a count or a dot.
pub fn strip_with<'a>(lane: Lane, top: El<'a>, badge: usize, dot: bool) -> El<'a> {
    // The expand arrow sits right under the icon, where the eye lands (the whole strip is clickable).
    let mut col = column![
        top,
        text(if lane.is_left() {
            "\u{203A}"
        } else {
            "\u{2039}"
        })
        .size(14)
        .color(theme::t().text_muted)
    ]
    .spacing(6)
    .align_x(Alignment::Center);
    if dot {
        col = col.push(crate::view_threads::dot());
    }
    if badge > 0 {
        col = col.push(
            text(badge.to_string())
                .size(11)
                .font(BOLD)
                .color(theme::t().text_muted),
        );
    }
    let strip = button(col.width(Length::Fill).height(Length::Fill))
        .padding([10, 0])
        .width(STRIP)
        .height(Length::Fill)
        .on_press(Msg::Lane(LaneMsg::Expand(lane)))
        .style(|_, status| {
            let t = theme::t();
            button::Style {
                background: Some(
                    if matches!(status, button::Status::Hovered) {
                        t.bg_hover
                    } else {
                        t.bg_panel
                    }
                    .into(),
                ),
                text_color: t.text,
                border: iced::Border {
                    color: t.border_strong,
                    width: 1.0,
                    radius: 0.0.into(),
                },
                ..button::Style::default()
            }
        });
    // The left edge drags like an open lane's: pulled left, it unfolds the lane.
    stack![strip, grip_row(lane)].into()
}

/// The grip on the lane's resizing edge: left for the lanes right of the chat, right for the voice lane.
fn grip_row<'a>(lane: Lane) -> El<'a> {
    if lane.is_left() {
        row![space().width(Length::Fill), grip(lane)].into()
    } else {
        row![grip(lane), space().width(Length::Fill)].into()
    }
}

/// The resize grip over a lane's left edge.
fn grip<'a>(lane: Lane) -> El<'a> {
    mouse_area(space().width(6).height(Length::Fill))
        .on_press(Msg::Lane(LaneMsg::DragStart(lane)))
        .on_double_click(Msg::Lane(LaneMsg::ResetWidth(lane)))
        .interaction(iced::mouse::Interaction::ResizingHorizontally)
        .into()
}

/// An expanded lane `width` wide with a grip over its left edge: drag to resize, double-click for
/// the default width.
pub(crate) fn resizable<'a>(lane: Lane, width: f32, body: El<'a>) -> El<'a> {
    container(stack![body, grip_row(lane)])
        .width(width)
        .height(Length::Fill)
        .into()
}

/// What each lane counts in its strip.
fn badge(chat: &Chat, channel: &ChannelId, lane: Lane) -> usize {
    match lane {
        Lane::Threads => chat.threads.unread_in(channel),
        Lane::Pins => chat.pins(channel).len(),
        Lane::Members | Lane::Extra(_) | Lane::Voice => 0,
    }
}

/// The lanes to put right of the chat, left to right, fitted to the window.
pub fn lanes<'a>(app: &'a App, chat: &'a Chat, channel: &'a ChannelId, is_dm: bool) -> Vec<El<'a>> {
    let mut set = app.lanes.clone();
    if is_dm {
        set.close(Lane::Members);
    }
    let widths = set.clone();
    set.layout(App::lane_room())
        .into_iter()
        .filter_map(|p| {
            if let Lane::Extra(id) = p.lane {
                return if p.collapsed {
                    crate::view_extras::strip(app, chat, id)
                } else {
                    let el = crate::view_extras::lane(app, chat, id)?;
                    Some(resizable(p.lane, widths.width(p.lane), el))
                };
            }
            if p.lane == Lane::Voice {
                return None;
            }
            if p.collapsed {
                return Some(strip(p.lane, badge(chat, channel, p.lane)));
            }
            let el = match p.lane {
                // The voice lane sits left of the chat: `view_voice::lane` draws it in the main view.
                Lane::Extra(_) | Lane::Voice => return None,
                Lane::Threads => crate::view_threads::panel(app, chat, channel),
                Lane::Pins => crate::view_expressions::pins_panel(app, chat, channel),
                Lane::Members => {
                    let g = chat.current_community()?;
                    frame(
                        Lane::Members,
                        title("Members"),
                        None,
                        crate::view::members::members(app, chat, g),
                    )
                }
            };
            Some(resizable(p.lane, widths.width(p.lane), el))
        })
        .collect()
}

/// What kind of conversation the lanes sit beside.
pub fn ctx(chat: &Chat, channel: &ChannelId, is_dm: bool) -> Ctx {
    if is_dm {
        Ctx::Dm
    } else if chat.kind_of(channel) == crate::backend::ChannelKind::Forum {
        Ctx::Forum
    } else {
        Ctx::Text
    }
}

fn label(lane: Lane) -> &'static str {
    match lane {
        Lane::Pins => "Pinned messages",
        Lane::Threads => "Threads",
        Lane::Members => "Members",
        Lane::Extra(_) => "Chat",
        Lane::Voice => "Voice channel",
    }
}

/// The lane row `body` with the "+" column at its right end, and the menu over it while open.
/// With every lane open there is nothing to add: the body alone.
pub fn with_add<'a>(
    app: &'a App,
    chat: &'a Chat,
    channel: &'a ChannelId,
    ctx: Ctx,
    body: iced::widget::Row<'a, Msg>,
) -> El<'a> {
    let mut set = app.lanes.clone();
    if ctx == Ctx::Dm {
        set.close(Lane::Members);
    }
    let menu = addable(&set, ctx);
    let dms = app.beside_dms();
    if menu.is_empty() && dms.is_empty() {
        return body.into();
    }
    let t = theme::t();
    let mut plus: El<'a> = svg_icon(
        include_bytes!("../assets/icons/plus.svg"),
        18.0,
        t.text_muted,
    );
    if plus_dot(&set, ctx, chat.threads.unread_in(channel)) {
        plus = stack![
            plus,
            container(crate::view_threads::dot())
                .align_right(Length::Fill)
                .align_top(Length::Fill)
        ]
        .width(18)
        .height(18)
        .into();
    }
    let add = tooltip(
        button(container(plus).center_x(Length::Fill))
            .padding([6, 0])
            .width(ADD_W - 6.0)
            .on_press(Msg::Lane(LaneMsg::AddMenu))
            .style(theme::flat(app.lane_menu, 6.0)),
        container(text("Open a panel or a DM beside").size(12))
            .padding([4, 8])
            .style(theme::card),
        tooltip::Position::Left,
    )
    .gap(4);
    let column = container(add)
        .width(ADD_W)
        .height(Length::Fill)
        .padding([6, 3]);
    let row = body.push(column);
    if !app.lane_menu {
        return row.into();
    }
    let mut items = iced::widget::column![].spacing(2);
    let no_lanes = menu.is_empty();
    for lane in menu {
        let mut r = iced::widget::row![icon(lane, 16.0, t.text_muted), text(label(lane)).size(13)]
            .spacing(8)
            .align_y(Alignment::Center);
        match lane {
            Lane::Pins => {
                let n = chat.pins(channel).len();
                if n > 0 {
                    r = r.push(text(n.to_string()).size(12).color(t.text_muted));
                }
            }
            Lane::Threads if chat.threads.unread_in(channel) > 0 => {
                r = r.push(crate::view_threads::dot());
            }
            _ => {}
        }
        items = items.push(
            button(r)
                .padding([6, 10])
                .width(Length::Fill)
                .on_press(Msg::Lane(LaneMsg::Add(lane)))
                .style(theme::flat(false, 6.0)),
        );
    }
    if !dms.is_empty() {
        items = items.push(
            container(text("Direct messages").size(11).color(t.text_faint)).padding(
                iced::Padding {
                    top: if no_lanes { 4.0 } else { 10.0 },
                    bottom: 2.0,
                    left: 10.0,
                    right: 10.0,
                },
            ),
        );
        for id in dms {
            let Some(d) = chat.dm(&id) else { continue };
            let unread = chat.dm_badge(d, app.now);
            let mut r = iced::widget::row![
                icon(Lane::Members, 16.0, t.text_muted),
                text(d.title()).size(13).width(Length::Fill)
            ]
            .spacing(8)
            .align_y(Alignment::Center);
            if unread > 0 {
                r = r.push(text(unread.to_string()).size(12).color(t.text_muted));
            }
            items = items.push(
                button(r)
                    .padding([6, 10])
                    .width(Length::Fill)
                    .on_press(Msg::Lane(LaneMsg::AddDm(id.clone())))
                    .style(theme::flat(false, 6.0)),
            );
        }
    }
    let card = container(items).width(220).padding(4).style(theme::card);
    // A click anywhere else closes the menu.
    let backdrop = mouse_area(space().width(Length::Fill).height(Length::Fill))
        .on_press(Msg::Lane(LaneMsg::AddClose));
    stack![
        row,
        backdrop,
        container(card)
            .align_right(Length::Fill)
            .padding(iced::Padding {
                top: 40.0,
                right: ADD_W,
                ..iced::Padding::ZERO
            })
    ]
    .into()
}
