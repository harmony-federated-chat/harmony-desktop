// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! An extra chat lane: another conversation beside the main chat, with its own timeline and
//! composer. The header has the channel switcher ("Community > # channel"), "Make main", fold and
//! close. The model is in [`crate::extras`], the messages in `app::extras`.

use iced::widget::{
    Column, Row, button, column, container, row, rule, scrollable, space, text, text_editor,
    tooltip,
};
use iced::{Alignment, Length};

use crate::app::{App, LaneMsg, Msg};
use crate::extras::{ExtraChat, ExtraMsg, composer_id, lane_id};
use crate::fonts::EMOJI;
use crate::icons::{self, Look, Size, icon_button};
use crate::lanes::Lane;
use crate::state::{Chat, Nav};
use crate::theme;
use crate::view::{El, SERIF, avatar, face_of, muted};

/// What the keys of lane `id`'s composer do (Enter sends, Esc cancels, …).
pub(crate) fn composer_keys(id: u32) -> crate::compose_keys::Keys {
    crate::compose_keys::Keys {
        submit: msg(ExtraMsg::Send(id)),
        pick: |i| msg(ExtraMsg::MentionPickFocused(i)),
        step: |d| msg(ExtraMsg::MentionStepFocused(d)),
        format: |f| msg(ExtraMsg::FormatFocused(f)),
        cancel: msg(ExtraMsg::Cancel(id)),
        paste: crate::app::PasteMsg::Ask(crate::app::DropTarget::Lane(id)).into(),
        edit_last: msg(ExtraMsg::EditLast(id)),
        empty: false,
        selected: false,
        blocked: false,
    }
}

fn msg(m: ExtraMsg) -> Msg {
    Msg::Extra(m)
}

/// The community's picture, or the person's, or the first letter of the name.
fn picture<'a>(app: &App, chat: &Chat, x: &ExtraChat, size: f32) -> El<'a> {
    match &x.nav {
        Nav::Channel(g, _) => match chat.communities.iter().find(|c| &c.id == g) {
            Some(c) => avatar(
                c.icon
                    .as_deref()
                    .and_then(|id| app.images.at(id, size, size)),
                &c.name,
                &c.id.0,
                size,
                None,
            ),
            None => avatar(None, "?", "?", size, None),
        },
        Nav::Dm(c) => match chat.dm(c) {
            Some(d) if !d.is_group() && !d.participants.is_empty() => {
                face_of(app, &d.participants[0], size, None)
            }
            Some(d) => avatar(None, &d.title(), &d.id.0, size, None),
            None => avatar(None, "?", "?", size, None),
        },
        Nav::Home => avatar(None, "?", "?", size, None),
    }
}

/// The name of a channel with its glyph, or of the DM.
fn name_of(chat: &Chat, x: &ExtraChat) -> String {
    let Some(c) = x.channel() else {
        return String::new();
    };
    match chat.channel(c) {
        Some(ch) => format!("{} {}", ch.kind.glyph(), ch.name),
        None => chat
            .dm(c)
            .map(crate::backend::DmChannel::title)
            .unwrap_or_default(),
    }
}

/// A folded extra: the community or person, with a dot when there is news.
pub fn strip<'a>(app: &'a App, chat: &'a Chat, id: u32) -> Option<El<'a>> {
    let x = app.extras.get(id)?;
    let news = x.channel().is_some_and(|c| chat.has_news(c));
    Some(crate::view_lanes::strip_with(
        Lane::Extra(id),
        picture(app, chat, x, 24.0),
        0,
        news,
    ))
}

