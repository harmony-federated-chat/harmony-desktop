// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The administration with its tabs, the "Reports" and "Communities" pages and the dialogs for
//! closing, deleting and reporting. State and messages are in `operator`.

use iced::widget::{Column, button, column, container, row, space, text, text_input};
use iced::{Alignment, Length};

use crate::app::{App, Msg, REPORT_REASONS};
use crate::backend::{
    AdminCommunityInfo, Millis, ReportDetail, ReportInfo, ReportKind, ReportStatus, now_ms,
};
use crate::operator::{
    AdminTab, CloseForm, DeleteForm, OperatorMsg as O, ServerReportForm, domain_of, report_about,
    report_place, report_title,
};
use crate::servers::ServersMsg as S;
use crate::state::format_ago;
use crate::theme;
use crate::view::{BOLD, El, SEMI, SERIF, modal, muted};

fn counted(n: u64, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

fn ago(t: Millis) -> String {
    format_ago(now_ms(), t)
}

/// Names and addresses may have no spaces to break at.
fn wrapped<'a>(content: impl text::IntoFragment<'a>) -> iced::widget::Text<'a> {
    text(content).wrapping(text::Wrapping::WordOrGlyph)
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

fn danger<'a>(label: impl text::IntoFragment<'a>, msg: Msg) -> iced::widget::Button<'a, Msg> {
    button(text(label).size(13).wrapping(text::Wrapping::WordOrGlyph))
        .padding([6, 12])
        .on_press(msg)
        .style(theme::danger)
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

fn pager<'a>(page: u64, pages: u64, turn: fn(u64) -> O) -> El<'a> {
    let page = page.max(1);
    row![
        small("Previous", (page > 1).then(|| turn(page - 1).into())),
        space::horizontal(),
        muted(format!("Page {page} of {pages}")),
        space::horizontal(),
        small("Next", (page < pages).then(|| turn(page + 1).into())),
    ]
    .align_y(Alignment::Center)
    .into()
}

pub fn admin_page(app: &App) -> El<'_> {
    let o = &app.account.operator;
    let mut tabs = iced::widget::Row::new().spacing(4);
    for (tab, label) in [
        (AdminTab::People, "People"),
        (AdminTab::Reports, "Reports"),
        (AdminTab::Communities, "Communities"),
        (AdminTab::Servers, "Servers"),
    ] {
        let label = if tab == AdminTab::Reports && o.reports.open > 0 {
            format!("{label} {}", o.reports.open)
        } else {
            label.to_owned()
        };
        tabs = tabs.push(
            button(text(label).size(14))
                .padding([6, 10])
                .on_press(O::Tab(tab).into())
                .style(theme::flat(o.tab == tab, 6.0)),
        );
    }
    let page = match o.tab {
        AdminTab::People => crate::view_account::admin_page(app),
        AdminTab::Reports => reports(app),
        AdminTab::Communities => communities(app),
        AdminTab::Servers => crate::view_servers::admin_page(app),
    };
    column![
        text("Administration").size(22).font(SERIF),
        muted("Only server administrators see this."),
        tabs.wrap(),
        page,
    ]
    .spacing(12)
    .into()
}

fn reports(app: &App) -> El<'_> {
    let r = &app.account.operator.reports;
    if let Some(detail) = &r.selected {
        return report_details(app, detail);
    }
    let view = |label: &'static str, closed: bool| {
        button(text(label).size(13))
            .padding([6, 12])
            .on_press(O::View(closed).into())
            .style(theme::flat(r.closed == closed, 6.0))
    };
    let mut col = column![row![view("Open", false), view("Closed", true)].spacing(8)].spacing(12);
    if let Some(n) = &r.notice {
        col = col.push(error(n));
    }
    let mut list = Column::new().spacing(2);
    match &r.list {
        None => list = list.push(muted("Loading...")),
        Some(reports) if reports.is_empty() => {
            list = list.push(muted(if r.closed {
                "No closed reports."
            } else {
                "No open reports."
            }));
        }
        Some(reports) => {
            for report in reports {
                list = list.push(report_row(report));
            }
        }
    }
    if r.pages > 1 {
        list = list.push(pager(r.page, r.pages, O::Turn));
    }
    col.push(card(list)).into()
}

