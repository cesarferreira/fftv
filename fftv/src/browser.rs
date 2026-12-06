use crate::favorites::Favorites;
use crate::guides::{Guides, unix_now};
use crate::memory::Memory;
use crate::playback::{NowPlaying, Playback, Target};
use crate::posters::Posters;
use crate::view::{Status, View};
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
use ffkitty::{Area, Options, Poll};
use fftv::catalog::{self, Channel, Kind};
use fftv::xtream::{EpgProgramme, XtreamClient};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, HighlightSpacing, List, ListItem, ListState, Paragraph, Wrap,
};
use ratatui::{DefaultTerminal, Frame, Terminal};
use std::cell::Cell;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::{Duration, Instant};

/// How often the interface wakes when nothing else is due.
const IDLE: Duration = Duration::from_millis(100);
/// How long the visible rows must hold still before their guides load.
const SETTLE: Duration = Duration::from_millis(250);
const ACCENT: Color = Color::Cyan;
const SELECTED_BG: Color = Color::Indexed(236);
const SEEK: Duration = Duration::from_secs(10);
const SEEK_FAR: Duration = Duration::from_secs(60);

/// Results from background threads.
pub(crate) enum Msg {
    Library(Kind, Result<Vec<Channel>>),
    Episodes(String, Result<Vec<Channel>>),
    /// A guide, or `None` when it could not be fetched.
    Guide(u64, Option<Vec<EpgProgramme>>),
    /// A decoded poster, or `None` when it could not be fetched.
    Poster(String, Option<Vec<u8>>),
}

