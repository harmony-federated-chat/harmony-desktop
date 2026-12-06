// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Rendering. Pure functions from [`App`] to widgets; no logic worth unit tests lives here.

use crate::account::AccountMsg;
use iced::advanced::text::Highlighter;
use iced::widget::image::Handle;
use iced::widget::text::Span;
use iced::widget::{
    Column, Row, button, center, column, container, image, mouse_area, opaque, rich_text, row,
    rule, scrollable, space, span, stack, svg, text, text_editor, text_input, toggler, tooltip,
};
use iced::{Alignment, Color, ContentFit, Element, Font, Length, Padding, border, font};

use crate::app::{
    App, CodeStep, Dialog, Form, Login, Msg, RailAction, Screen, SettingsTab, TIMELINE, initials,
};
use crate::backend::{
    Attachment, ChannelId, Community, CommunityId, Delivery, Folder, Message, Presence, UserId,
};
use crate::files::{self, Preview, Save};
use crate::fonts::EMOJI;
use crate::rail::{FOLDER_COLORS, MAX_FOLDERS, RailItem};
use crate::richtext::{self, Token};
use crate::state::{
    Chat, Item, Nav, format_ago, format_day, format_time, group_messages, typing_text,
};
use crate::theme::{self, ACCENT_NAMES, PresenceShape, ThemeMode};

pub(crate) type El<'a> = Element<'a, Msg>;

pub(crate) const BOLD: Font = Font {
    weight: font::Weight::Bold,
    ..crate::fonts::SANS
};
pub(crate) const SEMI: Font = Font {
    weight: font::Weight::Semibold,
    ..crate::fonts::SANS
};
/// Headings: community and channel names, dialog titles, empty states, the profile name.
pub(crate) const SERIF: Font = crate::fonts::SERIF;

pub fn view(app: &App) -> El<'_> {
    let accent = theme::accent(app.accent);
    let body: El<'_> = match &app.screen {
        Screen::Boot => center(text("Starting Harmony...").color(theme::t().text_muted)).into(),
        Screen::Login(l) => match &app.automation.device {
            Some(d) => crate::view_automation::device_sign_in(d, accent),
            None => login(l, accent),
        },
        Screen::Main => match &app.chat {
            Some(chat) if app.settings.is_some() => settings(app, chat),
            Some(chat) if app.moderation.is_some() => crate::view_moderation::screen(app, chat),
            // A device nobody approved reads nothing yet (harmony-chat §4.2.7).
            Some(_) if app.approval.state == crate::backend::Approval::Waiting => {
                crate::view_approval::waiting(app)
            }
            Some(chat) => main_view(app, chat),
            None => center(text("Loading...")).into(),
        },
    };
    let mut layers: Vec<El<'_>> = vec![body];
    if let (Some(m), Some(chat)) = (&app.rail_menu, &app.chat) {
        layers.push(rail_menu(chat, &m.item, m.y));
    }
    if let (Some(d), Some(chat)) = (&app.dialog, &app.chat) {
        layers.push(dialog(app, chat, d));
    }
    if let Some((msg, _)) = &app.toast {
        layers.push(
            container(
                mouse_area(
                    container(text(msg.as_str()).size(13))
                        .padding([8, 14])
                        .style(|_| theme::round(theme::t().danger, 8.0)(&iced::Theme::Dark)),
                )
                .on_press(Msg::DismissToast),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::End)
            .padding(24)
            .into(),
        );
    }
    stack(layers).into()
}

// ---- text with emoji and mentions ----

/// Message text as a widget. Emoji are drawn in the bundled emoji font and mentions are
/// highlighted (more strongly when they are of the viewer); text without either is plain.
fn rich<'a>(chat: &Chat, content: &str, size: f32, color: Color, _accent: Color) -> El<'a> {
    let tokens = richtext::tokenize(content);
    if tokens.iter().all(|t| matches!(t, Token::Text(_))) {
        return text(content.to_owned()).size(size).color(color).into();
    }
    let mention = |label: String, mine: bool| -> Span<'a, (), Font> {
        span(label)
            .color(if mine {
                theme::t().text
            } else {
                theme::t().text_link
            })
            .background(iced::Background::Color(if mine {
                theme::t().mention_bg
            } else {
                theme::t().accent_subtle
            }))
            .border(iced::Border {
                radius: 4.0.into(),
                ..iced::Border::default()
            })
            .padding([0, 2])
    };
    let spans: Vec<Span<'a, (), Font>> = tokens
        .into_iter()
        .map(|t| match t {
            Token::Text(t) => span(t).color(color),
            Token::Emoji(e) => span(e).font(EMOJI),
            Token::Mention(u) => {
                let mine = u == chat.me.id;
                mention(format!("@{}", chat.user_name(&u)), mine)
            }
            Token::Everyone => mention("@everyone".to_owned(), true),
        })
        .collect();
    rich_text::<(), Msg, _, _>(spans).size(size).into()
}

/// Draws the emoji of the composer in the emoji font.
struct EmojiHighlighter {
    line: usize,
}

impl Highlighter for EmojiHighlighter {
    type Settings = ();
    type Highlight = ();
    type Iterator<'a> = std::vec::IntoIter<(std::ops::Range<usize>, ())>;

    fn new((): &()) -> Self {
        Self { line: 0 }
    }
    fn update(&mut self, (): &()) {}
    fn change_line(&mut self, line: usize) {
        self.line = self.line.min(line);
    }
    fn highlight_line(&mut self, line: &str) -> Self::Iterator<'_> {
        self.line += 1;
        richtext::emoji_ranges(line)
            .into_iter()
            .map(|r| (r, ()))
            .collect::<Vec<_>>()
            .into_iter()
    }
    fn current_line(&self) -> usize {
        self.line
    }
}

// ---- small pieces ----

/// The picture of `user` (letters until it is loaded, or when there is none).
pub(crate) fn face<'a>(
    app: &App,
    chat: &Chat,
    user: &UserId,
    name: &str,
    size: f32,
    presence: Option<Presence>,
) -> El<'a> {
    let pic = chat.avatar_of(user).and_then(|id| app.images.get(id));
    avatar(pic, name, &user.0, size, presence)
}

pub(crate) fn avatar<'a>(
    pic: Option<&Handle>,
    name: &str,
    seed: &str,
    size: f32,
    presence: Option<Presence>,
) -> El<'a> {
    let face: El<'a> = if let Some(h) = pic {
        image(h.clone())
            .width(size)
            .height(size)
            .content_fit(ContentFit::Cover)
            .border_radius(size / 2.0)
            .into()
    } else {
        container(
            text(initials(name))
                .size(size * 0.4)
                .font(BOLD)
                .color(theme::INK),
        )
        .width(size)
        .height(size)
        .center_x(size)
        .center_y(size)
        .style(theme::round(theme::avatar_color(seed), size / 2.0))
        .into()
    };
    let Some(p) = presence else {
        return face;
    };
    let dot = size * 0.34;
    let badge = container(presence_mark(p, dot))
        .padding(1)
        .style(move |_| container::Style {
            background: Some(theme::t().bg_sidebar.into()),
            border: iced::Border {
                radius: f32::midpoint(dot, 2.0).into(),
                ..iced::Border::default()
            },
            ..container::Style::default()
        });
    stack![
        face,
        container(badge)
            .width(size)
            .height(size)
            .align_x(Alignment::End)
            .align_y(Alignment::End)
    ]
    .width(size)
    .height(size)
    .into()
}

/// The presence as a small shape in the presence colour (never colour alone: dot, crescent,
/// dot with a bar, hollow ring).
pub(crate) fn presence_mark<'a>(p: Presence, size: f32) -> El<'a> {
    let bytes: &'static [u8] = match theme::presence_shape(p) {
        PresenceShape::Dot => include_bytes!("../assets/icons/presence-online.svg"),
        PresenceShape::Crescent => include_bytes!("../assets/icons/presence-idle.svg"),
        PresenceShape::DotWithBar => include_bytes!("../assets/icons/presence-dnd.svg"),
        PresenceShape::Ring => include_bytes!("../assets/icons/presence-offline.svg"),
    };
    let color = theme::presence_color(p);
    svg(svg::Handle::from_memory(bytes))
        .width(size)
        .height(size)
        .style(move |_, _| svg::Style { color: Some(color) })
        .into()
}

pub(crate) fn muted<'a>(s: impl text::IntoFragment<'a>) -> iced::widget::Text<'a> {
    text(s).size(12).color(theme::t().text_muted)
}

/// An unread or mention count: the call-to-action colour, the one warm thing in the UI.
fn pill<'a>(n: u32) -> El<'a> {
    container(
        text(if n > 99 {
            "99+".to_owned()
        } else {
            n.to_string()
        })
        .size(11)
        .font(BOLD)
        .color(theme::t().text_on_cta),
    )
    .padding([1, 6])
    .style(theme::round(theme::t().cta, 9.0))
    .into()
}

fn human_size(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let b = bytes as f64;
    if b < 1024.0 {
        format!("{bytes} B")
    } else if b < 1024.0 * 1024.0 {
        format!("{:.0} KB", b / 1024.0)
    } else {
        format!("{:.1} MB", b / 1024.0 / 1024.0)
    }
}

// ---- login ----

/// The logo with the wordmark, in the colours of the theme in use.
fn lockup<'a>() -> El<'a> {
    let art: &'static [u8] = match theme::mode() {
        ThemeMode::Dark => include_bytes!("../../../assets/brand/lockup.svg"),
        ThemeMode::Light => include_bytes!("../../../assets/brand/lockup-light.svg"),
    };
    svg(svg::Handle::from_memory(art)).width(240).into()
}

fn login(l: &Login, accent: Color) -> El<'_> {
    let mut form = column![
        lockup(),
        text("Sign in to start chatting.").color(theme::t().text_muted),
        space::vertical().height(8),
    ]
    .spacing(6)
    .align_x(Alignment::Center);
    let mut sign_in = button(center(
        text(if l.busy {
            "Waiting for your browser..."
        } else {
            "Sign in"
        })
        .font(SEMI),
    ))
    .width(Length::Fill)
    .height(42)
    .style(theme::primary(accent));
    if !l.busy {
        sign_in = sign_in.on_press(Msg::SignIn);
    }
    if l.show_server {
        form = form.push(
            text_input("https://chat.example.org", &l.server)
                .on_input(Msg::ServerInput)
                .on_submit(Msg::SignIn)
                .padding(10)
                .style(theme::input(accent)),
        );
    }
    form = form.push(sign_in);
    form = form.push(
        button(
            text(if l.show_server {
                "Use the default server"
            } else {
                "Use a different server"
            })
            .size(13),
        )
        .on_press(Msg::ToggleServerField)
        .style(theme::flat(false, 6.0)),
    );
    if let Some(e) = &l.error {
        form = form.push(text(e.as_str()).size(13).color(theme::t().danger));
    }
    if l.busy {
        form = form.push(muted(
            "Finish signing in with your browser, then come back here.",
        ));
    }
    form = form.push(crate::view_automation::other_device_button(l.busy));
    form = form.push(login_invite(l, accent));
    form = form.push(login_code(l, accent));
    center(
        container(form.spacing(12).width(340))
            .padding(32)
            .style(theme::card),
    )
    .into()
}

