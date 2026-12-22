// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! DM and group-DM calls as the UI sees them (harmony-voice §3, §8.2): the rings on screen, the
//! lines of ended calls in the timeline, and the system notification of a ring. Pure logic with no
//! client library in it, mirroring the web client's `reduceIncoming` and `callRecordText`.

use crate::backend::{ChannelId, Millis, UserId};

/// A call of a DM, live or ended (§3.1).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CallInfo {
    pub id: String,
    pub channel: ChannelId,
    pub started_by: UserId,
    pub started_at: Millis,
    pub ended_at: Option<Millis>,
    pub ringing: Vec<UserId>,
    pub participants: Vec<UserId>,
    pub joined: Vec<UserId>,
    pub declined: Vec<UserId>,
    pub missed: Vec<UserId>,
    /// Only in `ready.calls`: the ring is muted for this account (§8.2).
    pub muted: Option<bool>,
}

/// A ring this device shows: someone is calling the account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ring {
    pub call_id: String,
    pub channel: ChannelId,
    pub from: UserId,
    /// A muted ring shows, without a sound (the DM is muted, or the account is on do-not-disturb).
    pub muted: bool,
}

/// What the host says about calls (§8.2).
#[derive(Debug, Clone, PartialEq)]
pub enum CallEvent {
    /// After a (re)connect: the live calls.
    Ready(Vec<CallInfo>),
    Ring {
        call: CallInfo,
        muted: bool,
    },
    RingStop {
        channel: ChannelId,
        call_id: String,
        reason: String,
    },
    /// `call.create`, `call.update` or `call.end`.
    Changed {
        name: String,
        call: CallInfo,
    },
    Missed {
        channel: ChannelId,
        call_id: String,
        from: UserId,
    },
}

/// The rings on screen after a call event. A ring ends by the host's word (`RingStop`), by the
/// call ending, or by an update that no longer lists the account as ringing; `Ready` adds the
/// calls that ring it now and drops the rest.
pub fn reduce_incoming(list: &[Ring], e: &CallEvent, me: &UserId) -> Vec<Ring> {
    let ringing = |c: &CallInfo| c.ringing.contains(me);
    match e {
        CallEvent::Ring { call, muted } => {
            let mut next: Vec<Ring> = list
                .iter()
                .filter(|r| r.call_id != call.id)
                .cloned()
                .collect();
            next.push(Ring {
                call_id: call.id.clone(),
                channel: call.channel.clone(),
                from: call.started_by.clone(),
                muted: *muted,
            });
            next
        }
        CallEvent::RingStop { call_id, .. } => list
            .iter()
            .filter(|r| &r.call_id != call_id)
            .cloned()
            .collect(),
        CallEvent::Changed { name, call } => {
            if name == "call.end" || !ringing(call) {
                list.iter()
                    .filter(|r| r.call_id != call.id)
                    .cloned()
                    .collect()
            } else {
                list.to_vec()
            }
        }
        CallEvent::Ready(calls) => calls
            .iter()
            .filter(|c| ringing(c))
            .map(|c| {
                let known = list.iter().find(|r| r.call_id == c.id);
                Ring {
                    call_id: c.id.clone(),
                    channel: c.channel.clone(),
                    from: c.started_by.clone(),
                    muted: c.muted.or(known.map(|r| r.muted)).unwrap_or(false),
                }
            })
            .collect(),
        CallEvent::Missed { .. } => list.to_vec(),
    }
}

/// The line of an ended call in the DM timeline (§3.4).
pub fn record_text(call: &CallInfo, me: &UserId, name_of: &dyn Fn(&UserId) -> String) -> String {
    if call.missed.contains(me) {
        return format!("Missed call from {}", name_of(&call.started_by));
    }
    if call.joined.iter().all(|u| *u == call.started_by) {
        let declined =
            call.started_by == *me && !call.declined.is_empty() && call.missed.is_empty();
        return if declined {
            "Call declined"
        } else {
            "Call, no answer"
        }
        .to_owned();
    }
    let minutes = (call.ended_at.unwrap_or(call.started_at) - call.started_at) / 60_000;
    match minutes {
        ..1 => "Call, less than a minute".to_owned(),
        1 => "Call, 1 minute".to_owned(),
        2..60 => format!("Call, {minutes} minutes"),
        _ => format!("Call, {} h {} min", minutes / 60, minutes % 60),
    }
}

