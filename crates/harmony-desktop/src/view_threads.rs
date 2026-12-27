// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The widgets of threads, forum posts and announcement channels: the "Threads" button, the
//! link under a message, the panel with the list or the open thread, and the forum's list of
//! posts. State and messages are in [`crate::threads`].

use iced::widget::{
    Column, Row, button, column, container, mouse_area, row, rule, scrollable, space, stack, text,
    text_input,
};
use iced::{Alignment, Length, Padding};

use crate::app::{App, Dialog, Form, Msg};
use crate::backend::{ChannelId, Message, ThreadInfo};
use crate::icons::{self, Look, Size, icon_button};
use crate::lanes::Lane;
use crate::state::{Chat, format_ago};
use crate::theme;
use crate::threads::ThreadMsg as T;
use crate::view::{BOLD, El, SERIF, muted};

fn msg(m: T) -> Msg {
    m.into()
}

fn replies(n: u64) -> String {
    match n {
        0 => "No replies yet".to_owned(),
        1 => "1 reply".to_owned(),
        n => format!("{n} replies"),
    }
}

/// The reply count of a thread: forum posts start with their first message, which is no reply.
fn reply_count(t: &ThreadInfo) -> u64 {
    if t.origin.is_none() {
        t.message_count.saturating_sub(1)
    } else {
        t.message_count
    }
}

pub fn dot<'a>() -> El<'a> {
    container(space::horizontal())
        .width(8)
        .height(8)
        .style(|_| container::Style {
            background: Some(theme::t().danger.into()),
            border: iced::Border {
                radius: 4.0.into(),
                ..iced::Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

/// The link under a message that has a thread.
pub fn thread_link<'a>(chat: &Chat, m: &Message) -> Option<El<'a>> {
    let t = chat.threads.of_message(&m.channel, &m.id)?;
    let mut r = row![
        icons::icon(icons::THREAD, 13.0, theme::t().text_muted),
        text(t.name.clone())
            .size(12)
            .font(BOLD)
            .color(theme::t().text),
        muted(format!("\u{b7} {}", replies(reply_count(t)))),
    ]
    .spacing(6)
    .align_y(Alignment::Center);
    if t.is_unread() {
        r = r.push(dot());
    }
    Some(
        button(r)
            .padding([2, 6])
            .on_press(msg(T::Open(m.channel.clone(), t.id.clone())))
            .style(theme::flat(false, 6.0))
            .into(),
    )
}

/// Whether the account may start a thread on this message.
pub fn can_start(chat: &Chat, m: &Message) -> bool {
    m.delivery == crate::backend::Delivery::Sent
        && m.thread.is_none()
        && chat.can_create_threads(&m.channel)
        && chat.threads.of_message(&m.channel, &m.id).is_none()
}

/// The panel beside the conversation: the open thread, or the list of the channel's threads.
pub fn panel<'a>(app: &'a App, chat: &'a Chat, channel: &'a ChannelId) -> El<'a> {
    if chat.threads.open.is_some() {
        thread_panel(app, chat)
    } else {
        list_panel(app, chat, channel)
    }
}

fn thread_entry<'a>(chat: &Chat, t: &ThreadInfo, now: i64) -> El<'a> {
    let archived = t.is_archived(now);
    let mut top = row![text(t.name.clone()).size(13).font(BOLD).width(Length::Fill)]
        .spacing(6)
        .align_y(Alignment::Center);
    if t.is_unread() {
        top = top.push(dot());
    }
    let mut note = format!(
        "{} \u{b7} {} \u{b7} {}",
        chat.user_name_in(&chat.nav_of(&t.channel), &t.owner),
        replies(reply_count(t)),
        format_ago(now, t.last_activity)
    );
    if archived {
        note.push_str(" \u{b7} archived");
    }
    if t.locked {
        note.push_str(" \u{b7} locked");
    }
    button(column![top, muted(note)].spacing(2))
        .padding([6, 8])
        .width(Length::Fill)
        .on_press(msg(T::Open(t.channel.clone(), t.id.clone())))
        .style(theme::flat(false, 6.0))
        .into()
}

fn list_panel<'a>(app: &'a App, chat: &'a Chat, channel: &'a ChannelId) -> El<'a> {
    let mut list = Column::new().spacing(2);
    let active = chat.threads.active(channel, app.now);
    if active.is_empty() {
        list = list.push(muted("No active threads. Start one from a message's menu."));
    }
    for t in active {
        list = list.push(thread_entry(chat, t, app.now));
    }
    if app.thread_ui.show_archived {
        list = list.push(rule::horizontal(1));
        let archived = chat.threads.archived(channel, app.now);
        if archived.is_empty() {
            list = list.push(muted("No archived threads."));
        }
        for t in archived {
            list = list.push(thread_entry(chat, t, app.now));
        }
    }
    if let Some(more) = load_more(chat, channel) {
        list = list.push(more);
    }
    let archived = button(
        text(if app.thread_ui.show_archived {
            "Hide archived"
        } else {
            "Show archived"
        })
        .size(11),
    )
    .padding([3, 8])
    .on_press(msg(T::ToggleArchived))
    .style(theme::flat(app.thread_ui.show_archived, 6.0));
    crate::view_lanes::frame(
        Lane::Threads,
        crate::view_lanes::title("Threads"),
        Some(archived.into()),
        scrollable(list).height(Length::Fill).into(),
    )
}

