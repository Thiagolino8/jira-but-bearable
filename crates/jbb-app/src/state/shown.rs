//! How far along what the open list (and its board) shows is: one value that every waiting sign
//! reads (the skeleton, the fades, the sweep, the header's note, the count and the notice), so
//! they never tell different stories.

use super::App;
use super::board::BoardSource;
use crate::kanban::Columns as By;

/// The open list's cards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cards {
    /// Nothing to show yet (never read, or failed and asked again): the skeleton stands in.
    /// `reading`: on its way.
    Waiting { reading: bool },
    /// Another query's cards, shown while the new one is read (a new search, a list rescoped).
    Previous,
    /// Read (`fetched_ms` 0: put together here, not read). `reading`: read again now. `failed`:
    /// the last reading failed.
    Read { fetched_ms: i64, reading: bool, failed: bool },
    /// Never read: the reading failed, and none is on its way.
    Failed,
}

/// Where the open board's columns come from, and how sure they are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Columns {
    /// The Jira board's. `refreshing`: in doubt (as the cache kept them, or found changed in
    /// Jira since read) and read again: they may change. `filter_unknown`: a board picked whose
    /// filter isn't known, so which cards it takes is a guess.
    Board { refreshing: bool, filter_unknown: bool },
    /// The Jira board's first reading on its way: nothing to lay the columns out by yet.
    Waiting,
    /// By status, standing in for the board's: the board picked out of reach (`picked`), else
    /// the project has none (or its boards failed). `retrying`: the board picked read again now.
    Fallback { picked: bool, retrying: bool },
    Status,
    Category,
}

/// The header's word on the reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Note {
    Loading,
    Refreshing,
    Failed,
    /// Read at this Unix ms.
    Fresh(i64),
    Nothing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub cards: Cards,
    /// On the board only.
    pub columns: Option<Columns>,
    /// On the board only: a card it shows is placed by a guess, faded, while the board's filter
    /// is asked about it.
    pub placing: bool,
}

impl Shown {
    /// Nothing to show yet: the skeleton stands in.
    pub fn skeleton(&self) -> bool {
        matches!(self.cards, Cards::Waiting { .. }) || self.columns == Some(Columns::Waiting)
    }

    /// All that's shown is read again and may change: faded whole.
    pub fn faded(&self) -> bool {
        !self.skeleton() && (matches!(self.cards, Cards::Previous | Cards::Read { reading: true, .. }) || matches!(self.columns, Some(Columns::Board { refreshing: true, .. })))
    }

    /// Something shown is read again and may change (all of it faded, or the cards placed by a
    /// guess): under a sweep, the header saying so, till the last of them is read.
    pub fn refreshing(&self) -> bool {
        self.faded() || (!self.skeleton() && self.placing)
    }

    /// Whether the board's columns are the ones it'll show before its cards come (a Jira
    /// board's, or the categories): the skeleton draws them. By status they come with the cards.
    pub fn columns_known(&self) -> bool {
        matches!(self.columns, Some(Columns::Board { .. } | Columns::Category))
    }

    /// Whether how many cards there are is known (not before the first reading).
    pub fn count_known(&self) -> bool {
        !matches!(self.cards, Cards::Waiting { .. })
    }

    /// Whether the cards were never read: their reading failed.
    pub fn failed(&self) -> bool {
        self.cards == Cards::Failed
    }

    pub fn note(&self) -> Note {
        // The skeleton's own reading: the cards', or the columns' (always on its way).
        if self.skeleton() {
            let loading = matches!(self.cards, Cards::Waiting { reading: true }) || self.columns == Some(Columns::Waiting);
            return if loading { Note::Loading } else { self.read_note() };
        }
        if self.refreshing() {
            return Note::Refreshing;
        }
        self.read_note()
    }

    /// The note of the cards as read (or not).
    fn read_note(&self) -> Note {
        match &self.cards {
            Cards::Read { failed: true, .. } | Cards::Failed => Note::Failed,
            Cards::Read { fetched_ms, .. } if *fetched_ms > 0 => Note::Fresh(*fetched_ms),
            _ => Note::Nothing,
        }
    }

    /// What the board says of its columns beside the note: the words, and whether they're being
    /// read (with a loader).
    pub fn notice(&self) -> Option<(&'static str, bool)> {
        match self.columns.as_ref()? {
            Columns::Board { filter_unknown: true, .. } => Some(("Filtro do board indisponível", false)),
            Columns::Waiting => Some(("Carregando colunas…", false)),
            Columns::Fallback { picked: true, retrying: false } => Some(("Colunas indisponíveis", false)),
            Columns::Fallback { picked: true, retrying: true } => Some(("Colunas indisponíveis · tentando de novo", true)),
            _ => None,
        }
    }

    /// Whether the board's columns are being read where it shows (faded, or in the notice): a
    /// timer's tick that starts such a reading redraws.
    pub fn columns_reading(&self) -> bool {
        matches!(self.columns, Some(Columns::Board { refreshing: true, .. } | Columns::Fallback { retrying: true, .. }))
    }
}

impl App {
    /// How far along the open list (and its board) is: see [`Shown`].
    pub fn shown(&self) -> Shown {
        let on_board = self.on_board();
        Shown { cards: self.cards_shown(), columns: on_board.then(|| self.columns_shown()), placing: on_board && self.placing() }
    }

    fn cards_shown(&self) -> Cards {
        let Some(l) = self.list() else { return Cards::Waiting { reading: false } };
        if l.cards.is_empty() && l.fetched_ms == 0 {
            return if l.error.is_some() && !l.loading { Cards::Failed } else { Cards::Waiting { reading: l.loading } };
        }
        if self.showing_previous_query() {
            return Cards::Previous;
        }
        Cards::Read { fetched_ms: l.fetched_ms, reading: l.loading, failed: l.error.is_some() }
    }

    fn columns_shown(&self) -> Columns {
        let prefs = self.view_prefs();
        match prefs.columns {
            By::Category => return Columns::Category,
            By::Status => return Columns::Status,
            By::Board => {}
        }
        if self.board_columns_pending() {
            return Columns::Waiting;
        }
        let reading = |source: &BoardSource| self.boards_asked.get(source) == Some(&None);
        match self.list_board_read() {
            Some((b, source, epoch, _)) => {
                // In doubt as a move judges it (see `move_card`): kept by the cache and not
                // confirmed since, or found changed in Jira since this copy was read.
                let doubted = self.boards_cached.contains(&(source.clone(), b.id)) || self.engine.board_forgotten_since(b.id, epoch);
                let refreshing = doubted && reading(&source);
                Columns::Board { refreshing, filter_unknown: prefs.picked.is_some() && self.board_filter_unknown() }
            }
            None => Columns::Fallback { picked: prefs.picked.is_some(), retrying: prefs.picked.is_some_and(|id| reading(&BoardSource::Picked(id))) },
        }
    }
}