/// An unfolded extra lane.
pub fn lane<'a>(app: &'a App, chat: &'a Chat, id: u32) -> Option<El<'a>> {
    let x = app.extras.get(id)?;
    let channel = x.channel()?;
    let accent = theme::accent(app.accent);
    let t = theme::t();
    let title: El<'a> = match &x.nav {
        Nav::Channel(g, _) => {
            let community = chat
                .communities
                .iter()
                .find(|c| &c.id == g)
                .map_or("", |c| c.name.as_str());
            let open = app.extras.menu == Some(id);
            button(
                row![
                    text(community).size(13).color(t.text_muted),
                    icons::icon(icons::RIGHT, 12.0, t.text_faint),
                    text(name_of(chat, x)).size(15).font(SERIF),
                ]
                .push(
                    chat.channel(channel)
                        .is_some_and(|c| c.private)
                        .then(crate::view::lock_mark),
                )
                .push(icons::icon(icons::CHEVRON, 12.0, t.text_muted))
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([2, 6])
            .on_press(msg(ExtraMsg::Menu(id)))
            .style(theme::flat(open, 6.0))
            .into()
        }
        _ => text(name_of(chat, x)).size(15).font(SERIF).into(),
    };
    let make_main = icons::icon_button(
        icons::EXPAND,
        "Open as main chat",
        Some(msg(ExtraMsg::MakeMain(id))),
        icons::Look::Plain,
        icons::Size::Small,
        iced::widget::tooltip::Position::Bottom,
    );
    let head = row![
        picture(app, chat, x, 22.0),
        container(title).width(Length::Fill),
        make_main,
        crate::view_lanes::head_button(
            icons::RIGHT,
            "Fold Chat".into(),
            LaneMsg::Collapse(Lane::Extra(id))
        ),
        crate::view_lanes::head_button(
            icons::CLOSE,
            "Hide Chat".into(),
            LaneMsg::Close(Lane::Extra(id))
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let mut col = column![container(head).padding([8, 10]), rule::horizontal(1)];
    if app.extras.menu == Some(id)
        && let Nav::Channel(g, _) = &x.nav
        && let Some(d) = chat.detail(g)
    {
        let mut list = Column::new().spacing(2);
        for ch in d.categories.iter().flat_map(|c| c.channels.iter()) {
            list = list.push(
                button(text(format!("{} {}", ch.kind.glyph(), ch.name)).size(13))
                    .width(Length::Fill)
                    .padding([4, 10])
                    .on_press(msg(ExtraMsg::Switch(id, ch.id.clone())))
                    .style(theme::flat(&ch.id == channel, 6.0)),
            );
        }
        col = col.push(
            container(scrollable(list).height(Length::Shrink))
                .max_height(240)
                .padding(6)
                .style(theme::inline_card),
        );
    }
    let timeline = crate::view::timeline::timeline_in(app, chat, channel, accent, Some(id));
    col = col.push(timeline);
    col = col.extend(crate::view::timeline::jump_to_present(chat, channel));
    col = col.push(composer(app, chat, x, accent));
    let flashing = app
        .extras
        .flash
        .is_some_and(|(f, until)| f == id && app.now < until);
    let body = container(col.height(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |t: &iced::Theme| {
            let mut s = crate::view_lanes::lane_style(t);
            if flashing {
                s.border.color = accent;
                s.border.width = 2.0;
            }
            s
        });
    // The suggestions and the emoji picker float over this lane's own timeline.
    let layers = iced::widget::stack![
        body,
        mention_layer(app, chat, x),
        crate::view_expressions::picker_layer(app, chat, Some(id))
    ]
    .width(Length::Fill)
    .height(Length::Fill);
    Some(
        iced::widget::mouse_area(container(layers).id(lane_id(id)))
            .on_enter(msg(ExtraMsg::Hover(id, true)))
            .on_exit(msg(ExtraMsg::Hover(id, false)))
            .into(),
    )
}

/// The `@name` and `/command` suggestions of a lane, just above its composer.
fn mention_layer<'a>(app: &'a App, chat: &'a Chat, x: &'a ExtraChat) -> El<'a> {
    let suggestions: El<'a> = match &x.ui.mention {
        Some(pop) => crate::view::mention_list(
            app,
            chat,
            &x.nav,
            pop,
            |i| msg(ExtraMsg::MentionPickFocused(i)),
            340.0,
        ),
        None => space::vertical().height(0).into(),
    };
    container(suggestions)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(Alignment::End)
        .padding(iced::Padding {
            left: 10.0,
            bottom: 72.0,
            ..iced::Padding::ZERO
        })
        .into()
}

