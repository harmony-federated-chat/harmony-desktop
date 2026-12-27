// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! What a drag or the clipboard offers: which of its types is read, and the files a
//! `text/uri-list` names.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

/// The files as addresses (RFC 2483), offered by every file manager.
pub const URI_LIST: &str = "text/uri-list";
/// A key for the `FileTransfer` portal, which makes the files readable inside a sandbox.
pub const PORTAL: &str = "application/vnd.portal.filetransfer";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    UriList,
    Portal,
}

impl Kind {
    pub fn mime(self) -> &'static str {
        match self {
            Self::UriList => URI_LIST,
            Self::Portal => PORTAL,
        }
    }
}

/// Which of the offered types is read. In a sandbox the paths of a list lead nowhere, so the
/// portal comes first there; outside it the list does, because it can be read before the drop.
pub fn choose(offered: &[String], sandboxed: bool) -> Option<Kind> {
    let order = if sandboxed {
        [Kind::Portal, Kind::UriList]
    } else {
        [Kind::UriList, Kind::Portal]
    };
    order
        .into_iter()
        .find(|kind| offered.iter().any(|m| m == kind.mime()))
}

/// The key in the data of [`PORTAL`]. Some toolkits end it with a NUL.
pub fn key(data: &[u8]) -> Option<String> {
    let key = String::from_utf8_lossy(data);
    let key = key.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    (!key.is_empty()).then(|| key.to_owned())
}

/// Pictures in the order they are wanted, and the name a pasted one gets: PNG first, because it
/// loses nothing when the program offers several forms of one picture.
const PICTURES: [(&str, &str); 5] = [
    ("image/png", "pasted-image.png"),
    ("image/jpeg", "pasted-image.jpg"),
    ("image/webp", "pasted-image.webp"),
    ("image/gif", "pasted-image.gif"),
    ("image/bmp", "pasted-image.bmp"),
];

/// Text in the order it is wanted: first the types that say it is UTF-8.
const TEXTS: [&str; 6] = [
    "text/plain;charset=utf-8",
    "text/plain;charset=UTF-8",
    "UTF8_STRING",
    "text/plain",
    "STRING",
    "TEXT",
];

/// Something to try when pasting; the next is tried when it gives nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Files(Kind),
    /// The text, in this type.
    Text(&'static str),
    Picture {
        mime: &'static str,
        name: &'static str,
    },
}

/// What to try to paste from the offered types, in order. As in the web client, files win over text, and text over a picture: word processors and
/// spreadsheets add a picture of the text that was copied.
pub fn steps(offered: &[String], sandboxed: bool) -> Vec<Step> {
    let text = TEXTS.into_iter().find(|t| offered.iter().any(|m| m == t));
    let picture = PICTURES
        .into_iter()
        .find(|(mime, _)| text.is_none() && offered.iter().any(|m| m == mime))
        .map(|(mime, name)| Step::Picture { mime, name });
    choose(offered, sandboxed)
        .map(Step::Files)
        .into_iter()
        .chain(text.map(Step::Text))
        .chain(picture)
        .collect()
}

/// The text a program wrote. What is not UTF-8 is Latin-1, which `STRING` stands for.
pub fn text(data: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(data).map_or_else(
        |_| data.iter().copied().map(char::from).collect(),
        str::to_owned,
    );
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    (!text.is_empty()).then_some(text)
}

/// The local files of a `text/uri-list`: comments, other schemes and other computers are left out.
pub fn files(list: &[u8]) -> Vec<PathBuf> {
    list.split(|b| *b == b'\n')
        .map(<[u8]>::trim_ascii)
        .filter(|line| !line.is_empty() && !line.starts_with(b"#"))
        .filter_map(file)
        .collect()
}

fn file(uri: &[u8]) -> Option<PathBuf> {
    let (scheme, rest) = uri.split_at_checked(5)?;
    if !scheme.eq_ignore_ascii_case(b"file:") {
        return None;
    }
    // `file:/path`, or `file://host/path` with the host empty or this computer.
    let path = if let Some(rest) = rest.strip_prefix(b"//") {
        let (host, path) = rest.split_at(rest.iter().position(|b| *b == b'/')?);
        if !host.is_empty() && !host.eq_ignore_ascii_case(b"localhost") {
            return None;
        }
        path
    } else {
        rest
    };
    let path = unescape(path);
    (path.starts_with(b"/") && !path.contains(&0)).then(|| OsString::from_vec(path).into())
}

/// Turns `%20` into the byte it stands for. A `%` without two hex digits is kept as it is.
fn unescape(s: &[u8]) -> Vec<u8> {
    let hex = |b: Option<&u8>| char::from(*b?).to_digit(16);
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while let Some(&b) = s.get(i) {
        let byte = (b == b'%')
            .then(|| Some(hex(s.get(i + 1))? * 16 + hex(s.get(i + 2))?))
            .flatten()
            .and_then(|n| u8::try_from(n).ok());
        out.push(byte.unwrap_or(b));
        i += if byte.is_some() { 3 } else { 1 };
    }
    out
}

