use crate::favorites::Favorites;
use fftv::catalog::{Channel, Kind};
use ratatui::widgets::ListState;

pub enum Status {
    Loading,
    Ready,
}

/// One browsable list: a tab, or the episodes of a series.
pub struct View {
    pub title: String,
    /// The series this lists episodes of; empty for a tab.
    pub key: String,
    /// The tab this list belongs to.
    pub kind: Kind,
    pub items: Vec<Channel>,
    pub status: Status,
    pub query: String,
    pub favorites_only: bool,
    pub visible: Vec<usize>,
    pub list: ListState,
}

impl View {
    pub fn new(title: &str, kind: Kind, items: Vec<Channel>, status: Status) -> Self {
        Self {
            title: title.to_owned(),
            key: String::new(),
            kind,
            items,
            status,
            query: String::new(),
            favorites_only: false,
            visible: Vec::new(),
            list: ListState::default(),
        }
    }

    pub fn selected(&self) -> Option<&Channel> {
        self.items.get(self.selected_index()?)
    }

    pub fn selected_index(&self) -> Option<usize> {
        self.visible.get(self.list.selected()?).copied()
    }

    /// Rebuilds the visible rows, keeping `preserve` selected when it is
    /// still visible and the first row otherwise.
    pub fn filter(&mut self, favorites: &Favorites, preserve: Option<usize>) {
        let query = self.query.trim().to_lowercase();
        self.visible.clear();
        self.visible
            .extend(self.items.iter().enumerate().filter_map(|(index, item)| {
                ((!self.favorites_only || favorites.contains(&item.key)) && item.matches(&query))
                    .then_some(index)
            }));
        let selected =
            preserve.and_then(|index| self.visible.iter().position(|&entry| entry == index));
        self.list = ListState::default()
            .with_selected(selected.or((!self.visible.is_empty()).then_some(0)));
    }

    pub fn move_selection(&mut self, amount: isize) {
        if let Some(index) = self.list.selected() {
            let next = index
                .saturating_add_signed(amount)
                .min(self.visible.len().saturating_sub(1));
            self.list.select(Some(next));
        }
    }
}