/// "Sign in with a code from another device": the code or link made in Settings → Account of a
/// signed-in device. The browser opens the link first, then the user continues here.
fn login_code(l: &Login, accent: Color) -> El<'_> {
    let open = l.code_step != CodeStep::Closed;
    let toggle = button(
        text(if open {
            "Hide the code box"
        } else {
            "Sign in with a code from another device"
        })
        .size(13),
    )
    .on_press(Msg::LoginCodeToggle)
    .style(theme::flat(open, 6.0));
    let mut col = column![toggle].spacing(10).align_x(Alignment::Center);
    if !open {
        return col.into();
    }
    col = col.push(muted(
        "On a device where you are signed in, open Settings, Account, Add another device, and show the code. Enter the code or paste the link here.",
    ));
    let mut field = text_input("Code or https://.../lc/...", &l.code_input)
        .padding(10)
        .style(theme::input(accent));
    if l.code_step != CodeStep::Opening {
        field = field
            .on_input(Msg::LoginCodeInput)
            .on_submit(Msg::LoginCodeOpen);
    }
    col = col.push(field);
    if l.code_step == CodeStep::Opened {
        col = col.push(muted(
            "Your browser opened the link. When it shows you are signed in, press Continue.",
        ));
        let mut go = button(center(
            text(if l.busy {
                "Waiting for your browser..."
            } else {
                "Continue"
            })
            .font(SEMI),
        ))
        .width(Length::Fill)
        .height(38)
        .style(theme::primary(accent));
        if !l.busy {
            go = go.on_press(Msg::LoginCodeContinue);
        }
        col = col.push(go);
    } else {
        let mut open_link = button(center(
            text(if l.code_step == CodeStep::Opening {
                "Opening..."
            } else {
                "Open the sign-in link"
            })
            .font(SEMI),
        ))
        .width(Length::Fill)
        .height(38)
        .style(theme::secondary);
        if l.code_step == CodeStep::Entering && !l.code_input.trim().is_empty() {
            open_link = open_link.on_press(Msg::LoginCodeOpen);
        }
        col = col.push(open_link);
    }
    col.into()
}

/// "Join with an invite" below the sign-in button: paste a link, see what it is for, then
/// sign in (and join), or create an account first where the server allows it.
fn login_invite(l: &Login, accent: Color) -> El<'_> {
    let toggle = button(
        text(if l.invite_open {
            "Hide the invite"
        } else {
            "Join with an invite"
        })
        .size(13),
    )
    .on_press(Msg::LoginInviteToggle)
    .style(theme::flat(l.invite_open, 6.0));
    let mut col = column![toggle].spacing(10).align_x(Alignment::Center);
    if !l.invite_open {
        return col.into();
    }
    col = col.push(muted("Paste an invite link or code."));
    col = col.push(
        text_input("https://chat.example.org/invite/...", &l.invite_input)
            .on_input(Msg::LoginInviteInput)
            .on_submit(Msg::LoginInviteCheck)
            .padding(10)
            .style(theme::input(accent)),
    );
    let Some(info) = &l.invite else {
        let mut check = button(center(
            text(if l.invite_busy {
                "Looking..."
            } else {
                "Look at the invite"
            })
            .font(SEMI),
        ))
        .width(Length::Fill)
        .height(38)
        .style(theme::secondary);
        if !l.invite_busy && !l.invite_input.trim().is_empty() {
            check = check.on_press(Msg::LoginInviteCheck);
        }
        return col.push(check).into();
    };
    col = col.push(
        container(
            column![
                text(if info.dm { "Chat with" } else { "Join" })
                    .size(12)
                    .color(theme::t().text_muted),
                text(info.title.as_str()).size(18).font(BOLD),
                muted(info.detail.as_str()),
            ]
            .spacing(2),
        )
        .padding(12)
        .width(Length::Fill)
        .style(theme::chip),
    );
    if info.signup_available {
        col = col
            .push(
                button(center(text("Create an account").font(SEMI)))
                    .width(Length::Fill)
                    .height(38)
                    .on_press(Msg::LoginInviteSignup)
                    .style(theme::secondary),
            )
            .push(muted(
                "No account on this server yet? Create one in your browser first.",
            ));
    }
    if let Some(note) = &l.note {
        col = col.push(text(note.as_str()).size(13));
    }
    if !l.busy {
        col = col.push(
            button(center(text("Sign in and join").font(SEMI)))
                .width(Length::Fill)
                .height(42)
                .on_press(Msg::SignIn)
                .style(theme::primary(accent)),
        );
    }
    col.into()
}

// ---- main layout ----

fn main_view<'a>(app: &'a App, chat: &'a Chat) -> El<'a> {
    let accent = theme::accent(app.accent);
    let mut content = Row::new().push(rail(app, chat, accent));
    if let Some(f) = chat.rail.open_folder() {
        content = content.push(folder_column(app, chat, f, accent));
    }
    let content = content
        .push(sidebar(app, chat, accent))
        .push(main_area(app, chat, accent));
    let body: El<'a> = match crate::view_approval::banner(app) {
        Some(banner) => column![banner, content.height(Length::Fill)].into(),
        None => content.into(),
    };
    container(body).style(theme::bg(theme::t().bg_main)).into()
}

/// The icon of a community: its picture, or its first letters on a colour.
fn community_face<'a>(
    app: &App,
    c: &Community,
    size: f32,
    radius: f32,
    selected: bool,
    accent: Color,
) -> El<'a> {
    if let Some(h) = c.icon.as_deref().and_then(|id| app.images.get(id)) {
        return image(h.clone())
            .width(size)
            .height(size)
            .content_fit(ContentFit::Cover)
            .border_radius(radius)
            .into();
    }
    // The selected tile is sage in both themes (the rail stays dark), whatever the user accent.
    let _ = accent;
    let base = if selected {
        theme::t().rail_icon_selected_bg
    } else {
        theme::avatar_color(&c.id.0)
    };
    container(center(
        text(initials(&c.name))
            .size((size * 0.33).max(8.0))
            .font(BOLD)
            .color(if selected {
                theme::t().rail_icon_selected_fg
            } else {
                theme::INK
            }),
    ))
    .width(size)
    .height(size)
    .style(theme::round(base, radius))
    .into()
}

/// Where the menu of the `i`th rail slot goes (the rail is laid out in fixed steps).
fn slot_y(first: f32, i: usize) -> f32 {
    first + 56.0 * f32::from(u16::try_from(i).unwrap_or(0))
}

fn rgb(c: [u8; 3]) -> Color {
    Color::from_rgb8(c[0], c[1], c[2])
}

/// The icon of a folder: a tab and a body with the first four communities as a small grid.
fn folder_face<'a>(app: &App, chat: &Chat, f: &Folder, open: bool) -> El<'a> {
    let tint = f.color.map_or(theme::t().bg_selected, rgb);
    let tint = if open { tint } else { tint.scale_alpha(0.7) };
    let cell = |slot: usize| -> El<'a> {
        let Some(c) = f
            .communities
            .get(slot)
            .and_then(|id| chat.communities.iter().find(|c| &c.id == id))
        else {
            return space::horizontal().width(17).height(17).into();
        };
        community_face(app, c, 17.0, 5.0, false, tint)
    };
    let grid = column![
        row![cell(0), cell(1)].spacing(3),
        row![cell(2), cell(3)].spacing(3)
    ]
    .spacing(3);
    let tab = container(space::horizontal())
        .width(22)
        .height(7)
        .style(move |_| container::Style {
            background: Some(tint.into()),
            border: iced::Border {
                radius: border::Radius {
                    top_left: 5.0,
                    top_right: 5.0,
                    bottom_right: 0.0,
                    bottom_left: 0.0,
                },
                ..iced::Border::default()
            },
            ..container::Style::default()
        });
    column![
        tab,
        container(grid)
            .width(48)
            .height(41)
            .center_x(48)
            .center_y(41)
            .style(move |_| container::Style {
                background: Some(tint.into()),
                border: iced::Border {
                    radius: border::Radius {
                        top_left: 0.0,
                        top_right: 8.0,
                        bottom_right: 8.0,
                        bottom_left: 8.0,
                    },
                    ..iced::Border::default()
                },
                ..container::Style::default()
            })
    ]
    .into()
}

fn folder_title(chat: &Chat, f: &Folder) -> String {
    f.name.clone().unwrap_or_else(|| {
        let n = chat
            .rail
            .entries()
            .iter()
            .filter_map(|e| match e {
                crate::backend::RailEntry::Folder(x) => Some(&x.id),
                crate::backend::RailEntry::Community(_) => None,
            })
            .position(|id| *id == f.id)
            .map_or(1, |p| p + 1);
        format!("Folder {n}")
    })
}

/// One place of the rail: the icon between the marker and the badge, with a tooltip. Press,
/// drag onto another one and release to drop; right click opens the menu at `y`.
#[allow(clippy::too_many_arguments)]
fn rail_slot<'a>(
    app: &App,
    face: El<'a>,
    item: RailItem,
    tip: String,
    selected: bool,
    unread: bool,
    mentions: u32,
    y: f32,
) -> El<'a> {
    let marker_h = if selected {
        28.0
    } else if unread {
        8.0
    } else {
        0.0
    };
    let marker = container(
        container(space::horizontal())
            .width(4)
            .height(marker_h)
            .style(theme::round(theme::t().rail_icon_hover, 2.0)),
    )
    .width(12)
    .height(48)
    .align_y(Alignment::Center);
    let target = app.drag.is_some()
        && app.drag.as_ref() != Some(&item)
        && app.drag_over.as_ref() == Some(&item);
    let framed = container(face)
        .width(48)
        .height(48)
        .style(move |_| container::Style {
            border: iced::Border {
                color: if target {
                    Color::WHITE
                } else {
                    Color::TRANSPARENT
                },
                width: if target { 2.0 } else { 0.0 },
                radius: 14.0.into(),
            },
            ..container::Style::default()
        });
    let mut stacked = stack![row![marker, framed].align_y(Alignment::Center)];
    if mentions > 0 {
        stacked = stacked.push(
            container(pill(mentions))
                .width(72)
                .height(48)
                .padding(Padding {
                    right: 4.0,
                    ..Padding::ZERO
                })
                .align_x(Alignment::End)
                .align_y(Alignment::End),
        );
    }
    let slot = mouse_area(container(stacked).width(72).height(48))
        .on_press(Msg::RailPress(item.clone()))
        .on_enter(Msg::RailEnter(item.clone()))
        .on_release(Msg::RailRelease(item.clone()))
        .on_right_press(Msg::RailMenu(item, y));
    tooltip(
        slot,
        container(text(tip).size(12))
            .padding([4, 8])
            .style(theme::round(theme::t().bg_panel, 6.0)),
        tooltip::Position::Right,
    )
    .into()
}

