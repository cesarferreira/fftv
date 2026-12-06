mod audio;
mod media;
mod terminal;

use anyhow::{Context, Result, bail, ensure};
use clap::Parser;
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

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

    /// Play without audio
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
    let output = if cli.mute {
        None
    } else {
        Some(audio::Output::open()?)
    };
    let viewport = Viewport::current();
    let (width, height) = viewport.decode_size(cli.max_width, cli.max_height);
    let format = output
        .as_ref()
        .map(|o| (o.sink().rate(), o.sink().channels()));
    let source = playback.decode(input, cli.fps, width, height, format)?;
    let avi = match Avi::new(BufReader::new(source)) {
        Ok(avi) => avi,
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
            playback.finish_decoder()?;
            bail!("FFmpeg did not return a video stream");
        }
        Err(error) => return Err(error).context("could not read FFmpeg output"),
    };
    let sink = output
        .as_ref()
        .filter(|_| avi.has_audio())
        .map(|o| o.sink().clone());

    let (frames, queue) = mpsc::sync_channel(usize::from(cli.fps));
    let (shown, read) = thread::scope(|scope| {
        let reader = scope.spawn(|| read(avi, frames, sink.as_ref()));
        let shown = render(playback, queue, Clock::new(sink.clone()), cli.fps);
        if shown.is_err() {
            playback.stop();
        }
        (shown, reader.join().expect("the media reader panicked"))
    });
    let shown = shown?;
    read?;

    if let Some(sink) = &sink {
        let deadline = Instant::now() + sink.remaining();
        while !playback.interrupted() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
    }
    playback.finish_decoder()?;
    ensure!(shown, "the input contained no video frames");
    Ok(())
}

/// Demuxes FFmpeg's output: audio goes straight to the device queue, video
/// frames go to the renderer, which shows each one when its time comes.
fn read(
    mut avi: Avi<impl Read>,
    frames: SyncSender<Vec<u8>>,
    sink: Option<&audio::Sink>,
) -> Result<()> {
    while let Some(packet) = avi.next_packet().context("could not read a media packet")? {
        match packet {
            Packet::Video(png) => {
                if frames.send(png.to_vec()).is_err() {
                    break;
                }
            }
            Packet::Audio(pcm) => {
                if let Some(sink) = sink {
                    sink.push(pcm);
                }
            }
        }
    }
    Ok(())
}

/// Shows frame `n` once the clock reaches `n / fps` and skips frames that
/// are already a whole frame late, so slow terminals drop frames instead of
/// falling behind the audio.
fn render(
    playback: &Playback,
    queue: Receiver<Vec<u8>>,
    mut clock: Clock,
    fps: u16,
) -> Result<bool> {
    let frame = 1.0 / f64::from(fps);
    let mut screen = None;
    for (index, png) in queue.into_iter().enumerate() {
        let screen = match &mut screen {
            Some(screen) => screen,
            None => screen.insert(Screen::open()?),
        };
        let pts = index as f64 * frame;
        loop {
            if playback.interrupted() {
                return Ok(true);
            }
            match schedule(clock.now(), pts, frame) {
                Action::Wait(wait) => thread::sleep(wait.min(Duration::from_millis(10))),
                Action::Show => {
                    if !png.is_empty() {
                        screen
                            .frame(&png)
                            .context("could not display the video frame")?;
                    }
                    break;
                }
                Action::Skip => break,
            }
        }
    }
    Ok(screen.is_some())
}

enum Clock {
    Audio(audio::Sink),
    Wall(Option<Instant>),
}

impl Clock {
    fn new(sink: Option<audio::Sink>) -> Self {
        sink.map_or(Self::Wall(None), Self::Audio)
    }

    /// Seconds into the stream, or `None` while audio has not started.
    fn now(&mut self) -> Option<f64> {
        match self {
            Self::Audio(sink) => sink.position(),
            Self::Wall(start) => Some(
                start
                    .get_or_insert_with(Instant::now)
                    .elapsed()
                    .as_secs_f64(),
            ),
        }
    }
}

#[derive(Debug, PartialEq)]
enum Action {
    Wait(Duration),
    Show,
    Skip,
}

fn schedule(clock: Option<f64>, pts: f64, frame: f64) -> Action {
    let Some(clock) = clock else {
        return Action::Wait(Duration::from_millis(5));
    };
    if clock < pts {
        Action::Wait(Duration::from_secs_f64(pts - clock))
    } else if clock - pts >= frame {
        Action::Skip
    } else {
        Action::Show
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedules_frames_against_the_clock() {
        let frame = 0.04;
        assert_eq!(
            schedule(None, 0.0, frame),
            Action::Wait(Duration::from_millis(5))
        );
        assert_eq!(
            schedule(Some(0.95), 1.0, frame),
            Action::Wait(Duration::from_secs_f64(1.0 - 0.95))
        );
        assert_eq!(schedule(Some(1.0), 1.0, frame), Action::Show);
        assert_eq!(schedule(Some(1.039), 1.0, frame), Action::Show);
        assert_eq!(schedule(Some(1.04), 1.0, frame), Action::Skip);
    }
}
