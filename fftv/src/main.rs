mod browser;
mod config;
mod favorites;
mod guides;
mod memory;
mod playback;
mod posters;
mod view;

use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand, ValueEnum};
use ffkitty::{Options, Window};
use fftv::catalog;
use fftv::xtream::XtreamClient;
use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    source: Source,

    /// Use an alternate favorites file
    #[arg(long, global = true)]
    favorites_file: Option<PathBuf>,

    /// Play without audio
    #[arg(long, global = true)]
    mute: bool,

    /// Use an alternate streams file (macOS/Linux default: ~/.config/fftv/streams.yaml or $XDG_CONFIG_HOME/fftv/streams.yaml)
    #[arg(long, global = true)]
    config: Option<PathBuf>,

    /// Do not fetch poster images, which come from third-party image hosts
    #[arg(long, global = true, env = "FFTV_NO_POSTERS")]
    no_posters: bool,
}

#[derive(Subcommand)]
enum Source {
    /// Load live channels, movies and series from an Xtream-compatible provider
    Xtream {
        /// Provider base URL, including its port if supplied
        server: String,

        /// Username for the provider account
        #[arg(long, env = "FFTV_USERNAME", hide_env_values = true)]
        username: String,

        /// Live stream format to request from the provider
        #[arg(long, value_enum, default_value_t = StreamFormat::Ts)]
        format: StreamFormat,
    },
    /// Load a local or remote M3U channel playlist
    M3u {
        /// Path or HTTP(S) URL of the channel playlist
        input: String,
    },
    /// Prompt for a stream and save it to streams.yaml
    Add,
    /// Open a stream saved in streams.yaml
    #[command(external_subcommand)]
    Saved(Vec<String>),
}

#[derive(Clone, Copy, ValueEnum)]
enum StreamFormat {
    Ts,
    M3u8,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "fftv requires an interactive terminal"
    );
    let source = match cli.source {
        Source::Add => {
            config::add(cli.config)?;
            return Ok(());
        }
        Source::Xtream {
            server,
            username,
            format,
        } => config::Stream::Xtream {
            server,
            username,
            password: None,
            format: Some(
                match format {
                    StreamFormat::Ts => "ts",
                    StreamFormat::M3u8 => "m3u8",
                }
                .into(),
            ),
        },
        Source::M3u { input } => config::Stream::M3u { url: input },
        Source::Saved(args) => {
            let [name] = args.as_slice() else {
                bail!("expected one stream name, got: {}", args.join(" "));
            };
            config::load(cli.config, name)?
        }
    };
    let (channels, client) = match source {
        config::Stream::Xtream {
            server,
            username,
            password,
            format,
        } => {
            let password = match password {
                Some(password) => password,
                None => match std::env::var("FFTV_PASSWORD") {
                    Ok(password) => password,
                    Err(std::env::VarError::NotPresent) => {
                        rpassword::prompt_password("Provider password: ")?
                    }
                    Err(error) => return Err(error).context("invalid FFTV_PASSWORD"),
                },
            };
            forget_credentials();
            ensure!(
                !username.is_empty() && !password.is_empty(),
                "a username and password are required"
            );
            let extension = match format.as_deref() {
                None | Some("ts") => "ts",
                Some("m3u8") => "m3u8",
                Some(other) => bail!("unknown format '{other}'; use ts or m3u8"),
            };
            eprintln!("Loading channels…");
            let client = Arc::new(XtreamClient::new(&server, &username, &password)?);
            (catalog::load_xtream(&client, extension)?, Some(client))
        }
        config::Stream::M3u { url } => {
            forget_credentials();
            eprintln!("Loading channels…");
            (catalog::load_m3u(&url)?, None)
        }
    };
    let favorites = favorites::Favorites::open(cli.favorites_file)?;
    let interrupted = Arc::new(AtomicBool::new(false));
    let on_signal = Arc::clone(&interrupted);
    ctrlc::set_handler(move || on_signal.store(true, Ordering::Relaxed))
        .context("could not set up the interrupt handler")?;
    let (width, height) = Window::current().decode_size(640, 360);
    let options = Options {
        fps: 24,
        width,
        height,
        mute: cli.mute,
        start: std::time::Duration::ZERO,
    };
    let memory = memory::Memory::beside(favorites.path());
    let _quiet = QuietStderr::new();
    browser::browse(
        channels,
        client,
        favorites,
        &memory,
        options,
        !cli.no_posters,
        &interrupted,
    )
}

/// Keeps libraries that print to stderr, such as ALSA, from drawing over the
/// interface. Real errors are returned, not printed, and stderr comes back
/// when this is dropped.
struct QuietStderr {
    #[cfg(unix)]
    saved: Option<rustix::fd::OwnedFd>,
}

impl QuietStderr {
    fn new() -> Self {
        #[cfg(unix)]
        {
            let saved = rustix::io::dup(rustix::stdio::stderr()).ok();
            let silenced = std::fs::File::options()
                .write(true)
                .open("/dev/null")
                .ok()
                .and_then(|null| rustix::stdio::dup2_stderr(&null).ok());
            // Without a saved copy there is no way back, so leave stderr alone.
            Self {
                saved: saved.filter(|_| silenced.is_some()),
            }
        }
        #[cfg(not(unix))]
        Self {}
    }
}

impl Drop for QuietStderr {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(saved) = &self.saved {
            let _ = rustix::stdio::dup2_stderr(saved);
        }
    }
}

/// Removes provider credentials from the environment so the FFmpeg processes
/// started for playback do not inherit them.
fn forget_credentials() {
    // SAFETY: called from `main` before any other thread starts, so nothing
    // can read the environment concurrently.
    unsafe {
        std::env::remove_var("FFTV_PASSWORD");
        std::env::remove_var("FFTV_USERNAME");
    }
}
