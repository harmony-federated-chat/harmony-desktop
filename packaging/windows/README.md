<!--
SPDX-FileCopyrightText: 2026 Harmony contributors
SPDX-License-Identifier: Apache-2.0 OR MIT
-->

# Windows packaging

## Toolchain choice: GNU (mingw-w64) for the cross build, MSVC for native builds

- **`x86_64-pc-windows-gnu`** is what `make windows` builds in the container (`containers/windows.Containerfile`,
  image `localhost/harmony-desktop-win`): Rust, mingw-w64 (POSIX threads flavour: WebRTC's AudioProcessing needs
  `std::thread`), Wine to run the tests (`make test-windows`). The result is `dist/harmony-desktop.exe`, with the
  mingw runtime (libgcc, libstdc++, winpthread) linked in statically: **no DLLs ship with it**. Opus, libvpx and
  WebRTC's AudioProcessing are static libraries inside the .exe. It needs only the Windows system DLLs (WASAPI,
  Media Foundation, Direct3D 11, WinRT: Windows 10 1903 or newer for Windows.Graphics.Capture).
- **`x86_64-pc-windows-msvc`** is what the `windows` CI job builds natively (libvpx through Visual Studio, needs
  nasm; meson and ninja for AudioProcessing). An MSVC build is the better choice for a signed release (debugging,
  Windows Defender reputation), but libraries built by MSVC and mingw cannot be mixed: pick one per build.
- `shiguredo_libvpx` supports MSVC only; `vendor/shiguredo_libvpx` is a copy with a mingw cross-build added
  (marked "HARMONY PATCH" in its `build.rs`). Drop it when upstream supports the gnu target.
- The mingw image works around three things: the `meson` wrapper (`containers/mingw/meson`) adds a cross file and
  stops the AudioProcessing library from exporting its API as a DLL; `CXXFLAGS_x86_64_pc_windows_gnu` gives the
  Rust wrapper the same `WEBRTC_WIN` macros as the library; `-lssp` for Debian's stack protector.

## Not done yet

- An installer, code signing, an icon resource and a manifest (no console window, DPI awareness).
- Toast notifications show under the AppUserModelID `Harmony.Desktop`; an unpackaged app may need a Start menu
  shortcut carrying that ID before Windows displays them. An installer should create it.
