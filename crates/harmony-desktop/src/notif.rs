// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Notification settings (harmony-chat §2.21.3): what wakes the member per community and per
//! channel, and mutes. Pure: the effective level, what a badge shows, and what a menu choice
//! sends. The dialog is in [`crate::view_notif`].

use std::collections::HashMap;

use crate::backend::Millis;

/// What wakes the member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    All,
    Mentions,
    None,
}

/// The setting of one community or channel; `None` inherits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Setting {
    pub level: Option<Level>,
    /// Muted until then (ms since the epoch).
    pub muted_until: Option<Millis>,
}

impl Setting {
    /// Muted at `now`: a past value is as good as none (§2.21.3).
    pub fn muted(&self, now: Millis) -> bool {
        self.muted_until.is_some_and(|t| t > now)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Community,
    Channel,
}

/// One change, as the host announces it to the member's other devices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub scope: Scope,
    pub id: String,
    pub setting: Setting,
}

/// Every setting of the member; ids are community or channel (and DM) ids.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Settings {
    pub communities: HashMap<String, Setting>,
    pub channels: HashMap<String, Setting>,
}

impl Settings {
    pub fn apply(&mut self, c: &Change) {
        let map = match c.scope {
            Scope::Community => &mut self.communities,
            Scope::Channel => &mut self.channels,
        };
        if c.setting == Setting::default() {
            map.remove(&c.id);
        } else {
            map.insert(c.id.clone(), c.setting);
        }
    }

    pub fn community(&self, id: &str) -> Setting {
        self.communities.get(id).copied().unwrap_or_default()
    }

    pub fn channel(&self, id: &str) -> Setting {
        self.channels.get(id).copied().unwrap_or_default()
    }

    /// The level that counts for a channel (`community` is `None` for a DM).
    pub fn level_of(&self, channel: &str, community: Option<&str>) -> Level {
        effective_level(
            &self.channel(channel),
            community.map(|c| self.community(c)).as_ref(),
        )
    }

    /// A mute on the channel or on its community silences it.
    pub fn muted_in(&self, channel: &str, community: Option<&str>, now: Millis) -> bool {
        self.channel(channel).muted(now) || community.is_some_and(|c| self.community(c).muted(now))
    }

    /// What the badge of a channel or DM shows: (unread, mentions).
    pub fn channel_badge(
        &self,
        channel: &str,
        community: Option<&str>,
        (unread, mentions): (u32, u32),
        now: Millis,
    ) -> (u32, u32) {
        badge(
            unread,
            mentions,
            self.level_of(channel, community),
            self.muted_in(channel, community, now),
        )
    }
}

/// The level of a channel: its own, else its community's, else the default (`mentions`; `all`
/// for a DM, which has no community).
pub fn effective_level(channel: &Setting, community: Option<&Setting>) -> Level {
    channel
        .level
        .or_else(|| community.and_then(|c| c.level))
        .unwrap_or(if community.is_some() {
            Level::Mentions
        } else {
            Level::All
        })
}

/// What a badge shows: a muted scope, or `none`, hides plain unread; mentions still show.
pub fn badge(unread: u32, mentions: u32, level: Level, muted: bool) -> (u32, u32) {
    if muted || level == Level::None {
        (0, mentions)
    } else {
        (unread, mentions)
    }
}

/// What decides whether a new message notifies (the web client's `shouldNotify`; like there, the
/// Do Not Disturb status changes nothing).
#[derive(Debug, Clone, Copy)]
#[allow(clippy::struct_excessive_bools)]
pub struct Arrival {
    /// The user's own message.
    pub own: bool,
    /// Its author is blocked.
    pub hidden: bool,
    pub level: Level,
    pub muted: bool,
    /// It mentions the user.
    pub mention: bool,
    /// The conversation is open and the window has the focus.
    pub watching: bool,
}

/// Whether a new message raises a system notification.
pub fn should_notify(a: Arrival) -> bool {
    if a.own || a.hidden || a.watching || a.muted {
        return false;
    }
    match a.level {
        Level::All => true,
        Level::Mentions => a.mention,
        Level::None => false,
    }
}

/// "Until I unmute": far in the future.
pub const FOREVER: Millis = 253_402_300_799_000;

/// A change to a setting: `Some(None)` clears.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(clippy::option_option)]
pub struct Update {
    pub level: Option<Option<Level>>,
    pub muted_until: Option<Option<Millis>>,
}

/// How long a mute lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MuteFor {
    Minutes(u32),
    Hours(u32),
    Forever,
}

/// A choice in the notification menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// `None` follows the community (or the default).
    Level(Option<Level>),
    Mute(MuteFor),
    Unmute,
}

/// The mutes the menu offers.
pub const MUTES: [(MuteFor, &str); 5] = [
    (MuteFor::Minutes(15), "Mute for 15 minutes"),
    (MuteFor::Hours(1), "Mute for 1 hour"),
    (MuteFor::Hours(8), "Mute for 8 hours"),
    (MuteFor::Hours(24), "Mute for 24 hours"),
    (MuteFor::Forever, "Mute until I unmute"),
];

pub fn update_for(choice: Choice, now: Millis) -> Update {
    match choice {
        Choice::Level(l) => Update {
            level: Some(l),
            muted_until: None,
        },
        Choice::Unmute => Update {
            level: None,
            muted_until: Some(None),
        },
        Choice::Mute(m) => Update {
            level: None,
            muted_until: Some(Some(match m {
                MuteFor::Minutes(n) => now + i64::from(n) * 60_000,
                MuteFor::Hours(n) => now + i64::from(n) * 3_600_000,
                MuteFor::Forever => FOREVER,
            })),
        },
    }
}