fn status_word(status: ReportStatus) -> &'static str {
    match status {
        ReportStatus::Open => "",
        ReportStatus::Resolved => "Dealt with",
        ReportStatus::Dismissed => "Dismissed",
    }
}

fn report_row(r: &ReportInfo) -> El<'_> {
    let mut place = report_place(r).to_owned();
    if r.status != ReportStatus::Open {
        place = format!("{place} \u{b7} {}", status_word(r.status));
    }
    button(
        column![
            row![
                text(report_title(r)).font(BOLD).width(Length::Fill),
                muted(ago(r.created))
            ]
            .spacing(8),
            wrapped(report_about(r)),
            muted(place),
        ]
        .spacing(2),
    )
    .width(Length::Fill)
    .padding([6, 8])
    .on_press(O::Show(r.kind, r.id.clone()).into())
    .style(theme::flat(false, 8.0))
    .into()
}

fn report_details<'a>(app: &'a App, d: &'a ReportDetail) -> El<'a> {
    let tab = &app.account.operator.reports;
    let r = &d.report;
    let own = app
        .chat
        .as_ref()
        .map(|c| domain_of(&c.me.handle))
        .unwrap_or_default();
    let mut col = column![
        text(report_title(r)).size(18).font(BOLD),
        wrapped(format!("About {}", report_about(r))),
        muted(report_place(r)),
        muted(format!("Reported by {}, {}", r.reporter, ago(r.created))),
    ]
    .spacing(8);
    if let Some(comment) = &d.comment {
        col = col.push(wrapped(format!("Comment: {comment}")));
    }
    if d.sealed {
        col = col.push(muted(
            "The message can't be shown: only the person who got it can read it.",
        ));
    } else if !d.messages.is_empty() {
        col = col.push(muted(if d.messages.len() == 1 {
            "The message, as signed by its author"
        } else {
            "The messages, as signed by their authors"
        }));
        for m in &d.messages {
            let mut head = row![wrapped(m.author.as_deref().unwrap_or("unknown")).font(BOLD)]
                .spacing(8)
                .align_y(Alignment::Center);
            if let Some(at) = m.at {
                head = head.push(muted(ago(at)));
            }
            let body = if m.text.is_empty() {
                "(no text)"
            } else {
                &m.text
            };
            let mut quote = column![head.wrap(), wrapped(body)].spacing(4);
            if m.attachments > 0 {
                quote = quote.push(muted(counted(m.attachments, "attachment")));
            }
            col = col.push(
                container(quote)
                    .padding(10)
                    .width(Length::Fill)
                    .style(theme::inline_card),
            );
        }
    }
    let status = |label: &'static str, to: ReportStatus| {
        small(label, (!tab.busy).then(|| O::Status(to).into()))
    };
    if r.status == ReportStatus::Open {
        col = col.push(
            row![
                status("Mark as dealt with", ReportStatus::Resolved)
                    .style(theme::primary(theme::accent(app.accent))),
                status("Dismiss", ReportStatus::Dismissed),
            ]
            .spacing(8)
            .wrap(),
        );
        let mut more = iced::widget::Row::new().spacing(8);
        if let Some(domain) = r.domain.as_ref().filter(|d| **d != own) {
            more = more.push(danger(
                format!("Block {domain}"),
                S::Ask(Some(domain.clone())).into(),
            ));
        }
        if let Some(c) = r.community.as_ref().filter(|c| !c.deleted) {
            more = more.push(danger(
                "Close community",
                O::AskClose(c.id.clone(), c.name.clone()).into(),
            ));
        }
        let person = r
            .author
            .as_deref()
            .filter(|a| r.kind != ReportKind::Server && domain_of(a) == own)
            .and_then(|a| a.rsplit_once('@'));
        if let Some((username, _)) = person {
            more = more.push(small(
                "Show person",
                Some(O::Person(username.to_owned()).into()),
            ));
        }
        col = col.push(more.wrap());
    } else {
        let by =
            d.by.as_ref()
                .map_or_else(String::new, |by| format!(" by {by}"));
        col = col.push(muted(format!("{}{by}", status_word(r.status))));
        if let Some(note) = &d.note {
            col = col.push(muted(format!("Note: {note}")));
        }
        col = col.push(status("Open again", ReportStatus::Open));
    }
    if let Some(done) = &tab.done {
        col = col.push(muted(done.as_str()));
    }
    if let Some(n) = &tab.notice {
        col = col.push(error(n));
    }
    column![
        small("\u{2039} All reports", Some(O::Back.into())),
        card(col)
    ]
    .spacing(12)
    .into()
}

