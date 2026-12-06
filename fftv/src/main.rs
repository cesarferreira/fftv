mod browser;
mod favorites;
mod memory;
mod view;

use anyhow::{Context, Result, ensure};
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
    let (channels, client) = match cli.source {
        Source::Xtream {
            server,
            username,
            format,
        } => {
            let password = match std::env::var("FFTV_PASSWORD") {
                Ok(password) => password,
                Err(std::env::VarError::NotPresent) => {
                    rpassword::prompt_password("Provider password: ")?
                }
                Err(error) => return Err(error).context("invalid FFTV_PASSWORD"),
            };
            forget_credentials();
            ensure!(
                !username.is_empty() && !password.is_empty(),
                "a username and password are required"
            );
            let extension = match format {
                StreamFormat::Ts => "ts",
                StreamFormat::M3u8 => "m3u8",
            };
            eprintln!("Loading channels…");
            let client = Arc::new(XtreamClient::new(&server, &username, &password)?);
            (catalog::load_xtream(&client, extension)?, Some(client))
        }
        Source::M3u { input } => {
            forget_credentials();
            eprintln!("Loading channels…");
            (catalog::load_m3u(&input)?, None)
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
    browser::browse(channels, client, favorites, &memory, options, &interrupted)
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
