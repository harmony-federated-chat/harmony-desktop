// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Splits message text into plain text, emoji and mentions, and turns what the user types
//! (`@Name`) into what the chat spec stores (`<@fid>`, spec §2.9.2) and back.
//!
//! Emoji are found here because the text renderer cannot be trusted to pick a colour emoji
//! font by itself: the view draws them in the bundled font, see `crate::fonts`.

use crate::backend::{ChannelId, RoleId, UserId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    Text(String),
    Emoji(String),
    /// `<@fid>`.
    Mention(UserId),
    /// `<@&role_id>`.
    Role(RoleId),
    /// `@everyone`.
    Everyone,
}

/// Code points that are drawn as emoji without a variation selector.
fn emoji_presentation(c: char) -> bool {
    let n = u32::from(c);
    matches!(n,
        0x231A | 0x231B | 0x23E9..=0x23EC | 0x23F0 | 0x23F3 | 0x25FD | 0x25FE | 0x2614 | 0x2615
        | 0x2648..=0x2653 | 0x267F | 0x2693 | 0x26A1 | 0x26AA | 0x26AB | 0x26BD | 0x26BE
        | 0x26C4 | 0x26C5 | 0x26CE | 0x26D4 | 0x26EA | 0x26F2 | 0x26F3 | 0x26F5 | 0x26FA
        | 0x26FD | 0x2705 | 0x270A | 0x270B | 0x2728 | 0x274C | 0x274E | 0x2753..=0x2755
        | 0x2757 | 0x2795..=0x2797 | 0x27B0 | 0x27BF | 0x2B1B | 0x2B1C | 0x2B50 | 0x2B55
        | 0x1F004 | 0x1F0CF | 0x1F18E | 0x1F191..=0x1F19A | 0x1F1E6..=0x1F1FF
        | 0x1F201 | 0x1F21A | 0x1F22F | 0x1F232..=0x1F236 | 0x1F238..=0x1F23A
        | 0x1F250 | 0x1F251 | 0x1F300..=0x1F320 | 0x1F32D..=0x1F335 | 0x1F337..=0x1F37C
        | 0x1F37E..=0x1F393 | 0x1F3A0..=0x1F3CA | 0x1F3CF..=0x1F3D3 | 0x1F3E0..=0x1F3F0
        | 0x1F3F4 | 0x1F3F8..=0x1F43E | 0x1F440 | 0x1F442..=0x1F4FC | 0x1F4FF..=0x1F53D
        | 0x1F54B..=0x1F54E | 0x1F550..=0x1F567 | 0x1F57A | 0x1F595 | 0x1F596 | 0x1F5A4
        | 0x1F5FB..=0x1F64F | 0x1F680..=0x1F6C5 | 0x1F6CC | 0x1F6D0..=0x1F6D2
        | 0x1F6D5..=0x1F6D7 | 0x1F6DC..=0x1F6DF | 0x1F6EB | 0x1F6EC | 0x1F6F4..=0x1F6FC
        | 0x1F7E0..=0x1F7EB | 0x1F7F0 | 0x1F90C..=0x1F93A | 0x1F93C..=0x1F945
        | 0x1F947..=0x1F9FF | 0x1FA70..=0x1FAFF)
}

/// Symbols that are emoji only when followed by U+FE0F (hearts, hands, arrows ...).
fn emoji_with_selector(c: char) -> bool {
    let n = u32::from(c);
    matches!(n, 0x00A9 | 0x00AE | 0x203C | 0x2049 | 0x2122 | 0x2139 | 0x2194..=0x21AA
        | 0x2328 | 0x23CF | 0x23ED..=0x23EF | 0x23F1 | 0x23F2 | 0x23F8..=0x23FA | 0x24C2
        | 0x25AA | 0x25AB | 0x25B6 | 0x25C0 | 0x25FB..=0x25FE | 0x2600..=0x2604 | 0x260E
        | 0x2611 | 0x2618 | 0x261D | 0x2620 | 0x2622 | 0x2623 | 0x2626 | 0x262A | 0x262E
        | 0x262F | 0x2638..=0x263A | 0x2640 | 0x2642 | 0x265F | 0x2660 | 0x2663 | 0x2665
        | 0x2666 | 0x2668 | 0x267B | 0x267E | 0x2692 | 0x2694..=0x2697 | 0x2699 | 0x269B
        | 0x269C | 0x26A0 | 0x26A7 | 0x26B0 | 0x26B1 | 0x26C8 | 0x26CF | 0x26D1 | 0x26D3
        | 0x26E9 | 0x26F0 | 0x26F1 | 0x26F4 | 0x26F7..=0x26F9 | 0x2702 | 0x2708 | 0x2709
        | 0x270C | 0x270D | 0x270F | 0x2712 | 0x2714 | 0x2716 | 0x271D | 0x2721 | 0x2733
        | 0x2734 | 0x2744 | 0x2747 | 0x2763 | 0x2764 | 0x27A1 | 0x2934 | 0x2935
        | 0x2B05..=0x2B07 | 0x3030 | 0x303D | 0x3297 | 0x3299 | 0x1F170 | 0x1F171
        | 0x1F17E | 0x1F17F | 0x1F202 | 0x1F237 | 0x1F321 | 0x1F324..=0x1F32C | 0x1F336
        | 0x1F37D | 0x1F396 | 0x1F397 | 0x1F399..=0x1F39B | 0x1F39E | 0x1F39F | 0x1F3CB..=0x1F3CE
        | 0x1F3D4..=0x1F3DF | 0x1F3F3 | 0x1F3F5 | 0x1F3F7 | 0x1F43F | 0x1F441 | 0x1F4FD
        | 0x1F4FE | 0x1F549 | 0x1F54A | 0x1F56F | 0x1F570 | 0x1F573..=0x1F579 | 0x1F587
        | 0x1F58A..=0x1F58D | 0x1F590 | 0x1F5A5 | 0x1F5A8 | 0x1F5B1 | 0x1F5B2 | 0x1F5BC
        | 0x1F5C2..=0x1F5C4 | 0x1F5D1..=0x1F5D3 | 0x1F5DC..=0x1F5DE | 0x1F5E1 | 0x1F5E3
        | 0x1F5E8 | 0x1F5EF | 0x1F5F3 | 0x1F5FA | 0x1F6CB | 0x1F6CD..=0x1F6CF | 0x1F6E0..=0x1F6E5
        | 0x1F6E9 | 0x1F6F0 | 0x1F6F3)
}

