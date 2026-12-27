// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Colours and widget styles. The look is calm and flat with one accent colour, in a dark and a
//! light theme. The colours are the roles of the design system (`assets/design/tokens.json`): a
//! [`Tokens`] value per theme, generated into `tokens_gen.rs` by `scripts/gen-desktop-tokens.py`.
//! [`t`] gives the tokens of the theme in use; every style function reads from it.

use std::sync::atomic::{AtomicU8, Ordering};

use iced::widget::{button, container, text_editor, text_input};
use iced::{Background, Border, Color, Theme, border};

use crate::backend::Presence;

#[path = "tokens_gen.rs"]
mod tokens_gen;

/// The two themes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

impl ThemeMode {
    pub const ALL: [ThemeMode; 2] = [ThemeMode::Dark, ThemeMode::Light];

    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::Dark => "Dark",
            ThemeMode::Light => "Light",
        }
    }

    /// `dark` or `light` (any case); anything else is no choice.
    pub fn parse(s: &str) -> Option<ThemeMode> {
        match s.trim().to_ascii_lowercase().as_str() {
            "dark" => Some(ThemeMode::Dark),
            "light" => Some(ThemeMode::Light),
            _ => None,
        }
    }

    pub fn tokens(self) -> &'static Tokens {
        match self {
            ThemeMode::Dark => &tokens_gen::DARK,
            ThemeMode::Light => &tokens_gen::LIGHT,
        }
    }
}

static MODE: AtomicU8 = AtomicU8::new(0);

/// Makes `mode` the theme every style function reads from.
pub fn set_mode(mode: ThemeMode) {
    MODE.store(mode as u8, Ordering::Relaxed);
}

pub fn mode() -> ThemeMode {
    if MODE.load(Ordering::Relaxed) == 1 {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    }
}

/// The tokens of the theme in use.
pub fn t() -> &'static Tokens {
    mode().tokens()
}

pub(crate) const fn c(rgb: u32) -> Color {
    ca(rgb, 255)
}

/// `rgb` with an alpha of 0 to 255.
pub(crate) const fn ca(rgb: u32, alpha: u8) -> Color {
    Color {
        r: ((rgb >> 16) & 0xff) as u8 as f32 / 255.0,
        g: ((rgb >> 8) & 0xff) as u8 as f32 / 255.0,
        b: (rgb & 0xff) as u8 as f32 / 255.0,
        a: alpha as f32 / 255.0,
    }
}

/// Defines [`Tokens`] and its role listing from `field "css-role-name"` pairs.
macro_rules! tokens {
    ($($field:ident $role:literal),* $(,)?) => {
        /// Every role of one theme (the CSS `--h-<role>` of the design system). Some roles wait for
        /// the screens that use them.
        #[allow(dead_code)]
        #[derive(Debug, Clone, Copy)]
        pub struct Tokens {
            $(pub $field: Color,)*
            /// The user accents (see [`ACCENT_NAMES`]).
            pub accents: [Color; 5],
            /// Avatar backgrounds; all take ink initials.
            pub avatars: [Color; 8],
        }

        impl Tokens {
            /// The roles by their tokens.json name, for the test that keeps both in sync.
            #[cfg(test)]
            fn roles(&self) -> Vec<(&'static str, Color)> {
                vec![$(($role, self.$field),)*]
            }
        }
    };
}

tokens! {
    bg_rail "bg-rail", bg_sidebar "bg-sidebar", bg_main "bg-main", bg_panel "bg-panel",
    bg_raised "bg-raised", bg_hover "bg-hover", bg_selected "bg-selected", bg_code "bg-code",
    scrim "scrim", text "text", text_muted "text-muted", text_faint "text-faint",
    text_on_accent "text-on-accent", text_link "text-link", border "border",
    border_strong "border-strong", accent "accent", accent_hover "accent-hover",
    accent_pressed "accent-pressed", accent_subtle "accent-subtle", cta "cta",
    cta_hover "cta-hover", cta_pressed "cta-pressed", text_on_cta "text-on-cta",
    text_cta "text-cta", mention_bg "mention-bg", danger "danger", danger_hover "danger-hover",
    danger_pressed "danger-pressed", text_on_danger "text-on-danger", success "success",
    warning "warning", presence_online "presence-online", presence_idle "presence-idle",
    presence_dnd "presence-dnd", presence_offline "presence-offline", focus_ring "focus-ring",
    rail_icon "rail.icon", rail_icon_hover "rail.icon-hover",
    rail_icon_selected_bg "rail.icon-selected-bg", rail_icon_selected_fg "rail.icon-selected-fg",
}

