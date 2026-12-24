// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! "Write to somebody" (UX 2a): an address `name@server`, with the people one knows as
//! suggestions. One person opens or starts the conversation, several start a group. The web app's
//! `logic/write.ts` says the same in the same words.

use std::collections::HashSet;

use crate::backend::{DmRequestInfo, User, UserId};

const MAX_SUGGESTIONS: usize = 6;
const MAX_SERVER: usize = 255;
/// A group holds 10 people, oneself included.
pub const MAX_OTHERS: usize = 9;
pub const GROUP_FULL: &str = "A group can have at most 10 people.";

pub const BAD_ADDRESS: &str = "Enter an address like name@server.";
pub const OWN_ADDRESS: &str = "That is your own address.";

/// What the lookup of an address found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lookup {
    Found,
    Missing,
    Unreachable,
}

/// The state of the dialog.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WriteForm {
    pub query: String,
    pub chosen: Vec<UserId>,
    pub name: String,
    pub error: Option<String>,
    /// The attempt that is looking people up. Closing the dialog drops it.
    pub checking: Option<u64>,
    /// The attempt that is starting the conversation.
    pub starting: Option<u64>,
    /// Who the running attempt is for, as the dialog names them.
    pub looking: String,
}

impl WriteForm {
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            ..Self::default()
        }
    }
}

/// What the Enter key and the main button do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Nothing,
    Choose(UserId),
    Error(String),
    Start(Vec<UserId>),
}

/// The address `name@server` in lower case, or `None` when the text is none.
pub fn parse_address(input: &str) -> Option<String> {
    let text = input.trim();
    let text = text.strip_prefix('@').unwrap_or(text);
    let (name, server) = text.split_once('@')?;
    let barred = |c: char| c.is_whitespace() || "@/\\?#".contains(c);
    if name.is_empty() || name.chars().any(|c| barred(c) || c == ':') || server.chars().any(barred)
    {
        return None;
    }
    if !is_server(server) {
        return None;
    }
    Some(format!(
        "{}@{}",
        name.to_lowercase(),
        canonical_server(server)?
    ))
}

/// The server as a browser reads it (lower case, a Unicode name in its ASCII form, no default
/// port), so that one person is not written two ways.
fn canonical_server(server: &str) -> Option<String> {
    let lower = server.to_lowercase();
    let host = lower.rsplit_once(':').map_or(lower.as_str(), |(h, _)| h);
    let local = host == "localhost" || host.ends_with(".localhost") || lower == "localhost";
    let scheme = if local { "http" } else { "https" };
    let url = reqwest::Url::parse(&format!("{scheme}://{server}")).ok()?;
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

/// A host name or `[address]`, with a port or without. A bare word is a typo, not a server.
fn is_server(server: &str) -> bool {
    if server.len() > MAX_SERVER {
        return false;
    }
    let (host, port) = match server.strip_prefix('[') {
        Some(rest) => {
            let Some((inner, after)) = rest.split_once(']') else {
                return false;
            };
            if inner.is_empty()
                || !inner
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() || ":.".contains(c))
            {
                return false;
            }
            match after {
                "" => return true,
                _ => match after.strip_prefix(':') {
                    Some(p) => ("[]", Some(p)),
                    None => return false,
                },
            }
        }
        None => match server.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (server, None),
        },
    };
    if port.is_some_and(|p| !p.parse::<u16>().is_ok_and(|p| p > 0)) {
        return false;
    }
    host == "[]"
        || ((host.contains('.') || host.eq_ignore_ascii_case("localhost"))
            && host.split('.').all(|label| {
                !label.is_empty() && label.chars().all(|c| c.is_alphanumeric() || c == '-')
            }))
}

/// The people one knows who match what is typed, without oneself, the blocked and the chosen.
pub fn suggestions<'a>(
    people: impl Iterator<Item = &'a User>,
    me: &UserId,
    blocked: &HashSet<UserId>,
    chosen: &[UserId],
    query: &str,
) -> Vec<User> {
    let q = query.trim().to_lowercase();
    let mut out: Vec<User> = people
        .filter(|p| {
            p.handle.contains('@')
                && !p.bot
                && &p.id != me
                && !blocked.contains(&p.id)
                && !chosen.contains(&p.id)
                && (p.name.to_lowercase().contains(&q) || p.handle.to_lowercase().contains(&q))
        })
        .cloned()
        .collect();
    out.sort_by_cached_key(|p| (p.name.to_lowercase(), p.handle.clone()));
    out.truncate(MAX_SUGGESTIONS);
    out
}

/// The chosen people and the one whose address stands in the field.
pub fn targets(chosen: &[UserId], typed: Option<&UserId>) -> Vec<UserId> {
    let mut out = chosen.to_vec();
    if let Some(t) = typed
        && !out.contains(t)
    {
        out.push(t.clone());
    }
    out
}