/// What to do about the notifications when the rings change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RingDiff {
    /// Rings that are new: show a notification.
    pub show: Vec<Ring>,
    /// Call ids whose notification must be withdrawn.
    pub withdraw: Vec<String>,
}

pub fn ring_diff(before: &[Ring], after: &[Ring]) -> RingDiff {
    RingDiff {
        show: after
            .iter()
            .filter(|r| !before.iter().any(|b| b.call_id == r.call_id))
            .cloned()
            .collect(),
        withdraw: before
            .iter()
            .filter(|b| !after.iter().any(|r| r.call_id == b.call_id))
            .map(|b| b.call_id.clone())
            .collect(),
    }
}

/// A line in the DM timeline: an ended call, or a change of a group DM's people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallLine {
    pub id: String,
    pub timestamp: Millis,
    pub text: String,
}

/// The lines of `records` (newest first, as the server lists them) in time order, oldest first.
pub fn call_lines(
    records: &[CallInfo],
    me: &UserId,
    name_of: &dyn Fn(&UserId) -> String,
) -> Vec<CallLine> {
    let mut lines: Vec<CallLine> = records
        .iter()
        .map(|c| CallLine {
            id: c.id.clone(),
            timestamp: c.started_at,
            text: record_text(c, me, name_of),
        })
        .collect();
    lines.sort_by_key(|l| l.timestamp);
    lines
}

/// Who came to a group DM and who left it, when this device noticed (harmony-chat §4.3.9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeopleChange {
    pub at: Millis,
    pub added: Vec<UserId>,
    pub removed: Vec<UserId>,
}

