// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Rendering. Pure functions from [`App`] to widgets; no logic worth unit tests lives here.

// Every area file shares the names of its parent (`use super::*`), so a moved function keeps
// working without a list of imports to maintain.
#![allow(clippy::wildcard_imports)]

use iced::advanced::text::Highlighter;
use iced::widget::image::Handle;
use iced::widget::text::Span;
use iced::widget::{
    Row, center, column, container, image, mouse_area, opaque, rich_text, scrollable, space, span,
    stack, svg, text,
};
use iced::{Alignment, Color, ContentFit, Element, Font, Length, font};

use crate::app::{App, Msg, Screen, initials};
use crate::backend::{Presence, User, UserId};
use crate::fonts::EMOJI;
use crate::richtext::{self, Token};
use crate::state::{Chat, colour_seed};
use crate::status::StatusEmoji;
use crate::theme::{self, PresenceShape};

mod attachments;
mod composer;
pub(crate) mod dialog;
mod login;
pub(crate) mod members;
mod navigation;
pub(crate) mod near;
mod rail;
pub(crate) mod settings;
pub(crate) mod stepper;
pub(crate) mod timeline;
mod update;

pub(crate) use attachments::message_files;
pub(crate) use composer::{
    composer_box, composer_pad, held_bar, mention_list, request_note, thread_editor,
};

use composer::*;
use dialog::*;
use login::*;
use navigation::*;
pub(crate) use navigation::{HALF_ROW, drop_line, drop_target, lock_button, lock_mark, row_more};
use rail::*;
use settings::*;
use timeline::*;

pub(crate) type El<'a> = Element<'a, Msg>;

pub(crate) const BOLD: Font = Font {
    weight: font::Weight::Bold,
    ..crate::fonts::SANS
};

pub(crate) const SEMI: Font = Font {
    weight: font::Weight::Semibold,
    ..crate::fonts::SANS
};

/// Headings: community and channel names, dialog titles, empty states, the profile name.
pub(crate) const SERIF: Font = crate::fonts::SERIF;

pub fn view(app: &App) -> El<'_> {
    let accent = theme::accent(app.accent);
    let body: El<'_> = match &app.screen {
        Screen::Boot => center(text("Starting Harmony...").color(theme::t().text_muted)).into(),
        Screen::AlreadyRunning => already_running(accent),
        Screen::Login(l) => match &app.automation.device {
            Some(d) => crate::view_automation::device_sign_in(d, accent),
            None => {
                crate::view_devices::signed_out(app, l).unwrap_or_else(|| login(app, l, accent))
            }
        },
        Screen::Main => match &app.chat {
            Some(chat) if app.settings.is_some() => settings(app, chat),
            Some(chat) if app.moderation.is_some() => crate::view_moderation::screen(app, chat),
            // A device nobody approved reads nothing yet (harmony-chat §4.2.7).
            Some(_) if app.approval.state == crate::backend::Approval::Waiting => {
                crate::view_approval::waiting(app)
            }
            Some(chat) => main_view(app, chat),
            None => center(text("Loading...")).into(),
        },
    };
    // Two children always, so that the line's coming does not reset the widgets below.
    let line = matches!(app.screen, Screen::Login(_) | Screen::Main)
        .then(|| update::line(app))
        .flatten()
        .filter(|_| !app.voice.fullscreen);
    let line = line.unwrap_or_else(|| space::vertical().height(0).into());
    let body = column![line, container(body).height(Length::Fill)];
    let mut layers: Vec<El<'_>> = vec![body.into()];
    if let (Some(open), Some(chat)) = (&app.message_menu, &app.chat)
        && app.settings.is_none()
        && app.moderation.is_none()
        && let Some(menu) = timeline::message_menu(chat, open, app.marking.text().as_deref())
    {
        layers.push(menu);
    }
    if let Some(chat) = &app.chat
        && let Some(ghost) = drag_ghost(app, chat, accent)
    {
        layers.push(ghost);
    }
    if let (Some(m), Some(chat)) = (&app.rail_menu, &app.chat) {
        layers.push(rail_menu(chat, &m.item, m.y));
    }
    if let Some(chat) = &app.chat
        && matches!(app.screen, Screen::Main)
        && app.settings.is_none()
        && app.moderation.is_none()
        && let Some(menu) = channel_menu(app, chat)
    {
        layers.push(menu);
    }
    if let (Some(open), Some(chat)) = (&app.community_menu, &app.chat)
        && app.settings.is_none()
        && app.moderation.is_none()
        && let Some(menu) = community_menu(chat, open)
    {
        layers.push(menu);
    }
    if let Some(chat) = &app.chat
        && let crate::state::Nav::Channel(g, _) = &chat.nav
        && let Some(menu) = chat
            .detail(g)
            .and_then(|d| crate::view_voice::menu_overlay(app, d))
    {
        layers.push(menu);
    }
    if let (Some(open), Some(chat)) = (&app.readers.open, &app.chat) {
        layers.push(crate::view_readers::list(app, chat, open));
    }
    if let Some(preview) = crate::view_voice::preview_overlay(app) {
        layers.push(preview);
    }
    if let Some(incoming) = crate::view_voice::incoming_overlay(app) {
        layers.push(incoming);
    }
    if let (Some(d), Some(chat)) = (&app.dialog, &app.chat) {
        layers.push(near::opened_at(app.dialog_at, || dialog(app, chat, d)));
    }
    // Over everything, also a dialog that was open: that one stays underneath.
    if app.passkey_gate_open() {
        layers.push(crate::passkey_gate::view(app));
    }
    if let Some((msg, _, kind)) = &app.toast {
        let (bg, fg) = theme::toast_colors(*kind, theme::t(), theme::accent(app.accent));
        layers.push(
            container(
                mouse_area(
                    container(text(msg.as_str()).size(13).color(fg))
                        .padding([8, 14])
                        .style(theme::round(bg, 8.0)),
                )
                .on_press(Msg::DismissToast),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::End)
            .padding(24)
            .into(),
        );
    }
    // Always wrapped, so that opening the sidebar's menu keeps the widgets' state. A right click
    // that nothing takes closes the menu.
    let mut all = mouse_area(stack(layers));
    if app.chat.as_ref().is_some_and(|c| c.channel_menu.is_some()) {
        all = all.on_right_press(Msg::ChannelMenuClose);
    }
    all.into()
}

