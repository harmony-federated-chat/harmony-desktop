// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The widgets of the "Webhooks" tab of the moderation screen (harmony-chat §2.20.1). State and
//! messages are in [`crate::integrations`].

use iced::widget::{Column, button, column, container, row, space, text, text_input};
use iced::{Alignment, Length};

use crate::app::{App, Msg};
use crate::integrations::{HooksMsg as H, text_channels};
use crate::moderation::ModState;
use crate::state::Chat;
use crate::theme;
use crate::view::{BOLD, El, avatar, muted};

fn msg(m: H) -> Msg {
    m.into()
}

fn button_small<'a>(label: &'a str, m: Option<Msg>) -> iced::widget::Button<'a, Msg> {
    button(text(label).size(13))
        .padding([6, 12])
        .on_press_maybe(m)
        .style(theme::secondary)
}

pub fn tab<'a>(app: &'a App, chat: &'a Chat, m: &'a ModState) -> El<'a> {
    let t = &m.hooks;
    let accent = theme::accent(app.accent);
    let head = column![
        text("Webhooks").size(22).font(BOLD),
        muted(
            "A webhook lets another program post into a channel with a link. Messages posted \
             this way are not encrypted: the server and everyone who can see the channel can \
             read them."
        ),
    ]
    .spacing(6);

    let Some(detail) = chat.detail(&m.community) else {
        return column![head, muted("Loading...")].spacing(16).into();
    };
    let channels = text_channels(detail);
    let chosen = t.channel.as_ref().or(channels.first().map(|c| &c.id));

    // Make one.
    let mut picker = iced::widget::Row::new().spacing(6);
    for c in &channels {
        picker = picker.push(
            button(text(format!("# {}", c.name)).size(13))
                .padding([4, 10])
                .on_press(msg(H::Channel(c.id.clone())))
                .style(theme::flat(chosen == Some(&c.id), 6.0)),
        );
    }
    let form = container(
        column![
            muted("Channel"),
            iced::widget::scrollable(picker).direction(
                iced::widget::scrollable::Direction::Horizontal(
                    iced::widget::scrollable::Scrollbar::default()
                )
            ),
            text_input("Name, like Deploys", &t.name)
                .on_input(|s| msg(H::Name(s)))
                .on_submit(msg(H::Create))
                .padding(8)
                .style(theme::input(accent)),
            text_input("Picture address, https://... (optional)", &t.avatar)
                .on_input(|s| msg(H::Avatar(s)))
                .on_submit(msg(H::Create))
                .padding(8)
                .style(theme::input(accent)),
            button(
                text(if t.busy {
                    "Making..."
                } else {
                    "Create webhook"
                })
                .size(13)
            )
            .padding([6, 16])
            .on_press_maybe((!t.busy).then(|| msg(H::Create)))
            .style(theme::primary(accent)),
        ]
        .spacing(8),
    )
    .padding(14)
    .style(theme::chip);

    let mut out = Column::new().spacing(16).push(head);
    if let Some(made) = &t.created {
        // The link is shown only now: the server keeps just a hash of its secret.
        out = out.push(
            container(
                column![
                    text(format!("Webhook \"{}\" is ready", made.webhook.name))
                        .size(15)
                        .font(BOLD),
                    text("Anyone with this link can post. Messages are not encrypted.")
                        .size(13)
                        .color(theme::t().warning),
                    muted("This is the only time the link is shown. Copy it now."),
                    row![
                        text_input("", &made.url)
                            .padding(8)
                            .style(theme::input(accent)),
                        button_small("Copy", Some(msg(H::Copy))),
                        button_small("Done", Some(msg(H::Hide))),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                ]
                .spacing(6),
            )
            .padding(14)
            .style(theme::chip),
        );
    }
    out = out.push(form);
    if let Some(n) = &t.notice {
        out = out.push(text(n.clone()).size(13).color(theme::t().danger));
    }

    // The existing ones.
    let mut list = Column::new().spacing(6);
    let hooks = &detail.integrations.webhooks;
    if hooks.is_empty() {
        list = list.push(muted("No webhooks yet."));
    }
    for h in hooks {
        let pic = h
            .avatar_url
            .as_deref()
            .and_then(|u| app.images.at(u, 36.0, 36.0));
        let place = channels
            .iter()
            .find(|c| c.id == h.channel)
            .map_or_else(|| "a channel".to_owned(), |c| format!("# {}", c.name));
        let middle: El<'a> = match &t.renaming {
            Some((id, name)) if *id == h.id => text_input("Name", name)
                .on_input(|s| msg(H::RenameInput(s)))
                .on_submit(msg(H::SaveRename))
                .padding(6)
                .style(theme::input(accent))
                .into(),
            _ => column![text(h.name.as_str()).size(14).font(BOLD), muted(place)]
                .spacing(2)
                .into(),
        };
        let mut line = row![avatar(pic, &h.name, &h.id, 36.0, None), middle]
            .spacing(12)
            .align_y(Alignment::Center);
        line = line.push(space::horizontal());
        if t.renaming.as_ref().is_some_and(|(id, _)| *id == h.id) {
            line = line
                .push(button_small("Save", Some(msg(H::SaveRename))))
                .push(button_small("Cancel", Some(msg(H::CancelRename))));
        } else if t.confirm_delete.as_deref() == Some(h.id.as_str()) {
            line = line
                .push(muted("Delete it? Its link stops working."))
                .push(
                    button(text("Delete").size(13))
                        .padding([6, 12])
                        .on_press(msg(H::Delete(h.id.clone())))
                        .style(theme::danger),
                )
                .push(button_small("Keep", Some(msg(H::CancelDelete))));
        } else {
            line = line
                .push(button_small(
                    "Rename",
                    Some(msg(H::Rename(h.id.clone(), h.name.clone()))),
                ))
                .push(button_small(
                    "Delete",
                    Some(msg(H::AskDelete(h.id.clone()))),
                ));
        }
        list = list.push(
            container(line)
                .padding(10)
                .width(Length::Fill)
                .style(theme::chip),
        );
    }
    out.push(list).into()
}
