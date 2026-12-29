// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The widgets of the moderation screen. State and messages are in [`crate::moderation`].

use iced::widget::{
    Column, button, checkbox, column, container, row, scrollable, text, text_input,
};
use iced::{Alignment, Length};

use crate::app::{App, Dialog, Form, Msg, PersonaFor};
use crate::backend::{ReportAction, ReportItem};
use crate::icons::{self, Look, Size, icon_button};
use crate::moderation::{ModMsg as M, ModState, ModTab, mod_tabs, settings_tabs};
use crate::state::{Chat, format_ago};
use crate::theme;
use crate::view::dialog::{dialog_input, picture_chooser};
use crate::view::{BOLD, El, SEMI, SERIF, muted};

/// Below this window width the reports have no room beside their list.
const NARROW: f32 = 900.0;

fn card<'a>(content: impl Into<El<'a>>) -> El<'a> {
    container(content)
        .padding(12)
        .width(Length::Fill)
        .style(theme::chip)
        .into()
}

fn small<'a>(label: &'a str, msg: M) -> iced::widget::Button<'a, Msg> {
    button(text(label).size(13))
        .padding([6, 12])
        .on_press(msg.into())
        .style(theme::secondary)
}

/// Name and pictures, and what concerns the user's own place in the community.
fn overview<'a>(app: &'a App, chat: &'a Chat, m: &'a ModState) -> El<'a> {
    let g = &m.community;
    let detail = chat.detail(g);
    let name = detail.map_or("", |d| d.community.name.as_str());
    let manage = detail.is_some_and(|d| d.perms.manage_community);
    let f = &m.overview;
    let input = dialog_input(theme::accent(app.accent));
    let secondary = |label: &'a str, msg: Msg| {
        button(text(label).size(13))
            .padding([6, 12])
            .on_press(msg)
            .style(theme::secondary)
    };
    let mut col = column![text(ModTab::Overview.label()).size(22).font(SERIF)].spacing(12);
    if manage {
        col = col
            .push(text("Name").font(BOLD))
            .push(input("Community name", &f.b, 1, true))
            .push(text("Description").font(BOLD))
            .push(input("What is this community about?", &f.c, 2, false))
            .push(text("Icon").font(BOLD))
            .push(muted("PNG, JPEG or WebP, up to 2 MB."))
            .extend(picture_chooser(
                f,
                "/path/to/icon.png",
                theme::accent(app.accent),
            ))
            .extend(
                f.error
                    .as_deref()
                    .map(|e| El::from(text(e).size(13).color(theme::t().danger))),
            )
            .push(
                button(text(if f.busy { "Working..." } else { "Save" }).font(SEMI))
                    .padding([8, 18])
                    .on_press_maybe((!f.busy).then(|| M::Save.into()))
                    .style(theme::primary(theme::accent(app.accent))),
            )
            .push(container(text("Banner").font(BOLD)).padding(iced::Padding {
                top: 12.0,
                ..iced::Padding::ZERO
            }))
            .push(secondary(
                "Change the banner...",
                Msg::OpenDialog(Dialog::CommunityBanner(g.clone(), Form::default())),
            ));
    } else {
        col = col.push(muted(format!(
            "{name}. Only people who manage the community can change its icon and banner."
        )));
    }
    col = col.push(
        container(
            row![
                secondary(
                    "Show as a persona here...",
                    Msg::AskPersona(PersonaFor::Community(g.clone())),
                ),
                secondary(
                    "Leave community",
                    Msg::OpenDialog(Dialog::Leave(g.clone(), Form::default())),
                ),
            ]
            .spacing(8)
            .wrap(),
        )
        .padding(iced::Padding {
            top: 12.0,
            ..iced::Padding::ZERO
        }),
    );
    if detail.is_some_and(|d| d.perms.owner) {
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
    col.into()
}

