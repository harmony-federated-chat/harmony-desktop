// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The composer: the editor, pending attachments and the mention list.

use iced::widget::{Column, Row, button, container, row, space, text, text_editor, tooltip};
use iced::{Alignment, Color, Length, Padding};

use crate::app::{App, DropTarget, Msg, PasteMsg, WriteMsg};
use crate::backend::ChannelId;
use crate::fonts::EMOJI;
use crate::icons::{self, Look, Size, icon_button};
use crate::richtext::MentionKind;
use crate::state::{Chat, Nav, typing_text};
use crate::theme::{self};

use super::*;

/// Why nothing can be sent here, above the input field.
pub(crate) fn held_bar<'a>(line: &'a str, accent: Color) -> El<'a> {
    container(text(line).size(13).color(theme::t().text_muted))
        .padding([6, 12])
        .width(Length::Fill)
        .style(theme::reply_bar(accent))
        .into()
}

/// "... sees this as a request until they accept", above the message field, and who has not
/// been asked yet, with a button to ask them again.
pub(crate) fn request_note<'a>(chat: &Chat, channel: &ChannelId) -> Option<El<'a>> {
    let line = |note: String| text(note).size(12).color(theme::t().text_muted);
    let asked = chat.request_note(channel);
    let left = chat.not_asked_line(channel);
    if asked.is_none() && left.is_none() {
        return None;
    }
    let left = left.map(|note| {
        row![
            line(note),
            button(text("Ask again").size(12))
                .padding([2, 8])
                .on_press(Msg::Write(WriteMsg::AskAgain(channel.clone())))
                .style(theme::flat(false, 6.0)),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center)
    });
    Some(
        Column::new()
            .extend(asked.map(|note| line(note).into()))
            .extend(left.map(Into::into))
            .padding([4, 16])
            .into(),
    )
}