pub fn browse(
    channels: Vec<Channel>,
    client: Option<Arc<XtreamClient>>,
    favorites: Favorites,
    memory: &Memory,
    options: Options,
    posters: bool,
    interrupted: &AtomicBool,
) -> Result<()> {
    let (tx, rx) = mpsc::channel();
    let mut browser = Browser::new(channels, client, favorites, tx);
    browser.start_loading(posters);
    if let Some(key) = memory.last_channel.load()
        && !browser.select_key(&key)
    {
        browser.pending_key = Some(key);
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
    let mut queued: Option<Action> = None;
    let poster_id = image_id.wrapping_add(1);
    let mut poster_placed: Option<(Rect, String)> = None;

    while !interrupted.load(Ordering::Relaxed) {
        while let Ok(msg) = rx.try_recv() {
            browser.receive(msg);
            dirty = true;
        }
        dirty |= browser.fetch_guides(areas.list.height);
        browser.fetch_poster();
        // The clock and progress bar move without any input.
        if playback
            .as_ref()
            .is_some_and(|p| p.started && !p.player.paused())
        {
            dirty |= browser.clock_tick.elapsed() >= Duration::from_secs(1);
        }
        if dirty {
            browser.clock_tick = Instant::now();
            let state = playback
                .as_ref()
                .map(|p| p.state(p.target.stream_id.and_then(|id| browser.guides.current(id))));
            session
                .terminal
                .draw(|frame| areas = browser.draw(frame, state.as_ref()))?;
            dirty = false;
            let poster = browser
                .poster_shown()
                .map(|(rect, url)| (rect, url.to_owned()));
            if poster != poster_placed {
                ffkitty::clear_image(session.backend(), poster_id)?;
                if let Some((rect, url)) = &poster
                    && let Some(png) = browser.posters.png(url)
                {
                    ffkitty::draw_image(session.backend(), poster_id, cells(*rect), png)?;
                }
                poster_placed = poster;
            }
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
                        playing.since = Some(Instant::now());
                        dirty = true;
                    }
                    wait = Duration::ZERO;
                }
                Poll::Wait(next) => wait = next.min(IDLE),
                Poll::Ended => {
                    let ended = playback.take().expect("playback is active");
                    let (kind, name, key) = (
                        ended.target.kind,
                        ended.target.name.clone(),
                        ended.target.key.clone(),
                    );
                    let result = ended.player.finish();
                    browser.fullscreen = false;
                    ffkitty::clear_image(session.backend(), image_id)?;
                    placed = None;
                    dirty = true;
                    match result {
                        // Binge: roll into the next episode.
                        Ok(()) if kind == Kind::Episode && browser.next_episode(&key) => {
                            browser.fullscreen = ended.fullscreen;
                            queued = Some(Action::Play);
                        }
                        Ok(()) => browser.message = None,
                        Err(error) => browser.message = Some(format!("{name}: {error:#}")),
                    }
                }
            }
        }

        let action = if let Some(action) = queued.take() {
            action
        } else {
            if !event::poll(wait)? {
                continue;
            }
            match event::read()? {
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
                    poster_placed = None;
                    Action::Continue
                }
                _ => continue,
            }
        };
        dirty = true;
        match action {
            Action::Continue => {}
            Action::Exit => break,
            Action::Play => {
                let Some(channel) = browser.selected() else {
                    continue;
                };
                let target = Target::of(channel);
                // Remembering is a convenience, so a failure must not stop playback.
                let _ = memory.last_channel.save(&channel.key);
                if let Some(id) = target.stream_id {
                    browser.guides.want(id);
                }
                // Stop the old stream before the new one claims the audio device.
                drop(playback.take());
                ffkitty::clear_image(session.backend(), image_id)?;
                placed = None;
                browser.message = None;
                let first =
                    Playback::start(target.clone(), Duration::ZERO, options, browser.fullscreen);
                playback = match first {
                    Ok(started) => Some(started),
                    // Most often there is no audio device: play without sound.
                    Err(error) if !options.mute => {
                        let silent = Options {
                            mute: true,
                            ..options
                        };
                        match Playback::start(target, Duration::ZERO, silent, browser.fullscreen) {
                            Ok(started) => {
                                browser.message = Some(
                                    "No audio output; playing without sound (--mute hides this)"
                                        .into(),
                                );
                                Some(started)
                            }
                            Err(_) => {
                                browser.message = Some(format!("{error:#}"));
                                None
                            }
                        }
                    }
                    Err(error) => {
                        browser.message = Some(format!("{error:#}"));
                        None
                    }
                };
            }
            Action::TogglePause => {
                if let Some(playing) = &mut playback {
                    playing.toggle_pause();
                }
            }
            Action::Seek(forward, by) => {
                if let Some(playing) = playback.take() {
                    playback = playing.seek(forward, by, &mut browser.message);
                    placed = None;
                    if playback.is_none() {
                        ffkitty::clear_image(session.backend(), image_id)?;
                    }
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
    ffkitty::clear_image(session.backend(), poster_id)?;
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
    /// Jump forward (`true`) or back by this much.
    Seek(bool, Duration),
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
    /// Live, Movies and Series, in that order; sections a source lacks
    /// are absent or hidden.
    tabs: Vec<View>,
    active: usize,
    /// The episodes of an opened series, shown over the Series tab.
    drill: Option<View>,
    favorites: Favorites,
    client: Option<Arc<XtreamClient>>,
    tx: Sender<Msg>,
    guides: Guides,
    posters: Posters,
    /// The poster URL last selected and since when, to wait for scrolling to stop.
    poster_wanted: Option<(String, Instant)>,
    /// Where the selected poster is drawn this frame.
    poster_at: Cell<Option<Rect>>,
    /// A remembered entry in a section that was still loading at startup.
    pending_key: Option<String>,
    /// Whether the user has moved or clicked, so a late load must not jump away.
    interacted: bool,
    /// The rows last seen and when they last changed, to wait for scrolling to stop.
    viewport: (usize, usize, Instant),
    clock_tick: Instant,
    /// Whether typing goes into the search box.
    searching: bool,
    /// Whether the video fills the terminal.
    fullscreen: bool,
    /// The channel list's share of the width, in percent.
    list_width: u16,
    /// Whether the divider is being dragged.
    resizing: bool,
    tab_hits: Vec<(Rect, usize)>,
    last_click: Option<(usize, Instant)>,
    message: Option<String>,
}

impl Browser {
    fn new(
        channels: Vec<Channel>,
        client: Option<Arc<XtreamClient>>,
        favorites: Favorites,
        tx: Sender<Msg>,
    ) -> Self {
        let mut live = Vec::new();
        let mut movies = Vec::new();
        let mut series = Vec::new();
        for channel in channels {
            match channel.kind {
                Kind::Live => live.push(channel),
                Kind::Movie => movies.push(channel),
                Kind::Series | Kind::Episode => series.push(channel),
            }
        }
        // A provider's other sections load in the background.
        let mut tabs = vec![View::new("Live", Kind::Live, live, Status::Ready)];
        for (title, kind, items) in [
            ("Movies", Kind::Movie, movies),
            ("Series", Kind::Series, series),
        ] {
            if client.is_some() || !items.is_empty() {
                let status = if client.is_some() {
                    Status::Loading
                } else {
                    Status::Ready
                };
                tabs.push(View::new(title, kind, items, status));
            }
        }
        let mut browser = Self {
            tabs,
            active: 0,
            drill: None,
            favorites,
            client,
            tx,
            guides: Guides::disabled(),
            posters: Posters::disabled(),
            poster_wanted: None,
            poster_at: Cell::new(None),
            pending_key: None,
            interacted: false,
            viewport: (0, 0, Instant::now()),
            clock_tick: Instant::now(),
            searching: false,
            fullscreen: false,
            list_width: LIST_WIDTH,
            resizing: false,
            tab_hits: Vec::new(),
            last_click: None,
            message: None,
        };
        for index in 0..browser.tabs.len() {
            browser.tabs[index].filter(&browser.favorites, None);
        }
        // A playlist with only movies should not open on an empty Live tab.
        if browser.tabs[0].items.is_empty() {
            browser.active = browser
                .tabs
                .iter()
                .position(|t| !t.items.is_empty())
                .unwrap_or(0);
        }
        browser
    }

    /// Starts everything that loads in the background: the provider's movies
    /// and series, and the pool that fetches programme guides.
    fn start_loading(&mut self, posters: bool) {
        let Some(client) = self.client.clone() else {
            return;
        };
        for kind in [Kind::Movie, Kind::Series] {
            let (client, tx) = (Arc::clone(&client), self.tx.clone());
            thread::spawn(move || {
                let result = match kind {
                    Kind::Movie => catalog::load_movies(&client),
                    _ => catalog::load_series(&client),
                };
                let _ = tx.send(Msg::Library(kind, result));
            });
        }
        self.guides = Guides::start(&client, &self.tx);
        if posters {
            self.posters = Posters::start(&self.tx);
        }
    }

    fn receive(&mut self, msg: Msg) {
        match msg {
            Msg::Library(kind, result) => {
                let Some(index) = self.tabs.iter().position(|tab| tab.kind == kind) else {
                    return;
                };
                let tab = &mut self.tabs[index];
                tab.status = Status::Ready;
                match result {
                    Ok(items) => {
                        tab.items = items;
                        tab.filter(&self.favorites, None);
                    }
                    // Not every provider offers every section.
                    Err(error) => {
                        self.message = Some(format!("{}: {error:#}", tab.title));
                    }
                }
                if self.tabs[self.active].items.is_empty()
                    && matches!(self.tabs[self.active].status, Status::Ready)
                {
                    self.active = 0;
                }
                // Reopen on a movie remembered from last time, unless the user has moved on.
                if let (false, Some(key)) = (self.interacted, self.pending_key.clone())
                    && self.select_key(&key)
                {
                    self.pending_key = None;
                }
            }
            Msg::Episodes(key, result) => {
                let Some(drill) = self.drill.as_mut().filter(|d| d.key == key) else {
                    return;
                };
                drill.status = Status::Ready;
                match result {
                    Ok(items) => {
                        drill.items = items;
                        drill.filter(&self.favorites, None);
                    }
                    Err(error) => {
                        self.message = Some(format!("{error:#}"));
                        self.drill = None;
                    }
                }
            }
            Msg::Guide(id, listings) => self.guides.receive(id, listings),
            Msg::Poster(url, png) => self.posters.receive(&url, png),
        }
    }

    /// Tabs worth showing: loaded ones with entries, and those still loading.
    fn shown_tabs(&self) -> Vec<usize> {
        (0..self.tabs.len())
            .filter(|&i| {
                let tab = &self.tabs[i];
                !tab.items.is_empty() || matches!(tab.status, Status::Loading) || i == self.active
            })
            .collect()
    }

    fn view(&self) -> &View {
        self.drill.as_ref().unwrap_or(&self.tabs[self.active])
    }

    fn view_mut(&mut self) -> &mut View {
        self.drill.as_mut().unwrap_or(&mut self.tabs[self.active])
    }

    fn selected(&self) -> Option<&Channel> {
        self.view().selected().filter(|c| c.kind != Kind::Series)
    }

    /// Selects the entry with `key` if it is in a list, keeping the
    /// first entry selected otherwise.
    fn select_key(&mut self, key: &str) -> bool {
        for (tab, view) in self.tabs.iter_mut().enumerate() {
            if let Some(index) = view.items.iter().position(|item| item.key == key) {
                view.filter(&self.favorites, Some(index));
                self.active = tab;
                return true;
            }
        }
        false
    }

    fn switch_tab(&mut self, step: isize) {
        let shown = self.shown_tabs();
        if let Some(at) = shown.iter().position(|&i| i == self.active) {
            self.active = shown[(at as isize + step).rem_euclid(shown.len() as isize) as usize];
            self.drill = None;
            self.last_click = None;
        }
    }

    fn move_selection(&mut self, amount: isize) {
        self.view_mut().move_selection(amount);
        self.last_click = None;
    }

    fn toggle_view(&mut self) {
        let favorites = &self.favorites;
        let view = self.drill.as_mut().unwrap_or(&mut self.tabs[self.active]);
        view.favorites_only = !view.favorites_only;
        let selected = view.selected_index();
        view.filter(favorites, selected);
        self.last_click = None;
    }

    fn toggle_favorite(&mut self) {
        let Some(selection) = self.view().selected_index() else {
            return;
        };
        let key = self.view().items[selection].key.clone();
        let result = self.favorites.toggle(&key);
        self.message = result.err().map(|error| format!("{error:#}"));
        if self.view().favorites_only {
            let favorites = &self.favorites;
            let view = self.drill.as_mut().unwrap_or(&mut self.tabs[self.active]);
            view.filter(favorites, Some(selection));
        }
    }

    /// Enter: play the selection, or open a series.
    fn activate(&mut self) -> Action {
        let Some(item) = self.view().selected() else {
            return Action::Continue;
        };
        if item.kind != Kind::Series {
            return Action::Play;
        }
        let Some(client) = self.client.clone() else {
            return Action::Continue;
        };
        let series = Channel::clone(item);
        let mut drill = View::new(&series.name, Kind::Series, Vec::new(), Status::Loading);
        drill.key = series.key.clone();
        drill.filter(&self.favorites, None);
        self.drill = Some(drill);
        let (tx, key) = (self.tx.clone(), series.key.clone());
        thread::spawn(move || {
            let _ = tx.send(Msg::Episodes(key, catalog::load_episodes(&client, &series)));
        });
        Action::Continue
    }

    /// Moves to the episode after the selected one, if there is one.
    /// Selects the episode after the one with `key`, if it is shown.
    fn next_episode(&mut self, key: &str) -> bool {
        let Some(drill) = &mut self.drill else {
            return false;
        };
        let Some(at) = drill.items.iter().position(|item| item.key == key) else {
            return false;
        };
        let Some(row) = drill.visible.iter().position(|&index| index == at + 1) else {
            return false;
        };
        drill.list.select(Some(row));
        true
    }

    /// Loads guides for the rows on screen once scrolling settles.
    /// Returns whether anything was requested.
    fn fetch_guides(&mut self, height: u16) -> bool {
        let view = self.view();
        if view.kind != Kind::Live || self.drill.is_some() || height == 0 {
            return false;
        }
        let first = view.list.offset();
        let last = (first + usize::from(height)).min(view.visible.len());
        let selected = view.list.selected();
        if self.viewport.0 != first || self.viewport.1 != last {
            self.viewport = (first, last, Instant::now());
            return false;
        }
        if self.viewport.2.elapsed() < SETTLE {
            return false;
        }
        let ids: Vec<u64> = selected
            .into_iter()
            .chain(first..last)
            .filter_map(|row| {
                let ids = view.items[*view.visible.get(row)?].xtream.as_ref()?;
                ids.epg_channel_id.as_ref()?;
                Some(ids.stream_id)
            })
            .collect();
        let before = self.guides.len();
        for id in ids {
            self.guides.want(id);
        }
        self.guides.len() != before
    }

    /// Fetches the selected entry's poster once the selection holds still.
    fn fetch_poster(&mut self) {
        let Some(url) = self
            .view()
            .selected()
            .map(|item| item.poster.clone())
            .filter(|url| !url.is_empty())
        else {
            self.poster_wanted = None;
            return;
        };
        match &self.poster_wanted {
            Some((wanted, since)) if *wanted == url => {
                if since.elapsed() >= SETTLE {
                    self.posters.want(&url);
                }
            }
            _ => self.poster_wanted = Some((url, Instant::now())),
        }
    }

    /// Where the selected entry's poster is drawn, and its URL, once decoded.
    fn poster_shown(&self) -> Option<(Rect, &str)> {
        let url = self.view().selected()?.poster.as_str();
        self.posters.png(url)?;
        Some((self.poster_at.get()?, url))
    }

    fn key(&mut self, key: KeyEvent, list_height: u16) -> Action {
        self.interacted = true;
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let page = list_height.max(1) as isize;
        // Keys that work the same while browsing and searching.
        match (key.code, control) {
            (KeyCode::Char('c'), true) => return Action::Exit,
            (KeyCode::Char('f'), true) => self.toggle_favorite(),
            (KeyCode::Tab, _) => self.switch_tab(1),
            (KeyCode::BackTab, _) => self.switch_tab(-1),
            (KeyCode::Up, _) => self.move_selection(-1),
            (KeyCode::Down, _) => self.move_selection(1),
            (KeyCode::PageUp, _) => self.move_selection(-page),
            (KeyCode::PageDown, _) => self.move_selection(page),
            (KeyCode::Esc, _) => return self.back(),
            _ if self.searching => self.search_key(key),
            (KeyCode::Enter, _) => return self.activate(),
            (KeyCode::Char(' '), _) => return Action::TogglePause,
            (KeyCode::Left | KeyCode::Right, _) => {
                let by = if key.modifiers.contains(KeyModifiers::SHIFT) {
                    SEEK_FAR
                } else {
                    SEEK
                };
                return Action::Seek(key.code == KeyCode::Right, by);
            }
            (KeyCode::Char('f'), _) => return Action::ToggleFullscreen,
            (KeyCode::Char('v'), _) => self.toggle_view(),
            (KeyCode::Char(digit @ '1'..='9'), _) => {
                let shown = self.shown_tabs();
                if let Some(&tab) = shown.get(usize::from(digit as u8 - b'1')) {
                    self.active = tab;
                    self.drill = None;
                }
            }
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
    /// then an opened series, and finally quits.
    fn back(&mut self) -> Action {
        if self.fullscreen {
            self.fullscreen = false;
        } else if self.searching {
            self.searching = false;
        } else if !self.view().query.is_empty() {
            let favorites = &self.favorites;
            let view = self.drill.as_mut().unwrap_or(&mut self.tabs[self.active]);
            view.query.clear();
            view.filter(favorites, None);
        } else if self.drill.is_some() {
            self.drill = None;
        } else {
            return Action::Exit;
        }
        Action::Continue
    }

    fn search_key(&mut self, key: KeyEvent) {
        let edit = match key.code {
            KeyCode::Enter => {
                self.searching = false;
                return;
            }
            KeyCode::Backspace => {
                self.view_mut().query.pop();
                true
            }
            KeyCode::Char(character)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.view_mut().query.push(character);
                true
            }
            _ => false,
        };
        if edit {
            let favorites = &self.favorites;
            let view = self.drill.as_mut().unwrap_or(&mut self.tabs[self.active]);
            view.filter(favorites, None);
        }
    }

    fn mouse(&mut self, mouse: MouseEvent, areas: HitAreas) -> Action {
        self.interacted = true;
        let position = Position::new(mouse.column, mouse.row);
        let tab_hit = self
            .tab_hits
            .iter()
            .find_map(|(rect, tab)| rect.contains(position).then_some(*tab));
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
            MouseEventKind::Down(MouseButton::Left) if tab_hit.is_some() => {
                self.active = tab_hit.unwrap_or_default();
                self.drill = None;
            }
            MouseEventKind::ScrollUp if areas.list.contains(position) => self.move_selection(-3),
            MouseEventKind::ScrollDown if areas.list.contains(position) => self.move_selection(3),
            MouseEventKind::Down(MouseButton::Left) if areas.list.contains(position) => {
                let row = self.view().list.offset() + usize::from(mouse.row - areas.list.y);
                if let Some(&entry) = self.view().visible.get(row) {
                    self.view_mut().list.select(Some(row));
                    if (2..4).contains(&(mouse.column - areas.list.x)) {
                        self.last_click = None;
                        self.toggle_favorite();
                    } else {
                        let now = Instant::now();
                        let previous = self.last_click.replace((entry, now));
                        if previous.is_some_and(|(id, time)| {
                            id == entry && now.duration_since(time) <= Duration::from_millis(400)
                        }) {
                            self.last_click = None;
                            return self.activate();
                        }
                    }
                }
            }
            _ => {}
        }
        Action::Continue
    }

    fn draw(&mut self, frame: &mut Frame, playing: Option<&NowPlaying>) -> HitAreas {
        self.poster_at.set(None);
        if self.fullscreen && playing.is_some() {
            return self.draw_fullscreen(frame, playing);
        }
        let [header, main, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(2),
        ])
        .areas(frame.area());
        self.draw_header(frame, header);
        let [left, right] =
            Layout::horizontal([Constraint::Percentage(self.list_width), Constraint::Fill(1)])
                .areas(main);
        let [top, body] = Layout::vertical([Constraint::Length(3), Constraint::Min(1)]).areas(left);
        let [search, favorites] =
            Layout::horizontal([Constraint::Min(10), Constraint::Length(15)]).areas(top);

        let view = self.view();
        let (query, search_block) = if self.searching {
            (
                Line::from(vec![Span::raw(&view.query), "▏".cyan()]),
                panel(" Search ").border_style(Style::default().fg(ACCENT)),
            )
        } else if view.query.is_empty() {
            (Line::from("Press / to search".dim()), panel(" Search "))
        } else {
            (Line::from(view.query.as_str()), panel(" Search "))
        };
        frame.render_widget(Paragraph::new(query).block(search_block), search);
        let favorite_button = if view.favorites_only {
            "★ Favorites".yellow().bold()
        } else {
            "☆ Favorites".dim()
        };
        frame.render_widget(
            Paragraph::new(favorite_button).centered().block(panel("")),
            favorites,
        );

        let list = self.draw_list(frame, body);
        let video = self.draw_right(frame, right, playing);
        let help = self.message.as_deref().map_or_else(
            || {
                if self.searching {
                    "Type to search · ↑↓ Select · Enter or Esc Done".dim()
                } else {
                    "↑↓ Select · Enter Play/Open · Space Pause · ←→ Seek · Tab Section · f Full · / Search · v Favorites · Ctrl+F ★ · q Quit".dim()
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

    fn draw_header(&mut self, frame: &mut Frame, area: Rect) {
        let mut spans = vec![" fftv ".black().on_cyan().bold(), " ".into()];
        let mut x = area.x + 7;
        self.tab_hits.clear();
        for index in self.shown_tabs() {
            let tab = &self.tabs[index];
            let count = if matches!(tab.status, Status::Loading) {
                "…".to_owned()
            } else {
                tab.items.len().to_string()
            };
            let label = format!(" {} {count} ", tab.title);
            let width = label.chars().count() as u16;
            self.tab_hits.push((Rect::new(x, area.y, width, 1), index));
            x += width + 1;
            spans.push(if index == self.active {
                label.bold().fg(ACCENT).bg(SELECTED_BG)
            } else {
                label.dim()
            });
            spans.push(" ".into());
        }
        if let Some(drill) = &self.drill {
            spans.push(format!("› {}", drill.title).bold());
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
    }

    fn draw_list(&mut self, frame: &mut Frame, body: Rect) -> Rect {
        // Taken out so the rows can borrow the browser while the state is updated.
        let mut state = std::mem::take(&mut self.view_mut().list);
        let view = self.view();
        let title = format!(" {} · {} ", view.title, view.visible.len());
        let block = panel(&title);
        let inner = block.inner(body);
        if view.visible.is_empty() {
            let text = if matches!(view.status, Status::Loading) {
                "Loading…"
            } else if view.favorites_only {
                "No favorites here yet"
            } else {
                "No matching entries"
            };
            frame.render_widget(Paragraph::new(text.dim()).block(block), body);
            self.view_mut().list = state;
            return inner;
        }
        // Only the rows on screen are built; a catalog can have thousands.
        let height = usize::from(inner.height);
        let selected = state.selected();
        let mut offset = state.offset().min(view.visible.len() - 1);
        if let Some(selected) = selected {
            if selected < offset {
                offset = selected;
            } else if height > 0 && selected >= offset + height {
                offset = selected + 1 - height;
            }
        }
        let end = (offset + height).min(view.visible.len());
        let rows: Vec<ListItem> = view.visible[offset..end]
            .iter()
            .map(|&index| {
                let item = &view.items[index];
                let star = if self.favorites.contains(&item.key) {
                    "★ ".yellow()
                } else {
                    "☆ ".dim()
                };
                let note = match item.kind {
                    Kind::Live => item
                        .xtream
                        .as_ref()
                        .and_then(|ids| self.guides.current(ids.stream_id))
                        .map_or_else(
                            || item.group.clone().dim(),
                            |now| format!("▸ {now}").green(),
                        ),
                    _ if !item.rating.is_empty() => format!("★ {}", item.rating).yellow(),
                    _ => item.group.clone().dim(),
                };
                ListItem::new(Line::from(vec![
                    star,
                    Span::raw(&item.name),
                    "  ".into(),
                    note,
                ]))
            })
            .collect();
        let list = List::new(rows)
            .block(block)
            .highlight_symbol("› ")
            .highlight_spacing(HighlightSpacing::Always)
            .highlight_style(
                Style::default()
                    .fg(ACCENT)
                    .bg(SELECTED_BG)
                    .add_modifier(Modifier::BOLD),
            );
        let mut window = ListState::default().with_selected(selected.map(|row| row - offset));
        frame.render_stateful_widget(list, body, &mut window);
        // The offset is kept so scrolling and clicks line up with what is drawn.
        *state.offset_mut() = offset;
        self.view_mut().list = state;
        inner
    }

    /// Draws the player above the details of the selection, and returns
    /// where video frames go.
    fn draw_right(
        &self,
        frame: &mut Frame,
        area: Rect,
        playing: Option<&NowPlaying>,
    ) -> Option<Rect> {
        let Some(playing) = playing else {
            self.draw_details(frame, area);
            return None;
        };
        let rows = if area.height >= 22 { 11 } else { 0 };
        let [player, details] =
            Layout::vertical([Constraint::Fill(1), Constraint::Length(rows)]).areas(area);
        if rows > 0 {
            self.draw_details(frame, details);
        }
        let state = if playing.paused { "⏸" } else { "▶" };
        let mut title = format!(" {state} {}", playing.name);
        if let Some(programme) = &playing.programme {
            title.push_str(&format!(" · {programme}"));
        }
        if playing.kind != Kind::Live && playing.started {
            title.push_str(&format!(" · {}", clock(playing.position)));
            if let Some(runtime) = playing.runtime {
                title.push_str(&format!(" / {}", clock(runtime)));
            }
        }
        title.push(' ');
        let block = panel(&title).border_style(Style::default().fg(ACCENT));
        let inner = block.inner(player);
        frame.render_widget(block, player);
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

    fn draw_details(&self, frame: &mut Frame, area: Rect) {
        let block = panel(" Details ");
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let Some(item) = self.view().selected() else {
            let hint = if self.drill.is_some() {
                "Loading episodes…"
            } else {
                "Nothing selected"
            };
            frame.render_widget(Paragraph::new(hint.dim()).centered(), inner);
            return;
        };
        // The poster sits at the top left, and the text follows its real width.
        let mut text = inner;
        if let Some(png) = self.posters.png(&item.poster)
            && inner.height >= 8
            && inner.width >= 40
        {
            let room = Area {
                x: inner.x,
                y: inner.y,
                width: (inner.width / 3).min(26),
                height: inner.height,
            };
            if let Some(shown) = ffkitty::image_cells(png, room) {
                self.poster_at
                    .set(Some(Rect::new(shown.x, shown.y, shown.width, shown.height)));
                let taken = shown.width + 2;
                text = Rect::new(inner.x + taken, inner.y, inner.width - taken, inner.height);
            }
        }
        let mut lines = vec![Line::from(item.name.as_str().bold())];
        let mut facts = Vec::new();
        if !item.rating.is_empty() {
            facts.push(format!("★ {}", item.rating).yellow());
        }
        for part in [&item.meta, &item.group] {
            if !part.is_empty() {
                facts.push(part.as_str().dim());
            }
        }
        let mut line = Vec::new();
        for fact in facts {
            if !line.is_empty() {
                line.push("  ·  ".dim());
            }
            line.push(fact);
        }
        lines.push(Line::from(line));
        lines.push(Line::default());
        match item.kind {
            Kind::Live => self.guide_lines(item, text.width, &mut lines),
            Kind::Series if self.client.is_some() => {
                lines.push("Press Enter to browse episodes".cyan().into());
                lines.push(Line::default());
            }
            _ => {}
        }
        if !item.plot.is_empty() {
            lines.push(Line::from(item.plot.as_str()));
        }
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), text);
    }

    fn guide_lines<'a>(&'a self, item: &'a Channel, width: u16, lines: &mut Vec<Line<'a>>) {
        let Some(ids) = item
            .xtream
            .as_ref()
            .filter(|ids| ids.epg_channel_id.is_some())
        else {
            if self.client.is_some() {
                lines.push("No programme guide for this channel".dim().into());
            }
            return;
        };
        let Some(programmes) = self.guides.upcoming(ids.stream_id) else {
            let text = if self.guides.loading(ids.stream_id) {
                "Loading guide…"
            } else {
                "Guide unavailable right now"
            };
            lines.push(text.dim().into());
            return;
        };
        if programmes.is_empty() {
            lines.push("No programme guide for this channel".dim().into());
            return;
        }
        let now = unix_now();
        for (index, programme) in programmes.iter().take(6).enumerate() {
            let on_air = index == 0 && programme.start_timestamp.is_none_or(|s| s <= now);
            let time = local_time(programme);
            let (marker, style) = if on_air {
                (
                    "▶ ",
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                ("  ", Style::default())
            };
            lines.push(Line::from(vec![
                Span::styled(marker, style),
                time.dim(),
                "  ".into(),
                Span::styled(programme.title.as_str(), style),
            ]));
            if let (true, Some(start), Some(stop)) =
                (on_air, programme.start_timestamp, programme.stop_timestamp)
            {
                let fraction = (now - start) as f64 / (stop - start).max(1) as f64;
                let left = (stop - now).max(0) / 60;
                lines.push(Line::from(vec![
                    "    ".into(),
                    bar(usize::from(width).saturating_sub(16).clamp(8, 40), fraction),
                    format!("  {left} min left").dim(),
                ]));
            }
        }
        lines.push(Line::default());
    }

    fn draw_fullscreen(&self, frame: &mut Frame, playing: Option<&NowPlaying>) -> HitAreas {
        let [video, status] =
            Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(frame.area());
        let line = match playing {
            Some(playing) => {
                let (state, verb) = if playing.paused {
                    ("⏸", "Resume")
                } else {
                    ("▶", "Pause")
                };
                let mut line = format!("{state} {}", playing.name);
                if let Some(programme) = &playing.programme {
                    line.push_str(&format!(" · {programme}"));
                }
                if playing.kind != Kind::Live {
                    line.push_str(&format!(" · {}", clock(playing.position)));
                    if let Some(runtime) = playing.runtime {
                        line.push_str(&format!(" / {}", clock(runtime)));
                    }
                    line.push_str(" · ←→ Seek");
                }
                format!("{line} · Space {verb} · f or Esc Exit full screen")
            }
            None => String::new(),
        };
        frame.render_widget(Paragraph::new(line.dim()), status);
        HitAreas {
            video: Some(video),
            ..HitAreas::default()
        }
    }
}

fn panel(title: &str) -> Block<'_> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::DarkGray))
        .title(title)
}

/// The programme's start in the viewer's own time zone.
fn local_time(programme: &EpgProgramme) -> String {
    programme
        .start_timestamp
        .and_then(|seconds| chrono::DateTime::from_timestamp(seconds, 0))
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%H:%M")
                .to_string()
        })
        .or_else(|| {
            programme
                .start
                .as_deref()
                .and_then(|text| text.get(11..16))
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "--:--".into())
}

fn clock(duration: Duration) -> String {
    let secs = duration.as_secs();
    match secs / 3600 {
        0 => format!("{}:{:02}", secs / 60, secs % 60),
        hours => format!("{hours}:{:02}:{:02}", secs / 60 % 60, secs % 60),
    }
}

fn bar(width: usize, fraction: f64) -> Span<'static> {
    let filled = ((width as f64 * fraction.clamp(0.0, 1.0)).round() as usize).min(width);
    Span::styled(
        format!("{}{}", "━".repeat(filled), "─".repeat(width - filled)),
        Style::default().fg(Color::Green),
    )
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
        Ok(Browser::new(channels, None, favorites, mpsc::channel().0))
    }

    fn press(browser: &mut Browser, code: KeyCode) -> Action {
        browser.key(KeyEvent::new(code, KeyModifiers::NONE), 10)
    }

    fn playing(paused: bool) -> NowPlaying {
        NowPlaying {
            name: "First".into(),
            kind: Kind::Live,
            started: true,
            paused,
            position: Duration::ZERO,
            runtime: None,
            programme: None,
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
        assert_eq!(browser.view().visible.len(), 1);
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
        let second = browser.view().items[1].key.clone();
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
        assert!(browser.view().query.is_empty());

        press(&mut browser, KeyCode::Char('/'));
        for character in "sec f".chars() {
            assert_eq!(
                press(&mut browser, KeyCode::Char(character)),
                Action::Continue
            );
        }
        assert_eq!(browser.view().query, "sec f");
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
        assert_eq!(browser.view().query, "s");
        assert_eq!(press(&mut browser, KeyCode::Esc), Action::Continue);
        assert!(browser.view().query.is_empty());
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

    #[test]
    fn playlists_get_a_tab_for_each_kind_they_contain() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let playlist = directory.path().join("mixed.m3u");
        std::fs::write(
            &playlist,
            "#EXTM3U\n#EXTINF:-1,Live\nhttps://e.test/live/u/p/1.ts\n\
             #EXTINF:-1,Film\nhttps://e.test/movie/u/p/2.mp4\n\
             #EXTINF:-1,Ep\nhttps://e.test/series/u/p/3.mkv\n",
        )?;
        let channels = fftv::catalog::load_m3u(&playlist.to_string_lossy())?;
        let favorites = Favorites::open(Some(directory.path().join("favorites.json")))?;
        let mut browser = Browser::new(channels, None, favorites, mpsc::channel().0);
        let titles: Vec<_> = browser.tabs.iter().map(|tab| tab.title.as_str()).collect();
        assert_eq!(titles, ["Live", "Movies", "Series"]);
        press(&mut browser, KeyCode::Tab);
        assert_eq!(browser.selected().unwrap().name, "Film");
        press(&mut browser, KeyCode::Tab);
        assert_eq!(browser.selected().unwrap().name, "Ep");
        // Without a provider there is nothing to open, so episodes play directly.
        assert_eq!(press(&mut browser, KeyCode::Enter), Action::Play);
        Ok(())
    }
}