pub fn screen<'a>(app: &'a App, chat: &'a Chat) -> El<'a> {
    let Some(m) = &app.moderation else {
        return column![].into();
    };
    let perms = chat
        .detail(&m.community)
        .map(|d| d.perms)
        .unwrap_or_default();
    let name = chat
        .detail(&m.community)
        .map_or("", |d| d.community.name.as_str());
    let (title, tabs) = if m.tab.is_settings() {
        ("Community settings", settings_tabs(perms))
    } else {
        ("Moderation", mod_tabs(perms))
    };
    let tab = |t: ModTab| {
        El::from(
            button(text(t.label()))
                .width(Length::Fill)
                .padding([8, 12])
                .on_press(M::Tab(t).into())
                .style(theme::flat(m.tab == t, 6.0)),
        )
    };
    let nav = column![
        text(title).size(12).font(BOLD).color(theme::t().text_faint),
        muted(name)
    ]
    .extend(tabs.into_iter().map(tab))
    .spacing(4)
    .width(200)
    .height(Length::Fill);
    let body: El<'a> = match m.tab {
        ModTab::Overview => overview(app, chat, m),
        ModTab::Reports => reports(app, chat, m),
        ModTab::Audit => audit(app, chat, m),
        ModTab::Rules => rules(m),
        ModTab::Channels => channels(chat, m),
        ModTab::Roles => crate::view_roles::tab(app, m),
        ModTab::Expressions => crate::view_expressions::tab(app, chat, m),
        ModTab::Webhooks => crate::view_integrations::tab(app, chat, m),
        ModTab::Servers => crate::view_servers::community_tab(app, chat, m),
    };
    let mut content = Column::new().spacing(14);
    if let Some(n) = &m.notice {
        content = content.push(text(n.as_str()).size(13).color(theme::t().text_muted));
    }
    content = content.push(body);
    let close = icon_button(
        icons::CLOSE,
        "Close (Esc)",
        Some(M::Close.into()),
        Look::Plain,
        Size::Normal,
        iced::widget::tooltip::Position::Left,
    );
    container(row![
        container(nav)
            .padding(16)
            .style(theme::bg(theme::t().bg_sidebar)),
        container(scrollable(container(content).max_width(900).padding(28)))
            .width(Length::Fill)
            .height(Length::Fill),
        container(close).padding(16),
    ])
    .style(theme::bg(theme::t().bg_main))
    .into()
}

/// The name of a user we know, or the id as the host has it.
fn who(chat: &Chat, id: &crate::backend::UserId) -> String {
    if chat.user(id).is_some() {
        chat.user_name(id)
    } else {
        id.0.clone()
    }
}

fn reason_label(r: &str) -> &str {
    crate::app::REPORT_REASONS
        .iter()
        .find(|(k, _)| *k == r)
        .map_or(r, |(_, l)| l)
}

fn reports<'a>(app: &'a App, chat: &'a Chat, m: &'a ModState) -> El<'a> {
    let Some(_) = &m.reports else {
        return muted("Loading reports...").into();
    };
    let mut list = Column::new().spacing(4).width(300);
    for r in m.visible_reports() {
        let selected = m.selected.as_deref() == Some(r.id.as_str());
        list = list.push(
            button(
                column![
                    text(format!(
                        "{} from {}",
                        reason_label(&r.reason),
                        who(chat, &r.reporter)
                    ))
                    .size(14)
                    .font(SEMI),
                    muted(format!(
                        "{}{}",
                        r.rule
                            .as_deref()
                            .map_or(String::new(), |n| format!("rule \"{n}\" · ")),
                        if r.open() {
                            format_ago(app.now, r.created_at)
                        } else {
                            r.status.clone()
                        },
                    ))
                    .size(12),
                ]
                .spacing(2),
            )
            .width(Length::Fill)
            .padding([8, 10])
            .on_press(M::Select(r.id.clone()).into())
            .style(theme::flat(selected, 6.0)),
        );
    }
    if m.visible_reports().is_empty() {
        list = list.push(muted("No reports."));
    }
    let detail: El<'a> = match m.selected_report() {
        Some(r) => report_detail(app, chat, m, r),
        None => muted("Choose a report.").into(),
    };
    column![
        row![
            text("Reports").size(22).font(BOLD).width(Length::Fill),
            checkbox(m.only_open)
                .label("Only open")
                .on_toggle(|v| M::OnlyOpen(v).into()),
        ]
        .align_y(Alignment::Center),
        // Side by side, or in a narrow window the report under the list.
        if crate::pointer::window().width < NARROW {
            El::from(column![list.width(Length::Fill), detail].spacing(20))
        } else {
            row![list, container(detail).width(Length::Fill)]
                .spacing(20)
                .into()
        },
    ]
    .spacing(14)
    .into()
}

