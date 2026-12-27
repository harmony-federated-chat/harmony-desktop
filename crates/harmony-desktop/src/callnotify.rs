// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! System notifications of incoming calls and new messages. The app talks to the [`Notifier`] trait; Linux
//! implements it with the freedesktop notification service over D-Bus ([`Freedesktop`]), and
//! Windows (toast) and macOS can plug in behind the same trait. A notification is shown when a
//! ring starts and withdrawn when it stops (`call.ring_stop`, `call.end`); a message's is
//! handled in `app/msgnotify.rs`.

use std::sync::Arc;

use iced::futures::StreamExt as _;
#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
use iced::futures::channel::mpsc::{UnboundedSender, unbounded};
use iced::futures::stream::BoxStream;
#[cfg(any(windows, all(unix, not(target_os = "macos")), test))]
use std::sync::{Mutex, PoisonError};

/// Shows and withdraws a notification per call.
pub trait Notifier: Send + Sync {
    /// Shows (or replaces) the notification of call `id`.
    fn show(&self, id: &str, title: &str, body: &str);
    /// Withdraws the notification of call `id`, if it is still there.
    fn withdraw(&self, id: &str);
    /// Withdraws every notification this process shows (the app quits).
    fn withdraw_all(&self) {}
    /// Shows (or replaces) the notification of a conversation's new message; `silent`: no
    /// sound. Withdrawn with [`Notifier::withdraw`].
    fn message(&self, _id: &str, _title: &str, _body: &str, _silent: bool) {}
    /// The ids of the message notifications the user clicked.
    fn clicks(&self) -> BoxStream<'static, String> {
        iced::futures::stream::pending().boxed()
    }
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
        Arc::new(Toast::default())
    }
    #[cfg(not(any(all(unix, not(target_os = "macos")), windows)))]
    {
        Arc::new(Silent)
    }
}

#[cfg(any(windows, test))]
fn xml_escape(t: &str) -> String {
    t.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// The XML of a toast with a title line and a body line (text escaped).
#[cfg(any(windows, test))]
fn toast_xml(title: &str, body: &str) -> String {
    format!(
        "<toast scenario=\"incomingCall\"><visual><binding template=\"ToastGeneric\">\
         <text>{}</text><text>{}</text></binding></visual></toast>",
        xml_escape(title),
        xml_escape(body)
    )
}

/// The XML of a message's toast: the platform's default sound unless `silent`.
#[cfg(any(windows, test))]
fn message_toast_xml(title: &str, body: &str, silent: bool) -> String {
    let audio = if silent {
        "<audio silent=\"true\"/>"
    } else {
        ""
    };
    format!(
        "<toast><visual><binding template=\"ToastGeneric\">\
         <text>{}</text><text>{}</text></binding></visual>{audio}</toast>",
        xml_escape(title),
        xml_escape(body)
    )
}

/// The body for the freedesktop service: a server with `body-markup` reads `<` and `&` as
/// markup, so there they are escaped.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn linux_body(body: &str, markup: bool) -> String {
    if markup {
        body.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    } else {
        body.to_owned()
    }
}

/// The hints of a message notification.
#[cfg(all(unix, not(target_os = "macos")))]
fn message_hints(
    silent: bool,
    desktop_entry: &str,
) -> std::collections::HashMap<&'static str, zbus::zvariant::Value<'_>> {
    use zbus::zvariant::Value;
    let mut hints = std::collections::HashMap::from([
        ("urgency", Value::from(1_u8)),
        ("category", Value::from("im.received")),
        ("desktop-entry", Value::from(desktop_entry)),
    ]);
    if silent {
        hints.insert("suppress-sound", Value::from(true));
    } else {
        hints.insert("sound-name", Value::from("message-new-instant"));
    }
    hints
}