fn rail<'a>(app: &'a App, chat: &'a Chat, accent: Color) -> El<'a> {
    let home_selected = matches!(chat.nav, Nav::Home | Nav::Dm(_));
    let home_unread = chat.dm_unread_total();
    let mut col = Column::new()
        .spacing(8)
        .align_x(Alignment::Center)
        .padding([10, 0]);
    col = col.push(rail_button(
        home_selected,
        (home_unread > 0 && !home_selected).then_some(0),
        home_unread,
        Msg::GoHome,
        theme::rail_tile(),
    ));
    col = col.push(container(rule::horizontal(2)).width(32));
    for (i, entry) in chat.rail.entries().iter().enumerate() {
        let y = slot_y(86.0, i);
        match entry {
            crate::backend::RailEntry::Community(id) => {
                let Some(c) = chat.communities.iter().find(|c| &c.id == id) else {
                    continue;
                };
                col = col.push(community_slot(app, chat, c, accent, y));
            }
            crate::backend::RailEntry::Folder(f) => {
                let open = chat.rail.open_folder().is_some_and(|o| o.id == f.id);
                let (unread, mentions) = chat.folder_badge(f);
                col = col.push(rail_slot(
                    app,
                    folder_face(app, chat, f, open),
                    RailItem::Folder(f.id.clone()),
                    folder_title(chat, f),
                    open,
                    unread > 0,
                    mentions,
                    y,
                ));
            }
        }
    }
    col = col.push(
        button(center(text("+").size(24).color(theme::t().success)))
            .width(48)
            .height(48)
            .on_press(Msg::OpenDialog(Dialog::Add))
            .style(theme::rail(false, theme::rail_tile(), accent)),
    );
    // The empty space below the items (and between them) takes a drop: last place in the rail.
    let backdrop = mouse_area(
        container(space::horizontal())
            .width(72)
            .height(Length::Fill),
    )
    .on_release(Msg::RailReleaseEnd);
    container(stack![backdrop, scrollable(col).height(Length::Fill)])
        .width(72)
        .height(Length::Fill)
        .style(theme::bg(theme::rail_bg()))
        .into()
}

fn community_slot<'a>(app: &App, chat: &Chat, c: &Community, accent: Color, y: f32) -> El<'a> {
    let selected = chat.current_community() == Some(&c.id);
    let (unread, mentions) = chat.community_badge(&c.id);
    let radius = if selected { 14.0 } else { 24.0 };
    rail_slot(
        app,
        community_face(app, c, 48.0, radius, selected, accent),
        RailItem::Community(c.id.clone()),
        c.name.clone(),
        selected,
        unread > 0 && !selected,
        mentions,
        y,
    )
}

/// The second column next to the rail: the communities of the open folder.
fn folder_column<'a>(app: &'a App, chat: &'a Chat, f: &'a Folder, accent: Color) -> El<'a> {
    let mut col = Column::new()
        .spacing(8)
        .align_x(Alignment::Center)
        .padding([10, 0]);
    col = col.push(
        container(
            text(folder_title(chat, f))
                .size(11)
                .font(BOLD)
                .color(theme::t().text_muted),
        )
        .width(72)
        .padding([0, 4])
        .center_x(72),
    );
    col = col.push(container(rule::horizontal(2)).width(32));
    for (j, id) in f.communities.iter().enumerate() {
        let Some(c) = chat.communities.iter().find(|c| &c.id == id) else {
            continue;
        };
        col = col.push(community_slot(app, chat, c, accent, slot_y(96.0, j)));
    }
    row![
        container(scrollable(col).height(Length::Fill))
            .width(72)
            .height(Length::Fill)
            .style(theme::bg(theme::t().bg_sidebar)),
        rule::vertical(1)
    ]
    .into()
}

fn menu_item<'a>(label: impl text::IntoFragment<'a>, msg: Msg) -> El<'a> {
    button(text(label).size(13))
        .width(Length::Fill)
        .padding([6, 12])
        .on_press(msg)
        .style(theme::flat(false, 6.0))
        .into()
}

/// The context menu of a rail item, over everything else.
fn rail_menu<'a>(chat: &'a Chat, item: &RailItem, y: f32) -> El<'a> {
    let mut col = Column::new().spacing(2).width(210);
    match item {
        RailItem::Community(c) => {
            let current = chat.rail.folder_of(c).map(|f| f.id.clone());
            if chat.rail.folder_count() < MAX_FOLDERS {
                col = col.push(menu_item(
                    "New folder",
                    Msg::RailAction(RailAction::NewFolder(c.clone())),
                ));
            }
            for e in chat.rail.entries() {
                if let crate::backend::RailEntry::Folder(f) = e
                    && Some(&f.id) != current.as_ref()
                {
                    col = col.push(menu_item(
                        format!("Add to {}", folder_title(chat, f)),
                        Msg::RailAction(RailAction::AddTo(c.clone(), f.id.clone())),
                    ));
                }
            }
            if current.is_some() {
                col = col.push(menu_item(
                    "Remove from folder",
                    Msg::RailAction(RailAction::RemoveFromFolder(c.clone())),
                ));
            }
        }
        RailItem::Folder(f) => {
            col = col.push(menu_item(
                "Rename...",
                Msg::RailAction(RailAction::Rename(f.clone())),
            ));
            let mut swatches = Row::new().spacing(6).padding([4, 12]);
            for color in FOLDER_COLORS {
                swatches = swatches.push(
                    button(space::horizontal())
                        .width(20)
                        .height(20)
                        .on_press(Msg::RailAction(RailAction::Color(f.clone(), Some(color))))
                        .style(theme::rail(false, rgb(color), rgb(color))),
                );
            }
            col = col.push(container(swatches));
            col = col.push(menu_item(
                "No colour",
                Msg::RailAction(RailAction::Color(f.clone(), None)),
            ));
        }
    }
    col = col.push(menu_item(
        "Move up",
        Msg::RailAction(RailAction::Move(item.clone(), -1)),
    ));
    col = col.push(menu_item(
        "Move down",
        Msg::RailAction(RailAction::Move(item.clone(), 1)),
    ));
    if let RailItem::Folder(f) = item {
        col = col.push(menu_item(
            "Dissolve folder",
            Msg::RailAction(RailAction::Dissolve(f.clone())),
        ));
    }
    stack![
        mouse_area(
            container(space::horizontal())
                .width(Length::Fill)
                .height(Length::Fill)
        )
        .on_press(Msg::CloseRailMenu)
        .on_right_press(Msg::CloseRailMenu),
        container(container(col).padding(6).style(theme::card)).padding(Padding {
            // Next to the rail, and next to the folder column when that is open.
            left: if chat.rail.open_folder().is_some() {
                154.0
            } else {
                78.0
            },
            top: y.max(8.0),
            ..Padding::ZERO
        }),
    ]
    .into()
}

/// The home tile: the bubble-wave direct messages icon (ink on the selected tile).
fn rail_button<'a>(
    selected: bool,
    dot: Option<u8>,
    badge: u32,
    on_press: Msg,
    base: Color,
) -> El<'a> {
    let art: &'static [u8] = if selected {
        include_bytes!("../../../assets/brand/icon-dm-selected.svg")
    } else {
        include_bytes!("../../../assets/brand/icon-dm.svg")
    };
    let icon = button(center(
        svg(svg::Handle::from_memory(art)).width(28).height(28),
    ))
    .width(48)
    .height(48)
    .on_press(on_press)
    .style(theme::rail(
        selected,
        base,
        theme::t().rail_icon_selected_bg,
    ));
    let marker_h = if selected {
        28.0
    } else if dot.is_some() {
        8.0
    } else {
        0.0
    };
    let marker = container(
        container(space::horizontal())
            .width(4)
            .height(marker_h)
            .style(theme::round(theme::t().rail_icon_hover, 2.0)),
    )
    .width(12)
    .height(48)
    .align_y(Alignment::Center);
    let mut stacked = stack![row![marker, icon].align_y(Alignment::Center)];
    if badge > 0 {
        stacked = stacked.push(
            container(container(pill(badge)).style(|_| container::Style::default()))
                .width(72)
                .height(48)
                .padding(Padding {
                    right: 4.0,
                    ..Padding::ZERO
                })
                .align_x(Alignment::End)
                .align_y(Alignment::End),
        );
    }
    container(stacked).width(72).height(48).into()
}

fn sidebar<'a>(app: &'a App, chat: &'a Chat, accent: Color) -> El<'a> {
    let list: El<'a> = match &chat.nav {
        Nav::Home | Nav::Dm(_) => dm_list(app, chat),
        Nav::Channel(g, _) => channel_list(chat, g, accent),
    };
    container(column![list, user_panel(app, chat, accent)])
        .width(244)
        .height(Length::Fill)
        .style(theme::bg(theme::t().bg_sidebar))
        .into()
}

fn section_title<'a>(s: &str) -> El<'a> {
    text(s.to_uppercase())
        .size(11)
        .font(BOLD)
        .color(theme::t().text_faint)
        .into()
}

