// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! What becomes of a call this device rang or is in: who is being called, the end with a line
//! when nobody answers, the call is declined or the other one of two leaves, and a group's call
//! that waits for others. The same rules as the web's `VoiceUi`.

use std::collections::HashSet;
use std::time::Duration;

use crate::backend::{ChannelId, UserId};
use crate::voice::VoiceSnapshot;

/// How long one who left a call between two has to show up again before it is ended: what is
/// told after a break may be old news.
pub const LEFT_WAIT: Duration = Duration::from_secs(1);
/// A call between two that nobody else came into is given up after this: longer than the host
/// rings (60 s), for one it never rang (who blocked the caller) or whose answer was not heard.
pub const UNANSWERED_WAIT: Duration = Duration::from_secs(65);

/// The conversation a call is in: a group or two people, and its title.
#[derive(Debug, Clone)]
pub struct Talk {
    pub group: bool,
    pub name: String,
}

/// What is to be done after a look at the call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Leave the call of the conversation and say why.
    End(ChannelId, String),
    /// The other one left: look again after [`LEFT_WAIT`].
    Gone(ChannelId, UserId),
}

#[derive(Debug, Clone, Default)]
pub struct CallWatch {
    /// The call joined here.
    channel: Option<ChannelId>,
    /// This device rang somebody, and nobody else has been in the call yet.
    calling: bool,
    /// The group call this device started, once heard of.
    group_call: Option<String>,
    /// Its ringing has stopped, and nobody has come.
    waiting: bool,
    /// The time a ring takes has passed, whatever was heard of it.
    rang_out: bool,
    /// The connections of others this call has had.
    others: HashSet<String>,
    /// The calls that were ended here: what is still told about them does not count.
    over: HashSet<String>,
    /// Why a call ended, to be read in that conversation.
    pub notice: Option<(ChannelId, String)>,
}

impl CallWatch {
    /// A call is joined; `rings`: a conversation where no call went on, so this one rings.
    pub fn join(&mut self, channel: ChannelId, rings: bool) {
        self.channel = Some(channel);
        self.calling = rings;
        self.group_call = None;
        self.waiting = false;
        self.rang_out = false;
        self.others.clear();
        self.notice = None;
    }

    /// The call joined here.
    pub fn channel(&self) -> Option<&ChannelId> {
        self.channel.as_ref()
    }

    /// The user left, or the join failed.
    pub fn left(&mut self) {
        self.channel = None;
        self.calling = false;
    }

    /// What the call panel says instead of the connection's state while somebody is called.
    pub fn calling_text(&self, snap: &VoiceSnapshot, talk: Option<&Talk>) -> Option<String> {
        if !self.calling || snap.channel.is_none() || snap.channel != self.channel {
            return None;
        }
        Some(match talk {
            Some(t) if !t.group => format!("Calling {}...", t.name),
            _ if self.waiting => "Waiting for others".to_owned(),
            _ => "Calling...".to_owned(),
        })
    }

    /// Takes in what the host says of the call now.
    pub fn look(&mut self, snap: &VoiceSnapshot, me: &UserId, talk: Option<&Talk>) -> Vec<Step> {
        let Some(channel) = self.channel.clone() else {
            return vec![];
        };
        // The host ended a group's call that nobody had come into while it waited.
        if self.calling
            && self.waiting
            && snap.ended.iter().any(|c| {
                Some(&c.id) == self.group_call.as_ref() && c.joined.iter().all(|u| u == me)
            })
        {
            self.left();
            self.notice = Some((channel, "Nobody answered.".to_owned()));
            return vec![];
        }
        if snap.channel.as_ref() != Some(&channel) {
            return vec![];
        }
        for m in snap.rooms.get(&channel).into_iter().flatten() {
            if &m.user != me {
                self.others.insert(m.connection_id.clone());
                self.calling = false;
            }
        }
        let live = snap
            .calls
            .iter()
            .find(|c| c.channel == channel && !self.over.contains(&c.id));
        if live.is_some_and(|c| c.joined.iter().any(|u| u != me)) {
            self.calling = false;
        }
        let Some(talk) = talk else {
            return vec![];
        };
        if talk.group {
            if self.calling
                && let Some(c) = live
                && &c.started_by == me
            {
                self.group_call = Some(c.id.clone());
                self.waiting = self.rang_out || c.ringing.is_empty();
            }
            return vec![];
        }
        // Declined or not answered: the caller does not stay in it alone.
        if self.calling
            && let Some(c) = live
            && &c.started_by == me
            && c.ringing.is_empty()
        {
            let declined = c.declined.iter().any(|u| u != me);
            if declined || c.missed.iter().any(|u| u != me) {
                let what = if declined {
                    "declined the call"
                } else {
                    "did not answer"
                };
                return vec![Step::End(channel, format!("{} {what}.", talk.name))];
            }
        }
        // Only for a connection this call has had, and once: old news does not count.
        snap.left
            .iter()
            .filter(|l| l.channel == channel && &l.user != me)
            .filter(|l| self.others.remove(&l.connection_id))
            .map(|l| Step::Gone(channel.clone(), l.user.clone()))
            .collect()
    }