/// The rail's background: dark in both themes.
pub fn rail_bg() -> Color {
    tokens_gen::DARK.bg_rail
}

/// The user accent as it reads on the rail, which is dark in both themes.
pub fn rail_accent(index: usize) -> Color {
    let accents = &tokens_gen::DARK.accents;
    accents[index.min(accents.len() - 1)]
}

/// An idle tile of the rail: dark in both themes.
pub fn rail_tile() -> Color {
    tokens_gen::DARK.bg_raised
}

/// Ink, the dark initials on avatars and other coloured chips (same in both themes).
pub const INK: Color = c(0x131418);

pub const ACCENT_NAMES: [&str; 5] = ["Sage", "Terracotta", "Dusk", "Lilac", "Ochre"];

/// The `index`th user accent in the theme in use.
pub fn accent(index: usize) -> Color {
    let a = &t().accents;
    a[index % a.len()]
}

pub fn app_theme(accent_index: usize) -> Theme {
    let t = t();
    Theme::custom(
        match mode() {
            ThemeMode::Dark => "Harmony Dark",
            ThemeMode::Light => "Harmony Light",
        },
        iced::theme::Palette {
            background: t.bg_main,
            text: t.text,
            primary: accent(accent_index),
            success: t.success,
            warning: t.warning,
            danger: t.danger,
        },
    )
}

fn luminance(c: Color) -> f32 {
    let f = |v: f32| {
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b)
}

/// WCAG contrast ratio of two opaque colours.
pub fn contrast(a: Color, b: Color) -> f32 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// A user-chosen colour (a role colour) made readable on `on`: moved towards the text colour
/// until it has 4.5:1 contrast, so a pale role colour doesn't vanish in the light theme.
pub fn readable(color: Color, on: Color) -> Color {
    let text = t().text;
    let mut c = color;
    for step in 1..=10_u8 {
        if contrast(c, on) >= 4.5 {
            break;
        }
        let k = f32::from(step) / 10.0;
        c = Color {
            r: color.r + (text.r - color.r) * k,
            g: color.g + (text.g - color.g) * k,
            b: color.b + (text.b - color.b) * k,
            a: color.a,
        };
    }
    c
}

/// Text and background colours of a role mention: tinted with the role colour (kept legible),
/// or the normal mention style when the role has none.
pub fn role_mention(color: Option<[u8; 3]>, accent: Color) -> (Color, Color) {
    match color {
        Some([r, g, b]) => {
            let c = Color::from_rgb8(r, g, b);
            (readable(c, t().bg_main), with_alpha(c, 0.25))
        }
        None => (accent, with_alpha(accent, 0.2)),
    }
}

pub fn with_alpha(c: Color, a: f32) -> Color {
    Color { a, ..c }
}

pub fn presence_color(p: Presence) -> Color {
    let t = t();
    match p {
        Presence::Online => t.presence_online,
        Presence::Idle => t.presence_idle,
        Presence::Dnd => t.presence_dnd,
        Presence::Offline => t.presence_offline,
    }
}

/// The shape that says the presence without colour (design system: state is never colour alone).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresenceShape {
    /// A filled dot.
    Dot,
    /// A crescent.
    Crescent,
    /// A filled dot with a bar across it.
    DotWithBar,
    /// A hollow ring.
    Ring,
}

