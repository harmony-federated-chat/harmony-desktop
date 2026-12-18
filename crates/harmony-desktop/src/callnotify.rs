// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! System notifications of incoming calls. The app talks to the [`Notifier`] trait; Linux
//! implements it with the freedesktop notification service over D-Bus ([`Freedesktop`]), and
//! Windows (toast) and macOS can plug in behind the same trait. A notification is shown when a
//! ring starts and withdrawn when it stops (`call.ring_stop`, `call.end`).

use std::sync::Arc;
#[cfg(any(all(unix, not(target_os = "macos")), test))]
use std::sync::{Mutex, PoisonError};

/// Shows and withdraws a notification per call.
pub trait Notifier: Send + Sync {
    /// Shows (or replaces) the notification of call `id`.
    fn show(&self, id: &str, title: &str, body: &str);
    /// Withdraws the notification of call `id`, if it is still there.
    fn withdraw(&self, id: &str);
    /// Withdraws every notification this process shows (the app quits).
    fn withdraw_all(&self) {}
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

    fn withdraw_all(&self) {
        use windows::UI::Notifications::ToastNotificationManager;
        use windows::core::HSTRING;
        // The whole "calls" group: a ringing call's toast does not outlive the app.
        let _ = (|| -> windows::core::Result<()> {
            ToastNotificationManager::History()?
                .RemoveGroupWithId(&HSTRING::from("calls"), &HSTRING::from(APP_ID))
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

/// The notifications this process has on screen, and the ones still being created. A withdrawal
/// that comes while its `Notify` is still waiting for the bus is remembered, so the late answer
/// closes the notification at once.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
#[derive(Debug, Default)]
struct Shown {
    ids: std::collections::HashMap<String, u32>,
    pending: std::collections::HashSet<String>,
    cancelled: std::collections::HashSet<String>,
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
impl Shown {
    /// A `Notify` for `id` starts; returns the id of the notification it replaces (0: none).
    fn begin(&mut self, id: &str) -> u32 {
        self.pending.insert(id.to_owned());
        self.cancelled.remove(id);
        self.ids.get(id).copied().unwrap_or(0)
    }

    /// The `Notify` for `id` is answered (`None`: it failed). Returns a notification to close
    /// now: the one withdrawn while it was being created.
    fn finish(&mut self, id: &str, n: Option<u32>) -> Option<u32> {
        self.pending.remove(id);
        let n = n?;
        if self.cancelled.remove(id) {
            Some(n)
        } else {
            self.ids.insert(id.to_owned(), n);
            None
        }
    }

    /// `id` is withdrawn; returns the notification to close, if it is already there.
    fn withdraw(&mut self, id: &str) -> Option<u32> {
        if self.pending.contains(id) {
            self.cancelled.insert(id.to_owned());
        }
        self.ids.remove(id)
    }

    /// Everything is withdrawn (the app quits).
    fn take_all(&mut self) -> Vec<u32> {
        self.cancelled.extend(self.pending.iter().cloned());
        self.ids.drain().map(|(_, n)| n).collect()
    }
}

/// The freedesktop notification service (`org.freedesktop.Notifications`): `Notify` returns an
/// id, `CloseNotification` takes it back. Every D-Bus call runs on its own thread, so the UI
/// never waits for the bus, a slow `Notify` (no daemon: the bus waits for activation) never holds
/// a withdrawal up, and a missing service is ignored. [`Shown`] keeps the order right.
#[cfg(all(unix, not(target_os = "macos")))]
#[derive(Default)]
pub struct Freedesktop {
    shown: Arc<Mutex<Shown>>,
    conn: Arc<Mutex<Option<zbus::blocking::Connection>>>,
}

/// The session bus, connected on first use; `None` without one.
#[cfg(all(unix, not(target_os = "macos")))]
fn connection(
    slot: &Mutex<Option<zbus::blocking::Connection>>,
) -> Option<zbus::blocking::Connection> {
    let mut c = slot.lock().unwrap_or_else(PoisonError::into_inner);
    if c.is_none() {
        *c = zbus::blocking::Connection::session().ok();
    }
    c.clone()
}

#[cfg(all(unix, not(target_os = "macos")))]
impl Notifier for Freedesktop {
    fn show(&self, id: &str, title: &str, body: &str) {
        use zbus::zvariant::Value;
        let (shown, conn) = (Arc::clone(&self.shown), Arc::clone(&self.conn));
        let (id, title, body) = (id.to_owned(), title.to_owned(), body.to_owned());
        let replaces = shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .begin(&id);
        std::thread::spawn(move || {
            let n = connection(&conn).and_then(|c| {
                let hints = std::collections::HashMap::from([
                    ("urgency", Value::from(2_u8)),
                    ("category", Value::from("call.incoming")),
                ]);
                // Never expires by itself (timeout 0): the ring stop withdraws it.
                let args = (
                    "Harmony",
                    replaces,
                    "call-start",
                    title.as_str(),
                    body.as_str(),
                    Vec::<&str>::new(),
                    hints,
                    0_i32,
                );
                let reply = call(&c, "Notify", &args).ok()?;
                reply.body().deserialize::<u32>().ok()
            });
            let close = shown
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .finish(&id, n);
            if let (Some(n), Some(c)) = (close, connection(&conn)) {
                let _ = call(&c, "CloseNotification", &(n,));
            }
        });
    }

    fn withdraw(&self, id: &str) {
        let n = self
            .shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .withdraw(id);
        if let Some(n) = n {
            let conn = Arc::clone(&self.conn);
            std::thread::spawn(move || {
                if let Some(c) = connection(&conn) {
                    let _ = call(&c, "CloseNotification", &(n,));
                }
            });
        }
    }

    fn withdraw_all(&self) {
        let all = self
            .shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take_all();
        let (tx, rx) = std::sync::mpsc::channel();
        for n in &all {
            let (conn, n, tx) = (Arc::clone(&self.conn), *n, tx.clone());
            std::thread::spawn(move || {
                if let Some(c) = connection(&conn) {
                    let _ = call(&c, "CloseNotification", &(n,));
                }
                let _ = tx.send(());
            });
        }
        // The process is about to end: wait a moment for the bus, not longer.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(1);
        for _ in &all {
            let left = end.saturating_duration_since(std::time::Instant::now());
            if rx.recv_timeout(left).is_err() {
                break;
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

#[cfg(test)]
mod shown_tests {
    use super::Shown;

    #[test]
    fn a_withdrawal_while_the_notify_is_waiting_closes_it_when_it_is_answered() {
        let mut s = Shown::default();
        assert_eq!(s.begin("c1"), 0);
        assert_eq!(s.withdraw("c1"), None, "nothing to close yet");
        assert_eq!(s.finish("c1", Some(7)), Some(7), "closed at once");
        assert_eq!(s.withdraw("c1"), None);
    }

    #[test]
    fn a_shown_notification_is_closed_once_and_a_replacement_keeps_its_id() {
        let mut s = Shown::default();
        s.begin("c1");
        assert_eq!(s.finish("c1", Some(7)), None);
        assert_eq!(s.begin("c1"), 7, "a re-ring replaces the notification");
        assert_eq!(s.finish("c1", Some(7)), None);
        assert_eq!(s.withdraw("c1"), Some(7));
        assert_eq!(s.withdraw("c1"), None);
    }

    #[test]
    fn a_failed_notify_leaves_nothing_to_close_and_take_all_empties_the_list() {
        let mut s = Shown::default();
        s.begin("c1");
        assert_eq!(s.finish("c1", None), None);
        s.begin("c2");
        s.finish("c2", Some(3));
        s.begin("c3");
        assert_eq!(s.take_all(), vec![3]);
        assert_eq!(
            s.finish("c3", Some(4)),
            Some(4),
            "one still being made is closed too"
        );
    }
}