/// The toasts this process has put up, by group and tag.
#[cfg(any(windows, test))]
#[derive(Debug, Default)]
pub struct Mine(Mutex<std::collections::HashSet<(&'static str, String)>>);

#[cfg(any(windows, test))]
impl Mine {
    fn add(&self, group: &'static str, tag: &str) {
        let mut shown = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        shown.insert((group, tag.to_owned()));
    }

    fn forget(&self, tag: &str) {
        let mut shown = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        shown.retain(|(_, t)| t != tag);
    }

    fn take(&self) -> Vec<(&'static str, String)> {
        let mut shown = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *shown).into_iter().collect()
    }
}

/// Whether the server reads markup: asked until it answers, taken to do so until then.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn reads_markup_once(cell: &std::sync::OnceLock<bool>, ask: impl FnOnce() -> Option<bool>) -> bool {
    if let Some(&markup) = cell.get() {
        return markup;
    }
    ask().map_or(true, |markup| *cell.get_or_init(|| markup))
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
#[derive(Default)]
pub struct Toast {
    /// Where clicks on message toasts go.
    clicked: Arc<Mutex<Option<UnboundedSender<String>>>>,
    /// The message toasts on screen, kept so that their click handlers stay.
    kept: Mutex<std::collections::HashMap<String, windows::UI::Notifications::ToastNotification>>,
    /// Another instance of the app has toasts of its own under the same id.
    shown: Mine,
}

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
            self.shown.add("calls", &toast_tag(id));
            ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))?
                .Show(&toast)
        })();
        if let Err(e) = result {
            eprintln!("call notification: {e}");
        }
    }

    fn message(&self, id: &str, title: &str, body: &str, silent: bool) {
        use windows::Data::Xml::Dom::XmlDocument;
        use windows::Foundation::TypedEventHandler;
        use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
        use windows::core::{HSTRING, IInspectable};
        let result = (|| -> windows::core::Result<()> {
            let doc = XmlDocument::new()?;
            doc.LoadXml(&HSTRING::from(message_toast_xml(title, body, silent)))?;
            let toast = ToastNotification::CreateToastNotification(&doc)?;
            toast.SetTag(&HSTRING::from(toast_tag(id)))?;
            toast.SetGroup(&HSTRING::from("messages"))?;
            self.shown.add("messages", &toast_tag(id));
            // In this process only: a click after the app has ended does nothing.
            let (clicked, key) = (Arc::clone(&self.clicked), id.to_owned());
            toast.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
                move |_, _| {
                    let to = clicked.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Some(to) = to.as_ref() {
                        let _ = to.unbounded_send(key.clone());
                    }
                    Ok(())
                },
            ))?;
            ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))?
                .Show(&toast)?;
            let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
            kept.insert(id.to_owned(), toast);
            Ok(())
        })();
        if let Err(e) = result {
            eprintln!("message notification: {e}");
        }
    }

    fn clicks(&self) -> BoxStream<'static, String> {
        let (tx, rx) = unbounded();
        *self.clicked.lock().unwrap_or_else(PoisonError::into_inner) = Some(tx);
        rx.boxed()
    }

    fn withdraw(&self, id: &str) {
        use windows::UI::Notifications::ToastNotificationManager;
        use windows::core::HSTRING;
        self.kept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
        self.shown.forget(&toast_tag(id));
        // A tag is in one group only; the other removal finds nothing.
        for group in ["calls", "messages"] {
            let _ = (|| -> windows::core::Result<()> {
                ToastNotificationManager::History()?.RemoveGroupedTagWithId(
                    &HSTRING::from(toast_tag(id)),
                    &HSTRING::from(group),
                    &HSTRING::from(APP_ID),
                )
            })();
        }
    }

    fn withdraw_all(&self) {
        use windows::UI::Notifications::ToastNotificationManager;
        use windows::core::HSTRING;
        // No toast outlives the app that put it up.
        for (group, tag) in self.shown.take() {
            let _ = (|| -> windows::core::Result<()> {
                ToastNotificationManager::History()?.RemoveGroupedTagWithId(
                    &HSTRING::from(tag),
                    &HSTRING::from(group),
                    &HSTRING::from(APP_ID),
                )
            })();
        }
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
    Message {
        id: String,
        title: String,
        body: String,
        silent: bool,
    },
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
    fn message(&self, id: &str, title: &str, body: &str, silent: bool) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Seen::Message {
                id: id.into(),
                title: title.into(),
                body: body.into(),
                silent,
            });
    }
}

/// The notifications this process has on screen, and which of the shows still being created are
/// wanted. Every show has its own number; a late answer to one that a newer show or a
/// withdrawal has overtaken is closed at once, so a call that rings, stops and rings again while
/// the bus is slow ends with exactly one notification.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
#[derive(Debug, Default)]
struct Shown {
    ids: std::collections::HashMap<String, u32>,
    /// The number of the show of each call that is still wanted (none after a withdrawal).
    wanted: std::collections::HashMap<String, u64>,
    shows: u64,
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
impl Shown {
    /// A `Notify` for `id` starts: its number, and the id of the notification it replaces (0:
    /// none).
    fn begin(&mut self, id: &str) -> (u64, u32) {
        self.shows += 1;
        self.wanted.insert(id.to_owned(), self.shows);
        (self.shows, self.ids.get(id).copied().unwrap_or(0))
    }