fn is_modifier(c: char) -> bool {
    matches!(u32::from(c), 0x1F3FB..=0x1F3FF | 0xFE0F | 0x20E3 | 0xE0020..=0xE007F)
}

/// Length in chars of the emoji sequence at the start of `chars`, or 0 if there is none.
fn emoji_len(chars: &[char]) -> usize {
    let Some(&first) = chars.first() else {
        return 0;
    };
    let mut i = 1;
    let starts = if emoji_presentation(first) {
        true
    } else if emoji_with_selector(first) {
        chars.get(1) == Some(&'\u{FE0F}')
    } else if first.is_ascii_digit() || first == '#' || first == '*' {
        // Keycaps: 1 followed by U+FE0F U+20E3.
        let keycap = chars.get(1) == Some(&'\u{FE0F}') && chars.get(2) == Some(&'\u{20E3}');
        if keycap {
            return 3;
        }
        false
    } else {
        false
    };
    if !starts {
        return 0;
    }
    // Regional indicators come in pairs (flags).
    if matches!(u32::from(first), 0x1F1E6..=0x1F1FF)
        && chars
            .get(1)
            .is_some_and(|c| matches!(u32::from(*c), 0x1F1E6..=0x1F1FF))
    {
        return 2;
    }
    loop {
        while chars.get(i).is_some_and(|c| is_modifier(*c)) {
            i += 1;
        }
        // A zero width joiner glues the next emoji on.
        if chars.get(i) == Some(&'\u{200D}') {
            let n = emoji_len(&chars[i + 1..]);
            if n > 0 {
                i += 1 + n;
                continue;
            }
        }
        return i;
    }
}

/// `<@fid>` at the start of `s`: the fid and the length in chars.
fn mention_at(chars: &[char]) -> Option<(String, usize)> {
    if chars.get(..2)? != ['<', '@'] {
        return None;
    }
    let end = chars.iter().position(|c| *c == '>')?;
    let fid: String = chars[2..end].iter().collect();
    (!fid.is_empty() && !fid.contains(char::is_whitespace) && !fid.starts_with('&'))
        .then_some((fid, end + 1))
}

/// `<@&id>` at the start of `chars`: the role id and the length in chars.
fn role_at(chars: &[char]) -> Option<(String, usize)> {
    if chars.get(..3)? != ['<', '@', '&'] {
        return None;
    }
    let end = chars.iter().position(|c| *c == '>')?;
    let id: String = chars[3..end].iter().collect();
    (!id.is_empty() && id.chars().count() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric()))
        .then_some((id, end + 1))
}

fn everyone_at(chars: &[char]) -> bool {
    let word: Vec<char> = "@everyone".chars().collect();
    chars.starts_with(&word)
        && chars
            .get(word.len())
            .is_none_or(|c| !c.is_alphanumeric() && *c != '_')
}

/// Splits `text` into plain text and emoji only, in order. Used on the text runs of a parsed
/// Markdown message, where mentions are already nodes of their own.
pub fn split_emoji(text: &str) -> Vec<Token> {
    tokenize_with(text, false)
}

/// Splits `text` into plain text, emoji and mentions, in order.
pub fn tokenize(text: &str) -> Vec<Token> {
    tokenize_with(text, true)
}

fn tokenize_with(text: &str, mentions: bool) -> Vec<Token> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = vec![];
    let mut plain = String::new();
    let flush = |plain: &mut String, out: &mut Vec<Token>| {
        if !plain.is_empty() {
            out.push(Token::Text(std::mem::take(plain)));
        }
    };
    let mut i = 0;
    while i < chars.len() {
        let rest = &chars[i..];
        let n = emoji_len(rest);
        if n > 0 {
            flush(&mut plain, &mut out);
            out.push(Token::Emoji(rest[..n].iter().collect()));
            i += n;
        } else if let Some((id, n)) = role_at(rest).filter(|_| mentions) {
            flush(&mut plain, &mut out);
            out.push(Token::Role(RoleId::new(id)));
            i += n;
        } else if let Some((fid, n)) = mention_at(rest).filter(|_| mentions) {
            flush(&mut plain, &mut out);
            out.push(Token::Mention(UserId::new(fid)));
            i += n;
        } else if mentions && everyone_at(rest) {
            flush(&mut plain, &mut out);
            out.push(Token::Everyone);
            i += "@everyone".len();
        } else {
            plain.push(chars[i]);
            i += 1;
        }
    }
    flush(&mut plain, &mut out);
    out
}

#[cfg(test)]
pub fn has_emoji(text: &str) -> bool {
    tokenize(text).iter().any(|t| matches!(t, Token::Emoji(_)))
}

/// Byte ranges of the emoji in `text`, for the composer.
pub fn emoji_ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut at = 0;
    let mut out = vec![];
    for t in tokenize(text) {
        let len = match &t {
            Token::Text(s) | Token::Emoji(s) => s.len(),
            Token::Mention(u) => u.0.len() + 3,
            Token::Role(r) => r.0.len() + 4,
            Token::Everyone => "@everyone".len(),
        };
        if matches!(t, Token::Emoji(_)) {
            out.push(at..at + len);
        }
        at += len;
    }
    out
}

