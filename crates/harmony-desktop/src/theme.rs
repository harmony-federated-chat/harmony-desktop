// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Colours and widget styles. The look is dark, calm and flat with one accent colour.

use iced::widget::{button, container, text_editor, text_input};
use iced::{Background, Border, Color, Theme, border, color};

use crate::backend::Presence;

pub const BG_RAIL: Color = color!(0x14151a);
pub const BG_SIDEBAR: Color = color!(0x1a1c23);
pub const BG_MAIN: Color = color!(0x20222b);
pub const BG_PANEL: Color = color!(0x171820);
pub const BG_RAISED: Color = color!(0x2a2d38);
pub const BG_HOVER: Color = color!(0x2b2e3a);
pub const BG_SELECTED: Color = color!(0x343847);
pub const TEXT: Color = color!(0xe3e5ec);
pub const TEXT_MUTED: Color = color!(0x9a9fb1);
pub const TEXT_FAINT: Color = color!(0x6c7184);
pub const DANGER: Color = color!(0xe0626b);
pub const SUCCESS: Color = color!(0x4fbf8b);
pub const WARNING: Color = color!(0xe0a94f);

pub const ACCENTS: [(&str, Color); 5] = [
    ("Violet", color!(0x7c6df0)),
    ("Teal", color!(0x2fb5a8)),
    ("Coral", color!(0xee7a64)),
    ("Sky", color!(0x4a9de8)),
    ("Lime", color!(0x8fc64a)),
];

pub fn accent(index: usize) -> Color {
    ACCENTS[index % ACCENTS.len()].1
}

pub fn app_theme(accent_index: usize) -> Theme {
    Theme::custom(
        "Harmony",
        iced::theme::Palette {
            background: BG_MAIN,
            text: TEXT,
            primary: accent(accent_index),
            success: SUCCESS,
            warning: WARNING,
            danger: DANGER,
        },
    )
}

pub fn with_alpha(c: Color, a: f32) -> Color {
    Color { a, ..c }
}

pub fn presence_color(p: Presence) -> Color {
    match p {
        Presence::Online => SUCCESS,
        Presence::Idle => WARNING,
        Presence::Dnd => DANGER,
        Presence::Offline => TEXT_FAINT,
    }
}

/// A stable, pleasant colour per user for avatars.
pub fn avatar_color(seed: &str) -> Color {
    let h = seed
        .bytes()
        .fold(5381_u32, |h, b| h.wrapping_mul(33) ^ u32::from(b));
    let palette = [
        color!(0x6e79e8),
        color!(0x3fa7b8),
        color!(0xd2715f),
        color!(0x8d6fd6),
        color!(0x5aa469),
        color!(0xc48a3a),
        color!(0xc15f93),
        color!(0x4f8fd1),
    ];
    palette[h as usize % palette.len()]
}

pub fn bg(color: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(color)),
        ..container::Style::default()
    }
}

pub fn card(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_SIDEBAR)),
        border: Border {
            color: BG_RAISED,
            width: 1.0,
            radius: 12.0.into(),
        },
        ..container::Style::default()
    }
}

pub fn scrim(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color {
            a: 0.6,
            ..Color::BLACK
        })),
        ..container::Style::default()
    }
}

pub fn chip(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_RAISED)),
        border: Border {
            color: BG_SELECTED,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..container::Style::default()
    }
}

pub fn round(color: Color, radius: f32) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(color)),
        border: border::rounded(radius),
        ..container::Style::default()
    }
}

pub fn reply_bar(accent: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(BG_SIDEBAR)),
        border: Border {
            color: with_alpha(accent, 0.6),
            width: 1.0,
            radius: 8.0.into(),
        },
        ..container::Style::default()
    }
}

/// Flat button: transparent, highlighted on hover, filled when `selected`.
pub fn flat(selected: bool, radius: f32) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let background = match (selected, status) {
            (true, _) => Some(Background::Color(BG_SELECTED)),
            (false, button::Status::Hovered | button::Status::Pressed) => {
                Some(Background::Color(BG_HOVER))
            }
            _ => None,
        };
        button::Style {
            background,
            text_color: if selected { TEXT } else { TEXT_MUTED },
            border: border::rounded(radius),
            ..button::Style::default()
        }
    }
}

/// Rail icon: round when idle, squarer when selected or hovered (a common, friendly cue).
pub fn rail(
    selected: bool,
    base: Color,
    accent: Color,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let hot = selected || matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(if selected { accent } else { base })),
            text_color: Color::WHITE,
            border: border::rounded(if hot { 14.0 } else { 24.0 }),
            ..button::Style::default()
        }
    }
}

pub fn primary(accent: Color) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let c = match status {
            button::Status::Hovered => Color {
                r: accent.r * 0.9,
                g: accent.g * 0.9,
                b: accent.b * 0.9,
                a: 1.0,
            },
            button::Status::Disabled => with_alpha(accent, 0.4),
            _ => accent,
        };
        button::Style {
            background: Some(Background::Color(c)),
            text_color: Color::WHITE,
            border: border::rounded(8),
            ..button::Style::default()
        }
    }
}

pub fn secondary(_: &Theme, status: button::Status) -> button::Style {
    let c = if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        BG_SELECTED
    } else {
        BG_RAISED
    };
    button::Style {
        background: Some(Background::Color(c)),
        // Greyed out when it can't be pressed.
        text_color: if matches!(status, button::Status::Disabled) {
            TEXT_FAINT
        } else {
            TEXT
        },
        border: border::rounded(8),
        ..button::Style::default()
    }
}

pub fn danger(_: &Theme, status: button::Status) -> button::Style {
    let c = if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        color!(0xc9505a)
    } else {
        DANGER
    };
    button::Style {
        background: Some(Background::Color(c)),
        text_color: Color::WHITE,
        border: border::rounded(8),
        ..button::Style::default()
    }
}

pub fn input(accent: Color) -> impl Fn(&Theme, text_input::Status) -> text_input::Style {
    move |_, status| text_input::Style {
        background: Background::Color(BG_PANEL),
        border: Border {
            color: if matches!(status, text_input::Status::Focused { .. }) {
                accent
            } else {
                BG_RAISED
            },
            width: 1.0,
            radius: 8.0.into(),
        },
        icon: TEXT_MUTED,
        placeholder: TEXT_FAINT,
        value: TEXT,
        selection: with_alpha(accent, 0.4),
    }
}

pub fn editor(accent: Color) -> impl Fn(&Theme, text_editor::Status) -> text_editor::Style {
    move |_, status| text_editor::Style {
        background: Background::Color(BG_RAISED),
        border: Border {
            color: if matches!(status, text_editor::Status::Focused { .. }) {
                with_alpha(accent, 0.7)
            } else {
                BG_SELECTED
            },
            width: 1.0,
            radius: 10.0.into(),
        },
        placeholder: TEXT_FAINT,
        value: TEXT,
        selection: with_alpha(accent, 0.4),
    }
}