fn dm_list<'a>(app: &App, chat: &'a Chat) -> El<'a> {
    let mut col = Column::new().spacing(2).padding([0, 8]);
    if !app.dm_requests.is_empty() {
        let waiting = app.dm_requests.iter().filter(|r| !r.ignored).count();
        let mut label = row![
            text("Message requests")
                .size(14)
                .font(BOLD)
                .width(Length::Fill)
        ]
        .align_y(Alignment::Center);
        if waiting > 0 {
            label = label.push(pill(u32::try_from(waiting).unwrap_or(u32::MAX)));
        }
        col = col.push(
            button(label)
                .width(Length::Fill)
                .padding([8, 10])
                .on_press(Msg::OpenDialog(Dialog::DmRequests))
                .style(theme::secondary),
        );
    }
    col = col.push(container(section_title("Direct messages")).padding([6, 8]));
    for d in &chat.dms {
        let selected = chat.nav == Nav::Dm(d.id.clone());
        let first = d.participants.first();
        let face = if d.is_group() {
            avatar(None, &d.title(), &d.id.0, 32.0, None)
        } else if let Some(u) = first {
            face(
                app,
                chat,
                &u.id,
                &u.name,
                32.0,
                Some(chat.presence_of(&u.id)),
            )
        } else {
            avatar(None, "?", "?", 32.0, None)
        };
        let sub = if d.is_group() {
            format!("{} members", d.participants.len() + 1)
        } else {
            String::new()
        };
        let mut label = column![
            text(d.title())
                .size(14)
                .font(if d.unread > 0 { BOLD } else { Font::DEFAULT })
                .color(if d.unread > 0 || selected {
                    theme::t().text
                } else {
                    theme::t().text_muted
                })
        ];
        if !sub.is_empty() {
            label = label.push(text(sub).size(11).color(theme::t().text_faint));
        }
        let mut r = row![face, label.width(Length::Fill)]
            .spacing(10)
            .align_y(Alignment::Center);
        if d.unread > 0 {
            r = r.push(pill(d.unread));
        }
        col = col.push(
            button(r)
                .width(Length::Fill)
                .padding([5, 8])
                .on_press(Msg::SelectDm(d.id.clone()))
                .style(theme::flat(selected, 6.0)),
        );
    }
    column![
        container(text("Messages").size(15).font(BOLD))
            .padding([14, 16])
            .width(Length::Fill),
        rule::horizontal(1),
        scrollable(col).height(Length::Fill)
    ]
    .height(Length::Fill)
    .into()
}

fn channel_list<'a>(chat: &'a Chat, g: &'a CommunityId, accent: Color) -> El<'a> {
    let Some(detail) = chat.detail(g) else {
        return container(muted("Loading..."))
            .padding(16)
            .height(Length::Fill)
            .into();
    };
    let actions = row![
        button(text("Settings").size(12))
            .padding([3, 8])
            .on_press(Msg::OpenDialog(Dialog::CommunitySettings(
                g.clone(),
                Form::default()
            )))
            .style(theme::flat(false, 6.0)),
        button(text("Invite").size(12))
            .padding([3, 8])
            .on_press(Msg::OpenDialog(Dialog::Invite(g.clone(), None)))
            .style(theme::secondary),
    ]
    .extend(detail.perms.any().then(|| {
        Element::from(
            button(text("Moderate").size(12))
                .padding([3, 8])
                .on_press(crate::moderation::ModMsg::Open(g.clone()).into())
                .style(theme::flat(false, 6.0)),
        )
    }))
    .spacing(4)
    .align_y(Alignment::Center);
    // The name gets its own line so long names aren't squeezed by the buttons.
    let header = column![
        text(detail.community.name.as_str())
            .size(17)
            .font(SERIF)
            .width(Length::Fill),
        actions,
    ]
    .spacing(6);
    let mut col = Column::new().spacing(1).padding([0, 8]);
    for cat in &detail.categories {
        let collapsed = chat.is_collapsed(&cat.id);
        col = col.push(
            row![
                button(
                    text(format!(
                        "{}  {}",
                        if collapsed { "▸" } else { "▾" },
                        cat.name.to_uppercase()
                    ))
                    .size(11)
                    .font(BOLD)
                    .color(theme::t().text_faint)
                )
                .width(Length::Fill)
                .padding([8, 6])
                .on_press(Msg::ToggleCategory(cat.id.clone()))
                .style(theme::flat(false, 4.0)),
            ]
            .extend(detail.perms.manage_channels.then(|| {
                Element::from(
                    button(text("+").size(14).color(theme::t().text_faint))
                        .padding([2, 8])
                        .on_press(Msg::OpenDialog(Dialog::NewChannel(
                            g.clone(),
                            Form::default(),
                        )))
                        .style(theme::flat(false, 4.0)),
                )
            }))
            .align_y(Alignment::Center),
        );
        for ch in &cat.channels {
            let selected = chat.nav == Nav::Channel(g.clone(), ch.id.clone());
            // Collapsed categories still show channels that need attention.
            if collapsed && !selected && ch.unread == 0 {
                continue;
            }
            let strong = ch.unread > 0 || selected;
            let mut r = row![
                text("#").size(16).color(theme::t().text_faint),
                text(ch.name.as_str())
                    .size(14)
                    .font(if ch.unread > 0 { BOLD } else { Font::DEFAULT })
                    .color(if strong {
                        theme::t().text
                    } else {
                        theme::t().text_muted
                    })
                    .width(Length::Fill),
            ]
            .spacing(8)
            .align_y(Alignment::Center);
            if ch.mentions > 0 {
                r = r.push(pill(ch.mentions));
            } else if ch.unread > 0 {
                r = r.push(
                    container(space::horizontal())
                        .width(8)
                        .height(8)
                        .style(theme::round(theme::t().text, 4.0)),
                );
            }
            col = col.push(
                button(r)
                    .width(Length::Fill)
                    .padding([5, 10])
                    .on_press(Msg::SelectChannel(g.clone(), ch.id.clone()))
                    .style(theme::flat(selected, 6.0)),
            );
        }
    }
    let _ = accent;
    column![
        container(header).padding([10, 16]).width(Length::Fill),
        rule::horizontal(1),
        scrollable(col).height(Length::Fill)
    ]
    .height(Length::Fill)
    .into()
}

fn user_panel<'a>(app: &'a App, chat: &'a Chat, accent: Color) -> El<'a> {
    let me = &chat.me;
    let status = me
        .status
        .clone()
        .unwrap_or_else(|| me.presence.label().to_owned());
    let _ = accent;
    container(
        row![
            face(app, chat, &me.id, &me.name, 36.0, Some(me.presence)),
            column![
                text(me.name.as_str()).size(14).font(BOLD),
                text(status).size(11).color(theme::t().text_muted)
            ]
            .width(Length::Fill),
            button(text("Settings").size(12))
                .padding([5, 9])
                .on_press(Msg::OpenSettings)
                .style(theme::secondary),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .padding(10)
    .width(Length::Fill)
    .style(theme::bg(theme::t().bg_panel))
    .id_hint(app)
    .into()
}

trait IdHint<'a> {
    fn id_hint(self, app: &App) -> Self;
}
impl<'a> IdHint<'a> for iced::widget::Container<'a, Msg> {
    fn id_hint(self, _: &App) -> Self {
        self
    }
}

fn main_area<'a>(app: &'a App, chat: &'a Chat, accent: Color) -> El<'a> {
    let Some(channel) = chat.current_channel().filter(|c| !c.0.is_empty()) else {
        return container(center(
            column![
                text("Pick a conversation").size(20).font(SERIF),
                muted("Choose a channel or a direct message to get started.")
            ]
            .spacing(6)
            .align_x(Alignment::Center),
        ))
        .width(Length::Fill)
        .into();
    };
    let (title, topic, is_dm) = match &chat.nav {
        Nav::Channel(_, c) => {
            let ch = chat.channel(c);
            (
                format!("# {}", ch.map_or("", |c| c.name.as_str())),
                ch.map(|c| c.topic.clone()).unwrap_or_default(),
                false,
            )
        }
        Nav::Dm(c) => (
            chat.dm(c)
                .map(crate::backend::DmChannel::title)
                .unwrap_or_default(),
            String::new(),
            true,
        ),
        Nav::Home => (String::new(), String::new(), true),
    };
    let dm_person = match &chat.nav {
        Nav::Dm(c) => chat
            .dm(c)
            .filter(|d| !d.is_group())
            .and_then(|d| d.participants.first())
            .map(|u| u.id.clone()),
        _ => None,
    };
    let title_el: El<'_> = match dm_person {
        Some(u) => button(text(title).size(18).font(SERIF))
            .padding(0)
            .on_press(Msg::OpenProfile(u))
            .style(theme::flat(false, 0.0))
            .into(),
        None => text(title).size(18).font(SERIF).into(),
    };
    let mut head = row![title_el].spacing(12).align_y(Alignment::Center);
    if !topic.is_empty() {
        head = head.push(text("|").color(theme::t().text_faint));
        head = head.push(text(topic).size(13).color(theme::t().text_muted));
    }
    head = head.push(space::horizontal());
    if let Nav::Dm(c) = &chat.nav {
        head = head.push(
            button(text("Persona").size(12))
                .padding([5, 10])
                .on_press(Msg::AskPersona(crate::app::PersonaFor::Dm(c.clone())))
                .style(theme::flat(false, 6.0)),
        );
    }
    head = head.push(
        button(text("Search  Ctrl+K").size(12).color(theme::t().text_muted))
            .padding([5, 10])
            .on_press(Msg::OpenDialog(Dialog::Switcher {
                query: String::new(),
                selected: 0,
            }))
            .style(theme::secondary),
    );
    if let Nav::Dm(c) = &chat.nav {
        head = head.push(crate::view_receipts::dm_button(chat, c));
    }
    head = head.push(crate::view_expressions::header_button(app, chat, channel));
    if !is_dm {
        head = head.push(
            button(
                text(if app.show_members {
                    "Hide members"
                } else {
                    "Show members"
                })
                .size(12),
            )
            .padding([5, 10])
            .on_press(Msg::ToggleMembers)
            .style(theme::flat(app.show_members, 6.0)),
        );
    }
    let header = container(head)
        .padding([10, 16])
        .width(Length::Fill)
        .height(52)
        .align_y(Alignment::Center);

    let mut timeline_col = column![].width(Length::Fill);
    let notes = chat.status_notes();
    if !notes.is_empty() {
        timeline_col = timeline_col.push(status_banner(&notes));
    }
    let timeline_col = timeline_col
        .push(timeline(app, chat, channel, accent))
        .push(composer(app, chat, channel, accent));
    let mut body = row![
        stack![
            timeline_col,
            mention_layer(app, chat),
            crate::view_expressions::picker_layer(app, chat)
        ]
        .width(Length::Fill)
    ];
    if app.pins_open {
        body = body.push(crate::view_expressions::pins_panel(app, chat, channel));
    }
    if app.show_members && !is_dm {
        if let Some(g) = chat.current_community() {
            body = body.push(members(app, chat, g));
        }
    }
    column![header, rule::horizontal(1), body.height(Length::Fill)]
        .width(Length::Fill)
        .into()
}