// ---- mentions ----

/// What a mention suggestion stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MentionKind {
    User(UserId),
    Role(RoleId),
    /// `@everyone`.
    Everyone,
    /// `#channel`: a link, nobody is mentioned.
    Channel(ChannelId),
}

/// Which channel a name stands for, for names picked from the list or already linked.
pub type ChannelPick = (String, ChannelId);

/// Something that can be mentioned: a member, a role or everyone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mentionable {
    pub kind: MentionKind,
    pub name: String,
    /// The role's colour, for roles.
    pub color: Option<[u8; 3]>,
}

impl Mentionable {
    pub fn user(id: UserId, name: impl Into<String>) -> Self {
        Self {
            kind: MentionKind::User(id),
            name: name.into(),
            color: None,
        }
    }

    pub fn role(id: RoleId, name: impl Into<String>, color: Option<[u8; 3]>) -> Self {
        Self {
            kind: MentionKind::Role(id),
            name: name.into(),
            color,
        }
    }

    pub fn channel(id: ChannelId, name: impl Into<String>) -> Self {
        Self {
            kind: MentionKind::Channel(id),
            name: name.into(),
            color: None,
        }
    }

    pub fn everyone() -> Self {
        Self {
            kind: MentionKind::Everyone,
            name: "everyone".to_owned(),
            color: None,
        }
    }
}

/// What the user is typing right now, if it is an `@` mention: the byte offset of the `@` in
/// `line_before_cursor` and the text after it.
pub fn mention_query(line_before_cursor: &str) -> Option<(usize, &str)> {
    let at = line_before_cursor.rfind('@')?;
    let before = &line_before_cursor[..at];
    // An @ inside a word (an address) is not a mention.
    if before
        .chars()
        .next_back()
        .is_some_and(|c| !c.is_whitespace())
    {
        return None;
    }
    let query = &line_before_cursor[at + 1..];
    (query.chars().count() <= 32 && !query.contains('@') && !query.ends_with(char::is_whitespace))
        .then_some((at, query))
}

/// The same for a `#` channel link. A `#` followed by a space, or by another `#`, is a heading.
pub fn channel_query(line_before_cursor: &str) -> Option<(usize, &str)> {
    let at = line_before_cursor.rfind('#')?;
    if line_before_cursor[..at]
        .chars()
        .next_back()
        .is_some_and(|c| !c.is_whitespace())
    {
        return None;
    }
    let query = &line_before_cursor[at + 1..];
    (query.chars().count() <= 32
        && !query.starts_with(char::is_whitespace)
        && !query.ends_with(char::is_whitespace))
    .then_some((at, query))
}

/// The channels whose name contains `query`, in the order given (that of the channel list).
pub fn channel_suggestions<'a>(
    query: &str,
    channels: &'a [Mentionable],
    limit: usize,
) -> Vec<&'a Mentionable> {
    let q = query.to_lowercase();
    channels
        .iter()
        .filter(|c| c.name.to_lowercase().contains(&q))
        .take(limit)
        .collect()
}

/// The `:name` being typed: the text after the last `:` of `line_before_cursor`, when it is at
/// least two name characters and the `:` starts a word (so `10:30` and `https://` are not).
pub fn emoji_query(line_before_cursor: &str) -> Option<&str> {
    let colon = line_before_cursor.rfind(':')?;
    if line_before_cursor[..colon]
        .chars()
        .next_back()
        .is_some_and(char::is_alphanumeric)
    {
        return None;
    }
    let query = &line_before_cursor[colon + 1..];
    let n = query.chars().count();
    ((2..=32).contains(&n) && query.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .then_some(query)
}

/// Places in the suggestions kept for roles when there are many people.
const ROLE_PLACES: usize = 3;

/// Mentionables whose name starts with (then contains) `query`, best first, at most `limit`.
/// Among equal matches people come before roles; `@everyone` comes first for a typed prefix of
/// it and last when nothing is typed.
pub fn suggestions<'a>(
    query: &str,
    members: &'a [Mentionable],
    limit: usize,
) -> Vec<&'a Mentionable> {
    let q = query.to_lowercase();
    let mut hits: Vec<(u8, u8, &Mentionable)> = members
        .iter()
        .filter_map(|m| {
            let name = m.name.to_lowercase();
            let rank = if name.starts_with(&q) {
                0
            } else if name.split_whitespace().any(|w| w.starts_with(&q)) {
                1
            } else if name.contains(&q) {
                2
            } else {
                return None;
            };
            let kind = match m.kind {
                MentionKind::Everyone if q.is_empty() => 3,
                MentionKind::Everyone => 0,
                MentionKind::User(_) => 1,
                MentionKind::Role(_) | MentionKind::Channel(_) => 2,
            };
            Some((rank, kind, m))
        })
        .collect();
    hits.sort_by_key(|(rank, kind, m)| (*rank, *kind, m.name.to_lowercase()));
    // Many people must not push every role out of the list: the last few places go to the best
    // roles when none made it.
    let is_person = |m: &Mentionable| matches!(m.kind, MentionKind::User(_));
    let rest: Vec<_> = hits
        .iter()
        .skip(limit)
        .filter(|h| !is_person(h.2))
        .copied()
        .collect();
    if hits.iter().take(limit).all(|h| is_person(h.2)) && !rest.is_empty() {
        let n = rest.len().min(ROLE_PLACES);
        hits.retain(|h| !rest[..n].iter().any(|r| std::ptr::eq(r.2, h.2)));
        hits.truncate(limit.saturating_sub(n));
        hits.extend(rest.into_iter().take(n));
    }
    hits.into_iter().take(limit).map(|(_, _, m)| m).collect()
}