fn closed_tag<'a>() -> iced::widget::Text<'a> {
    text("Closed").size(12).font(BOLD).color(theme::t().danger)
}

fn report_count<'a>(n: u64) -> iced::widget::Text<'a> {
    text(counted(n, "report"))
        .size(13)
        .color(theme::t().warning)
}

fn communities(app: &App) -> El<'_> {
    let c = &app.account.operator.communities;
    let mut col = Column::new().spacing(12);
    if c.busy {
        col = col.push(
            row![
                muted("Confirm in your browser to open the community."),
                small("Cancel", Some(O::Cancel.into())),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .wrap(),
        );
    }
    if let Some(community) = &c.selected {
        return col
            .push(community_details(community, c.busy, c.notice.as_deref()))
            .into();
    }
    col = col.push(
        text_input("Search communities", &c.search)
            .on_input(|q| O::Search(q).into())
            .padding(8)
            .style(theme::input(theme::accent(app.accent))),
    );
    if let Some(n) = &c.notice {
        col = col.push(error(n));
    }
    let mut list = Column::new().spacing(2);
    match &c.list {
        None => list = list.push(muted("Loading...")),
        Some(found) if found.is_empty() => list = list.push(muted("No communities found.")),
        Some(found) => {
            for community in found {
                list = list.push(community_row(community));
            }
        }
    }
    if c.pages > 1 {
        list = list.push(pager(c.page, c.pages, O::TurnCommunities));
    }
    col.push(card(list)).into()
}

fn community_row(c: &AdminCommunityInfo) -> El<'_> {
    let mut under = row![muted(counted(c.members, "member"))]
        .spacing(12)
        .align_y(Alignment::Center);
    if c.reports > 0 {
        under = under.push(report_count(c.reports));
    }
    if c.closed.is_some() {
        under = under.push(closed_tag());
    }
    button(column![wrapped(c.name.as_str()).font(BOLD), under.wrap()].spacing(2))
        .width(Length::Fill)
        .padding([6, 8])
        .on_press(O::Open(Some(c.clone())).into())
        .style(theme::flat(false, 8.0))
        .into()
}

fn community_details<'a>(c: &'a AdminCommunityInfo, busy: bool, notice: Option<&'a str>) -> El<'a> {
    let owner = if c.owner.is_empty() {
        "No owner".to_owned()
    } else {
        format!("Owner: {}", c.owner)
    };
    let mut col = column![
        wrapped(c.name.as_str()).size(18).font(BOLD),
        muted(owner),
        muted(format!(
            "{}, made {}",
            counted(c.members, "member"),
            ago(c.created)
        )),
    ]
    .spacing(8);
    if c.reports > 0 {
        col = col.push(report_count(c.reports));
    }
    let mut acts = iced::widget::Row::new().spacing(8);
    if let Some(closed) = &c.closed {
        col = col.push(
            row![
                closed_tag(),
                wrapped(format!("{} by {}", ago(closed.at), closed.by))
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .wrap(),
        );
        if let Some(note) = &closed.note {
            col = col.push(muted(format!("Note: {note}")));
        }
        if !c.owner.is_empty() {
            acts = acts.push(small("Open again", (!busy).then(|| O::Reopen.into())));
        }
        acts = acts.push(danger("Delete for good", O::AskDelete.into()));
    } else {
        acts = acts.push(danger(
            "Close community",
            O::AskClose(c.id.clone(), c.name.clone()).into(),
        ));
    }
    col = col.push(acts.wrap());
    if let Some(n) = notice {
        col = col.push(error(n));
    }
    column![
        small("\u{2039} All communities", Some(O::Open(None).into())),
        card(col)
    ]
    .spacing(12)
    .into()
}

/// "Cancel" and the button that does it.
fn answers<'a>(label: &'a str, busy: bool, msg: Option<Msg>, harm: bool) -> El<'a> {
    let act = button(text(if busy { "Working..." } else { label }).font(SEMI))
        .padding([8, 18])
        .on_press_maybe(msg);
    row![
        space::horizontal(),
        button(text("Cancel"))
            .padding([8, 14])
            .on_press(Msg::CloseDialog)
            .style(theme::flat(false, 8.0)),
        if harm {
            act.style(theme::danger)
        } else {
            act.style(theme::secondary)
        },
    ]
    .spacing(8)
    .into()
}

