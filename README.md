<div align="center">
  <h1>fftv</h1>

  <p><strong>Browse IPTV and play video in Kitty-compatible terminals</strong></p>

  <p>
    <a href="https://github.com/cesarferreira/fftv/actions/workflows/rust-tests.yml">
      <img alt="Tests" src="https://img.shields.io/github/actions/workflow/status/cesarferreira/fftv/rust-tests.yml?branch=main&logo=github&color=007ACC&label=tests">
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

Requires [Rust](https://rustup.rs) **1.100+**, `ffmpeg` on `PATH`, and a terminal that supports the [Kitty graphics protocol](https://sw.kovidgoyal.net/kitty/graphics-protocol/), such as Kitty or Ghostty. Audio plays through the system's default output device; on Linux, building needs the ALSA development headers (`libasound2-dev` on Debian and Ubuntu).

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

Playback fits the terminal and restores the previous screen when it ends. Press **Space** to pause or resume, and **q**, **Esc** or **Ctrl+C** to stop. Video follows the audio clock, so a slow terminal drops frames instead of drifting out of sync. Lower the frame rate or maximum image size if playback looks choppy.

An IPTV frontend can pass a provider's stream URL on standard input while leaving terminal output attached. `--url-stdin` keeps the URL out of the `ffkitty` command line. FFmpeg receives it as a subprocess argument.

```bash
printf '%s\n' "$STREAM_URL" | ffkitty --url-stdin
```

## IPTV with fftv

`fftv` is the companion channel browser in this Cargo workspace. Install it alongside `ffkitty`.

```bash
cargo install --path fftv
```

Open a public playlist, a local playlist file, or an Xtream-compatible account.

```bash
fftv m3u 'https://iptv-org.github.io/iptv/categories/education.m3u'
fftv m3u ./channels.m3u
fftv xtream 'https://provider.example:8443' --username 'YOUR_USERNAME'
```

In the public example, search for `Canal Universidad` to try a live channel.

For an Xtream stream URL containing `/live/`, use everything before `/live/` as the provider URL, including the scheme and port. `fftv` prompts for the provider password without echoing it. `FFTV_USERNAME` and `FFTV_PASSWORD` can also supply credentials at runtime. Favorites are saved locally as channel identifiers.

Type to search by channel name, group, or ID. Use the arrow keys or mouse wheel to move, and press Enter or double-click to watch. Click the star or press Ctrl+F to save a favorite. Click **Favorites** or press Tab to filter. Ctrl+C stops playback and returns to the channel browser. Esc clears the search or closes the browser.

## License

MIT
