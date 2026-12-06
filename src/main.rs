use anyhow::{Context, Result, ensure};
use clap::Parser;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::{cursor, execute, terminal};
use ffkitty::{Area, Input, Options, Player, Poll, Window};
use std::ffi::OsString;
use std::io::{self, BufRead, IsTerminal, Read, Stdout, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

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

fn input(cli: &Cli) -> Result<Input> {
    if cli.url_stdin {
        let mut url = String::new();
        io::stdin().lock().take(32_769).read_line(&mut url)?;
        ensure!(url.len() <= 32_768, "input URL is too long");
        let url = url.trim_end_matches(['\r', '\n']);
        ensure!(is_url(url), "expected a URL on standard input");
        return Ok(Input::Url(url.into()));
    }

    let input = cli.input.as_ref().context("missing input")?;
    if input.to_str().is_some_and(is_url) {
        return Ok(Input::Url(input.clone()));
    }

    let path = Path::new(input);
    ensure!(path.is_file(), "video file not found: {}", path.display());
    Ok(Input::File(std::path::absolute(path)?))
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
    let input = input(&cli)?;
    let interrupted = Arc::new(AtomicBool::new(false));
    let on_signal = Arc::clone(&interrupted);
    ctrlc::set_handler(move || on_signal.store(true, Ordering::Relaxed))
        .context("could not install the interrupt handler")?;

    let (width, height) = Window::current().decode_size(cli.max_width, cli.max_height);
    let mut player = Player::start(
        &input,
        Options {
            fps: cli.fps,
            width,
            height,
            mute: cli.mute,
            start: std::time::Duration::ZERO,
        },
    )?;
    let exit = play(&mut player, &interrupted);
    match exit? {
        Exit::Ended => {
            player.finish()?;
            Ok(ExitCode::SUCCESS)
        }
        Exit::Quit => Ok(ExitCode::SUCCESS),
        Exit::Interrupted => Ok(ExitCode::from(130)),
    }
}

enum Exit {
    Ended,
    Quit,
    Interrupted,
}

/// Runs playback until the video ends or the viewer stops it. The screen is
/// restored before returning so errors print on the normal screen.
fn play(player: &mut Player, interrupted: &AtomicBool) -> Result<Exit> {
    let mut screen: Option<Screen> = None;
    loop {
        if interrupted.load(Ordering::Relaxed) {
            return Ok(Exit::Interrupted);
        }
        let wait = match player.poll() {
            Poll::Frame(png) => {
                let screen = match &mut screen {
                    Some(screen) => screen,
                    None => screen.insert(Screen::open()?),
                };
                screen
                    .draw(png)
                    .context("could not display the video frame")?;
                Duration::ZERO
            }
            Poll::Wait(wait) => wait.min(Duration::from_millis(50)),
            Poll::Ended => return Ok(Exit::Ended),
        };
        match &mut screen {
            Some(screen) => {
                if let Some(exit) = screen.input(wait, player)? {
                    return Ok(exit);
                }
            }
            None => thread::sleep(wait),
        }
    }
}

/// The alternate screen in raw mode, with the video above a status line.
struct Screen {
    output: Stdout,
    image_id: u32,
}

impl Screen {
    fn open() -> io::Result<Self> {
        let mut screen = Self {
            output: io::stdout(),
            image_id: std::process::id().max(1),
        };
        terminal::enable_raw_mode()?;
        execute!(
            screen.output,
            terminal::EnterAlternateScreen,
            cursor::Hide,
            terminal::Clear(terminal::ClearType::All)
        )?;
        Ok(screen)
    }

    fn video_area() -> Area {
        let mut area = Window::current().area();
        area.height = area.height.saturating_sub(1).max(1);
        area
    }

    fn draw(&mut self, png: &[u8]) -> io::Result<()> {
        ffkitty::draw_image(&mut self.output, self.image_id, Self::video_area(), png)
    }

    fn status(&mut self, paused: bool) -> io::Result<()> {
        let row = Window::current().rows.saturating_sub(1);
        execute!(
            self.output,
            cursor::MoveTo(0, row),
            terminal::Clear(terminal::ClearType::CurrentLine)
        )?;
        if paused {
            write!(self.output, "\x1b[2m⏸ Paused · Space to resume\x1b[0m")?;
        }
        self.output.flush()
    }

    /// Handles keys for up to `timeout`.
    fn input(&mut self, timeout: Duration, player: &mut Player) -> Result<Option<Exit>> {
        let mut timeout = timeout;
        while event::poll(timeout)? {
            timeout = Duration::ZERO;
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    match command(key.code, key.modifiers) {
                        Some(Command::TogglePause) => {
                            let paused = player.toggle_pause();
                            self.status(paused)?;
                        }
                        Some(Command::Exit(exit)) => return Ok(Some(exit)),
                        None => {}
                    }
                }
                Event::Resize(..) => {
                    execute!(self.output, terminal::Clear(terminal::ClearType::All))?;
                    if let Some(png) = player.last_frame() {
                        self.draw(png)?;
                    }
                    self.status(player.paused())?;
                }
                _ => {}
            }
        }
        Ok(None)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = ffkitty::clear_image(&mut self.output, self.image_id);
        let _ = execute!(self.output, terminal::LeaveAlternateScreen, cursor::Show);
        let _ = terminal::disable_raw_mode();
    }
}

enum Command {
    TogglePause,
    Exit(Exit),
}

fn command(code: KeyCode, modifiers: KeyModifiers) -> Option<Command> {
    match code {
        KeyCode::Char('c') if modifiers.contains(KeyModifiers::CONTROL) => {
            Some(Command::Exit(Exit::Interrupted))
        }
        KeyCode::Char(' ') => Some(Command::TogglePause),
        KeyCode::Char('q') | KeyCode::Esc => Some(Command::Exit(Exit::Quit)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_playback_keys() {
        let none = KeyModifiers::NONE;
        assert!(matches!(
            command(KeyCode::Char(' '), none),
            Some(Command::TogglePause)
        ));
        assert!(matches!(
            command(KeyCode::Char('c'), KeyModifiers::CONTROL),
            Some(Command::Exit(Exit::Interrupted))
        ));
        assert!(matches!(
            command(KeyCode::Char('q'), none),
            Some(Command::Exit(Exit::Quit))
        ));
        assert!(command(KeyCode::Char('c'), none).is_none());
    }
}