    /// [`LEFT_WAIT`] after the other one left: the call ends unless they are back.
    pub fn gone(
        &self,
        snap: &VoiceSnapshot,
        channel: &ChannelId,
        user: &UserId,
        talk: Option<&Talk>,
    ) -> Option<Step> {
        let talk = talk.filter(|t| !t.group)?;
        let here = self.channel.as_ref() == Some(channel) && snap.channel.as_ref() == Some(channel);
        let back = snap
            .rooms
            .get(channel)
            .is_some_and(|r| r.iter().any(|m| &m.user == user));
        (here && !back).then(|| Step::End(channel.clone(), format!("{} left the call.", talk.name)))
    }

    /// [`UNANSWERED_WAIT`] after the join: still alone, a call between two is given up, and a
    /// group's (where nothing was heard of the ringing) waits.
    pub fn unanswered(&mut self, channel: &ChannelId, talk: Option<&Talk>) -> Option<Step> {
        let talk = talk?;
        if !self.calling || self.channel.as_ref() != Some(channel) {
            return None;
        }
        if talk.group {
            self.rang_out = true;
            self.waiting = true;
            return None;
        }
        Some(Step::End(
            channel.clone(),
            format!("{} did not answer.", talk.name),
        ))
    }

    /// The call is ended from here, with `text` to be read in the conversation.
    pub fn end(&mut self, snap: &VoiceSnapshot, channel: ChannelId, text: String) {
        self.over.extend(
            snap.calls
                .iter()
                .filter(|c| c.channel == channel)
                .map(|c| c.id.clone()),
        );
        self.left();
        self.notice = Some((channel, text));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::CallInfo;
    use crate::voice::{LeftRoom, RoomMember};

    fn u(s: &str) -> UserId {
        UserId::new(s)
    }
    fn dm() -> ChannelId {
        ChannelId::new("dm1")
    }
    fn two() -> Talk {
        Talk {
            group: false,
            name: "alice".into(),
        }
    }
    fn group() -> Talk {
        Talk {
            group: true,
            name: "Trip".into(),
        }
    }
    fn member(user: &str, conn: &str) -> RoomMember {
        RoomMember {
            user: u(user),
            connection_id: conn.into(),
            ..RoomMember::default()
        }
    }
    fn call(ringing: &[&str], declined: &[&str], missed: &[&str]) -> CallInfo {
        let list = |l: &[&str]| l.iter().map(|x| u(x)).collect();
        CallInfo {
            id: "c1".into(),
            channel: dm(),
            started_by: u("me"),
            joined: vec![u("me")],
            ringing: list(ringing),
            declined: list(declined),
            missed: list(missed),
            ..CallInfo::default()
        }
    }
    fn snap(members: Vec<RoomMember>, calls: Vec<CallInfo>) -> VoiceSnapshot {
        VoiceSnapshot {
            channel: Some(dm()),
            rooms: [(dm(), members)].into(),
            calls,
            ..VoiceSnapshot::default()
        }
    }
    fn alone() -> VoiceSnapshot {
        snap(vec![member("me", "c-me")], vec![call(&["alice"], &[], &[])])
    }
    fn both() -> VoiceSnapshot {
        snap(
            vec![member("me", "c-me"), member("alice", "c-a")],
            vec![call(&[], &[], &[])],
        )
    }
    fn calling() -> CallWatch {
        let mut w = CallWatch::default();
        w.join(dm(), true);
        w
    }
    fn end(text: &str) -> Step {
        Step::End(dm(), text.into())
    }

    #[test]
    fn it_says_it_is_calling_until_somebody_else_is_in_the_call() {
        let mut w = calling();
        assert!(w.look(&alone(), &u("me"), Some(&two())).is_empty());
        let said = w.calling_text(&alone(), Some(&two()));
        assert_eq!(said.as_deref(), Some("Calling alice..."));
        assert_eq!(
            w.calling_text(&alone(), Some(&group())).as_deref(),
            Some("Calling...")
        );
        w.look(&both(), &u("me"), Some(&two()));
        assert_eq!(w.calling_text(&both(), Some(&two())), None);
        // Gone again for a moment: not calling anew.
        w.look(&alone(), &u("me"), Some(&two()));
        assert_eq!(w.calling_text(&alone(), Some(&two())), None);
        // Answering, or a voice channel: nobody is called.
        let mut w = CallWatch::default();
        w.join(dm(), false);
        assert_eq!(w.calling_text(&alone(), Some(&two())), None);
    }

    #[test]
    fn declined_and_not_answered_end_a_call_between_two_only() {
        for (c, text) in [
            (call(&[], &["alice"], &[]), "alice declined the call."),
            (call(&[], &[], &["alice"]), "alice did not answer."),
        ] {
            let s = snap(vec![member("me", "c-me")], vec![c]);
            assert_eq!(calling().look(&s, &u("me"), Some(&two())), [end(text)]);
            assert!(calling().look(&s, &u("me"), Some(&group())).is_empty());
        }
        // Still ringing somebody.
        let s = snap(
            vec![member("me", "c-me")],
            vec![call(&["bob"], &["alice"], &[])],
        );
        assert!(calling().look(&s, &u("me"), Some(&two())).is_empty());
    }

    #[test]
    fn what_is_still_told_about_an_ended_call_does_not_count() {
        let mut w = calling();
        let s = snap(vec![member("me", "c-me")], vec![call(&[], &["alice"], &[])]);
        w.end(&s, dm(), "alice declined the call.".into());
        assert_eq!(
            w.notice,
            Some((dm(), "alice declined the call.".to_owned()))
        );
        w.join(dm(), true);
        assert_eq!(w.notice, None);
        assert!(w.look(&s, &u("me"), Some(&two())).is_empty());
    }

    #[test]
    fn a_call_nobody_came_into_is_given_up() {
        let mut w = calling();
        assert_eq!(
            w.unanswered(&dm(), Some(&two())),
            Some(end("alice did not answer."))
        );
        assert_eq!(w.unanswered(&dm(), Some(&group())), None);
        w.look(&both(), &u("me"), Some(&two()));
        assert_eq!(w.unanswered(&dm(), Some(&two())), None);
    }

    #[test]
    fn the_other_one_leaving_ends_it_unless_back_again() {
        let mut w = calling();
        w.look(&both(), &u("me"), Some(&two()));
        let mut s = alone();
        let left = |conn: &str, user: &str| LeftRoom {
            channel: dm(),
            connection_id: conn.into(),
            user: u(user),
        };
        // A connection this call never had, or oneself.
        s.left = vec![left("c-old", "alice"), left("c-me", "me")];
        assert!(w.look(&s, &u("me"), Some(&two())).is_empty());
        s.left = vec![left("c-a", "alice")];
        let steps = w.look(&s, &u("me"), Some(&two()));
        assert_eq!(steps, [Step::Gone(dm(), u("alice"))]);
        assert!(w.look(&s, &u("me"), Some(&two())).is_empty(), "once");
        assert_eq!(w.gone(&both(), &dm(), &u("alice"), Some(&two())), None);
        assert_eq!(
            w.gone(&s, &dm(), &u("alice"), Some(&two())),
            Some(end("alice left the call."))
        );
        assert_eq!(w.gone(&s, &dm(), &u("alice"), Some(&group())), None);
        // Lost (no "left"): the call waits.
        let mut w = calling();
        w.look(&both(), &u("me"), Some(&two()));
        assert!(w.look(&alone(), &u("me"), Some(&two())).is_empty());
    }
}