/// The result of reading a typed message for mentions.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Resolved {
    /// The text with `@Name` replaced by `<@fid>`.
    pub text: String,
    pub users: Vec<UserId>,
    pub roles: Vec<RoleId>,
    pub everyone: bool,
}

/// Longest name first, without the empty ones.
fn longest_first<'a>(list: impl Iterator<Item = &'a Mentionable>) -> Vec<&'a Mentionable> {
    let mut out: Vec<&Mentionable> = list.filter(|m| !m.name.is_empty()).collect();
    out.sort_by_key(|m| std::cmp::Reverse(m.name.chars().count()));
    out
}

/// The first of `list` whose name is at `from`, not followed by a letter or a digit, and where it
/// ends.
fn name_at<'a>(
    chars: &[char],
    from: usize,
    list: &[&'a Mentionable],
) -> Option<(&'a Mentionable, usize)> {
    list.iter().find_map(|m| {
        let name: Vec<char> = m.name.to_lowercase().chars().collect();
        let end = from + name.len();
        let cand: Vec<char> = chars
            .get(from..end)?
            .iter()
            .flat_map(|c| c.to_lowercase())
            .collect();
        (cand == name && chars.get(end).is_none_or(|c| !c.is_alphanumeric())).then_some((*m, end))
    })
}

/// Replaces `@Name` (a member's or role's name, longest match first, not followed by a letter)
/// by `<@fid>` or `<@&role_id>` and collects who is mentioned. `@everyone` is kept as it is.
#[cfg(test)]
pub fn resolve(text: &str, members: &[Mentionable]) -> Resolved {
    resolve_linked(text, members, &[], &[])
}

/// [`resolve`], and `#name` of one of `channels` becomes `<#id>`: of two with the name the first,
/// unless `picks` says otherwise (the picks of a name are used in turn, the last one for the
/// rest).
pub fn resolve_linked(
    text: &str,
    members: &[Mentionable],
    channels: &[Mentionable],
    picks: &[ChannelPick],
) -> Resolved {
    let by_len = longest_first(members.iter().filter(|m| m.kind != MentionKind::Everyone));
    let channels_by_len = longest_first(channels.iter());
    let mut used = std::collections::HashMap::<String, usize>::new();
    let chars: Vec<char> = text.chars().collect();
    // Code is literal (chat spec §2.9.6.3): no mentions are made inside it.
    let code = harmony_markdown::code_ranges(text);
    let in_code: Vec<bool> = text
        .char_indices()
        .map(|(at, _)| code.iter().any(|r| r.contains(&at)))
        .collect();
    let mut out = Resolved::default();
    let mut i = 0;
    while i < chars.len() {
        let at_word_start = i == 0 || starts_word(chars[i - 1]);
        if chars[i] == '@' && at_word_start && !in_code[i] {
            if everyone_at(&chars[i..]) {
                out.everyone = true;
                out.text.push_str("@everyone");
                i += "@everyone".len();
                continue;
            }
            let found = name_at(&chars, i + 1, &by_len);
            if let Some((m, end)) = found {
                match &m.kind {
                    MentionKind::User(id) => {
                        out.text.push_str("<@");
                        out.text.push_str(&id.0);
                        out.text.push('>');
                        if !out.users.contains(id) {
                            out.users.push(id.clone());
                        }
                    }
                    MentionKind::Role(id) => {
                        out.text.push_str("<@&");
                        out.text.push_str(&id.0);
                        out.text.push('>');
                        if !out.roles.contains(id) {
                            out.roles.push(id.clone());
                        }
                    }
                    MentionKind::Everyone | MentionKind::Channel(_) => {}
                }
                i = end;
                continue;
            }
        }
        if chars[i] == '#'
            && !in_code[i]
            && let Some((first, end)) = name_at(&chars, i + 1, &channels_by_len)
            && let MentionKind::Channel(first_id) = &first.kind
        {
            let name = first.name.to_lowercase();
            let picked: Vec<&ChannelId> = picks
                .iter()
                .filter(|(n, id)| {
                    n.to_lowercase() == name
                        && channels.iter().any(|c| {
                            c.name.to_lowercase() == name
                                && matches!(&c.kind, MentionKind::Channel(x) if x == id)
                        })
                })
                .map(|(_, id)| id)
                .collect();
            // A `#name` glued to what is before it is no link, but has its place among the picks:
            // it may be one only until the space in front of it is typed.
            let nth = used.entry(name).or_default();
            let id = picked
                .get(*nth)
                .or_else(|| picked.last())
                .copied()
                .unwrap_or(first_id);
            *nth += 1;
            if at_word_start {
                out.text.push_str("<#");
                out.text.push_str(&id.0);
                out.text.push('>');
                i = end;
                continue;
            }
        }
        out.text.push(chars[i]);
        i += 1;
    }
    out
}

/// The inverse of [`resolve`], for editing: `<@fid>` becomes `@Name` where the name is known.
pub fn to_display(
    text: &str,
    name_of: impl Fn(&UserId) -> Option<String>,
    role_name_of: impl Fn(&RoleId) -> Option<String>,
) -> String {
    tokenize(text)
        .into_iter()
        .map(|t| match t {
            Token::Text(s) | Token::Emoji(s) => s,
            Token::Mention(u) => name_of(&u).map_or_else(|| format!("<@{u}>"), |n| format!("@{n}")),
            Token::Role(r) => {
                role_name_of(&r).map_or_else(|| format!("<@&{r}>"), |n| format!("@{n}"))
            }
            Token::Everyone => "@everyone".to_owned(),
        })
        .collect()
}