pub fn presence_shape(p: Presence) -> PresenceShape {
    match p {
        Presence::Online => PresenceShape::Dot,
        Presence::Idle => PresenceShape::Crescent,
        Presence::Dnd => PresenceShape::DotWithBar,
        Presence::Offline => PresenceShape::Ring,
    }
}

/// A stable hue per seed: the web app's `hueFor` (the first UTF-16 unit of each character).
pub fn hue_of(seed: &str) -> u16 {
    let h = seed.chars().fold(0_u32, |h, c| {
        let unit = c.encode_utf16(&mut [0; 2])[0];
        h.wrapping_mul(31).wrapping_add(u32::from(unit))
    });
    (h % 360) as u16
}

/// A stable, pleasant colour per user for avatars: the web app's `hsl(hue 45% 38%)`. Letters on
/// it are [`Tokens::rail_icon_hover`], as there.
pub fn avatar_color(seed: &str) -> Color {
    let (s, l) = (0.45_f32, 0.38_f32);
    let hue = f32::from(hue_of(seed));
    let a = s * l.min(1.0 - l);
    let part = |n: f32| {
        let k = (n + hue / 30.0) % 12.0;
        l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    Color::from_rgb(part(0.0), part(8.0), part(4.0))
}

pub fn bg(color: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(color)),
        ..container::Style::default()
    }
}

/// The design system's `shadow-2`, for what floats: its strength differs between the themes.
pub fn shadow() -> iced::Shadow {
    iced::Shadow {
        color: match mode() {
            ThemeMode::Dark => ca(0x00_0000, 0x73),
            ThemeMode::Light => ca(0x13_1418, 0x2e),
        },
        offset: iced::Vector::new(0.0, 8.0),
        blur_radius: 24.0,
    }
}

/// A card that floats over the page: menus, tooltips, dialogs.
pub fn card(theme: &Theme) -> container::Style {
    container::Style {
        shadow: shadow(),
        ..inline_card(theme)
    }
}

/// A card that lies in the page.
pub fn inline_card(_: &Theme) -> container::Style {
    let t = t();
    container::Style {
        background: Some(Background::Color(t.bg_sidebar)),
        border: Border {
            color: t.border_strong,
            width: 1.0,
            radius: 10.0.into(),
        },
        ..container::Style::default()
    }
}

/// The hint over a composer that dragged files would land in, outlined like a focused one.
pub fn drop_hint(_: &Theme) -> container::Style {
    let t = t();
    container::Style {
        background: Some(Background::Color(t.bg_raised)),
        border: Border {
            color: t.focus_ring,
            width: 1.5,
            radius: 10.0.into(),
        },
        ..container::Style::default()
    }
}

pub fn scrim(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(t().scrim)),
        ..container::Style::default()
    }
}

pub fn chip(_: &Theme) -> container::Style {
    let t = t();
    container::Style {
        background: Some(Background::Color(t.bg_raised)),
        border: Border {
            color: t.bg_selected,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..container::Style::default()
    }
}

/// A code block or inline code.
pub fn code(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(t().bg_code)),
        border: Border {
            color: t().border,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..container::Style::default()
    }
}

/// How serious a toast is; it picks the toast's colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

/// The background and text colour of a toast of `kind`. The text is ink or white, whichever reads
/// better on the background.
pub fn toast_colors(kind: ToastKind, tokens: &Tokens, accent: Color) -> (Color, Color) {
    let bg = match kind {
        ToastKind::Info => accent,
        ToastKind::Success => tokens.success,
        ToastKind::Warning => tokens.warning,
        ToastKind::Error => tokens.danger,
    };
    let white = c(0x00fc_fefe);
    let fg = if contrast(INK, bg) >= contrast(white, bg) {
        INK
    } else {
        white
    };
    (bg, fg)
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
        background: Some(Background::Color(t().bg_sidebar)),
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
        let t = t();
        let background = match (selected, status) {
            (true, _) => Some(Background::Color(t.bg_selected)),
            (false, button::Status::Hovered | button::Status::Pressed) => {
                Some(Background::Color(t.bg_hover))
            }
            _ => None,
        };
        button::Style {
            background,
            text_color: if selected { t.text } else { t.text_muted },
            border: border::rounded(radius),
            ..button::Style::default()
        }
    }
}

