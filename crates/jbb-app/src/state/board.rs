//! The board view of a list: its layout, the keys and the drag that move around it and move
//! cards between columns, and what it does on its own (see `kanban::Prefs`).

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use jbb_core::board::{Board, BoardSummary};
use jbb_core::model::{Card, Kind, Status, Transition};
use rune::{Drag, Phase, Tx};

use super::{App, Field, Menu, Pending};
use crate::engine::{Cmd, Need};
use crate::kanban::{self, Col, Columns, Edit, Lanes, Layout, ViewEdit, ViewPrefs};

/// Points the pointer travels, on either axis, before a press on a card becomes a drag: Rune's
/// own, past which the press no longer counts as a click.
const LIFT: f32 = 4.0;

/// Points from the board's side where a card carried scrolls the columns past it into view.
const EDGE: f32 = 48.0;

/// How far the board scrolls each [`EDGE_EVERY`] while a card is held at its side.
const EDGE_STEP: f32 = 14.0;
const EDGE_EVERY: std::time::Duration = std::time::Duration::from_millis(16);

/// The board's inset from its viewport's left side (`ui::board` draws the columns past it).
pub const BOARD_PAD: f32 = 20.0;

/// Seconds before boards that couldn't be read (or only in part) are asked for again.
const BOARDS_RETRY: f64 = 60.0;

/// Seconds a whole reading of a project's boards stands before the open board reads them again
/// (a column added, or remapped, in Jira).
const BOARDS_FRESH: f64 = 300.0;

/// The most projects whose boards the open epic reads to name its children's columns (see
/// [`App::column_label`]); those of other projects already known name theirs too.
const CHILD_PROJECTS: usize = 3;

pub(super) struct MemberAsk {
    version: i64,
    started: f64,
    seq: u64,
    /// Not answered yet. An ask that came back without the card (a failure) waits for its retry
    /// as it is, no longer read: the board stops showing it as being checked.
    reading: bool,
}

/// A card held by the pointer on the board.
#[derive(Clone, Debug, PartialEq)]
pub struct Dragging {
    pub key: String,
    /// The column it was picked up from, by id.
    pub from: String,
    pub dx: f32,
    pub dy: f32,
    /// The column under the pointer, by id.
    pub over: Option<String>,
    /// Past [`LIFT`]: a drag, not a press.
    pub lifted: bool,
    /// The pointer, in window points.
    pub at: [f32; 2],
    /// The card as drawn when picked up, by issue id and status: a refresh that puts another
    /// issue under the key, or moves it, drops the drag.
    held: (String, String),
}

/// A card on its way to another column: shown there while the window works out how to get it
/// there (its transitions; a walk through the columns between).
#[derive(Clone, Debug)]
pub struct Move {
    pub col: Col,
    /// The transitions request it waits on.
    req: u64,
    /// The card when the move began: the issue it is and the status it leaves. A change of
    /// either (a refresh, the key passed on) calls the move off.
    card: Card,
    /// The Jira board's copy it was made on, for a walk, to tell it changed since, and whose
    /// filter turning out to leave the card out calls the move off.
    board: Option<BoardCopy>,
    /// To a column further right.
    forward: bool,
    /// The project whose cards may be assumed to belong before the board's filter answers.
    project: Option<String>,
    /// A walk is on its way; its `Ev::Changed` ends the move.
    walking: bool,
    /// Several transitions lead into the column: [`App::board_choice`] asks which.
    choosing: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum BoardSource {
    Project(String),
    Picked(u64),
}

/// The site's boards for the picker. Read again, or failed to, the boards last read stay.
#[derive(Default)]
pub enum BoardCatalog {
    #[default]
    Idle,
    Loading(Vec<BoardSummary>),
    Ready { boards: Vec<BoardSummary>, until: f64 },
    Failed { boards: Vec<BoardSummary>, error: String },
}

impl BoardCatalog {
    /// The boards last read (none yet: empty).
    pub fn boards(&self) -> &[BoardSummary] {
        match self {
            BoardCatalog::Idle => &[],
            BoardCatalog::Loading(boards) | BoardCatalog::Ready { boards, .. } | BoardCatalog::Failed { boards, .. } => boards,
        }
    }
}

/// A Jira board as one reading had it.
#[derive(Clone, Debug)]
pub struct BoardCopy {
    board: Board,
    /// The boards epoch it was read in (see `Engine::board_forgotten_since`).
    epoch: u64,
    source: BoardSource,
    /// When Jira was read for it (none: not known).
    read_at: Option<Instant>,
}

/// The transitions into a column the person picks from, for card `key`.
#[derive(Clone, Debug, PartialEq)]
pub struct MoveChoice {
    pub key: String,
    pub column: String,
    pub options: Vec<Transition>,
}

impl App {
    /// Whether the open list shows as a board (never the inbox: it has its own order).
    pub fn on_board(&self) -> bool {
        !self.in_inbox() && self.kanban.views.get(self.current_section()).is_some_and(|v| v.board)
    }

    /// How the open list is shown.
    pub fn view_prefs(&self) -> ViewPrefs {
        self.kanban.views.get(self.current_section()).cloned().unwrap_or_default()
    }

    /// Changes the board's preferences and has a worker save the change (made over what's on
    /// disk then). Before the saved ones are read, it's kept to be made again over them (see
    /// `board_prefs_arrived`).
    fn edit_prefs(&mut self, e: Edit) {
        e.apply(&mut self.kanban);
        if let Some(early) = self.kanban_early.as_mut() {
            early.push(e.clone());
        }
        self.engine.send(Cmd::SaveBoardPrefs(e));
    }

    fn edit_view(&mut self, e: ViewEdit) {
        self.edit_prefs(Edit::View(self.current_section().to_owned(), e));
    }

    pub(super) fn board_prefs_arrived(&mut self, prefs: Result<kanban::Prefs, String>) {
        let Some(early) = self.kanban_early.take() else { return };
        match prefs {
            Ok(p) => {
                self.kanban = p;
                for e in &early {
                    e.apply(&mut self.kanban);
                }
            }
            // What's here (the defaults, and the changes made) stands.
            Err(e) => eprintln!("jbb: não deu para ler as preferências do quadro: {e}"),
        }
        self.ask_boards();
    }

    /// The boards as the cache kept them (see `KeptBoards`), where nothing newer is known: the
    /// board shows as it was, columns and cards in place, while each is read again (asked when
    /// shown, as never read; the filters' answers doubted).
    pub(super) fn boards_kept(&mut self, kept: crate::engine::KeptBoards) {
        // The copies not known otherwise, with when each was read: only a board's newest shows.
        let mut copies: Vec<(i64, BoardSource, Option<Board>)> = Vec::new();
        for (project, (_, boards)) in kept.projects {
            if let std::collections::hash_map::Entry::Vacant(e) = self.project_boards.entry(project.clone()) {
                let source = BoardSource::Project(project);
                copies.extend(boards.iter().map(|(at, b)| (*at, source.clone(), Some(b.clone()))));
                e.insert((boards.into_iter().map(|(_, b)| b).collect(), 0));
            }
        }
        copies.extend(kept.picked.into_iter().map(|(id, (at, b))| (at, BoardSource::Picked(id), b)));
        let id_of = |source: &BoardSource, b: &Option<Board>| match source {
            BoardSource::Picked(id) => Some(*id),
            BoardSource::Project(_) => b.as_ref().map(|b| b.id),
        };
        let mut newest: HashMap<u64, i64> = HashMap::new();
        for (at, source, b) in &copies {
            if let Some(id) = id_of(source, b) {
                newest.entry(id).and_modify(|n| *n = (*n).max(*at)).or_insert(*at);
            }
        }
        for (at, source, board) in copies {
            let Some(id) = id_of(&source, &board) else { continue };
            let by = self.board_copies.entry(id).or_default();
            if by.contains_key(&source) {
                continue;
            }
            self.boards_cached.insert((source.clone(), id));
            if newest.get(&id).is_some_and(|n| at < *n) {
                continue;
            }
            match board {
                Some(board) => _ = by.insert(source.clone(), BoardCopy { board, epoch: 0, source, read_at: None }),
                // Found gone or out of reach since any copy of it was read.
                None => _ = self.unavailable_picks.insert(id),
            }
        }
        self.board_copies.retain(|_, by| !by.is_empty());
        if self.board_members.is_empty() {
            self.board_members = kept.members.into_iter().map(|(p, (_, by))| (p, by.into_iter().map(|(id, (m, v, _))| (id, (m, v))).collect())).collect();
            self.doubt_members(|_| true);
        }
    }

