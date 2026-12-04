// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The one-time reminder to make a recovery code (chat spec Q2): shown once, to someone who
//! has one device and no passkey backup and has used the app for a week. Nothing about keys
//! is said at sign-up; this is the only prompt, and a click on it is not needed to dismiss it.

use std::path::Path;

const WEEK_MS: u64 = 7 * 24 * 3600 * 1000;
const FIRST_USED: &str = "first-used";
const NUDGED: &str = "nudged";

/// Whether the reminder is due.
pub fn due(first_used_ms: u64, now_ms: u64, devices: usize, backed_up: bool, shown: bool) -> bool {
    !shown && !backed_up && devices <= 1 && now_ms.saturating_sub(first_used_ms) >= WEEK_MS
}

/// The time this profile was first used, noted on the first call.
pub fn first_used(dir: &Path, now_ms: u64) -> u64 {
    let path = dir.join(FIRST_USED);
    if let Some(t) = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| s.trim().parse().ok())
    {
        return t;
    }
    let _ = std::fs::write(&path, now_ms.to_string());
    now_ms
}

pub fn was_shown(dir: &Path) -> bool {
    dir.join(NUDGED).exists()
}

pub fn mark_shown(dir: &Path) {
    let _ = std::fs::write(dir.join(NUDGED), "1");
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 24 * 3600 * 1000;

    #[test]
    fn only_a_single_device_user_without_backup_after_a_week_gets_it_once() {
        assert!(due(0, 7 * DAY, 1, false, false));
        assert!(!due(0, 6 * DAY, 1, false, false), "too early");
        assert!(!due(0, 8 * DAY, 2, false, false), "another device can sync");
        assert!(!due(0, 8 * DAY, 1, true, false), "has a backup already");
        assert!(!due(0, 8 * DAY, 1, false, true), "shown before");
    }

    #[test]
    fn the_first_use_is_remembered() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(first_used(dir.path(), 1000), 1000);
        assert_eq!(first_used(dir.path(), 9000), 1000);
        assert!(!was_shown(dir.path()));
        mark_shown(dir.path());
        assert!(was_shown(dir.path()));
    }
}