/// Rail icon: round when idle, squarer when selected or hovered (a common, friendly cue). The
/// selected tile is `accent` with the ink icon colour; idle tiles use `base`. The rail is dark in
/// both themes, so the text colours are the theme independent rail ones.
pub fn rail(
    selected: bool,
    base: Color,
    accent: Color,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let t = t();
        let hot = selected || matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(if selected { accent } else { base })),
            text_color: if selected {
                t.rail_icon_selected_fg
            } else if hot {
                t.rail_icon_hover
            } else {
                t.rail_icon
            },
            border: border::rounded(if hot { 14.0 } else { 24.0 }),
            ..button::Style::default()
        }
    }
}

/// A user accent swatch: a filled round tile.
pub fn swatch(color: Color) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, _| button::Style {
        background: Some(Background::Color(color)),
        text_color: t().text_on_accent,
        border: border::rounded(14),
        ..button::Style::default()
    }
}

pub fn primary(accent: Color) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let t = t();
        // The hover and pressed steps of the design system belong to the default accent; a user
        // accent gets the same lightness steps.
        let c = match status {
            button::Status::Hovered => step(accent, t.accent, t.accent_hover),
            button::Status::Pressed => step(accent, t.accent, t.accent_pressed),
            button::Status::Disabled => with_alpha(accent, 0.4),
            button::Status::Active => accent,
        };
        button::Style {
            background: Some(Background::Color(c)),
            text_color: t.text_on_accent,
            border: border::rounded(8),
            ..button::Style::default()
        }
    }
}

/// Moves `c` by the same per-channel difference as `from` to `to`.
fn step(c: Color, from: Color, to: Color) -> Color {
    let f = |c: f32, a: f32, b: f32| (c + (b - a)).clamp(0.0, 1.0);
    Color {
        r: f(c.r, from.r, to.r),
        g: f(c.g, from.g, to.g),
        b: f(c.b, from.b, to.b),
        a: c.a,
    }
}

pub fn secondary(_: &Theme, status: button::Status) -> button::Style {
    let t = t();
    let c = if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        t.bg_selected
    } else {
        t.bg_raised
    };
    button::Style {
        background: Some(Background::Color(c)),
        // Greyed out when it can't be pressed.
        text_color: if matches!(status, button::Status::Disabled) {
            t.text_faint
        } else {
            t.text
        },
        border: border::rounded(8),
        ..button::Style::default()
    }
}

pub fn danger(_: &Theme, status: button::Status) -> button::Style {
    let t = t();
    let c = match status {
        button::Status::Hovered => t.danger_hover,
        button::Status::Pressed => t.danger_pressed,
        _ => t.danger,
    };
    button::Style {
        background: Some(Background::Color(c)),
        text_color: t.text_on_danger,
        border: border::rounded(8),
        ..button::Style::default()
    }
}

/// A menu entry that takes something away: quiet like the others, in the danger colour.
pub fn danger_item(theme: &Theme, status: button::Status) -> button::Style {
    let mut style = flat(false, 6.0)(theme, status);
    style.text_color = t().danger;
    style
}

pub fn input(accent: Color) -> impl Fn(&Theme, text_input::Status) -> text_input::Style {
    move |_, status| {
        let t = t();
        let focused = matches!(status, text_input::Status::Focused { .. });
        text_input::Style {
            background: Background::Color(t.bg_panel),
            border: Border {
                color: if focused {
                    t.focus_ring
                } else {
                    t.border_strong
                },
                width: if focused { 1.5 } else { 1.0 },
                radius: 8.0.into(),
            },
            icon: t.text_muted,
            placeholder: t.text_muted,
            value: t.text,
            selection: with_alpha(accent, 0.4),
        }
    }
}

