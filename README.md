<div align="center">
  <h1>fftv</h1>
  <p>
    Browse IPTV and play video in Kitty-compatible terminals
  </p>

  <p>
    <a href="https://github.com/cesarferreira/fftv/actions/workflows/rust-tests.yml"><img alt="Tests" src="https://img.shields.io/github/actions/workflow/status/cesarferreira/fftv/rust-tests.yml?branch=main&logo=github&color=007ACC&label=tests"></a>
    <a href="https://crates.io/crates/ffkitty"><img alt="Crates.io" src="https://img.shields.io/crates/v/ffkitty?color=blue"></a>
    <a href="https://crates.io/crates/ffkitty"><img alt="Downloads" src="https://img.shields.io/crates/d/ffkitty.svg?color=blue"></a>
    <img alt="Rust" src="https://img.shields.io/badge/rust-1.100+-orange?logo=rust">
    <img alt="FFmpeg" src="https://img.shields.io/badge/ffmpeg-required-007808?logo=ffmpeg">
    <img alt="Kitty graphics" src="https://img.shields.io/badge/kitty-graphics%20protocol-black">
    <img alt="License" src="https://img.shields.io/badge/license-MIT-green">
  </p>

  <img src="public/screenshot.png" width="900" alt="fftv screenshot">
</div>

## Install

The workspace has two crates: `ffkitty/` is the player and its command, and `fftv/` is the IPTV browser that depends on it.

```bash
cargo install ffkitty   # video player
cargo install fftv      # IPTV browser
```

From a checkout, use `cargo install --path ffkitty` and `cargo install --path fftv`.

## Quick start

Play a local file or a stream:

```bash
ffkitty ~/Videos/example.mp4
ffkitty --mute --fps 15 --max-width 480 --max-height 270 ~/Videos/example.mp4
ffkitty 'https://media.w3.org/2010/05/bunny/trailer.mp4'   # Big Buck Bunny trailer from W3C
```

Open a public playlist, a local playlist file, an Xtream-compatible account, or a saved stream:

```bash
fftv m3u 'https://iptv-org.github.io/iptv/categories/education.m3u'
fftv m3u ./channels.m3u
fftv xtream 'https://provider.example:8443' --username 'YOUR_USERNAME'
fftv home   # a stream saved in streams.yaml
```

> [!TIP]
> In the public example, search for `Canal Universidad` to try a live channel.

## Options

### ffkitty

| Flag | Description |
| --- | --- |
| `--url-stdin` | Read a single URL from standard input |
| `--fps <FPS>` | Render at this frame rate (default `24`) |
| `--max-width <PX>` | Maximum decoded frame width (default `640`) |
| `--max-height <PX>` | Maximum decoded frame height (default `360`) |
| `--mute` | Play without audio |

An IPTV frontend can pass a provider's stream URL on standard input while leaving terminal output attached. `--url-stdin` keeps the URL out of the `ffkitty` command line; FFmpeg receives it as a subprocess argument.

```bash
printf '%s\n' "$STREAM_URL" | ffkitty --url-stdin
```

### fftv

| Command / flag | Description |
| --- | --- |
| `fftv xtream <SERVER> --username <USER>` | Load live channels, movies and series from an Xtream-compatible provider |
| `fftv m3u <URL or FILE>` | Load a local or remote M3U playlist |
| `fftv <NAME>` | Open a stream saved in `streams.yaml` |
| `fftv add` | Prompt for a stream and save it to `streams.yaml` |
| `--format ts\|m3u8` | Live stream format to request from an Xtream provider (default `ts`) |
| `--config <FILE>` | Use an alternate streams file |
| `--favorites-file <FILE>` | Use an alternate favorites file |
| `--no-posters` | Do not fetch poster images (also `FFTV_NO_POSTERS=1`) |
| `--mute` | Play without audio |

For an Xtream stream URL containing `/live/`, use everything before `/live/` as the provider URL, including the scheme and port. `fftv` prompts for the password without echoing it. `FFTV_USERNAME` and `FFTV_PASSWORD` can also supply credentials at runtime.

## Configuration

Keep your sources in `~/.config/fftv/streams.yaml` and open one by name with `fftv <name>`.

```yaml
streams:
  home:
    type: xtream
    server: http://provider.example:8080
    username: YOUR_USERNAME
    password: YOUR_PASSWORD   # optional: leave out to be prompted
    format: ts                # optional: ts (default) or m3u8
  news:
    type: m3u
    url: https://example.com/news.m3u
```

- If `XDG_CONFIG_HOME` is an absolute path, `fftv` uses `$XDG_CONFIG_HOME/fftv/streams.yaml`.
- On macOS, if neither an absolute `XDG_CONFIG_HOME` nor `~/.config/fftv/streams.yaml` is present, `fftv` falls back to an existing `~/Library/Application Support/fftv/streams.yaml`.
- Other platforms use their system config directory.
- `fftv add` asks for the fields and saves the stream. It rewrites the file, so comments in it are lost.
- The names `xtream`, `m3u` and `add` are taken by the commands.