#[cfg(test)]
#[allow(clippy::assert_is_empty)] // `assert!(x.is_empty())` reads better
mod tests {
    use super::*;

    fn paths(list: &str) -> Vec<String> {
        files(list.as_bytes())
            .into_iter()
            .map(|p| p.to_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn a_list_as_dolphin_writes_it() {
        assert_eq!(
            paths("file:///home/me/a%20b.png\r\nfile:///home/me/c.txt\r\n"),
            ["/home/me/a b.png", "/home/me/c.txt"]
        );
    }

    #[test]
    fn the_last_line_needs_no_end_and_empty_ones_are_skipped() {
        assert_eq!(paths("\r\n\nfile:///a\n\nfile:///b"), ["/a", "/b"]);
        assert!(paths("").is_empty());
    }

    #[test]
    fn letters_beyond_ascii_come_escaped_or_plain() {
        assert_eq!(
            paths("file:///%C3%A6%c3%b8%C3%A5.png\r\nfile:///æøå.png"),
            ["/æøå.png", "/æøå.png"]
        );
    }

    #[test]
    fn a_name_that_is_not_utf8_keeps_its_bytes() {
        assert_eq!(
            files(b"file:///%E5.png"),
            [PathBuf::from(OsString::from_vec(b"/\xe5.png".to_vec()))]
        );
    }

    #[test]
    fn this_computer_is_named_in_several_ways() {
        assert_eq!(
            paths("file://localhost/a\r\nfile:/b\r\nFILE://LocalHost/c"),
            ["/a", "/b", "/c"]
        );
    }

    #[test]
    fn comments_other_schemes_and_other_computers_are_left_out() {
        assert!(
            paths("# file:///a\r\nhttps://x.org/a.png\r\nsmb://nas/a\r\nfile://nas/a\r\nmailto:a@x.org\r\n/a\r\nfile:a")
                .is_empty()
        );
        assert_eq!(paths("https://x.org/\r\nfile:///a"), ["/a"]);
    }

    #[test]
    fn special_signs_in_names_survive() {
        assert_eq!(
            paths("file:///100%25%20%23%3F.png\r\nfile:///50%.png\r\nfile:///a%2"),
            ["/100% #?.png", "/50%.png", "/a%2"]
        );
        assert!(paths("file:///a%00b").is_empty(), "no path holds a NUL");
    }

    #[test]
    fn the_list_comes_first_and_in_a_sandbox_the_portal() {
        let all = ["text/plain", PORTAL, URI_LIST].map(str::to_owned);
        assert_eq!(choose(&all, false), Some(Kind::UriList));
        assert_eq!(choose(&all, true), Some(Kind::Portal));
        assert_eq!(choose(&all[..2], false), Some(Kind::Portal));
        assert_eq!(choose(&all[2..], true), Some(Kind::UriList));
        assert_eq!(choose(&all[..1], false), None);
        assert_eq!(choose(&[], true), None);
    }

    fn pasted(offered: &[&str]) -> Vec<Step> {
        let offered: Vec<String> = offered.iter().map(|m| (*m).to_owned()).collect();
        steps(&offered, false)
    }

    #[test]
    fn a_copied_picture_is_pasted_in_its_best_form() {
        let png = Step::Picture {
            mime: "image/png",
            name: "pasted-image.png",
        };
        let jpeg = Step::Picture {
            mime: "image/jpeg",
            name: "pasted-image.jpg",
        };
        assert_eq!(pasted(&["image/bmp", "image/jpeg", "image/png"]), [png]);
        assert_eq!(pasted(&["image/tiff", "image/jpeg"]), [jpeg]);
        // A browser's "Copy image" adds its HTML, which is not text to paste.
        assert_eq!(pasted(&["text/html", "image/png"]), [png]);
        assert!(pasted(&["image/tiff"]).is_empty());
    }

    #[test]
    fn text_wins_over_a_picture_of_it() {
        for text in ["text/plain", "text/plain;charset=utf-8", "UTF8_STRING"] {
            assert_eq!(
                pasted(&["image/png", "text/html", text]),
                [Step::Text(text)]
            );
        }
        // The type that says how it is encoded first.
        let all = ["STRING", "text/plain", "text/plain;charset=utf-8"];
        assert_eq!(pasted(&all), [Step::Text("text/plain;charset=utf-8")]);
    }

    #[test]
    fn copied_files_win_over_their_names_as_text() {
        let list = Step::Files(Kind::UriList);
        // The list may hold web addresses only: then the text or the picture is next.
        let text = Step::Text("text/plain");
        assert_eq!(pasted(&["text/plain", URI_LIST]), [list, text]);
        assert_eq!(pasted(&["image/png", URI_LIST]).len(), 2);
        assert_eq!(pasted(&["image/png", URI_LIST])[0], list);
        assert_eq!(
            steps(&[PORTAL.to_owned(), URI_LIST.to_owned()], true),
            [Step::Files(Kind::Portal)]
        );
    }
}