/// The composer of a lane: its own draft, reply and files, in the shared composer box.
fn composer<'a>(app: &'a App, chat: &'a Chat, x: &'a ExtraChat, accent: iced::Color) -> El<'a> {
    let id = x.id;
    let Some(channel) = x.channel() else {
        return space().into();
    };
    if let Some(d) = chat.dm(channel)
        && d.status.locked()
    {
        let waiting = container(
            text(format!(
                "Request sent. Waiting for {} to accept before you can send more.",
                d.title()
            ))
            .size(13)
            .color(theme::t().text_muted),
        )
        .padding([14, 16])
        .width(Length::Fill);
        return Column::new()
            .extend(crate::view::request_note(chat, channel))
            .push(waiting)
            .into();
    }
    if !chat.can_post_in(channel) {
        return crate::view_threads::composer_note();
    }
    let mut col = Column::new().spacing(6).padding([6, 10]);
    col = col.extend(crate::view::request_note(chat, channel));
    if let Some(line) = chat.held.get(channel) {
        col = col.push(crate::view::held_bar(line, accent));
    }
    let names = chat.typing_names(channel, app.now);
    col = col.push(
        container(
            text(crate::state::typing_text(&names).unwrap_or_default())
                .size(12)
                .color(theme::t().text_muted),
        )
        .height(16)
        .padding([0, 4]),
    );
    if x.ui.editing.is_some() {
        col = col.push(
            container(
                row![
                    text("Editing message. Enter to save, Esc to cancel.")
                        .size(12)
                        .color(theme::t().text_muted)
                        .width(Length::Fill),
                    button(text("Cancel").size(12))
                        .padding([2, 8])
                        .on_press(msg(ExtraMsg::Cancel(id)))
                        .style(theme::flat(false, 6.0)),
                ]
                .align_y(Alignment::Center),
            )
            .padding([6, 12])
            .style(theme::reply_bar(accent)),
        );
    }
    if let Some(m) =
        x.ui.reply_to
            .as_ref()
            .and_then(|r| chat.timeline(channel).and_then(|t| t.get(r)))
    {
        col = col.push(
            container(
                row![
                    text(format!("Replying to {}", chat.author_name(m)))
                        .size(12)
                        .color(theme::t().text_muted),
                    text(chat.snippet_of(m))
                        .size(12)
                        .color(theme::t().text_faint)
                        .width(Length::Fill),
                    button(text("Cancel").size(12))
                        .padding([2, 8])
                        .on_press(msg(ExtraMsg::Cancel(id)))
                        .style(theme::flat(false, 6.0)),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding([6, 12])
            .style(theme::reply_bar(accent)),
        );
    }
    if !x.ui.attachments.is_empty() || x.ui.uploading > 0 {
        let mut chips = Row::new().spacing(6);
        for (i, a) in x.ui.attachments.iter().enumerate() {
            chips = chips.push(
                container(
                    row![
                        text(a.name.as_str()).size(12),
                        muted(crate::view::human_size(a.size)).size(11),
                        icon_button(
                            icons::CLOSE,
                            format!("Remove {}", a.name),
                            Some(msg(ExtraMsg::RemoveFile(id, i))),
                            Look::Plain,
                            Size::Small,
                            iced::widget::tooltip::Position::Top,
                        ),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                )
                .padding([4, 8])
                .style(theme::chip),
            );
        }
        if x.ui.uploading > 0 {
            chips = chips.push(muted("Uploading..."));
        }
        col = col.push(chips.wrap());
    }
    let placeholder = format!("Message {}", name_of(chat, x));
    let popup_open = x.ui.mention.as_ref().map(|p| p.selected);
    let blocked = (x.ui.mention.as_ref()).is_some_and(|p| p.picks_selected().is_none());
    let selected = x.ui.draft.selection().is_some_and(|s| !s.is_empty());
    let empty = crate::compose_keys::is_empty(&x.ui.draft);
    let editor = text_editor(&x.ui.draft)
        .id(composer_id(id))
        .placeholder(placeholder)
        .on_action(move |a| msg(ExtraMsg::Compose(id, a)))
        .height(Length::Shrink)
        .max_height(140)
        .padding(crate::view::composer_pad(13.0))
        .size(14)
        .highlight_with::<crate::view::EmojiHighlighter>((), |(), _| {
            iced::advanced::text::highlighter::Format {
                color: None,
                font: Some(EMOJI),
            }
        })
        .key_binding(move |kp| {
            crate::compose_keys::binding(
                kp,
                popup_open,
                &crate::compose_keys::Keys {
                    empty,
                    blocked,
                    selected,
                    ..composer_keys(id)
                },
            )
        })
        .style(theme::editor(accent));
    let attach = icon_button(
        icons::CLIP,
        "Attach a file",
        Some(msg(ExtraMsg::Pick(id))),
        Look::Plain,
        Size::Normal,
        tooltip::Position::Top,
    );
    let wait = chat.slow_remaining(channel, app.now);
    let send = crate::view_lanes::send_button(
        accent,
        if x.ui.editing.is_some() {
            "Save"
        } else {
            "Send"
        },
        (wait == 0).then(|| msg(ExtraMsg::Send(id))),
        16.0,
    );
    col = col.push(crate::view::composer_box(
        attach,
        editor.into(),
        crate::view_expressions::composer_button(app, crate::expressions::PickTarget::Extra(id)),
        send,
        app.drops.target == Some(crate::app::DropTarget::Lane(id)),
    ));
    col.into()
}