/// A calm strip above the conversation: what is limited right now and why (core §11).
fn status_banner<'a>(notes: &[String]) -> El<'a> {
    let mut col = column![].spacing(2);
    for note in notes {
        col = col.push(text(note.clone()).size(13).color(theme::t().text));
    }
    container(col)
        .padding([8, 16])
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(iced::Color {
                a: 0.18,
                ..theme::t().warning
            })),
            border: iced::Border {
                color: theme::t().warning,
                width: 0.0,
                radius: 0.0.into(),
            },
            ..container::Style::default()
        })
        .into()
}

// ---- timeline ----

fn timeline<'a>(app: &'a App, chat: &'a Chat, channel: &'a ChannelId, accent: Color) -> El<'a> {
    let Some(tl) = chat.timeline(channel).filter(|t| t.loaded) else {
        return container(center(muted("Loading messages...")))
            .height(Length::Fill)
            .into();
    };
    let mut col = Column::new().spacing(0).padding([12, 0]);
    if tl.loading_older {
        col = col.push(
            container(muted("Loading older messages..."))
                .center_x(Length::Fill)
                .padding(8),
        );
    } else if !tl.has_more {
        let name = match &chat.nav {
            Nav::Channel(_, c) => chat
                .channel(c)
                .map_or(String::new(), |c| format!("#{}", c.name)),
            Nav::Dm(c) => chat
                .dm(c)
                .map(crate::backend::DmChannel::title)
                .unwrap_or_default(),
            Nav::Home => String::new(),
        };
        col = col.push(
            container(
                column![
                    text(format!("Welcome to {name}")).size(22).font(SERIF),
                    muted("This is the start of the conversation.")
                ]
                .spacing(4),
            )
            .padding([16, 20]),
        );
    }
    let today = crate::state::day_number(app.now, app.tz_offset_min);
    let readers = chat.readers_under(channel);
    for item in group_messages(&tl.messages, app.tz_offset_min) {
        match item {
            Item::Day(d) => {
                col = col.push(
                    container(
                        row![
                            rule::horizontal(1),
                            text(format_day(d, today))
                                .size(11)
                                .font(BOLD)
                                .color(theme::t().text_muted),
                            rule::horizontal(1)
                        ]
                        .spacing(10)
                        .align_y(Alignment::Center),
                    )
                    .padding([10, 20]),
                );
            }
            Item::Message { index, header } => {
                let m = &tl.messages[index];
                col = col.push(message(
                    app,
                    chat,
                    m,
                    header,
                    accent,
                    readers.get(&m.id).map(Vec::as_slice),
                ));
            }
        }
    }
    scrollable(col)
        .id(TIMELINE)
        .anchor_bottom()
        .on_scroll(Msg::Scrolled)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn message<'a>(
    app: &'a App,
    chat: &'a Chat,
    m: &'a Message,
    header: bool,
    accent: Color,
    readers: Option<&[crate::receipts::Reader]>,
) -> El<'a> {
    let hovered = app.hovered.as_ref() == Some(&m.id);
    let pinned = chat.is_pinned(&m.channel, &m.id);
    let gutter = 56.0;
    let name_color = chat
        .current_community()
        .and_then(|g| chat.role_color(g, &m.author))
        .map_or(theme::t().text, |[r, g, b]| {
            theme::readable(Color::from_rgb8(r, g, b), theme::t().bg_main)
        });

    let mut body = Column::new().spacing(3).width(Length::Fill);
    if let Some(r) = &m.reply_to {
        body = body.push(
            row![
                text("↳").size(13).color(theme::t().text_faint),
                text(chat.user_name(&r.author))
                    .size(12)
                    .font(BOLD)
                    .color(theme::t().text_muted),
                text(r.snippet.as_str())
                    .size(12)
                    .color(theme::t().text_faint),
            ]
            .spacing(6),
        );
    }
    if header {
        let mut h = row![
            button(
                text(chat.user_name(&m.author))
                    .size(14)
                    .font(BOLD)
                    .color(name_color)
            )
            .padding(0)
            .on_press(Msg::OpenProfile(m.author.clone()))
            .style(theme::flat(false, 0.0)),
            text(format_time(m.timestamp, app.tz_offset_min))
                .size(11)
                .color(theme::t().text_faint),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        if chat.user(&m.author).is_some_and(|u| u.bot) {
            h = h.push(crate::view_profile::chip("BOT", accent));
        }
        if let Some(p) = chat.user(&m.author).and_then(|u| u.persona.as_ref()) {
            h = h.push(crate::view_profile::chip(
                format!("persona {}", p.pid),
                accent,
            ));
        }
        if m.edited {
            h = h.push(text("(edited)").size(11).color(theme::t().text_faint));
        }
        if pinned {
            h = h.push(pin_mark());
        }
        body = body.push(h);
    }
    if let Some(s) = &m.sticker {
        let label = chat.sticker(s).map_or("sticker", |x| x.name.as_str());
        body = body.push(crate::view_expressions::picture(app, s, label, 140.0));
    }
    match &m.delivery {
        Delivery::Problem(reason) => {
            body = body.push(
                text(format!("[!] {reason}"))
                    .size(13)
                    .color(theme::t().warning),
            );
        }
        _ if !m.content.is_empty() => {
            let color = if m.delivery == Delivery::Sending {
                theme::t().text_faint
            } else {
                theme::t().text
            };
            let ctx = crate::mdview::Ctx {
                chat,
                images: &app.images,
                message: &m.id,
                revealed: &app.revealed,
                size: 14.0,
                color,
                accent,
            };
            let mut line = row![crate::mdview::render(&ctx, &m.content)];
            if m.edited && !header {
                line = line.push(text(" (edited)").size(11).color(theme::t().text_faint));
            }
            body = body.push(line);
        }
        _ => {}
    }
    if m.delivery == Delivery::Unverified {
        body = body.push(
            text("unverified for now")
                .size(11)
                .color(theme::t().warning),
        );
    }
    if let Delivery::Failed(reason) = &m.delivery {
        body = body.push(
            row![
                text(format!("Not sent: {reason}"))
                    .size(12)
                    .color(theme::t().danger),
                button(text("Retry").size(12))
                    .padding([2, 8])
                    .on_press(Msg::Retry(m.id.clone()))
                    .style(theme::secondary),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    }
    if !m.attachments.is_empty() {
        let mut items = Column::new().spacing(6);
        let mut chips = Row::new().spacing(6);
        for a in &m.attachments {
            if files::is_image(&a.mime) && !a.id.is_empty() {
                items = items.push(image_attachment(app, a));
            } else {
                chips = chips.push(file_chip(app, a, accent));
            }
        }
        body = body.push(items).push(chips.wrap());
    }
    if !m.reactions.is_empty() {
        let mut rs = Row::new().spacing(6);
        for r in &m.reactions {
            let mine = r.users.contains(&chat.me.id);
            let chip = button(
                row![
                    crate::view_expressions::reaction_face(app, chat, &r.emoji, 18.0),
                    text(format!(" {}", r.users.len())).size(13),
                ]
                .align_y(Alignment::Center),
            )
            .padding([2, 8])
            .on_press(Msg::React(m.id.clone(), r.emoji.clone()))
            .style(move |_, status| {
                let hot = matches!(status, button::Status::Hovered);
                iced::widget::button::Style {
                    background: Some(
                        if mine {
                            theme::with_alpha(accent, 0.22)
                        } else if hot {
                            theme::t().bg_selected
                        } else {
                            theme::t().bg_raised
                        }
                        .into(),
                    ),
                    text_color: theme::t().text,
                    border: iced::Border {
                        color: if mine { accent } else { theme::t().bg_raised },
                        width: 1.0,
                        radius: 10.0.into(),
                    },
                    ..iced::widget::button::Style::default()
                }
            });
            let who = chat.reactor_names(r);
            let tip = container(if who.is_empty() {
                text("Nobody").size(12).into()
            } else {
                rich(
                    chat,
                    &format!(
                        "{who} reacted with {}",
                        crate::expressions::emoji_label(&r.emoji)
                    ),
                    12.0,
                    theme::t().text,
                    accent,
                )
            })
            .padding([4, 8])
            .style(theme::card);
            rs = rs.push(
                tooltip(
                    mouse_area(chip).on_enter(Msg::ReactionHover(m.id.clone(), r.emoji.clone())),
                    tip,
                    tooltip::Position::Top,
                )
                .gap(4),
            );
        }
        body = body.push(rs.wrap());
    }
    if let Some(readers) = readers {
        body = body.push(crate::view_receipts::row_under(app, chat, &m.id, readers));
    }

    let left: El<'a> = if header {
        container(
            button(face(
                app,
                chat,
                &m.author,
                &chat.user_name(&m.author),
                40.0,
                None,
            ))
            .padding(0)
            .on_press(Msg::OpenProfile(m.author.clone()))
            .style(theme::flat(false, 20.0)),
        )
        .width(gutter)
        .padding(Padding {
            left: 16.0,
            ..Padding::ZERO
        })
        .into()
    } else {
        let t: El<'a> = if hovered {
            text(format_time(m.timestamp, app.tz_offset_min))
                .size(10)
                .color(theme::t().text_faint)
                .into()
        } else if pinned {
            pin_mark()
        } else {
            space::horizontal().into()
        };
        container(t)
            .width(gutter)
            .padding(Padding {
                left: 16.0,
                ..Padding::ZERO
            })
            .align_x(Alignment::Start)
            .into()
    };
    let row_ = row![left, body].spacing(0).width(Length::Fill);
    let row_pad = Padding {
        top: if header { 6.0 } else { 1.0 },
        bottom: 1.0,
        right: 20.0,
        left: 0.0,
    };
    let base = container(row_)
        .padding(row_pad)
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: hovered.then(|| theme::t().bg_hover.scale_alpha(0.55).into()),
            ..container::Style::default()
        });

    let mut layered = stack![base];
    if hovered && m.delivery != Delivery::Sending {
        layered = layered.push(
            container(toolbar(chat, m))
                .width(Length::Fill)
                .align_x(Alignment::End)
                .padding(Padding {
                    right: 24.0,
                    top: 0.0,
                    ..Padding::ZERO
                }),
        );
    }
    mouse_area(layered)
        .on_enter(Msg::Hover(Some(m.id.clone())))
        .on_exit(Msg::Unhover(m.id.clone()))
        .into()
}

