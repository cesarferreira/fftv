mod browser;
mod catalog;
mod favorites;
mod player;

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand, ValueEnum};
use std::io::{self, IsTerminal};
use std::path::PathBuf;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    source: Source,

    /// Use a specific ffkitty executable
    #[arg(long, global = true)]
    player: Option<PathBuf>,

    /// Use an alternate favorites file
    #[arg(long, global = true)]
    favorites_file: Option<PathBuf>,

    /// Play without audio
    #[arg(long, global = true)]
    mute: bool,
}

#[derive(Subcommand)]
enum Source {
    /// Load an Xtream-compatible live channel list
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
    let channels = match cli.source {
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
            ensure!(
                !username.is_empty() && !password.is_empty(),
                "a username and password are required"
            );
            let extension = match format {
                StreamFormat::Ts => "ts",
                StreamFormat::M3u8 => "m3u8",
            };
            eprintln!("Loading channels…");
            catalog::load_xtream(&server, &username, &password, extension)?
        }
        Source::M3u { input } => {
            eprintln!("Loading channels…");
            catalog::load_m3u(&input)?
        }
    };
    let favorites = favorites::Favorites::open(cli.favorites_file)?;
    let player = player::Player::new(cli.player, cli.mute)?;
    browser::browse(channels, favorites, &player)
}