/// The loaded picture of a status's community emoji.
pub(crate) fn status_picture<'a>(
    app: &'a App,
    chat: &Chat,
    emoji: &StatusEmoji,
    px: f32,
) -> Option<&'a iced::widget::image::Handle> {
    let from = chat.status_emoji_ref(emoji)?;
    app.images.at(&from.key(), px, px)
}

/// The line under a name: a status's emoji and text. A community's emoji is its picture, in the
/// line's height, and `:name:` until that is loaded and if there is none.
pub(crate) fn status_line<'a>(
    app: &App,
    chat: &Chat,
    emoji: Option<&StatusEmoji>,
    line: &str,
    size: f32,
    color: Color,
    accent: Color,
) -> El<'a> {
    let custom = emoji.filter(|e| matches!(e, StatusEmoji::Custom { .. }));
    let Some(e) = custom else {
        let glyph = emoji.map_or_else(String::new, StatusEmoji::glyph);
        let all = format!("{glyph} {line}");
        return rich(chat, all.trim(), size, color, accent);
    };
    // Inside the text's own line height (1.3).
    let px = (size * 1.25).floor();
    let face: El<'a> = match status_picture(app, chat, e, px) {
        Some(h) => iced::widget::image(h.clone())
            .width(px)
            .height(px)
            .content_fit(iced::ContentFit::Contain)
            .into(),
        None => text(e.glyph()).size(size).color(color).into(),
    };
    iced::widget::row![face, rich(chat, line, size, color, accent)]
        .spacing(4)
        .align_y(iced::Alignment::Center)
        .into()
}

