// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Appearance choices that survive a restart: the theme and the accent. They are kept per profile
//! in `appearance.json` next to the session, as plain JSON (nothing secret in them). A missing or
//! unreadable file means the defaults.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::theme::ThemeMode;

const FILE: &str = "appearance.json";

/// Where the profile keeps its appearance, set once at start (none for the mock).
static DIR: OnceLock<PathBuf> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    #[serde(with = "mode")]
    pub theme: ThemeMode,
    pub accent: usize,
}

mod mode {
    use super::ThemeMode;
    use serde::{Deserialize, Deserializer, Serializer};

    #[allow(clippy::trivially_copy_pass_by_ref)] // serde's `with` signature
    pub fn serialize<S: Serializer>(m: &ThemeMode, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&m.label().to_ascii_lowercase())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<ThemeMode, D::Error> {
        Ok(ThemeMode::parse(&String::deserialize(d)?).unwrap_or_default())
    }
}

/// Uses `dir` (the profile's folder) for loading and saving from now on.
pub fn set_dir(dir: PathBuf) {
    let _ = DIR.set(dir);
}

/// The saved appearance, or the defaults.
pub fn load() -> Appearance {
    DIR.get().map(|d| load_from(d)).unwrap_or_default()
}

/// Saves `a`; failures are logged, never shown (the choice still applies for this run).
pub fn save(a: Appearance) {
    if let Some(d) = DIR.get() {
        if let Err(e) = save_to(d, a) {
            eprintln!("harmony-desktop: could not save the appearance: {e}");
        }
    }
}

pub fn load_from(dir: &Path) -> Appearance {
    std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn save_to(dir: &Path, a: Appearance) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let json = serde_json::to_vec_pretty(&a).map_err(std::io::Error::other)?;
    // Write then rename, so a crash never leaves half a file.
    let tmp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&tmp, json)?;
    std::fs::rename(tmp, dir.join(FILE))
}

const EMOJI_FILE: &str = "emoji_usage.json";

/// The emoji this profile used (see `emoji_usage`), or none.
pub fn load_emoji_usage() -> crate::emoji_usage::EmojiUsage {
    DIR.get()
        .and_then(|d| std::fs::read(d.join(EMOJI_FILE)).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Saves the emoji use; failures are logged, never shown.
pub fn save_emoji_usage(u: &crate::emoji_usage::EmojiUsage) {
    let Some(d) = DIR.get() else { return };
    let result = serde_json::to_vec(u)
        .map_err(std::io::Error::other)
        .and_then(|json| {
            std::fs::create_dir_all(d)?;
            let tmp = d.join(format!("{EMOJI_FILE}.tmp"));
            std::fs::write(&tmp, json)?;
            std::fs::rename(tmp, d.join(EMOJI_FILE))
        });
    if let Err(e) = result {
        eprintln!("harmony-desktop: could not save the emoji use: {e}");
    }
}

const RECENT_FILE: &str = "recent_channels.json";

/// The channels and DMs this profile opened last (see `recent`), or none.
pub fn load_recent_channels() -> crate::recent::Recent {
    DIR.get()
        .and_then(|d| std::fs::read(d.join(RECENT_FILE)).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Saves the recent places; failures are logged, never shown.
pub fn save_recent_channels(r: &crate::recent::Recent) {
    let Some(d) = DIR.get() else { return };
    let result = serde_json::to_vec(r)
        .map_err(std::io::Error::other)
        .and_then(|json| {
            std::fs::create_dir_all(d)?;
            let tmp = d.join(format!("{RECENT_FILE}.tmp"));
            std::fs::write(&tmp, json)?;
            std::fs::rename(tmp, d.join(RECENT_FILE))
        });
    if let Err(e) = result {
        eprintln!("harmony-desktop: could not save the recent channels: {e}");
    }
}

const LANES_FILE: &str = "lanes.json";

/// The lanes this profile left open in each channel (see `lanes`), or none.
pub fn load_lanes() -> crate::lanes::Memory {
    DIR.get()
        .and_then(|d| std::fs::read(d.join(LANES_FILE)).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Saves the lanes; failures are logged, never shown.
pub fn save_lanes(m: &crate::lanes::Memory) {
    let Some(d) = DIR.get() else { return };
    let result = serde_json::to_vec(m)
        .map_err(std::io::Error::other)
        .and_then(|json| {
            std::fs::create_dir_all(d)?;
            let tmp = d.join(format!("{LANES_FILE}.tmp"));
            std::fs::write(&tmp, json)?;
            std::fs::rename(tmp, d.join(LANES_FILE))
        });
    if let Err(e) = result {
        eprintln!("harmony-desktop: could not save the lanes: {e}");
    }
}

const VOICE_FILE: &str = "voice_devices.json";

/// The devices chosen for calls, or the defaults.
pub fn load_voice_devices() -> crate::voice::ChosenDevices {
    DIR.get()
        .and_then(|d| std::fs::read_to_string(d.join(VOICE_FILE)).ok())
        .map(|s| crate::voice::ChosenDevices::parse(&s))
        .unwrap_or_default()
}

/// Saves the device choices; failures are logged, never shown.
pub fn save_voice_devices(c: &crate::voice::ChosenDevices) {
    let Some(d) = DIR.get() else { return };
    let result = std::fs::create_dir_all(d).and_then(|()| {
        let tmp = d.join(format!("{VOICE_FILE}.tmp"));
        std::fs::write(&tmp, c.to_json())?;
        std::fs::rename(tmp, d.join(VOICE_FILE))
    });
    if let Err(e) = result {
        eprintln!("harmony-desktop: could not save the voice devices: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_appearance_loads_back() {
        let dir = tempfile::tempdir().unwrap();
        let a = Appearance {
            theme: ThemeMode::Light,
            accent: 3,
        };
        save_to(dir.path(), a).unwrap();
        assert_eq!(load_from(dir.path()), a);
    }

    #[test]
    fn a_missing_or_broken_file_means_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load_from(dir.path()), Appearance::default());
        std::fs::write(dir.path().join(FILE), "not json").unwrap();
        assert_eq!(load_from(dir.path()), Appearance::default());
        std::fs::write(dir.path().join(FILE), r#"{"theme":"purple"}"#).unwrap();
        assert_eq!(load_from(dir.path()).theme, ThemeMode::Dark);
    }

    #[test]
    fn the_file_is_readable_json() {
        let dir = tempfile::tempdir().unwrap();
        save_to(
            dir.path(),
            Appearance {
                theme: ThemeMode::Light,
                accent: 1,
            },
        )
        .unwrap();
        let raw = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(raw.contains(r#""theme": "light""#), "{raw}");
    }
}
