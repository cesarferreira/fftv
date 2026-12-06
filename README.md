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

`fftv` is the companion channel browser in this Cargo workspace. It plays channels in a pane beside the channel list, using the same player as `ffkitty`.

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

For an Xtream stream URL containing `/live/`, use everything before `/live/` as the provider URL, including the scheme and port. `fftv` prompts for the provider password without echoing it. `FFTV_USERNAME` and `FFTV_PASSWORD` can also supply credentials at runtime. Favorites are saved locally as channel identifiers. `fftv` also remembers the selected channel and the list width, and opens with them next time.

The channel list sits on the left and the player on the right. Drag the border between them, or press `<` and `>`, to resize. `fftv` remembers the width.

| Key | Action |
| --- | --- |
| ↑ ↓, PgUp, PgDn, mouse wheel | Move through channels |
| Enter or double-click | Play the selected channel |
| Space or click the video | Pause or resume |
| `f` | Maximize the video or return to the list |
| `<` `>` or drag the border | Make the channel list narrower or wider |
| `/` | Search by channel name, group, or ID. Enter or Esc finishes |
| Tab or click **Favorites** | Show only favorites |
| Ctrl+F or click the star | Save or remove a favorite |
| Esc | Leave full screen, then search, then clear the query, then quit |
| `q` or Ctrl+C | Quit |

Pausing a live channel stops reading the stream, so some providers drop the connection after a long pause. Select the channel again to reconnect.

### Xtream programme guides in Rust

The `fftv` library fetches programme listings with the same provider URL and credentials as the channel catalog.

```rust
use fftv::xtream::XtreamClient;

let client = XtreamClient::new(server, username, password)?;
let now_and_next = client.short_epg(stream_id, Some(2))?;
let schedule = client.channel_epg(stream_id)?;
let xmltv = client.xmltv()?; // Read the full XMLTV feed without buffering it in memory.
```

Channels from `fftv::catalog::load_xtream` provide an `xtream.stream_id` for per-channel requests and, when supplied by the provider, an `xtream.epg_channel_id` for matching XMLTV entries. These calls use blocking I/O, so run them on a worker thread when embedding them in an interactive UI.

## License

MIT
