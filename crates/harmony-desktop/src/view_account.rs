// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The widgets of Settings → Account (self-service) and Settings → Administration.

use iced::widget::{
    Column, Row, button, column, container, image, row, space, text, text_input, toggler,
};
use iced::{Alignment, ContentFit, Length};

use crate::account::{AccountMsg, ShownLink, chat_address};
use crate::app::{App, Msg};
use crate::backend::{AdminUser, Millis};
use crate::state::format_ago;
use crate::theme;
use crate::view::{BOLD, El, SEMI, SERIF, avatar, muted};

fn field<'a>(
    label: &'a str,
    value: &'a str,
    on: impl Fn(String) -> AccountMsg + 'a,
    accent: iced::Color,
) -> El<'a> {
    column![
        muted(label),
        text_input(label, value)
            .on_input(move |s| on(s).into())
            .padding(8)
            .style(theme::input(accent)),
    ]
    .spacing(4)
    .into()
}

fn small<'a>(label: &'a str, msg: AccountMsg) -> iced::widget::Button<'a, Msg> {
    button(text(label).size(13))
        .padding([6, 12])
        .on_press(msg.into())
        .style(theme::secondary)
}

/// A destructive button that must be clicked twice.
fn danger<'a>(
    label: &'a str,
    key: String,
    armed: Option<&String>,
    then: AccountMsg,
) -> iced::widget::Button<'a, Msg> {
    if armed == Some(&key) {
        button(text(format!("Really? {label}")).size(13))
            .padding([6, 12])
            .on_press(then.into())
            .style(theme::danger)
    } else {
        button(text(label).size(13))
            .padding([6, 12])
            .on_press(AccountMsg::Arm(key).into())
            .style(theme::secondary)
    }
}

fn card<'a>(content: impl Into<El<'a>>) -> El<'a> {
    container(content)
        .padding(14)
        .width(Length::Fill)
        .style(theme::chip)
        .into()
}

