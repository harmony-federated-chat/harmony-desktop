# Bundled fonts

`Twemoji.ttf` is the Twemoji colour emoji font, version 14.0.2 (COLRv0/CPAL, 3.2 MB), as
packaged by Fedora (`twitter-twemoji-fonts`). The desktop app draws emoji with it, because the
text engine cannot draw the COLRv1 font that Linux systems ship (see `src/fonts.rs`).

- Graphics: Copyright 2020 Twitter, Inc and other contributors, licensed CC-BY 4.0
  (https://creativecommons.org/licenses/by/4.0/). This is the attribution the licence asks for.
- Code of the font build: MIT, Copyright 2021 Twitter.

`Inter-{Regular,SemiBold,Bold}.ttf` (UI and chat text) and `Newsreader-{Regular,Medium,Italic}.ttf`
(headings) are static instances of the variable fonts from google/fonts (`ofl/inter`,
`ofl/newsreader`), cut and subset (Latin, Greek, Cyrillic, symbols) by `scripts/build-fonts.py`.
SIL Open Font License 1.1, `LICENSES/OFL-1.1.txt`. The copyright lines are in `REUSE.toml`:
Copyright 2020 The Inter Project Authors, Copyright 2020 The Newsreader Project Authors.