/// The `<#id>` links of `text` that are not in code: where they stand, and the channel.
fn channel_links(text: &str) -> Vec<(std::ops::Range<usize>, ChannelId)> {
    let code = harmony_markdown::code_ranges(text);
    text.match_indices("<#")
        .filter(|(at, _)| !code.iter().any(|r| r.contains(at)))
        .filter_map(|(at, _)| {
            let rest = &text[at + 2..];
            let id = &rest[..rest.find('>')?];
            ((1..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric()))
                .then(|| (at..at + 3 + id.len(), ChannelId::new(id)))
        })
        .collect()
}

/// `text` with each channel link replaced by what `with` gives for it; `None` keeps the link.
fn replace_links(text: &str, mut with: impl FnMut(&ChannelId) -> Option<String>) -> String {
    let mut out = String::new();
    let mut done = 0;
    for (range, id) in channel_links(text) {
        if let Some(new) = with(&id) {
            out.push_str(&text[done..range.start]);
            out.push_str(&new);
            done = range.end;
        }
    }
    out.push_str(&text[done..]);
    out
}

/// `<#id>` shown as `#name` where the name is known, for editing.
pub fn name_channels(text: &str, name: impl Fn(&str) -> Option<String>) -> String {
    replace_links(text, |id| name(&id.0).map(|n| format!("#{n}")))
}

/// `text` as it is edited: the links to `channels` as `#name`, and the picks that lead back to
/// them. A link stays `<#id>` if `#name` would not become one again: another community's channel,
/// or a link glued to what is around it.
pub fn edit_text(text: &str, channels: &[Mentionable]) -> (String, Vec<ChannelPick>) {
    let ranges = channel_links(text);
    let mut ranges = ranges.iter().map(|(r, _)| r);
    let mut picks = Vec::new();
    let out = replace_links(text, |id| {
        let range = ranges.next()?;
        let starts = text[..range.start]
            .chars()
            .next_back()
            .is_none_or(starts_word);
        let ends = !text[range.end..].starts_with(char::is_alphanumeric);
        let c = channels
            .iter()
            .find(|c| matches!(&c.kind, MentionKind::Channel(x) if x == id))?;
        (starts && ends).then(|| {
            picks.push((c.name.clone(), id.clone()));
            format!("#{}", c.name)
        })
    });
    (out, picks)
}

/// Whether `@` or `#` right after `before` can begin a mention or a link.
fn starts_word(before: char) -> bool {
    before.is_whitespace() || "([{\"'".contains(before)
}

/// Where `text` has a `#name` of a channel outside code, glued to what is before it or not: the
/// bytes, and the name in lower case. The picks of a name stand for these in turn.
fn link_sites(text: &str, channels: &[Mentionable]) -> Vec<(std::ops::Range<usize>, String)> {
    let by_len = longest_first(channels.iter());
    let code = harmony_markdown::code_ranges(text);
    let (at, chars): (Vec<usize>, Vec<char>) = text.char_indices().unzip();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '#'
            && !code.iter().any(|r| r.contains(&at[i]))
            && let Some((c, end)) = name_at(&chars, i + 1, &by_len)
        {
            let to = at.get(end).copied().unwrap_or(text.len());
            out.push((at[i]..to, c.name.to_lowercase()));
            i = end;
            continue;
        }
        i += 1;
    }
    out
}

/// Takes the picks of `name` out of `picks`, one for each of `count` links of the name: where
/// each leads now ([`resolve_linked`] uses the last pick for the rest, the first channel without
/// any).
fn take_picks(
    picks: &mut Vec<ChannelPick>,
    name: &str,
    count: usize,
    channels: &[Mentionable],
) -> Vec<ChannelPick> {
    let (mine, others): (Vec<_>, Vec<_>) = std::mem::take(picks)
        .into_iter()
        .partition(|(n, _)| n.to_lowercase() == name);
    *picks = others;
    let Some(first) = channels.iter().find_map(|c| match &c.kind {
        MentionKind::Channel(id) if c.name.to_lowercase() == name => {
            Some((c.name.clone(), id.clone()))
        }
        _ => None,
    }) else {
        return Vec::new();
    };
    (0..count)
        .map(|i| mine.get(i).or(mine.last()).unwrap_or(&first).clone())
        .collect()
}

/// Adds the pick completed between `before` and `after`, at its place among the links of its
/// name: the others keep leading where they did.
pub fn add_pick(
    picks: &mut Vec<ChannelPick>,
    before: &str,
    after: &str,
    channels: &[Mentionable],
    pick: ChannelPick,
) {
    let name = pick.0.to_lowercase();
    let count = |text: &str| {
        link_sites(text, channels)
            .iter()
            .filter(|(_, n)| *n == name)
            .count()
    };
    let others = count(&format!("{before}#{} {after}", pick.0)).saturating_sub(1);
    let at = count(before);
    let mut mine = take_picks(picks, &name, others, channels);
    mine.insert(at.min(mine.len()), pick);
    picks.extend(mine);
}

/// Keeps each link leading where it did, going from `old` to `new`: the picks of links taken out
/// are dropped while others of the same name remain, and a link written in front of others gets
/// the first channel of its name. (The last link of a name keeps its pick: it may be being
/// retyped.) `cursor` is where the change ended in `new`, if known.
pub fn picks_after_edit(
    picks: &mut Vec<ChannelPick>,
    channels: &[Mentionable],
    old: &str,
    new: &str,
    cursor: Option<usize>,
) {
    let same: usize = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let added = new.len().saturating_sub(old.len());
    let changed_at = cursor.map_or(same, |c| same.min(c.saturating_sub(added)));
    let (before, after) = (link_sites(old, channels), link_sites(new, channels));
    let mut names: Vec<&String> = before.iter().map(|(_, n)| n).collect();
    names.sort();
    names.dedup();
    for name in names {
        let was = before.iter().filter(|(_, n)| n == name).count();
        let left: Vec<_> = after.iter().filter(|(_, n)| n == name).collect();
        let first = left.iter().filter(|(r, _)| r.end <= changed_at).count();
        let gone = left.len() < was && !left.is_empty();
        let in_front = left.len() > was && first < was;
        if !(gone || in_front) || !picks.iter().any(|(n, _)| n.to_lowercase() == *name) {
            continue;
        }
        let mut mine = take_picks(picks, name, was, channels);
        if gone {
            mine.drain(first.min(mine.len())..(first + was - left.len()).min(mine.len()));
        } else {
            let mut new_ones = take_picks(&mut Vec::new(), name, left.len() - was, channels);
            new_ones.extend(mine.split_off(first.min(mine.len())));
            mine.extend(new_ones);
        }
        picks.extend(mine);
    }
}

