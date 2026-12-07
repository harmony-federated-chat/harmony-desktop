// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Which emoji this user reacts with and types, so that the quick reactions on a message and the
//! "Frequently used" part of the picker show their own favourites. Kept per profile on this
//! device in `emoji_usage.json` (see `prefs`); the server never sees it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Quick reactions for someone who has not used any emoji yet.
pub const DEFAULT_QUICK: [&str; 3] = ["👍", "❤️", "😂"];

/// How many emoji are remembered; the least used go first.
const KEEP: usize = 200;

/// A use counts half as much after this long.
const HALF_LIFE_MS: f64 = 14.0 * 24.0 * 3600.0 * 1000.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Use {
    pub count: u32,
    /// When it was last used, in Unix milliseconds.
    pub last: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EmojiUsage {
    /// The emoji as sent (a Unicode emoji or a `<:name:id>` token) and its use.
    pub used: BTreeMap<String, Use>,
}

impl EmojiUsage {
    /// `emoji` was used at `now`.
    pub fn record(&mut self, emoji: &str, now: i64) {
        let u = self.used.entry(emoji.to_owned()).or_insert(Use {
            count: 0,
            last: now,
        });
        u.count = u.count.saturating_add(1);
        u.last = now;
        while self.used.len() > KEEP {
            let worst = self
                .used
                .iter()
                .min_by(|a, b| score(a.1, now).total_cmp(&score(b.1, now)))
                .map(|(k, _)| k.clone());
            if let Some(k) = worst {
                self.used.remove(&k);
            }
        }
    }

    /// Up to `n` emoji, the most used first, recent uses weighing more than old ones. Only those
    /// `usable` accepts (custom emoji of another community can't be used here).
    pub fn top(&self, n: usize, now: i64, usable: impl Fn(&str) -> bool) -> Vec<String> {
        let mut all: Vec<(&String, &Use)> = self.used.iter().filter(|(k, _)| usable(k)).collect();
        all.sort_by(|a, b| {
            score(b.1, now)
                .total_cmp(&score(a.1, now))
                .then(b.1.last.cmp(&a.1.last))
        });
        all.into_iter().take(n).map(|(k, _)| k.clone()).collect()
    }

    /// The three quick reactions: the favourites, filled up with the defaults.
    pub fn quick(&self, now: i64, usable: impl Fn(&str) -> bool) -> Vec<String> {
        let mut out = self.top(3, now, usable);
        for d in DEFAULT_QUICK {
            if out.len() == 3 {
                break;
            }
            if !out.iter().any(|e| e == d) {
                out.push(d.to_owned());
            }
        }
        out
    }
}

/// How much a use counts now: its count, halved for every half-life since its last use.
fn score(u: &Use, now: i64) -> f64 {
    #[allow(clippy::cast_precision_loss)] // ages and counts are far below 2^52
    let age = (now - u.last).max(0) as f64;
    f64::from(u.count) * (-age / HALF_LIFE_MS).exp2()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 24 * 3600 * 1000;

    #[test]
    fn nobody_has_favourites_at_first() {
        let u = EmojiUsage::default();
        assert_eq!(u.quick(0, |_| true), DEFAULT_QUICK.map(str::to_owned));
        assert!(u.top(18, 0, |_| true).is_empty());
    }

    #[test]
    fn the_most_used_come_first_and_the_defaults_fill_up() {
        let mut u = EmojiUsage::default();
        for _ in 0..3 {
            u.record("🔥", 0);
        }
        u.record("🎉", 0);
        assert_eq!(u.quick(0, |_| true), ["🔥", "🎉", "👍"]);
        u.record("👍", 0);
        u.record("👍", 0);
        assert_eq!(u.quick(0, |_| true), ["🔥", "👍", "🎉"]);
    }

    #[test]
    fn recent_use_beats_old_heavy_use() {
        let mut u = EmojiUsage::default();
        for _ in 0..4 {
            u.record("😂", 0);
        }
        u.record("🦀", 60 * DAY);
        u.record("🦀", 60 * DAY);
        assert_eq!(u.top(2, 60 * DAY, |_| true), ["🦀", "😂"]);
    }

    #[test]
    fn unusable_emoji_are_skipped() {
        let mut u = EmojiUsage::default();
        u.record("<:party:e1>", 0);
        u.record("<:party:e1>", 0);
        u.record("🎉", 0);
        let q = u.quick(0, |e| !e.starts_with("<:"));
        assert_eq!(q, ["🎉", "👍", "❤️"]);
    }

    #[test]
    fn only_so_many_are_remembered() {
        let mut u = EmojiUsage::default();
        for i in 0..(KEEP + 10) {
            u.record(&format!("e{i}"), i64::try_from(i).unwrap());
        }
        assert_eq!(u.used.len(), KEEP);
    }

    #[test]
    fn it_round_trips_as_json() {
        let mut u = EmojiUsage::default();
        u.record("🎉", 5);
        let back: EmojiUsage = serde_json::from_str(&serde_json::to_string(&u).unwrap()).unwrap();
        assert_eq!(back, u);
    }
}
