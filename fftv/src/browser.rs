use crate::favorites::Favorites;
use crate::memory::Memory;
use anyhow::Result;
use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ffkitty::{Area, Input, Options, Player, Poll};
use fftv::catalog::Channel;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, HighlightSpacing, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{DefaultTerminal, Frame, Terminal};
use std::ffi::OsString;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How often the interface wakes when nothing else is due.
const IDLE: Duration = Duration::from_millis(100);

pub fn browse(
    channels: Vec<Channel>,
    favorites: Favorites,
    memory: &Memory,
    options: Options,
    interrupted: &AtomicBool,
) -> Result<()> {
    let mut browser = Browser::new(channels, favorites);
    if let Some(key) = memory.last_channel.load() {
        browser.select_key(&key);
    }
    if let Some(width) = memory.list_width.load().and_then(|w| w.parse().ok()) {
        browser.list_width = clamp_width(width);
    }
    let mut session = Session::open()?;
    let mut playback: Option<Playback> = None;
    let image_id = std::process::id().max(1);
    let mut areas = HitAreas::default();
    let mut dirty = true;
    // Where the current frame is drawn; `None` forces the next draw.
    let mut placed: Option<Rect> = None;

    while !interrupted.load(Ordering::Relaxed) {
        if dirty {
            let state = playback.as_ref().map(Playback::state);
            session
                .terminal
                .draw(|frame| areas = browser.draw(frame, state.as_ref()))?;
            dirty = false;
        }

        let mut wait = IDLE;
        if let Some(playing) = &mut playback {
            let video = areas.video.filter(|area| !area.is_empty());
            if placed != video {
                if let (Some(area), Some(png)) = (video, playing.player.last_frame()) {
                    ffkitty::draw_image(session.backend(), image_id, cells(area), png)?;
                }
                placed = video;
            }
            match playing.player.poll() {
                Poll::Frame(png) => {
                    if let Some(area) = video {
                        ffkitty::draw_image(session.backend(), image_id, cells(area), png)?;
                    }
                    if !playing.started {
                        playing.started = true;
                        dirty = true;
                    }
                    wait = Duration::ZERO;
                }
                Poll::Wait(next) => wait = next.min(IDLE),
                Poll::Ended => {
                    let ended = playback.take().expect("playback is active");
                    browser.message = ended
                        .player
                        .finish()
                        .err()
                        .map(|error| format!("{}: {error:#}", ended.name));
                    browser.fullscreen = false;
                    ffkitty::clear_image(session.backend(), image_id)?;
                    placed = None;
                    dirty = true;
                }
            }
        }

        if !event::poll(wait)? {
            continue;
        }
        let action = match event::read()? {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                browser.key(key, areas.list.height)
            }
            Event::Mouse(mouse)
                if matches!(
                    mouse.kind,
                    MouseEventKind::Down(MouseButton::Left)
                        | MouseEventKind::Drag(MouseButton::Left)
                        | MouseEventKind::Up(MouseButton::Left)
                        | MouseEventKind::ScrollUp
                        | MouseEventKind::ScrollDown
                ) =>
            {
                browser.mouse(mouse, areas)
            }
            Event::Resize(..) => {
                // Resizing clears the screen, which removes the image.
                placed = None;
                Action::Continue
            }
            _ => continue,
        };
        dirty = true;
        match action {
            Action::Continue => {}
            Action::Exit => break,
            Action::Play => {
                let Some(channel) = browser.selected() else {
                    continue;
                };
                let name = channel.name.clone();
                let input = Input::Url(OsString::from(channel.url.as_str()));
                // Remembering is a convenience, so a failure must not stop playback.
                let _ = memory.last_channel.save(&channel.key);
                // Stop the old stream before the new one claims the audio device.
                drop(playback.take());
                ffkitty::clear_image(session.backend(), image_id)?;
                placed = None;
                browser.message = None;
                match Player::start(&input, options) {
                    Ok(player) => {
                        playback = Some(Playback {
                            player,
                            name,
                            started: false,
                        });
                    }
                    Err(error) => browser.message = Some(format!("{name}: {error:#}")),
                }
            }
            Action::TogglePause => {
                if let Some(playing) = &mut playback {
                    playing.player.toggle_pause();
                }
            }
            Action::Resized => {
                // Remembering is a convenience, so a failure is not reported.
                let _ = memory.list_width.save(&browser.list_width.to_string());
            }
            Action::ToggleFullscreen => {
                browser.fullscreen = playback.is_some() && !browser.fullscreen;
            }
        }
    }
    drop(playback);
    if let Some(channel) = browser.selected() {
        let _ = memory.last_channel.save(&channel.key);
    }
    ffkitty::clear_image(session.backend(), image_id)?;
    Ok(())
}