/// Message text as a widget. Emoji are drawn in the bundled emoji font and mentions are
/// highlighted (more strongly when they are of the viewer); text without either is plain.
pub(crate) fn rich<'a>(
    chat: &Chat,
    content: &str,
    size: f32,
    color: Color,
    _accent: Color,
) -> El<'a> {
    let tokens = richtext::tokenize(content);
    if tokens.iter().all(|t| matches!(t, Token::Text(_))) {
        return text(content.to_owned())
            .size(size)
            .color(color)
            .wrapping(text::Wrapping::WordOrGlyph)
            .into();
    }
    let mention = |label: String, mine: bool| -> Span<'a, (), Font> {
        span(label)
            .color(if mine {
                theme::t().text
            } else {
                theme::t().text_link
            })
            .background(iced::Background::Color(if mine {
                theme::t().mention_bg
            } else {
                theme::t().accent_subtle
            }))
            .border(iced::Border {
                radius: 4.0.into(),
                ..iced::Border::default()
            })
            .padding([0, 2])
    };
    let spans: Vec<Span<'a, (), Font>> = tokens
        .into_iter()
        .map(|t| match t {
            Token::Text(t) => span(t).color(color),
            Token::Emoji(e) => span(e).font(EMOJI),
            Token::Mention(u) => {
                let mine = u == chat.me.id;
                mention(format!("@{}", chat.user_name(&u)), mine)
            }
            Token::Role(id) => {
                let role = chat.role(&id);
                let (fg, bg) =
                    theme::role_mention(role.and_then(|r| r.color), theme::t().text_link);
                span(role.map_or_else(|| "@deleted-role".to_owned(), |r| format!("@{}", r.name)))
                    .color(fg)
                    .background(iced::Background::Color(bg))
                    .border(iced::Border {
                        radius: 4.0.into(),
                        ..iced::Border::default()
                    })
                    .padding([0, 2])
            }
            Token::Everyone => mention("@everyone".to_owned(), true),
        })
        .collect();
    rich_text::<(), Msg, _, _>(spans)
        .size(size)
        .wrapping(text::Wrapping::WordOrGlyph)
        .into()
}

/// Draws the emoji of the composer in the emoji font.
pub(crate) struct EmojiHighlighter {
    line: usize,
}

impl Highlighter for EmojiHighlighter {
    type Settings = ();
    type Highlight = ();
    type Iterator<'a> = std::vec::IntoIter<(std::ops::Range<usize>, ())>;

    fn new((): &()) -> Self {
        Self { line: 0 }
    }
    fn update(&mut self, (): &()) {}
    fn change_line(&mut self, line: usize) {
        self.line = self.line.min(line);
    }
    fn highlight_line(&mut self, line: &str) -> Self::Iterator<'_> {
        self.line += 1;
        richtext::emoji_ranges(line)
            .into_iter()
            .map(|r| (r, ()))
            .collect::<Vec<_>>()
            .into_iter()
    }
    fn current_line(&self) -> usize {
        self.line
    }
}

/// The picture of `user` (letters until it is loaded, or when there is none).
pub(crate) fn face<'a>(
    app: &App,
    chat: &Chat,
    user: &UserId,
    name: &str,
    size: f32,
    presence: Option<Presence>,
) -> El<'a> {
    face_in(app, chat, &chat.nav, user, name, size, presence)
}

/// [`face`] as the conversation `nav` shows the person.
pub(crate) fn face_in<'a>(
    app: &App,
    chat: &Chat,
    nav: &crate::state::Nav,
    user: &UserId,
    name: &str,
    size: f32,
    presence: Option<Presence>,
) -> El<'a> {
    let pic = chat
        .avatar_of_in(nav, user)
        .and_then(|id| app.images.at(id, size, size));
    avatar(pic, name, &chat.seed_of_in(nav, user), size, presence)
}

/// [`face`] of a person as a conversation lists them (their persona there, if any), which may
/// not be the one that is open.
pub(crate) fn face_of<'a>(app: &App, user: &User, size: f32, presence: Option<Presence>) -> El<'a> {
    let pic = user
        .avatar
        .as_ref()
        .and_then(|id| app.images.at(id, size, size));
    avatar(pic, &user.name, &colour_seed(user), size, presence)
}

pub(crate) fn avatar<'a>(
    pic: Option<&Handle>,
    name: &str,
    seed: &str,
    size: f32,
    presence: Option<Presence>,
) -> El<'a> {
    let face: El<'a> = if let Some(h) = pic {
        image(h.clone())
            .width(size)
            .height(size)
            .content_fit(ContentFit::Cover)
            .border_radius(size / 2.0)
            .into()
    } else {
        container(
            text(initials(name))
                .size(size * 0.4)
                .font(BOLD)
                .color(theme::t().rail_icon_hover),
        )
        .width(size)
        .height(size)
        .center_x(size)
        .center_y(size)
        .style(theme::round(theme::avatar_color(seed), size / 2.0))
        .into()
    };
    let Some(p) = presence else {
        return face;
    };
    let dot = size * 0.34;
    let badge = container(presence_mark(p, dot))
        .padding(1)
        .style(move |_| container::Style {
            background: Some(theme::t().bg_sidebar.into()),
            border: iced::Border {
                radius: f32::midpoint(dot, 2.0).into(),
                ..iced::Border::default()
            },
            ..container::Style::default()
        });
    stack![
        face,
        container(badge)
            .width(size)
            .height(size)
            .align_x(Alignment::End)
            .align_y(Alignment::End)
    ]
    .width(size)
    .height(size)
    .into()
}