/// The small pin that marks a pinned message.
fn pin_mark<'a>() -> El<'a> {
    tooltip(
        text("\u{1F4CC}").font(EMOJI).size(11).color(theme::t().text_faint),
        container(text("Pinned").size(12)).padding([4, 8]).style(theme::card),
        tooltip::Position::Top,
    )
    .gap(2)
    .into()
}

/// A picture in the timeline: a thumbnail that opens full size.
fn image_attachment<'a>(app: &'a App, a: &'a Attachment) -> El<'a> {
    match app.files.preview(&a.id) {
        Some(Preview::Ready(handle)) => button(
            image(handle.clone())
                .width(Length::Shrink)
                .height(Length::Shrink)
                .content_fit(ContentFit::ScaleDown)
                .border_radius(8.0),
        )
        .padding(0)
        .on_press(Msg::ViewImage(a.clone()))
        .style(theme::flat(false, 8.0))
        .into(),
        Some(Preview::Failed(e)) => container(
            column![
                text(a.name.as_str()).size(13),
                text(format!("Could not load the picture: {e}"))
                    .size(12)
                    .color(theme::t().danger),
                button(text("Try again").size(12))
                    .padding([2, 8])
                    .on_press(Msg::ViewImage(a.clone()))
                    .style(theme::secondary),
            ]
            .spacing(4),
        )
        .padding([6, 10])
        .style(theme::chip)
        .into(),
        // Not asked for (too large, or not yet) or on its way.
        other => {
            let loading = matches!(other, Some(Preview::Loading));
            container(
                row![
                    text(a.name.as_str()).size(13),
                    text(human_size(a.size))
                        .size(11)
                        .color(theme::t().text_faint),
                    if loading {
                        muted("Loading...").size(12).into()
                    } else {
                        El::from(
                            button(text("Show").size(12))
                                .padding([2, 8])
                                .on_press(Msg::ViewImage(a.clone()))
                                .style(theme::secondary),
                        )
                    },
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding([6, 10])
            .style(theme::chip)
            .into()
        }
    }
}

/// A file with Save (to the Downloads folder) and, once saved, Open.
fn file_chip<'a>(app: &'a App, a: &'a Attachment, accent: Color) -> El<'a> {
    let mut r = row![
        text(a.name.as_str()).size(13),
        text(human_size(a.size))
            .size(11)
            .color(theme::t().text_faint)
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let state = app.files.save(&a.id);
    if !a.id.is_empty() {
        let save = |label: &'static str| {
            button(text(label).size(12))
                .padding([2, 8])
                .on_press(Msg::SaveFile(a.clone()))
                .style(theme::secondary)
        };
        match state {
            None => r = r.push(save("Save")),
            Some(Save::Saving) => r = r.push(muted("Downloading...").size(12)),
            Some(Save::Saved(path)) => {
                r = r
                    .push(
                        button(text("Open").size(12))
                            .padding([2, 8])
                            .on_press(Msg::OpenFile(path.clone()))
                            .style(theme::primary(accent)),
                    )
                    .push(
                        text(format!("Saved to {}", path.display()))
                            .size(11)
                            .color(theme::t().text_faint),
                    );
            }
            Some(Save::Failed(e)) => {
                r = r
                    .push(
                        text(format!("Failed: {e}"))
                            .size(11)
                            .color(theme::t().danger),
                    )
                    .push(save("Try again"));
            }
        }
    }
    container(r).padding([6, 10]).style(theme::chip).into()
}

fn toolbar<'a>(chat: &Chat, m: &Message) -> El<'a> {
    let mut r = Row::new().spacing(2);
    for e in ["👍", "❤️", "😂", "🎉", "😮", "😢"] {
        r = r.push(
            button(text(e).size(13).font(EMOJI))
                .padding([3, 6])
                .on_press(Msg::React(m.id.clone(), e.to_owned()))
                .style(theme::flat(false, 6.0)),
        );
    }
    r = r.push(
        button(text("+").size(13))
            .padding([3, 8])
            .on_press(Msg::Expr(crate::expressions::ExprMsg::OpenPicker(
                crate::expressions::PickTarget::React(m.id.clone()),
            )))
            .style(theme::flat(false, 6.0)),
    );
    r = r.push(
        button(text("Reply").size(12))
            .padding([3, 8])
            .on_press(Msg::Reply(m.id.clone()))
            .style(theme::flat(false, 6.0)),
    );
    if m.delivery == Delivery::Sent && chat.can_pin(&m.channel) {
        let pinned = chat.is_pinned(&m.channel, &m.id);
        r = r.push(
            button(text(if pinned { "Unpin" } else { "Pin" }).size(12))
                .padding([3, 8])
                .on_press(Msg::Expr(crate::expressions::ExprMsg::SetPin(
                    m.id.clone(),
                    !pinned,
                )))
                .style(theme::flat(false, 6.0)),
        );
    }
    if m.author == chat.me.id {
        r = r.push(
            button(text("Edit").size(12))
                .padding([3, 8])
                .on_press(Msg::Edit(m.id.clone()))
                .style(theme::flat(false, 6.0)),
        );
        r = r.push(
            button(text("Delete").size(12).color(theme::t().danger))
                .padding([3, 8])
                .on_press(Msg::Delete(m.id.clone()))
                .style(theme::flat(false, 6.0)),
        );
    } else if m.delivery == Delivery::Sent {
        r = r.push(
            button(text("Report").size(12))
                .padding([3, 8])
                .on_press(Msg::OpenDialog(Dialog::Report {
                    channel: m.channel.clone(),
                    id: m.id.clone(),
                    reason: 0,
                    form: Form::default(),
                }))
                .style(theme::flat(false, 6.0)),
        );
    }
    container(r)
        .padding(2)
        .style(|_| container::Style {
            background: Some(theme::t().bg_sidebar.into()),
            border: iced::Border {
                color: theme::t().bg_selected,
                width: 1.0,
                radius: 8.0.into(),
            },
            ..container::Style::default()
        })
        .into()
}

// ---- composer ----

fn composer<'a>(app: &'a App, chat: &'a Chat, channel: &'a ChannelId, accent: Color) -> El<'a> {
    if let Nav::Dm(c) = &chat.nav
        && let Some(d) = chat.dm(c)
        && d.status.locked()
    {
        return container(
            text(format!(
                "Request sent. Waiting for {} to accept before you can send more.",
                d.title()
            ))
            .size(13)
            .color(theme::t().text_muted),
        )
        .padding([14, 16])
        .width(Length::Fill)
        .into();
    }
    let mut col = Column::new().spacing(6).padding([0, 16]);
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
                        text(format!("Replying to {}", chat.user_name(&m.author)))
                            .size(12)
                            .color(theme::t().text_muted),
                        text(chat.snippet(&m.content))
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
                        button(text("x").size(11))
                            .padding([0, 5])
                            .on_press(Msg::RemoveAttachment(i))
                            .style(theme::flat(false, 4.0)),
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
    let editor = text_editor(&app.composer)
        .id("composer")
        .placeholder(placeholder)
        .on_action(Msg::Composer)
        .height(iced::Length::Shrink)
        .min_height(44)
        .max_height(180)
        .padding(12)
        .highlight_with::<EmojiHighlighter>((), |(), _| iced::advanced::text::highlighter::Format {
            color: None,
            font: Some(EMOJI),
        })
        .key_binding(move |kp| {
            use iced::keyboard::{Key, key::Named};
            use text_editor::Binding;
            match kp.key.as_ref() {
                // With suggestions open, these pick or move through them.
                Key::Named(Named::Enter | Named::Tab) if popup_open.is_some() => {
                    Some(Binding::Custom(Msg::MentionPick(popup_open.unwrap_or(0))))
                }
                Key::Named(Named::ArrowUp | Named::ArrowDown) if popup_open.is_some() => {
                    Some(Binding::Sequence(vec![]))
                }
                Key::Character(c) if kp.modifiers.command() => {
                    match crate::compose_keys::Fmt::from_key(c) {
                        Some(f) => Some(Binding::Custom(Msg::Format(f))),
                        None => Binding::from_key_press(kp),
                    }
                }
                Key::Named(Named::Enter) if kp.modifiers.shift() => Some(Binding::Enter),
                Key::Named(Named::Enter) => Some(Binding::Custom(Msg::Submit)),
                Key::Named(Named::Escape) => Some(Binding::Custom(Msg::CancelCompose)),
                _ => Binding::from_key_press(kp),
            }
        })
        .style(theme::editor(accent));
    let attach = tooltip(
        button(text("\u{1F4CE}").font(EMOJI).size(20))
            .padding([8, 10])
            .on_press(Msg::AttachPick)
            .style(theme::secondary),
        container(text("Attach files").size(12))
            .padding([4, 8])
            .style(theme::card),
        tooltip::Position::Top,
    )
    .gap(4);
    col = col.push(
        row![editor, crate::view_expressions::composer_button(app), attach]
            .spacing(8)
            .align_y(Alignment::End),
    );
    let wait = chat.slow_remaining(channel, app.now);
    let slow = chat.channel(channel).map_or(0, |c| c.slowmode);
    let hint = if wait > 0 {
        text(format!("Slow mode: you can send again in {wait} s."))
            .size(11)
            .color(theme::t().danger)
    } else if slow > 0 {
        muted(format!("Slow mode: one message every {slow} s.")).size(11)
    } else {
        muted("Enter to send, Shift+Enter for a new line. Ctrl+B bold, Ctrl+I italic, Ctrl+E code. Attach files with the paperclip or drop them here.").size(11)
    };
    col = col.push(container(hint).padding([2, 4]));
    let base = container(col.width(Length::Fill)).padding(Padding {
        bottom: 8.0,
        ..Padding::ZERO
    });
    base.into()
}