fn cells(area: Rect) -> Area {
    Area {
        x: area.x,
        y: area.y,
        width: area.width,
        height: area.height,
    }
}

struct Playback {
    player: Player,
    name: String,
    started: bool,
}

impl Playback {
    fn state(&self) -> NowPlaying {
        NowPlaying {
            name: self.name.clone(),
            started: self.started,
            paused: self.player.paused(),
        }
    }
}

/// What the player pane shows.
struct NowPlaying {
    name: String,
    started: bool,
    paused: bool,
}

struct Session {
    terminal: DefaultTerminal,
    active: bool,
}

impl Session {
    fn open() -> io::Result<Self> {
        let terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
        let mut session = Self {
            terminal,
            active: true,
        };
        enable_raw_mode()?;
        execute!(
            session.terminal.backend_mut(),
            EnterAlternateScreen,
            EnableMouseCapture,
            Hide,
            Clear(ClearType::All),
            MoveTo(0, 0)
        )?;
        Ok(session)
    }

    fn backend(&mut self) -> &mut CrosstermBackend<io::Stdout> {
        self.terminal.backend_mut()
    }

    fn leave(&mut self) -> io::Result<()> {
        let terminal = execute!(
            self.terminal.backend_mut(),
            DisableMouseCapture,
            LeaveAlternateScreen,
            Show
        );
        let raw_mode = disable_raw_mode();
        self.active = terminal.is_err() || raw_mode.is_err();
        terminal.and(raw_mode)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.active {
            let _ = self.leave();
        }
    }
}

#[derive(Clone, Copy, Default)]
struct HitAreas {
    list: Rect,
    favorites: Rect,
    /// Where video frames go, when the player pane is visible.
    video: Option<Rect>,
    /// The two border columns between the list and the player, and the
    /// area they divide, for dragging the divider.
    divider: Option<(u16, u16)>,
    split: Rect,
}

#[derive(Debug, PartialEq)]
enum Action {
    Continue,
    Exit,
    Play,
    TogglePause,
    ToggleFullscreen,
    /// The list width changed and should be remembered.
    Resized,
}

/// The channel list's default share of the width, in percent.
const LIST_WIDTH: u16 = 30;
const LIST_WIDTH_RANGE: std::ops::RangeInclusive<u16> = 15..=70;
const RESIZE_STEP: u16 = 5;

fn clamp_width(percent: u16) -> u16 {
    percent.clamp(*LIST_WIDTH_RANGE.start(), *LIST_WIDTH_RANGE.end())
}

struct Browser {
    channels: Vec<Channel>,
    favorites: Favorites,
    favorites_only: bool,
    query: String,
    /// Whether typing goes into the search box.
    searching: bool,
    /// Whether the video fills the terminal.
    fullscreen: bool,
    /// The channel list's share of the width, in percent.
    list_width: u16,
    /// Whether the divider is being dragged.
    resizing: bool,
    visible: Vec<usize>,
    list: ListState,
    last_click: Option<(usize, Instant)>,
    message: Option<String>,
}

impl Browser {
    fn new(channels: Vec<Channel>, favorites: Favorites) -> Self {
        let mut browser = Self {
            channels,
            favorites,
            favorites_only: false,
            query: String::new(),
            searching: false,
            fullscreen: false,
            list_width: LIST_WIDTH,
            resizing: false,
            visible: Vec::new(),
            list: ListState::default(),
            last_click: None,
            message: None,
        };
        browser.filter(None);
        browser
    }

    fn selected(&self) -> Option<&Channel> {
        let index = *self.visible.get(self.list.selected()?)?;
        self.channels.get(index)
    }

    /// Selects the channel with `key` if it is in the list, keeping the
    /// first channel selected otherwise.
    fn select_key(&mut self, key: &str) {
        if let Some(index) = self.channels.iter().position(|channel| channel.key == key) {
            self.filter(Some(index));
        }
    }

