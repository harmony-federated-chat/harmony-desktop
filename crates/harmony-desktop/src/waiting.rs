// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! A message that waits for its keys shows a quiet word at first: the keys are mostly a moment
//! away. When it was first shown is kept here, so that scrolling does not start it again.

use std::cell::RefCell;
use std::collections::HashMap;

use crate::backend::{MessageId, Millis};

/// How long the word stands before the message says what it waits for.
pub const QUIET_MS: Millis = 5000;

/// When each waiting message was first shown. Filled while drawing, hence the cell.
#[derive(Default)]
pub struct Waiting(RefCell<HashMap<MessageId, Millis>>);

impl Waiting {
    /// Whether the word still stands. The first question about a message starts its time.
    pub fn quiet(&self, id: &MessageId, now: Millis) -> bool {
        let mut since = self.0.borrow_mut();
        let from = *since.entry(id.clone()).or_insert(now);
        now - from < QUIET_MS
    }

    pub fn readable(&self, id: &MessageId) {
        self.0.borrow_mut().remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_waiting_message_is_quiet_for_a_while_from_when_it_was_first_shown() {
        let w = Waiting::default();
        let id = MessageId::new("m1");
        assert!(w.quiet(&id, 1000));
        assert!(w.quiet(&id, 1000 + QUIET_MS - 1));
        assert!(!w.quiet(&id, 1000 + QUIET_MS));
        assert!(!w.quiet(&id, 100_000));
    }

    #[test]
    fn a_message_that_was_readable_starts_anew() {
        let w = Waiting::default();
        let id = MessageId::new("m1");
        assert!(w.quiet(&id, 0));
        w.readable(&id);
        assert!(w.quiet(&id, 100_000));
    }
}
