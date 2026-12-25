// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Dialogs of communities: create, join, channels, invites, settings, reports and confirmations.

use crate::account::AccountMsg;
use iced::widget::{Column, button, center, column, container, row, space, text, text_input};
use iced::{Element, Font, Length};

use crate::app::{App, Dialog, Form, Msg};
use crate::state::Chat;
use crate::theme::{self};

use super::*;

pub(super) fn dialog<'a>(app: &'a App, chat: &'a Chat, d: &'a Dialog) -> El<'a> {
    let accent = theme::accent(app.accent);
    let input = dialog_input(accent);
    let buttons = dialog_buttons(accent);
    let err = dialog_err;
    match d {
        Dialog::Add => {
            // On a server where only administrators create communities, say so up front: the
            // person can still create one on another server, or join with an invite.
            let closed = app
                .account
                .home_creation
                .as_ref()
                .filter(|c| !c.allowed)
                .map(|c| muted(c.note.clone()));
            modal(
                column![
                    text("Add a community").size(20).font(SERIF),
                    muted(
                        "Communities are shared spaces with channels for your friends, team or club."
                    ),
                    button(center(text("Create my own").font(SEMI)))
                        .width(Length::Fill)
                        .height(42)
                        .on_press(Msg::OpenDialog(Dialog::Create(Form::default())))
                        .style(theme::primary(accent)),
                ]
                .extend(closed.map(Element::from))
                .push(
                    button(center(text("Join with an invite").font(SEMI)))
                        .width(Length::Fill)
                        .height(42)
                        .on_press(Msg::OpenDialog(Dialog::Join(Form::default())))
                        .style(theme::secondary),
                )
                .spacing(14)
                .into(),
            )
        }
        Dialog::Create(f) => {
            let a = &app.account;
            let host = f.b.trim().to_lowercase();
            // What the chosen place says about creating a community there.
            let verdict: Option<(bool, String)> = if f.other {
                a.create_check
                    .as_ref()
                    .filter(|(h, _)| *h == host)
                    .map(|(_, c)| (c.allowed, c.note.clone()))
            } else {
                a.home_creation
                    .as_ref()
                    .map(|c| (c.allowed, c.note.clone()))
            };
            let blocked = verdict.as_ref().is_some_and(|(ok, _)| !ok);
            let home_closed = !f.other && blocked;
            let choose = |label: &'a str, other: bool| {
                button(text(label).size(13).font(if f.other == other {
                    SEMI
                } else {
                    Font::DEFAULT
                }))
                .padding([6, 12])
                .on_press(AccountMsg::CreateWhere(other).into())
                .style(move |t, st| {
                    if f.other == other {
                        theme::primary(accent)(t, st)
                    } else {
                        theme::secondary(t, st)
                    }
                })
            };
            let mut col = column![
                text("Create a community").size(20).font(SERIF),
                muted("Where should this community live?"),
                row![
                    choose("On my server", false),
                    choose("Another server", true)
                ]
                .spacing(8),
            ]
            .spacing(14);
            if f.other {
                col = col
                    .push(
                        row![
                            text_input("Domain, for example example.org", &f.b)
                                .on_input(|v| Msg::DialogInput(1, v))
                                .on_submit(AccountMsg::CheckCreation.into())
                                .padding(8)
                                .style(theme::input(accent)),
                            button(text("Check").size(13))
                                .padding([8, 12])
                                .on_press(AccountMsg::CheckCreation.into())
                                .style(theme::secondary),
                        ]
                        .spacing(8),
                    )
                    .push(muted(
                        "The server must agree to host communities for people of your server.",
                    ));
            }
            match &verdict {
                Some((false, note)) => {
                    col = col.push(text(note.clone()).size(13).color(theme::t().danger));
                    if home_closed {
                        col = col.push(muted("You can still create it on another server."));
                    }
                }
                Some((true, _)) if f.other => {
                    col = col.push(
                        text("This server accepts it.")
                            .size(13)
                            .color(theme::t().success),
                    );
                }
                _ => {}
            }
            // Always shown: who hosts the community controls who can join it (decision 19).
            col = col.push(
                container(text(crate::account::create_notice(a, f)).size(13))
                    .padding(12)
                    .width(Length::Fill)
                    .style(theme::chip),
            );
            if !blocked && (!f.other || !host.is_empty()) {
                col = col.push(input("Community name", &f.a, 0, true));
            }
            let can_submit = !blocked && !f.busy && (!f.other || !host.is_empty());
            let mut ok = button(text(if f.busy { "Working..." } else { "Create" }).font(SEMI))
                .padding([8, 18])
                .style(theme::primary(accent));
            if can_submit {
                ok = ok.on_press(Msg::DialogSubmit);
            }
            col = col.extend(err(f).map(Element::from)).push(
                row![
                    space::horizontal(),
                    button(text("Cancel"))
                        .padding([8, 14])
                        .on_press(Msg::CloseDialog)
                        .style(theme::flat(false, 8.0)),
                    ok
                ]
                .spacing(8),
            );
            modal(col.into())
        }
        Dialog::FolderName(_, f) => modal(
            column![
                text("Folder name").size(20).font(SERIF),
                muted("Leave it empty for no name."),
                input("Name", &f.a, 0, true)
            ]
            .extend(err(f).map(Element::from))
            .push(buttons("Save", f.busy))
            .spacing(14)
            .into(),
        ),
        Dialog::Join(f) => modal(
            column![
                text("Join a community").size(20).font(SERIF),
                muted("Paste an invite link or code, from a community or a person."),
                input("Invite code", &f.a, 0, true)
            ]
            .extend(err(f).map(Element::from))
            .push(buttons("Join", f.busy))
            .spacing(14)
            .into(),
        ),
        Dialog::NewChannel(g, f) => {
            let name = chat.detail(g).map_or("", |d| d.community.name.as_str());
            modal(
                column![
                    text("New channel").size(20).font(SERIF),
                    muted(format!("In {name}")),
                    row![
                        kind_button("Text", 0, f.kind),
                        kind_button("Announcement", 1, f.kind),
                        kind_button("Forum", 2, f.kind),
                        kind_button("Voice", 3, f.kind),
                    ]
                    .spacing(6),
                    input("channel-name", &f.a, 0, true),
                    input("Topic (optional)", &f.b, 1, false),
                ]
                .extend(err(f).map(Element::from))
                .push(buttons("Create", f.busy))
                .spacing(14)
                .into(),
            )
        }
        Dialog::NewCategory(g, f) => {
            let name = chat.detail(g).map_or("", |d| d.community.name.as_str());
            modal(
                column![
                    text("New category").size(20).font(SERIF),
                    muted(format!("In {name}")),
                    input("Category name", &f.a, 0, true),
                ]
                .extend(err(f).map(Element::from))
                .push(buttons("Create", f.busy))
                .spacing(14)
                .into(),
            )
        }
        Dialog::RenameChannel(_, _, f) => modal(
            column![
                text("Rename").size(20).font(SERIF),
                input("Name", &f.a, 0, true),
            ]
            .extend(err(f).map(Element::from))
            .push(buttons("Save", f.busy))
            .spacing(14)
            .into(),
        ),
        Dialog::DeleteChannel {
            title, body, form, ..
        } => modal(
            column![
                text(title.as_str()).size(20).font(SERIF),
                muted(body.as_str())
            ]
            .extend(err(form).map(Element::from))
            .push(buttons("Delete", form.busy))
            .spacing(14)
            .into(),
        ),
        Dialog::Invite(_, code) => modal(
            column![
                text("Invite people").size(20).font(SERIF),
                muted("Share this link. Whoever has it can join."),
                container(
                    text(code.as_deref().unwrap_or("Creating..."))
                        .size(if code.as_deref().is_some_and(|c| c.len() > 24) {
                            15
                        } else {
                            22
                        })
                        .font(BOLD)
                )
                .padding(14)
                .width(Length::Fill)
                .style(theme::chip),
                row![
                    space::horizontal(),
                    button(text("Copy"))
                        .padding([8, 18])
                        .on_press_maybe(code.clone().map(Msg::CopyText))
                        .style(theme::secondary),
                    button(text("Done"))
                        .padding([8, 18])
                        .on_press(Msg::CloseDialog)
                        .style(theme::primary(accent))
                ]
                .spacing(8),
            ]
            .spacing(14)
            .into(),
        ),
        Dialog::CommunityBanner(_, f) => modal(
            column![
                text("Community banner").size(20).font(SERIF),
                muted("A wide PNG, JPEG or WebP picture, up to 2 MB."),
            ]
            .extend(picture_chooser(f, "/path/to/banner.png", accent))
            .extend(err(f).map(Element::from))
            .push(buttons("Set banner", f.busy))
            .spacing(14)
            .into(),
        ),
        Dialog::CommunitySettings(g, f) => {
            let name = chat.detail(g).map_or("", |d| d.community.name.as_str());
            let manage = chat.detail(g).is_some_and(|d| d.perms.manage_community);
            let mut col = column![text("Community settings").size(20).font(SERIF)];
            if manage {
                col = col
                    .push(text("Name").font(BOLD))
                    .push(input("Community name", &f.b, 1, true))
                    .push(text("Description").font(BOLD))
                    .push(input("What is this community about?", &f.c, 2, false))
                    .push(text("Icon").font(BOLD))
                    .push(muted("PNG, JPEG or WebP, up to 2 MB."))
                    .extend(picture_chooser(f, "/path/to/icon.png", accent))
                    .extend(err(f).map(Element::from))
                    .push(buttons("Save", f.busy))
                    .push(
                        button(text("Change the banner...").size(13))
                            .padding([6, 12])
                            .on_press(Msg::OpenDialog(Dialog::CommunityBanner(
                                g.clone(),
                                Form::default(),
                            )))
                            .style(theme::secondary),
                    );
            } else {
                col = col.push(muted(format!(
                    "{name}. Only people who manage the community can change its icon and banner."
                )));
            }
            col = col.push(
                button(text("Show as a persona here...").size(13))
                    .padding([6, 12])
                    .on_press(Msg::AskPersona(crate::app::PersonaFor::Community(
                        g.clone(),
                    )))
                    .style(theme::secondary),
            );
            col = col.push(
                button(text("Leave community").size(13))
                    .padding([6, 12])
                    .on_press(Msg::OpenDialog(Dialog::Leave(g.clone(), Form::default())))
                    .style(theme::secondary),
            );
            if chat.detail(g).is_some_and(|d| d.perms.owner) {
                col = col
                    .push(text("Danger zone").font(BOLD).color(theme::t().danger))
                    .push(
                        button(text("Delete community...").size(13))
                            .padding([6, 12])
                            .on_press(Msg::OpenDialog(Dialog::DeleteCommunity(
                                g.clone(),
                                name.to_owned(),
                                Form::default(),
                            )))
                            .style(theme::danger),
                    );
            }
            if !manage {
                col = col.push(row![
                    space::horizontal(),
                    button(text("Close").size(13))
                        .padding([6, 12])
                        .on_press(Msg::CloseDialog)
                        .style(theme::secondary),
                ]);
            }
            modal(col.spacing(12).into())
        }
        Dialog::Block(user, f, nav) => {
            let (title, body) = crate::wayout::block_words(&chat.user_name_in(nav, user));
            let col = column![text(title).size(20).font(SERIF), muted(body)]
                .extend(err(f).map(Element::from))
                .push(buttons("Block", f.busy));
            modal(col.spacing(14).into())
        }
        Dialog::Leave(g, f) => {
            let detail = chat.detail(g);
            let name = detail.map_or("this community", |d| d.community.name.as_str());
            let owner = detail.is_some_and(|d| d.perms.owner);
            let (title, body, label) = crate::wayout::leave_words(name, owner);
            let mut col = column![text(title).size(20).font(SERIF), muted(body)]
                .extend(err(f).map(Element::from));
            col = col.push(match label {
                Some(label) => buttons(label, f.busy),
                None => row![
                    space::horizontal(),
                    button(text("Close"))
                        .padding([8, 14])
                        .on_press(Msg::CloseDialog)
                        .style(theme::secondary),
                ],
            });
            modal(col.spacing(14).into())
        }
        Dialog::DeleteCommunity(_, name, f) => {
            let matches = f.a == *name;
            let delete = button(text(if f.busy { "Working..." } else { "Delete" }).font(SEMI))
                .padding([8, 18])
                .style(theme::danger)
                .on_press_maybe((matches && !f.busy).then_some(Msg::DialogSubmit));
            modal(
                column![
                    text(format!("Delete {name}?")).size(20).font(SERIF),
                    muted(
                        "This can't be undone. All messages, channels and members of the \
                         community go with it."
                    ),
                    muted(format!("Type \"{name}\" to confirm.")),
                    input(name, &f.a, 0, true),
                ]
                .extend(err(f).map(Element::from))
                .push(
                    row![
                        space::horizontal(),
                        button(text("Cancel"))
                            .padding([8, 14])
                            .on_press(Msg::CloseDialog)
                            .style(theme::flat(false, 8.0)),
                        delete
                    ]
                    .spacing(8),
                )
                .spacing(14)
                .into(),
            )
        }
        Dialog::Report { reason, form, .. } => {
            let mut choices = Column::new().spacing(4);
            for (i, (_, label)) in crate::app::REPORT_REASONS.iter().enumerate() {
                choices = choices.push(
                    button(
                        row![
                            text(if i == *reason { "●" } else { "○" }).color(accent),
                            text(*label)
                        ]
                        .spacing(8),
                    )
                    .width(Length::Fill)
                    .padding([6, 10])
                    .on_press(Msg::ReportReason(i))
                    .style(theme::flat(i == *reason, 6.0)),
                );
            }
            modal(
                column![
                    text("Report this message").size(20).font(SERIF),
                    muted("The moderators of this community get the message, with proof of who wrote it."),
                    choices,
                    input("Add a comment (optional)", &form.b, 1, false),
                ]
                .extend(err(form).map(Element::from))
                .push(buttons("Send report", form.busy))
                .spacing(12)
                .into(),
            )
        }
        Dialog::Confirm(what, f) => {
            let (title, body, label) = match what {
                crate::app::Confirm::DeleteMessage(_) => (
                    "Delete message?",
                    "It is deleted for everyone. This can't be undone.",
                    "Delete",
                ),
                crate::app::Confirm::SignOutOthers => (
                    "Sign out all other devices?",
                    "Every other device loses access to your account. To make sure it is you, your browser opens and asks you to sign in again.",
                    "Continue in browser",
                ),
                crate::app::Confirm::SignOutPending => (
                    "Sign out now?",
                    "A device you signed out still has a key that counts, and this device is still trying to take it away. If you sign out now, that stops. You can wait a moment, or approve another device first: it looks for such keys too.",
                    "Sign out anyway",
                ),
                crate::app::Confirm::DeleteThread => (
                    "Delete this thread?",
                    "The thread and all its messages are deleted for everyone. This can't be undone.",
                    "Delete thread",
                ),
                crate::app::Confirm::StartFresh => (
                    "Start fresh?",
                    crate::approval::FRESH_WARNING,
                    "Start fresh",
                ),
                crate::app::Confirm::RemakeBackup => (
                    "Make a new backup?",
                    "The lost device may know the key of your backup. With it, or with your old recovery code, somebody could let a new device in. Harmony makes a new backup with a new key. Your old recovery code then only opens your older messages.",
                    "Make a new backup",
                ),
                crate::app::Confirm::DeleteBackup => (
                    "Delete the key backup?",
                    "Devices you add later will not get your old messages, and a recovery code stops working. Your browser opens and asks you to sign in again.",
                    "Continue in browser",
                ),
            };
            // The replaced backups go with it.
            let old = matches!(what, crate::app::Confirm::DeleteBackup)
                && (app.devices.backup.as_ref()).is_some_and(|b| !b.old.is_empty());
            modal(
                column![text(title).size(20).font(SERIF), muted(body)]
                    .extend(old.then(|| {
                        muted("Your older backups are deleted too, with any messages that are only in them.").into()
                    }))
                    .extend(
                        f.busy
                            .then(|| muted("Waiting for you in the browser...").into()),
                    )
                    .extend(err(f).map(Element::from))
                    .extend(
                        matches!(what, crate::app::Confirm::DeleteMessage(_)).then(|| {
                            muted("Tip: hold Shift while clicking Delete to skip this question.")
                                .size(12)
                                .into()
                        }),
                    )
                    .push(match what {
                        // "Later" puts it off; while it is waited for, it is cancelled.
                        crate::app::Confirm::RemakeBackup if !f.busy => {
                            named_buttons(accent, "Later")(label, false)
                        }
                        _ => buttons(label, f.busy),
                    })
                    .spacing(14)
                    .into(),
            )
        }
        _ => unreachable!("routed by view::dialog::dialog"),
    }
}

/// One of the kinds in the new-channel dialog.
fn kind_button<'a>(label: &'a str, kind: u8, chosen: u8) -> El<'a> {
    button(text(label).size(13))
        .padding([5, 12])
        .on_press(Msg::Thread(crate::threads::ThreadMsg::ChannelKind(kind)))
        .style(theme::flat(kind == chosen, 6.0))
        .into()
}