/// What submitting does: `typed` is the person the field's address means, `found` the
/// suggestions shown.
pub fn submit(
    form: &WriteForm,
    typed: Option<&UserId>,
    found: &[User],
    me: &UserId,
    blocked: &HashSet<UserId>,
    name_of: impl Fn(&UserId) -> String,
) -> Step {
    if form.checking.is_some() || form.starting.is_some() {
        return Step::Nothing;
    }
    if !form.query.trim().is_empty() && typed.is_none() {
        return match found {
            [only] => Step::Choose(only.id.clone()),
            _ => Step::Error(BAD_ADDRESS.to_owned()),
        };
    }
    let ids = targets(&form.chosen, typed);
    if ids.is_empty() {
        Step::Nothing
    } else if ids.len() > MAX_OTHERS {
        Step::Error(GROUP_FULL.to_owned())
    } else if ids.contains(me) {
        Step::Error(OWN_ADDRESS.to_owned())
    } else if let Some(who) = ids.iter().find(|u| blocked.contains(u)) {
        Step::Error(format!(
            "You have blocked {}. Unblock them first.",
            name_of(who)
        ))
    } else {
        Step::Start(ids)
    }
}

pub fn lookup_problem(found: Lookup, address: &str) -> Option<String> {
    match found {
        Lookup::Found => None,
        Lookup::Missing => Some(format!("There is no account {address}.")),
        Lookup::Unreachable => Some(format!(
            "Could not reach {}. Check the address and try again.",
            address.rsplit_once('@').map_or(address, |(_, s)| s)
        )),
    }
}

/// Why somebody cannot be sent a DM: they never signed in, or their server did not answer.
pub fn peer_problem(address: &str, unreachable: bool) -> String {
    if unreachable {
        lookup_problem(Lookup::Unreachable, address).unwrap_or_default()
    } else {
        format!("{address} cannot receive messages yet. They have to sign in to Harmony once.")
    }
}

/// Why the conversation could not be started. The words of [`peer_problem`] stand alone.
pub fn start_problem(message: &str) -> String {
    if message.starts_with("Could not reach ")
        || message.ends_with("They have to sign in to Harmony once.")
    {
        message.to_owned()
    } else {
        format!("Could not start the conversation: {message}")
    }
}

pub fn not_asked_note(names: &[String]) -> String {
    format!("Could not send a message request to {}.", names.join(", "))
}

/// What is said of those of a new group whose request did not get out.
pub fn not_asked_line(names: &[String]) -> Option<String> {
    let verb = if names.len() == 1 { "has" } else { "have" };
    listed(names).map(|who| format!("{who} {verb} not been asked yet"))
}

fn listed(names: &[String]) -> Option<String> {
    match names {
        [] => None,
        [one] => Some(one.clone()),
        [rest @ .., last] => Some(format!("{} and {last}", rest.join(", "))),
    }
}

/// What the sender of a message request is told while these have not accepted (U14).
pub fn request_note(names: &[String]) -> Option<String> {
    let verb = if names.len() == 1 { "sees" } else { "see" };
    listed(names).map(|who| format!("{who} {verb} this as a request until they accept"))
}