fn report_detail<'a>(app: &'a App, chat: &'a Chat, m: &'a ModState, r: &'a ReportItem) -> El<'a> {
    let _ = app;
    let author = r
        .author
        .as_ref()
        .map_or_else(|| "unknown".to_owned(), |a| who(chat, a));
    let mut col = Column::new().spacing(10);
    col = col.push(
        text(format!("{} ({})", reason_label(&r.reason), r.status))
            .size(18)
            .font(BOLD),
    );
    col = col.push(muted(format!("Reported by {}", who(chat, &r.reporter))));
    if let Some(rule) = &r.rule {
        col = col.push(muted(format!("Caught by the rule \"{rule}\".")));
    }
    if !r.comment.is_empty() {
        col = col.push(muted(format!("Comment: {}", r.comment)));
    }
    col = col.push(
        text("The message, as signed by its author")
            .size(12)
            .color(theme::t().text_faint),
    );
    col = col.push(card(
        column![
            text(author.clone()).font(SEMI),
            text(r.evidence.as_deref().unwrap_or("(no text)")),
        ]
        .spacing(4),
    ));
    if r.open() {
        let perms = chat
            .detail(&r.community)
            .map(|d| d.perms)
            .unwrap_or_default();
        let mut acts = iced::widget::Row::new().spacing(8);
        acts = acts.push(small("Dismiss", M::Act(ReportAction::Dismiss)));
        acts = acts.push(small("Mark dealt with", M::Act(ReportAction::Resolve)));
        let mut harsh = iced::widget::Row::new().spacing(8);
        if r.message.is_some() {
            harsh = harsh.push(small("Delete message", M::Act(ReportAction::DeleteMessage)));
        }
        if perms.kick && r.author.is_some() {
            harsh = harsh
                .push(small("Time out 1 h", M::Act(ReportAction::Timeout(3600))))
                .push(small("Kick", M::Act(ReportAction::Kick)));
        }
        if perms.ban && r.author.is_some() {
            harsh = harsh.push(
                button(text(format!("Ban {author}")).size(13))
                    .padding([6, 12])
                    .on_press(M::Act(ReportAction::Ban).into())
                    .style(theme::danger),
            );
        }
        col = col.push(acts.wrap()).push(harsh.wrap());
        if m.busy {
            col = col.push(muted("Working..."));
        }
    }
    col.into()
}

fn audit<'a>(app: &'a App, chat: &'a Chat, m: &'a ModState) -> El<'a> {
    let Some(page) = &m.audit else {
        return muted("Loading the audit log...").into();
    };
    let mut col = column![
        text("Audit log").size(22).font(BOLD),
        muted("What moderators and the host's rules did here, newest first."),
    ]
    .spacing(8);
    for e in &page.items {
        let by = if e.actor.0 == "system" {
            "The host's rules".to_owned()
        } else {
            who(chat, &e.actor)
        };
        let mut line = column![
            row![
                text(e.action.as_str()).font(SEMI).width(180),
                text(by).width(Length::Fill),
                muted(format_ago(app.now, e.at)).size(12),
            ]
            .spacing(8)
        ];
        let mut sub = Vec::new();
        if let Some(t) = &e.target {
            sub.push(format!("on {}", who(chat, &crate::backend::UserId::new(t))));
        }
        if !e.detail.is_empty() {
            sub.push(e.detail.clone());
        }
        if let Some(r) = &e.reason {
            sub.push(format!("reason: {r}"));
        }
        if !sub.is_empty() {
            line = line.push(muted(sub.join(" · ")).size(12));
        }
        col = col.push(card(line.spacing(2)));
    }
    if page.items.is_empty() {
        col = col.push(muted("Nothing recorded yet."));
    }
    if page.next.is_some() {
        col = col.push(small("Older entries", M::AuditMore));
    }
    col.into()
}

