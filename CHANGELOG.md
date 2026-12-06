# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

- Add `fftv`, a Ratatui channel browser with Xtream and M3U sources, search, favorites, and mouse controls.
- Keep video in sync with audio: frames follow the audio device's clock and late frames are dropped. Audio now plays in-process, so `ffplay` is no longer required.
- Press Space in `ffkitty` to pause and resume playback, and `q` or Esc to stop.
- Expose the player as the `ffkitty` library crate so other interfaces can embed playback.

## [0.1.0] - 2026-01-01

### 🚀 Features

- Play local files and stream URLs in Kitty-compatible terminals, with optional audio.
