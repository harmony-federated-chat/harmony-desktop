// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The settings screen.

use crate::account::AccountMsg;
use iced::widget::{
    Row, button, center, column, container, row, scrollable, space, text, text_input, toggler,
    tooltip,
};
use iced::{Alignment, Color, Element, Length};

use crate::app::{App, Dialog, Form, Msg, SettingsTab};
use crate::backend::Presence;
use crate::state::{Chat, format_ago};
use crate::theme::{self, ACCENT_NAMES, ThemeMode};

use super::*;

pub(super) fn settings<'a>(app: &'a App, chat: &'a Chat) -> El<'a> {
    let accent = theme::accent(app.accent);
    let Some(s) = &app.settings else {
        return space::horizontal().into();
    };
    let tab = |label: &'a str, t: SettingsTab| {
        button(text(label))
            .width(Length::Fill)
            .padding([8, 12])
            .on_press(Msg::SettingsTab(t))
            .style(theme::flat(s.tab == t, 6.0))
    };
    let nav = column![
        text("Settings")
            .size(12)
            .font(BOLD)
            .color(theme::t().text_faint),
        tab("Account", SettingsTab::Account),
        tab("Sessions", SettingsTab::Sessions),
        tab("Security", SettingsTab::Security),
        tab("Appearance", SettingsTab::Appearance),
        tab("Bots", SettingsTab::Bots),
        tab("Approve a sign-in", SettingsTab::Approve),
    ]
    .extend(
        app.account
            .is_admin()
            .then(|| Element::from(tab("Administration", SettingsTab::Admin))),
    )
    .push(space::vertical().height(Length::Fill))
    .push(
        button(
            text(if app.devices.checking {
                "Checking..."
            } else {
                "Log out"
            })
            .color(theme::t().danger),
        )
            .width(Length::Fill)
            .padding([8, 12])
            .on_press_maybe(
                (!app.devices.checking)
                    .then_some(Msg::Devices(crate::devices::DevicesMsg::SignOutHere)),
            )
            .style(theme::flat(false, 6.0)),
    )
    .spacing(4)
    .width(200)
    .height(Length::Fill);

    let content: El<'a> = match s.tab {
        SettingsTab::Account => {
            let me = &chat.me;
            let presence = presence_picker(me.presence);
            column![
                text("My account").size(22).font(SERIF),
                container(
                    row![
                        face(app, chat, &me.id, &me.name, 72.0, None),
                        column![
                            text(me.name.as_str()).size(20).font(SERIF),
                            muted(me.handle.as_str())
                        ]
                        .spacing(2)
                    ]
                    .spacing(16)
                    .align_y(Alignment::Center)
                )
                .padding(16)
                .width(Length::Fill)
                .style(theme::chip),
                row![
                    button(text("Change avatar").size(13))
                        .padding([6, 12])
                        .on_press(Msg::OpenDialog(Dialog::Avatar(Form::default())))
                        .style(theme::secondary),
                    button(text("Change banner").size(13))
                        .padding([6, 12])
                        .on_press(Msg::OpenDialog(Dialog::Banner(Form::default())))
                        .style(theme::secondary),
                    button(text("Edit bio").size(13))
                        .padding([6, 12])
                        .on_press(Msg::EditBio)
                        .style(theme::secondary),
                    button(text("Set status").size(13))
                        .padding([6, 12])
                        .on_press(Msg::OpenStatus)
                        .style(theme::secondary),
                    button(text("My profile").size(13))
                        .padding([6, 12])
                        .on_press(Msg::OpenProfile(chat.me.id.clone()))
                        .style(theme::secondary),
                ]
                .spacing(8)
                .wrap(),
                text("Direct messages").font(BOLD),
                row![
                    button(text("Invite to DM").size(13))
                        .padding([6, 12])
                        .on_press(Msg::OpenDialog(Dialog::DmInvites(None, None)))
                        .style(theme::secondary),
                    button(text("Who can message me").size(13))
                        .padding([6, 12])
                        .on_press(Msg::OpenDialog(Dialog::DmPrivacy(None, None)))
                        .style(theme::secondary),
                ]
                .spacing(8)
                .wrap(),
                text("Status").font(BOLD),
                presence.wrap(),
                crate::view_receipts::setting(chat),
                crate::view_account::account_extras(app),
            ]
            .spacing(14)
            .into()
        }
        SettingsTab::Sessions => {
            let mut col = column![
                text("Sessions").size(22).font(SERIF),
                muted(
                    "Devices that are signed in to your account. Sign out any you do not recognise."
                ),
            ]
            .spacing(10);
            col = col.push(
                button(text("Sign out all other devices").size(13))
                    .padding([6, 12])
                    .on_press(Msg::OpenDialog(Dialog::Confirm(
                        crate::app::Confirm::SignOutOthers,
                        Form::default(),
                    )))
                    .style(theme::danger),
            );
            col = col.extend(crate::view_devices::start_fresh(app));
            match &s.sessions {
                None => col = col.push(muted("Loading...")),
                Some(list) => {
                    for x in list {
                        let mut r = row![
                            column![
                                text(x.device.as_str()).font(SEMI),
                                muted(format!(
                                    "{} - {}",
                                    x.location,
                                    if x.current {
                                        "active now".to_owned()
                                    } else {
                                        format_ago(app.now, x.last_active)
                                    }
                                )),
                            ]
                            .width(Length::Fill)
                        ]
                        .align_y(Alignment::Center);
                        r = if x.current {
                            r.push(text("This device").size(12).color(theme::t().success))
                        } else {
                            r.push(
                                button(text("Sign out").size(13))
                                    .padding([6, 12])
                                    .on_press(crate::devices::DevicesMsg::Ask(x.clone()).into())
                                    .style(theme::danger),
                            )
                        };
                        col = col.push(
                            container(r)
                                .padding(14)
                                .width(Length::Fill)
                                .style(theme::chip),
                        );
                    }
                }
            }
            col = col.extend(crate::view_devices::pending(app));
            col = col.push(crate::view_approval::admin_links(app));
            col.into()
        }
        SettingsTab::Security => {
            let mut col = column![
                text("Security").size(22).font(SERIF),
                text("Key backup").font(BOLD),
                muted(
                    "Your messages are end-to-end encrypted. Your devices share the keys with each other, so a new device reads your history without any step from you."
                ),
            ]
            .spacing(10);
            match &s.security {
                None => col = col.push(muted("Loading...")),
                Some(info) => {
                    col = col.extend(crate::view_devices::backup_notices(app));
                    let waits = (app.devices.backup.as_ref()).is_some_and(|b| b.waits_for_key);
                    let old = (app.devices.backup.as_ref()).is_some_and(|b| !b.old.is_empty());
                    col = col.push(
                        container(
                            column![
                                text(if info.recovery_code {
                                    "A recovery code exists."
                                } else if info.backup_exists {
                                    "A key backup exists on the server."
                                } else if old {
                                    "Only an older backup is on the server."
                                } else {
                                    crate::wayout::no_backup_text(info.other_devices)
                                })
                                .font(SEMI),
                                muted("A recovery code lets you get your messages back if you lose every device. It is optional."),
                            ]
                            .spacing(4),
                        )
                        .padding(14)
                        .width(Length::Fill)
                        .style(theme::chip),
                    );
                    col = col.push(
                        button(
                            text(if info.recovery_code {
                                "Make a new recovery code"
                            } else {
                                "Create a recovery code"
                            })
                            .size(13),
                        )
                        .padding([6, 12])
                        .on_press_maybe(
                            (!waits)
                                .then(|| Msg::OpenDialog(Dialog::Recovery(None, Form::default()))),
                        )
                        .style(theme::secondary),
                    );
                    if info.backup_exists {
                        col = col.push(restore_section(&app.account.restore, accent));
                    }
                    col = col.extend(crate::view_devices::old_backups(app));
                    col = col.push(text("Services").font(BOLD));
                    col = col.push(muted(
                        "Where your account is offered for each service. Others look this up to reach you.",
                    ));
                    if info.services.is_empty() {
                        col = col.push(muted("None registered."));
                    }
                    for service in &info.services {
                        col = col.push(
                            container(
                                row![
                                    column![
                                        text(service.service.as_str()).font(SEMI),
                                        muted(service.url.as_str()),
                                    ]
                                    .width(Length::Fill),
                                    text(if service.primary { "Primary" } else { "" })
                                        .size(12)
                                        .color(theme::t().success),
                                ]
                                .align_y(Alignment::Center),
                            )
                            .padding(14)
                            .width(Length::Fill)
                            .style(theme::chip),
                        );
                    }
                    col = col.push(text("Personas").font(BOLD));
                    col = col.push(muted(
                        "Other sides of you, each with its own name. You show one in a community; the others stay unseen. Choose one from a community's or a conversation's menu.",
                    ));
                    if info.personas.is_empty() {
                        col = col.push(muted("None yet."));
                    }
                    for persona in &info.personas {
                        col = col.push(
                            container(
                                row![
                                    column![
                                        text(
                                            persona.display_name.as_deref().unwrap_or(&persona.pid)
                                        )
                                        .font(SEMI),
                                        muted(format!("@{}", persona.pid)),
                                    ]
                                    .width(Length::Fill),
                                    button(text("Picture").size(13))
                                        .padding([6, 12])
                                        .on_press(Msg::OpenDialog(Dialog::PersonaPicture(
                                            persona.pid.clone(),
                                            false,
                                            Form::default()
                                        )))
                                        .style(theme::secondary),
                                    button(text("Banner").size(13))
                                        .padding([6, 12])
                                        .on_press(Msg::OpenDialog(Dialog::PersonaPicture(
                                            persona.pid.clone(),
                                            true,
                                            Form::default()
                                        )))
                                        .style(theme::secondary),
                                    button(text("Edit").size(13))
                                        .padding([6, 12])
                                        .on_press(Msg::OpenDialog(Dialog::EditPersona(
                                            persona.pid.clone(),
                                            Form {
                                                a: persona.display_name.clone().unwrap_or_default(),
                                                b: persona.bio.clone().unwrap_or_default(),
                                                ..Form::default()
                                            }
                                        )))
                                        .style(theme::secondary),
                                    button(text("Delete").size(13))
                                        .padding([6, 12])
                                        .on_press(Msg::OpenDialog(Dialog::DeletePersona(
                                            persona.pid.clone(),
                                            Form::default()
                                        )))
                                        .style(theme::danger),
                                ]
                                .align_y(Alignment::Center),
                            )
                            .padding(14)
                            .width(Length::Fill)
                            .style(theme::chip),
                        );
                    }
                    col = col.push(
                        button(text("New persona").size(13))
                            .padding([6, 12])
                            .on_press(Msg::OpenDialog(Dialog::NewPersona(None, Form::default())))
                            .style(theme::secondary),
                    );
                    if info.backup_exists || old {
                        col = col.push(
                            button(text("Delete the key backup").size(13))
                                .padding([6, 12])
                                .on_press(Msg::OpenDialog(Dialog::Confirm(
                                    crate::app::Confirm::DeleteBackup,
                                    Form::default(),
                                )))
                                .style(theme::danger),
                        );
                    }
                }
            }
            col.into()
        }
        SettingsTab::Admin => crate::view_account::admin_page(app),
        SettingsTab::Bots => crate::view_automation::bots_page(app),
        SettingsTab::Approve => crate::view_automation::approve_page(app),
        SettingsTab::Appearance => {
            let mut sw = Row::new().spacing(10);
            for (i, name) in ACCENT_NAMES.iter().enumerate() {
                sw = sw.push(tooltip(
                    button(center(
                        text(if app.accent == i { "✓" } else { "" })
                            .color(theme::t().text_on_accent),
                    ))
                    .width(40)
                    .height(40)
                    .on_press(Msg::SetAccent(i))
                    .style(theme::swatch(theme::accent(i))),
                    container(text(*name).size(12))
                        .padding([4, 8])
                        .style(theme::round(theme::t().bg_panel, 6.0)),
                    tooltip::Position::Bottom,
                ));
            }
            let mut modes = Row::new().spacing(8);
            for m in ThemeMode::ALL {
                modes = modes.push(
                    button(text(m.label()).size(14))
                        .padding([8, 16])
                        .on_press(Msg::SetThemeMode(m))
                        .style(theme::flat(app.theme_mode == m, 8.0)),
                );
            }
            column![
                text("Appearance").size(26).font(SERIF),
                text("Theme").font(BOLD),
                modes,
                text("Accent colour").font(BOLD),
                sw,
                toggler(app.lanes.is_open(crate::lanes::Lane::Members))
                    .label("Show the member list in communities")
                    .on_toggle(|_| Msg::ToggleMembers),
            ]
            .spacing(14)
            .into()
        }
    };
    let close = button(text("Close  (Esc)").size(13))
        .padding([6, 12])
        .on_press(Msg::CloseSettings)
        .style(theme::secondary);
    let _ = accent;
    container(row![
        container(nav)
            .padding(16)
            .style(theme::bg(theme::t().bg_sidebar)),
        container(scrollable(container(content).max_width(640).padding(32)))
            .width(Length::Fill)
            .height(Length::Fill),
        container(close).padding(16),
    ])
    .style(theme::bg(theme::t().bg_main))
    .into()
}

