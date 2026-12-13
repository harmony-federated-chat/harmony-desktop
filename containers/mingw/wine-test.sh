#!/bin/sh
# SPDX-FileCopyrightText: 2026 Harmony contributors
# SPDX-License-Identifier: Apache-2.0 OR MIT

# Runs `cargo test` for x86_64-pc-windows-gnu under Wine. Arguments are passed to cargo test.
# The container has no sound server, so Wine finds no audio devices and the device tests of
# tests/windows_contract.rs say "skipped" (a PulseAudio null sink was tried: Wine 8's pulse driver
# broke the device enumerator class and the ALSA pulse plugin was refused access).
set -eu
# The prefix of the image lacks the audio enumerator class: register it.
wine regsvr32 mmdevapi.dll >/dev/null 2>&1 || true
exec cargo test --target x86_64-pc-windows-gnu "$@"