fn rules<'a>(m: &'a ModState) -> El<'a> {
    let Some(rules) = &m.rules else {
        return muted("Loading the rules...").into();
    };
    let mut col = column![
        text("Auto-moderation").size(22).font(BOLD),
        muted("Words and patterns the community's apps look for. The rules are encrypted: the server never sees them. Senders' apps refuse blocked messages, and moderators' apps report matches."),
    ]
    .spacing(10);
    for (i, r) in rules.iter().enumerate() {
        let does = match (r.block, r.flag) {
            (true, true) => "blocks and reports",
            (true, false) => "blocks",
            _ => "reports",
        };
        col = col.push(card(
            row![
                column![
                    text(r.name.as_str()).font(SEMI),
                    muted(format!(
                        "{} · {does} · {}",
                        if r.regex { "pattern" } else { "words" },
                        r.patterns.join(", ")
                    ))
                    .size(12),
                ]
                .width(Length::Fill),
                small("Remove", M::RemoveRule(i)),
            ]
            .align_y(Alignment::Center),
        ));
    }
    col = col.push(text("New rule").font(BOLD));
    col = col.push(
        text_input("Name, like No ads", &m.new_rule.0)
            .on_input(|s| M::RuleName(s).into())
            .padding(8),
    );
    col = col.push(
        text_input(
            "Patterns, separated by ;  (use one rule per theme)",
            &m.new_rule.1.replace('\n', "; "),
        )
        .on_input(|s| M::RulePatterns(s.replace(';', "\n")).into())
        .padding(8),
    );
    col = col.push(
        row![
            checkbox(m.new_regex)
                .label("Regular expressions")
                .on_toggle(|v| M::RuleRegex(v).into()),
            checkbox(m.new_block)
                .label("Block")
                .on_toggle(|v| M::RuleBlock(v).into()),
            checkbox(m.new_flag)
                .label("Report")
                .on_toggle(|v| M::RuleFlag(v).into()),
        ]
        .spacing(16),
    );
    col = col.push(
        row![
            small("Add rule", M::AddRule),
            small("Save rules", M::SaveRules)
        ]
        .spacing(8),
    );
    col.into()
}

fn channels<'a>(chat: &'a Chat, m: &'a ModState) -> El<'a> {
    let mut col = column![
        text("Slow mode").size(22).font(BOLD),
        muted("Seconds members must wait between messages in a channel, up to 21600. Moderators are not held back. Empty or 0 turns it off."),
    ]
    .spacing(10);
    let Some(d) = chat.detail(&m.community) else {
        return col.into();
    };
    for ch in d.categories.iter().flat_map(|c| c.channels.iter()) {
        let typed = m
            .slow
            .get(&ch.id)
            .cloned()
            .unwrap_or_else(|| ch.slowmode.to_string());
        let id = ch.id.clone();
        let id2 = ch.id.clone();
        col = col.push(card(
            row![
                text(format!("# {}", ch.name)).width(Length::Fill),
                text_input("0", &typed)
                    .on_input(move |s| M::SlowInput(id.clone(), s).into())
                    .on_submit(M::SetSlow(id2.clone()).into())
                    .width(90)
                    .padding(6),
                small("Set", M::SetSlow(ch.id.clone())),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ));
    }
    col.into()
}