    /// The `Notify` number `show` for `id` is answered (`None`: it failed). Returns a
    /// notification to close now: one that a newer show or a withdrawal came after.
    fn finish(&mut self, id: &str, show: u64, n: Option<u32>) -> Option<u32> {
        let n = n?;
        if self.wanted.get(id) == Some(&show) {
            self.ids.insert(id.to_owned(), n);
            None
        } else if self.ids.get(id) == Some(&n) {
            // A newer show replaced this very notification: it stays.
            None
        } else {
            Some(n)
        }
    }

    /// Whose notification `n` is.
    #[cfg(all(unix, not(target_os = "macos")))]
    fn key_of(&self, n: u32) -> Option<String> {
        let found = self.ids.iter().find(|(_, x)| **x == n);
        found.map(|(id, _)| id.clone())
    }

    /// Notification `n` is gone from the service: nothing of it is left to replace or close.
    #[cfg(all(unix, not(target_os = "macos")))]
    fn forget(&mut self, n: u32) {
        self.ids.retain(|_, x| *x != n);
    }

    /// `id` is withdrawn; returns the notification to close, if it is already there.
    fn withdraw(&mut self, id: &str) -> Option<u32> {
        self.wanted.remove(id);
        self.ids.remove(id)
    }

    /// Everything is withdrawn (the app quits).
    fn take_all(&mut self) -> Vec<u32> {
        self.wanted.clear();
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
    /// Whether the server reads markup in bodies, once it was asked.
    markup: Arc<std::sync::OnceLock<bool>>,
}

/// Sends the id of every message notification that is clicked, until the app stops listening,
/// and forgets the notifications the user dismisses.
#[cfg(all(unix, not(target_os = "macos")))]
fn listen(
    shown: &Mutex<Shown>,
    conn: &Mutex<Option<zbus::blocking::Connection>>,
    clicked: &UnboundedSender<String>,
) -> Option<()> {
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.freedesktop.Notifications")
        .ok()?
        .build();
    let c = connection(conn)?;
    for signal in zbus::blocking::MessageIterator::for_match_rule(rule, &c, None).ok()? {
        let signal = signal.ok()?;
        let header = signal.header();
        match header.member().map(zbus::names::MemberName::as_str) {
            Some("ActionInvoked") => {
                let Ok((n, action)) = signal.body().deserialize::<(u32, String)>() else {
                    continue;
                };
                let id = shown
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .key_of(n);
                if let Some(id) = id.filter(|_| action == "default") {
                    clicked.unbounded_send(id).ok()?;
                }
            }
            Some("NotificationClosed") => {
                // Reason 1 is "expired": some services keep such a one in their history, where
                // it can still be clicked and closed.
                if let Ok((n, reason)) = signal.body().deserialize::<(u32, u32)>()
                    && reason != 1
                {
                    shown
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .forget(n);
                }
            }
            _ => {}
        }
    }
    Some(())
}

/// The name of the desktop entry and icon: the Flatpak sets `HARMONY_APP_ID`, as for the window.
#[cfg(all(unix, not(target_os = "macos")))]
fn desktop_entry() -> String {
    std::env::var("HARMONY_APP_ID")
        .ok()
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| "harmony-desktop".to_owned())
}

/// Whether the server says it reads markup; if it does not answer, assume it does.
#[cfg(all(unix, not(target_os = "macos")))]
fn reads_markup(c: &zbus::blocking::Connection) -> Option<bool> {
    let reply = call(c, "GetCapabilities", &()).ok()?;
    let all = reply.body().deserialize::<Vec<String>>().ok()?;
    Some(all.iter().any(|c| c == "body-markup"))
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
        let (show, replaces) = shown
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
                .finish(&id, show, n);
            if let (Some(n), Some(c)) = (close, connection(&conn)) {
                let _ = call(&c, "CloseNotification", &(n,));
            }
        });
    }

    fn message(&self, id: &str, title: &str, body: &str, silent: bool) {
        let (shown, conn) = (Arc::clone(&self.shown), Arc::clone(&self.conn));
        let markup = Arc::clone(&self.markup);
        let (id, title, body) = (id.to_owned(), title.to_owned(), body.to_owned());
        let (show, replaces) = shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .begin(&id);
        std::thread::spawn(move || {
            let n = connection(&conn).and_then(|c| {
                let markup = reads_markup_once(&markup, || reads_markup(&c));
                let entry = desktop_entry();
                let body = linux_body(&body, markup);
                // The server's own expiry (-1).
                let args = (
                    "Harmony",
                    replaces,
                    entry.as_str(),
                    title.as_str(),
                    body.as_str(),
                    vec!["default", "Open"],
                    message_hints(silent, &entry),
                    -1_i32,
                );
                let reply = call(&c, "Notify", &args).ok()?;
                reply.body().deserialize::<u32>().ok()
            });
            let close = shown
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .finish(&id, show, n);
            if let (Some(n), Some(c)) = (close, connection(&conn)) {
                let _ = call(&c, "CloseNotification", &(n,));
            }
        });
    }

    fn clicks(&self) -> BoxStream<'static, String> {
        let (tx, rx) = unbounded();
        let (shown, conn) = (Arc::clone(&self.shown), Arc::clone(&self.conn));
        std::thread::spawn(move || listen(&shown, &conn, &tx));
        rx.boxed()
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
mod own_tests {
    use super::{Mine, reads_markup_once};

