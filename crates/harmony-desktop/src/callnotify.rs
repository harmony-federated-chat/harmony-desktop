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
        // Both groups whole: no toast outlives the app.
        for group in ["calls", "messages"] {
            let _ = (|| -> windows::core::Result<()> {
                ToastNotificationManager::History()?
                    .RemoveGroupWithId(&HSTRING::from(group), &HSTRING::from(APP_ID))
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

/// Sends the id of every message notification that is clicked, until the app stops listening.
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
        .member("ActionInvoked")
        .ok()?
        .build();
    let c = connection(conn)?;
    for signal in zbus::blocking::MessageIterator::for_match_rule(rule, &c, None).ok()? {
        let Ok((n, action)) = signal.ok()?.body().deserialize::<(u32, String)>() else {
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
                let markup = *markup.get_or_init(|| reads_markup(&c).unwrap_or(true));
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