    fn filter(&mut self, preserve: Option<usize>) {
        let query = self.query.trim().to_lowercase();
        self.visible.clear();
        self.visible.extend(
            self.channels
                .iter()
                .enumerate()
                .filter_map(|(index, channel)| {
                    ((!self.favorites_only || self.favorites.contains(&channel.key))
                        && channel.matches(&query))
                    .then_some(index)
                }),
        );
        let selected =
            preserve.and_then(|index| self.visible.iter().position(|&entry| entry == index));
        self.list = ListState::default()
            .with_selected(selected.or((!self.visible.is_empty()).then_some(0)));
        self.last_click = None;
    }

    fn move_selection(&mut self, amount: isize) {
        if let Some(index) = self.list.selected() {
            let next = index
                .saturating_add_signed(amount)
                .min(self.visible.len().saturating_sub(1));
            self.list.select(Some(next));
        }
        self.last_click = None;
    }

    fn toggle_view(&mut self) {
        self.favorites_only = !self.favorites_only;
        let selected = self
            .list
            .selected()
            .and_then(|index| self.visible.get(index).copied());
        self.filter(selected);
    }

    fn toggle_favorite(&mut self) {
        let Some(selection) = self
            .list
            .selected()
            .and_then(|index| self.visible.get(index).copied())
        else {
            return;
        };
        let result = self.favorites.toggle(&self.channels[selection].key);
        self.message = result.err().map(|error| format!("{error:#}"));
        if self.favorites_only {
            self.filter(Some(selection));
        }
    }

    fn key(&mut self, key: KeyEvent, list_height: u16) -> Action {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let page = list_height.max(1) as isize;
        // Keys that work the same while browsing and searching.
        match (key.code, control) {
            (KeyCode::Char('c'), true) => return Action::Exit,
            (KeyCode::Char('f'), true) => self.toggle_favorite(),
            (KeyCode::Tab | KeyCode::BackTab, _) => self.toggle_view(),
            (KeyCode::Up, _) => self.move_selection(-1),
            (KeyCode::Down, _) => self.move_selection(1),
            (KeyCode::PageUp, _) => self.move_selection(-page),
            (KeyCode::PageDown, _) => self.move_selection(page),
            (KeyCode::Esc, _) => return self.back(),
            _ if self.searching => self.search_key(key),
            (KeyCode::Enter, _) => return Action::Play,
            (KeyCode::Char(' '), _) => return Action::TogglePause,
            (KeyCode::Char('f'), _) => return Action::ToggleFullscreen,
            (KeyCode::Char('/'), _) => {
                self.searching = true;
                self.fullscreen = false;
            }
            (KeyCode::Char('<'), _) => return self.resize(-(RESIZE_STEP as i16)),
            (KeyCode::Char('>'), _) => return self.resize(RESIZE_STEP as i16),
            (KeyCode::Char('q'), _) => return Action::Exit,
            _ => {}
        }
        Action::Continue
    }

    fn resize(&mut self, by: i16) -> Action {
        let width = clamp_width(self.list_width.saturating_add_signed(by));
        if width == self.list_width {
            return Action::Continue;
        }
        self.list_width = width;
        Action::Resized
    }

    /// Esc steps back one level: full screen, then search, then the query,
    /// and finally quits.
    fn back(&mut self) -> Action {
        if self.fullscreen {
            self.fullscreen = false;
        } else if self.searching {
            self.searching = false;
        } else if !self.query.is_empty() {
            self.query.clear();
            self.filter(None);
        } else {
            return Action::Exit;
        }
        Action::Continue
    }

