# SPDX-FileCopyrightText: 2026 Harmony contributors
# SPDX-License-Identifier: Apache-2.0 OR MIT

# Cross-builds the desktop and the media engine for x86_64-pc-windows-gnu (mingw) and runs the
# result under Wine. On top of the dev image (Rust, cmake, meson, nasm, clang): the POSIX-threads
# flavour of mingw-w64 (WebRTC's AudioProcessing needs std::thread and std::mutex, which the
# default win32-threads flavour lacks) and Wine, to run test binaries.
ARG BASE=localhost/harmony-desktop-dev
FROM ${BASE}
RUN dpkg --add-architecture i386 \
    && apt-get update \
    && apt-get install -y --no-install-recommends g++-mingw-w64-x86-64-posix gcc-mingw-w64-x86-64-posix \
        wine wine64 xvfb xauth \
    && update-alternatives --set x86_64-w64-mingw32-gcc /usr/bin/x86_64-w64-mingw32-gcc-posix \
    && update-alternatives --set x86_64-w64-mingw32-g++ /usr/bin/x86_64-w64-mingw32-g++-posix \
    && rm -rf /var/lib/apt/lists/*
# Only the static mingw runtime: a crate that asks for "stdc++" as a DLL overrides `-static`, and
# the program would then need DLLs that no Windows has. Without the import libraries (and the DLLs,
# which would hide it under Wine) the linker takes the static ones.
RUN cd /usr/lib/gcc/x86_64-w64-mingw32/12-posix && rm libstdc++.dll.a libssp.dll.a libstdc++-6.dll libssp-0.dll \
    && cd /usr/x86_64-w64-mingw32/lib && rm libpthread.dll.a libwinpthread.dll.a libwinpthread-1.dll
COPY mingw /opt/mingw
RUN ln -sf /opt/mingw/meson /usr/local/bin/meson
# CXXFLAGS: the flags the webrtc-audio-processing meson build gives its own objects for Windows;
# the sys crate's wrapper (built by the cc crate) must see the same macros or the C++ ABIs differ
# (rtc::ArrayView's size type). -lssp: Debian's mingw gcc enables stack protection and fortify.
ENV WINEDEBUG=-all \
    WINEPREFIX=/opt/wine \
    BINDGEN_EXTRA_CLANG_ARGS_x86_64_pc_windows_gnu="--target=x86_64-w64-mingw32 -isystem /usr/lib/gcc/x86_64-w64-mingw32/12-posix/include/c++ -isystem /usr/lib/gcc/x86_64-w64-mingw32/12-posix/include/c++/x86_64-w64-mingw32 -isystem /usr/lib/gcc/x86_64-w64-mingw32/12-posix/include/c++/backward -isystem /usr/x86_64-w64-mingw32/include" \
    CXXFLAGS_x86_64_pc_windows_gnu="-DWEBRTC_WIN -D_WIN32 -D__STDC_FORMAT_MACROS=1 -DNOMINMAX -D_USE_MATH_DEFINES -DWEBRTC_ARCH_X86_FAMILY" \
    CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS="-C link-arg=-lssp -C link-arg=-ladvapi32 -C link-arg=-lmsvcrt" \
    CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc \
    CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine
# regsvr32: the prefix made at build time lacks the audio device enumerator class.
RUN xvfb-run -a wineboot --init >/dev/null 2>&1 || true \
    && wine regsvr32 mmdevapi.dll >/dev/null 2>&1 \
    && x86_64-w64-mingw32-gcc -shared -o /opt/wine/drive_c/windows/system32/bcryptprimitives.dll \
        /opt/mingw/bcryptprimitives.c -ladvapi32 -Wl,--kill-at