/// Whether the messages icon carries the mark of a waiting request.
pub fn request_waiting(requests: &[DmRequestInfo]) -> bool {
    requests.iter().any(|r| !r.ignored)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::seed_user;

    fn person(id: &str, name: &str) -> User {
        User {
            id: UserId::new(id),
            name: name.into(),
            handle: id.into(),
            bot: false,
            ..seed_user()
        }
    }

    #[test]
    fn addresses() {
        assert_eq!(
            parse_address(" Ada@Example.org "),
            Some("ada@example.org".into())
        );
        assert_eq!(
            parse_address("@ada@b.test:8443"),
            Some("ada@b.test:8443".into())
        );
        assert_eq!(
            parse_address("ada@localhost:8443"),
            Some("ada@localhost:8443".into())
        );
        assert_eq!(
            parse_address("ada@[::1]:8443"),
            Some("ada@[::1]:8443".into())
        );
        // One person is not written two ways.
        for (typed, meant) in [
            ("Ada@Example.org:443", "ada@example.org"),
            ("ada@Bücher.example", "ada@xn--bcher-kva.example"),
            ("ada@localhost:80", "ada@localhost"),
            ("ada@[::1]:443", "ada@[::1]"),
        ] {
            assert_eq!(parse_address(typed), Some(meant.into()), "{typed}");
        }
        for bad in [
            "ada",
            "ada@",
            "@example.org",
            "ada@word",
            "a b@x.org",
            "a@x.org/y",
            "a@b@x.org",
            "a@x.org:0",
            "a@x..org",
        ] {
            assert_eq!(parse_address(bad), None, "{bad}");
        }
    }

    #[test]
    fn suggestions_leave_out_oneself_the_blocked_and_the_chosen() {
        let people: Vec<User> = ["me", "bo", "cy", "di"]
            .iter()
            .map(|n| person(&format!("{n}@x.org"), n))
            .collect();
        let blocked = HashSet::from([UserId::new("bo@x.org")]);
        let got = suggestions(
            people.iter(),
            &UserId::new("me@x.org"),
            &blocked,
            &[UserId::new("cy@x.org")],
            "",
        );
        assert_eq!(
            got.iter().map(|u| u.name.as_str()).collect::<Vec<_>>(),
            ["di"]
        );
        let many: Vec<User> = (0..9)
            .map(|i| person(&format!("p{i}@x.org"), "P"))
            .collect();
        assert_eq!(
            suggestions(
                many.iter(),
                &UserId::new("me@x.org"),
                &HashSet::new(),
                &[],
                "x.org"
            )
            .len(),
            6
        );
    }

    #[test]
    fn submitting() {
        let me = UserId::new("me@x.org");
        let bo = UserId::new("bo@x.org");
        let found = [person("bo@x.org", "Bo")];
        let form = |q: &str| WriteForm::new(q);
        assert_eq!(
            submit(&form(""), None, &[], &me, &HashSet::new(), |_| String::new(
            )),
            Step::Nothing
        );
        assert_eq!(
            submit(&form("bo"), None, &found, &me, &HashSet::new(), |_| {
                String::new()
            }),
            Step::Choose(bo.clone())
        );
        assert_eq!(
            submit(&form("zz"), None, &[], &me, &HashSet::new(), |_| {
                String::new()
            }),
            Step::Error(BAD_ADDRESS.into())
        );
        assert_eq!(
            submit(
                &form("bo@x.org"),
                Some(&bo),
                &[],
                &me,
                &HashSet::new(),
                |_| String::new()
            ),
            Step::Start(vec![bo.clone()])
        );
        assert_eq!(
            submit(
                &form("me@x.org"),
                Some(&me),
                &[],
                &me,
                &HashSet::new(),
                |_| String::new()
            ),
            Step::Error(OWN_ADDRESS.into())
        );
        let mut two = form("cy@x.org");
        two.chosen = vec![bo.clone()];
        let cy = UserId::new("cy@x.org");
        assert_eq!(
            submit(&two, Some(&cy), &[], &me, &HashSet::new(), |_| String::new(
            )),
            Step::Start(vec![bo, cy.clone()])
        );
        two.checking = Some(1);
        assert_eq!(
            submit(&two, Some(&cy), &[], &me, &HashSet::new(), |_| String::new(
            )),
            Step::Nothing
        );
    }

    #[test]
    fn blocked_people_and_full_groups_are_refused() {
        let me = UserId::new("me@x.org");
        let blocked = HashSet::from([UserId::new("bo@x.org")]);
        let mut form = WriteForm::new("");
        form.chosen = vec![UserId::new("cy@x.org"), UserId::new("bo@x.org")];
        assert_eq!(
            submit(&form, None, &[], &me, &blocked, |_| "Bo".into()),
            Step::Error("You have blocked Bo. Unblock them first.".into())
        );
        form.chosen = (0..10)
            .map(|i| UserId::new(format!("p{i}@x.org")))
            .collect();
        assert_eq!(
            submit(&form, None, &[], &me, &HashSet::new(), |_| String::new()),
            Step::Error(GROUP_FULL.into())
        );
    }

    #[test]
    fn problems_in_words() {
        assert_eq!(lookup_problem(Lookup::Found, "a@x.org"), None);
        assert_eq!(
            lookup_problem(Lookup::Missing, "a@x.org").unwrap(),
            "There is no account a@x.org."
        );
        let silent = peer_problem("a@x.org", false);
        assert_eq!(
            silent,
            "a@x.org cannot receive messages yet. They have to sign in to Harmony once."
        );
        let down = peer_problem("a@x.org", true);
        assert_eq!(
            down,
            "Could not reach x.org. Check the address and try again."
        );
        assert_eq!(start_problem(&silent), silent);
        assert_eq!(start_problem(&down), down);
        assert_eq!(
            start_problem("boom"),
            "Could not start the conversation: boom"
        );
        assert_eq!(
            not_asked_note(&["A".into(), "B".into()]),
            "Could not send a message request to A, B."
        );
    }

    #[test]
    fn the_request_note_names_who_has_yet_to_accept() {
        let n = |v: &[&str]| request_note(&v.iter().map(ToString::to_string).collect::<Vec<_>>());
        assert_eq!(n(&[]), None);
        assert_eq!(
            n(&["A"]).unwrap(),
            "A sees this as a request until they accept"
        );
        assert_eq!(
            n(&["A", "B"]).unwrap(),
            "A and B see this as a request until they accept"
        );
        assert_eq!(
            n(&["A", "B", "C"]).unwrap(),
            "A, B and C see this as a request until they accept"
        );
    }

    #[test]
    fn a_waiting_request_marks_the_icon_unless_it_is_ignored() {
        let request = |ignored| DmRequestInfo {
            id: "r".into(),
            from: seed_user(),
            channel: crate::backend::ChannelId::new("d"),
            group: false,
            server: None,
            text: None,
            ignored,
            created_at: 0,
        };
        assert!(!request_waiting(&[]));
        assert!(!request_waiting(&[request(true)]));
        assert!(request_waiting(&[request(true), request(false)]));
    }
}
