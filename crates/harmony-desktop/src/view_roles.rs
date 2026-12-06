// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The widgets of the Roles tab and of the role checklist. State is in [`crate::roles`].

use crate::moderation::ModState;
use crate::state::Chat;
use crate::view::{El, muted};

pub fn tab<'a>(_chat: &'a Chat, _m: &'a ModState) -> El<'a> {
    muted("Roles").into()
}
