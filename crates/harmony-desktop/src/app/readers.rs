// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The messages of "Who can read this channel".

use iced::Task;

use super::{App, Msg, Res};
use crate::backend::{ChannelId, UserId};

#[derive(Debug, Clone)]
pub enum ReadersMsg {
    /// The lock of a channel was pressed; `true` in the call view.
    Toggle(ChannelId, bool),
    Loaded(u64, Res<Option<Vec<UserId>>>),
    Close,
}

impl App {
    pub(super) fn update_readers(&mut self, msg: ReadersMsg) -> Task<Msg> {
        match msg {
            ReadersMsg::Toggle(channel, voice) => {
                let same = self
                    .readers
                    .open
                    .as_ref()
                    .is_some_and(|o| o.channel == channel);
                let Some(chat) = self.chat.as_ref().filter(|_| !same) else {
                    self.readers.close();
                    return Task::none();
                };
                let nav = chat.nav.clone();
                let at = crate::pointer::position();
                let n = self.readers.show(channel.clone(), nav, voice, at);
                self.ask_readers(n, channel)
            }
            ReadersMsg::Loaded(n, people) => {
                self.readers.loaded(n, people.ok().flatten());
                Task::none()
            }
            ReadersMsg::Close => {
                self.readers.close();
                Task::none()
            }
        }
    }

    /// Asks again while the list is open: it may have changed.
    pub(super) fn refresh_readers(&mut self) -> Task<Msg> {
        match self.readers.again() {
            Some((n, channel)) => self.ask_readers(n, channel),
            None => Task::none(),
        }
    }

    fn ask_readers(&self, n: u64, channel: ChannelId) -> Task<Msg> {
        self.call(
            move |b| Box::pin(async move { b.channel_readers(channel).await }),
            move |r| Msg::Readers(ReadersMsg::Loaded(n, r)),
        )
    }

    /// Closes the list when the header it belongs to is gone.
    pub(super) fn sync_readers(&mut self) {
        let gone = self.readers.open.as_ref().is_some_and(|o| {
            let voice = self.voice.view && self.voice.snap.channel.is_some();
            self.chat.as_ref().is_none_or(|c| c.nav != o.nav) || o.voice != voice
        });
        if gone {
            self.readers.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::backend::{Backend, Event, LoginStatus};
    use crate::mock::MockBackend;
    use crate::readers::People;

    async fn signed_in() -> (App, ChannelId) {
        let backend = Arc::new(MockBackend::new());
        let (mut app, _) = App::boot(
            backend.clone(),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let user = backend.start_login(None).await.unwrap();
        let _ = app.update(Msg::LoginChecked(Ok(LoginStatus::SignedIn(user))));
        let list = backend.list_communities().await.unwrap();
        let g = list[0].id.clone();
        let detail = backend.community_detail(g.clone()).await.unwrap();
        let ch = detail.categories[0].channels[0].id.clone();
        app.chat.as_mut().unwrap().set_communities(list);
        app.chat.as_mut().unwrap().set_detail(detail);
        let _ = app.update(Msg::SelectChannel(g, ch.clone()));
        (app, ch)
    }

    fn people(app: &App) -> People {
        app.readers.open.as_ref().unwrap().people.clone()
    }

    fn r(m: ReadersMsg) -> Msg {
        Msg::Readers(m)
    }

    #[tokio::test]
    async fn the_lock_opens_the_list_and_escape_a_click_or_leaving_closes_it() {
        let (mut app, ch) = signed_in().await;
        let toggle = || r(ReadersMsg::Toggle(ch.clone(), false));
        let _ = app.update(toggle());
        assert!(app.readers.open.is_some());
        let one = vec![UserId::new("a")];
        let _ = app.update(r(ReadersMsg::Loaded(1, Ok(Some(one.clone())))));
        assert_eq!(people(&app), People::Known(one));
        // It may have changed: asked again, and a failure is "not known".
        let _ = app.update(Msg::Event(Event::ReadersChanged));
        let _ = app.update(r(ReadersMsg::Loaded(
            2,
            Err(crate::backend::BackendError("gone".into())),
        )));
        assert_eq!(people(&app), People::Unknown);
        let _ = app.update(Msg::Escape);
        assert!(app.readers.open.is_none());

        let _ = app.update(toggle());
        let _ = app.update(toggle());
        assert!(app.readers.open.is_none());
        let _ = app.update(toggle());
        let _ = app.update(r(ReadersMsg::Close));
        assert!(app.readers.open.is_none());
        let _ = app.update(toggle());
        let _ = app.update(Msg::GoHome);
        assert!(app.readers.open.is_none());
    }
}