/// "Muted until 14:05" style text for the dialog, from the time left.
pub fn mute_note(until: Millis, now: Millis) -> String {
    if until >= FOREVER {
        return "Muted until you unmute".to_owned();
    }
    let mins = ((until - now).max(0) + 59_999) / 60_000;
    if mins < 60 {
        format!("Muted for {mins} more min")
    } else {
        format!("Muted for {} more h", (mins + 59) / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lvl(l: Level) -> Setting {
        Setting {
            level: Some(l),
            muted_until: None,
        }
    }

    #[test]
    fn defaults_are_mentions_in_a_community_and_all_in_a_dm() {
        let d = Setting::default();
        assert_eq!(effective_level(&d, Some(&d)), Level::Mentions);
        assert_eq!(effective_level(&d, None), Level::All);
    }

    #[test]
    fn channel_beats_community_beats_default() {
        let all = lvl(Level::All);
        let none = lvl(Level::None);
        assert_eq!(effective_level(&Setting::default(), Some(&all)), Level::All);
        assert_eq!(effective_level(&none, Some(&all)), Level::None);
        assert_eq!(effective_level(&all, Some(&none)), Level::All);
        // A DM ignores nothing but its own setting.
        assert_eq!(effective_level(&none, None), Level::None);
    }

    #[test]
    fn a_mute_ends_by_time_and_either_scope_silences() {
        let mut s = Settings::default();
        s.apply(&Change {
            scope: Scope::Community,
            id: "g".into(),
            setting: Setting {
                level: None,
                muted_until: Some(1000),
            },
        });
        assert!(s.muted_in("c", Some("g"), 999));
        assert!(!s.muted_in("c", Some("g"), 1000));
        assert!(!s.muted_in("c", Some("h"), 10));
        s.apply(&Change {
            scope: Scope::Channel,
            id: "c".into(),
            setting: Setting {
                level: None,
                muted_until: Some(500),
            },
        });
        assert!(s.muted_in("c", Some("h"), 10));
        assert!(!s.muted_in("c", Some("h"), 500));
    }

    #[test]
    fn muted_or_nothing_hide_unread_but_not_mentions() {
        assert_eq!(badge(3, 1, Level::Mentions, false), (3, 1));
        assert_eq!(badge(3, 1, Level::All, false), (3, 1));
        assert_eq!(badge(3, 1, Level::None, false), (0, 1));
        assert_eq!(badge(3, 0, Level::All, true), (0, 0));
        assert_eq!(badge(3, 2, Level::All, true), (0, 2));
    }

    #[test]
    fn what_notifies() {
        let base = Arrival {
            own: false,
            hidden: false,
            level: Level::All,
            muted: false,
            mention: false,
            watching: false,
        };
        let cases = [
            ("all, away", base, true),
            ("own", Arrival { own: true, ..base }, false),
            (
                "blocked",
                Arrival {
                    hidden: true,
                    ..base
                },
                false,
            ),
            (
                "muted",
                Arrival {
                    muted: true,
                    mention: true,
                    ..base
                },
                false,
            ),
            (
                "watched",
                Arrival {
                    watching: true,
                    mention: true,
                    ..base
                },
                false,
            ),
            (
                "nothing",
                Arrival {
                    level: Level::None,
                    mention: true,
                    ..base
                },
                false,
            ),
            (
                "mentions, without",
                Arrival {
                    level: Level::Mentions,
                    ..base
                },
                false,
            ),
            (
                "mentions, with",
                Arrival {
                    level: Level::Mentions,
                    mention: true,
                    ..base
                },
                true,
            ),
        ];
        for (name, arrival, want) in cases {
            assert_eq!(should_notify(arrival), want, "{name}");
        }
    }

    #[test]
    fn an_empty_change_removes_the_setting() {
        let mut s = Settings::default();
        let set = |setting| Change {
            scope: Scope::Channel,
            id: "c".into(),
            setting,
        };
        s.apply(&set(lvl(Level::None)));
        assert_eq!(s.channel("c").level, Some(Level::None));
        s.apply(&set(Setting::default()));
        assert!(s.channels.is_empty());
    }

    #[test]
    fn choices_become_updates() {
        let now = 1_000_000;
        assert_eq!(
            update_for(Choice::Level(Some(Level::None)), now),
            Update {
                level: Some(Some(Level::None)),
                muted_until: None
            }
        );
        // "Default" clears the level and leaves a mute alone.
        assert_eq!(
            update_for(Choice::Level(None), now),
            Update {
                level: Some(None),
                muted_until: None
            }
        );
        assert_eq!(
            update_for(Choice::Mute(MuteFor::Hours(1)), now).muted_until,
            Some(Some(now + 3_600_000))
        );
        assert_eq!(
            update_for(Choice::Mute(MuteFor::Minutes(15)), now).muted_until,
            Some(Some(now + 900_000))
        );
        assert_eq!(
            update_for(Choice::Mute(MuteFor::Forever), now).muted_until,
            Some(Some(FOREVER))
        );
        assert_eq!(update_for(Choice::Unmute, now).muted_until, Some(None));
    }

    #[test]
    fn mute_notes() {
        assert_eq!(mute_note(FOREVER, 0), "Muted until you unmute");
        assert_eq!(mute_note(90_000, 0), "Muted for 2 more min");
        assert_eq!(mute_note(3_600_000 * 2, 0), "Muted for 2 more h");
    }
}
