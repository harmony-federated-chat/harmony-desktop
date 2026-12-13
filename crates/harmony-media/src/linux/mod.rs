// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Linux: the
//! camera and screen through xdg-desktop-portal and PipeWire ([`portal`]). Audio devices are
//! [`crate::cpal_audio::CpalAudio`] (ALSA, which PipeWire serves).

pub mod portal;
pub mod system_audio;
