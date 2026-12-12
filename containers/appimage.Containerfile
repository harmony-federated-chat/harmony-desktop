# SPDX-FileCopyrightText: 2026 Harmony contributors
# SPDX-License-Identifier: Apache-2.0 OR MIT

# Packs dist/harmony-desktop into an AppImage (`make appimage`). The binary itself is built in
# containers/dev.Containerfile on Debian bookworm (glibc 2.36), which is the AppImage's baseline.
FROM docker.io/library/debian:bookworm-slim
ARG APPIMAGETOOL_URL=https://github.com/AppImage/appimagetool/releases/download/1.9.0/appimagetool-x86_64.AppImage
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl file squashfs-tools desktop-file-utils \
    && curl -fsSL -o /tmp/appimagetool "$APPIMAGETOOL_URL" \
    && chmod +x /tmp/appimagetool && cd /tmp && ./appimagetool --appimage-extract >/dev/null \
    && mv squashfs-root /opt/appimagetool && printf '%s\n' '#!/bin/sh' 'exec /opt/appimagetool/AppRun "$@"' > /usr/local/bin/appimagetool \
    && chmod +x /usr/local/bin/appimagetool \
    && rm -rf /var/lib/apt/lists/* /tmp/appimagetool
WORKDIR /src