    fn search_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Enter => self.searching = false,
            KeyCode::Backspace => {
                self.query.pop();
                self.filter(None);
            }
            KeyCode::Char(character)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.query.push(character);
                self.filter(None);
            }
            _ => {}
        }
    }

    fn mouse(&mut self, mouse: MouseEvent, areas: HitAreas) -> Action {
        let position = Position::new(mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left)
                if areas.divider.is_some_and(|(left, right)| {
                    (left..=right).contains(&mouse.column) && areas.split.contains(position)
                }) =>
            {
                self.resizing = true;
            }
            MouseEventKind::Drag(MouseButton::Left) if self.resizing && areas.split.width > 0 => {
                // The dragged column becomes the list's right border.
                let columns = u32::from(mouse.column.saturating_sub(areas.split.x)) + 1;
                let percent = (columns * 100 + u32::from(areas.split.width) / 2)
                    / u32::from(areas.split.width);
                self.list_width = clamp_width(percent as u16);
            }
            MouseEventKind::Up(MouseButton::Left) if self.resizing => {
                self.resizing = false;
                return Action::Resized;
            }
            MouseEventKind::Down(MouseButton::Left)
                if areas.video.is_some_and(|video| video.contains(position)) =>
            {
                return Action::TogglePause;
            }
            MouseEventKind::Down(MouseButton::Left) if areas.favorites.contains(position) => {
                self.toggle_view()
            }
            MouseEventKind::ScrollUp if areas.list.contains(position) => self.move_selection(-3),
            MouseEventKind::ScrollDown if areas.list.contains(position) => self.move_selection(3),
            MouseEventKind::Down(MouseButton::Left) if areas.list.contains(position) => {
                let row = self.list.offset() + usize::from(mouse.row - areas.list.y);
                if let Some(&channel) = self.visible.get(row) {
                    self.list.select(Some(row));
                    if (2..4).contains(&(mouse.column - areas.list.x)) {
                        self.last_click = None;
                        self.toggle_favorite();
                    } else {
                        let now = Instant::now();
                        let previous = self.last_click.replace((channel, now));
                        if previous.is_some_and(|(id, time)| {
                            id == channel && now.duration_since(time) <= Duration::from_millis(400)
                        }) {
                            self.last_click = None;
                            return Action::Play;
                        }
                    }
                }
            }
            _ => {}
        }
        Action::Continue
    }

    fn draw(&mut self, frame: &mut Frame, playing: Option<&NowPlaying>) -> HitAreas {
        if self.fullscreen && playing.is_some() {
            return self.draw_fullscreen(frame, playing);
        }
        let [main, footer] =
            Layout::vertical([Constraint::Min(1), Constraint::Length(2)]).areas(frame.area());
        let [left, right] =
            Layout::horizontal([Constraint::Percentage(self.list_width), Constraint::Fill(1)])
                .areas(main);
        let [top, body] = Layout::vertical([Constraint::Length(3), Constraint::Min(1)]).areas(left);
        let [search, favorites] =
            Layout::horizontal([Constraint::Min(10), Constraint::Length(15)]).areas(top);

        let (query, search_block) = if self.searching {
            (
                Line::from(vec![Span::raw(&self.query), "▏".cyan()]),
                Block::bordered()
                    .title(" Search ")
                    .border_style(Style::default().fg(Color::Cyan)),
            )
        } else if self.query.is_empty() {
            (
                Line::from("Press / to search".dim()),
                Block::bordered().title(" Search "),
            )
        } else {
            (
                Line::from(self.query.as_str()),
                Block::bordered().title(" Search "),
            )
        };
        frame.render_widget(Paragraph::new(query).block(search_block), search);
        let favorite_button = if self.favorites_only {
            "★ Favorites".yellow().bold()
        } else {
            "☆ Favorites".dim()
        };
        frame.render_widget(
            Paragraph::new(favorite_button)
                .centered()
                .block(Block::bordered()),
            favorites,
        );

        let channels = self.visible.iter().map(|&index| {
            let channel = &self.channels[index];
            let star = if self.favorites.contains(&channel.key) {
                "★ ".yellow()
            } else {
                "☆ ".dim()
            };
            ListItem::new(Line::from(vec![
                star,
                Span::raw(&channel.name),
                "  ".into(),
                channel.group.as_str().dim(),
            ]))
        });
        let channel_block = Block::bordered().title(format!(" Channels · {} ", self.visible.len()));
        let list = channel_block.inner(body);
        if self.visible.is_empty() {
            frame.render_widget(
                Paragraph::new("No matching channels".dim()).block(channel_block),
                body,
            );
        } else {
            let channels = List::new(channels)
                .block(channel_block)
                .highlight_symbol("› ")
                .highlight_spacing(HighlightSpacing::Always)
                .highlight_style(
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                );
            frame.render_stateful_widget(channels, body, &mut self.list);
        }

        let video = self.draw_player(frame, right, playing);
        let help = self.message.as_deref().map_or_else(
            || {
                if self.searching {
                    "Type to search · ↑↓ Select · Enter or Esc Done".dim()
                } else {
                    "↑↓ Select · Enter Play · Space Pause · f Full screen · / Search · < > Resize · Tab Favorites · Ctrl+F ★ · q Quit".dim()
                }
            },
            |message| message.yellow(),
        );
        frame.render_widget(Paragraph::new(help).wrap(Wrap { trim: true }), footer);
        HitAreas {
            list,
            favorites,
            video,
            divider: Some((left.right().saturating_sub(1), right.x)),
            split: main,
        }
    }

    /// Draws the player pane and returns where video frames go.
    fn draw_player(
        &self,
        frame: &mut Frame,
        area: Rect,
        playing: Option<&NowPlaying>,
    ) -> Option<Rect> {
        let Some(playing) = playing else {
            let block = Block::bordered().title(" Player ");
            let hint = Paragraph::new("Select a channel and press Enter".dim())
                .centered()
                .block(block);
            frame.render_widget(hint, area);
            return None;
        };
        let state = if playing.paused { "⏸" } else { "▶" };
        let block = Block::bordered()
            .title(format!(" {state} {} ", playing.name))
            .border_style(Style::default().fg(Color::Cyan));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if !playing.started {
            let [_, middle, _] = Layout::vertical([
                Constraint::Fill(1),
                Constraint::Length(1),
                Constraint::Fill(1),
            ])
            .areas(inner);
            frame.render_widget(Paragraph::new("Connecting…".dim()).centered(), middle);
        }
        Some(inner)
    }

    fn draw_fullscreen(&self, frame: &mut Frame, playing: Option<&NowPlaying>) -> HitAreas {
        let [video, status] =
            Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(frame.area());
        let line = match playing {
            Some(playing) if playing.paused => {
                format!(
                    "⏸ {} · Space Resume · f or Esc Exit full screen",
                    playing.name
                )
            }
            Some(playing) => format!(
                "▶ {} · Space Pause · f or Esc Exit full screen",
                playing.name
            ),
            None => String::new(),
        };
        frame.render_widget(Paragraph::new(line.dim()), status);
        HitAreas {
            video: Some(video),
            ..HitAreas::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    fn browser(directory: &tempfile::TempDir) -> Result<Browser> {
        let playlist = directory.path().join("test.m3u");
        std::fs::write(
            &playlist,
            "#EXTM3U\n#EXTINF:-1,First\nhttps://example.test/1\n#EXTINF:-1,Second\nhttps://example.test/2\n",
        )?;
        let channels = fftv::catalog::load_m3u(&playlist.to_string_lossy())?;
        let favorites = Favorites::open(Some(directory.path().join("favorites.json")))?;
        Ok(Browser::new(channels, favorites))
    }

    fn press(browser: &mut Browser, code: KeyCode) -> Action {
        browser.key(KeyEvent::new(code, KeyModifiers::NONE), 10)
    }

    fn playing(paused: bool) -> NowPlaying {
        NowPlaying {
            name: "First".into(),
            started: true,
            paused,
        }
    }

    #[test]
    fn mouse_scrolls_stars_filters_and_plays_a_channel() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let mut browser = browser(&directory)?;
        let mut terminal = Terminal::new(TestBackend::new(80, 24))?;
        let mut areas = HitAreas::default();
        terminal.draw(|frame| areas = browser.draw(frame, None))?;

        let event = |kind, column, row| MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };
        let left = MouseEventKind::Down(MouseButton::Left);
        browser.mouse(
            event(MouseEventKind::ScrollDown, areas.list.x, areas.list.y),
            areas,
        );
        assert_eq!(browser.selected().unwrap().name, "Second");
        browser.mouse(event(left, areas.list.x + 2, areas.list.y), areas);
        browser.mouse(event(left, areas.favorites.x, areas.favorites.y), areas);
        assert_eq!(browser.visible.len(), 1);
        assert_eq!(browser.selected().unwrap().name, "First");

        let channel = event(left, areas.list.x + 5, areas.list.y);
        assert_eq!(browser.mouse(channel, areas), Action::Continue);
        assert_eq!(browser.mouse(channel, areas), Action::Play);
        Ok(())
    }

    #[test]
    fn list_width_changes_with_keys_and_by_dragging_the_divider() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let mut browser = browser(&directory)?;
        let mut terminal = Terminal::new(TestBackend::new(100, 30))?;
        let mut areas = HitAreas::default();
        let now = playing(false);
        terminal.draw(|frame| areas = browser.draw(frame, Some(&now)))?;
        // The list takes 30% by default, and the player the rest.
        assert_eq!(areas.divider, Some((29, 30)));
        assert_eq!(areas.video.unwrap().x, 31);

        assert_eq!(press(&mut browser, KeyCode::Char('>')), Action::Resized);
        assert_eq!(browser.list_width, 35);
        for _ in 0..10 {
            press(&mut browser, KeyCode::Char('<'));
        }
        assert_eq!(browser.list_width, 15);
        assert_eq!(press(&mut browser, KeyCode::Char('<')), Action::Continue);

        terminal.draw(|frame| areas = browser.draw(frame, Some(&now)))?;
        let (border, _) = areas.divider.unwrap();
        let mouse = |kind, column| MouseEvent {
            kind,
            column,
            row: 10,
            modifiers: KeyModifiers::NONE,
        };
        let left = MouseButton::Left;
        assert_eq!(
            browser.mouse(mouse(MouseEventKind::Down(left), border), areas),
            Action::Continue
        );
        browser.mouse(mouse(MouseEventKind::Drag(left), 49), areas);
        assert_eq!(browser.list_width, 50);
        browser.mouse(mouse(MouseEventKind::Drag(left), 95), areas);
        assert_eq!(browser.list_width, 70);
        assert_eq!(
            browser.mouse(mouse(MouseEventKind::Up(left), 95), areas),
            Action::Resized
        );
        // Without a drag in progress, a drag event changes nothing.
        browser.mouse(mouse(MouseEventKind::Drag(left), 20), areas);
        assert_eq!(browser.list_width, 70);
        Ok(())
    }

    #[test]
    fn reopens_on_the_remembered_channel() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let mut browser = browser(&directory)?;
        let second = browser.channels[1].key.clone();
        browser.select_key(&second);
        assert_eq!(browser.selected().unwrap().name, "Second");
        browser.select_key("gone");
        assert_eq!(browser.selected().unwrap().name, "Second");
        Ok(())
    }

    #[test]
    fn letters_are_shortcuts_until_slash_starts_a_search() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let mut browser = browser(&directory)?;
        assert_eq!(press(&mut browser, KeyCode::Char(' ')), Action::TogglePause);
        assert_eq!(
            press(&mut browser, KeyCode::Char('f')),
            Action::ToggleFullscreen
        );
        assert_eq!(press(&mut browser, KeyCode::Enter), Action::Play);
        assert!(browser.query.is_empty());

        press(&mut browser, KeyCode::Char('/'));
        for character in "sec f".chars() {
            assert_eq!(
                press(&mut browser, KeyCode::Char(character)),
                Action::Continue
            );
        }
        assert_eq!(browser.query, "sec f");
        assert_eq!(press(&mut browser, KeyCode::Enter), Action::Continue);
        assert!(!browser.searching);
        assert_eq!(press(&mut browser, KeyCode::Char('q')), Action::Exit);
        Ok(())
    }

    #[test]
    fn escape_steps_back_one_level_at_a_time() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let mut browser = browser(&directory)?;
        press(&mut browser, KeyCode::Char('/'));
        press(&mut browser, KeyCode::Char('s'));
        browser.fullscreen = true;

        assert_eq!(press(&mut browser, KeyCode::Esc), Action::Continue);
        assert!(!browser.fullscreen && browser.searching);
        assert_eq!(press(&mut browser, KeyCode::Esc), Action::Continue);
        assert!(!browser.searching);
        assert_eq!(browser.query, "s");
        assert_eq!(press(&mut browser, KeyCode::Esc), Action::Continue);
        assert!(browser.query.is_empty());
        assert_eq!(press(&mut browser, KeyCode::Esc), Action::Exit);
        Ok(())
    }

    #[test]
    fn video_sits_beside_the_list_or_fills_the_screen() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let mut browser = browser(&directory)?;
        let mut terminal = Terminal::new(TestBackend::new(100, 30))?;
        let mut areas = HitAreas::default();

        terminal.draw(|frame| areas = browser.draw(frame, None))?;
        assert_eq!(areas.video, None);

        let now = playing(false);
        terminal.draw(|frame| areas = browser.draw(frame, Some(&now)))?;
        let video = areas.video.unwrap();
        assert!(video.x > areas.list.right());
        assert_eq!(video.right(), 99);

        browser.fullscreen = true;
        terminal.draw(|frame| areas = browser.draw(frame, Some(&now)))?;
        assert_eq!(areas.video, Some(Rect::new(0, 0, 100, 29)));
        assert_eq!(areas.list, Rect::default());
        Ok(())
    }
}
