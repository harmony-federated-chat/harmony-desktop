# SPDX-FileCopyrightText: 2026 Harmony contributors
# SPDX-License-Identifier: Apache-2.0 OR MIT

# Development and CI toolchain: Rust, the WASM and Windows (mingw, for the portability check)
# targets, Node and reuse, plus the system libraries the iced desktop client
# (crates/harmony-desktop) builds against. The media engine (crates/harmony-media) builds Opus
# (cmake), libvpx (git, nasm, bindgen: clang, llvm-tools for its symbol check), webrtc-audio-processing (meson from pip: bookworm's
# 1.0 cannot --reconfigure a new build dir; ninja; abseil is fetched by meson) from source and links ALSA (cpal) and PipeWire.
FROM docker.io/library/node:26-bookworm-slim AS node

FROM docker.io/library/rust:1.100.1-bookworm
COPY --from=node /usr/local/bin/node /usr/local/bin/node
COPY --from=node /usr/local/lib/node_modules /usr/local/lib/node_modules
RUN ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
    && ln -s ../lib/node_modules/npm/bin/npx-cli.js /usr/local/bin/npx \
    && rustup component add rustfmt clippy llvm-tools \
    && rustup target add wasm32-unknown-unknown x86_64-pc-windows-gnu \
    && apt-get update \
    && apt-get install -y --no-install-recommends python3-venv pkg-config \
        gcc-mingw-w64-x86-64 \
        libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-dev libxcursor-dev \
        libxrandr-dev libxi-dev libxcb1-dev libxcb-xfixes0-dev libxcb-shape0-dev \
        libxcb-render0-dev libfontconfig1-dev libfreetype-dev libegl1-mesa-dev \
        libvulkan-dev libgl1-mesa-dev \
        cmake ninja-build nasm clang libclang-dev git \
        libasound2-dev libpipewire-0.3-dev libspa-0.2-dev libdbus-1-dev \
    && python3 -m venv /opt/reuse \
    && /opt/reuse/bin/pip install --no-cache-dir reuse==6.3.0 \
    && ln -s /opt/reuse/bin/reuse /usr/local/bin/reuse \
    && /opt/reuse/bin/pip install --no-cache-dir meson==1.6.1 \
    && ln -s /opt/reuse/bin/meson /usr/local/bin/meson \
    && rm -rf /var/lib/apt/lists/*
# Headless screenshots (`make screenshot`): a virtual X display (Xvfb) and Mesa's software
# renderers (llvmpipe for GL, lavapipe for Vulkan), so the iced window renders without a GPU.
RUN apt-get update \
    && apt-get install -y --no-install-recommends xvfb xauth libgl1-mesa-dri mesa-vulkan-drivers \
        libvulkan1 libegl1 \
    && apt-get clean
WORKDIR /src
