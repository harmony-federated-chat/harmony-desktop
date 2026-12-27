// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The line icons of the web app (`Icon.svelte`), and the one icon button with its tooltip that
//! the whole app uses, so that size, hover and tooltip are the same everywhere.

use iced::widget::{button, container, svg, text, tooltip};
use iced::{Color, Element};

use crate::app::Msg;
use crate::theme;

macro_rules! icons {
    ($($name:ident => $file:literal),* $(,)?) => {
        $(pub const $name: &[u8] = include_bytes!(concat!("../assets/icons/", $file, ".svg"));)*
    };
}

icons! {
    BELL_OFF => "bell-off", CHECKS => "checks", CHEVRON => "chevron", CLIP => "clip", EDIT => "edit",
    HEADPHONES => "headphones", HEADPHONES_OFF => "headphones-off", LEFT => "left", LINK => "link",
    LOCK => "lock", MIC => "mic", MIC_OFF => "mic-off", MIC_OFF_SERVER => "mic-off-server",MORE => "more", PEOPLE => "people",
    PHONE => "phone", PHONE_OFF => "phone-off", PIN => "pin", PLUS => "plus", REPLY => "reply",
    RIGHT => "right", SCREEN => "screen", SEARCH => "search", SEND => "send",
    SETTINGS => "settings", SMILE => "smile", SPEAKER => "speaker", THREAD => "thread",
    VIDEO => "video", VIDEO_OFF => "video-off", CLOSE => "x", WRITE => "write",
    EXPAND => "expand", SHRINK => "shrink", DOWN => "down", UP => "up",
    MOBILE => "mobile", COMPUTER => "computer",
}

/// An icon, `size` square, in `color`.
pub fn icon<'a>(bytes: &'static [u8], size: f32, color: Color) -> Element<'a, Msg> {
    svg(svg::Handle::from_memory(bytes))
        .width(size)
        .height(size)
        // The colour of an svg's style has no alpha: a dimmed one goes by opacity.
        .opacity(color.a)
        .style(move |_, _| svg::Style { color: Some(color) })
        .into()
}

/// `content` with `label` as its tooltip.
pub fn tip<'a>(
    content: impl Into<Element<'a, Msg>>,
    label: impl Into<String>,
    at: tooltip::Position,
) -> Element<'a, Msg> {
    tooltip(
        content,
        container(text(label.into()).size(12))
            .padding([4, 8])
            .style(theme::card),
        at,
    )
    .gap(4)
    .into()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Look {
    Plain,
    /// The thing it opens is open.
    Active,
    /// Switched on (muted, camera on): filled with the accent.
    On(Color),
    Danger,
}

/// How big the button is.
#[derive(Debug, Clone, Copy)]
pub enum Size {
    /// Headers, the composer, the user's panel, call controls.
    Normal,
    /// Over a message, in a row of a list, in a lane's header.
    Small,
}

impl Size {
    /// The side of the button and of its icon.
    pub fn sides(self) -> (f32, f32) {
        match self {
            Self::Normal => (32.0, 18.0),
            Self::Small => (26.0, 16.0),
        }
    }
}

/// The colour of an icon button's picture; dimmed while it cannot be pressed.
fn glyph_color(look: Look, enabled: bool) -> Color {
    let t = theme::t();
    let color = match look {
        Look::Plain => t.text_muted,
        Look::Active => t.text,
        Look::On(_) => t.text_on_accent,
        Look::Danger => t.danger,
    };
    if enabled {
        color
    } else {
        color.scale_alpha(0.35)
    }
}

/// An icon button with the tooltip `label`. `msg` is `None` while it cannot be pressed.
pub fn icon_button<'a>(
    bytes: &'static [u8],
    label: impl Into<String>,
    msg: Option<Msg>,
    look: Look,
    size: Size,
    at: tooltip::Position,
) -> Element<'a, Msg> {
    let (square, glyph) = size.sides();
    let color = glyph_color(look, msg.is_some());
    let face = container(icon(bytes, glyph, color))
        .center_x(square)
        .center_y(square);
    let b = button(face).padding(0).on_press_maybe(msg);
    let b = match look {
        Look::On(accent) => b.style(theme::primary(accent)),
        _ => b.style(theme::flat(look == Look::Active, 6.0)),
    };
    tip(b, label, at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_button_that_cannot_be_pressed_is_dimmed_whatever_its_look() {
        for look in [Look::Plain, Look::Active, Look::Danger] {
            let (on, off) = (glyph_color(look, true), glyph_color(look, false));
            assert!(off.a < on.a * 0.5, "{look:?}");
        }
    }
}