pub(super) fn composer<'a>(
    app: &'a App,
    chat: &'a Chat,
    channel: &'a ChannelId,
    accent: Color,
) -> El<'a> {
    if let Nav::Dm(c) = &chat.nav
        && let Some(d) = chat.dm(c)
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
            .extend(request_note(chat, channel))
            .push(waiting)
            .into();
    }
    let mut col = Column::new().spacing(6).padding([0, 16]);
    col = col.extend(request_note(chat, channel));
    if let Some(line) = chat.held.get(channel) {
        col = col.push(held_bar(line, accent));
    }
    let names = chat.typing_names(channel, app.now);
    col = col.push(
        container(
            text(typing_text(&names).unwrap_or_default())
                .size(12)
                .color(theme::t().text_muted),
        )
        .height(18)
        .padding([0, 4]),
    );
    if let Some(id) = &app.reply_to {
        if let Some(m) = chat.timeline(channel).and_then(|t| t.get(id)) {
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
                            .on_press(Msg::CancelCompose)
                            .style(theme::flat(false, 6.0)),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                )
                .padding([6, 12])
                .style(theme::reply_bar(accent)),
            );
        }
    }
    if app.editing.is_some() {
        col = col.push(
            container(
                row![
                    text("Editing message. Enter to save, Esc to cancel.")
                        .size(12)
                        .color(theme::t().text_muted)
                        .width(Length::Fill),
                    button(text("Cancel").size(12))
                        .padding([2, 8])
                        .on_press(Msg::CancelCompose)
                        .style(theme::flat(false, 6.0)),
                ]
                .align_y(Alignment::Center),
            )
            .padding([6, 12])
            .style(theme::reply_bar(accent)),
        );
    }
    if !app.attachments.is_empty() || app.uploading > 0 {
        let mut chips = Row::new().spacing(6);
        for (i, a) in app.attachments.iter().enumerate() {
            chips = chips.push(
                container(
                    row![
                        text(a.name.as_str()).size(12),
                        text(human_size(a.size))
                            .size(11)
                            .color(theme::t().text_faint),
                        icon_button(
                            icons::CLOSE,
                            format!("Remove {}", a.name),
                            Some(Msg::RemoveAttachment(i)),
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
        if app.uploading > 0 {
            chips = chips.push(muted("Uploading..."));
        }
        col = col.push(chips.wrap());
    }
    let placeholder = match &chat.nav {
        Nav::Channel(_, c) => format!(
            "Message #{}",
            chat.channel(c).map_or("", |c| c.name.as_str())
        ),
        Nav::Dm(c)
            if chat
                .dm(c)
                .is_some_and(|d| d.status == crate::backend::DmStatus::Draft) =>
        {
            format!(
                "Write your first message to {}. They can accept or ignore it.",
                chat.dm(c)
                    .map(crate::backend::DmChannel::title)
                    .unwrap_or_default()
            )
        }
        Nav::Dm(c) => format!(
            "Message {}",
            chat.dm(c)
                .map(crate::backend::DmChannel::title)
                .unwrap_or_default()
        ),
        Nav::Home => String::new(),
    };
    let popup_open = app.mention.as_ref().map(|p| p.selected);
    let blocked = (app.mention.as_ref()).is_some_and(|p| p.picks_selected().is_none());
    let selected = app.composer.selection().is_some_and(|s| !s.is_empty());
    let empty = crate::compose_keys::is_empty(&app.composer);
    let editor = text_editor(&app.composer)
        .id("composer")
        .placeholder(placeholder)
        .on_action(Msg::Composer)
        .height(iced::Length::Shrink)
        .max_height(180)
        .padding(composer_pad(12.0))
        .highlight_with::<EmojiHighlighter>((), |(), _| iced::advanced::text::highlighter::Format {
            color: None,
            font: Some(EMOJI),
        })
        .key_binding(move |kp| {
            crate::compose_keys::binding(
                kp,
                popup_open,
                &crate::compose_keys::Keys {
                    submit: Msg::Submit,
                    pick: Msg::MentionPick,
                    step: Msg::MentionStep,
                    format: Msg::Format,
                    cancel: Msg::CancelCompose,
                    paste: PasteMsg::Ask(DropTarget::Main).into(),
                    edit_last: Msg::EditLast,
                    empty,
                    selected,
                    blocked,
                },
            )
        })
        .style(theme::editor(accent));
    let attach = icon_button(
        icons::CLIP,
        "Attach a file",
        Some(Msg::AttachPick),
        Look::Plain,
        Size::Normal,
        tooltip::Position::Top,
    );
    let wait = chat.slow_remaining(channel, app.now);
    let send = crate::view_lanes::send_button(
        accent,
        if app.editing.is_some() {
            "Save"
        } else {
            "Send message"
        },
        (wait == 0).then_some(Msg::Submit),
        20.0,
    );
    col = col.push(composer_box(
        attach,
        editor.into(),
        crate::view_expressions::composer_button(app, crate::expressions::PickTarget::Composer),
        send,
        app.drops.target == Some(DropTarget::Main),
    ));
    let slow = chat.channel(channel).map_or(0, |c| c.slowmode);
    let hint = if wait > 0 {
        Some(
            text(format!("Slow mode: you can send again in {wait} s."))
                .size(11)
                .color(theme::t().danger),
        )
    } else if slow > 0 {
        Some(muted(format!("Slow mode: one message every {slow} s.")).size(11))
    } else {
        None
    };
    if let Some(hint) = hint {
        col = col.push(container(hint).padding([2, 4]));
    }
    let base = container(col.width(Length::Fill)).padding(Padding {
        bottom: 8.0,
        ..Padding::ZERO
    });
    base.into()
}

/// Room the editor reserves at its left for the attach button and at its right for the emoji and
/// send buttons, which are laid over it by [`composer_box`].
const RESERVE_LEFT: f32 = 46.0;
const RESERVE_RIGHT: f32 = 86.0;

/// The padding of every composer's editor: `vertical` above and below the text, and the room the
/// buttons of [`composer_box`] cover at the sides.
pub(crate) fn composer_pad(vertical: f32) -> Padding {
    Padding {
        top: vertical,
        bottom: vertical,
        left: RESERVE_LEFT,
        right: RESERVE_RIGHT,
    }
}

/// The box of every composer: the editor (with its own border and focus ring) fills the width, and
/// the attach button at the left and the emoji and send buttons at the right are laid over it, on
/// the last line. The editor's padding (see [`composer_pad`]) keeps the text clear of them.
/// While files are held over the window that would land here (`drop`), a hint covers it.
pub(crate) fn composer_box<'a>(
    attach: El<'a>,
    editor: El<'a>,
    emoji: El<'a>,
    send: El<'a>,
    drop: bool,
) -> El<'a> {
    let buttons = container(
        row![attach, space::horizontal(), emoji, send]
            .spacing(4)
            .align_y(Alignment::Center),
    )
    .padding([4, 6])
    .width(Length::Fill)
    .height(Length::Fill)
    .align_y(Alignment::End);
    let hint = drop.then(|| {
        container(text("Drop to attach").size(14))
            .center(Length::Fill)
            .style(theme::drop_hint)
            .into()
    });
    iced::widget::stack![editor, buttons]
        .extend(hint)
        .width(Length::Fill)
        .into()
}

/// The rows of mention or command suggestions; `pick` makes the message of a row's button.
pub(crate) fn mention_list<'a>(
    app: &'a App,
    chat: &'a Chat,
    nav: &crate::state::Nav,
    pop: &'a crate::app::MentionPopup,
    pick: impl Fn(usize) -> Msg,
    max_width: f32,
) -> El<'a> {
    let mut list = Column::new().spacing(2);
    for (i, c) in pop.commands.iter().enumerate() {
        let bot = chat.user_name_in(nav, &c.bot);
        let line = row![
            text(format!("/{}", c.name)).size(13).font(BOLD),
            text(c.description.as_str())
                .size(11)
                .color(theme::t().text_muted),
            space::horizontal(),
            text(bot).size(11).color(theme::t().text_faint),
        ];
        list = list.push(
            button(line.spacing(8).align_y(Alignment::Center))
                .width(Length::Fill)
                .padding([4, 8])
                .on_press(pick(i))
                .style(theme::flat(i == pop.selected, 6.0)),
        );
    }
    for (i, p) in pop.emoji.iter().enumerate() {
        let name = format!(":{}:", p.label());
        let blocked = p.blocked();
        let face: El<'a> = match p {
            crate::expressions::Pick::Custom(e) | crate::expressions::Pick::Foreign(e, _) => {
                if blocked {
                    crate::view_expressions::dimmed(app, &e.id, &name, 22.0)
                } else {
                    crate::view_expressions::picture(app, &e.id, &name, 22.0)
                }
            }
            crate::expressions::Pick::Unicode(g, _) => {
                container(text((*g).to_owned()).font(EMOJI).size(18))
                    .center_x(22.0)
                    .into()
            }
        };
        let mut line = row![face, text(name).size(13)]
            .spacing(8)
            .align_y(Alignment::Center);
        // Where another community's is from, or why it cannot be picked.
        if let crate::expressions::Pick::Foreign(_, from) = p {
            let hint = if blocked {
                crate::view_expressions::CANT_SEND.to_owned()
            } else {
                from.name.clone()
            };
            line = line.push(text(hint).size(11).color(theme::t().text_faint));
        }
        list = list.push(
            button(line)
                .width(Length::Fill)
                .padding([4, 8])
                .on_press_maybe((!blocked).then(|| pick(i)))
                .style(theme::flat(i == pop.selected, 6.0)),
        );
    }
    for (i, c) in pop.candidates.iter().enumerate() {
        let line = match &c.kind {
            MentionKind::User(id) => row![
                face_in(app, chat, nav, id, &c.name, 22.0, None),
                text(c.name.as_str()).size(13),
                text(id.0.as_str()).size(11).color(theme::t().text_faint),
            ],
            MentionKind::Role(_) => {
                let (fg, _) = theme::role_mention(c.color, theme::t().text_link);
                row![
                    container(space::horizontal())
                        .width(14)
                        .height(14)
                        .style(theme::bg(
                            c.color.map_or(theme::t().text_faint, |[r, g, b]| {
                                Color::from_rgb8(r, g, b)
                            })
                        )),
                    text(c.name.as_str()).size(13).color(fg),
                    text("Role").size(11).color(theme::t().text_faint),
                ]
            }
            MentionKind::Channel(id) => {
                let (voice, category) = chat.channel_hint(nav, id);
                let mut line = if voice {
                    row![
                        icons::icon(icons::SPEAKER, 14.0, theme::t().text_faint),
                        text(c.name.as_str()).size(13),
                    ]
                } else {
                    row![text(format!("#{}", c.name)).size(13)]
                };
                if let Some(category) = category {
                    line = line.push(text(category).size(11).color(theme::t().text_faint));
                }
                line
            }
            MentionKind::Everyone => row![
                text("@everyone").size(13),
                text("Notify everyone here")
                    .size(11)
                    .color(theme::t().text_faint),
            ],
        };
        list = list.push(
            button(line.spacing(8).align_y(Alignment::Center))
                .width(Length::Fill)
                .padding([4, 8])
                .on_press(pick(i))
                .style(theme::flat(i == pop.selected, 6.0)),
        );
    }
    container(list)
        .padding(4)
        .width(
            if pop.commands.is_empty() {
                320.0_f32
            } else {
                460.0
            }
            .min(max_width),
        )
        .style(theme::card)
        .into()
}

