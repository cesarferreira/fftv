# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

- Add `fftv`, a Ratatui channel browser with Xtream and M3U sources, search, favorites, and mouse controls.
- Keep video in sync with audio: frames follow the audio device's clock and late frames are dropped. Audio now plays in-process, so `ffplay` is no longer required.
- Press Space in `ffkitty` to pause and resume playback, and `q` or Esc to stop.
- Expose the player as the `ffkitty` library crate so other interfaces can embed playback.
- Play channels in `fftv` beside the channel list instead of taking over the terminal. Space pauses, `f` maximizes the video, and `/` starts a search, since letters are now shortcuts.
- Resize the `fftv` panes by dragging the border or with `<` and `>`. The list starts narrower, at 30% of the width, and `fftv` remembers the width.
- Remember the selected channel in `fftv` and select it again on the next launch.
- Remove the `fftv --player` option: `fftv` no longer launches a separate `ffkitty` process.
- Expose Xtream programme listings and the XMLTV feed through the `fftv` Rust library.
- Use `~/.config/fftv/streams.yaml` by default on macOS, honor `XDG_CONFIG_HOME`, and fall back to existing streams files in Application Support.

## [0.1.0] - 2026-01-01

### 🚀 Features

- Play local files and stream URLs in Kitty-compatible terminals, with optional audio.
