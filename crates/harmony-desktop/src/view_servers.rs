// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The two "Servers" pages: the administration's, with its "Block a server" dialog, and the
//! community settings tab. State and messages are in `servers`.

use iced::widget::{
    Column, button, checkbox, column, container, radio, row, space, text, text_input,
};
use iced::{Alignment, Length};

use crate::app::{App, Msg};
use crate::backend::{Blocked, FederationMode, ServerInfo, now_ms};
use crate::moderation::ModState;
use crate::servers::{BlockForm, CommunityServersMsg as C, ServersMsg as S, shut_out};
use crate::state::{Chat, format_ago};
use crate::theme;
use crate::view::{BOLD, El, SEMI, SERIF, modal, muted};

/// Domains have no spaces to break at.
fn domain<'a>(name: &'a str) -> iced::widget::Text<'a> {
    text(name).font(BOLD).wrapping(text::Wrapping::WordOrGlyph)
}

fn counted(n: u64, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

fn here(s: &ServerInfo) -> String {
    let people = if s.people == 1 {
        "1 person".to_owned()
    } else {
        format!("{} people", s.people)
    };
    format!("{people}, {} here", counted(s.members, "member"))
}

fn seen(s: &ServerInfo) -> String {
    s.last_seen.map_or_else(
        || "Never seen".to_owned(),
        |t| format!("Seen {}", format_ago(now_ms(), t)),
    )
}

fn small<'a>(
    label: impl text::IntoFragment<'a>,
    msg: Option<Msg>,
) -> iced::widget::Button<'a, Msg> {
    button(text(label).size(13))
        .padding([6, 12])
        .on_press_maybe(msg)
        .style(theme::secondary)
}

fn blocked_tag<'a>() -> iced::widget::Text<'a> {
    text("Blocked").size(12).font(BOLD).color(theme::t().danger)
}

fn reports<'a>(n: u64) -> iced::widget::Text<'a> {
    text(counted(n, "report"))
        .size(13)
        .color(theme::t().warning)
}

fn card<'a>(content: impl Into<El<'a>>) -> El<'a> {
    container(content)
        .padding(14)
        .width(Length::Fill)
        .style(theme::chip)
        .into()
}

fn error<'a>(message: &'a str) -> iced::widget::Text<'a> {
    text(message).size(13).color(theme::t().danger)
}

pub fn admin_page(app: &App) -> El<'_> {
    let s = &app.account.servers;
    let mut col = column![text("Servers").size(22).font(SERIF)].spacing(12);
    if s.unblocking {
        col = col.push(
            row![
                muted("Confirm in your browser to unblock the server."),
                small("Cancel", Some(S::Cancel.into())),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .wrap(),
        );
    }
    if let Some(server) = &s.selected {
        return col
            .push(details(server, s.busy, s.notice.as_deref()))
            .into();
    }
    col = col.push(muted("Other servers this one has dealt with."));
    col = col.push(
        text_input("Search servers", &s.search)
            .on_input(|q| S::Search(q).into())
            .padding(8)
            .style(theme::input(theme::accent(app.accent))),
    );
    if let Some(n) = &s.notice {
        col = col.push(error(n));
    }
    let mut list = Column::new().spacing(2);
    match &s.list {
        None => list = list.push(muted("Loading...")),
        Some(servers) if servers.is_empty() => list = list.push(muted("No servers found.")),
        Some(servers) => {
            for server in servers {
                list = list.push(server_row(server));
            }
        }
    }
    if s.pages > 1 {
        let page = s.page.max(1);
        list = list.push(
            row![
                small("Previous", (page > 1).then(|| S::Turn(page - 1).into())),
                space::horizontal(),
                muted(format!("Page {page} of {}", s.pages)),
                space::horizontal(),
                small("Next", (page < s.pages).then(|| S::Turn(page + 1).into())),
            ]
            .align_y(Alignment::Center),
        );
    }
    col.push(card(list))
        .push(small("Block another server", Some(S::Ask(None).into())))
        .into()
}

