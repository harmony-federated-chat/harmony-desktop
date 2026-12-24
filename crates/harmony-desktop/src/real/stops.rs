// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! "Cancel" for the confirmations the app waits for: each one has its own stop.

use std::sync::{Mutex, PoisonError};

use tokio::sync::watch;

use crate::backend::Page;

#[derive(Default)]
pub struct Stops(Mutex<Vec<(Page, watch::Sender<bool>)>>);

impl Stops {
    /// The stop of one new confirmation, asked for on `page`.
    pub fn add(&self, page: Page) -> watch::Receiver<bool> {
        let mut stops = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        // Those nobody waits for any more.
        stops.retain(|(_, tx)| tx.receiver_count() > 0);
        let (tx, rx) = watch::channel(false);
        stops.push((page, tx));
        rx
    }

    /// Ends the waits of the confirmations asked for on `page` (None: all of them).
    pub fn stop(&self, page: Option<Page>) {
        let stops = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        for (_, tx) in stops.iter().filter(|s| page.is_none_or(|p| p == s.0)) {
            tx.send_replace(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_ends_only_the_confirmations_of_its_page() {
        let stops = Stops::default();
        let export = stops.add(Page::Account);
        let admin = stops.add(Page::Admin);
        stops.stop(Some(Page::Admin));
        assert!(*admin.borrow() && !*export.borrow());
        // A new confirmation does not bring a cancelled one back.
        let next = stops.add(Page::Admin);
        assert!(*admin.borrow() && !*next.borrow());
        stops.stop(None);
        assert!(*export.borrow() && *next.borrow());
    }
}