> [!NOTE]
> The file holds passwords in plain text, so run `chmod 600` on it. `fftv` warns if others can read it.

Favorites are saved locally as channel identifiers. `fftv` also remembers the selected channel and the list width, and opens with them next time.

## Playing with ffkitty

Playback fits the terminal and restores the previous screen when it ends. The bottom line shows the position, a seek bar and the length.

| Key | Action |
| --- | --- |
| Space | Pause or resume |
| ← → (Shift for a minute) | Jump 10 seconds back or forward |
| Click or drag the seek bar | Scrub to that point, which jumps when you let go |
| `q`, Esc or Ctrl+C | Stop |

Jumping restarts FFmpeg at the new point, so a stream needs a server that allows ranged requests. Live streams have no length, so they have no seek bar and do not jump. Video follows the audio clock, so a slow terminal drops frames instead of drifting out of sync.

## Browsing with fftv

`fftv` plays channels in a pane beside the channel list, using the `ffkitty` player library, which provides pause, seeking and the clock. The list sits on the left and the player and details on the right.

- **Tabs**: **Live**, **Movies** and **Series** across the top. A tab appears only when the source has that section. Xtream providers load Movies and Series in the background. In M3U playlists, entries whose URL starts with `/movie/` or `/series/` go under Movies and Series.
- **Guides**: live channels show what is on air in the list, and the details panel shows the programme guide with a progress bar. Guides load for the rows on screen, only for channels the provider gives a guide ID.
- **Details**: movies and series show their rating, genre and plot. Enter on a series lists its episodes by season; finishing an episode starts the next one.
- **Posters**: movies, series and episodes show their poster beside the details when the provider supplies one. `ffmpeg` fetches and decodes it, so nothing extra is installed. Posters come from the provider's image host, often a third party such as TMDB; `--no-posters` turns them off and nothing is requested. Only `http` and `https` addresses are fetched.
- **Resizing**: drag the border between the panes, or press `<` and `>`. `fftv` remembers the width.

| Key | Action |
| --- | --- |
| ↑ ↓, PgUp, PgDn, mouse wheel | Move through the list |
| Tab, Shift+Tab, `1`–`3` or click a tab | Switch between Live, Movies and Series |
| Enter or double-click | Play the selection, or open a series |
| Space or click the video | Pause or resume |
| ← → (Shift for a minute) | Seek 10 seconds back or forward in movies and episodes |
| `f` | Maximize the video or return to the list |
| `<` `>` or drag the border | Make the list narrower or wider |
| `/` | Search by name, group, or ID. Enter or Esc finishes |
| `v` or click **Favorites** | Show only favorites |
| Ctrl+F or click the star | Save or remove a favorite |
| Esc | Leave full screen, then search, then clear the query, then close a series, then quit |
| `q` or Ctrl+C | Quit |

Seeking works as in `ffkitty`: it restarts the stream at the new position, so it needs a server that supports ranged requests, and the clock is approximate. Live channels cannot seek.

## Xtream programme guides in Rust

The `fftv` library fetches programme listings with the same provider URL and credentials as the channel catalog.

```rust
use fftv::xtream::XtreamClient;

let client = XtreamClient::new(server, username, password)?;
let now_and_next = client.short_epg(stream_id, Some(2))?;
let schedule = client.channel_epg(stream_id)?;
let xmltv = client.xmltv()?; // Read the full XMLTV feed without buffering it in memory.
```

Channels from `fftv::catalog::load_xtream` provide an `xtream.stream_id` for per-channel requests and, when supplied by the provider, an `xtream.epg_channel_id` for matching XMLTV entries. These calls use blocking I/O, so run them on a worker thread when embedding them in an interactive UI.

## Requirements

- [Rust](https://rustup.rs) 1.100+
- `ffmpeg` on `PATH`
- A terminal that supports the [Kitty graphics protocol](https://sw.kovidgoyal.net/kitty/graphics-protocol/), such as Kitty or Ghostty
- Linux builds: ALSA development headers (`libasound2-dev` on Debian and Ubuntu)

Audio plays through the system's default output device.

## Troubleshooting

- **Choppy playback**: lower `--fps`, `--max-width` or `--max-height`.
- **Seeking does nothing on a stream**: the server must allow ranged requests. Live streams cannot seek.
- **No sound**: if no audio device is available, `fftv` plays without sound and says so instead of failing. `--mute` skips the notice. Messages from system audio libraries are kept off the screen while `fftv` runs.
- **Live channel stops after a long pause**: pausing stops reading the stream, so some providers drop the connection. Select the channel again to reconnect.

## License

MIT. See `LICENSE`.
