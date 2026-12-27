// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Draws a parsed message (chat spec §2.9.6, parser in `harmony-markdown`) as iced widgets.
//!
//! Safety rules of the spec live here: nothing is loaded from the text, links show their target
//! next to the label, and only the targets the parser accepts can be clicked.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

use harmony_markdown::{Block, Inline, ListItem};
use iced::widget::text::Span;
use iced::widget::{Column, button, column, container, row, span, text};
use iced::{Color, Font, Length, Padding, font};

use crate::app::Msg;
use crate::backend::{ChannelId, MessageId};
use crate::fonts::EMOJI;
use crate::richtext::{self, Token};
use crate::select::text::{Info, Picture, Text};
use crate::state::Chat;
use crate::theme;
use crate::view::El;

/// What a clicked piece of message text does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MdLink {
    /// A link target (always `http`, `https` or `harmony`).
    Url(String),
    /// The spoiler with this number in the message (in reading order).
    Spoiler(usize),
    /// A marker where a custom emoji is drawn as a picture (its key among the loaded pictures,
    /// and its name); not clickable.
    Emoji(String, String),
    /// A link to a channel.
    Channel(String),
}

/// What the renderer needs to know about the message and the viewer.
pub struct Ctx<'c> {
    pub chat: &'c Chat,
    /// Where the content stands: people are named as that place shows them.
    pub nav: crate::state::Nav,
    /// The loaded pictures, for custom emoji.
    pub images: &'c crate::images::ImageCache,
    pub message: &'c MessageId,
    /// The pictures of other communities' emoji that came with the message.
    pub pictures: &'c [crate::backend::Expression],
    /// The message is this account's and not confirmed yet.
    pub mine: bool,
    pub revealed: &'c HashSet<(MessageId, usize)>,
    pub size: f32,
    pub color: Color,
    pub accent: Color,
}

type Sp = Span<'static, MdLink, Font>;

/// The inherited look of the text being drawn.
#[derive(Clone, Copy)]
#[allow(clippy::struct_excessive_bools)]
struct Style {
    bold: bool,
    italic: bool,
    strike: bool,
    underline: bool,
    color: Color,
    /// Inside a spoiler that is not revealed: drawn as a block, a click reveals it.
    hidden: Option<usize>,
}

impl Style {
    fn font(self) -> Font {
        Font {
            weight: if self.bold {
                font::Weight::Bold
            } else {
                font::Weight::Normal
            },
            style: if self.italic {
                font::Style::Italic
            } else {
                font::Style::Normal
            },
            // The app's Inter has no italic face, and the text engine does not slant one: italic
            // words come from the system's sans-serif.
            ..if self.italic {
                Font::DEFAULT
            } else {
                crate::fonts::SANS
            }
        }
    }
}

/// The web's line height of message text.
const LINE: iced::widget::text::LineHeight = iced::widget::text::LineHeight::Relative(1.45);