    #[test]
    fn only_what_this_process_showed_is_removed_when_it_ends() {
        let second = Mine::default();
        assert_eq!(second.take(), []);
        let mine = Mine::default();
        mine.add("calls", "c1");
        mine.add("messages", "msg:a");
        mine.add("messages", "msg:a");
        mine.add("messages", "msg:b");
        mine.forget("msg:b");
        let mut all = mine.take();
        all.sort();
        assert_eq!(
            all,
            [("calls", "c1".to_owned()), ("messages", "msg:a".to_owned())]
        );
        assert_eq!(mine.take(), []);
    }

    #[test]
    fn a_guess_about_markup_is_not_kept() {
        let cell = std::sync::OnceLock::new();
        assert!(reads_markup_once(&cell, || None));
        assert!(!reads_markup_once(&cell, || Some(false)));
        assert!(!reads_markup_once(&cell, || panic!("asked again")));
    }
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
        let (a, replaces) = s.begin("c1");
        assert_eq!(replaces, 0);
        assert_eq!(s.withdraw("c1"), None, "nothing to close yet");
        assert_eq!(s.finish("c1", a, Some(7)), Some(7), "closed at once");
        assert_eq!(s.withdraw("c1"), None);
    }

    #[test]
    fn a_shown_notification_is_closed_once_and_a_replacement_keeps_its_id() {
        let mut s = Shown::default();
        let (a, _) = s.begin("c1");
        assert_eq!(s.finish("c1", a, Some(7)), None);
        let (b, replaces) = s.begin("c1");
        assert_eq!(replaces, 7, "a re-ring replaces the notification");
        assert_eq!(s.finish("c1", b, Some(7)), None);
        assert_eq!(s.withdraw("c1"), Some(7));
        assert_eq!(s.withdraw("c1"), None);
    }

    #[test]
    fn a_failed_notify_leaves_nothing_to_close_and_take_all_empties_the_list() {
        let mut s = Shown::default();
        let (a, _) = s.begin("c1");
        assert_eq!(s.finish("c1", a, None), None);
        let (b, _) = s.begin("c2");
        s.finish("c2", b, Some(3));
        let (c, _) = s.begin("c3");
        assert_eq!(s.take_all(), vec![3]);
        assert_eq!(
            s.finish("c3", c, Some(4)),
            Some(4),
            "one still being made is closed too"
        );
    }

    /// Plays the answers in `order` (indexes into the shows) and returns what stays open.
    fn open_after(order: [usize; 2]) -> Vec<u32> {
        let mut s = Shown::default();
        let (first, _) = s.begin("c1");
        s.withdraw("c1");
        let (second, _) = s.begin("c1");
        let shows = [(first, 11), (second, 12)];
        let mut open = Vec::new();
        for i in order {
            let (show, n) = shows[i];
            open.push(n);
            if let Some(close) = s.finish("c1", show, Some(n)) {
                open.retain(|x| *x != close);
            }
        }
        open
    }

    #[test]
    fn show_withdraw_show_with_slow_answers_leaves_exactly_one_notification() {
        assert_eq!(open_after([0, 1]), vec![12]);
        assert_eq!(open_after([1, 0]), vec![12]);
    }

    #[test]
    fn two_shows_that_replace_the_same_notification_keep_it() {
        let mut s = Shown::default();
        let (a, _) = s.begin("c1");
        s.finish("c1", a, Some(7));
        let (b, _) = s.begin("c1");
        let (c, _) = s.begin("c1");
        assert_eq!(
            s.finish("c1", b, Some(7)),
            None,
            "the newer show still wants it"
        );
        assert_eq!(s.finish("c1", c, Some(7)), None);
        assert_eq!(s.withdraw("c1"), Some(7));
    }
}