/// The @mention suggestions, floating over the bottom of the timeline just above the composer.
/// They are a stack layer over the whole conversation column, not a child of the composer: the
/// composer is too short to hold them, and changing the column's children made the editor lose
/// its focus.
fn mention_layer<'a>(app: &'a App, chat: &'a Chat) -> El<'a> {
    let suggestions: El<'a> = if let Some(pop) = &app.mention {
        let mut list = Column::new().spacing(2);
        for (i, c) in pop.candidates.iter().enumerate() {
            list = list.push(
                button(
                    row![
                        face(app, chat, &c.id, &c.name, 22.0, None),
                        text(c.name.as_str()).size(13),
                        text(c.id.0.as_str()).size(11).color(theme::t().text_faint),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([4, 8])
                .on_press(Msg::MentionPick(i))
                .style(theme::flat(i == pop.selected, 6.0)),
            );
        }
        container(list)
            .padding(4)
            .width(320)
            .style(theme::card)
            .into()
    } else {
        space::vertical().height(0).into()
    };
    container(suggestions)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(Alignment::End)
        .padding(Padding {
            left: 16.0,
            bottom: 112.0,
            ..Padding::ZERO
        })
        .into()
}

// ---- members ----

fn members<'a>(app: &'a App, chat: &'a Chat, g: &'a CommunityId) -> El<'a> {
    let mut col = Column::new().spacing(2).padding([12, 10]);
    for group in chat.member_groups(g) {
        col = col.push(
            container(
                text(format!(
                    "{} - {}",
                    group.title.to_uppercase(),
                    group.members.len()
                ))
                .size(11)
                .font(BOLD)
                .color(theme::t().text_faint),
            )
            .padding(Padding {
                top: 10.0,
                bottom: 4.0,
                left: 8.0,
                right: 0.0,
            }),
        );
        for u in &group.members {
            col = col.push(member_row(app, chat, g, u));
        }
    }
    container(scrollable(col).height(Length::Fill))
        .width(232)
        .height(Length::Fill)
        .style(theme::bg(theme::t().bg_sidebar))
        .into()
}

fn member_row<'a>(app: &'a App, chat: &'a Chat, g: &CommunityId, u: &UserId) -> El<'a> {
    let name = chat.user_name(u);
    let p = chat.presence_of(u);
    let color = chat.role_color(g, u).map_or(theme::t().text, |[r, g, b]| {
        theme::readable(Color::from_rgb8(r, g, b), theme::t().bg_sidebar)
    });
    let color = if p == Presence::Offline {
        color.scale_alpha(0.5)
    } else {
        color
    };
    let status = chat.user(u).and_then(|x| x.status.clone());
    let mut line = row![text(name.clone()).size(14).color(color)]
        .spacing(6)
        .align_y(Alignment::Center);
    if chat.user(u).is_some_and(|x| x.bot) {
        line = line.push(crate::view_profile::chip("BOT", theme::accent(app.accent)));
    }
    let mut label = column![line];
    if let Some(s) = status {
        label = label.push(text(s).size(11).color(theme::t().text_faint));
    }
    button(
        row![face(app, chat, u, &name, 32.0, Some(p)), label]
            .spacing(10)
            .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([4, 8])
    .on_press(Msg::OpenProfile(u.clone()))
    .style(theme::flat(false, 6.0))
    .into()
}

// ---- dialogs ----

pub(crate) fn modal<'a>(content: El<'a>) -> El<'a> {
    let card = container(content).padding(24).width(420).style(theme::card);
    opaque(
        mouse_area(
            container(center(opaque(card)))
                .width(Length::Fill)
                .height(Length::Fill)
                .style(theme::scrim),
        )
        .on_press(Msg::CloseDialog),
    )
}

/// The picture part of the avatar and icon dialogs: the preview of what was chosen, the button
/// that opens the system file dialog and, only when no dialog can be shown, a field for a path.
fn picture_chooser<'a>(f: &'a Form, placeholder: &'a str, accent: Color) -> Vec<El<'a>> {
    let mut out: Vec<El<'a>> = vec![];
    if let Some(handle) = &f.preview {
        out.push(
            container(
                image(handle.clone())
                    .width(96)
                    .height(96)
                    .content_fit(ContentFit::Cover)
                    .border_radius(12),
            )
            .center_x(Length::Fill)
            .into(),
        );
    }
    let label = if f.preview.is_some() {
        "Choose another picture"
    } else {
        "Choose a picture..."
    };
    out.push(
        button(text(label))
            .padding([8, 14])
            .on_press_maybe((!f.busy).then_some(Msg::PickImage))
            .style(theme::secondary)
            .into(),
    );
    if f.typed_path {
        out.push(
            text_input(placeholder, &f.a)
                .on_input(|s| Msg::DialogInput(0, s))
                .on_submit(Msg::DialogSubmit)
                .padding(10)
                .style(theme::input(accent))
                .id("dialog-input")
                .into(),
        );
    }
    out
}