/// Message text as a widget.
pub fn render(ctx: &Ctx<'_>, content: &str) -> El<'static> {
    let doc = harmony_markdown::parse(content);
    let mut spoilers = 0;
    // A message of nothing but emoji shows them big.
    let size = if emoji_only(&doc.blocks) {
        ctx.size * 2.4
    } else {
        ctx.size
    };
    blocks(ctx, &doc.blocks, &mut spoilers, size)
}

fn click(message: &MessageId, link: MdLink) -> Msg {
    match link {
        MdLink::Url(u) => Msg::OpenLink(u),
        MdLink::Spoiler(i) => Msg::RevealSpoiler(message.clone(), i),
        MdLink::Emoji(..) => Msg::Hover(None),
        MdLink::Channel(c) => Msg::OpenChannelLink(ChannelId::new(c)),
    }
}

/// Text of the message that can be marked.
fn selectable(ctx: &Ctx<'_>, info: Info, spans: Vec<Sp>, size: f32) -> Text {
    Text::new(info, spans, size, marked(ctx), click).line_height(LINE)
}

/// `lead` is the mark of a list item before the text, `glue` that it goes on in the line of the
/// text before it.
fn info(ctx: &Ctx<'_>, lead: &str, glue: bool) -> Info {
    Info {
        message: ctx.message.clone(),
        lead: lead.to_owned(),
        glue,
    }
}

/// The colour over marked text, as in the text fields.
fn marked(ctx: &Ctx<'_>) -> Color {
    theme::with_alpha(ctx.accent, 0.4)
}

fn blocks(ctx: &Ctx<'_>, bs: &[Block], spoilers: &mut usize, size: f32) -> El<'static> {
    let mut col = Column::new().spacing(4);
    for b in bs {
        col = col.push(block(ctx, b, spoilers, size, 0));
    }
    col.into()
}

/// `level` is how deep a list is inside others.
fn block(ctx: &Ctx<'_>, b: &Block, spoilers: &mut usize, size: f32, level: usize) -> El<'static> {
    match b {
        Block::Paragraph(c) => paragraph(ctx, c, spoilers, size, false, ""),
        Block::Heading { level, content } => {
            let size = match level {
                1 => size * 1.6,
                2 => size * 1.35,
                _ => size * 1.15,
            };
            paragraph(ctx, content, spoilers, size, true, "")
        }
        Block::Quote(inner) => {
            // A left bar from a hard-edged gradient: a bar widget that fills the height collapses
            // inside the scrollable timeline.
            let bar = theme::with_alpha(ctx.accent, 0.8);
            let none = Color::TRANSPARENT;
            let grad = iced::gradient::Linear::new(iced::Radians(std::f32::consts::FRAC_PI_2))
                .add_stop(0.0, bar)
                .add_stop(0.012, bar)
                .add_stop(0.012, none)
                .add_stop(1.0, none);
            container(blocks(ctx, inner, spoilers, size))
                .padding(Padding {
                    left: 14.0,
                    ..Padding::ZERO
                })
                .style(move |_| container::Style {
                    background: Some(iced::Background::Gradient(grad.into())),
                    ..container::Style::default()
                })
                .into()
        }
        Block::CodeBlock { lang, text } => code_block(ctx, lang.as_deref(), text, size),
        Block::List {
            ordered,
            start,
            items,
        } => list(ctx, (*ordered, *start), items, spoilers, size, level),
    }
}

fn list(
    ctx: &Ctx<'_>,
    (ordered, start): (bool, u32),
    items: &[ListItem],
    spoilers: &mut usize,
    size: f32,
    level: usize,
) -> El<'static> {
    let mut col = Column::new().spacing(2);
    for (i, it) in items.iter().enumerate() {
        let marker = if ordered {
            format!("{}.", u64::from(start) + i as u64)
        } else {
            "\u{2022}".to_owned()
        };
        let lead = format!("{}{marker} ", "  ".repeat(level));
        let mut body = Column::new().spacing(2);
        body = body.push(paragraph(ctx, &it.content, spoilers, size, false, &lead));
        for sub in &it.sub {
            body = body.push(block(ctx, sub, spoilers, size, level + 1));
        }
        col = col.push(
            row![
                container(text(marker).size(size).color(theme::t().text_muted))
                    .width(26)
                    .align_x(iced::alignment::Horizontal::Right),
                body
            ]
            .spacing(6),
        );
    }
    col.into()
}

fn paragraph(
    ctx: &Ctx<'_>,
    content: &[Inline],
    spoilers: &mut usize,
    size: f32,
    heading: bool,
    lead: &str,
) -> El<'static> {
    let style = Style {
        bold: heading,
        italic: false,
        strike: false,
        underline: false,
        color: ctx.color,
        hidden: None,
    };
    let mut spans = vec![];
    inlines(ctx, content, style, spoilers, &mut spans);
    if spans
        .iter()
        .any(|s| matches!(s.link, Some(MdLink::Emoji(..))))
    {
        return flow(ctx, spans, size, lead);
    }
    selectable(ctx, info(ctx, lead, false), spans, size).into()
}

/// Whether the document is one paragraph of emoji, Unicode or custom, and white space.
fn emoji_only(bs: &[Block]) -> bool {
    let [Block::Paragraph(c)] = bs else {
        return false;
    };
    let mut any = false;
    for n in c {
        match n {
            Inline::Emoji { .. } => any = true,
            Inline::Text(t) => {
                for tok in richtext::split_emoji(t) {
                    match tok {
                        Token::Emoji(_) => any = true,
                        Token::Text(s) if s.trim().is_empty() => {}
                        _ => return false,
                    }
                }
            }
            _ => return false,
        }
    }
    any
}

/// A paragraph with custom emoji pictures in it: words and pictures in a wrapping row, line by
/// line (a picture cannot sit inside one run of text). Words keep their style.
fn flow(ctx: &Ctx<'_>, spans: Vec<Sp>, size: f32, lead: &str) -> El<'static> {
    let mut lines: Vec<Vec<El<'static>>> = vec![vec![]];
    let mut word: Vec<Sp> = vec![];
    // The first piece starts the paragraph, the others go on in it.
    let mut first = true;
    let place = |first: &mut bool| {
        let first = std::mem::take(first);
        info(ctx, if first { lead } else { "" }, !first)
    };
    let flush = |word: &mut Vec<Sp>, line: &mut Vec<El<'static>>, first: &mut bool| {
        if !word.is_empty() {
            line.push(selectable(ctx, place(first), std::mem::take(word), size).into());
        }
    };
    for sp in spans {
        if let Some(MdLink::Emoji(key, name)) = &sp.link {
            let line = lines.last_mut().expect("a line");
            flush(&mut word, line, &mut first);
            let words = format!(":{name}:");
            let picture = emoji_picture(ctx, key, size);
            line.push(Picture::new(place(&mut first), words, picture, marked(ctx)).into());
            continue;
        }
        for piece in sp.text.split_inclusive(char::is_whitespace) {
            let mut s = sp.clone();
            s.text = piece.to_owned().into();
            word.push(s);
            if piece.ends_with('\n') {
                flush(&mut word, lines.last_mut().expect("a line"), &mut first);
                lines.push(vec![]);
            } else if piece.ends_with(char::is_whitespace) {
                flush(&mut word, lines.last_mut().expect("a line"), &mut first);
            }
        }
    }
    flush(&mut word, lines.last_mut().expect("a line"), &mut first);
    let mut col = Column::new();
    for l in lines {
        col = col.push(row(l).wrap());
    }
    col.into()
}

/// A custom emoji at about the height of the text.
fn emoji_picture(ctx: &Ctx<'_>, id: &str, size: f32) -> El<'static> {
    let px = size * 1.4;
    match ctx.images.at(id, px, px) {
        Some(h) => iced::widget::image(h.clone())
            .width(px)
            .height(px)
            .content_fit(iced::ContentFit::Contain)
            .into(),
        None => container(text("").size(size)).width(px).height(px).into(),
    }
}

fn inlines(ctx: &Ctx<'_>, nodes: &[Inline], style: Style, spoilers: &mut usize, out: &mut Vec<Sp>) {
    for n in nodes {
        inline(ctx, n, style, spoilers, out);
    }
}

/// A span in `style`; inside a hidden spoiler it is a block of the background colour.
fn styled(text: impl Into<String>, style: Style) -> Sp {
    let mut s: Sp = span(text.into()).font(style.font());
    if let Some(i) = style.hidden {
        s = s
            .color(hidden())
            .background(iced::Background::Color(hidden()))
            .link(MdLink::Spoiler(i));
    } else {
        s = s
            .color(style.color)
            .strikethrough(style.strike)
            .underline(style.underline);
    }
    s
}

/// The colour of a spoiler that is not revealed.
fn hidden() -> Color {
    theme::t().bg_selected
}

fn inline(ctx: &Ctx<'_>, n: &Inline, style: Style, spoilers: &mut usize, out: &mut Vec<Sp>) {
    let chip = |label: String, strong: bool| -> Sp {
        let s = styled(
            label,
            Style {
                underline: false,
                strike: false,
                ..style
            },
        );
        if style.hidden.is_some() {
            return s;
        }
        s.color(if strong { theme::t().text } else { ctx.accent })
            .background(iced::Background::Color(theme::with_alpha(
                ctx.accent,
                if strong { 0.45 } else { 0.2 },
            )))
            .border(iced::Border {
                radius: 4.0.into(),
                ..iced::Border::default()
            })
            .padding([0, 2])
    };
    match n {
        Inline::Text(t) => {
            for tok in richtext::split_emoji(t) {
                match tok {
                    Token::Emoji(e) => {
                        let mut s = styled(e, style);
                        if style.hidden.is_none() {
                            s = s.font(EMOJI);
                        }
                        out.push(s);
                    }
                    Token::Text(t) => out.push(styled(t, style)),
                    _ => {}
                }
            }
        }
        Inline::Br => out.push(styled("\n", style)),
        Inline::Em(c) => inlines(
            ctx,
            c,
            Style {
                italic: true,
                ..style
            },
            spoilers,
            out,
        ),
        Inline::Strong(c) => inlines(
            ctx,
            c,
            Style {
                bold: true,
                ..style
            },
            spoilers,
            out,
        ),
        Inline::Underline(c) => {
            inlines(
                ctx,
                c,
                Style {
                    underline: true,
                    ..style
                },
                spoilers,
                out,
            );
        }
        Inline::Strike(c) => inlines(
            ctx,
            c,
            Style {
                strike: true,
                ..style
            },
            spoilers,
            out,
        ),
        Inline::Spoiler(c) => {
            let i = *spoilers;
            *spoilers += 1;
            if ctx.revealed.contains(&(ctx.message.clone(), i)) {
                // Revealed: the text on a faint block.
                let start = out.len();
                inlines(ctx, c, style, spoilers, out);
                for s in &mut out[start..] {
                    *s = s
                        .clone()
                        .background(iced::Background::Color(theme::with_alpha(hidden(), 0.6)));
                }
            } else {
                inlines(
                    ctx,
                    c,
                    Style {
                        hidden: Some(i),
                        ..style
                    },
                    spoilers,
                    out,
                );
            }
        }
        Inline::Code(t) => {
            let mut s = styled(t.clone(), style).font(Font::MONOSPACE);
            if style.hidden.is_none() {
                s = s
                    .background(iced::Background::Color(theme::t().bg_code))
                    .border(iced::Border {
                        radius: 4.0.into(),
                        ..iced::Border::default()
                    })
                    .padding([0, 3]);
            }
            out.push(s);
        }
        Inline::Link { label, url } => {
            let link_style = Style {
                color: ctx.accent,
                underline: true,
                ..style
            };
            let start = out.len();
            inlines(ctx, label, link_style, spoilers, out);
            if style.hidden.is_none() {
                // Link text, then the target in brackets (spec §2.9.6.5): never hidden.
                let shown_label = plain_of(label);
                if shown_label != *url {
                    out.push(
                        styled(
                            format!(" ({url})"),
                            Style {
                                color: theme::t().text_muted,
                                underline: true,
                                ..style
                            },
                        )
                        .link(MdLink::Url(url.clone())),
                    );
                }
                // A spoiler in the label is still hidden, and an emoji a picture.
                for s in out[start..].iter_mut().filter(|s| s.link.is_none()) {
                    *s = s.clone().link(MdLink::Url(url.clone()));
                }
            }
        }
        Inline::Mention(fid) => {
            let id = crate::backend::UserId::new(fid.clone());
            let mine = id == ctx.chat.me.id;
            out.push(chip(
                format!("@{}", ctx.chat.user_name_in(&ctx.nav, &id)),
                mine,
            ));
        }
        Inline::Everyone => out.push(chip("@everyone".to_owned(), true)),
        Inline::Role(id) => {
            let role = ctx.chat.role(&crate::backend::RoleId::new(id.clone()));
            let label = role.map_or_else(|| "@deleted-role".to_owned(), |r| format!("@{}", r.name));
            let (fg, bg) = theme::role_mention(role.and_then(|r| r.color), ctx.accent);
            let mut s = chip(label, false);
            if style.hidden.is_none() {
                s = s.color(fg).background(iced::Background::Color(bg));
            }
            out.push(s);
        }
        Inline::Channel(id) => {
            let name = ctx.chat.channel_name(id);
            let known = name.is_some();
            let mut s = chip(
                format!("#{}", name.unwrap_or_else(|| "unknown".to_owned())),
                false,
            );
            // Hidden in a spoiler, the press reveals it instead.
            if known && style.hidden.is_none() {
                s = s.link(MdLink::Channel(id.clone()));
            }
            out.push(s);
        }
        Inline::Emoji { name, id } => {
            // The community's own picture, or the one that came with the message; else `:name:`.
            let pictures: Vec<_> = (ctx.pictures.iter())
                .filter(|e| &e.id == id)
                .map(|e| e.picture.clone())
                .collect();
            let source = (ctx.chat.emoji_ref(&ctx.nav, id, &pictures, ctx.mine))
                .map(|r| r.key())
                .filter(|key| !ctx.images.failed(key));
            if style.hidden.is_none()
                && let Some(key) = source
            {
                out.push(span("\u{FFFC}").link(MdLink::Emoji(key, name.clone())));
            } else {
                out.push(styled(format!(":{name}:"), style));
            }
        }
    }
}

/// The plain text of some inlines (to compare a link label with its target).
fn plain_of(nodes: &[Inline]) -> String {
    let doc = harmony_markdown::Document {
        blocks: vec![Block::Paragraph(nodes.to_vec())],
    };
    doc.to_plain_text()
}

// ---- code blocks ----

fn code_block(ctx: &Ctx<'_>, lang: Option<&str>, code: &str, size: f32) -> El<'static> {
    let header = row![
        text(lang.unwrap_or("code").to_owned())
            .size(11)
            .color(theme::t().text_faint)
            .width(Length::Fill),
        button(text("Copy").size(11))
            .padding([1, 8])
            .on_press(Msg::CopyText(code.to_owned()))
            .style(theme::secondary),
    ]
    .align_y(iced::Alignment::Center);
    let body = Text::new(
        info(ctx, "", false),
        highlight(lang, code),
        size - 1.0,
        marked(ctx),
        click,
    )
    .font(Font::MONOSPACE);
    container(column![header, body].spacing(4))
        .padding(Padding {
            top: 6.0,
            right: 10.0,
            bottom: 8.0,
            left: 10.0,
        })
        .width(Length::Fill)
        .style(theme::code)
        .into()
}

/// One coloured run of code.
type Run = (String, Option<Color>, Font);

type Cache = Mutex<HashMap<(Option<String>, String), Vec<Run>>>;

static HIGHLIGHTED: LazyLock<Cache> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// The spans of `code`, coloured by the syntax of `lang` (plain when it is unknown). Results are
/// cached, because the view is drawn many times per second.
fn highlight(lang: Option<&str>, code: &str) -> Vec<Sp> {
    let key = (lang.map(str::to_lowercase), code.to_owned());
    let runs = {
        let mut cache = HIGHLIGHTED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cache.len() > 256 {
            cache.clear();
        }
        cache
            .entry(key)
            .or_insert_with(|| highlight_runs(lang, code))
            .clone()
    };
    runs.into_iter()
        .map(|(t, color, font)| {
            let s: Sp = span(t).font(font);
            s.color(color.unwrap_or(theme::t().text))
        })
        .collect()
}

fn highlight_runs(lang: Option<&str>, code: &str) -> Vec<Run> {
    let mut out: Vec<Run> = vec![];
    let Some(token) = lang else {
        return vec![(code.to_owned(), None, Font::MONOSPACE)];
    };
    let mut hl = iced::highlighter::Stream::new(&iced::highlighter::Settings {
        theme: iced::highlighter::Theme::Base16Eighties,
        token: token.to_lowercase(),
    });
    for (n, line) in code.split('\n').enumerate() {
        if n > 0 {
            out.push(("\n".to_owned(), None, Font::MONOSPACE));
        }
        let mut at = 0;
        for (range, h) in hl.highlight_line(line) {
            if range.start > at {
                out.push((line[at..range.start].to_owned(), None, Font::MONOSPACE));
            }
            out.push((
                line[range.clone()].to_owned(),
                h.color(),
                h.font().unwrap_or(Font::MONOSPACE),
            ));
            at = range.end;
        }
        if at < line.len() {
            out.push((line[at..].to_owned(), None, Font::MONOSPACE));
        }
        hl.commit();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_text_is_in_the_apps_font_except_italic_which_it_has_no_face_for() {
        for (bold, italic) in [(false, false), (true, false), (false, true), (true, true)] {
            let style = Style {
                bold,
                italic,
                strike: false,
                underline: false,
                color: Color::BLACK,
                hidden: None,
            };
            let font = style.font();
            let family = if italic {
                Font::DEFAULT.family
            } else {
                crate::fonts::SANS.family
            };
            assert_eq!(
                (font.family, font.style == font::Style::Italic),
                (family, italic)
            );
        }
    }
    use crate::backend::{Presence, User, UserId};

    fn me() -> User {
        User {
            id: UserId::new("u-me"),
            name: "Me".to_owned(),
            handle: "me@example.org".to_owned(),
            presence: Presence::Online,
            status: crate::status::UserStatus::default(),
            avatar: None,
            bot: false,
            persona: None,
        }
    }

    fn draw(content: &str, revealed: &HashSet<(MessageId, usize)>) {
        let chat = Chat::new(me());
        let message = MessageId::new("m1");
        let ctx = Ctx {
            chat: &chat,
            nav: crate::state::Nav::Home,
            images: &crate::images::ImageCache::default(),
            message: &message,
            pictures: &[],
            mine: false,
            revealed,
            size: 14.0,
            color: theme::t().text,
            accent: theme::accent(0),
        };
        // Building the widget tree must not panic, whatever the text.
        let _ = render(&ctx, content);
    }

    #[test]
    fn every_kind_of_content_can_be_drawn() {
        let mut open = HashSet::new();
        open.insert((MessageId::new("m1"), 0));
        for content in [
            "",
            "plain 👍 text",
            "**b** *i* __u__ ~~s~~ `c` ||spoiler|| <@u-me> @everyone <#c1> <@&r1> <:x1:id>",
            "role <@&r1> and ||<@&gone>||",
            "# h1\n## h2\n### h3\n> quote\n> > nested\n- a\n  - b\n1. x\n2. y",
            "```rust\nfn main() { println!(\"hi\"); }\n```\n```\nplain\n```\n```nolang-xyz\nz\n```",
            "[label](https://example.org/a) https://example.org/b [x](https://x.org)",
            "||**a** [l](https://a.org) `c` <@u-me>||",
        ] {
            draw(content, &HashSet::new());
            draw(content, &open);
        }
    }

    #[test]
    fn code_is_coloured_by_language() {
        let runs = highlight_runs(Some("rust"), "fn main() {}\nlet x = 1;");
        assert!(runs.iter().any(|(_, c, _)| c.is_some()), "no colours");
        let text: String = runs.iter().map(|(t, _, _)| t.as_str()).collect();
        assert_eq!(text, "fn main() {}\nlet x = 1;");
        // Unknown languages and no language stay plain and keep all the text.
        for lang in [None, Some("nonsense-lang")] {
            let runs = highlight_runs(lang, "a\nb");
            let text: String = runs.iter().map(|(t, _, _)| t.as_str()).collect();
            assert_eq!(text, "a\nb");
        }
    }
}
