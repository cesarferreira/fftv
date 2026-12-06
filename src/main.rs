mod media;
mod terminal;

use anyhow::{Context, Result, bail, ensure};
use clap::Parser;
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ExitCode};

use media::{Avi, Packet, Playback};
use terminal::{Screen, Viewport};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Local video path or stream URL
    #[arg(value_name = "INPUT", required_unless_present = "url_stdin")]
    input: Option<OsString>,

    /// Read a single URL from standard input
    #[arg(long, conflicts_with = "input")]
    url_stdin: bool,

    /// Render at this frame rate
    #[arg(long, default_value_t = 24, value_parser = clap::value_parser!(u16).range(1..=60))]
    fps: u16,

    /// Maximum width of a decoded frame in pixels
    #[arg(long, default_value_t = 640, value_parser = clap::value_parser!(u16).range(1..=1920))]
    max_width: u16,

    /// Maximum height of a decoded frame in pixels
    #[arg(long, default_value_t = 360, value_parser = clap::value_parser!(u16).range(1..=1080))]
    max_height: u16,

    /// Play without audio and skip the ffplay dependency
    #[arg(long)]
    mute: bool,
}

enum Input {
    File(PathBuf),
    Url(OsString),
}

impl Input {
    fn from_cli(cli: &Cli) -> Result<Self> {
        if cli.url_stdin {
            let mut url = String::new();
            io::stdin().lock().take(32_769).read_line(&mut url)?;
            ensure!(url.len() <= 32_768, "input URL is too long");
            let url = url.trim_end_matches(['\r', '\n']);
            ensure!(is_url(url), "expected a URL on standard input");
            return Ok(Self::Url(url.into()));
        }

        let input = cli.input.as_ref().context("missing input")?;
        if input.to_str().is_some_and(is_url) {
            return Ok(Self::Url(input.clone()));
        }

        let path = Path::new(input);
        ensure!(path.is_file(), "video file not found: {}", path.display());
        Ok(Self::File(std::path::absolute(path)?))
    }
}

fn is_url(value: &str) -> bool {
    let Some((scheme, rest)) = value.split_once("://") else {
        return false;
    };
    scheme.starts_with(|ch: char| ch.is_ascii_alphabetic())
        && scheme
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"+.-".contains(&ch))
        && !rest.is_empty()
        && !rest.chars().any(char::is_control)
}

fn main() -> Result<ExitCode> {
    let cli = Cli::parse();
    ensure!(
        io::stdout().is_terminal(),
        "playback requires a terminal with Kitty graphics"
    );
    let input = Input::from_cli(&cli)?;
    let playback = Playback::new()?;
    let result = play(&playback, &input, &cli);
    if playback.interrupted() {
        return Ok(ExitCode::from(130));
    }
    result?;
    Ok(ExitCode::SUCCESS)
}

fn play(playback: &Playback, input: &Input, cli: &Cli) -> Result<()> {
    let viewport = Viewport::current();
    let (width, height) = viewport.decode_size(cli.max_width, cli.max_height);
    let source = playback.decode(input, cli.fps, width, height, cli.mute)?;
    let mut avi = match Avi::new(BufReader::new(source)) {
        Ok(avi) => avi,
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
            playback.finish_decoder()?;
            bail!("FFmpeg did not return a video stream");
        }
        Err(error) => return Err(error).context("could not read FFmpeg output"),
    };

    let mut screen = None;
    let mut audio: Option<ChildStdin> = None;
    while !playback.interrupted() {
        match avi.next_packet().context("could not read a media packet")? {
            Some(Packet::Video(png)) => {
                let screen = match &mut screen {
                    Some(screen) => screen,
                    None => screen.insert(Screen::open()?),
                };
                screen
                    .frame(png)
                    .context("could not display the video frame")?;
            }
            Some(Packet::Audio(pcm)) => {
                let audio = match &mut audio {
                    Some(audio) => audio,
                    None => audio.insert(playback.play_audio()?),
                };
                audio
                    .write_all(pcm)
                    .context("ffplay stopped accepting audio")?;
            }
            None => break,
        }
    }

    drop(audio);
    playback.finish_decoder()?;
    playback.finish_audio()?;
    ensure!(screen.is_some(), "the input contained no video frames");
    Ok(())
}
