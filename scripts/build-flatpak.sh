#!/bin/sh
# SPDX-FileCopyrightText: 2026 Harmony contributors
# SPDX-License-Identifier: Apache-2.0 OR MIT

# Runs inside containers/flatpak.Containerfile with the repository mounted at /src.
set -eu
RT=25.08
flatpak install --system -y --noninteractive flathub \
    org.freedesktop.Platform//$RT org.freedesktop.Sdk//$RT
cd /src/packaging/flatpak
flatpak-builder --force-clean --disable-rofiles-fuse --disable-cache \
    --repo=/cache/repo --state-dir=/cache/state /cache/build org.harmony.Harmony.yml
mkdir -p /src/dist
flatpak build-bundle --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo \
    /cache/repo /src/dist/harmony-desktop.flatpak org.harmony.Harmony