pub fn editor(accent: Color) -> impl Fn(&Theme, text_editor::Status) -> text_editor::Style {
    move |_, status| {
        let t = t();
        let focused = matches!(status, text_editor::Status::Focused { .. });
        text_editor::Style {
            background: Background::Color(t.bg_raised),
            border: Border {
                color: if focused { t.focus_ring } else { t.border },
                width: if focused { 1.5 } else { 1.0 },
                radius: 10.0.into(),
            },
            placeholder: t.text_muted,
            value: t.text,
            selection: with_alpha(accent, 0.4),
        }
    }
}

/// The back and forward arrows at the top of the rail: bare, brighter on hover, dim when off.
/// The back/forward strip at the top of the rail: the rail's colour, a little lighter.
pub fn rail_strip_bg() -> Color {
    let r = rail_bg();
    let up = |c: f32| c + (1.0 - c) * 0.05;
    Color::from_rgb(up(r.r), up(r.g), up(r.b))
}

/// A back/forward button in the rail's strip: square and flat, shaded on hover.
pub fn rail_strip_nav(theme: &Theme, status: button::Status) -> button::Style {
    button::Style {
        border: border::rounded(0),
        ..rail_nav(theme, status)
    }
}

pub fn rail_nav(_: &Theme, status: button::Status) -> button::Style {
    let t = t();
    let (background, text_color) = match status {
        button::Status::Hovered | button::Status::Pressed => {
            (Some(Background::Color(t.bg_hover)), t.rail_icon_hover)
        }
        button::Status::Disabled => (None, t.rail_icon.scale_alpha(0.3)),
        button::Status::Active => (None, t.rail_icon),
    };
    button::Style {
        background,
        text_color,
        border: border::rounded(6),
        ..button::Style::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    // The same vectors are in the web's `members.spec.ts`: the same person has the same colour
    // in both apps.
    #[test]
    fn a_person_has_the_colour_the_web_gives() {
        for (seed, hue) in [
            ("alice@chat.example", 284),
            ("zo\u{eb}@b\u{fc}cher.example", 210),
            ("\u{1f98a}fox@chat.example", 131),
            ("persona:work", 55),
        ] {
            assert_eq!(hue_of(seed), hue, "{seed}");
        }
        // hsl(284 45% 38%)
        assert_eq!(
            avatar_color("alice@chat.example").into_rgba8(),
            [117, 53, 141, 255]
        );
    }

    #[test]
    fn every_toast_is_readable_in_both_themes() {
        for tokens in [&tokens_gen::DARK, &tokens_gen::LIGHT] {
            for accent in tokens.accents {
                for kind in [
                    ToastKind::Info,
                    ToastKind::Success,
                    ToastKind::Warning,
                    ToastKind::Error,
                ] {
                    let (bg, fg) = toast_colors(kind, tokens, accent);
                    assert!(contrast(fg, bg) >= 4.5, "{kind:?} on {bg:?}");
                }
            }
        }
        let dark = &tokens_gen::DARK;
        let error = toast_colors(ToastKind::Error, dark, dark.accents[0]).0;
        let success = toast_colors(ToastKind::Success, dark, dark.accents[0]).0;
        assert_ne!(error, success, "the kinds look different");
    }

    /// The mode is global, so tests that switch it take turns.
    static MODE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn json() -> Value {
        serde_json::from_str(include_str!("../assets/design/tokens.json")).unwrap()
    }

    /// A palette name or `#rrggbb[aa]` literal as a colour.
    fn resolve(tokens: &Value, v: &str) -> Color {
        let hex = tokens["palette"][v]
            .as_str()
            .unwrap_or(v)
            .trim_start_matches('#');
        let n = |i: usize| f32::from(u8::from_str_radix(&hex[i..i + 2], 16).unwrap()) / 255.0;
        Color {
            r: n(0),
            g: n(2),
            b: n(4),
            a: if hex.len() == 8 { n(6) } else { 1.0 },
        }
    }

    fn same(a: Color, b: Color) -> bool {
        [a.r - b.r, a.g - b.g, a.b - b.b, a.a - b.a]
            .iter()
            .all(|d| d.abs() < 0.002)
    }

    #[test]
    fn every_role_of_tokens_json_matches_the_tokens_of_both_themes() {
        let tokens = json();
        for (name, mode) in [("dark", ThemeMode::Dark), ("light", ThemeMode::Light)] {
            let ours = mode.tokens().roles();
            let mut want = Vec::new();
            for (role, v) in tokens["themes"][name].as_object().unwrap() {
                if !role.starts_with("shadow") {
                    want.push((role.clone(), resolve(&tokens, v.as_str().unwrap())));
                }
            }
            for (role, v) in tokens["rail"].as_object().unwrap() {
                if role != "note" {
                    want.push((
                        format!("rail.{role}"),
                        resolve(&tokens, v.as_str().unwrap()),
                    ));
                }
            }
            assert_eq!(want.len(), ours.len(), "{name}: a role is missing or extra");
            for (role, color) in want {
                let (_, got) = ours
                    .iter()
                    .find(|(r, _)| *r == role)
                    .unwrap_or_else(|| panic!("{name}: no field for {role}"));
                assert!(same(*got, color), "{name} {role}: {got:?} != {color:?}");
            }
        }
    }

    #[test]
    fn accents_and_avatars_match_tokens_json() {
        let tokens = json();
        let accents = tokens["accents"].as_array().unwrap();
        assert_eq!(accents.len(), ACCENT_NAMES.len());
        for (name, mode) in [("dark", ThemeMode::Dark), ("light", ThemeMode::Light)] {
            for (i, a) in accents.iter().enumerate() {
                assert_eq!(a["name"].as_str().unwrap(), ACCENT_NAMES[i]);
                assert!(same(
                    mode.tokens().accents[i],
                    resolve(&tokens, a[name].as_str().unwrap())
                ));
            }
            let avatars = tokens["avatar"].as_array().unwrap();
            assert_eq!(avatars.len(), mode.tokens().avatars.len());
            for (i, a) in avatars.iter().enumerate() {
                assert!(same(
                    mode.tokens().avatars[i],
                    resolve(&tokens, a.as_str().unwrap())
                ));
            }
        }
    }

    #[test]
    fn dark_is_the_default_and_the_mode_switches_what_t_returns() {
        let _g = MODE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(ThemeMode::default(), ThemeMode::Dark);
        set_mode(ThemeMode::Light);
        assert!(same(t().bg_main, resolve(&json(), "mist")));
        set_mode(ThemeMode::Dark);
        assert!(same(t().bg_main, resolve(&json(), "night")));
    }

    #[test]
    fn pale_role_colours_become_readable_on_the_light_theme() {
        let _g = MODE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        set_mode(ThemeMode::Light);
        let pale = Color::from_rgb8(190, 196, 210);
        let bg = t().bg_main;
        assert!(contrast(pale, bg) < 3.0);
        assert!(contrast(readable(pale, bg), bg) >= 4.5);
        let green = Color::from_rgb8(30, 90, 50);
        assert!(same(readable(green, bg), green));
        set_mode(ThemeMode::Dark);
    }

    #[test]
    fn modes_parse_from_their_names() {
        assert_eq!(ThemeMode::parse("Light"), Some(ThemeMode::Light));
        assert_eq!(ThemeMode::parse(" dark "), Some(ThemeMode::Dark));
        assert_eq!(ThemeMode::parse("system"), None);
    }

    #[test]
    fn presence_states_differ_in_shape() {
        use std::collections::HashSet;
        let shapes: HashSet<_> = [
            Presence::Online,
            Presence::Idle,
            Presence::Dnd,
            Presence::Offline,
        ]
        .into_iter()
        .map(|p| format!("{:?}", presence_shape(p)))
        .collect();
        assert_eq!(shapes.len(), 4);
        assert_eq!(presence_shape(Presence::Online), PresenceShape::Dot);
        assert_eq!(presence_shape(Presence::Offline), PresenceShape::Ring);
    }
}