/// `plain(text)` with each channel link replaced by its `label`. The labels go in afterwards, so
/// `plain` does not read them as formatting.
pub fn plain_labelling_channels(
    text: &str,
    label: impl Fn(&ChannelId) -> String,
    plain: impl FnOnce(&str) -> String,
) -> String {
    let mut labels = Vec::new();
    let marked = replace_links(text, |id| {
        labels.push(label(id));
        Some(format!("\u{E000}{}\u{E001}", labels.len() - 1))
    });
    let mut out = plain(&marked);
    for (i, l) in labels.iter().enumerate() {
        out = out.replace(&format!("\u{E000}{i}\u{E001}"), l);
    }
    out
}

/// [`plain_labelling_channels`] with `#name`, or `#unknown` where the name is not known.
pub fn plain_with_channels(
    text: &str,
    name: impl Fn(&str) -> Option<String>,
    plain: impl FnOnce(&str) -> String,
) -> String {
    let label =
        |id: &ChannelId| format!("#{}", name(&id.0).unwrap_or_else(|| "unknown".to_owned()));
    plain_labelling_channels(text, label, plain)
}

/// Whether `text` mentions `me`: by `<@fid>`, by `@everyone`, or by a role in `my_roles`.
pub fn mentions_user(text: &str, me: &UserId, my_roles: &[RoleId]) -> bool {
    let m = harmony_markdown::parse(text).mentions();
    m.everyone
        || m.users.contains(&me.0)
        || m.roles
            .iter()
            .any(|r| my_roles.iter().any(|mine| &mine.0 == r))
}