pub fn close_dialog<'a>(app: &'a App, f: &'a CloseForm) -> El<'a> {
    let mut col = column![
        text("Close community").size(20).font(SERIF),
        wrapped(f.name.as_str()).font(BOLD),
        text("Nobody can read or write in it until you open it again. Nothing is deleted."),
        muted("Note (optional)"),
        text_input("", &f.note)
            .id("dialog-input")
            .on_input(|v| O::Note(v).into())
            .on_submit(O::Close.into())
            .padding(8)
            .style(theme::input(theme::accent(app.accent))),
    ]
    .spacing(10);
    if let Some(e) = &f.error {
        col = col.push(error(e));
    }
    if f.busy {
        col = col.push(muted("Confirm in your browser to close the community."));
    }
    let msg = (!f.busy).then(|| O::Close.into());
    modal(
        col.push(answers("Close community", f.busy, msg, true))
            .into(),
    )
}

pub fn delete_dialog<'a>(app: &'a App, f: &'a DeleteForm) -> El<'a> {
    let mut col = column![
        text("Delete for good").size(20).font(SERIF),
        wrapped(format!(
            "Everything in {} is deleted. This can't be undone.",
            f.name
        )),
        muted("Type its name to confirm"),
        text_input("", &f.typed)
            .id("dialog-input")
            .on_input(|v| O::Typed(v).into())
            .on_submit(O::Delete.into())
            .padding(8)
            .style(theme::input(theme::accent(app.accent))),
    ]
    .spacing(10);
    if let Some(e) = &f.error {
        col = col.push(error(e));
    }
    if f.busy {
        col = col.push(muted("Confirm in your browser to delete the community."));
    }
    let msg = f.ready().then(|| O::Delete.into());
    modal(
        col.push(answers("Delete for good", f.busy, msg, true))
            .into(),
    )
}

pub fn report_server_dialog<'a>(app: &'a App, f: &'a ServerReportForm) -> El<'a> {
    let accent = theme::accent(app.accent);
    let own = if f.own.is_empty() {
        "this server"
    } else {
        &f.own
    };
    let mut choices = Column::new().spacing(4);
    for (i, (_, label)) in REPORT_REASONS.iter().enumerate() {
        choices = choices.push(
            button(
                row![
                    text(if i == f.reason { "●" } else { "○" }).color(accent),
                    text(*label)
                ]
                .spacing(8),
            )
            .width(Length::Fill)
            .padding([6, 10])
            .on_press(O::Reason(i).into())
            .style(theme::flat(i == f.reason, 6.0)),
        );
    }
    let mut col = column![
        text("Report this server").size(20).font(SERIF),
        wrapped(f.domain.as_str()).font(BOLD),
        muted(format!("Goes to the administrator of {own}.")),
        choices,
        muted("Comment (optional)"),
        text_input("", &f.comment)
            .id("dialog-input")
            .on_input(|v| O::Comment(v).into())
            .on_submit(O::SendServerReport.into())
            .padding(8)
            .style(theme::input(accent)),
    ]
    .spacing(10);
    if let Some(e) = &f.error {
        col = col.push(error(e));
    }
    let msg = (!f.busy).then(|| O::SendServerReport.into());
    modal(col.push(answers("Report", f.busy, msg, false)).into())
}
