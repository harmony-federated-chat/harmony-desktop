// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! System notifications of incoming calls. The app talks to the [`Notifier`] trait; Linux
//! implements it with the freedesktop notification service over D-Bus ([`Freedesktop`]), and
//! Windows (toast) and macOS can plug in behind the same trait. A notification is shown when a
//! ring starts and withdrawn when it stops (`call.ring_stop`, `call.end`).

#[cfg(all(unix, not(target_os = "macos")))]
use std::collections::HashMap;
use std::sync::Arc;
#[cfg(any(all(unix, not(target_os = "macos")), test))]
use std::sync::{Mutex, PoisonError};

/// Shows and withdraws a notification per call.
pub trait Notifier: Send + Sync {
    /// Shows (or replaces) the notification of call `id`.
    fn show(&self, id: &str, title: &str, body: &str);
    /// Withdraws the notification of call `id`, if it is still there.
    fn withdraw(&self, id: &str);
}

/// Notifications nowhere (tests, and platforms without a notifier yet).
#[derive(Debug, Default)]
pub struct Silent;

impl Notifier for Silent {
    fn show(&self, _id: &str, _title: &str, _body: &str) {}
    fn withdraw(&self, _id: &str) {}
}

/// The notifier of this platform.
pub fn system() -> Arc<dyn Notifier> {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Arc::new(Freedesktop::default())
    }
    #[cfg(windows)]
    {
        // Toasts of an unpackaged app are shown under the process's AppUserModelID.
        harmony_media::windows::set_app_id(APP_ID);
        Arc::new(Toast)
    }
    #[cfg(not(any(all(unix, not(target_os = "macos")), windows)))]
    {
        Arc::new(Silent)
    }
}

/// The XML of a toast with a title line and a body line (text escaped).
#[cfg(any(windows, test))]
fn toast_xml(title: &str, body: &str) -> String {
    let esc = |t: &str| {
        t.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&apos;")
    };
    format!(
        "<toast scenario=\"incomingCall\"><visual><binding template=\"ToastGeneric\">\
         <text>{}</text><text>{}</text></binding></visual></toast>",
        esc(title),
        esc(body)
    )
}

/// The toast tag of a call: at most 64 characters (the platform's limit).
#[cfg(any(windows, test))]
fn toast_tag(id: &str) -> String {
    // The end of an id tells calls apart (the start is a shared prefix): keep that.
    let n = id.chars().count();
    id.chars().skip(n.saturating_sub(64)).collect()
}

/// Windows toast notifications (WinRT `ToastNotification`), grouped under "calls" with the call
/// id as the tag so `withdraw` removes exactly that toast from the screen and Action Center.
/// Toasts of an unpackaged app need an AppUserModelID; the app sets one at start (`APP_ID`).
#[cfg(windows)]
#[derive(Debug, Default)]
pub struct Toast;

/// The AppUserModelID of the desktop app.
#[cfg(windows)]
pub const APP_ID: &str = "Harmony.Desktop";

#[cfg(windows)]
impl Notifier for Toast {
    fn show(&self, id: &str, title: &str, body: &str) {
        use windows::Data::Xml::Dom::XmlDocument;
        use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
        use windows::core::HSTRING;
        let result = (|| -> windows::core::Result<()> {
            let doc = XmlDocument::new()?;
            doc.LoadXml(&HSTRING::from(toast_xml(title, body)))?;
            let toast = ToastNotification::CreateToastNotification(&doc)?;
            toast.SetTag(&HSTRING::from(toast_tag(id)))?;
            toast.SetGroup(&HSTRING::from("calls"))?;
            ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))?
                .Show(&toast)
        })();
        if let Err(e) = result {
            eprintln!("call notification: {e}");
        }
    }

    fn withdraw(&self, id: &str) {
        use windows::UI::Notifications::ToastNotificationManager;
        use windows::core::HSTRING;
        let _ = (|| -> windows::core::Result<()> {
            ToastNotificationManager::History()?.RemoveGroupedTagWithId(
                &HSTRING::from(toast_tag(id)),
                &HSTRING::from("calls"),
                &HSTRING::from(APP_ID),
            )
        })();
    }
}

/// What a test notifier saw.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    Show {
        id: String,
        title: String,
        body: String,
    },
    Withdraw(String),
}

/// A notifier that records its calls (tests).
#[cfg(test)]
#[derive(Debug, Default)]
pub struct Recording(pub Mutex<Vec<Seen>>);