/// The @mention suggestions, floating over the bottom of the timeline just above the composer.
/// They are a stack layer over the whole conversation column, not a child of the composer: the
/// composer is too short to hold them, and changing the column's children made the editor lose
/// its focus.
pub(super) fn mention_layer<'a>(app: &'a App, chat: &'a Chat) -> El<'a> {
    let suggestions: El<'a> = if let Some(pop) = &app.mention {
        mention_list(app, chat, &chat.nav, pop, Msg::MentionPick, f32::MAX)
    } else {
        space::vertical().height(0).into()
    };
    container(suggestions)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(Alignment::End)
        .padding(Padding {
            left: 16.0,
            bottom: 100.0,
            ..Padding::ZERO
        })
        .into()
}

/// The thread panel's editor: the channel composer's keys and look, with its own draft.
pub(crate) fn thread_editor<'a>(app: &'a App, placeholder: &'a str, accent: Color) -> El<'a> {
    use crate::threads::ThreadMsg as T;
    let popup_open = app.thread_ui.mention.as_ref().map(|p| p.selected);
    let blocked = (app.thread_ui.mention.as_ref()).is_some_and(|p| p.picks_selected().is_none());
    let empty = crate::compose_keys::is_empty(&app.thread_ui.draft);
    let selected = app
        .thread_ui
        .draft
        .selection()
        .is_some_and(|s| !s.is_empty());
    text_editor(&app.thread_ui.draft)
        .id("thread-composer")
        .placeholder(placeholder)
        .on_action(|a| T::Compose(a).into())
        .height(iced::Length::Shrink)
        .max_height(120)
        .padding(composer_pad(13.0))
        .size(13)
        .highlight_with::<EmojiHighlighter>((), |(), _| iced::advanced::text::highlighter::Format {
            color: None,
            font: Some(EMOJI),
        })
        .key_binding(move |kp| {
            crate::compose_keys::binding(
                kp,
                popup_open,
                &crate::compose_keys::Keys {
                    submit: T::Send.into(),
                    pick: |i| T::MentionPick(i).into(),
                    step: |d| T::MentionStep(d).into(),
                    format: |f| T::Format(f).into(),
                    cancel: T::Cancel.into(),
                    paste: PasteMsg::Ask(DropTarget::Thread).into(),
                    edit_last: T::EditLast.into(),
                    empty,
                    selected,
                    blocked,
                },
            )
        })
        .style(theme::editor(accent))
        .into()
}
