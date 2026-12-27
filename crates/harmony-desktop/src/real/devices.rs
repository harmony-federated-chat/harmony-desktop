// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Signed-out and lost devices and the key backup: the library's types as the app's, and what
//! this computer remembers of a backup that may be open to a lost device.

use std::path::Path;

use harmony_client::chat as sdk;
use harmony_e2ee::OldVaultRead;
use harmony_e2ee::vault::{Wrapper, WrapperKind};

use super::map;
use crate::backend as ui;

const AT_RISK: &str = "backup-at-risk";

pub(super) fn key(k: sdk::KeyRemoval) -> ui::KeyRemoval {
    match k {
        sdk::KeyRemoval::Revoked => ui::KeyRemoval::Revoked,
        sdk::KeyRemoval::NoKey => ui::KeyRemoval::NoKey,
        sdk::KeyRemoval::Pending => ui::KeyRemoval::Pending,
        sdk::KeyRemoval::Unsupported => ui::KeyRemoval::Unsupported,
        sdk::KeyRemoval::NotApproved => ui::KeyRemoval::NotApproved,
    }
}

pub(super) fn backup(b: sdk::LostBackup) -> ui::LostBackup {
    match b {
        sdk::LostBackup::None => ui::LostBackup::None,
        sdk::LostBackup::Known => ui::LostBackup::Known,
        sdk::LostBackup::Replaced => ui::LostBackup::Replaced,
        sdk::LostBackup::NeedsNewWay => ui::LostBackup::NeedsNewWay,
        sdk::LostBackup::Unchecked => ui::LostBackup::Unchecked,
    }
}

pub(super) fn report(r: sdk::LostReport) -> ui::LostReport {
    ui::LostReport {
        key: key(r.key),
        sessions: r.sessions,
        backup: backup(r.backup),
    }
}

pub(super) fn signed_out(by: sdk::SignedOutBy) -> ui::SignedOutBy {
    ui::SignedOutBy {
        name: by.name,
        at: map::millis(by.at),
    }
}

pub(super) fn backup_info(s: sdk::VaultStatus, no_revocations: bool) -> ui::BackupInfo {
    ui::BackupInfo {
        exists: s.exists,
        passkey: s.has_passkey,
        holds_key: s.this_device_holds_key,
        recovery_code: s.has_recovery_code,
        needs_new_way: s.needs_new_way,
        waits_for_key: s.waits_for_key,
        no_revocations,
        foreign: s.foreign,
        old: (s.old.into_iter())
            .map(|o| ui::OldBackup {
                frozen_at: map::millis(o.frozen_at),
                records: o.record_count,
                recovery_code: o.has_recovery_code,
                passkey: o.has_passkey,
                goes_at: o.goes_at.map(map::millis),
                read: o.read.map(|r| match r {
                    OldVaultRead::Unread => ui::OldRead::Unread,
                    OldVaultRead::Read => ui::OldRead::Read,
                    OldVaultRead::Partly => ui::OldRead::Partly,
                }),
            })
            .collect(),
    }
}

pub(super) fn old_way(w: &Wrapper) -> ui::OldWay {
    ui::OldWay {
        passkey: w.kind == WrapperKind::Prf,
        added_at: map::millis(w.created_at),
    }
}

pub(super) fn at_risk(profile: &Path, account: &str) -> bool {
    std::fs::read_to_string(profile.join(AT_RISK)).is_ok_and(|a| a == account)
}

/// The file stays when the profile is signed out, so it names the account it is about. Without
/// the file the warning lasts as long as the app runs.
pub(super) fn set_at_risk(profile: &Path, account: &str, on: bool) {
    let path = profile.join(AT_RISK);
    let done = if on {
        std::fs::write(&path, account)
    } else {
        std::fs::remove_file(&path)
    };
    if let Err(e) = done
        && e.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("harmony-desktop: cannot update {}: {e}", path.display());
    }
}

const NO_BACKUP_LATER: &str = "no-backup-later";
const WEEK_MS: u64 = 7 * 24 * 3600 * 1000;

/// One file per account: another one on this profile has its own answer.
fn later_file(profile: &Path, account: &str) -> std::path::PathBuf {
    let name: String = account
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    profile.join(format!("{NO_BACKUP_LATER}-{name}"))
}

pub(super) fn is_put_off(profile: &Path, account: &str, now_ms: u64) -> bool {
    std::fs::read_to_string(later_file(profile, account))
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .is_some_and(|until| now_ms < until)
}

/// Without the file "Later" lasts as long as the app runs.
pub(super) fn put_off(profile: &Path, account: &str, now_ms: u64) {
    let path = later_file(profile, account);
    if let Err(e) = std::fs::write(&path, (now_ms + WEEK_MS).to_string()) {
        eprintln!("harmony-desktop: cannot update {}: {e}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Another account that signs in with the same profile has its own backup.
    #[test]
    fn the_warning_belongs_to_one_account() {
        let dir = tempfile::tempdir().unwrap();
        set_at_risk(dir.path(), "a@example.org", true);
        assert!(at_risk(dir.path(), "a@example.org"));
        assert!(!at_risk(dir.path(), "b@example.org"));
        set_at_risk(dir.path(), "a@example.org", false);
        assert!(!at_risk(dir.path(), "a@example.org"));
    }

    #[test]
    fn later_about_a_missing_backup_lasts_a_week_for_one_account() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!is_put_off(dir.path(), "a@example.org", 0));
        put_off(dir.path(), "a@example.org", 0);
        assert!(is_put_off(dir.path(), "a@example.org", WEEK_MS - 1));
        assert!(!is_put_off(dir.path(), "a@example.org", WEEK_MS));
        assert!(!is_put_off(dir.path(), "b@example.org", 1));
        put_off(dir.path(), "b@example.org", 0);
        assert!(
            is_put_off(dir.path(), "a@example.org", 1),
            "each has its own"
        );
    }
}
