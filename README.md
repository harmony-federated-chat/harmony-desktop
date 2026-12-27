<!--
SPDX-FileCopyrightText: 2026 Harmony contributors
SPDX-License-Identifier: Apache-2.0 OR MIT
-->

# harmony-desktop

The Harmony desktop chat client (Rust, [iced](https://iced.rs)), for Linux and Windows (voice, camera and screen share included: see `packaging/windows/README.md`); the code is kept portable to macOS. Harmony is end-to-end encrypted, federated community chat.
Part of the [harmony-federated-chat](https://github.com/harmony-federated-chat) organisation.

## Layout and dependencies

The app is one crate, `crates/harmony-desktop`. It depends on the libraries and (for tests) the server of the
[harmony](https://github.com/harmony-federated-chat/harmony) repository, pinned by commit in the root `Cargo.toml`
(`[workspace.dependencies]`, `rev = ...`). To move to a newer harmony, change the `rev` and run `cargo update`.

Local builds use a sibling checkout instead, so `cargo test` works offline:

```sh
git clone git@github.com:harmony-federated-chat/harmony.git      # next to this repository
git clone git@github.com:harmony-federated-chat/harmony-desktop.git
cd harmony-desktop
make dev-image          # the dev container (Rust, mingw, reuse, the iced system libraries)
make lint               # fmt, clippy -D warnings, reuse lint
make test               # cargo test
make desktop            # release build into dist/
```

The Makefile mounts `../harmony` (override with `CORE_DIR=`) at `/harmony` in the container and mounts
`containers/cargo-local.toml` as the container's cargo config; it patches the git dependencies to that checkout.
`Cargo.lock` therefore records path sources for the harmony crates when built this way; outside the container
(for example in CI) cargo fetches the pinned commit over ssh. The cargo target cache is one volume for all checkouts, which the core's
`scripts/cargo-cache.sh` keeps under `CACHE_MAX_GB` (30).

`make test-db-only T="-p harmony-desktop real::tests::roles"` runs the backend tests against a throwaway PostgreSQL.

`make desktop-smoke` and `make desktop-fed-smoke` (`scripts/`) are end-to-end runs: they bring up the compose stack
(or the two federated stacks of `scripts/fed.sh`) from the sibling harmony checkout (`CORE_DIR`, default `../harmony`),
build its server image with the web client from `WEB_DIR` (default `../harmony-web`), and let the app chat through it.
The screen sharing run (`FED_SMOKE_MIXED_WEB=screen make desktop-fed-smoke`) is short by default; before a release
add `FED_SMOKE_MIXED_FULL=1` for the full length.

## Install (beta packages)

`make flatpak` and `make appimage` build the packages in containers into `dist/` (CI builds both on `v*` tags and attaches them to the GitHub release).

Release builds (`make desktop appimage windows`, in one call so that they share `BUILD_TIME`) update themselves from the user's server. `make sign-update VERSION=... FILES="dist/..."` writes the signed `update.json` and `update.json.sig` that go beside the files in the server's downloads folder. `make update-key` makes the private key; its public half goes into `PUBLIC_KEYS` in `crates/harmony-desktop/src/update/manifest.rs` (while that is empty, no build asks, and signing with another key is refused). `FILES` must lie in `dist/`. The AppImage and the Windows program replace themselves; the plain Linux program is not offered by the server and only shows "Download page", as does a Flatpak or a program installed under `/usr`, `/opt` or `/nix`.

- Flatpak (app ID `org.harmony.Harmony`, freedesktop runtime 25.08; needs the Flathub remote for the runtime):
  `flatpak install --user harmony-desktop.flatpak`, then `flatpak run org.harmony.Harmony`. It may use the network, Wayland/X11, the GPU, the Secret Service (`org.freedesktop.secrets`) and notifications over D-Bus, and audio (PulseAudio socket, for voice); file choosers, the camera and screen sharing go through the portals.
- AppImage (built on Debian bookworm, glibc 2.36 or newer needed): `chmod +x harmony-desktop-x86_64.AppImage && ./harmony-desktop-x86_64.AppImage`. It needs the usual desktop libraries of the host (fontconfig, freetype, Wayland or X11, GL or Vulkan drivers) a Secret Service (KWallet, GNOME Keyring) for the profile key, and for voice and video ALSA (`libasound.so.2`, served by PipeWire or PulseAudio), PipeWire (`libpipewire-0.3.so.0`), `libstdc++` and xdg-desktop-portal with a backend that has the Camera and ScreenCast portals (KDE, GNOME). libvpx, libopus and WebRTC's audio processing are built into the binary.

## Design assets

The app has its own committed copies of what it needs from
[harmony-design](https://github.com/harmony-federated-chat/harmony-design): `crates/harmony-desktop/assets/design/tokens.json`,
`assets/brand/*.svg`, `assets/fonts/` and `assets/icons/`. The Rust colour tokens (`src/tokens_gen.rs`) are generated:
in harmony-design run `python3 scripts/gen-desktop-tokens.py --desktop ../harmony-desktop` (also copies tokens.json),
then `cargo fmt --all` here. A test fails if `tokens_gen.rs` and `tokens.json` disagree. Fonts and icons are
rebuilt with `scripts/build-fonts.py` and `scripts/build-app-icon.py` there; see its README.

## Feature parity with the web client

The desktop client (`harmony-desktop`) and the web client (`harmony-web`) have the same features. Until the web client catches up (task F2), the desktop client is the reference it ports from. After that, a feature added, changed or removed in one client goes into the other in the same change. The only exceptions are features the other platform can't support, and those are listed with the reason in the parity checklist.

## Other repositories

[harmony](https://github.com/harmony-federated-chat/harmony) (libraries, server),
[harmony-spec](https://github.com/harmony-federated-chat/harmony-spec),
[harmony-web](https://github.com/harmony-federated-chat/harmony-web),
[harmony-deploy](https://github.com/harmony-federated-chat/harmony-deploy),
[harmony-design](https://github.com/harmony-federated-chat/harmony-design).

Licence: Apache-2.0 OR MIT; bundled fonts have their own licences (see `REUSE.toml`).