fn dialog<'a>(app: &'a App, chat: &'a Chat, d: &'a Dialog) -> El<'a> {
    let accent = theme::accent(app.accent);
    let input = |placeholder: &'a str, value: &'a str, field: usize, main: bool| {
        let mut i = text_input(placeholder, value)
            .on_input(move |s| Msg::DialogInput(field, s))
            .on_submit(Msg::DialogSubmit)
            .padding(10)
            .style(theme::input(accent));
        if main {
            i = i.id("dialog-input");
        }
        i
    };
    let buttons = |label: &'a str, busy: bool| {
        let mut ok = button(text(if busy { "Working..." } else { label }).font(SEMI))
            .padding([8, 18])
            .style(theme::primary(accent));
        if !busy {
            ok = ok.on_press(Msg::DialogSubmit);
        }
        row![
            space::horizontal(),
            button(text("Cancel"))
                .padding([8, 14])
                .on_press(Msg::CloseDialog)
                .style(theme::flat(false, 8.0)),
            ok
        ]
        .spacing(8)
    };
    let err = |f: &'a Form| {
        f.error
            .as_deref()
            .map(|e| text(e).size(13).color(theme::t().danger))
    };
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
                a.home_creation.as_ref().map(|c| (c.allowed, c.note.clone()))
            };
            let blocked = verdict.as_ref().is_some_and(|(ok, _)| !ok);
            let home_closed = !f.other && blocked;
            let choose = |label: &'a str, other: bool| {
                button(text(label).size(13).font(if f.other == other { SEMI } else { Font::DEFAULT }))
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
                    col = col.push(text("This server accepts it.").size(13).color(theme::t().success));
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
        Dialog::Readers(id) => crate::view_receipts::readers_dialog(app, chat, id),
        Dialog::NewChannel(g, f) => {
            let name = chat.detail(g).map_or("", |d| d.community.name.as_str());
            modal(
                column![
                    text("New channel").size(20).font(SERIF),
                    muted(format!("In {name}")),
                    input("channel-name", &f.a, 0, true),
                    input("Topic (optional)", &f.b, 1, false),
                ]
                .extend(err(f).map(Element::from))
                .push(buttons("Create", f.busy))
                .spacing(14)
                .into(),
            )
        }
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
                        if r.group { " - adds you to a group" } else { "" }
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
                    container(column![who, body, actions].spacing(6))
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
                            button(text(format!("{} {label}", if on { "(x)" } else { "( )" })).size(14))
                                .width(Length::Fill)
                                .padding([6, 10])
                                .on_press(Msg::SetDmFrom(value.to_owned()))
                                .style(theme::flat(on, 6.0)),
                        );
                    }
                    {
                        col = col.push(section_title("Communities"));
                        for c in &chat.communities {
                            let set = p.communities.iter().find(|(id, _)| *id == c.id).map(|(_, a)| *a);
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
        Dialog::Profile(page) => crate::view_profile::profile(app, chat, page),
        Dialog::ChoosePersona {
            purpose,
            personas,
            selected,
            form,
        } => crate::view_profile::choose(app, purpose, personas, selected.as_deref(), form),
        Dialog::Bio(_) | Dialog::EditPersona(..) => {
            crate::view_profile::edit(app, d).unwrap_or_else(|| space::horizontal().into())
        }
        Dialog::Banner(f) => modal(
            column![
                text("Change your banner").size(20).font(SERIF),
                muted("A wide PNG, JPEG or WebP picture, up to 2 MB."),
            ]
            .extend(picture_chooser(f, "/path/to/banner.png", accent))
            .extend(err(f).map(Element::from))
            .push(buttons("Use this banner", f.busy))
            .spacing(14)
            .into(),
        ),
        Dialog::PersonaPicture(pid, banner, f) => modal(
            column![
                text(if *banner {
                    format!("Banner of persona {pid}")
                } else {
                    format!("Picture of persona {pid}")
                })
                .size(20)
                .font(BOLD),
                muted("PNG, JPEG or WebP, up to 2 MB. Only places that show this persona see it."),
            ]
            .extend(picture_chooser(f, "/path/to/picture.png", accent))
            .extend(err(f).map(Element::from))
            .push(buttons("Use this picture", f.busy))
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
        Dialog::Avatar(f) => modal(
            column![
                text("Change your avatar").size(20).font(SERIF),
                muted("PNG, JPEG or WebP, up to 2 MB. You can also drop a picture on the window."),
            ]
            .extend(picture_chooser(f, "/path/to/picture.png", accent))
            .extend(err(f).map(Element::from))
            .push(buttons("Use this picture", f.busy))
            .spacing(14)
            .into(),
        ),
        Dialog::CommunitySettings(g, f) => {
            let name = chat.detail(g).map_or("", |d| d.community.name.as_str());
            let manage = chat.detail(g).is_some_and(|d| d.perms.manage_community);
            let mut col = column![text("Community settings").size(20).font(SERIF)];
            if manage {
                col = col
                    .push(text("Icon").font(BOLD))
                    .push(muted("PNG, JPEG or WebP, up to 2 MB."))
                    .extend(picture_chooser(f, "/path/to/icon.png", accent))
                    .extend(err(f).map(Element::from))
                    .push(buttons("Set icon", f.busy))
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
                    .on_press(Msg::AskPersona(crate::app::PersonaFor::Community(g.clone())))
                    .style(theme::secondary),
            );
            if !manage {
                col = col.push(
                    row![
                        space::horizontal(),
                        button(text("Close").size(13))
                            .padding([6, 12])
                            .on_press(Msg::CloseDialog)
                            .style(theme::secondary),
                    ],
                );
            }
            modal(col.spacing(12).into())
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
                crate::app::Confirm::SignOutOthers => (
                    "Sign out all other devices?",
                    "Every other device loses access to your account. To make sure it is you, your browser opens and asks you to sign in again.",
                    "Continue in browser",
                ),
                crate::app::Confirm::DeleteBackup => (
                    "Delete the key backup?",
                    "Devices you add later will not get your old messages, and a recovery code stops working. Your browser opens and asks you to sign in again.",
                    "Continue in browser",
                ),
            };
            modal(
                column![text(title).size(20).font(SERIF), muted(body)]
                    .extend(
                        f.busy
                            .then(|| muted("Waiting for you in the browser...").into()),
                    )
                    .extend(err(f).map(Element::from))
                    .push(buttons(label, f.busy))
                    .spacing(14)
                    .into(),
            )
        }
        Dialog::NewPersona(None, f) => modal(
            column![
                text("New persona").size(20).font(SERIF),
                muted("A persona is another side of you with its own name. Others only see it where you choose to show it."),
                input("ID, like work", &f.a, 0, true),
                input("Display name (optional)", &f.b, 1, false),
            ]
            .extend(err(f).map(Element::from))
            .push(buttons("Create", f.busy))
            .spacing(14)
            .into(),
        ),
        Dialog::NewPersona(Some(secret), f) => modal(
            column![
                text("Persona created").size(20).font(SERIF),
                muted("This is the persona's secret. Give it to the people who may look the persona up. It is shown only now."),
                container(text(secret.as_str()).size(15).font(BOLD))
                    .padding(14)
                    .width(Length::Fill)
                    .style(theme::chip),
                row![
                    space::horizontal(),
                    button(text("Copy"))
                        .padding([8, 18])
                        .on_press(Msg::CopyText(secret.clone()))
                        .style(theme::secondary),
                    button(text("I saved it"))
                        .padding([8, 18])
                        .on_press(Msg::CloseDialog)
                        .style(theme::primary(accent))
                ]
                .spacing(8),
            ]
            .extend(err(f).map(Element::from))
            .spacing(14)
            .into(),
        ),
        Dialog::DeletePersona(pid, f) => modal(
            column![
                text("Delete this persona?").size(20).font(SERIF),
                muted(format!("{pid} goes away. Its ID can be used again later.")),
            ]
            .extend(err(f).map(Element::from))
            .push(buttons("Delete", f.busy))
            .spacing(14)
            .into(),
        ),
        Dialog::MoveAccount(finish) => {
            let mv = &app.account.mv;
            let finish = *finish;
            let mut col = Column::new().spacing(12);
            if finish {
                col = col
                    .push(text("Finish a move to this account").size(20).font(SERIF))
                    .push(muted(
                        "Use this when you started moving another of your accounts here. Enter that old account. Your old server then points people to this account.",
                    ));
            } else {
                col = col
                    .push(text("Move my account").size(20).font(SERIF))
                    .push(muted(
                        "Moving means starting over on another server with a new account, and telling this server about it. Create the new account first, then enter its address.",
                    ))
                    .push(muted(
                        "What happens: your browser opens to confirm it is you; a copy of your data is saved in your Downloads folder; this server is asked to send people who look you up to the new account. Then you sign in as the new account and choose Finish a move.",
                    ))
                    .push(muted(
                        "What does not happen: your old account is not deleted, and your messages stay where they are, still encrypted (they can't be moved). You can delete the old account yourself afterwards.",
                    ));
            }
            col = col.push(
                text_input(
                    if finish {
                        "Old account, like you@old.example"
                    } else {
                        "New account, like you@new.example"
                    },
                    &mv.input,
                )
                .on_input(|s| Msg::Account(crate::account::AccountMsg::MoveInput(s)))
                .on_submit(Msg::Account(crate::account::AccountMsg::MoveSubmit))
                .padding(10)
                .style(theme::input(accent))
                .id("dialog-input"),
            );
            if !finish {
                col = col.push(
                    toggler(mv.confirmed)
                        .label("I understand and want to start the move")
                        .on_toggle(|on| Msg::Account(crate::account::AccountMsg::MoveConfirm(on))),
                );
            }
            if mv.busy {
                col = col.push(muted("Waiting for you in the browser..."));
            }
            if let Some(e) = &mv.error {
                col = col.push(text(e.as_str()).size(13).color(theme::t().danger));
            }
            let ready = !mv.busy && !mv.input.trim().is_empty() && (finish || mv.confirmed);
            let label = match (mv.busy, finish) {
                (true, _) => "Working...",
                (false, true) => "Confirm the move",
                (false, false) => "Continue in browser",
            };
            col = col.push(
                row![
                    space::horizontal(),
                    button(text("Cancel"))
                        .padding([8, 14])
                        .on_press(Msg::CloseDialog)
                        .style(theme::flat(false, 8.0)),
                    button(text(label).font(SEMI))
                        .padding([8, 18])
                        .on_press_maybe(
                            ready.then_some(Msg::Account(crate::account::AccountMsg::MoveSubmit))
                        )
                        .style(theme::primary(accent)),
                ]
                .spacing(8),
            );
            modal(col.into())
        }
        Dialog::PasskeyOffer => modal(
            column![
                text("Add a passkey on this device").size(20).font(SERIF),
                muted(
                    "You signed in with a code. Add a passkey, and next time you can sign in without one.",
                ),
                row![
                    space::horizontal(),
                    button(text("Not now"))
                        .padding([8, 14])
                        .on_press(Msg::CloseDialog)
                        .style(theme::flat(false, 8.0)),
                    button(text("Add a passkey").font(SEMI))
                        .padding([8, 18])
                        .on_press(Msg::PasskeyOfferAccept)
                        .style(theme::primary(accent)),
                ]
                .spacing(8),
            ]
            .spacing(14)
            .into(),
        ),
        Dialog::Recovery(code, f) => modal(
            column![
                text("Your recovery code").size(20).font(SERIF),
                muted("Keep it somewhere safe, like a password manager. It is shown only now. With it you can get your messages back on a new device if you lose all others."),
                container(
                    text(code.as_deref().unwrap_or("Making it..."))
                        .size(22)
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
                    button(text("I saved it"))
                        .padding([8, 18])
                        .on_press(Msg::CloseDialog)
                        .style(theme::primary(accent))
                ]
                .spacing(8),
            ]
            .extend(err(f).map(Element::from))
            .spacing(14)
            .into(),
        ),
        Dialog::Image(a) => {
            let picture: El<'a> = match app.files.preview(&a.id) {
                Some(Preview::Ready(h)) => image(h.clone())
                    .content_fit(ContentFit::ScaleDown)
                    .width(Length::Shrink)
                    .height(Length::Shrink)
                    .into(),
                Some(Preview::Failed(e)) => text(format!("Could not load the picture: {e}"))
                    .color(theme::t().danger)
                    .into(),
                _ => muted("Loading...").into(),
            };
            let save: El<'a> = match app.files.save(&a.id) {
                Some(Save::Saved(p)) => row![
                    button(text("Open"))
                        .padding([6, 14])
                        .on_press(Msg::OpenFile(p.clone()))
                        .style(theme::primary(accent)),
                    muted(format!("Saved to {}", p.display())).size(12),
                ]
                .spacing(10)
                .align_y(Alignment::Center)
                .into(),
                Some(Save::Saving) => muted("Downloading...").into(),
                other => {
                    let mut r = row![
                        button(text("Save"))
                            .padding([6, 14])
                            .on_press(Msg::SaveFile(a.clone()))
                            .style(theme::secondary)
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center);
                    if let Some(Save::Failed(e)) = other {
                        r = r.push(text(e.as_str()).size(12).color(theme::t().danger));
                    }
                    r.into()
                }
            };
            opaque(
                mouse_area(
                    container(center(opaque(
                        container(
                            column![
                                container(picture).center_x(Length::Fill).max_height(520),
                                row![
                                    text(a.name.as_str()).font(BOLD),
                                    muted(human_size(a.size)).size(12),
                                    space::horizontal(),
                                    save,
                                    button(text("Close"))
                                        .padding([6, 14])
                                        .on_press(Msg::CloseDialog)
                                        .style(theme::flat(false, 8.0)),
                                ]
                                .spacing(12)
                                .align_y(Alignment::Center),
                            ]
                            .spacing(12),
                        )
                        .padding(16)
                        .max_width(900)
                        .max_height(640)
                        .style(theme::card),
                    )))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .style(theme::scrim),
                )
                .on_press(Msg::CloseDialog),
            )
        }
        Dialog::Switcher { query, selected } => {
            let hits = chat.switcher_results(query);
            let mut list = Column::new().spacing(2);
            for (i, h) in hits.iter().take(9).enumerate() {
                list = list.push(
                    button(
                        row![
                            text(if matches!(h.target, Nav::Dm(_)) {
                                "@"
                            } else {
                                "#"
                            })
                            .color(theme::t().text_faint),
                            text(h.label.clone()).width(Length::Fill),
                            text(h.context.clone()).size(12).color(theme::t().text_faint),
                        ]
                        .spacing(8),
                    )
                    .width(Length::Fill)
                    .padding([7, 10])
                    .on_press(Msg::Jump(h.target.clone()))
                    .style(theme::flat(i == *selected, 6.0)),
                );
            }
            if hits.is_empty() {
                list = list.push(muted("Nothing matches."));
            }
            modal(
                column![
                    text_input("Jump to a channel or conversation", query)
                        .id("dialog-input")
                        .on_input(Msg::SwitcherQuery)
                        .on_submit(Msg::DialogSubmit)
                        .padding(10)
                        .style(theme::input(accent)),
                    list
                ]
                .spacing(12)
                .into(),
            )
        }
    }
}

// ---- settings ----

fn settings<'a>(app: &'a App, chat: &'a Chat) -> El<'a> {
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
        button(text("Sign out").color(theme::t().danger))
            .width(Length::Fill)
            .padding([8, 12])
            .on_press(Msg::SignOut)
            .style(theme::flat(false, 6.0)),
    )
    .spacing(4)
    .width(200)
    .height(Length::Fill);

    let content: El<'a> = match s.tab {
        SettingsTab::Account => {
            let me = &chat.me;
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
                    .style(theme::flat(me.presence == p, 8.0)),
                );
            }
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
                    "Devices that are signed in to your account. Revoke any you do not recognise."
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
                                button(text("Revoke").size(13))
                                    .padding([6, 12])
                                    .on_press(Msg::Revoke(x.id.clone()))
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
                    col = col.push(
                        container(
                            column![
                                text(if info.recovery_code {
                                    "A recovery code exists."
                                } else if info.backup_exists {
                                    "A key backup exists on the server."
                                } else {
                                    "No backup on the server. Your other devices are your backup."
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
                        .on_press(Msg::OpenDialog(Dialog::Recovery(None, Form::default())))
                        .style(theme::secondary),
                    );
                    if info.backup_exists {
                        col = col.push(restore_section(&app.account.restore, accent));
                    }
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
                    if info.backup_exists {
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
                toggler(app.show_members)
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
fn restore_section<'a>(r: &'a crate::account::RestoreState, accent: Color) -> Element<'a, Msg> {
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
        Some(Ok(n)) => {
            col = col.push(
                text(format!(
                    "Restored {n} {}.",
                    if *n == 1 { "key" } else { "keys" }
                ))
                .size(13)
                .color(theme::t().success),
            );
        }
        Some(Err(e)) => col = col.push(text(e.clone()).size(13).color(theme::t().danger)),
        None => {}
    }
    col.into()
}
