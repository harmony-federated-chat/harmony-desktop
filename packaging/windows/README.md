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

## The .exe as a Windows program

- A release build is a GUI program: no console window (debug builds keep theirs). Started from a terminal it
  prints there, and output sent to a pipe or a file arrives there. A terminal does not wait for a GUI program,
  so the text comes after the next prompt, and a script that wants the exit code of `--enrol` must wait for it
  (`start /wait harmony-desktop.exe --enrol` in cmd, `Start-Process -Wait -PassThru` in PowerShell).
  Started without a terminal, `--help`, a wrong option or a failure to open the window show a message box.
- **Logs:** warnings are printed only, so they are lost without a terminal; `harmony-desktop.exe 2> log.txt`
  keeps them. A panic is noted in `%APPDATA%\harmony-desktop\crash.log` (time, version, thread and place in the
  code, never the message; it starts over at 64 KiB).
- `crates/harmony-desktop/build.rs` embeds the icon (`windows/harmony.ico`, made from the app icon by
  `windows/make-icon.sh`), the version details (the workspace version) and `windows/app.manifest` (no
  administrator rights, Windows 10/11, per-monitor DPI awareness v2 as winit also asks for, UTF-8 code page).
  `make windows` checks all of it in the built file with `scripts/check-windows-exe.py`.

## Not done yet

- An installer.
- Code signing: `.github/workflows/windows.yml` builds the .exe on GitHub and sends it to SignPath once that is set up
  (see `CODE_SIGNING.md`). The signature changes the file, so `make sign-update` must run on the signed one.
- Toast notifications show under the AppUserModelID `Harmony.Desktop`; an unpackaged app may need a Start menu
  shortcut carrying that ID before Windows displays them. An installer should create it.