/// Settings, Security: get the message keys back from the backup with the recovery code.
pub(super) fn restore_section<'a>(
    r: &'a crate::account::RestoreState,
    accent: Color,
) -> Element<'a, Msg> {
    let typed = !r.code.trim().is_empty();
    let mut input = text_input("Recovery code", &r.code)
        .padding(8)
        .style(theme::input(accent));
    let mut go = button(text(if r.busy { "Restoring..." } else { "Restore" }).size(13))
        .padding([8, 12])
        .style(theme::secondary);
    if !r.busy {
        input = input.on_input(|v| AccountMsg::RestoreInput(v).into());
        if typed {
            input = input.on_submit(AccountMsg::Restore.into());
            go = go.on_press(AccountMsg::Restore.into());
        }
    }
    let mut col = column![
        text("Restore from recovery code").font(BOLD),
        muted(
            "Lost the keys on this device, or can't read old messages? Enter your recovery code to get them back from the backup."
        ),
        row![input, go].spacing(8),
    ]
    .spacing(10);
    match &r.result {
        Some(Ok(done)) => {
            col = col.push(text(done.text()).size(13).color(theme::t().success));
        }
        Some(Err(e)) => col = col.push(text(e.clone()).size(13).color(theme::t().danger)),
        None => {}
    }
    col.into()
}

/// Buttons that set the online status; `current` is highlighted.
pub(crate) fn presence_picker<'a>(current: Presence) -> Row<'a, Msg> {
    let mut presence = Row::new().spacing(8);
    for p in [
        Presence::Online,
        Presence::Idle,
        Presence::Dnd,
        Presence::Offline,
    ] {
        presence = presence.push(
            button(
                row![presence_mark(p, 12.0), text(p.label()).size(13)]
                    .spacing(8)
                    .align_y(Alignment::Center),
            )
            .padding([6, 12])
            .on_press(Msg::SetPresence(p))
            .style(theme::flat(current == p, 8.0)),
        );
    }
    presence
}