/// The presence as a small shape in the presence colour (never colour alone: dot, crescent,
/// dot with a bar, hollow ring).
pub(crate) fn presence_mark<'a>(p: Presence, size: f32) -> El<'a> {
    let bytes: &'static [u8] = match theme::presence_shape(p) {
        PresenceShape::Dot => include_bytes!("../../assets/icons/presence-online.svg"),
        PresenceShape::Crescent => include_bytes!("../../assets/icons/presence-idle.svg"),
        PresenceShape::DotWithBar => include_bytes!("../../assets/icons/presence-dnd.svg"),
        PresenceShape::Ring => include_bytes!("../../assets/icons/presence-offline.svg"),
    };
    let color = theme::presence_color(p);
    svg(svg::Handle::from_memory(bytes))
        .width(size)
        .height(size)
        .style(move |_, _| svg::Style { color: Some(color) })
        .into()
}

pub(crate) fn muted<'a>(s: impl text::IntoFragment<'a>) -> iced::widget::Text<'a> {
    text(s).size(12).color(theme::t().text_muted)
}

/// An unread or mention count: the call-to-action colour, the one warm thing in the UI.
fn pill<'a>(n: u32) -> El<'a> {
    container(
        text(if n > 99 {
            "99+".to_owned()
        } else {
            n.to_string()
        })
        .size(11)
        .font(BOLD)
        .color(theme::t().text_on_cta),
    )
    .padding([1, 6])
    .style(theme::round(theme::t().cta, 9.0))
    .into()
}

pub(crate) fn human_size(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let b = bytes as f64;
    if b < 1024.0 {
        format!("{bytes} B")
    } else if b < 1024.0 * 1024.0 {
        format!("{:.0} KB", b / 1024.0)
    } else {
        format!("{:.1} MB", b / 1024.0 / 1024.0)
    }
}

fn main_view<'a>(app: &'a App, chat: &'a Chat) -> El<'a> {
    let accent = theme::accent(app.accent);
    // Fullscreen call view: the window is the call, without rail and sidebar.
    if app.voice.fullscreen && app.voice.view && app.voice.snap.channel.is_some() {
        return container(crate::view_voice::call_view(app, accent))
            .style(theme::bg(theme::t().bg_main))
            .into();
    }
    let mut content = Row::new().push(rail(app, chat, accent));
    if let Some(f) = chat.rail.open_folder() {
        content = content.push(folder_column(app, chat, f, accent));
    }
    let mut content = content.push(sidebar(app, chat, accent));
    // The voice channel is a view of its own: the call takes the place of the chat.
    if app.voice.view && app.voice.snap.channel.is_some() {
        content = content.push(crate::view_voice::call_view(app, accent));
    } else {
        content = content.push(main_area(app, chat, accent));
    }
    let banners: Vec<El<'a>> = [
        crate::view_approval::banner(app),
        crate::view_devices::reminder(app),
        crate::view_own::notice(app),
    ]
    .into_iter()
    .flatten()
    .collect();
    let body: El<'a> = if banners.is_empty() {
        content.into()
    } else {
        column(banners).push(content.height(Length::Fill)).into()
    };
    container(body).style(theme::bg(theme::t().bg_main)).into()
}

pub(crate) fn modal<'a>(content: El<'a>) -> El<'a> {
    modal_wide(content, 420.0)
}

/// A dialog's card over the window: beside what was pressed with nothing dimmed, or else in the
/// middle. A press outside it closes it unless something was typed.
pub(crate) fn modal_wide<'a>(content: El<'a>, width: f32) -> El<'a> {
    let inner = container(content).padding(24);
    let window = crate::pointer::window().width;
    let at = near::current().filter(|at| near::has_room(*at, width, window));
    let layer: El<'a> = if let Some(at) = at {
        // It scrolls when the window is lower than it.
        let card = container(scrollable(inner).height(Length::Shrink))
            .width(width)
            .style(theme::card);
        near::beside(opaque(card), at)
    } else {
        let card = inner.width(width).style(theme::card);
        container(center(opaque(card)))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(theme::scrim)
            .into()
    };
    opaque(mouse_area(layer).on_press(Msg::DialogPressedOutside))
}