/// A red box with an icon, for what must not be overlooked.
fn warning<'a>(message: &'a str) -> El<'a> {
    container(
        row![
            text("\u{26a0}").size(20).color(theme::t().danger),
            text(message)
                .size(13)
                .color(theme::t().text)
                .width(Length::Fill),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .padding(12)
    .width(Length::Fill)
    .style(|_| container::Style {
        background: Some(
            iced::Color {
                a: 0.12,
                ..theme::t().danger
            }
            .into(),
        ),
        border: iced::Border {
            color: theme::t().danger,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..container::Style::default()
    })
    .into()
}

const SHARE_WARNING: &str = "Anyone with this code, link or QR code can sign in as you until it's used or expires in 15 minutes. Don't share it or show it on a screen others can see.";

fn link_card<'a>(shown: &'a ShownLink, title: &'a str) -> El<'a> {
    let mut col = Column::new().spacing(8).push(text(title).font(SEMI));
    if let Some(who) = &shown.for_user {
        col = col.push(muted(format!("For {who}. It works once.")));
    } else {
        col = col.push(warning(SHARE_WARNING));
        col = col.push(muted(
            "Add a passkey on your phone: scan this with your phone's camera. It opens your account page, signed in once, where you can add a passkey to your authenticator app.",
        ));
    }
    if let Some(qr) = &shown.qr {
        col = col.push(
            container(
                image(qr.clone())
                    .content_fit(ContentFit::Contain)
                    .width(210)
                    .height(210),
            )
            .padding(4),
        );
    }
    col = col.push(text(shown.link.url.as_str()).size(13));
    if !shown.link.code.is_empty() {
        col = col.push(text("Code").size(12).color(theme::t().text_muted));
        col = col.push(text(shown.link.code.as_str()).size(22).font(BOLD));
        col = col.push(muted(
            "On the new device, open Harmony, choose \"Enter a code from my other device\" and paste the link below: this device then approves it by itself. Or enter this code, and compare the code both devices show afterwards. It works once.",
        ));
    }
    col = col.push(
        row![
            small("Copy link", AccountMsg::HideLink)
                .on_press(AccountMsg::CopyLink(shown.link.url.clone()).into()),
            small(
                if shown.for_user.is_some() {
                    "Hide"
                } else {
                    "Cancel the code"
                },
                AccountMsg::HideLink,
            ),
        ]
        .spacing(8),
    );
    card(col)
}

/// The display name and email, beside the picture at the top of Settings → Account; `None`
/// until the account is loaded.
pub fn profile_fields(app: &App) -> Option<El<'_>> {
    let accent = theme::accent(app.accent);
    let a = &app.account;
    let info = a.info.as_ref()?;
    Some(
        column![
            field(
                "Display name",
                &a.profile.0,
                |s| AccountMsg::Profile(0, s),
                accent
            ),
            field("Email", &a.profile.1, |s| AccountMsg::Profile(1, s), accent),
            muted(format!("Username: {} (it does not change)", info.username)),
            row![
                button(text(if a.busy { "Saving..." } else { "Save" }).size(13))
                    .padding([6, 14])
                    .on_press_maybe((!a.busy).then_some(AccountMsg::SaveProfile.into()))
                    .style(theme::primary(accent)),
            ],
        ]
        .spacing(8)
        .into(),
    )
}

/// What Settings → Account shows below the profile card.
pub fn account_extras(app: &App) -> El<'_> {
    let accent = theme::accent(app.accent);
    let a = &app.account;
    let mut col = column![text("Sign-in").size(18).font(BOLD)].spacing(12);
    let Some(info) = &a.info else {
        return col.push(muted("Loading...")).into();
    };
    // New device
    let mut device = column![
        text("Add another device").font(SEMI),
        muted("1. On the new device, open Harmony and choose \"Enter a code from my other device\"."),
        muted("2. Paste the link that is shown here (this device then approves the new one by itself), or enter the code and compare the code both devices show. It works once and expires in 15 minutes."),
        muted("The QR code opens the same link on a phone's browser, where you can sign in to your account and add a passkey."),
    ]
    .spacing(6);
    if a.confirming_device {
        device = device.push(warning(SHARE_WARNING)).push(
            row![
                button(
                    text(if a.busy {
                        "Working..."
                    } else {
                        "I understand, show the code"
                    })
                    .size(13)
                )
                .padding([6, 14])
                .on_press_maybe((!a.busy).then_some(AccountMsg::NewDeviceConfirm.into()))
                .style(theme::primary(accent)),
                small("Cancel", AccountMsg::NewDeviceCancel),
            ]
            .spacing(8),
        );
    } else if a.link.is_none() {
        device = device.push(small("Show code", AccountMsg::NewDevice));
    }
    col = col.push(card(device));
    if let Some(shown) = &a.link {
        col = col.push(link_card(shown, "Code for the new device"));
    }
    // Passkeys
    let mut keys = Column::new().spacing(8).push(text("Passkeys").font(SEMI));
    for p in &info.passkeys {
        let remove: El<'_> = if info.passkeys.len() > 1 {
            danger(
                "Remove",
                format!("pk:{}", p.id),
                a.armed.as_ref(),
                AccountMsg::RemovePasskey(p.id.clone()),
            )
            .into()
        } else {
            muted("Your only passkey").into()
        };
        keys = keys.push(
            row![
                column![
                    text(p.name.as_str()),
                    muted(format!(
                        "Added {}",
                        p.created.get(..10).unwrap_or(&p.created)
                    ))
                ]
                .width(Length::Fill),
                remove
            ]
            .align_y(Alignment::Center),
        );
    }
    keys = keys.push(muted(
        "Adding or renaming a passkey needs your browser: it opens your server's sign-in page.",
    ));
    keys = keys.push(small("Add or rename passkeys", AccountMsg::ManagePasskeys));
    col = col.push(card(keys));
    // Your data (core §12): export and deletion are sensitive; the browser asks for a login.
    col = col.push(card(
        column![
            text("Your data").font(SEMI),
            muted(
                "Export a file with your messages, files and certificates, to keep or to move to another server. Deleting your account removes it from this server for good; export first."
            ),
            row![
                button(text(if a.busy { "Working..." } else { "Export my data" }).size(13))
                    .padding([6, 14])
                    .on_press_maybe((!a.busy).then_some(AccountMsg::ExportData.into()))
                    .style(theme::secondary),
                danger(
                    "Delete my account",
                    "delete-account".to_owned(),
                    a.armed.as_ref(),
                    AccountMsg::DeleteAccount
                ),
            ]
            .spacing(8),
            row![
                button(text("Move my account...").size(13))
                    .padding([6, 14])
                    .on_press_maybe((!a.busy).then_some(AccountMsg::OpenMove(false).into()))
                    .style(theme::secondary),
                button(text("Finish a move to this account...").size(13))
                    .padding([6, 14])
                    .on_press_maybe((!a.busy).then_some(AccountMsg::OpenMove(true).into()))
                    .style(theme::secondary),
            ]
            .spacing(8),
            muted("Moving: make the account on the other server first. Moving needs two steps, one as each account."),
        ]
        .spacing(8),
    ));
    if let Some((n, cancel)) = crate::account::waits_line(a) {
        let mut line = row![text(n).size(13).color(theme::t().text_muted)]
            .spacing(8)
            .align_y(Alignment::Center);
        if cancel {
            line = line.push(small(
                "Cancel",
                AccountMsg::CancelConfirmation(crate::backend::Page::Account),
            ));
        }
        col = col.push(line);
    }
    col.into()
}

