use crate::catalog::Channel;
use crate::favorites::Favorites;
use crate::player::Player;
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
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, HighlightSpacing, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{DefaultTerminal, Frame, Terminal};
use std::io;
use std::time::{Duration, Instant};

pub fn browse(channels: Vec<Channel>, favorites: Favorites, player: &Player) -> Result<()> {
    let mut browser = Browser::new(channels, favorites);
    let mut session = Session::open()?;
    while !player.interrupted() {
        let mut areas = HitAreas::default();
        session.terminal.draw(|frame| areas = browser.draw(frame))?;
        let action = loop {
            if player.interrupted() {
                return Ok(());
            }
            if event::poll(Duration::from_millis(100))? {
                match event::read()? {
                    Event::Key(key) if key.kind != KeyEventKind::Release => {
                        break browser.key(key, areas.list.height);
                    }
                    Event::Mouse(mouse)
                        if matches!(
                            mouse.kind,
                            MouseEventKind::Down(MouseButton::Left)
                                | MouseEventKind::ScrollUp
                                | MouseEventKind::ScrollDown
                        ) =>
                    {
                        break browser.mouse(mouse, areas);
                    }
                    Event::Resize(..) => break Action::Continue,
                    _ => {}
                }
            }
        };
        match action {
            Action::Play => {
                if let Some(channel) = browser.selected() {
                    session.leave()?;
                    let result = player.play(&channel.url);
                    session = Session::open()?;
                    browser.message = result.err().map(|error| format!("{error:#}"));
                }
            }
            Action::Exit => break,
            Action::Continue => {}
        }
    }
    Ok(())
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
}

enum Action {
    Continue,
    Exit,
    Play,
}

struct Browser {
    channels: Vec<Channel>,
    favorites: Favorites,
    favorites_only: bool,
    query: String,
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
        match (key.code, control) {
            (KeyCode::Char('c'), true) => return Action::Exit,
            (KeyCode::Char('f'), true) => self.toggle_favorite(),
            (KeyCode::Enter, _) => return Action::Play,
            (KeyCode::Tab | KeyCode::BackTab, _) => self.toggle_view(),
            (KeyCode::Up, _) => self.move_selection(-1),
            (KeyCode::Down, _) => self.move_selection(1),
            (KeyCode::PageUp, _) => self.move_selection(-(list_height.max(1) as isize)),
            (KeyCode::PageDown, _) => self.move_selection(list_height.max(1) as isize),
            (KeyCode::Esc, _) if self.query.is_empty() => return Action::Exit,
            (KeyCode::Esc, _) => {
                self.query.clear();
                self.filter(None);
            }
            (KeyCode::Backspace, _) => {
                self.query.pop();
                self.filter(None);
            }
            (KeyCode::Char(character), false) if !key.modifiers.contains(KeyModifiers::ALT) => {
                self.query.push(character);
                self.filter(None);
            }
            _ => {}
        }
        Action::Continue
    }

    fn mouse(&mut self, mouse: MouseEvent, areas: HitAreas) -> Action {
        let position = Position::new(mouse.column, mouse.row);
        match mouse.kind {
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

    fn draw(&mut self, frame: &mut Frame) -> HitAreas {
        let [top, body, footer] = Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(1),
            Constraint::Length(2),
        ])
        .areas(frame.area());
        let [search, favorites] =
            Layout::horizontal([Constraint::Min(10), Constraint::Length(16)]).areas(top);
        frame.render_widget(
            Paragraph::new(self.query.as_str()).block(Block::bordered().title(" Search ")),
            search,
        );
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

        let help = self.message.as_deref().map_or_else(
            || "↑↓ Select · Enter or double-click to play · Ctrl+F or click ★ · Tab Favorites · Esc Back".dim(),
            |message| message.yellow(),
        );
        frame.render_widget(Paragraph::new(help).wrap(Wrap { trim: true }), footer);
        HitAreas { list, favorites }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    #[test]
    fn mouse_scrolls_stars_filters_and_plays_a_channel() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let playlist = directory.path().join("test.m3u");
        std::fs::write(
            &playlist,
            "#EXTM3U\n#EXTINF:-1,First\nhttps://example.test/1\n#EXTINF:-1,Second\nhttps://example.test/2\n",
        )?;
        let channels = crate::catalog::load_m3u(&playlist.to_string_lossy())?;
        let favorites = Favorites::open(Some(directory.path().join("favorites.json")))?;
        let mut browser = Browser::new(channels, favorites);
        let mut terminal = Terminal::new(TestBackend::new(80, 24))?;
        let mut areas = HitAreas::default();
        terminal.draw(|frame| areas = browser.draw(frame))?;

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
        assert!(matches!(browser.mouse(channel, areas), Action::Continue));
        assert!(matches!(browser.mouse(channel, areas), Action::Play));
        Ok(())
    }
}
