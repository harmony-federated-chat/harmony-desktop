// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Dialogs of direct messages: requests, privacy and personal invite links.

use iced::Length;
use iced::widget::{button, column, container, row, space, text};

use crate::app::{App, Dialog, Msg};
use crate::state::Chat;
use crate::theme::{self};

use super::*;

pub(super) fn dialog<'a>(app: &'a App, chat: &'a Chat, d: &'a Dialog) -> El<'a> {
    let accent = theme::accent(app.accent);
    match d {
        Dialog::DmRequests => {
            let mut col = column![
                text("Message requests").size(20).font(SERIF),
                muted(
                    "People who are not in your messages yet. They are not told whether you read \
                     this, and nothing from them is loaded until you accept."
                ),
            ]
            .spacing(10);
            if app.dm_requests.is_empty() {
                col = col.push(muted("No requests."));
            }
            for r in app.dm_requests.iter().rev() {
                let who = column![
                    text(r.from.name.as_str()).size(14).font(BOLD),
                    muted(format!(
                        "{}{}",
                        r.from.handle,
                        if r.group {
                            " - adds you to a group"
                        } else {
                            ""
                        }
                    )),
                ]
                .spacing(1);
                let body: El<'_> = match &r.text {
                    Some(t) => column![
                        text(t.as_str()).size(14),
                        text("Unverified until you accept")
                            .size(11)
                            .color(theme::t().text_faint),
                    ]
                    .spacing(2)
                    .into(),
                    None => muted("wants to message you").into(),
                };
                let server = r.server.as_ref().map(|s| {
                    muted(format!(
                        "The conversation is on {s}. Your app connects there when you accept."
                    ))
                    .size(12)
                });
                let id = r.id.clone();
                let actions = row![
                    button(text("Accept").size(13))
                        .padding([4, 12])
                        .on_press(Msg::RequestAccept(id.clone()))
                        .style(theme::primary(accent)),
                    button(text(if r.ignored { "Stop ignoring" } else { "Ignore" }).size(13))
                        .padding([4, 12])
                        .on_press(Msg::RequestIgnore(id.clone(), !r.ignored))
                        .style(theme::secondary),
                    button(text("Block").size(13))
                        .padding([4, 12])
                        .on_press(Msg::RequestBlock(id.clone(), false))
                        .style(theme::danger),
                    button(text("Block and report").size(13))
                        .padding([4, 12])
                        .on_press(Msg::RequestBlock(id, true))
                        .style(theme::danger),
                ]
                .spacing(8);
                col = col.push(
                    container(column![who, body].push(server).push(actions).spacing(6))
                        .padding(10)
                        .width(Length::Fill)
                        .style(theme::chip),
                );
            }
            modal(
                col.push(
                    row![
                        space::horizontal(),
                        button(text("Done"))
                            .padding([8, 18])
                            .on_press(Msg::CloseDialog)
                            .style(theme::primary(accent)),
                    ]
                    .spacing(8),
                )
                .into(),
            )
        }
        Dialog::DmPrivacy(privacy, error) => {
            let mut col = column![
                text("Who can message me").size(20).font(SERIF),
                muted("Everyone else sends a request first. You decide whether to accept it."),
            ]
            .spacing(10);
            match privacy {
                None => col = col.push(muted("Loading...")),
                Some(p) => {
                    for (value, label) in [
                        ("nobody", "Only people I accepted"),
                        ("community", "People who share a community with me"),
                        ("anyone", "Anyone"),
                    ] {
                        let on = p.dm_from == value;
                        col = col.push(
                            button(
                                text(format!("{} {label}", if on { "(x)" } else { "( )" }))
                                    .size(14),
                            )
                            .width(Length::Fill)
                            .padding([6, 10])
                            .on_press(Msg::SetDmFrom(value.to_owned()))
                            .style(theme::flat(on, 6.0)),
                        );
                    }
                    {
                        col = col.push(section_title("Communities"));
                        for c in &chat.communities {
                            let set = p
                                .communities
                                .iter()
                                .find(|(id, _)| *id == c.id)
                                .map(|(_, a)| *a);
                            let allowed = set.unwrap_or(p.dm_from == "community");
                            col = col.push(
                                button(
                                    text(format!(
                                        "{} Members of {} may message me",
                                        if allowed { "[x]" } else { "[ ]" },
                                        c.name
                                    ))
                                    .size(13),
                                )
                                .width(Length::Fill)
                                .padding([4, 10])
                                .on_press(Msg::SetCommunityDms(c.id.clone(), Some(!allowed)))
                                .style(theme::flat(false, 6.0)),
                            );
                        }
                    }
                }
            }
            let blocked = chat.blocked_people();
            col = col.push(section_title("Blocked people"));
            if blocked.is_empty() {
                col = col.push(muted("You have not blocked anybody."));
            }
            for user in blocked {
                let name = chat
                    .user(user)
                    .map_or_else(|| user.0.clone(), |u| u.name.clone());
                col = col.push(
                    row![
                        row![text(name).size(14), muted(user.0.clone()).size(12)]
                            .spacing(6)
                            .width(Length::Fill),
                        button(text("Unblock").size(13))
                            .padding([4, 12])
                            .on_press(crate::wayout::BlockMsg::Unblock(user.clone()).into())
                            .style(theme::secondary),
                    ]
                    .spacing(8),
                );
            }
            if let Some(e) = error {
                col = col.push(text(e.as_str()).size(13).color(theme::t().danger));
            }
            modal(
                col.push(
                    row![
                        space::horizontal(),
                        button(text("Done"))
                            .padding([8, 18])
                            .on_press(Msg::CloseDialog)
                            .style(theme::primary(accent)),
                    ]
                    .spacing(8),
                )
                .into(),
            )
        }
        Dialog::DmInvites(links, error) => {
            let mut col = column![
                text("Invite to DM").size(20).font(SERIF),
                muted("Share a personal link. Whoever opens it can start a chat with you."),
            ]
            .spacing(10);
            match links {
                None => col = col.push(muted("Loading...")),
                Some(list) if list.is_empty() => {
                    col = col.push(muted("You have no links yet."));
                }
                Some(list) => {
                    for x in list {
                        let used = x.max_uses.map_or_else(
                            || format!("{} used", x.uses),
                            |m| format!("{} of {m} used", x.uses),
                        );
                        col = col.push(
                            container(
                                column![
                                    text(x.link.as_str()).size(13).font(SEMI),
                                    muted(used),
                                    row![
                                        space::horizontal(),
                                        button(text("Copy").size(13))
                                            .padding([4, 12])
                                            .on_press(Msg::CopyText(x.link.clone()))
                                            .style(theme::secondary),
                                        button(text("Revoke").size(13))
                                            .padding([4, 12])
                                            .on_press(Msg::DmInviteRevoke(x.code.clone()))
                                            .style(theme::danger),
                                    ]
                                    .spacing(8),
                                ]
                                .spacing(4),
                            )
                            .padding(10)
                            .width(Length::Fill)
                            .style(theme::chip),
                        );
                    }
                }
            }
            if let Some(e) = error {
                col = col.push(text(e.as_str()).size(13).color(theme::t().danger));
            }
            modal(
                col.push(
                    row![
                        space::horizontal(),
                        button(text("New link"))
                            .padding([8, 18])
                            .on_press(Msg::DmInviteNew)
                            .style(theme::secondary),
                        button(text("Done"))
                            .padding([8, 18])
                            .on_press(Msg::CloseDialog)
                            .style(theme::primary(accent)),
                    ]
                    .spacing(8),
                )
                .into(),
            )
        }
        _ => unreachable!("routed by view::dialog::dialog"),
    }
}
