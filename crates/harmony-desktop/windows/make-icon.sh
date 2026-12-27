#!/bin/sh
# SPDX-FileCopyrightText: 2026 Harmony contributors
# SPDX-License-Identifier: Apache-2.0 OR MIT

# Makes harmony.ico (the .exe's icon, embedded by build.rs) from the app icon; run it again when
# assets/brand/icon-round.svg changes. Needs ImageMagick with its SVG renderer (librsvg).
set -eu
here=$(dirname "$0")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
for size in 16 20 24 32 40 48 64 128 256; do
    # Rendered at each size (the SVG is 128 px wide, at 96 dpi), not scaled down from one picture.
    magick -background none -density "$((size * 96 / 128))" "$here/../assets/brand/icon-round.svg" \
        -resize "${size}x${size}" -depth 8 "$tmp/$size.png"
done
magick "$tmp/16.png" "$tmp/20.png" "$tmp/24.png" "$tmp/32.png" "$tmp/40.png" "$tmp/48.png" \
    "$tmp/64.png" "$tmp/128.png" "$tmp/256.png" "$here/harmony.ico"