fn when(now: Millis, at: Option<Millis>) -> String {
    at.map_or_else(|| "never signed in".to_owned(), |t| format_ago(now, t))
}

/// The person's avatar from their chat account, else their letters.
fn admin_face<'a>(app: &'a App, u: &'a AdminUser, size: f32) -> El<'a> {
    let address = app
        .chat
        .as_ref()
        .and_then(|c| chat_address(&u.username, &c.me.handle));
    let pic = address
        .as_ref()
        .and_then(|a| app.account.admin.pictures.get(a)?.as_ref())
        .and_then(|id| app.images.at(id, size, size));
    // The colour behind the letters is the one the person has elsewhere.
    avatar(
        pic,
        &u.name,
        address.as_deref().unwrap_or(&u.id),
        size,
        None,
    )
}

fn user_row<'a>(app: &'a App, u: &'a AdminUser, selected: bool) -> El<'a> {
    let status = if u.disabled { "disabled" } else { "active" };
    button(
        row![
            admin_face(app, u, 32.0),
            column![
                row![
                    text(u.name.as_str()).font(SEMI).color(theme::t().text),
                    text(if u.is_admin { "Admin" } else { "" })
                        .size(11)
                        .color(theme::accent(app.accent)),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
                muted(format!("{} - {}", u.username, u.email)),
            ]
            .width(Length::Fill),
            column![
                text(status).size(12).color(if u.disabled {
                    theme::t().danger
                } else {
                    theme::t().success
                }),
                muted(when(app.now, u.last_seen)),
            ]
            .align_x(Alignment::End),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([8, 10])
    .on_press(AccountMsg::Select(u.id.clone()).into())
    .style(theme::flat(selected, 8.0))
    .into()
}

/// Settings → Administration.
pub fn admin_page(app: &App) -> El<'_> {
    let accent = theme::accent(app.accent);
    let ad = &app.account.admin;
    let mut col = column![
        text("Administration").size(22).font(SERIF),
        muted("People, sign-in links and server settings. Only server administrators see this."),
    ]
    .spacing(12);
    // Any request may wait for the browser; until it is answered no other is taken.
    if ad.notice.is_some() || ad.busy {
        let n = ad.notice.as_deref().unwrap_or("Working...");
        let mut line = row![text(n).size(13).color(theme::t().text_muted)]
            .spacing(8)
            .align_y(Alignment::Center);
        if ad.busy {
            line = line.push(small(
                "Cancel",
                AccountMsg::CancelConfirmation(crate::backend::Page::Admin),
            ));
        }
        col = col.push(line);
    }

    // Users
    let mut list = Column::new().spacing(2);
    match &ad.users {
        None => list = list.push(muted("Loading...")),
        Some(users) if users.is_empty() => list = list.push(muted("Nobody matches.")),
        Some(users) => {
            let sel = ad.selected.as_ref().map(|d| d.user.id.as_str());
            for u in users {
                list = list.push(user_row(app, u, sel == Some(u.id.as_str())));
            }
        }
    }
    col = col.push(text("Users").size(18).font(BOLD));
    col = col.push(
        text_input("Search by name, username or email", &ad.search)
            .on_input(|s| AccountMsg::Search(s).into())
            .padding(8)
            .style(theme::input(accent)),
    );
    col = col.push(card(list));

    // Selected user
    if let Some(d) = &ad.selected {
        let u = &d.user;
        let mut det = Column::new().spacing(10);
        det = det.push(
            row![
                admin_face(app, u, 48.0),
                column![
                    text(u.name.as_str()).size(18).font(BOLD),
                    muted(format!(
                        "{} - {}{}",
                        u.username,
                        u.email,
                        if u.is_admin { " - admin" } else { "" }
                    )),
                ]
                .spacing(2),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        );
        det = det.push(field(
            "Display name",
            &ad.edit.0,
            |s| AccountMsg::Edit(0, s),
            accent,
        ));
        det = det.push(field(
            "Email",
            &ad.edit.1,
            |s| AccountMsg::Edit(1, s),
            accent,
        ));
        let mut actions = Row::new()
            .spacing(8)
            .push(small("Save", AccountMsg::SaveUser));
        actions = actions.push(small(
            "Make a login link",
            AccountMsg::UserLink(u.id.clone()),
        ));
        if !u.admin_by_config {
            let (label, make) = if u.is_admin {
                ("Remove server admin", false)
            } else {
                ("Make server admin", true)
            };
            actions = actions.push(danger(
                label,
                format!("adm:{}", u.id),
                ad.armed.as_ref(),
                AccountMsg::SetAdmin(u.id.clone(), make),
            ));
        }
        if u.disabled {
            actions = actions.push(small(
                "Enable",
                AccountMsg::SetDisabled(u.id.clone(), false),
            ));
        } else {
            actions = actions.push(danger(
                "Disable",
                format!("dis:{}", u.id),
                ad.armed.as_ref(),
                AccountMsg::SetDisabled(u.id.clone(), true),
            ));
        }
        actions = actions.push(danger(
            "Delete",
            format!("del:{}", u.id),
            ad.armed.as_ref(),
            AccountMsg::DeleteUser(u.id.clone()),
        ));
        det = det.push(actions.wrap());
        if u.admin_by_config {
            det = det.push(muted("Admin (set in server config)"));
        } else if ad.armed.as_deref() == Some(&format!("adm:{}", u.id)) {
            let mine = app
                .account
                .info
                .as_ref()
                .is_some_and(|i| i.username == u.username);
            det = det.push(if u.is_admin && mine {
                warning(
                    "This removes your own server administrator status. You lose this panel at once, and only another administrator can give it back.",
                )
            } else if u.is_admin {
                warning("They lose access to this panel and to server administration.")
            } else {
                warning(
                    "They get full control over this server's users and settings. Only do this for people you trust.",
                )
            });
        }
        if let Some(shown) = &ad.link {
            det = det.push(link_card(shown, "Login link"));
        }
        det = det.push(text("Passkeys").font(SEMI));
        if d.passkeys.is_empty() {
            det = det.push(muted("None yet. A login link lets them add one."));
        }
        for p in &d.passkeys {
            det = det.push(
                row![
                    column![
                        text(p.name.as_str()),
                        muted(format!(
                            "Added {}",
                            p.created.get(..10).unwrap_or(&p.created)
                        ))
                    ]
                    .width(Length::Fill),
                    danger(
                        "Remove",
                        format!("pk:{}", p.id),
                        ad.armed.as_ref(),
                        AccountMsg::RemoveUserPasskey(u.id.clone(), p.id.clone())
                    ),
                ]
                .align_y(Alignment::Center),
            );
        }
        det = det.push(text("Sessions").font(SEMI));
        if d.sessions.is_empty() {
            det = det.push(muted("Not signed in anywhere."));
        }
        for (id, device, at) in &d.sessions {
            det = det.push(
                row![
                    column![text(device.as_str()), muted(format_ago(app.now, *at))]
                        .width(Length::Fill),
                    danger(
                        "Sign out",
                        format!("ses:{id}"),
                        ad.armed.as_ref(),
                        AccountMsg::RevokeSessions(u.id.clone(), Some(id.clone()))
                    ),
                ]
                .align_y(Alignment::Center),
            );
        }
        col = col.push(card(det));
    }

    // New user
    col = col.push(card(
        column![
            text("Create a user").font(SEMI),
            field(
                "Username",
                &ad.new_user.0,
                |s| AccountMsg::NewUser(0, s),
                accent
            ),
            field(
                "Email",
                &ad.new_user.1,
                |s| AccountMsg::NewUser(1, s),
                accent
            ),
            field(
                "Display name",
                &ad.new_user.2,
                |s| AccountMsg::NewUser(2, s),
                accent
            ),
            button(text("Create").size(13))
                .padding([6, 14])
                .on_press_maybe((!ad.busy).then_some(AccountMsg::CreateUser.into()))
                .style(theme::primary(accent)),
        ]
        .spacing(8),
    ));

    // Signup links
    let mut links = Column::new()
        .spacing(8)
        .push(text("Signup links").font(SEMI));
    links = links.push(muted(
        "Send one to a new person: they create their own account with a passkey.",
    ));
    match &ad.signup_links {
        None => links = links.push(muted("Loading...")),
        Some(list) if list.is_empty() => links = links.push(muted("No open links.")),
        Some(list) => {
            for l in list {
                links = links.push(
                    row![
                        column![
                            text(l.url.as_str()).size(13),
                            muted(format!("{} use(s) left, until {}", l.uses_left, l.expires))
                        ]
                        .width(Length::Fill),
                        small("Copy", AccountMsg::HideLink).on_press(Msg::CopyText(l.url.clone())),
                        small("Delete", AccountMsg::DeleteSignupLink(l.id.clone())),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                );
            }
        }
    }
    links = links.push(small("Make a signup link", AccountMsg::MakeSignupLink));
    col = col.push(card(links));

    // Server settings
    let mut settings = Column::new()
        .spacing(8)
        .push(text("Server settings").font(SEMI));
    match &ad.settings {
        None => settings = settings.push(muted("Loading...")),
        Some(s) => {
            settings = settings
                .push(
                    toggler(s.signups)
                        .label("Allow signups with a signup link")
                        .on_toggle(|_| AccountMsg::ToggleSignups.into()),
                )
                .push(
                    toggler(s.email_login_codes)
                        .label("Offer \"email me a login code\" at sign-in")
                        .on_toggle(|_| AccountMsg::ToggleLoginCodes.into()),
                )
                .push(text("Who may create communities").font(SEMI))
                .push(
                    row![
                        muted("People of this server:"),
                        small(
                            if s.local_creation == "admins" {
                                "Only administrators"
                            } else {
                                "Everyone"
                            },
                            AccountMsg::CycleLocal
                        ),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                )
                .push(
                    row![
                        muted("People of other servers:"),
                        small(
                            match s.foreign_creation.as_str() {
                                "everyone" => "Everyone",
                                "allowlist" => "Only listed servers",
                                _ => "Nobody",
                            },
                            AccountMsg::CycleForeign
                        ),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                )
                .extend((s.foreign_creation == "allowlist").then(|| -> El<'_> {
                    row![
                        text_input("example.org, other.example", &ad.allow_draft)
                            .on_input(|v| AccountMsg::ForeignAllow(v).into())
                            .on_submit(AccountMsg::SaveForeignAllow.into())
                            .padding(8)
                            .style(theme::input(accent)),
                        small("Save", AccountMsg::SaveForeignAllow),
                    ]
                    .spacing(8)
                    .into()
                }))
                .push(muted(if s.smtp_configured {
                    "Email is set up."
                } else {
                    "Email is not set up, so login codes cannot be sent yet."
                }));
        }
    }
    col = col.push(card(settings));
    let _ = space::horizontal();
    col.into()
}
