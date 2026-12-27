// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Custom status and activities (chat spec §2.19): the types the UI works with, how long a
//! status lasts, what the dialog's form turns into, and what a status looks like as text.
//! Pure; the dialog itself is in `app/status.rs` and `view_status.rs`.

use crate::backend::Millis;

/// The longest custom status or activity text (spec §2.19.2).
pub const MAX_TEXT: usize = 128;
const MINUTE_MS: Millis = 60_000;
const DAY_MS: Millis = 86_400_000;

/// The emoji of a custom status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusEmoji {
    Unicode(String),
    /// A custom emoji of a community of the host.
    Custom {
        community: String,
        id: String,
        name: String,
    },
}

impl StatusEmoji {
    /// What a plain-text line shows: the emoji itself, or `:name:`.
    pub fn glyph(&self) -> String {
        match self {
            Self::Unicode(e) => e.clone(),
            Self::Custom { name, .. } => format!(":{name}:"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomStatus {
    pub emoji: Option<StatusEmoji>,
    pub text: String,
    /// When it ends (`None`: never).
    pub expires_at: Option<Millis>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityKind {
    Playing,
    Listening,
    Watching,
    WorkingOn,
}

impl ActivityKind {
    pub const ALL: [Self; 4] = [
        Self::Playing,
        Self::Listening,
        Self::Watching,
        Self::WorkingOn,
    ];

    /// The phrase before the text.
    pub fn label(self) -> &'static str {
        match self {
            Self::Playing => "Playing",
            Self::Listening => "Listening to",
            Self::Watching => "Watching",
            Self::WorkingOn => "Working on",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activity {
    pub kind: ActivityKind,
    pub text: String,
}

impl Activity {
    /// "Playing Chess".
    pub fn line(&self) -> String {
        format!("{} {}", self.kind.label(), self.text)
    }
}

/// What somebody wrote about themselves besides their presence.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserStatus {
    pub custom: Option<CustomStatus>,
    pub activity: Option<Activity>,
}

impl UserStatus {
    /// The custom status, unless its time has passed (the host clears it too, but later).
    pub fn custom_at(&self, now: Millis) -> Option<&CustomStatus> {
        self.custom
            .as_ref()
            .filter(|c| c.expires_at.is_none_or(|t| t > now))
    }

    /// The line under a name as emoji and text: the custom status, else the activity.
    pub fn parts(&self, now: Millis) -> Option<(Option<&StatusEmoji>, String)> {
        if let Some(c) = self.custom_at(now) {
            return Some((c.emoji.as_ref(), c.text.clone()));
        }
        self.activity.as_ref().map(|a| (None, a.line()))
    }

    /// The same as plain text.
    pub fn line(&self, now: Millis) -> Option<String> {
        let (emoji, text) = self.parts(now)?;
        Some(match emoji {
            Some(e) if text.is_empty() => e.glyph(),
            Some(e) => format!("{} {text}", e.glyph()),
            None => text,
        })
    }
}

/// "Clear after" in the dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Expiry {
    Min30,
    Hour1,
    Hour4,
    /// Until the end of the local day.
    Today,
    #[default]
    Never,
}

impl Expiry {
    pub const ALL: [Self; 5] = [
        Self::Min30,
        Self::Hour1,
        Self::Hour4,
        Self::Today,
        Self::Never,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Min30 => "30 minutes",
            Self::Hour1 => "1 hour",
            Self::Hour4 => "4 hours",
            Self::Today => "Today",
            Self::Never => "Don't clear",
        }
    }

    /// When the status ends if saved at `now`; `offset_min` is the local UTC offset.
    pub fn at(self, now: Millis, offset_min: i32) -> Option<Millis> {
        match self {
            Self::Min30 => Some(now + 30 * MINUTE_MS),
            Self::Hour1 => Some(now + 60 * MINUTE_MS),
            Self::Hour4 => Some(now + 240 * MINUTE_MS),
            Self::Today => {
                let off = Millis::from(offset_min) * MINUTE_MS;
                let next_midnight = (now + off).div_euclid(DAY_MS) * DAY_MS + DAY_MS;
                Some(next_midnight - off)
            }
            Self::Never => None,
        }
    }
}

/// The fields of the "Set status" dialog.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusForm {
    pub emoji: Option<StatusEmoji>,
    pub text: String,
    pub expiry: Expiry,
    pub kind: Option<ActivityKind>,
    pub activity_text: String,
    /// The emoji chooser is open.
    pub choosing: bool,
    pub emoji_query: String,
    pub busy: bool,
    pub error: Option<String>,
}

impl StatusForm {
    /// The form for an existing status. A running expiry is shown as "Don't clear" (the form
    /// offers only fixed durations); saving again restarts it.
    pub fn from_status(s: &UserStatus) -> Self {
        let mut f = Self::default();
        if let Some(c) = &s.custom {
            f.emoji.clone_from(&c.emoji);
            f.text.clone_from(&c.text);
        }
        if let Some(a) = &s.activity {
            f.kind = Some(a.kind);
            f.activity_text.clone_from(&a.text);
        }
        f
    }

    /// How many characters the text may still have (negative: too long).
    pub fn left(&self) -> i64 {
        i64::try_from(MAX_TEXT).unwrap_or(0) - i64::try_from(self.text.chars().count()).unwrap_or(0)
    }

    /// What Save sends (the whole status: a part left empty is cleared).
    pub fn to_status(&self, now: Millis, offset_min: i32) -> Result<UserStatus, String> {
        let text = self.text.trim();
        if text.chars().count() > MAX_TEXT {
            return Err(format!(
                "The status can have at most {MAX_TEXT} characters."
            ));
        }
        let custom = (self.emoji.is_some() || !text.is_empty()).then(|| CustomStatus {
            emoji: self.emoji.clone(),
            text: text.to_owned(),
            expires_at: self.expiry.at(now, offset_min),
        });
        let activity = match self.kind {
            None => None,
            Some(kind) => {
                let t = self.activity_text.trim();
                if t.is_empty() {
                    return Err("Write what the activity is, or choose none.".to_owned());
                }
                if t.chars().count() > MAX_TEXT {
                    return Err(format!(
                        "The activity can have at most {MAX_TEXT} characters."
                    ));
                }
                Some(Activity {
                    kind,
                    text: t.to_owned(),
                })
            }
        };
        Ok(UserStatus { custom, activity })
    }
}

/// What the dialog's controls send.
#[derive(Debug, Clone)]
pub enum StatusMsg {
    Text(String),
    ToggleChooser,
    EmojiQuery(String),
    /// The text a picked emoji has: a Unicode emoji, or the `<:name:id>` token of a custom one.
    PickEmoji(String),
    ClearEmoji,
    Expiry(Expiry),
    Kind(Option<ActivityKind>),
    ActivityText(String),
    Save,
    /// Clears the custom status and the activity.
    Clear,
    Saved(Result<UserStatus, crate::backend::BackendError>),
    /// The own status loaded at sign-in.
    Loaded(Result<UserStatus, crate::backend::BackendError>),
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Millis = 1_700_000_000_000; // 2023-11-14 22:13:20 UTC

    #[test]
    fn expiry_durations() {
        assert_eq!(Expiry::Min30.at(NOW, 0), Some(NOW + 1_800_000));
        assert_eq!(Expiry::Hour1.at(NOW, 0), Some(NOW + 3_600_000));
        assert_eq!(Expiry::Hour4.at(NOW, 0), Some(NOW + 14_400_000));
        assert_eq!(Expiry::Never.at(NOW, 0), None);
    }

    #[test]
    fn today_is_local_midnight() {
        // UTC: 22:13 -> midnight in 1 h 46 m 40 s.
        assert_eq!(Expiry::Today.at(NOW, 0), Some(NOW + 6_400_000));
        // UTC+2: it is 00:13 on the 15th already, so midnight is 23 h 46 m 40 s away.
        let t = Expiry::Today.at(NOW, 120).unwrap();
        assert_eq!(t, NOW + 86_400_000 - 800_000);
        // UTC-5 (17:13 local): midnight in 6 h 46 m 40 s.
        assert_eq!(Expiry::Today.at(NOW, -300), Some(NOW + 24_400_000));
        // Within the 7 days the host allows, and in the future.
        assert!(t > NOW && t - NOW <= 7 * DAY_MS);
    }

    #[test]
    fn expired_custom_is_hidden_but_activity_stays() {
        let s = UserStatus {
            custom: Some(CustomStatus {
                emoji: None,
                text: "Lunch".into(),
                expires_at: Some(NOW + 1000),
            }),
            activity: Some(Activity {
                kind: ActivityKind::Playing,
                text: "Chess".into(),
            }),
        };
        assert_eq!(s.line(NOW).as_deref(), Some("Lunch"));
        assert_eq!(s.line(NOW + 1000).as_deref(), Some("Playing Chess"));
        assert!(s.custom_at(NOW + 1000).is_none());
    }

    #[test]
    fn line_has_emoji_then_text() {
        let mk = |emoji, text: &str| UserStatus {
            custom: Some(CustomStatus {
                emoji,
                text: text.into(),
                expires_at: None,
            }),
            activity: None,
        };
        let smile = || Some(StatusEmoji::Unicode("🙂".into()));
        assert_eq!(mk(smile(), "Hi").line(NOW).as_deref(), Some("🙂 Hi"));
        assert_eq!(mk(smile(), "").line(NOW).as_deref(), Some("🙂"));
        let custom = Some(StatusEmoji::Custom {
            community: "c".into(),
            id: "i".into(),
            name: "party".into(),
        });
        let s = mk(custom.clone(), "on");
        assert_eq!(s.line(NOW).as_deref(), Some(":party: on"));
        assert_eq!(s.parts(NOW), Some((custom.as_ref(), "on".to_owned())));
        assert_eq!(UserStatus::default().line(NOW), None);
    }

    #[test]
    fn form_becomes_a_status() {
        let f = StatusForm {
            emoji: Some(StatusEmoji::Unicode("🙂".into())),
            text: "  Out  ".into(),
            expiry: Expiry::Hour1,
            kind: Some(ActivityKind::WorkingOn),
            activity_text: " Harmony ".into(),
            ..StatusForm::default()
        };
        let s = f.to_status(NOW, 0).unwrap();
        let c = s.custom.unwrap();
        assert_eq!(c.text, "Out");
        assert_eq!(c.expires_at, Some(NOW + 3_600_000));
        let a = s.activity.unwrap();
        assert_eq!(
            (a.kind, a.text.as_str()),
            (ActivityKind::WorkingOn, "Harmony")
        );
    }

    #[test]
    fn empty_form_clears_and_bad_forms_fail() {
        assert_eq!(
            StatusForm::default().to_status(NOW, 0).unwrap(),
            UserStatus::default()
        );
        // Only an emoji is a status.
        let f = StatusForm {
            emoji: Some(StatusEmoji::Unicode("🙂".into())),
            ..StatusForm::default()
        };
        assert!(f.to_status(NOW, 0).unwrap().custom.is_some());
        let long = StatusForm {
            text: "x".repeat(129),
            ..StatusForm::default()
        };
        assert!(long.to_status(NOW, 0).is_err());
        assert_eq!(long.left(), -1);
        let no_text = StatusForm {
            kind: Some(ActivityKind::Playing),
            ..StatusForm::default()
        };
        assert!(no_text.to_status(NOW, 0).is_err());
    }

    #[test]
    fn form_from_status_round_trips() {
        let s = UserStatus {
            custom: Some(CustomStatus {
                emoji: None,
                text: "Hi".into(),
                expires_at: Some(NOW),
            }),
            activity: Some(Activity {
                kind: ActivityKind::Watching,
                text: "TV".into(),
            }),
        };
        let f = StatusForm::from_status(&s);
        assert_eq!(f.text, "Hi");
        assert_eq!(f.kind, Some(ActivityKind::Watching));
        assert_eq!(f.to_status(NOW, 0).unwrap().activity, s.activity);
    }
}
