# SPDX-FileCopyrightText: 2026 Harmony contributors
# SPDX-License-Identifier: Apache-2.0 OR MIT

# Builds the .flatpak bundle from dist/harmony-desktop (`make flatpak`). Run it with
# --privileged: flatpak-builder needs bubblewrap. The runtime is fetched into a volume.
FROM registry.fedoraproject.org/fedora:43
RUN dnf install -y --setopt=install_weak_deps=False flatpak flatpak-builder appstream ostree \
    && dnf clean all
RUN flatpak remote-add --system --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
WORKDIR /src