#[cfg(test)]
mod message_tests {
    use super::{linux_body, message_toast_xml};

    #[test]
    fn a_body_shows_as_written_on_a_server_that_reads_markup() {
        assert_eq!(
            linux_body("<b>a</b> & b", true),
            "&lt;b&gt;a&lt;/b&gt; &amp; b"
        );
        assert_eq!(linux_body("<b>a</b> & b", false), "<b>a</b> & b");
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn the_hints_of_a_message() {
        use super::message_hints;
        use zbus::zvariant::Value;
        let h = message_hints(false, "harmony-desktop");
        assert_eq!(h["urgency"], Value::from(1_u8));
        assert_eq!(h["category"], Value::from("im.received"));
        assert_eq!(h["desktop-entry"], Value::from("harmony-desktop"));
        assert_eq!(h["sound-name"], Value::from("message-new-instant"));
        assert!(!h.contains_key("suppress-sound"));
        let quiet = message_hints(true, "harmony-desktop");
        assert_eq!(quiet["suppress-sound"], Value::from(true));
        assert!(!quiet.contains_key("sound-name"));
    }

    #[test]
    fn a_message_toast_is_an_ordinary_one() {
        let x = message_toast_xml("#a <b>", "Ann: 'hi' & bye", false);
        assert!(!x.contains("scenario"), "{x}");
        assert!(x.contains("<text>#a &lt;b&gt;</text>"), "{x}");
        assert!(x.contains("Ann: &apos;hi&apos; &amp; bye"), "{x}");
        assert!(!x.contains("<audio"), "{x}");
        assert!(message_toast_xml("a", "b", true).contains("<audio silent=\"true\"/>"));
    }
}

/// The D-Bus side against a stand-in for the notification service, over a socket pair: no bus,
/// and never the user's.
#[cfg(all(test, unix, not(target_os = "macos")))]
mod dbus_tests {
    use std::collections::HashMap;
    use std::sync::mpsc;
    use std::time::Duration;

    use iced::futures::StreamExt as _;
    use tokio::net::UnixStream;
    use zbus::blocking::Connection;
    use zbus::blocking::connection::Builder;
    use zbus::zvariant::{OwnedValue, Value};

    use super::{Freedesktop, Notifier as _};

    const PATH: &str = "/org/freedesktop/Notifications";
    const NAME: &str = "org.freedesktop.Notifications";
    const WAIT: Duration = Duration::from_secs(5);

    #[derive(Debug)]
    enum Call {
        Notify {
            replaces: u32,
            icon: String,
            summary: String,
            body: String,
            actions: Vec<String>,
            hints: HashMap<String, OwnedValue>,
            timeout: i32,
        },
        Close(u32),
    }

    struct Service {
        calls: mpsc::Sender<Call>,
        last: u32,
    }

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl Service {
        #[allow(clippy::too_many_arguments)]
        fn notify(
            &mut self,
            app_name: &str,
            replaces_id: u32,
            app_icon: String,
            summary: String,
            body: String,
            actions: Vec<String>,
            hints: HashMap<String, OwnedValue>,
            expire_timeout: i32,
        ) -> u32 {
            assert_eq!(app_name, "Harmony");
            let _ = self.calls.send(Call::Notify {
                replaces: replaces_id,
                icon: app_icon,
                summary,
                body,
                actions,
                hints,
                timeout: expire_timeout,
            });
            if replaces_id != 0 {
                return replaces_id;
            }
            self.last += 1;
            self.last
        }

        fn close_notification(&self, id: u32) {
            let _ = self.calls.send(Call::Close(id));
        }

        fn get_capabilities(&self) -> Vec<String> {
            vec!["body-markup".into(), "actions".into()]
        }
    }