#[cfg(test)]
impl Notifier for Recording {
    fn show(&self, id: &str, title: &str, body: &str) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Seen::Show {
                id: id.into(),
                title: title.into(),
                body: body.into(),
            });
    }
    fn withdraw(&self, id: &str) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Seen::Withdraw(id.into()));
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
enum Cmd {
    Show {
        id: String,
        title: String,
        body: String,
    },
    Withdraw(String),
}

/// The freedesktop notification service (`org.freedesktop.Notifications`): `Notify` returns an
/// id, `CloseNotification` takes it back. The D-Bus calls run on one worker thread in order, so
/// the UI never waits for the bus, a withdrawal never overtakes its notification, and a missing
/// service is ignored.
#[cfg(all(unix, not(target_os = "macos")))]
pub struct Freedesktop {
    tx: Mutex<std::sync::mpsc::Sender<Cmd>>,
}

#[cfg(all(unix, not(target_os = "macos")))]
impl Default for Freedesktop {
    fn default() -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<Cmd>();
        std::thread::spawn(move || worker(&rx));
        Self { tx: Mutex::new(tx) }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
impl Freedesktop {
    fn send(&self, c: Cmd) {
        let _ = self
            .tx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send(c);
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
impl Notifier for Freedesktop {
    fn show(&self, id: &str, title: &str, body: &str) {
        self.send(Cmd::Show {
            id: id.into(),
            title: title.into(),
            body: body.into(),
        });
    }

    fn withdraw(&self, id: &str) {
        self.send(Cmd::Withdraw(id.into()));
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn worker(rx: &std::sync::mpsc::Receiver<Cmd>) {
    use zbus::zvariant::Value;
    let mut ids: HashMap<String, u32> = HashMap::new();
    // Connects when the first notification comes; without a session bus there are none.
    let mut conn: Option<zbus::blocking::Connection> = None;
    while let Ok(cmd) = rx.recv() {
        if conn.is_none() {
            conn = zbus::blocking::Connection::session().ok();
        }
        let Some(c) = &conn else { continue };
        match cmd {
            Cmd::Show { id, title, body } => {
                let hints = HashMap::from([
                    ("urgency", Value::from(2_u8)),
                    ("category", Value::from("call.incoming")),
                ]);
                // Never expires by itself (timeout 0): the ring stop withdraws it.
                let args = (
                    "Harmony",
                    ids.get(&id).copied().unwrap_or(0),
                    "call-start",
                    title.as_str(),
                    body.as_str(),
                    Vec::<&str>::new(),
                    hints,
                    0_i32,
                );
                if let Ok(reply) = call(c, "Notify", &args) {
                    if let Ok(n) = reply.body().deserialize::<u32>() {
                        ids.insert(id, n);
                    }
                }
            }
            Cmd::Withdraw(id) => {
                if let Some(n) = ids.remove(&id) {
                    let _ = call(c, "CloseNotification", &(n,));
                }
            }
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn call<B>(c: &zbus::blocking::Connection, method: &str, body: &B) -> zbus::Result<zbus::Message>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    c.call_method(
        Some("org.freedesktop.Notifications"),
        "/org/freedesktop/Notifications",
        Some("org.freedesktop.Notifications"),
        method,
        body,
    )
}

#[cfg(test)]
mod toast_tests {
    use super::{toast_tag, toast_xml};

    #[test]
    fn the_toast_xml_escapes_names() {
        let x = toast_xml("Ann <&> \"Bob\"", "calling 'you'");
        assert!(x.starts_with("<toast"), "{x}");
        assert!(
            x.contains("<text>Ann &lt;&amp;&gt; &quot;Bob&quot;</text>"),
            "{x}"
        );
        assert!(x.contains("<text>calling &apos;you&apos;</text>"), "{x}");
        assert!(x.contains("scenario=\"incomingCall\""), "{x}");
    }

    #[test]
    fn the_toast_tag_is_at_most_64_characters() {
        assert_eq!(toast_tag("abc"), "abc");
        assert_eq!(toast_tag(&"x".repeat(100)).chars().count(), 64);
        // The same call always gets the same tag, and different calls differ at the end.
        assert_ne!(
            toast_tag(&format!("{}a", "x".repeat(80))),
            toast_tag(&format!("{}b", "x".repeat(80)))
        );
    }
}
