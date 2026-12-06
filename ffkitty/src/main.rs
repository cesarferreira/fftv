use anyhow::{Context, Result, ensure};
use clap::Parser;
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
    MouseButton, MouseEventKind,
};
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
    /// The status line as last drawn, so it is only redrawn when it changes.
    drawn: String,
    /// Where the seek bar is on the status line: first column and width.
    bar: Option<(u16, u16)>,
    /// The position being dragged to; the seek happens when the button is released.
    scrub: Option<Duration>,
    /// Why the last seek failed.
    note: Option<String>,
}

impl Screen {
    fn open() -> io::Result<Self> {
        let mut screen = Self {
            output: io::stdout(),
            image_id: std::process::id().max(1),
            drawn: String::new(),
            bar: None,
            scrub: None,
            note: None,
        };
        terminal::enable_raw_mode()?;
        execute!(
            screen.output,
            terminal::EnterAlternateScreen,
            EnableMouseCapture,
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

    /// Draws `⏸ 1:23 ━━━●─── 1:42:10` on the last row, without the bar when
    /// the length is unknown.
    fn status(&mut self, player: &Player) -> io::Result<()> {
        let (cols, rows) = terminal::size()?;
        let shown = self.scrub.unwrap_or_else(|| player.position());
        let icon = if player.paused() { "⏸" } else { "▶" };
        let mut line = format!("{icon} {}", clock(shown));
        self.bar = None;
        if let Some(total) = player.duration() {
            let total_text = clock(total);
            let start = line.chars().count() + 1;
            let width =
                (usize::from(cols)).saturating_sub(start + 1 + total_text.chars().count() + 1);
            if width >= 8 {
                let fraction = (shown.as_secs_f64() / total.as_secs_f64()).clamp(0.0, 1.0);
                let at = (fraction * (width - 1) as f64).round() as usize;
                let bar: String = (0..width)
                    .map(|i| match i.cmp(&at) {
                        std::cmp::Ordering::Less => '━',
                        std::cmp::Ordering::Equal => '●',
                        std::cmp::Ordering::Greater => '─',
                    })
                    .collect();
                line = format!("{line} {bar} {total_text}");
                self.bar = Some((start as u16, width as u16));
            }
        }
        if let Some(note) = &self.note {
            line = format!("{line}  {note}");
        }
        if line == self.drawn {
            return Ok(());
        }
        execute!(
            self.output,
            cursor::MoveTo(0, rows.saturating_sub(1)),
            terminal::Clear(terminal::ClearType::CurrentLine)
        )?;
        write!(self.output, "\x1b[2m{line}\x1b[0m")?;
        self.output.flush()?;
        self.drawn = line;
        Ok(())
    }

    fn seek(&mut self, player: &mut Player, forward: bool, by: Duration) {
        self.note = player.seek_by(forward, by).err().map(|e| format!("{e:#}"));
    }

    /// The position under a click on the seek bar.
    fn bar_position(&self, player: &Player, column: u16, row: u16) -> Option<Duration> {
        let (start, width) = self.bar?;
        let total = player.duration()?;
        let on_row = row == terminal::size().ok()?.1.saturating_sub(1);
        (on_row || self.scrub.is_some()).then(|| {
            let offset = column.saturating_sub(start).min(width - 1);
            total.mul_f64(f64::from(offset) / f64::from(width - 1))
        })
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
                            player.toggle_pause();
                        }
                        Some(Command::Seek(forward, by)) => self.seek(player, forward, by),
                        Some(Command::Exit(exit)) => return Ok(Some(exit)),
                        None => {}
                    }
                }
                Event::Resize(..) => {
                    execute!(self.output, terminal::Clear(terminal::ClearType::All))?;
                    if let Some(png) = player.last_frame() {
                        self.draw(png)?;
                    }
                    self.drawn.clear();
                }
                Event::Mouse(mouse) => {
                    let position = self.bar_position(player, mouse.column, mouse.row);
                    match (mouse.kind, position) {
                        (MouseEventKind::Down(MouseButton::Left), Some(to))
                        | (MouseEventKind::Drag(MouseButton::Left), Some(to)) => {
                            self.scrub = Some(to);
                        }
                        (MouseEventKind::Up(MouseButton::Left), _) => {
                            if let Some(to) = self.scrub.take() {
                                self.note = player.seek_to(to).err().map(|e| format!("{e:#}"));
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        self.status(player)?;
        Ok(None)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = ffkitty::clear_image(&mut self.output, self.image_id);
        let _ = execute!(
            self.output,
            DisableMouseCapture,
            terminal::LeaveAlternateScreen,
            cursor::Show
        );
        let _ = terminal::disable_raw_mode();
    }
}

enum Command {
    TogglePause,
    /// Forward or back, by this much.
    Seek(bool, Duration),
    Exit(Exit),
}

/// `1:23` or, from an hour up, `1:02:03`.
fn clock(time: Duration) -> String {
    let secs = time.as_secs();
    match secs / 3600 {
        0 => format!("{}:{:02}", secs / 60, secs % 60),
        hours => format!("{hours}:{:02}:{:02}", secs / 60 % 60, secs % 60),
    }
}

fn command(code: KeyCode, modifiers: KeyModifiers) -> Option<Command> {
    match code {
        KeyCode::Char('c') if modifiers.contains(KeyModifiers::CONTROL) => {
            Some(Command::Exit(Exit::Interrupted))
        }
        KeyCode::Char(' ') => Some(Command::TogglePause),
        KeyCode::Left | KeyCode::Right => {
            let by = if modifiers.contains(KeyModifiers::SHIFT) {
                60
            } else {
                10
            };
            Some(Command::Seek(
                code == KeyCode::Right,
                Duration::from_secs(by),
            ))
        }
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
        let by = |code, modifiers| match command(code, modifiers) {
            Some(Command::Seek(forward, by)) => Some((forward, by.as_secs())),
            _ => None,
        };
        assert_eq!(by(KeyCode::Left, none), Some((false, 10)));
        assert_eq!(by(KeyCode::Right, none), Some((true, 10)));
        assert_eq!(by(KeyCode::Right, KeyModifiers::SHIFT), Some((true, 60)));
    }

    #[test]
    fn formats_a_clock() {
        assert_eq!(clock(Duration::from_secs(75)), "1:15");
        assert_eq!(clock(Duration::from_secs(3723)), "1:02:03");
    }
}