fn server_row(s: &ServerInfo) -> El<'_> {
    let mut right = Column::new().spacing(2).align_x(Alignment::End);
    if s.blocked != Blocked::No {
        right = right.push(blocked_tag());
    }
    if s.reports > 0 {
        right = right.push(reports(s.reports));
    }
    right = right.push(muted(seen(s)));
    button(
        row![
            column![domain(&s.domain), muted(here(s))]
                .spacing(2)
                .width(Length::Fill),
            right
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([6, 8])
    .on_press(S::Open(Some(s.clone())).into())
    .style(theme::flat(false, 8.0))
    .into()
}

fn details<'a>(s: &'a ServerInfo, busy: bool, notice: Option<&'a str>) -> El<'a> {
    let mut col = column![domain(&s.domain).size(18), muted(here(s))].spacing(8);
    if s.reports > 0 {
        col = col.push(reports(s.reports));
    }
    col = col.push(muted(seen(s)));
    match s.blocked {
        Blocked::Config => {
            col = col.push(
                row![blocked_tag(), text("Set in the server's configuration")]
                    .spacing(8)
                    .align_y(Alignment::Center)
                    .wrap(),
            );
        }
        Blocked::Admin => {
            let mut line = row![blocked_tag()].spacing(8).align_y(Alignment::Center);
            let above = s.covered_by.as_deref().filter(|c| *c != s.domain);
            if let Some(c) = above {
                line = line.push(text(format!("Blocked with {c}")));
            }
            col = col.push(line.wrap());
            if let Some(note) = &s.note {
                col = col.push(muted(format!("Note: {note}")));
            }
            let label = match &s.covered_by {
                Some(c) if *c != s.domain => format!("Unblock {c}"),
                _ => "Unblock".to_owned(),
            };
            col = col.push(small(label, (!busy).then(|| S::Unblock.into())));
        }
        Blocked::No => {
            col = col.push(
                button(text("Block server").size(13))
                    .padding([6, 12])
                    .on_press(S::Ask(Some(s.domain.clone())).into())
                    .style(theme::danger),
            );
        }
    }
    if let Some(n) = notice {
        col = col.push(error(n));
    }
    column![
        small("\u{2039} All servers", Some(S::Open(None).into())),
        card(col)
    ]
    .spacing(12)
    .into()
}

pub fn block_dialog<'a>(app: &'a App, f: &'a BlockForm) -> El<'a> {
    let accent = theme::accent(app.accent);
    let mut col = column![text("Block a server").size(20).font(SERIF)].spacing(10);
    if f.fixed {
        col = col.push(domain(&f.domain));
    } else {
        col = col.push(muted("Domain")).push(
            text_input("example.org", &f.domain)
                .id("dialog-input")
                .on_input(|v| S::Domain(v).into())
                .on_submit(S::Submit.into())
                .padding(8)
                .style(theme::input(accent)),
        );
    }
    col = col
        .push(
            checkbox(f.subdomains)
                .label("Also everything under it")
                .on_toggle(|v| S::Subdomains(v).into()),
        )
        .push(muted("Note (optional)"))
        .push(
            text_input("", &f.note)
                .on_input(|v| S::Note(v).into())
                .on_submit(S::Submit.into())
                .padding(8)
                .style(theme::input(accent)),
        )
        .push(text(
            "Its people are signed out here at once and can't come back.",
        ))
        .push(muted(
            "Messages they already have stay with them, and people here can still visit that server.",
        ));
    if let Some(e) = &f.error {
        col = col.push(error(e));
    }
    if f.busy {
        col = col.push(muted("Confirm in your browser to block the server."));
    }
    let ready = !f.busy && (f.fixed || !f.domain.trim().is_empty());
    col = col.push(
        row![
            space::horizontal(),
            button(text("Cancel"))
                .padding([8, 14])
                .on_press(Msg::CloseDialog)
                .style(theme::flat(false, 8.0)),
            button(text(if f.busy { "Working..." } else { "Block server" }).font(SEMI))
                .padding([8, 18])
                .on_press_maybe(ready.then(|| S::Submit.into()))
                .style(theme::danger),
        ]
        .spacing(8),
    );
    modal(col.into())
}

/// The server part of an address.
fn server_of(handle: &str) -> Option<&str> {
    handle.split_once('@').map(|(_, server)| server)
}

/// The members a save would shut out; 0 also when the community is not loaded.
pub(crate) fn members_shut_out(chat: &Chat, m: &ModState) -> usize {
    let tab = &m.servers;
    let (Some(saved), Some(d)) = (&tab.saved, chat.detail(&m.community)) else {
        return 0;
    };
    let own = server_of(&chat.me.handle).unwrap_or_default();
    let home = if d.community.host.is_empty() {
        own
    } else {
        &d.community.host
    };
    let members: Vec<String> = d
        .members
        .iter()
        .map(|member| {
            d.users
                .iter()
                .find(|u| u.id == member.user)
                .and_then(|u| server_of(&u.handle))
                .unwrap_or(own)
                .to_owned()
        })
        .collect();
    shut_out(&members, home, saved, &tab.draft())
}

pub fn community_tab<'a>(app: &'a App, chat: &'a Chat, m: &'a ModState) -> El<'a> {
    let tab = &m.servers;
    let accent = theme::accent(app.accent);
    let mut col = column![text("Servers").size(22).font(BOLD)].spacing(12);
    if tab.saved.is_none() {
        return match &tab.error {
            Some(e) => col.push(error(e)),
            None => col.push(muted("Loading...")),
        }
        .into();
    }
    col = col.push(text("Who can take part?").font(SEMI));
    for (mode, label) in [
        (FederationMode::Open, "Everyone"),
        (FederationMode::Blocklist, "Everyone except\u{2026}"),
        (FederationMode::Allowlist, "Only these servers"),
    ] {
        col = col.push(radio(label, mode, Some(tab.mode), |v| C::Choose(v).into()));
    }
    if tab.mode != FederationMode::Open {
        let mut list = Column::new().spacing(6);
        for name in &tab.domains {
            list = list.push(card(
                row![
                    text(name.as_str())
                        .wrapping(text::Wrapping::WordOrGlyph)
                        .width(Length::Fill),
                    small("Remove", Some(C::Remove(name.clone()).into())),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ));
        }
        col = col.push(list).push(
            row![
                text_input("example.org", &tab.typed)
                    .on_input(|v| C::Type(v).into())
                    .on_submit(C::Add.into())
                    .padding(8)
                    .style(theme::input(accent)),
                small("Add", Some(C::Add.into())),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    }
    let out = members_shut_out(chat, m);
    if out > 0 {
        let who = if out == 1 {
            "1 person who is a member".to_owned()
        } else {
            format!("{out} people who are members")
        };
        col = col.push(text(format!("Saving shuts out {who} now.")).color(theme::t().warning));
    }
    col = col.push(
        row![
            button(text(if tab.busy { "Working..." } else { "Save" }).size(13))
                .padding([6, 16])
                .on_press_maybe(tab.can_save().then(|| C::Save.into()))
                .style(theme::primary(accent)),
            small("Reset", (!tab.busy && tab.dirty()).then(|| C::Reset.into())),
        ]
        .spacing(8),
    );
    if let Some(n) = &tab.note {
        col = col.push(muted(n.as_str()));
    }
    if let Some(e) = &tab.error {
        col = col.push(error(e));
    }
    col.into()
}
