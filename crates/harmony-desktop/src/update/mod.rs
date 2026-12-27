// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The app updates itself from `/download` of the user's own server: [`manifest`] says what is
//! believed, [`fetch`] gets it, [`install`] puts it in place. The buttons are in `app/update.rs`.

pub mod fetch;
pub mod install;
pub mod manifest;