    /// Forgets the boards and moves of the account left; the preferences stay (they're the
    /// person's, not the account's).
    pub(super) fn reset_board(&mut self) {
        self.dragging = None;
        self.project_boards.clear();
        self.boards_asked.clear();
        self.moving.clear();
        self.move_asks.clear();
        self.take_after.clear();
        self.board_choice = None;
        self.choices_waiting.clear();
        self.taking.clear();
        self.board_members.clear();
        self.members_asked.clear();
        self.members_unchecked.clear();
        self.members_live.clear();
        self.members_for = None;
        self.project_statuses.clear();
        self.rereads.clear();
        self.board_copies.clear();
        self.boards_cached.clear();
        self.board_catalog = BoardCatalog::Idle;
        self.unavailable_picks.clear();
        self.boards_failed.clear();
    }

    /// The project most of the open list's cards are in.
    fn main_project(&self) -> Option<String> {
        let mut count: HashMap<&str, usize> = HashMap::new();
        for c in self.cards() {
            *count.entry(c.project_key.as_str()).or_default() += 1;
        }
        count.into_iter().max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(a.0))).map(|(p, _)| p.to_owned())
    }

    pub fn ask_board_catalog(&mut self) {
        if matches!(&self.board_catalog, BoardCatalog::Loading(_))
            || matches!(&self.board_catalog, BoardCatalog::Ready { until, .. } if self.now < *until)
        {
            return;
        }
        let boards = std::mem::take(&mut self.board_catalog).boards().to_vec();
        self.board_catalog = BoardCatalog::Loading(boards);
        self.engine.send(Cmd::BoardCatalog);
    }

    pub(super) fn board_catalog_arrived(&mut self, boards: Result<Vec<BoardSummary>, String>) {
        self.board_catalog = match boards {
            Ok(boards) => BoardCatalog::Ready { boards, until: self.now + BOARDS_FRESH },
            Err(error) => BoardCatalog::Failed { boards: std::mem::take(&mut self.board_catalog).boards().to_vec(), error },
        };
    }

    /// Whether the open board's columns wait on the first reading of the Jira board they come
    /// from (the one picked, else the main project's): nothing to lay them out by yet, and the
    /// reading on its way. Meanwhile the board shows as loading, not by status: those columns
    /// would only be swapped for the board's when it arrives. A source that failed, or a picked
    /// board found gone, shows the fallback columns instead, while it's read again too.
    pub fn board_columns_pending(&self) -> bool {
        if !self.on_board() || self.view_prefs().columns != Columns::Board || self.list_board().is_some() {
            return false;
        }
        let source = match self.view_prefs().picked {
            Some(id) if self.unavailable_picks.contains(&id) => return false,
            Some(id) => BoardSource::Picked(id),
            None => match self.main_project() {
                Some(p) if !self.project_boards.contains_key(&p) => BoardSource::Project(p),
                _ => return false,
            },
        };
        !self.boards_failed.contains(&source) && self.boards_asked.get(&source) == Some(&None)
    }

    /// The Jira board picked for the list, or the project board that shows the most cards.
    pub fn list_board(&self) -> Option<&Board> {
        self.list_board_read().map(|(b, ..)| b)
    }

    /// [`App::list_board`] as the newest reading of it has it (see [`App::newest_copy`]), with
    /// that reading's source, epoch and time.
    pub(super) fn list_board_read(&self) -> Option<(&Board, BoardSource, u64, Option<Instant>)> {
        let v = self.kanban.views.get(self.current_section());
        if let Some(id) = v.and_then(|v| v.picked) {
            if self.unavailable_picks.contains(&id) {
                return None;
            }
            return self.newest_copy(id, &BoardSource::Picked(id)).or_else(|| {
                let project = v.and_then(|v| v.picked_project.clone()).or_else(|| self.main_project())?;
                self.newest_copy(id, &BoardSource::Project(project))
            });
        }
        // Each of the project's boards judged as it is now, not as this reading had it.
        let main = self.main_project()?;
        let (bs, _) = self.project_boards.get(&main)?;
        let cards = self.cards();
        let source = BoardSource::Project(main);
        let shows = |id: u64| self.newest_copy(id, &source).map_or(0, |(b, ..)| cards.iter().filter(|c| b.shows(&c.status.id)).count());
        let id = bs.iter().enumerate().max_by_key(|(i, b)| (shows(b.id), std::cmp::Reverse(*i))).map(|(_, b)| b.id)?;
        self.newest_copy(id, &source)
    }

    /// Board `id` as the latest reading that brought it has it (a board of several projects is
    /// read with each, and one may know it remapped before another; a reading in part that left
    /// it out says nothing), else as `project`'s boards have it.
    fn newest_copy(&self, id: u64, source: &BoardSource) -> Option<(&Board, BoardSource, u64, Option<Instant>)> {
        if let Some(c) = self.board_copies.get(&id).and_then(|by| by.values().max_by_key(|c| (c.read_at, &c.source == source))) {
            return Some((&c.board, c.source.clone(), c.epoch, c.read_at));
        }
        let BoardSource::Project(project) = source else { return None };
        let (p, (bs, e)) = self.project_boards.get_key_value(project)?;
        bs.iter().find(|b| b.id == id).map(|b| (b, BoardSource::Project(p.clone()), *e, None))
    }

    fn board_sources(&self) -> impl Iterator<Item = BoardSource> + use<> {
        let picked = self.kanban.views.get(self.current_section()).and_then(|v| v.picked);
        self.main_project().map(BoardSource::Project).into_iter().chain(picked.map(BoardSource::Picked))
    }

    fn membership_project(&self, main: Option<String>) -> Option<String> {
        let Some(v) = self.kanban.views.get(self.current_section()) else { return main };
        let Some(id) = v.picked else { return main };
        self.known_board_project(id, main).or_else(|| v.picked_project.clone())
    }

    fn known_board_project(&self, id: u64, project: Option<String>) -> Option<String> {
        project.filter(|p| {
            self.project_boards.get(p).is_some_and(|(boards, _)| boards.iter().any(|b| b.id == id))
                || self.board_copies.get(&id).is_some_and(|copies| copies.contains_key(&BoardSource::Project(p.clone())))
        })
    }

    pub fn board_filter_unknown(&self) -> bool {
        self.list_board().is_some_and(|b| b.filter_id.is_none()) && self.membership_project(self.main_project()).is_none()
    }

    /// Reads the open board's sources again when the last reading is old, failed or incomplete.
    pub fn ask_boards(&mut self) {
        if !self.on_board() {
            return;
        }
        for p in self.board_sources() {
            let due = match self.boards_asked.get(&p) {
                None => true,
                Some(Some(at)) => self.now >= *at,
                Some(None) => false,
            };
            if due {
                self.read_boards(p);
            }
        }
        self.ask_members();
    }

    /// Doubts what's known of the filters `gone` names, till asked again and answered: a card
    /// left out stays out, one taken is unknown to a move (judged as never answered). The board
    /// still shows each where its last answer put it meanwhile. Asks made before are dropped, but
    /// for those about a card moving, by the filter of the board it moves on: an answer leaving it
    /// out still calls its move off.
    fn doubt_members(&mut self, gone: impl Fn(&str) -> bool) {
        let mut held = HashMap::<String, HashSet<&str>>::new();
        for m in self.moving.values() {
            if let Some(p) = m.board.as_ref().and_then(|b| b.board.predicate()) {
                held.entry(p).or_default().insert(&m.card.id);
            }
        }
        for (p, by) in self.board_members.iter().filter(|(p, by)| gone(p) && !by.is_empty()) {
            self.members_unchecked.entry(p.clone()).or_default().extend(by.keys().cloned());
        }
        self.members_asked.retain(|p, asks| {
            if gone(p) {
                let keep = held.get(p);
                asks.retain(|id, _| keep.is_some_and(|keep| keep.contains(id.as_str())));
            }
            !asks.is_empty()
        });
    }

    /// Asks which of the open list's cards the board shown picks by its filter, for those not
    /// known as they are now (changed since, or never answered): an ask unanswered is made again
    /// after [`BOARDS_RETRY`].
    fn ask_members(&mut self) {
        if !self.on_board() || self.view_prefs().columns != Columns::Board {
            return;
        }
        let shown = self.list_board().and_then(|b| Some((b.id, b.predicate()?)));
        // Another filter shown since (or none): answers kept about a filter shown earlier went
        // unchecked meanwhile (it may have been edited in Jira). Asked again.
        let filter = shown.as_ref().map(|(_, p)| p.clone());
        if self.members_for != filter {
            self.doubt_members(|_| true);
            self.members_for = filter;
        }
        let Some((board, predicate)) = shown else { return };
        let known = self.board_members.get(&predicate);
        let unchecked = self.members_unchecked.get(&predicate);
        let pending = self.members_asked.get(&predicate);
        let now = self.now;
        let ask: Vec<(String, i64)> = self
            .cards()
            .iter()
            .filter(|c| jbb_core::model::is_issue_id(&c.id))
            .filter(|c| known.and_then(|k| k.get(&c.id)).is_none_or(|(_, at)| *at != c.updated_ms) || unchecked.is_some_and(|u| u.contains(&c.id)))
            .filter(|c| pending.and_then(|p| p.get(&c.id)).is_none_or(|p| p.version != c.updated_ms || now >= p.started + BOARDS_RETRY))
            .map(|c| (c.id.clone(), c.updated_ms))
            .collect();
        if ask.is_empty() {
            return;
        }
        self.members_seq += 1;
        let seq = self.members_seq;
        self.members_asked.entry(predicate.clone()).or_default().extend(ask.iter().map(|(id, version)| (id.clone(), MemberAsk { version: *version, started: now, seq, reading: true })));
        self.engine.send(Cmd::BoardMembers { board, predicate, ids: ask, seq });
    }

    /// Filter `predicate` answered ask `seq`: for the cards it is still the latest ask of (not
    /// asked again since, the card changed or a board with it read again), as they were then.
    pub(super) fn members_arrived(&mut self, predicate: &str, seq: u64, picked: &HashSet<String>, settled: HashSet<String>) {
        let Some(asks) = self.members_asked.get_mut(predicate) else { return };
        let mut unchecked = self.members_unchecked.get_mut(predicate);
        for ask in asks.values_mut().filter(|ask| ask.seq == seq) {
            ask.reading = false;
        }
        let known = self.board_members.entry(predicate.to_owned()).or_default();
        for id in settled {
            let Some(at) = asks.get(&id).filter(|ask| ask.seq == seq).map(|ask| ask.version) else { continue };
            asks.remove(&id);
            if let Some(unchecked) = unchecked.as_mut() {
                unchecked.remove(&id);
            }
            let member = picked.contains(&id);
            self.members_live.entry(predicate.to_owned()).or_default().insert(id.clone());
            known.insert(id, (member, at));
        }
        if asks.is_empty() {
            self.members_asked.remove(predicate);
        }
        if unchecked.is_some_and(|u| u.is_empty()) {
            self.members_unchecked.remove(predicate);
        }
    }

    /// Whether filter `predicate` picks card `c`, if known as it is now (an answer taking it in,
    /// doubted since, isn't). Kept by filter, not by board: a board read again with another
    /// filter starts unknown.
    fn member_in(&self, predicate: &str, c: &Card) -> Option<bool> {
        let doubted = self.members_unchecked.get(predicate).is_some_and(|u| u.contains(&c.id));
        self.board_members.get(predicate)?.get(&c.id).filter(|(member, at)| *at == c.updated_ms && !(*member && doubted)).map(|(m, _)| *m)
    }

    /// Whether the board shown is asking its filter about card `c` again: where it shows now is
    /// the last answer (or a guess by project), and may change.
    pub fn member_pending(&self, c: &Card) -> bool {
        self.view_prefs().columns == Columns::Board
            && self.list_board().and_then(Board::predicate).and_then(|p| self.members_asked.get(&p)).is_some_and(|asks| asks.get(&c.id).is_some_and(|a| a.reading))
    }

    /// From `poll`: the open board's boards read again when due, cards unanswered asked about
    /// again, and a wake for the next of either.
    pub fn boards_tick(&mut self, now: f64, tx: &mut Tx) {
        self.ask_child_boards();
        if let Some(at) = self.next_child_boards_ask().filter(|at| *at > now) {
            tx.wake_at(at);
        }
        if !self.on_board() {
            return;
        }
        // The board shown was found changed in Jira (by an advance, say): read again now, not
        // when its reading is due.
        // Once per finding (a reading that fails waits for its retry).
        if let Some((b, source, e, _)) = self.list_board_read()
            && self.engine.board_forgotten_since(b.id, e.max(self.rereads.get(&source).copied().unwrap_or_default()))
        {
            self.reread_boards(source);
        }
        let mut next = self.next_board_ask();
        if next.is_some_and(|at| now >= at) {
            self.ask_boards();
            next = self.next_board_ask();
        }
        if let Some(at) = next.filter(|at| *at > now) {
            tx.wake_at(at);
        }
    }

    /// When the open board next reads its boards, or asks again about a card of the list its
    /// filter left unanswered.
    fn next_board_ask(&self) -> Option<f64> {
        let boards = self.board_sources().filter_map(|source| self.boards_asked.get(&source).copied().flatten());
        let pending = (!self.members_asked.is_empty() && self.view_prefs().columns == Columns::Board)
            .then(|| self.list_board()?.predicate())
            .flatten()
            .and_then(|p| self.members_asked.get(&p));
        let retry = pending.into_iter().flat_map(|pending| {
            self.cards().iter().filter_map(|c| pending.get(&c.id).map(|ask| ask.started + BOARDS_RETRY))
        });
        boards.chain(retry).min_by(f64::total_cmp)
    }

    /// How the column of a card of `project` in `status` reads, as the open list's board shows
    /// columns: the Jira board's column holding the status (that of the board shown, if it's one
    /// of the project's, else the first of them that maps it), else the status; or the category.
    pub fn column_label(&self, project: &str, status: &Status) -> String {
        match self.view_prefs().columns {
            Columns::Category => status.category.label().to_owned(),
            Columns::Status => status.name.clone(),
            Columns::Board => self.board_column(project, &status.id).unwrap_or_else(|| status.name.clone()),
        }
    }

    fn board_column(&self, project: &str, status_id: &str) -> Option<String> {
        let (boards, _) = self.project_boards.get(project)?;
        let source = BoardSource::Project(project.to_owned());
        let shown = self.list_board().map(|b| b.id);
        let board = boards
            .iter()
            .map(|b| self.newest_copy(b.id, &source).map_or(b, |(b, ..)| b))
            .filter(|b| b.shows(status_id))
            .min_by_key(|b| Some(b.id) != shown)?;
        Some(board.columns[board.column_of(status_id)?].name.clone())
    }

    /// The projects whose boards name the columns of the open epic's children, when the board
    /// shows Jira's columns: theirs, the epic's own first, at most [`CHILD_PROJECTS`].
    fn child_projects(&self) -> Vec<String> {
        if self.view_prefs().columns != Columns::Board {
            return Vec::new();
        }
        let Some(d) = self.selected.as_deref().and_then(|k| self.details.get(k)) else { return Vec::new() };
        let epic = self.card(&d.card.key).unwrap_or(&d.card);
        if !epic.same_issue(&d.card) || epic.kind.kind() != Kind::Epic {
            return Vec::new();
        }
        let mut projects: Vec<String> = Vec::new();
        for c in &d.children {
            if !c.project_key.is_empty() && !projects.contains(&c.project_key) {
                projects.push(c.project_key.clone());
            }
        }
        // Stable: the others stay in the order their children come.
        projects.sort_by_key(|p| *p != epic.project_key);
        projects.truncate(CHILD_PROJECTS);
        projects
    }

    /// Reads the boards of the open epic's children's projects never read, or due again.
    fn ask_child_boards(&mut self) {
        for project in self.child_projects() {
            let source = BoardSource::Project(project);
            let due = match self.boards_asked.get(&source) {
                None => true,
                Some(Some(at)) => self.now >= *at,
                Some(None) => false,
            };
            if due {
                self.read_boards(source);
            }
        }
    }

    /// When the boards of the open epic's children's projects are next read.
    fn next_child_boards_ask(&self) -> Option<f64> {
        self.child_projects().into_iter().filter_map(|p| self.boards_asked.get(&BoardSource::Project(p)).copied().flatten()).min_by(f64::total_cmp)
    }

    fn read_boards(&mut self, source: BoardSource) {
        self.boards_asked.insert(source.clone(), None);
        let cmd = match source {
            BoardSource::Project(project) => Cmd::ProjectBoards { project },
            BoardSource::Picked(board) => Cmd::BoardConfig { board },
        };
        self.engine.send(cmd);
    }

    /// Project `project`'s boards as Jira had them at `read_at` (read whole: `complete`).
    pub(super) fn boards_arrived(&mut self, project: String, boards: Result<Vec<Board>, String>, statuses: Vec<jbb_core::model::Status>, read: (u64, Instant), complete: bool) {
        if !statuses.is_empty() {
            self.project_statuses.insert(project.clone(), statuses);
        }
        self.board_reads_arrived(BoardSource::Project(project), boards, read, complete);
    }

    pub(super) fn board_config_arrived(&mut self, id: u64, board: Result<Option<Board>, String>, read: (u64, Instant)) {
        self.board_reads_arrived(BoardSource::Picked(id), board.map(|b| b.into_iter().collect()), read, true);
    }

    fn board_reads_arrived(&mut self, source: BoardSource, boards: Result<Vec<Board>, String>, (epoch, read_at): (u64, Instant), complete: bool) {
        match boards {
            // A board was found changed while these were read: they may hold it as it was.
            Ok(_) if epoch != self.engine.boards_epoch() => self.read_boards(source),
            // Older than what's here.
            Ok(_) if matches!(&source, BoardSource::Project(project) if self.project_boards.get(project).is_some_and(|(_, e)| *e > epoch)) => {}
            Ok(b) => {
                self.boards_failed.remove(&source);
                let missing = match source {
                    BoardSource::Picked(id) if b.is_empty() => {
                        self.unavailable_picks.insert(id);
                        Some(id)
                    }
                    BoardSource::Picked(id) => {
                        self.unavailable_picks.remove(&id);
                        None
                    }
                    BoardSource::Project(_) => None,
                };
                let again = if complete && missing.is_none() { BOARDS_FRESH } else { BOARDS_RETRY };
                self.boards_asked.insert(source.clone(), Some(self.now + again));
                // A move still deciding is called off when its board comes back remapped, read
                // with its copy's project or later than its copy (an older copy another project
                // still holds says nothing), or gone from its copy's project read whole: it may no
                // longer lead where it was dropped. Missing from a reading in part says nothing.
                let off: Vec<String> = self
                    .moving
                    .iter()
                    .filter(|(_, m)| {
                        !m.walking
                            && m.board.as_ref().is_some_and(|c| match b.iter().find(|x| x.id == c.board.id) {
                                Some(now) => *now != c.board && (c.source == source || c.read_at.is_none_or(|t| read_at > t)),
                                None => (complete && c.source == source) || (missing == Some(c.board.id) && c.read_at.is_none_or(|t| read_at > t)),
                            })
                    })
                    .map(|(k, _)| k.clone())
                    .collect();
                for k in off {
                    self.moving.remove(&k);
                    self.drop_choice(&k);
                }
                // Their filters may pick other cards now: asked again, and answers to the asks
                // made before dropped.
                let read: Vec<String> = b.iter().filter_map(Board::predicate).collect();
                self.doubt_members(|p| read.iter().any(|r| r == p));
                // Each board's copy from this source. A complete reading removes its missing copies.
                for x in &b {
                    let by = self.board_copies.entry(x.id).or_default();
                    if by.get(&source).is_none_or(|c| c.read_at.is_none_or(|t| read_at >= t)) {
                        by.insert(source.clone(), BoardCopy { board: x.clone(), epoch, source: source.clone(), read_at: Some(read_at) });
                    }
                }
                // Confirmed: each board read, and (read whole) the source's others, gone.
                self.boards_cached.retain(|(s, id)| *s != source || (!complete && !b.iter().any(|x| x.id == *id)));
                if complete {
                    for (id, by) in &mut self.board_copies {
                        if !b.iter().any(|x| x.id == *id) {
                            by.remove(&source);
                        }
                    }
                    self.board_copies.retain(|_, by| !by.is_empty());
                }
                if let BoardSource::Project(project) = source {
                    // A reading in part says nothing of the boards it left out: they stay.
                    let b = match self.project_boards.remove(&project) {
                        Some((mut known, _)) if !complete => {
                            jbb_core::board::merge_read(&mut known, b);
                            known
                        }
                        _ => b,
                    };
                    self.project_boards.insert(project, (b, epoch));
                }
                self.ask_members();
            }
            Err(e) => {
                eprintln!("jbb: {e}");
                self.boards_asked.insert(source.clone(), Some(self.now + BOARDS_RETRY));
                self.boards_failed.insert(source);
            }
        }
    }

    pub fn board_layout(&self) -> Layout {
        // No columns yet: nothing to step through, carry a card to or fold.
        if self.board_columns_pending() {
            return Layout { lanes: vec![kanban::Lane { id: "all".into(), title: String::new(), who: None, cells: Vec::new() }], ..Layout::default() };
        }
        let moving = self.moving_cols();
        let cards = self.cards();
        let project = self.main_project();
        let membership_project = self.membership_project(project.clone());
        let board = self.list_board();
        let predicate = board.and_then(Board::predicate);
        let input = kanban::Input {
            prefs: self.view_prefs(),
            board,
            members: predicate.as_ref().and_then(|p| self.board_members.get(p)),
            statuses: project.as_deref().and_then(|p| self.project_statuses.get(p)).map_or(&[][..], Vec::as_slice),
            project: membership_project.as_deref(),
            done_since: self.kanban.hide_old_done.then(|| (self.clock)() / 1000 - kanban::OLD_DONE_DAYS * 86_400),
            me: self.me.as_ref().map(|u| u.account_id.as_str()),
            moving: &moving,
        };
        let mut lay = kanban::layout(cards, &self.filtered_card_indices, &input, |c| self.display_status(c));
        lay.unsure = self.guessed(&moving);
        lay
    }

    /// Where each card on its way to a column goes (by key, the column's id): a move, or a form
    /// walking it there.
    fn moving_cols(&self) -> HashMap<String, String> {
        let mut moving: HashMap<String, String> = self.moving.iter().map(|(k, m)| (k.clone(), m.col.id.clone())).collect();
        let cards = self.cards();
        for form in self.fields_form.iter().chain(&self.fields_waiting) {
            if let Some(walk) = &form.walk
                && cards.iter().any(|c| form.previews(c))
            {
                moving.entry(form.key.clone()).or_insert_with(|| kanban::board_col_id(walk.board.id, &walk.column));
            }
        }
        moving
    }

    /// The open list's cards (by index) the board shown places by a guess (no answer of this
    /// session for the card as it is) while its filter is asked about them: they may change
    /// column. One re-checked with an answer of this session stays where it is, unremarked; one
    /// `moving` goes where it's carried.
    fn guessed(&self, moving: &HashMap<String, String>) -> HashSet<usize> {
        if self.board_columns_pending() || self.view_prefs().columns != Columns::Board {
            return HashSet::new();
        }
        let Some(p) = self.list_board().and_then(Board::predicate) else { return HashSet::new() };
        let Some(asks) = self.members_asked.get(&p) else { return HashSet::new() };
        let live = self.members_live.get(&p);
        let answered = |c: &Card| live.is_some_and(|l| l.contains(&c.id)) && self.board_members.get(&p).and_then(|m| m.get(&c.id)).is_some_and(|(_, at)| *at == c.updated_ms);
        let cards = self.cards();
        (0..cards.len()).filter(|&i| asks.get(&cards[i].id).is_some_and(|a| a.reading) && !moving.contains_key(&cards[i].key) && !answered(&cards[i])).collect()
    }

    /// Whether a card the board draws is placed by a guess, faded, while its filter is asked
    /// about it (see [`App::board_layout`]'s `unsure`). One it doesn't draw (left out by the quick
    /// filters, done long ago, in a folded column) fades nothing.
    pub(super) fn placing(&self) -> bool {
        if self.guessed(&self.moving_cols()).is_empty() {
            return false;
        }
        let lay = self.board_layout();
        lay.cols.iter().enumerate().any(|(c, col)| !self.folded(col) && lay.column(c).iter().any(|i| lay.unsure.contains(i)))
    }

    pub fn folded(&self, c: &Col) -> bool {
        self.kanban.views.get(self.current_section()).is_some_and(|v| v.collapsed.contains(&c.id))
    }

    fn selected_index(&self) -> Option<usize> {
        let key = self.selected.as_deref()?;
        self.cards().iter().position(|c| c.key == key)
    }

    // -----------------------------------------------------------------------------------------
    // Preferences

    /// Shows the open list as a board, or back as the list.
    pub fn toggle_board(&mut self, tx: &mut Tx) {
        if self.in_inbox() {
            self.toast("A caixa de entrada não tem quadro: ela já se ordena pelo que pede atenção.".into(), false);
            return;
        }
        let on = !self.on_board();
        self.edit_view(ViewEdit::Board(on));
        self.dragging = None;
        if on {
            self.ask_boards();
            // Once the search has its own results, keep the selection or take the first card.
            let l = self.board_layout();
            if !self.showing_previous_query()
                && self.selected_index().and_then(|i| l.find(i)).is_none()
                && let Some(i) = l.first(&|c| self.folded(c))
            {
                let key = self.cards()[i].key.clone();
                self.select(&key, false, tx);
            }
            if let Some(key) = self.selected.clone() {
                tx.scroll_into_view(format!("bcard-{key}"));
            }
        } else if let Some(key) = self.selected.clone() {
            tx.scroll_into_view(format!("row-{key}"));
        }
    }

    pub fn set_columns(&mut self, c: Columns) {
        self.edit_view(ViewEdit::Columns(c));
        self.ask_boards();
    }

    pub fn set_lanes(&mut self, l: Lanes) {
        self.edit_view(ViewEdit::Lanes(l));
    }

    pub fn cycle_columns(&mut self) {
        let next = self.view_prefs().columns.next();
        self.set_columns(next);
        self.toast(format!("Colunas: {}", next.label().to_lowercase()), false);
    }

    pub fn cycle_lanes(&mut self) {
        let next = self.view_prefs().lanes.next();
        self.set_lanes(next);
        self.toast(format!("Raias: {}", next.label().to_lowercase()), false);
    }

    // Each sets the value it leads to, so a change made before the saved ones came lands as
    // meant over them.

    pub fn toggle_compact(&mut self) {
        let on = !self.kanban.compact;
        self.edit_prefs(Edit::Compact(on));
    }

    pub fn toggle_take_on_start(&mut self) {
        let on = !self.kanban.take_on_start;
        self.edit_prefs(Edit::TakeOnStart(on));
    }

    pub fn toggle_walk(&mut self) {
        let on = !self.kanban.walk;
        self.edit_prefs(Edit::Walk(on));
    }

    pub fn toggle_hide_old_done(&mut self) {
        let on = !self.kanban.hide_old_done;
        self.edit_prefs(Edit::HideOldDone(on));
    }

    /// Takes board `id`'s columns for the open list.
    pub fn pick_board(&mut self, id: u64) {
        let project = self.known_board_project(id, self.main_project());
        self.edit_view(ViewEdit::Pick(id, project));
        self.ask_boards();
    }

    pub fn pick_automatic_board(&mut self) {
        self.edit_view(ViewEdit::AutoBoard);
        self.ask_boards();
    }

    /// Folds column `id` of the open list down to its count, or opens it again.
    pub fn toggle_fold(&mut self, id: &str) {
        let fold = !self.kanban.views.get(self.current_section()).is_some_and(|v| v.collapsed.contains(id));
        self.edit_view(ViewEdit::Fold(id.to_owned(), fold));
    }

    /// Folds the selected card's column; the selection moves to a column still open.
    pub fn fold_current(&mut self, tx: &mut Tx) {
        let l = self.board_layout();
        let Some((c, _)) = self.selected_index().and_then(|i| l.find(i)) else { return };
        let id = l.cols[c].id.clone();
        self.fold_column(&id, tx);
    }

    /// Folds column `id`, or opens it; folding the selected card's, the selection moves to a
    /// column still open (as from its button or its menu: never left on a card not shown).
    pub fn fold_column(&mut self, id: &str, tx: &mut Tx) {
        let l = self.board_layout();
        let folding = !self.kanban.views.get(self.current_section()).is_some_and(|v| v.collapsed.contains(id));
        self.toggle_fold(id);
        let Some(i) = self.selected_index().filter(|&i| folding && l.find(i).is_some_and(|(c, _)| l.cols[c].id == id)) else { return };
        let folded = |x: &Col| self.folded(x);
        if let Some(n) = l.horizontal(i, 1, &folded).or_else(|| l.horizontal(i, -1, &folded)) {
            let key = self.cards()[n].key.clone();
            self.board_select(&key, true, tx);
        }
    }

    // -----------------------------------------------------------------------------------------
    // Moving around

    /// Selects `key` on the board, scrolled into view; `focus`: the keyboard moved there, and
    /// focus follows (with its ring).
    pub fn board_select(&mut self, key: &str, focus: bool, tx: &mut Tx) {
        if self.selected.as_deref() != Some(key) {
            self.select(key, false, tx);
        }
        tx.scroll_into_view(format!("bcard-{key}"));
        if focus {
            tx.focus(format!("bcard-{key}"), true);
        }
    }

    /// Opens card `key` in the panel beside the board.
    pub fn open_board_detail(&mut self, key: &str, tx: &mut Tx) {
        self.board_select(key, false, tx);
        self.board_detail = true;
    }

    /// The card `dx` columns or `dy` cards over from the selected one.
    pub fn board_step(&mut self, dx: isize, dy: isize, tx: &mut Tx) {
        let l = self.board_layout();
        let folded = |c: &Col| self.folded(c);
        let next = match self.selected_index().filter(|&i| l.find(i).is_some()) {
            None => l.first(&folded),
            Some(i) if dx != 0 => l.horizontal(i, dx, &folded),
            // Up or down from a card of a folded column (folded since, or kept so): the nearest
            // column open takes it, as when its column is folded here.
            Some(i) if l.find(i).is_some_and(|(c, _)| folded(&l.cols[c])) => l.horizontal(i, 1, &folded).or_else(|| l.horizontal(i, -1, &folded)),
            Some(i) => l.vertical(i, dy),
        };
        if let Some(i) = next {
            let key = self.cards()[i].key.clone();
            self.board_select(&key, true, tx);
        }
    }

    /// Moves the selected card to the column `delta` over.
    pub fn board_shift(&mut self, delta: isize, tx: &mut Tx) {
        let Some(key) = self.selected.clone() else { return };
        let l = self.board_layout();
        let Some((c, _)) = self.selected_index().and_then(|i| l.find(i)) else { return };
        match l.neighbour(c, delta) {
            Some(to) => {
                self.move_to(&key, &l, to, tx);
                tx.focus(format!("bcard-{key}"), true);
            }
            None => self.toast(format!("{key} já está na {} coluna", if delta < 0 { "primeira" } else { "última" }), false),
        }
    }

    /// Asks for card `key`'s transitions where it is now (by its issue's id, whatever key Jira
    /// gives it), unless already asked for that issue there: the request.
    fn ask_moves(&mut self, key: &str) -> u64 {
        let (status, issue) = self.card(key).map(|c| (c.status.id.clone(), c.id.clone())).unwrap_or_default();
        if let Some((req, st, is)) = self.move_asks.get(key)
            && *st == status
            && *is == issue
            && self.status_req(key) == Some(*req)
        {
            return *req;
        }
        let req = self.next_status_req(key);
        self.transitions.remove(key);
        self.boards.remove(key);
        self.boards_live.remove(key);
        self.status_asked.insert(key.to_owned(), status.clone());
        self.move_asks.insert(key.to_owned(), (req, status, issue.clone()));
        self.engine.send(Cmd::Transitions { key: key.to_owned(), req, issue });
        req
    }

    /// The board's request for `key`'s transitions failed: the next move asks again.
    pub(super) fn moves_failed(&mut self, key: &str) {
        self.moving.remove(key);
        self.move_asks.remove(key);
        self.drop_choice(key);
    }

    /// Whether card `key` is still on its way somewhere (a move, a change not yet saved).
    pub fn board_busy(&self, key: &str) -> bool {
        self.moving.contains_key(key) || self.taking.contains(key) || self.status_waits(key) || self.pending.get(key).is_some_and(|p| !p.confirmed)
    }

    /// The transitions known for card `key` where it is now (asked by the board or the menu).
    pub fn known_moves(&self, key: &str) -> Option<&[Transition]> {
        let status = self.card(key).map(|c| c.status.id.as_str())?;
        if self.status_asked.get(key).map(String::as_str) != Some(status) {
            return None;
        }
        self.transitions.get(key).map(Vec::as_slice)
    }

    /// Moves card `key` to column `to` of `l`: by the transition into it, else by walking the
    /// Jira board's columns on the way (`Prefs::walk`). Shown there at once.
    pub fn move_to(&mut self, key: &str, l: &Layout, to: usize, tx: &mut Tx) {
        let Some(col) = l.cols.get(to).cloned() else { return };
        if l.board.is_none() && self.view_prefs().columns == Columns::Board && self.view_prefs().picked.is_some() {
            self.toast("As colunas do board escolhido ainda não estão disponíveis".into(), true);
            return;
        }
        if !col.takes_cards() {
            self.toast(format!("“{}” mostra cards fora do board; não dá para mover para lá", col.title), true);
            return;
        }
        if let Some((_, name)) = &l.board
            && self.off_board(key)
        {
            // Shown by an answer being checked again: not known to be off yet.
            let text = if self.card(key).is_some_and(|c| self.member_pending(c)) {
                format!("Confirmando com o Jira se o board {name} mostra {key}. Tente de novo em instantes")
            } else {
                format!("O board {name} não mostra {key} (o filtro dele não o inclui), então não dá para movê-lo por ele")
            };
            self.toast(text, true);
            return;
        }
        if self.card(key).is_none_or(|c| col.holds(&c.status)) && !self.moving.contains_key(key) {
            return;
        }
        if self.board_busy(key) {
            self.toast(format!("{key} ainda está salvando a mudança anterior"), true);
            return;
        }
        // The board shown was found changed in Jira since it was read: read again first.
        if let Some((b, p, e, _)) = self.list_board_read().filter(|(b, ..)| l.board.as_ref().is_some_and(|(id, _)| *id == b.id))
            && self.engine.board_forgotten_since(b.id, e)
        {
            let name = b.name.clone();
            self.reread_boards(p);
            self.toast(format!("O board {name} mudou no Jira; relendo as colunas. Tente de novo em instantes"), true);
            return;
        }
        // The board shown as the cache kept it: its columns may lead elsewhere now.
        if let Some((b, p, ..)) = self.list_board_read().filter(|(b, ..)| l.board.as_ref().is_some_and(|(id, _)| *id == b.id))
            && self.boards_cached.contains(&(p, b.id))
        {
            self.toast(format!("Confirmando as colunas do board {} com o Jira. Tente de novo em instantes", b.name), true);
            return;
        }
        // The row shown under the key is another issue than the window's card by it now (the key
        // passed on): selecting looks the row's issue up, and nothing moves.
        if self.cards().iter().find(|c| c.key == key).is_some_and(|row| self.card(key).is_some_and(|c| !c.same_issue(row))) {
            self.select(key, false, tx);
            return;
        }
        let from = self.cards().iter().position(|c| c.key == key).and_then(|i| l.find(i)).map(|(c, _)| c);
        self.board_select(key, false, tx);
        // The key passed on to another issue: that one is being looked up, and nothing moves.
        if self.selected.as_deref() != Some(key) {
            return;
        }
        let Some(card) = self.card(key).cloned() else { return };
        self.menu = None;
        tx.animated();
        let req = self.ask_moves(key);
        // The copy shown, with the reading it came from (the list's project's or the picked
        // board's, not necessarily the card's).
        let board = self.list_board_read().filter(|(b, ..)| l.board.as_ref().is_some_and(|(id, _)| *id == b.id)).map(|(b, source, epoch, read_at)| BoardCopy { board: b.clone(), epoch, source, read_at });
        let project = self.membership_project(self.main_project());
        self.moving.insert(key.to_owned(), Move { col, req, card, board, forward: from.is_some_and(|f| to > f), project, walking: false, choosing: false });
        self.resolve_move(key);
    }

    /// Whether the card is shown under "Fora do board" regardless of status.
    fn off_board(&self, key: &str) -> bool {
        self.card(key).is_some_and(|c| self.left_out(c, self.list_board().and_then(Board::predicate).as_deref(), self.membership_project(self.main_project()).as_deref()))
    }

    /// Uses the board's filter when known and the associated project as the fallback.
    fn left_out(&self, c: &Card, filter: Option<&str>, project: Option<&str>) -> bool {
        match filter.and_then(|p| self.member_in(p, c)) {
            Some(member) => !member,
            None => project.is_none_or(|p| p != c.project_key),
        }
    }

    /// Whether a card carried from column `from` and dropped on `to` would walk the Jira board's
    /// columns there, wanting a transition straight into it: the same terms as the move.
    pub fn walks_to(&self, l: &Layout, from: &str, to: &Col) -> bool {
        let at = |id: &str| l.cols.iter().position(|c| c.id == id);
        self.kanban.walk && l.board.is_some() && to.takes_cards() && at(from).zip(at(&to.id)).is_some_and(|(f, t)| t > f)
    }

    /// Whether move `m` of `key` still stands: its request is the one answered, the card the
    /// same issue in the status it left, and (made on a board) not left out by that board, nor
    /// that board found changed since it was read (an advance of another card, say).
    fn move_holds(&self, key: &str, m: &Move) -> bool {
        self.status_req(key) == Some(m.req)
            && !self.board_gone(m)
            && self.card(key).is_some_and(|c| c.same_issue(&m.card) && c.status.id == m.card.status.id && m.board.as_ref().is_none_or(|x| !self.left_out(c, x.board.predicate().as_deref(), m.project.as_deref())))
    }

    /// Whether move `m`'s board was found changed in Jira since it was read.
    fn board_gone(&self, m: &Move) -> bool {
        m.board.as_ref().is_some_and(|c| self.engine.board_forgotten_since(c.board.id, c.epoch))
    }

    /// Move `m` was called off for its board found changed in Jira: said, and the boards it was
    /// read with read again (unless on their way).
    fn board_changed(&mut self, m: &Move) {
        if let Some(c) = &m.board {
            self.toast(format!("O board {} mudou no Jira; {} ficou onde estava. Relendo as colunas", c.board.name, m.card.key), true);
            self.forget_board_of(m);
        }
    }

    /// Move `m`'s board turned out changed: the boards it was read with are read again.
    fn forget_board_of(&mut self, m: &Move) {
        let source = m.board.as_ref().map_or_else(|| BoardSource::Project(m.card.project_key.clone()), |c| c.source.clone());
        self.reread_boards(source);
    }

    /// Whether a card moved now would become mine (`Prefs::take_on_start`), once it lands "in
    /// progress": started, so not already in progress (nobody on work under way is no start).
    fn takes(&self, key: &str) -> bool {
        self.kanban.take_on_start && self.me.is_some() && self.card(key).is_some_and(|c| c.assignee.is_none() && c.status.category != jbb_core::model::Category::InProgress)
    }

    /// Goes on with the move of `key` once its transitions are known. It may land after the
    /// person went on to another card: their menu stays.
    pub(super) fn resolve_move(&mut self, key: &str) {
        let Some(m) = self.moving.get(key).filter(|m| !m.walking && !m.choosing).cloned() else { return };
        if !self.move_holds(key, &m) {
            self.moving.remove(key);
            if self.board_gone(&m) {
                self.board_changed(&m);
            }
            return;
        }
        let Some(ts) = self.known_moves(key) else { return };
        let into: Vec<Transition> = ts.iter().filter(|t| m.col.holds(&t.to)).cloned().collect();
        let menu = self.menu.take();
        match into.as_slice() {
            [t] => {
                self.moving.remove(key);
                self.take_transition(key, &m.card, t);
            }
            [_, ..] => {
                if let Some(x) = self.moving.get_mut(key) {
                    x.choosing = true;
                }
                self.choices_waiting.push(MoveChoice { key: key.to_owned(), column: m.col.title.clone(), options: into });
                self.next_choice();
            }
            [] => match m.board.clone().filter(|_| self.kanban.walk && m.forward) {
                Some(BoardCopy { board, epoch, .. }) => {
                    if let Some(x) = self.moving.get_mut(key) {
                        x.walking = true;
                    }
                    self.boards_read.insert(key.to_owned(), epoch);
                    let take = self.takes(key);
                    self.advance(key, board, m.col.title.clone());
                    if self.advancing.contains(key) {
                        if take {
                            self.take_after.insert(key.to_owned(), m.card.clone());
                        }
                    } else {
                        // Refused (the board changed since it was read): back where it was, and
                        // the boards it came with read again.
                        self.moving.remove(key);
                        self.forget_board_of(&m);
                    }
                }
                None => {
                    self.moving.remove(key);
                    let why = if m.forward && !self.kanban.walk { " (o avanço por etapas está desligado)" } else { "" };
                    self.toast(format!("Nenhuma transição leva {key} direto para {}{why}", m.col.title), true);
                }
            },
        }
        self.menu = menu;
    }

    /// Takes transition `t` of card `key` (still `card`), to become mine when it lands "in
    /// progress" if nobody has it.
    fn take_transition(&mut self, key: &str, card: &Card, t: &Transition) {
        let take = self.takes(key);
        if self.transition_of(key, t, Some(card)) && take {
            self.take_after.insert(key.to_owned(), card.clone());
        }
    }

    /// The person picked option `i` of [`App::board_choice`], asked for card `key` (another
    /// card's by now, or no such option: nothing happens).
    pub fn board_pick(&mut self, key: &str, i: usize) {
        let Some(t) = self.board_choice.as_ref().filter(|c| c.key == key).and_then(|c| c.options.get(i)).cloned() else { return };
        let Some(ch) = self.board_choice.take() else { return };
        if let Some(m) = self.moving.remove(&ch.key) {
            if self.move_holds(&ch.key, &m) {
                self.take_transition(&ch.key, &m.card, &t);
            } else {
                self.toast(format!("{} mudou enquanto você escolhia; tente de novo", ch.key), true);
            }
        }
        self.next_choice();
    }

    /// The person closed [`App::board_choice`]: the card stays where it was.
    pub fn board_unchoose(&mut self) {
        if let Some(ch) = self.board_choice.take() {
            self.moving.remove(&ch.key);
        }
        self.next_choice();
    }

    /// Shows the next choice waiting, once none is shown.
    fn next_choice(&mut self) {
        if self.board_choice.is_none() && !self.choices_waiting.is_empty() {
            self.board_choice = Some(self.choices_waiting.remove(0));
        }
    }

    /// Card `key`'s move was called off: its choice, shown or waiting, goes.
    fn drop_choice(&mut self, key: &str) {
        self.choices_waiting.retain(|c| c.key != key);
        if self.board_choice.as_ref().is_some_and(|c| c.key == key) {
            self.board_choice = None;
        }
        self.next_choice();
    }

    /// The source's boards may have changed: read again, unless already on their way. The copies
    /// here stay meanwhile: a move on one found changed is called off by itself (see
    /// [`App::board_gone`]), and moves on the others go on.
    fn reread_boards(&mut self, source: BoardSource) {
        self.rereads.insert(source.clone(), self.engine.boards_epoch());
        if self.boards_asked.get(&source) != Some(&None) {
            self.read_boards(source);
        }
    }

    /// A card change of `key` landed (`ok`) or didn't: a walk's move ends, and a card moved into
    /// "in progress" with nobody on it becomes mine, as Jira has it then (its workflow may have
    /// given it someone on the way). Another card's menu stays as it is.
    pub(super) fn move_landed(&mut self, key: &str, ok: bool) {
        if let Some(m) = self.moving.get(key).filter(|m| m.walking).cloned() {
            self.moving.remove(key);
            if !ok {
                self.forget_board_of(&m);
            }
        }
        // Not over a change of the person's own still settling (it decides who has the card).
        if let Some(card) = self.take_after.remove(key)
            && ok
            && !self.advancing.contains(key)
            && !self.pending.get(key).is_some_and(|p| !p.confirmed)
            && let Some(me) = self.me.clone()
            && let Some(now) = self.card(key).filter(|c| c.same_issue(&card))
        {
            let issue = if now.id.is_empty() { card.id } else { now.id.clone() };
            self.taking.insert(key.to_owned());
            self.engine.send(Cmd::TakeIfFree { key: key.to_owned(), issue, me: Box::new(me) });
        }
    }

    /// Whether a move of card `key` dropped on the board waits for its transitions to be read
    /// (not for the person to pick one): on its way, as far as the person is concerned.
    pub(super) fn move_reading(&self, key: &str) -> bool {
        self.moving.get(key).is_some_and(|m| !m.walking && !m.choosing)
    }

    /// A [`Cmd::TakeIfFree`] of card `key` ended: if it assigned the card to me (or failed),
    /// said, and the card read again.
    pub(super) fn taken(&mut self, key: String, issue: &str, result: Result<bool, String>) {
        self.taking.remove(&key);
        let mut change = 0;
        match result {
            Ok(false) => return,
            Ok(true) => {
                self.toast(format!("{key} atribuído a você"), false);
                change = self.took(&key, issue);
            }
            Err(e) => self.toast(format!("Não deu para atribuir {key} a você: {e}"), true),
        }
        self.ask_detail(key, Need::Refetch(change));
        self.refresh();
    }

    /// Jira assigned card `key` to me on its own: shown so at once, as a change of ours Jira took,
    /// until the refetch numbered as returned (0: none) says where it stands. Not over a change
    /// still waiting for Jira's word: a refusal of that one would take this one with it. Only on
    /// the issue it was asked by (`issue`; empty: whatever is under `key`): the key may have
    /// gone to another one since.
    fn took(&mut self, key: &str, issue: &str) -> u64 {
        let Some(me) = self.me.clone() else { return 0 };
        if self.pending.get(key).is_some_and(|p| !p.confirmed) {
            return 0;
        }
        // Under another key by now: a copy under this one is from before (shown so, it'd bring
        // the old key back).
        if !issue.is_empty() && self.lists.values().flat_map(|l| &l.cards).any(|c| c.id == issue && c.key != key) {
            return 0;
        }
        let Some(base) = self.known.get(key).or_else(|| self.card(key)).filter(|c| issue.is_empty() || c.id == issue).cloned() else { return 0 };
        let prior = self.pending.remove(key).map(Box::new);
        self.change_seq += 1;
        let mut p = Pending { before: base.clone(), field: Field::Assignee(Some(me)), shown: base.clone(), confirmed: true, id: self.change_seq, prior };
        p.shown = p.over(&base);
        self.put_card(&p.shown);
        self.pending.insert(key.to_owned(), p);
        self.change_seq
    }

    /// After every event: moves whose card changed under them (a refresh, the key passed on,
    /// the status menu asked again) are called off, and a drag of a card no longer here drops.
    pub(super) fn settle_moves(&mut self) {
        let stale: Vec<String> = self.moving.iter().filter(|(k, m)| !m.walking && !self.move_holds(k, m)).map(|(k, _)| k.clone()).collect();
        for k in stale {
            if let Some(m) = self.moving.remove(&k)
                && self.board_gone(&m)
            {
                self.board_changed(&m);
            }
            self.drop_choice(&k);
        }
        if self.dragging.as_ref().is_some_and(|g| self.card(&g.key).is_none_or(|c| !Self::holds_drawn(c, &g.held))) {
            self.dragging = None;
        }
    }

    // -----------------------------------------------------------------------------------------
    // Dragging

    /// The column under window point `p`, inside the board's viewport as last drawn.
    fn column_at(&self, [x, y]: [f32; 2]) -> Option<String> {
        let [bx, by, bw, bh] = self.board_rect.get()?;
        if x < bx || x >= bx + bw || y < by || y >= by + bh {
            return None;
        }
        self.col_spans.borrow().iter().find(|(_, a, b)| x >= *a && x < *b).map(|(id, ..)| id.clone())
    }

    /// A drag of card `key`, picked up from column `from`: it follows the pointer, and dropping
    /// it on another column moves it there.
    /// `held`: the card as drawn, by issue id and status.
    pub fn board_drag(&mut self, key: &str, held: &(String, String), from: &str, d: &Drag, tx: &mut Tx) {
        match d.phase {
            Phase::Down => {
                self.dragging = Some(Dragging { key: key.to_owned(), from: from.to_owned(), dx: 0.0, dy: 0.0, over: None, lifted: false, at: d.window_point(), held: held.clone() });
                self.drag_grab.set(None);
            }
            Phase::Move => {
                let at = d.window_point();
                let over = self.column_at(at);
                let Some(g) = self.dragging.as_mut().filter(|g| g.key == key) else { return };
                g.dx = d.dx;
                g.dy = d.dy;
                g.at = at;
                g.over = over;
                if !g.lifted && (d.dx.abs() > LIFT || d.dy.abs() > LIFT) {
                    g.lifted = true;
                    // What the card can reach shows on the columns while it's carried.
                    self.board_select(key, false, tx);
                    self.menu = None;
                    self.ask_moves(key);
                }
                // Held near the board's side, with columns past it: the board scrolls that way,
                // on and on (the pointer heard again while it stays) till the last shows.
                if let Some([bx, _, bw, _]) = self.board_rect.get()
                    && self.dragging.as_ref().is_some_and(|g| g.lifted)
                {
                    let spans = self.col_spans.borrow();
                    let (first, last) = (spans.first().map(|(_, l, _)| *l), spans.last().map(|(_, _, r)| *r));
                    let step = match (first, last) {
                        (_, Some(r)) if at[0] > bx + bw - EDGE && r > bx + bw + 1.0 => EDGE_STEP,
                        (Some(l), _) if at[0] < bx + EDGE && l < bx + BOARD_PAD - 1.0 => -EDGE_STEP,
                        _ => 0.0,
                    };
                    if let Some(l) = first.filter(|_| step != 0.0) {
                        tx.scroll_to_x("board-scroll", (bx + BOARD_PAD - l + step).max(0.0));
                        tx.drag_repeat_after(EDGE_EVERY);
                    }
                }
            }
            Phase::Up => {
                let Some(g) = self.dragging.take().filter(|g| g.key == key) else { return };
                tx.animated();
                if !g.lifted || d.cancelled() {
                    return;
                }
                // The card picked up, where it was: not another issue a refresh put under the key.
                if !self.card(key).is_some_and(|c| Self::holds_drawn(c, &g.held) && c.status.id == g.held.1) {
                    self.toast(format!("{key} mudou enquanto você o arrastava; tente de novo"), true);
                    return;
                }
                // Where it's let go, as drawn now (the board may have scrolled under it).
                let Some(to) = self.column_at(d.window_point()).filter(|o| *o != g.from) else { return };
                let l = self.board_layout();
                if let Some(c) = l.cols.iter().position(|c| c.id == to) {
                    self.move_to(key, &l, c, tx);
                }
            }
        }
    }

    /// Whether `c` is the issue drawn as `held` (its id and status; an empty id: the key's).
    fn holds_drawn(c: &Card, held: &(String, String)) -> bool {
        c.id.is_empty() || held.0.is_empty() || c.id == held.0
    }

    /// Whether the card being dragged has a transition into column `c` of `l` (`None`: not known
    /// yet).
    pub fn drag_reaches(&self, l: &Layout, c: &Col) -> Option<bool> {
        let g = self.dragging.as_ref().filter(|g| g.lifted)?;
        if !c.takes_cards() || (l.board.is_some() && self.off_board(&g.key)) {
            return Some(false);
        }
        let ts = self.known_moves(&g.key)?;
        Some(ts.iter().any(|t| c.holds(&t.to)))
    }

    /// Escape on the board: the choice of transition closes, a drag drops, then the panel closes.
    pub fn board_escape(&mut self, tx: &mut Tx) -> bool {
        if self.board_choice.is_some() {
            self.board_unchoose();
            return true;
        }
        if self.dragging.take().is_some() {
            return true;
        }
        if !self.board_detail {
            return false;
        }
        self.close_board_detail(tx);
        true
    }

    /// Closes the panel beside the board; the keyboard goes back to its card.
    pub fn close_board_detail(&mut self, tx: &mut Tx) {
        self.board_detail = false;
        self.board_covered.set(false);
        if matches!(self.menu, Some(Menu::ChildActions { .. })) {
            self.menu = None;
        }
        if let Some(key) = self.selected.clone() {
            self.board_select(&key, true, tx);
        }
    }

    /// Menus of the card live in its panel: it opens with them.
    pub fn board_menu(&mut self, m: Menu) {
        if self.selected.is_some() {
            self.board_detail = true;
        }
        self.open_menu(m);
    }
}
