<div align="center">
  <h1>ffkitty</h1>

  <p><strong>Play videos in terminals with Kitty graphics</strong></p>

  <p>
    <a href="https://github.com/cesarferreira/ffkitty/actions/workflows/rust-tests.yml">
      <img alt="Tests" src="https://img.shields.io/github/actions/workflow/status/cesarferreira/ffkitty/rust-tests.yml?branch=main&logo=github&color=007ACC&label=tests">
    </a>
    <a href="https://crates.io/crates/ffkitty"><img alt="Crates.io" src="https://img.shields.io/crates/v/ffkitty?color=blue"></a>
    <a href="https://crates.io/crates/ffkitty"><img src="https://img.shields.io/crates/d/ffkitty.svg?color=blue" alt="Downloads"></a>
    <img alt="License" src="https://img.shields.io/badge/license-MIT-green">
  </p>

  <p>
    <a href="#install">Install</a>
    &nbsp;·&nbsp;
    <a href="#quickstart">Quickstart</a>
  </p>
</div>

---

## Install

Requires [Rust](https://rustup.rs) **1.100+**, `ffmpeg` on `PATH`, and a terminal that supports the [Kitty graphics protocol](https://sw.kovidgoyal.net/kitty/graphics-protocol/), such as Kitty or Ghostty. Audio playback also requires `ffplay`, which ships with many FFmpeg packages.

```bash
cargo install --path .
```

<a id="quickstart"></a>
## Quickstart

```bash
ffkitty ~/Videos/example.mp4
ffkitty --mute --fps 15 --max-width 480 --max-height 270 ~/Videos/example.mp4
```

Stream the *Big Buck Bunny* trailer from W3C.

```bash
ffkitty 'https://media.w3.org/2010/05/bunny/trailer.mp4'
```

Playback fits the terminal and restores the previous screen when it ends. Press **Ctrl+C** to stop. Lower the frame rate or maximum image size if the terminal connection is slow.

An IPTV frontend can pass a provider's stream URL on standard input while leaving terminal output attached. `--url-stdin` keeps the URL out of the `ffkitty` command line. FFmpeg receives it as a subprocess argument.

```bash
printf '%s\n' "$STREAM_URL" | ffkitty --url-stdin
```

## License

MIT