/// The changes of a group DM's people as lines of its timeline, oldest first.
pub fn people_lines(
    changes: &[PeopleChange],
    me: &UserId,
    name_of: &dyn Fn(&UserId) -> String,
) -> Vec<CallLine> {
    let say = |ids: &[UserId], one: &str, many: &str| {
        let mut names: Vec<String> = ids.iter().filter(|i| *i != me).map(name_of).collect();
        if ids.contains(me) {
            names.push(if names.is_empty() { "You" } else { "you" }.to_owned());
        }
        let last = names.pop()?;
        Some(if !names.is_empty() {
            format!("{} and {last} {many}", names.join(", "))
        } else if ids.contains(me) {
            format!("{last} {many}")
        } else {
            format!("{last} {one}")
        })
    };
    changes
        .iter()
        .enumerate()
        .map(|(i, c)| CallLine {
            id: format!("people:{i}:{}", c.at),
            timestamp: c.at,
            text: [
                say(
                    &c.added,
                    "was added to this chat.",
                    "were added to this chat.",
                ),
                say(
                    &c.removed,
                    "is no longer in this chat.",
                    "are no longer in this chat.",
                ),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" "),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(n: &str) -> UserId {
        UserId::new(n)
    }

    fn call(id: &str, by: &str, ringing: &[&str]) -> CallInfo {
        CallInfo {
            id: id.into(),
            channel: ChannelId::new("dm-1"),
            started_by: u(by),
            started_at: 1_000_000,
            ringing: ringing.iter().map(|n| u(n)).collect(),
            participants: vec![u("ada"), u("me")],
            joined: vec![u(by)],
            ..CallInfo::default()
        }
    }

    fn ring(id: &str, muted: bool) -> Ring {
        Ring {
            call_id: id.into(),
            channel: ChannelId::new("dm-1"),
            from: u("ada"),
            muted,
        }
    }

    fn rung(list: &[Ring], c: CallInfo, muted: bool) -> Vec<Ring> {
        reduce_incoming(list, &CallEvent::Ring { call: c, muted }, &u("me"))
    }

    #[test]
    fn a_ring_shows_and_a_second_ring_of_the_same_call_replaces_it() {
        let me = u("me");
        let a = rung(&[], call("c1", "ada", &["me"]), false);
        assert_eq!(a, vec![ring("c1", false)]);
        // The host re-rings every few seconds; the list does not grow, and the mute flag follows.
        let b = rung(&a, call("c1", "ada", &["me"]), true);
        assert_eq!(b, vec![ring("c1", true)]);
        // Another call rings too.
        let c = rung(&b, call("c2", "ada", &["me"]), false);
        assert_eq!(c.len(), 2);
        let _ = me;
    }

    #[test]
    fn ring_stop_declined_answered_timeout_or_cancelled_removes_that_ring_only() {
        let list = vec![ring("c1", false), ring("c2", false)];
        for reason in ["declined", "answered", "timeout", "cancelled"] {
            let after = reduce_incoming(
                &list,
                &CallEvent::RingStop {
                    channel: ChannelId::new("dm-1"),
                    call_id: "c1".into(),
                    reason: reason.into(),
                },
                &u("me"),
            );
            assert_eq!(after, vec![ring("c2", false)], "{reason}");
        }
    }

    #[test]
    fn the_call_ending_or_no_longer_ringing_me_removes_the_ring() {
        let list = vec![ring("c1", false)];
        let me = u("me");
        let ended = CallEvent::Changed {
            name: "call.end".into(),
            call: call("c1", "ada", &["me"]),
        };
        assert!(reduce_incoming(&list, &ended, &me).is_empty());
        // Another device of mine answered: an update without me in `ringing`.
        let taken = CallEvent::Changed {
            name: "call.update".into(),
            call: call("c1", "ada", &[]),
        };
        assert!(reduce_incoming(&list, &taken, &me).is_empty());
        // An update that still rings me changes nothing.
        let same = CallEvent::Changed {
            name: "call.update".into(),
            call: call("c1", "ada", &["me"]),
        };
        assert_eq!(reduce_incoming(&list, &same, &me), list);
    }

    #[test]
    fn a_missed_event_changes_no_ring_here() {
        let list = vec![ring("c1", false)];
        let missed = CallEvent::Missed {
            channel: ChannelId::new("dm-1"),
            call_id: "c9".into(),
            from: u("ada"),
        };
        assert_eq!(reduce_incoming(&list, &missed, &u("me")), list);
    }

    #[test]
    fn ready_after_a_reconnect_rebuilds_the_rings_and_keeps_the_known_mute_flag() {
        let list = vec![ring("c1", true), ring("gone", false)];
        let ready = CallEvent::Ready(vec![
            call("c1", "ada", &["me"]),
            call("c3", "ada", &["me"]),
            call("c4", "ada", &["bob"]),
        ]);
        let after = reduce_incoming(&list, &ready, &u("me"));
        assert_eq!(after, vec![ring("c1", true), ring("c3", false)]);
    }

    #[test]
    fn ready_takes_the_mute_flag_of_the_host() {
        let list = vec![ring("c1", false)];
        let ready = CallEvent::Ready(vec![
            CallInfo {
                muted: Some(true),
                ..call("c1", "ada", &["me"])
            },
            CallInfo {
                muted: Some(true),
                ..call("c3", "ada", &["me"])
            },
        ]);
        let after = reduce_incoming(&list, &ready, &u("me"));
        assert_eq!(after, vec![ring("c1", true), ring("c3", true)]);
    }

    #[test]
    fn notifications_follow_the_rings_new_ones_show_and_gone_ones_are_withdrawn() {
        let d = ring_diff(&[], &[ring("c1", false)]);
        assert_eq!(d.show, vec![ring("c1", false)]);
        assert!(d.withdraw.is_empty());
        // The same ring again (a re-ring changes nothing): no second notification.
        let d = ring_diff(&[ring("c1", false)], &[ring("c1", false)]);
        assert_eq!(d, RingDiff::default());
        let d = ring_diff(
            &[ring("c1", false), ring("c2", false)],
            &[ring("c2", false)],
        );
        assert_eq!(d.withdraw, vec!["c1".to_owned()]);
        assert!(d.show.is_empty());
    }

    fn name(user: &UserId) -> String {
        match user.0.as_str() {
            "ada" => "Ada".into(),
            "me" => "Me".into(),
            other => other.into(),
        }
    }

    fn ended(by: &str, f: impl FnOnce(&mut CallInfo)) -> CallInfo {
        let mut c = call("c1", by, &[]);
        c.ended_at = Some(c.started_at + 5 * 60_000);
        f(&mut c);
        c
    }

    #[test]
    fn record_lines_are_oldest_first_and_say_what_the_record_says() {
        let me = u("me");
        let mut newer = ended("ada", |c| c.missed = vec![u("me")]);
        newer.id = "new".into();
        newer.started_at += 60_000;
        let older = ended("me", |_| {});
        let lines = call_lines(&[newer, older], &me, &name);
        assert_eq!(
            lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
            ["Call, no answer", "Missed call from Ada"]
        );
        assert!(lines[0].timestamp < lines[1].timestamp);
    }

    #[test]
    fn who_came_to_a_group_dm_and_who_left_it_is_a_line() {
        let me = u("me");
        let say = |added: &[&str], removed: &[&str]| {
            let c = PeopleChange {
                at: 5,
                added: added.iter().map(|i| u(i)).collect(),
                removed: removed.iter().map(|i| u(i)).collect(),
            };
            people_lines(&[c], &me, &name).remove(0).text
        };
        assert_eq!(say(&["ada"], &[]), "Ada was added to this chat.");
        assert_eq!(
            say(&["ada", "bob", "me"], &[]),
            "Ada, bob and you were added to this chat."
        );
        assert_eq!(say(&["me"], &[]), "You were added to this chat.");
        assert_eq!(say(&[], &["me"]), "You are no longer in this chat.");
        assert_eq!(
            say(&["ada"], &["bob"]),
            "Ada was added to this chat. bob is no longer in this chat."
        );
    }

    #[test]
    fn call_records_read_like_the_webs() {
        let me = u("me");
        let text = |c: &CallInfo| record_text(c, &me, &name);
        // Missed: I was rung and did not answer.
        let c = ended("ada", |c| c.missed = vec![u("me")]);
        assert_eq!(text(&c), "Missed call from Ada");
        // I called and the other declined.
        let c = ended("me", |c| c.declined = vec![u("ada")]);
        assert_eq!(text(&c), "Call declined");
        // I called and nobody answered or declined.
        let c = ended("me", |_| {});
        assert_eq!(text(&c), "Call, no answer");
        // Talked for five minutes, one minute, under a minute, and over an hour.
        let c = ended("ada", |c| c.joined = vec![u("ada"), u("me")]);
        assert_eq!(text(&c), "Call, 5 minutes");
        let c = ended("ada", |c| {
            c.joined = vec![u("ada"), u("me")];
            c.ended_at = Some(c.started_at + 61_000);
        });
        assert_eq!(text(&c), "Call, 1 minute");
        let c = ended("ada", |c| {
            c.joined = vec![u("ada"), u("me")];
            c.ended_at = Some(c.started_at + 20_000);
        });
        assert_eq!(text(&c), "Call, less than a minute");
        let c = ended("ada", |c| {
            c.joined = vec![u("ada"), u("me")];
            c.ended_at = Some(c.started_at + 75 * 60_000);
        });
        assert_eq!(text(&c), "Call, 1 h 15 min");
    }
}