/// The users, roles and `@everyone` a text already mentions with `<@fid>` and `<@&id>`.
pub fn mentions_in(text: &str) -> (Vec<UserId>, Vec<RoleId>, bool) {
    let m = harmony_markdown::parse(text).mentions();
    (
        m.users.into_iter().map(UserId::new).collect(),
        m.roles.into_iter().map(RoleId::new).collect(),
        m.everyone,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_emoji_query_is_a_colon_at_a_word_start_and_two_name_characters() {
        assert_eq!(emoji_query("hi :sm"), Some("sm"));
        assert_eq!(emoji_query(":smile"), Some("smile"));
        assert_eq!(emoji_query("(:Sm_1"), Some("Sm_1"));
        for no in [
            ":",
            ":s",
            "10:30",
            "https://x.org",
            "see 10:30 pm",
            "a:sm",
            ":smile:",
            ":sm ile",
            ":s-m",
            "",
        ] {
            assert_eq!(emoji_query(no), None, "{no:?}");
        }
    }

    fn people() -> Vec<Mentionable> {
        vec![
            Mentionable::user(UserId::new("ada@x.org"), "Ada"),
            Mentionable::user(UserId::new("adam@x.org"), "Adam Smith"),
            Mentionable::user(UserId::new("bob@x.org"), "Bob"),
        ]
    }

    #[test]
    fn emoji_are_split_out_of_text() {
        assert_eq!(
            tokenize("hi 👍 there"),
            vec![
                Token::Text("hi ".into()),
                Token::Emoji("👍".into()),
                Token::Text(" there".into())
            ]
        );
        assert!(!has_emoji("plain ★ ✓ text"));
    }

    #[test]
    fn emoji_sequences_stay_in_one_piece() {
        for s in ["👍🏽", "❤️", "👨‍👩‍👧", "🇳🇴", "1️⃣", "🏳️‍🌈"]
        {
            assert_eq!(tokenize(s), vec![Token::Emoji(s.into())], "{s}");
        }
        // A bare heart without the selector is text, with it an emoji.
        assert!(!has_emoji("\u{2764}"));
    }

    #[test]
    fn emoji_ranges_are_byte_offsets() {
        let s = "a👍b❤️";
        let r = emoji_ranges(s);
        assert_eq!(&s[r[0].clone()], "👍");
        assert_eq!(&s[r[1].clone()], "❤️");
    }

    #[test]
    fn mentions_tokenize_and_resolve() {
        assert_eq!(
            tokenize("hey <@ada@x.org>!"),
            vec![
                Token::Text("hey ".into()),
                Token::Mention(UserId::new("ada@x.org")),
                Token::Text("!".into())
            ]
        );
        let r = resolve(
            "hey @Ada and @bob, @Adam Smith @nobody a@b.c @everyone",
            &people(),
        );
        assert_eq!(
            r.text,
            "hey <@ada@x.org> and <@bob@x.org>, <@adam@x.org> @nobody a@b.c @everyone"
        );
        assert_eq!(
            r.users,
            vec![
                UserId::new("ada@x.org"),
                UserId::new("bob@x.org"),
                UserId::new("adam@x.org")
            ]
        );
        assert!(r.everyone);
    }

    #[test]
    fn a_longer_name_wins_and_a_name_prefix_is_not_a_mention() {
        let r = resolve("@Adam Smith, @Adamant", &people());
        assert_eq!(r.users, vec![UserId::new("adam@x.org")]);
        assert_eq!(r.text, "<@adam@x.org>, @Adamant");
    }

    #[test]
    fn display_form_round_trips() {
        let names = |u: &UserId| {
            people()
                .iter()
                .find(|m| m.kind == MentionKind::User(u.clone()))
                .map(|m| m.name.clone())
        };
        let r = resolve("hi @Bob", &people());
        assert_eq!(to_display(&r.text, names, |_| None), "hi @Bob");
        assert_eq!(
            to_display("<@who@x.org>", |_| None, |_| None),
            "<@who@x.org>"
        );
    }

    #[test]
    fn the_query_is_the_word_after_an_at_sign() {
        assert_eq!(mention_query("hello @Ad"), Some((6, "Ad")));
        assert_eq!(mention_query("@"), Some((0, "")));
        assert_eq!(mention_query("mail me@x"), None);
        assert_eq!(mention_query("done @Ada "), None);
    }

    #[test]
    fn suggestions_rank_prefix_first() {
        let p = people();
        let s: Vec<&str> = suggestions("ad", &p, 5)
            .iter()
            .map(|m| m.name.as_str())
            .collect();
        assert_eq!(s, ["Ada", "Adam Smith"]);
        assert_eq!(suggestions("", &p, 2).len(), 2);
        assert!(suggestions("zzz", &p, 5).is_empty());
    }

    #[test]
    fn code_is_not_a_mention() {
        let me = UserId::new("ada@x.org");
        assert!(!mentions_user("`<@ada@x.org>`", &me, &[]));
        assert!(!mentions_user("```\n@everyone\n```", &me, &[]));
        assert_eq!(
            mentions_in("a `<@b@x.org>` <@c@x.org>").0,
            [UserId::new("c@x.org")]
        );
        let r = resolve("`@Ada` and @Ada\n```\n@Bob\n```\n@Bob", &people());
        assert_eq!(
            r.text,
            "`@Ada` and <@ada@x.org>\n```\n@Bob\n```\n<@bob@x.org>"
        );
        assert_eq!(
            r.users,
            vec![UserId::new("ada@x.org"), UserId::new("bob@x.org")]
        );
    }

    #[test]
    fn split_emoji_leaves_mention_syntax_alone() {
        assert_eq!(
            split_emoji("<@a@x.org> 👍"),
            vec![Token::Text("<@a@x.org> ".into()), Token::Emoji("👍".into())]
        );
    }

    #[test]
    fn mentioning_me_includes_everyone() {
        let me = UserId::new("ada@x.org");
        assert!(mentions_user("hi <@ada@x.org>", &me, &[]));
        assert!(mentions_user("@everyone look", &me, &[]));
        assert!(!mentions_user("hi <@bob@x.org>", &me, &[]));
    }

    fn with_roles() -> Vec<Mentionable> {
        let mut v = people();
        v.push(Mentionable::role(
            RoleId::new("r1"),
            "Mods",
            Some([1, 2, 3]),
        ));
        v.push(Mentionable::role(RoleId::new("r2"), "Mods Extra", None));
        v.push(Mentionable::role(RoleId::new("r3"), "Bobcats", None));
        v.push(Mentionable::everyone());
        v
    }

    fn names<'a>(v: &[&'a Mentionable]) -> Vec<&'a str> {
        v.iter().map(|m| m.name.as_str()).collect()
    }

    #[test]
    fn suggestions_include_roles_after_people_and_everyone_first_for_e() {
        let all = with_roles();
        // People first, then roles, @everyone last when nothing is typed yet.
        assert_eq!(
            names(&suggestions("", &all, 8)),
            [
                "Ada",
                "Adam Smith",
                "Bob",
                "Bobcats",
                "Mods",
                "Mods Extra",
                "everyone"
            ]
        );
        assert_eq!(names(&suggestions("mod", &all, 8)), ["Mods", "Mods Extra"]);
        assert_eq!(names(&suggestions("bo", &all, 8)), ["Bob", "Bobcats"]);
        // The limit counts roles too.
        assert_eq!(suggestions("", &all, 3).len(), 3);
        let mut with_eve = all.clone();
        with_eve.push(Mentionable::user(UserId::new("eve@x.org"), "Eve"));
        assert_eq!(
            suggestions("e", &with_eve, 8)[0].kind,
            MentionKind::Everyone
        );
        assert_eq!(
            suggestions("every", &with_eve, 8)[0].kind,
            MentionKind::Everyone
        );
    }

    #[test]
    fn many_people_leave_room_for_roles() {
        let mut all: Vec<Mentionable> = (0..12)
            .map(|i| Mentionable::user(UserId::new(format!("u{i}@x.org")), format!("User {i:02}")))
            .collect();
        all.push(Mentionable::role(RoleId::new("r1"), "Mods", None));
        all.push(Mentionable::role(RoleId::new("r2"), "Staff", None));
        let got = suggestions("", &all, 8);
        assert_eq!(got.len(), 8);
        assert_eq!(
            names(&got[..6]),
            [
                "User 00", "User 01", "User 02", "User 03", "User 04", "User 05"
            ]
        );
        assert_eq!(names(&got[6..]), ["Mods", "Staff"]);
        // A typed query keeps its own ranking.
        assert!(
            suggestions("user", &all, 8)
                .iter()
                .all(|m| m.name.starts_with("User"))
        );
    }

    #[test]
    fn a_role_resolves_to_its_id_and_the_longest_match_wins_across_kinds() {
        let all = with_roles();
        let r = resolve("hi @Mods, @Mods Extra and @Bobcats @Bob @Bobcatsx", &all);
        assert_eq!(
            r.text,
            "hi <@&r1>, <@&r2> and <@&r3> <@bob@x.org> @Bobcatsx"
        );
        assert_eq!(
            r.roles,
            vec![RoleId::new("r1"), RoleId::new("r2"), RoleId::new("r3")]
        );
        assert_eq!(r.users, vec![UserId::new("bob@x.org")]);
        assert!(!r.everyone);
        // A user named like a role prefix: the longer one is taken.
        let mut shared = people();
        shared.push(Mentionable::role(RoleId::new("r9"), "Bob Squad", None));
        let r = resolve("@Bob Squad @Bob", &shared);
        assert_eq!(r.text, "<@&r9> <@bob@x.org>");
    }

    #[test]
    fn roles_in_code_stay_literal() {
        let r = resolve(
            "`@Mods` @Mods
```
@Mods
```",
            &with_roles(),
        );
        assert_eq!(
            r.text,
            "`@Mods` <@&r1>
```
@Mods
```"
        );
        assert_eq!(r.roles, vec![RoleId::new("r1")]);
        assert!(mentions_in("`<@&r1>`").1.is_empty());
        assert_eq!(mentions_in("<@&r1> <@&r1>").1, [RoleId::new("r1")]);
    }

    #[test]
    fn role_tokens_and_display_form() {
        assert_eq!(
            tokenize("a <@&r1>!"),
            vec![
                Token::Text("a ".into()),
                Token::Role(RoleId::new("r1")),
                Token::Text("!".into())
            ]
        );
        let shown = to_display(
            "<@&r1> <@&gone>",
            |_| None,
            |r| (r.0 == "r1").then(|| "Mods".to_owned()),
        );
        assert_eq!(shown, "@Mods <@&gone>");
        let s = "x<@&r1>👍";
        let r = emoji_ranges(s);
        assert_eq!(&s[r[0].clone()], "👍");
    }

    #[test]
    fn a_role_i_have_mentions_me() {
        let me = UserId::new("ada@x.org");
        let mine = [RoleId::new("r1")];
        assert!(mentions_user("hey <@&r1>", &me, &mine));
        assert!(!mentions_user("hey <@&r2>", &me, &mine));
        assert!(!mentions_user("hey `<@&r1>`", &me, &mine));
        assert!(!mentions_user("hey <@&r1>", &me, &[]));
    }

    fn channels() -> Vec<Mentionable> {
        [
            ("c1", "general"),
            ("c2", "general-chat"),
            ("c3", "Voice lounge"),
            ("c4", "general"),
        ]
        .map(|(id, name)| Mentionable::channel(ChannelId::new(id), name))
        .into()
    }

    fn linked(text: &str, picks: &[(&str, &str)]) -> String {
        let picks: Vec<ChannelPick> = picks
            .iter()
            .map(|(n, id)| ((*n).to_owned(), ChannelId::new(*id)))
            .collect();
        resolve_linked(text, &people(), &channels(), &picks).text
    }

    #[test]
    fn a_channel_name_becomes_a_link_the_longest_and_first_one() {
        assert_eq!(
            linked("see #general, #General-Chat and #voice lounge", &[]),
            "see <#c1>, <#c2> and <#c3>"
        );
        assert_eq!(linked("(#general) @Bob", &[]), "(<#c1>) <@bob@x.org>");
    }

    #[test]
    fn code_headings_words_and_unknown_names_are_no_links() {
        let text = "`#general`\n```\n#general\n```\n# general\nnr#general #generals #nope";
        assert_eq!(linked(text, &[]), text);
    }

    #[test]
    fn a_picked_channel_wins_over_the_first() {
        let channel = |id: &str| ("general".to_owned(), ChannelId::new(id));
        let mut picks = vec![channel("c1"), channel("c4")];
        add_pick(&mut picks, "#general and ", "", &channels(), channel("c4"));
        assert_eq!(picks, [channel("c1"), channel("c4")]);
        // Retyping the only link keeps its pick; breaking one of two drops that one's.
        picks_after_edit(
            &mut picks,
            &channels(),
            "#general #general",
            "#general #genera",
            None,
        );
        assert_eq!(picks, [channel("c1")]);
        picks_after_edit(&mut picks, &channels(), "#general", "#genera", None);
        assert_eq!(picks, [channel("c1")]);
        assert_eq!(linked("#general", &[("general", "c4")]), "<#c4>");
        assert_eq!(
            linked(
                "#general #general #general",
                &[("general", "c1"), ("general", "c4")]
            ),
            "<#c1> <#c4> <#c4>"
        );
        assert_eq!(linked("#general", &[("general", "gone")]), "<#c1>");
    }

    #[test]
    fn links_are_named_outside_code() {
        let name = |id: &str| (id == "c1").then(|| "_dev_".to_owned());
        assert_eq!(
            name_channels("<#c1> `<#c1>` <#zz>", name),
            "#_dev_ `<#c1>` <#zz>"
        );
        let plain = plain_with_channels("**in** <#c1> <#zz>", name, |s| s.replace('*', ""));
        assert_eq!(plain, "in #_dev_ #unknown");
    }

    #[test]
    fn a_hash_word_is_a_channel_query_but_a_heading_is_not() {
        assert_eq!(channel_query("see #gen"), Some((4, "gen")));
        assert_eq!(channel_query("#"), Some((0, "")));
        for line in ["# Title", "## Title", "##", "issue#4", "#gen ", "none"] {
            assert_eq!(channel_query(line), None, "{line}");
        }
    }

    #[test]
    fn channel_suggestions_keep_the_order_of_the_list() {
        let c = channels();
        let got = |q: &str, n| -> Vec<String> {
            channel_suggestions(q, &c, n)
                .iter()
                .map(|m| m.name.clone())
                .collect()
        };
        assert_eq!(got("LOU", 8), ["Voice lounge"]);
        assert_eq!(got("gen", 2), ["general", "general-chat"]);
    }
}
