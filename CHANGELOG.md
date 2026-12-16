# Changelog

All notable changes to this project will be documented in this file.

## [0.2.0] - 2026-12-16

### 🚀 Features

- Play videos in Kitty-compatible terminals
- Add fftv IPTV channel browser
- Play channels beside the list in fftv ([#3](https://github.com/cesarferreira/fftv/issues/3))
- Reopen fftv on the last selected channel ([#4](https://github.com/cesarferreira/fftv/issues/4))
- Fetch Xtream programme guides for embedding ([#5](https://github.com/cesarferreira/fftv/issues/5))
- Resize the fftv panes and remember the width ([#6](https://github.com/cesarferreira/fftv/issues/6))
- Let the player begin at an offset ([#8](https://github.com/cesarferreira/fftv/issues/8))
- Load Xtream movies, series and episodes into the catalog ([#9](https://github.com/cesarferreira/fftv/issues/9))
- Add Movies and Series tabs, programme guides and a details panel ([#10](https://github.com/cesarferreira/fftv/issues/10))
- Show posters beside movie and series details, with --no-posters to turn them off ([#14](https://github.com/cesarferreira/fftv/issues/14))
- Open saved streams by name from streams.yaml and add them with fftv add
- Pause, seek and scrub in the ffkitty player, and split it into its own ffkitty/ folder
- Make install use the release recipe

### 🐛 Bug Fixes

- Install fftv alongside ffkitty with make install ([#7](https://github.com/cesarferreira/fftv/issues/7))
- Stream-parse provider catalogs into typed structs and test them ([#11](https://github.com/cesarferreira/fftv/issues/11))
- Play without sound when no audio device exists and keep ALSA noise off the screen ([#12](https://github.com/cesarferreira/fftv/issues/12))
- Refresh stale guides, correct next-episode, local guide times and render only visible rows ([#13](https://github.com/cesarferreira/fftv/issues/13))
- Use the documented streams config path on macOS

### 💼 Other

- Added sample
- Updated readme
- Keep video in sync with audio ([#1](https://github.com/cesarferreira/fftv/issues/1))
- Pause playback with Space and expose the player as a library ([#2](https://github.com/cesarferreira/fftv/issues/2))

### 📚 Documentation

- Restyle the README and add a screenshot
- Install ffkitty and fftv from crates.io
- Use GitHub's tests badge, which works on the private repo

### ⚙️ Miscellaneous Tasks

- Track Cargo.lock
- Install FFmpeg so the seek test can make its clip
- Write the release changelog at the workspace root
- Attach fftv binaries to GitHub releases
