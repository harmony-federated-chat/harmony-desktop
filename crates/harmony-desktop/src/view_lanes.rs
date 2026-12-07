// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The lanes beside the chat: one frame for all of them (icon, title, collapse and close in the
//! same spot, a border), and the strip a collapsed lane becomes. The model is in
//! [`crate::lanes`], the messages in [`crate::app`].

use iced::widget::{button, column, container, mouse_area, row, rule, space, stack, text};
use iced::{Alignment, Length};

use crate::app::{App, LaneMsg, Msg};
use crate::backend::ChannelId;
use crate::fonts::EMOJI;
use crate::lanes::{Lane, STRIP};
use crate::state::Chat;
use crate::theme;
use crate::view::{BOLD, El, SERIF};

pub fn icon(lane: Lane) -> &'static str {
    match lane {
        Lane::Threads => "\u{1F9F5}",
        Lane::Pins => "\u{1F4CC}",
        Lane::Members => "\u{1F465}",
    }
}

fn lane_style(_: &iced::Theme) -> container::Style {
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

fn head_button<'a>(label: &'static str, m: LaneMsg) -> El<'a> {
    button(text(label).size(14))
        .padding([2, 8])
        .on_press(Msg::Lane(m))
        .style(theme::flat(false, 6.0))
        .into()
}

/// A lane: header (icon, `title`, `extra` tools, collapse, close), a rule, then `body`.
pub fn frame<'a>(lane: Lane, title: El<'a>, extra: Option<El<'a>>, body: El<'a>) -> El<'a> {
    let mut head = row![
        text(icon(lane)).font(EMOJI).size(14),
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
    // The expand arrow sits right under the icon, where the eye lands (the whole strip is clickable).
    let mut col = column![
        text(icon(lane)).font(EMOJI).size(15),
        text("\u{2039}").size(14).color(theme::t().text_muted)
    ]
    .spacing(6)
    .align_x(Alignment::Center);
    if badge > 0 {
        col = col.push(
            text(badge.to_string())
                .size(11)
                .font(BOLD)
                .color(theme::t().text_muted),
        );
    }
    button(col.width(Length::Fill).height(Length::Fill))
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
        })
        .into()
}

/// An expanded lane `width` wide with a grip over its left edge: drag to resize, double-click for
/// the default width.
fn resizable<'a>(lane: Lane, width: f32, body: El<'a>) -> El<'a> {
    let grip = mouse_area(space().width(6).height(Length::Fill))
        .on_press(Msg::Lane(LaneMsg::DragStart(lane)))
        .on_double_click(Msg::Lane(LaneMsg::ResetWidth(lane)))
        .interaction(iced::mouse::Interaction::ResizingHorizontally);
    container(stack![body, row![grip, space().width(Length::Fill)]])
        .width(width)
        .height(Length::Fill)
        .into()
}

/// What each lane counts in its strip.
fn badge(chat: &Chat, channel: &ChannelId, lane: Lane) -> usize {
    match lane {
        Lane::Threads => chat.threads.unread_in(channel),
        Lane::Pins => chat.pins(channel).len(),
        Lane::Members => 0,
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
            if p.collapsed {
                return Some(strip(p.lane, badge(chat, channel, p.lane)));
            }
            let el = match p.lane {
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