fn thread_panel<'a>(app: &'a App, chat: &'a Chat) -> El<'a> {
    let Some(open) = &chat.threads.open else {
        return space::horizontal().into();
    };
    let info = chat.threads.open_info();
    let manage = chat.can_manage_threads(&open.channel);
    let owner = info.is_some_and(|t| t.owner == chat.me.id);
    let locked = info.is_some_and(|t| t.locked);
    let archived = info.is_some_and(|t| t.is_archived(app.now));
    let title = info.map_or("Thread", |t| t.name.as_str());
    let small = |label: &'static str, m: T, danger: bool| -> El<'a> {
        let t = text(label).size(11);
        button(if danger {
            t.color(theme::t().danger)
        } else {
            t
        })
        .padding([2, 8])
        .on_press(msg(m))
        .style(theme::flat(false, 6.0))
        .into()
    };
    let mut tools = row![].spacing(4).align_y(Alignment::Center);
    let may_edit = crate::threads::can_edit_thread(
        &info.map_or_else(|| chat.me.id.clone(), |t| t.owner.clone()),
        &chat.me.id,
        manage,
    ) && info.is_some();
    if may_edit {
        tools = tools.push(small("Rename", T::RenameStart, false));
    }
    if manage || owner {
        tools = tools.push(small(
            if archived { "Unarchive" } else { "Archive" },
            T::Archive(!archived),
            false,
        ));
    }
    if manage {
        tools = tools.push(small(
            if locked { "Unlock" } else { "Lock" },
            T::Lock(!locked),
            false,
        ));
    }
    if manage || owner {
        tools = tools.push(small("Delete", T::Delete, true));
    }
    let accent = theme::accent(app.accent);
    let forum = chat.kind_of(&open.channel) == crate::backend::ChannelKind::Forum;
    // The breadcrumb: the parent channel (a link back to it), then the thread.
    let (glyph, name) = chat
        .channel(&open.channel)
        .map_or(("#", String::new()), |c| (c.kind.glyph(), c.name.clone()));
    let crumbs: El<'a> = row![
        button(
            text(format!("{glyph} {name}"))
                .size(13)
                .color(theme::t().text_muted)
        )
        .padding([2, 4])
        .on_press(Msg::Lane(crate::app::LaneMsg::Crumb))
        .style(theme::flat(false, 4.0)),
        icons::icon(icons::RIGHT, 12.0, theme::t().text_muted),
        text(title).size(14).font(BOLD),
    ]
    .spacing(4)
    .align_y(Alignment::Center)
    .into();
    let rename: Option<El<'a>> = app.thread_ui.rename.as_ref().map(|typed| {
        row![
            text_input("Thread name", typed)
                .on_input(|s| msg(T::RenameDraft(s)))
                .on_submit(msg(T::RenameSave))
                .padding(6)
                .size(14),
            button(text("Save").size(11))
                .padding([2, 8])
                .on_press(msg(T::RenameSave))
                .style(theme::primary(accent)),
            button(text("Cancel").size(11))
                .padding([2, 8])
                .on_press(msg(T::RenameCancel))
                .style(theme::flat(false, 6.0)),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .into()
    });
    // A forum's posts are listed in the main area, whose Back is the breadcrumb.
    let back: Option<El<'a>> = (!forum).then(|| {
        button(
            row![
                icons::icon(icons::LEFT, 12.0, theme::t().text_muted),
                text("All threads").size(12)
            ]
            .spacing(4)
            .align_y(Alignment::Center),
        )
        .padding([2, 6])
        .on_press(msg(T::ShowList))
        .style(theme::flat(false, 6.0))
        .into()
    });

    let mut msgs = Column::new().spacing(10).padding(Padding {
        right: 8.0,
        ..Padding::ZERO
    });
    if !open.loaded {
        msgs = msgs.push(muted("Loading..."));
    } else if open.messages.is_empty() {
        msgs = msgs.push(muted("No messages yet."));
    }
    let readers = chat.thread_readers_under();
    for (i, m) in open.messages.iter().enumerate() {
        // Hidden messages of blocked people in a row are one line, shown with the first.
        if chat.hides(m) {
            if i == 0 || !chat.hides(&open.messages[i - 1]) {
                let n = (open.messages[i..].iter())
                    .take_while(|m| chat.hides(m))
                    .count();
                msgs = msgs.push(crate::view::timeline::hidden_line(&open.messages[i..i + n]));
            }
            continue;
        }
        let nav = chat.nav_of(&m.channel);
        let ctx = crate::mdview::Ctx {
            chat,
            nav: nav.clone(),
            images: &app.images,
            message: &m.id,
            pictures: &m.emoji_pictures,
            mine: matches!(m.delivery, crate::backend::Delivery::Sending),
            revealed: &app.revealed,
            size: 14.0,
            color: theme::t().text,
            accent,
        };
        let editing = app
            .thread_ui
            .edit
            .as_ref()
            .filter(|(id, _)| id == &m.id)
            .map(|(_, t)| t);
        let content: El<'a> = if let Some(draft) = editing {
            column![
                text_input("Edit message", draft)
                    .id("thread-edit")
                    .on_input(|s| msg(T::EditDraft(s)))
                    .on_submit(msg(T::EditSave))
                    .padding(6)
                    .size(13),
                row![
                    button(text("Save").size(11))
                        .padding([2, 8])
                        .on_press(msg(T::EditSave))
                        .style(theme::primary(accent)),
                    button(text("Cancel").size(11))
                        .padding([2, 8])
                        .on_press(msg(T::EditCancel))
                        .style(theme::flat(false, 6.0)),
                    muted("Escape to cancel").size(11),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            ]
            .spacing(4)
            .into()
        } else {
            crate::mdview::render(&ctx, &m.content)
        };
        // Name and picture open the profile card (right-click: the user menu), as in the main chat.
        let mut name_line = row![
            crate::view::timeline::author_menu(
                m,
                button(text(chat.user_name_in(&nav, &m.author)).size(12).font(BOLD))
                    .padding(0)
                    .on_press(Msg::OpenProfileIn(m.author.clone(), m.channel.clone()))
                    .style(theme::flat(false, 0.0)),
            ),
            muted(format_ago(app.now, m.timestamp)).size(11),
        ]
        .spacing(6);
        if m.edited {
            name_line = name_line.push(muted("(edited)").size(11));
        }
        let mut body = column![name_line, content].spacing(2);
        if let Some(files) = crate::view::message_files(app, &m.attachments, accent) {
            body = body.push(files);
        }
        if !m.reactions.is_empty() {
            body = body.push(crate::view::timeline::reactions_row(app, chat, m, accent));
        }
        if let Some(readers) = readers.get(&m.id) {
            body = body.push(crate::view_receipts::row_under(app, chat, m, readers));
        }
        let face = crate::view::timeline::author_menu(
            m,
            button(crate::view::face_in(
                app,
                chat,
                &nav,
                &m.author,
                &chat.user_name_in(&nav, &m.author),
                28.0,
                None,
            ))
            .padding(0)
            .on_press(Msg::OpenProfileIn(m.author.clone(), m.channel.clone()))
            .style(theme::flat(false, 14.0)),
        );
        let body = row![face, body.width(Length::Fill)].spacing(8);
        let hovered = app.message_marked(&m.id, None);
        let jumped = open
            .highlight
            .as_ref()
            .is_some_and(|(id, until)| id == &m.id && app.now < *until);
        let mut base = container(body)
            .width(Length::Fill)
            .padding(2)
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
        if hovered && editing.is_none() && m.delivery == crate::backend::Delivery::Sent {
            layered = layered.push(
                container(crate::view::timeline::toolbar(
                    app,
                    chat,
                    m,
                    None,
                    Some(Lane::Threads),
                ))
                .width(Length::Fill)
                .align_x(Alignment::End),
            );
        }
        let row = mouse_area(layered)
            .on_enter(Msg::Hover(Some(m.id.clone())))
            .on_exit(Msg::Unhover(m.id.clone()));
        msgs = msgs.push(crate::view_expressions::watched(m, true, row.into()));
    }
    let composer: El<'a> = if locked && !manage {
        muted("This thread is locked.").into()
    } else if !chat.can_send_in_threads(&open.channel) {
        muted("You can't write in threads here.").into()
    } else {
        let attach = icon_button(
            icons::CLIP,
            "Attach a file",
            Some(msg(T::Pick)),
            Look::Plain,
            Size::Normal,
            iced::widget::tooltip::Position::Top,
        );
        let bar = crate::view::composer_box(
            attach,
            crate::view::thread_editor(
                app,
                if archived {
                    "Reply to unarchive"
                } else {
                    "Message the thread"
                },
                accent,
            ),
            crate::view_expressions::composer_button(app, crate::expressions::PickTarget::Thread),
            crate::view_lanes::send_button(accent, "Send", Some(msg(T::Send)), 16.0),
            app.drops.target == Some(crate::app::DropTarget::Thread),
        );
        let ui = &app.thread_ui;
        if ui.attachments.is_empty() && ui.uploading == 0 {
            bar
        } else {
            let mut chips = Row::new().spacing(6);
            for (i, a) in ui.attachments.iter().enumerate() {
                chips = chips.push(
                    container(
                        row![
                            text(a.name.as_str()).size(12),
                            muted(crate::view::human_size(a.size)).size(11),
                            icon_button(
                                icons::CLOSE,
                                format!("Remove {}", a.name),
                                Some(msg(T::RemoveFile(i))),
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
            if ui.uploading > 0 {
                chips = chips.push(muted("Uploading..."));
            }
            column![chips.wrap(), bar].spacing(6).into()
        }
    };
    // The suggestions float over the bottom of the panel, a fixed layer, so that showing them
    // does not rebuild the editor and drop its focus.
    let suggestions: El<'a> = match &app.thread_ui.mention {
        Some(pop) => container(crate::view::mention_list(
            app,
            chat,
            &chat
                .threads
                .open_info()
                .map_or_else(|| chat.nav.clone(), |t| chat.nav_of(&t.channel)),
            pop,
            |i| msg(T::MentionPick(i)),
            f32::MAX,
        ))
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(Alignment::End)
        .padding(Padding {
            bottom: 64.0,
            ..Padding::ZERO
        })
        .into(),
        None => space::vertical().height(0).into(),
    };
    let panel = stack![
        crate::view_lanes::frame(Lane::Threads, crumbs, None, {
            let mut col = Column::new().spacing(10);
            if let Some(b) = back {
                col = col.push(b);
            }
            if let Some(r) = rename {
                col = col.push(r);
            }
            col.push(tools)
                .push(crate::select::area::area(
                    &app.marking,
                    "thread",
                    true,
                    |id| chat.threads.message(id).map(|m| chat.author_name(m)),
                    scrollable(msgs)
                        .id(crate::search::THREAD_TIMELINE)
                        .anchor_bottom()
                        .height(Length::Fill),
                ))
                .push(composer)
                .into()
        },),
        suggestions
    ];
    mouse_area(container(panel).id(crate::threads::PANEL))
        .on_enter(msg(T::Hover(true)))
        .on_exit(msg(T::Hover(false)))
        .into()
}

/// "Load more" at the end of a list, while the host has older threads.
fn load_more<'a>(chat: &Chat, channel: &ChannelId) -> Option<El<'a>> {
    chat.threads.next_cursor(channel)?;
    Some(
        button(text("Load more").size(12))
            .padding([4, 10])
            .on_press(msg(T::More(channel.clone())))
            .style(theme::flat(false, 6.0))
            .into(),
    )
}

/// The main area of a forum channel: its posts, newest activity first.
pub fn forum<'a>(app: &'a App, chat: &'a Chat, channel: &'a ChannelId) -> El<'a> {
    let posts = chat.threads.of(channel);
    let mut list = Column::new().spacing(8).padding([8, 16]);
    if posts.is_empty() {
        list = list.push(muted("No posts yet."));
    }
    for t in posts {
        list = list.push(post_card(app, chat, t));
    }
    if let Some(more) = load_more(chat, channel) {
        list = list.push(more);
    }
    let mut head =
        row![muted(format!("{} posts", chat.threads.of(channel).len()))].align_y(Alignment::Center);
    head = head.push(space::horizontal());
    if chat.can_create_threads(channel) {
        head = head.push(
            button(text("New post").size(13))
                .padding([6, 14])
                .on_press(Msg::OpenDialog(Dialog::NewPost(
                    channel.clone(),
                    Form::default(),
                )))
                .style(theme::primary(theme::accent(app.accent))),
        );
    }
    column![
        container(head).padding([8, 16]),
        scrollable(list).height(Length::Fill)
    ]
    .width(Length::Fill)
    .into()
}

fn post_card<'a>(app: &'a App, chat: &'a Chat, t: &ThreadInfo) -> El<'a> {
    let archived = t.is_archived(app.now);
    let mut top = row![
        text(t.name.clone())
            .size(15)
            .font(SERIF)
            .width(Length::Fill)
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    if t.is_unread() {
        top = top.push(dot());
    }
    let mut note = format!(
        "{} \u{b7} {} \u{b7} active {}",
        chat.user_name_in(&chat.nav_of(&t.channel), &t.owner),
        replies(reply_count(t)),
        format_ago(app.now, t.last_activity)
    );
    if archived {
        note.push_str(" \u{b7} archived");
    }
    if t.locked {
        note.push_str(" \u{b7} locked");
    }
    button(column![top, muted(note)].spacing(3))
        .padding([10, 12])
        .width(Length::Fill)
        .on_press(msg(T::Open(t.channel.clone(), t.id.clone())))
        .style(theme::secondary)
        .into()
}

/// The note that replaces the composer where the account cannot write.
pub fn composer_note<'a>() -> El<'a> {
    container(
        text("Only members with permission to post announcements can write here. You can still react and discuss in threads.")
        .size(13)
        .color(theme::t().text_muted),
    )
    .padding([14, 16])
    .width(Length::Fill)
    .into()
}