    /// A notifier, the service it talks to, and the runtime that drives their sockets (zbus is
    /// built for tokio here).
    fn pair() -> (
        Freedesktop,
        Connection,
        mpsc::Receiver<Call>,
        tokio::runtime::Runtime,
    ) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let entered = runtime.enter();
        let (ours, theirs) = UnixStream::pair().unwrap();
        drop(entered);
        let (calls, seen) = mpsc::channel();
        let server = std::thread::spawn(move || {
            Builder::unix_stream(theirs)
                .server(zbus::Guid::generate())
                .unwrap()
                .p2p()
                .serve_at(PATH, Service { calls, last: 0 })
                .unwrap()
                .build()
                .unwrap()
        });
        let client = Builder::unix_stream(ours).p2p().build().unwrap();
        let notifier = Freedesktop::default();
        *notifier.conn.lock().unwrap() = Some(client);
        (notifier, server.join().unwrap(), seen, runtime)
    }

    fn next(seen: &mpsc::Receiver<Call>) -> Call {
        seen.recv_timeout(WAIT).expect("no call arrived")
    }

    /// The id of the notification the next `Notify` replaces.
    fn replaces(seen: &mpsc::Receiver<Call>) -> u32 {
        match next(seen) {
            Call::Notify { replaces, .. } => replaces,
            other @ Call::Close(_) => panic!("{other:?}"),
        }
    }

    /// Waits until the answer to a `Notify` has been taken in.
    fn answered(n: &Freedesktop, id: &str) {
        let end = std::time::Instant::now() + WAIT;
        while !n.shown.lock().unwrap().ids.contains_key(id) {
            assert!(std::time::Instant::now() < end, "no answer for {id}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_message_arrives_replaces_and_is_closed() {
        let (n, _server, seen, _runtime) = pair();
        n.message("msg:a", "Ann", "a <b> & c", false);
        match next(&seen) {
            Call::Notify {
                replaces,
                icon,
                summary,
                body,
                actions,
                hints,
                timeout,
            } => {
                assert_eq!((replaces, timeout), (0, -1));
                assert_eq!(icon, "harmony-desktop");
                assert_eq!(summary, "Ann");
                assert_eq!(body, "a &lt;b&gt; &amp; c");
                assert_eq!(actions, ["default", "Open"]);
                let hint = |k: &str| Value::from(hints[k].clone());
                assert_eq!(hint("urgency"), Value::from(1_u8));
                assert_eq!(hint("category"), Value::from("im.received"));
                assert_eq!(hint("desktop-entry"), Value::from("harmony-desktop"));
                assert_eq!(hint("sound-name"), Value::from("message-new-instant"));
            }
            other @ Call::Close(_) => panic!("{other:?}"),
        }
        answered(&n, "msg:a");
        n.message("msg:a", "Ann", "two", true);
        assert_eq!(replaces(&seen), 1);
        answered(&n, "msg:a");
        n.withdraw("msg:a");
        assert!(matches!(next(&seen), Call::Close(1)));
    }

    #[test]
    fn a_click_is_told_and_a_dismissed_notification_is_forgotten() {
        let (n, server, seen, _runtime) = pair();
        let mut clicks = n.clicks();
        for id in ["msg:a", "msg:b"] {
            n.message(id, "t", "b", false);
            next(&seen);
            answered(&n, id);
        }
        let (tx, clicked) = mpsc::channel();
        std::thread::spawn(move || {
            while let Some(id) = iced::futures::executor::block_on(clicks.next()) {
                let _ = tx.send(id);
            }
        });
        let emit = |name: &str, args: &(u32, &str)| {
            server
                .emit_signal(None::<()>, PATH, NAME, name, args)
                .unwrap();
        };
        // The listener may not be there yet: until it answers.
        let end = std::time::Instant::now() + WAIT;
        let first = loop {
            emit("ActionInvoked", &(1, "default"));
            if let Ok(id) = clicked.recv_timeout(Duration::from_millis(50)) {
                break id;
            }
            assert!(std::time::Instant::now() < end, "no click");
        };
        assert_eq!(first, "msg:a");
        while clicked.recv_timeout(Duration::from_millis(100)).is_ok() {}
        server
            .emit_signal(
                None::<()>,
                PATH,
                NAME,
                "NotificationClosed",
                &(1_u32, 2_u32),
            )
            .unwrap();
        // Signals are taken in order: after this click the closing has been too.
        emit("ActionInvoked", &(2, "default"));
        assert_eq!(clicked.recv_timeout(WAIT).unwrap(), "msg:b");
        n.message("msg:a", "t", "again", false);
        assert_eq!(replaces(&seen), 0, "the dismissed one is not replaced");
    }
}
