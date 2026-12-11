//! The board view: the open list's cards in columns (a Jira board's, one per status, or one per
//! category), split into swimlanes when asked, and the preferences that shape it. Pure: the
//! state decides what to do with a layout, the UI draws it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io;

use jbb_core::board::Board;
use jbb_core::config;
use jbb_core::model::{Card, Category, Status, User};
use serde::{Deserialize, Serialize};

/// Where the columns come from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Columns {
    /// The columns of the project's Jira board; one per status while none is known.
    #[default]
    Board,
    Status,
    Category,
}

impl Columns {
    pub const ALL: [Columns; 3] = [Columns::Board, Columns::Status, Columns::Category];

    pub fn label(self) -> &'static str {
        match self {
            Columns::Board => "Colunas do board do Jira",
            Columns::Status => "Uma coluna por status",
            Columns::Category => "A fazer, em andamento, concluído",
        }
    }

    pub fn next(self) -> Self {
        Self::ALL[(Self::ALL.iter().position(|c| *c == self).unwrap_or(0) + 1) % Self::ALL.len()]
    }
}

/// How the cards are split into horizontal lanes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lanes {
    #[default]
    None,
    Assignee,
    Parent,
    Priority,
    Kind,
}

impl Lanes {
    pub const ALL: [Lanes; 5] = [Lanes::None, Lanes::Assignee, Lanes::Parent, Lanes::Priority, Lanes::Kind];

    pub fn label(self) -> &'static str {
        match self {
            Lanes::None => "Sem raias",
            Lanes::Assignee => "Por responsável",
            Lanes::Parent => "Por épico ou pai",
            Lanes::Priority => "Por prioridade",
            Lanes::Kind => "Por tipo",
        }
    }

    pub fn next(self) -> Self {
        Self::ALL[(Self::ALL.iter().position(|c| *c == self).unwrap_or(0) + 1) % Self::ALL.len()]
    }
}

/// How one list is shown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewPrefs {
    /// As a board (else as the list).
    pub board: bool,
    pub columns: Columns,
    pub lanes: Lanes,
    /// Columns folded down to their count, by [`Col::id`].
    pub collapsed: BTreeSet<String>,
    /// The Jira board whose columns it takes (else the one that shows the most of its cards).
    pub picked: Option<u64>,
    /// A known project of `picked`, used until the board's filter answers.
    pub picked_project: Option<String>,
}

/// The board's preferences, the same for every account: saved in `<config>/board.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// By list id.
    pub views: BTreeMap<String, ViewPrefs>,
    /// Cards on one line each.
    pub compact: bool,
    /// Moving a card nobody has into an "in progress" column assigns it to me.
    pub take_on_start: bool,
    /// Moving to a column no transition reaches directly walks the workflow through the columns
    /// on the way, as "Avançar até" does.
    pub walk: bool,
    /// Done cards untouched for [`OLD_DONE_DAYS`] days stay off the board, as on Jira's Kanban.
    pub hide_old_done: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self { views: BTreeMap::new(), compact: false, take_on_start: true, walk: true, hide_old_done: true }
    }
}

pub const OLD_DONE_DAYS: i64 = 14;

/// One change of [`Prefs`]: saved by making it again over what's on disk (another window may
/// have saved since), so it touches nothing else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    /// Of list `0`'s view.
    View(String, ViewEdit),
    Compact(bool),
    TakeOnStart(bool),
    Walk(bool),
    HideOldDone(bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewEdit {
    Board(bool),
    Columns(Columns),
    Lanes(Lanes),
    /// Column `0` folded, or not.
    Fold(String, bool),
    /// Board `0`, of project `1`, picked (its columns taken).
    Pick(u64, Option<String>),
    AutoBoard,
}

impl Edit {
    pub fn apply(&self, p: &mut Prefs) {
        match self {
            Self::View(id, e) => {
                let v = p.views.entry(id.clone()).or_default();
                match e {
                    ViewEdit::Board(on) => v.board = *on,
                    ViewEdit::Columns(c) => v.columns = *c,
                    ViewEdit::Lanes(l) => v.lanes = *l,
                    ViewEdit::Fold(col, true) => _ = v.collapsed.insert(col.clone()),
                    ViewEdit::Fold(col, false) => _ = v.collapsed.remove(col),
                    ViewEdit::Pick(board, project) => {
                        v.picked = Some(*board);
                        v.picked_project.clone_from(project);
                        v.columns = Columns::Board;
                    }
                    ViewEdit::AutoBoard => {
                        v.picked = None;
                        v.picked_project = None;
                    }
                }
            }
            Self::Compact(on) => p.compact = *on,
            Self::TakeOnStart(on) => p.take_on_start = *on,
            Self::Walk(on) => p.walk = *on,
            Self::HideOldDone(on) => p.hide_old_done = *on,
        }
    }
}

fn path() -> io::Result<std::path::PathBuf> {
    let base = config::dir()?;
    config::private_dir(&base)?;
    Ok(base.join("board.json"))
}

/// The saved preferences; none saved yet reads as the defaults.
pub fn load() -> io::Result<Prefs> {
    match config::read_private(&path()?) {
        Ok(body) => serde_json::from_str(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Prefs::default()),
        Err(e) => Err(e),
    }
}

/// Makes change `e` to the saved preferences, as they are now.
pub fn save(e: &Edit) -> io::Result<()> {
    let path = path()?;
    let _lock = config::lock_private(&path.with_file_name(".board.lock"))?;
    let mut p = load()?;
    e.apply(&mut p);
    let body = serde_json::to_vec_pretty(&p).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    config::write_private(&path, &body)
}

/// A column of the board as laid out.
#[derive(Clone, Debug, PartialEq)]
pub struct Col {
    /// Stable across readings: keys the column's elements.
    pub id: String,
    pub title: String,
    pub category: Category,
    /// The statuses a card dropped here may go to, by id, in the board's order.
    pub statuses: Vec<String>,
    /// Takes any status of `category` (the category columns).
    pub any_of_category: bool,
    /// Jira's WIP limit, for the whole board (the count here is only the list's cards).
    pub max: Option<u32>,
    /// The cards in it, every lane together.
    pub count: usize,
}

impl Col {
    /// Whether a card in status `s` belongs here.
    pub fn holds(&self, s: &Status) -> bool {
        if self.any_of_category {
            s.category == self.category
        } else {
            self.statuses.iter().any(|id| *id == s.id || (s.id.is_empty() && *id == s.name))
        }
    }

    /// Whether a card can be moved here (the column for cards off the board can't take any).
    pub fn takes_cards(&self) -> bool {
        self.any_of_category || !self.statuses.is_empty()
    }
}

/// A swimlane: the cards of one assignee, parent, priority or type, by column.
#[derive(Clone, Debug, PartialEq)]
pub struct Lane {
    pub id: String,
    pub title: String,
    /// Whose lane it is (by assignee), for the avatar.
    pub who: Option<User>,
    /// By column, the indices of the list's cards, in the list's order.
    pub cells: Vec<Vec<usize>>,
}

impl Lane {
    pub fn count(&self) -> usize {
        self.cells.iter().map(Vec::len).sum()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub cols: Vec<Col>,
    /// At least one, even with no cards, so the columns show.
    pub lanes: Vec<Lane>,
    /// The Jira board the columns are from, when they are.
    pub board: Option<(u64, String)>,
    /// Done cards left off for being old.
    pub hidden: usize,
    /// Cards (by index) whose place the board's filter is being asked about again: where they
    /// show is its last answer, or a guess (set by the state, which keeps the asks).
    pub unsure: HashSet<usize>,
}

/// What [`layout`] reads besides the cards.
pub struct Input<'a> {
    pub prefs: ViewPrefs,
    /// The project's Jira board, when known.
    pub board: Option<&'a Board>,
    /// Which issues (by id) the board's filter picks, as last answered, with the card's
    /// `updated_ms` each answer was for. A card changed since (or an answer doubted) keeps its
    /// last answer on screen while it's asked again: it doesn't leave its column meanwhile.
    pub members: Option<&'a HashMap<String, (bool, i64)>>,
    /// Every status of the project, when known: a column each by status, the empty ones too.
    pub statuses: &'a [Status],
    /// The project whose cards can be assumed to belong until the board's filter answers.
    pub project: Option<&'a str>,
    /// Done cards last updated before this (Unix seconds) are left off.
    pub done_since: Option<i64>,
    /// The signed-in account: its lane comes first.
    pub me: Option<&'a str>,
    /// Cards on their way to another column (by key, to the column's id): shown there already.
    pub moving: &'a HashMap<String, String>,
}

fn rank(c: Category) -> u8 {
    match c {
        Category::ToDo => 0,
        Category::InProgress => 1,
        Category::Done => 2,
    }
}

/// The status's id, or its name for a card cached before ids were kept.
fn status_id(s: &Status) -> &str {
    if s.id.is_empty() { &s.name } else { &s.id }
}

/// `cards[i]` for each `i` of `shown` (the list's rows, filtered and in order), in columns and lanes.
pub fn layout<'a>(cards: &'a [Card], shown: &[usize], input: &Input<'_>, status: impl Fn(&'a Card) -> &'a Status) -> Layout {
    let mut hidden = 0;
    let visible: Vec<usize> = shown
        .iter()
        .copied()
        .filter(|&i| cards.get(i).is_some())
        .filter(|&i| {
            let c = &cards[i];
            let old = status(c).category == Category::Done && input.done_since.is_some_and(|t| c.updated() < t) && !input.moving.contains_key(&c.key);
            hidden += usize::from(old);
            !old
        })
        .collect();
    let board = input.board.filter(|_| input.prefs.columns == Columns::Board);
    let visible_statuses = visible.iter().map(|&i| status(&cards[i]));
    let mut cols = match (input.prefs.columns, board) {
        (Columns::Category, _) => [Category::ToDo, Category::InProgress, Category::Done].into_iter().map(category_col).collect(),
        (_, Some(b)) => board_cols(b, visible_statuses),
        _ => status_cols(visible_statuses, input.board, input.statuses),
    };
    // Where each card goes: a move on its way first, then its status (on the board's project).
    let place = |c: &'a Card, cols: &[Col]| -> Option<usize> {
        if let Some(to) = input.moving.get(&c.key)
            && let Some(i) = cols.iter().position(|x| x.id == *to)
        {
            return Some(i);
        }
        if board.is_some() {
            let member = input.members.and_then(|m| m.get(&c.id)).map(|(m, _)| *m);
            if !member.unwrap_or_else(|| input.project.is_some_and(|p| p == c.project_key)) {
                return None;
            }
        }
        cols.iter().position(|x| x.holds(status(c)))
    };
    let places: Vec<Option<usize>> = visible.iter().map(|&i| place(&cards[i], &cols)).collect();
    let off = cols.len();
    if places.contains(&None) {
        cols.push(Col { id: "off".into(), title: "Fora do board".into(), category: Category::ToDo, statuses: Vec::new(), any_of_category: false, max: None, count: 0 });
    }
    let placed: Vec<(usize, usize)> = visible.iter().zip(places).map(|(&i, c)| (i, c.unwrap_or(off))).collect();
    for (_, col) in &placed {
        cols[*col].count += 1;
    }
    let lanes = lanes(cards, &placed, cols.len(), input);
    Layout { cols, lanes, board: board.map(|b| (b.id, b.name.clone())), hidden, unsure: HashSet::new() }
}

/// The board's columns that map a status (the others can never hold a card).
fn board_cols<'a>(b: &Board, statuses: impl Iterator<Item = &'a Status> + Clone) -> Vec<Col> {
    let mapped: Vec<_> = b.columns.iter().filter(|c| !c.statuses.is_empty()).collect();
    let last = mapped.len().saturating_sub(1);
    mapped
        .iter()
        .enumerate()
        .map(|(n, c)| {
            // The category of a card in it, else a guess from where it sits.
            let seen = statuses.clone().find(|s| c.statuses.iter().any(|id| id == status_id(s))).map(|s| s.category);
            let guess = if n == 0 { Category::ToDo } else if n == last { Category::Done } else { Category::InProgress };
            Col { id: board_col_id(b.id, &c.name), title: c.name.clone(), category: seen.unwrap_or(guess), statuses: c.statuses.clone(), any_of_category: false, max: c.max, count: 0 }
        })
        .collect()
}

/// The layout id of a Jira board's named column.
pub fn board_col_id(board: u64, column: &str) -> String {
    format!("b{board}-{column}")
}

/// A column taking any status of category `c`.
fn category_col(c: Category) -> Col {
    Col { id: format!("cat-{}", rank(c)), title: c.label().to_owned(), category: c, statuses: Vec::new(), any_of_category: true, max: None, count: 0 }
}

/// One column per status: the cards' and the project's (`known`; those the board shows, when
/// one is known), by category, then in the board's order, then by name. A category with no
/// status known still gets a column, of any of its statuses, so a card can always be started or
/// finished.
fn status_cols<'a>(visible: impl Iterator<Item = &'a Status>, board: Option<&Board>, known: &'a [Status]) -> Vec<Col> {
    let mut seen: Vec<&Status> = Vec::new();
    let others = known.iter().filter(|s| board.is_none_or(|b| b.shows(&s.id)));
    for s in visible.chain(others) {
        if !seen.iter().any(|x| status_id(x) == status_id(s)) {
            seen.push(s);
        }
    }
    let order = |s: &Status| -> (u8, usize, usize, String) {
        let on_board = board.and_then(|b| b.columns.iter().enumerate().find_map(|(ci, c)| c.statuses.iter().position(|id| id == status_id(s)).map(|si| (ci, si))));
        let (ci, si) = on_board.unwrap_or((usize::MAX, usize::MAX));
        (rank(s.category), ci, si, s.name.to_lowercase())
    };
    seen.sort_by_cached_key(|s| order(s));
    let mut cols: Vec<Col> = seen
        .into_iter()
        .map(|s| Col { id: format!("st-{}", status_id(s)), title: s.name.clone(), category: s.category, statuses: vec![status_id(s).to_owned()], any_of_category: false, max: None, count: 0 })
        .collect();
    for c in [Category::ToDo, Category::InProgress, Category::Done] {
        if !cols.iter().any(|x| x.category == c) {
            let at = cols.iter().position(|x| rank(x.category) > rank(c)).unwrap_or(cols.len());
            cols.insert(at, category_col(c));
        }
    }
    cols
}

/// The cards in lanes, each lane's cells by column. Lanes come in a fixed order: mine first, the
/// most urgent first, nobody's and no parent's last.
fn lanes(cards: &[Card], placed: &[(usize, usize)], ncols: usize, input: &Input<'_>) -> Vec<Lane> {
    // (order, id, title, who) of a card's lane.
    let lane_of = |c: &Card| -> ((u8, String), String, String, Option<User>) {
        match input.prefs.lanes {
            Lanes::None => ((0, String::new()), "all".into(), String::new(), None),
            Lanes::Assignee => match &c.assignee {
                Some(u) if input.me == Some(u.account_id.as_str()) => ((0, String::new()), format!("u-{}", u.account_id), u.name.clone(), Some(u.clone())),
                Some(u) => ((1, u.name.to_lowercase()), format!("u-{}", u.account_id), u.name.clone(), Some(u.clone())),
                None => ((2, String::new()), "u-none".into(), "Sem responsável".into(), None),
            },
            Lanes::Parent => match &c.parent {
                Some(p) => ((0, String::new()), format!("p-{}", p.key), format!("{} {}", p.key, p.summary), None),
                None => ((1, String::new()), "p-none".into(), "Sem épico ou pai".into(), None),
            },
            Lanes::Priority => match c.priority.as_deref() {
                Some(p) => ((4 - crate::theme::priority_level(p).unwrap_or(2), p.to_lowercase()), format!("pr-{p}"), p.to_owned(), None),
                None => ((9, String::new()), "pr-none".into(), "Sem prioridade".into(), None),
            },
            Lanes::Kind => ((0, c.kind.name.to_lowercase()), format!("k-{}", c.kind.name), c.kind.name.clone(), None),
        }
    };
    let mut out: Vec<((u8, String), usize, Lane)> = Vec::new();
    for &(i, col) in placed {
        let (order, id, title, who) = lane_of(&cards[i]);
        let at = match out.iter().position(|(_, _, l)| l.id == id) {
            Some(at) => at,
            None => {
                // Lanes of one order keep the order their first card came in (parents, by rank).
                let first = out.len();
                out.push((order, first, Lane { id, title, who, cells: vec![Vec::new(); ncols] }));
                first
            }
        };
        out[at].2.cells[col].push(i);
    }
    out.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
    let mut lanes: Vec<Lane> = out.into_iter().map(|(_, _, l)| l).collect();
    if lanes.is_empty() {
        lanes.push(Lane { id: "all".into(), title: String::new(), who: None, cells: vec![Vec::new(); ncols] });
    }
    lanes
}

impl Layout {
    /// Column `c`'s cards, top to bottom, through every lane.
    pub fn column(&self, c: usize) -> Vec<usize> {
        self.lanes.iter().flat_map(|l| l.cells.get(c).into_iter().flatten().copied()).collect()
    }

    /// Where card `i` is: its column, and its place in [`Layout::column`].
    pub fn find(&self, i: usize) -> Option<(usize, usize)> {
        (0..self.cols.len()).find_map(|c| self.column(c).iter().position(|&x| x == i).map(|at| (c, at)))
    }

    /// The card `delta` places up or down from `i` in its column, stopping at the ends.
    pub fn vertical(&self, i: usize, delta: isize) -> Option<usize> {
        let (c, at) = self.find(i)?;
        let col = self.column(c);
        let next = (at as isize + delta).clamp(0, col.len() as isize - 1) as usize;
        col.get(next).copied()
    }

    /// The card level with `i` in the nearest column `delta` steps over with any card to show,
    /// skipping the folded ones (`folded`).
    pub fn horizontal(&self, i: usize, delta: isize, folded: &dyn Fn(&Col) -> bool) -> Option<usize> {
        let (mut c, at) = self.find(i)?;
        loop {
            c = c.checked_add_signed(delta.signum()).filter(|&c| c < self.cols.len())?;
            let col = self.column(c);
            if !col.is_empty() && !folded(&self.cols[c]) {
                return col.get(at.min(col.len() - 1)).copied();
            }
        }
    }

    /// The first card on the board, column by column.
    pub fn first(&self, folded: &dyn Fn(&Col) -> bool) -> Option<usize> {
        (0..self.cols.len()).filter(|&c| !folded(&self.cols[c])).find_map(|c| self.column(c).first().copied())
    }

    /// The column next to `c` that can take a card, `delta` steps over.
    pub fn neighbour(&self, c: usize, delta: isize) -> Option<usize> {
        let mut c = c;
        loop {
            c = c.checked_add_signed(delta.signum()).filter(|&c| c < self.cols.len())?;
            if self.cols[c].takes_cards() {
                return Some(c);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jbb_core::board::Column;
    use jbb_core::model::{IssueType, ParentRef};

    fn status(id: &str, cat: Category) -> Status {
        Status { id: id.into(), name: format!("S{id}"), category: cat }
    }

    fn card(key: &str, s: Status, who: Option<&str>) -> Card {
        Card {
            key: key.into(),
            id: String::new(),
            summary: format!("Card {key}"),
            status: s,
            kind: IssueType { id: "t".into(), name: "Task".into(), subtask: false, level: 0 },
            priority: None,
            priority_id: String::new(),
            assignee: who.map(|w| User { account_id: w.into(), name: w.to_uppercase() }),
            reporter: None,
            project_key: "A".into(),
            project_id: "1".into(),
            project_name: "A".into(),
            parent: None,
            labels: Vec::new(),
            flagged: None,
            created_ms: 0,
            updated_ms: jbb_core::time::now() * 1000,
        }
    }

    fn cards() -> Vec<Card> {
        vec![
            card("A-1", status("1", Category::ToDo), Some("me")),
            card("A-2", status("2", Category::InProgress), Some("bia")),
            card("A-3", status("3", Category::InProgress), None),
            card("A-4", status("1", Category::ToDo), None),
            card("A-5", status("9", Category::Done), Some("me")),
        ]
    }

    fn board() -> Board {
        let col = |name: &str, ids: &[&str], max: Option<u32>| Column { name: name.into(), statuses: ids.iter().map(|s| (*s).to_owned()).collect(), max };
        Board { id: 7, name: "Time".into(), columns: vec![col("Backlog", &[], None), col("A fazer", &["1"], None), col("Fazendo", &["2", "3"], Some(1)), col("Feito", &["9"], None)], ..Board::default() }
    }

    fn input<'a>(prefs: ViewPrefs, board: Option<&'a Board>, moving: &'a HashMap<String, String>) -> Input<'a> {
        Input { prefs, board, members: None, statuses: &[], project: Some("A"), done_since: None, me: Some("me"), moving }
    }

    fn titles(l: &Layout) -> Vec<&str> {
        l.cols.iter().map(|c| c.title.as_str()).collect()
    }

    fn layout(cards: &[Card], shown: &[usize], input: &Input<'_>) -> Layout {
        super::layout(cards, shown, input, |c| &c.status)
    }

    #[test]
    fn the_jira_board_gives_the_columns_and_their_limits() {
        let cs = cards();
        let b = board();
        let none = HashMap::new();
        let l = layout(&cs, &[0, 1, 2, 3, 4], &input(ViewPrefs { board: true, ..ViewPrefs::default() }, Some(&b), &none));
        assert_eq!(titles(&l), ["A fazer", "Fazendo", "Feito"], "a column with no status can't hold a card");
        assert_eq!(l.column(1), [1, 2]);
        assert_eq!((l.cols[1].max, l.cols[1].count), (Some(1), 2));
        assert_eq!(l.board, Some((7, "Time".into())));
    }

    #[test]
    fn cards_off_the_board_get_a_column_of_their_own() {
        let mut cs = cards();
        cs.push(card("A-6", status("77", Category::InProgress), None));
        cs.push(card("B-1", status("1", Category::ToDo), None));
        cs[6].project_key = "B".into();
        let b = board();
        let none = HashMap::new();
        let l = layout(&cs, &[0, 5, 1, 6], &input(ViewPrefs::default(), Some(&b), &none));
        assert_eq!(titles(&l).last(), Some(&"Fora do board"));
        assert_eq!(l.column(3), [5, 6], "another status, or another project's card in a status of the board");
        assert!(!l.cols[3].takes_cards());
    }

    #[test]
    fn an_edit_touches_only_what_it_changes() {
        // Saved by another window meanwhile: its view, and compact cards.
        let mut on_disk = Prefs { compact: true, ..Prefs::default() };
        Edit::View("a".into(), ViewEdit::Board(true)).apply(&mut on_disk);
        // This window folds a column of another list and turns walking off.
        Edit::View("b".into(), ViewEdit::Fold("x".into(), true)).apply(&mut on_disk);
        Edit::Walk(false).apply(&mut on_disk);
        assert!(on_disk.compact && !on_disk.walk);
        assert!(on_disk.views["a"].board);
        assert!(on_disk.views["b"].collapsed.contains("x") && !on_disk.views["b"].board);
        Edit::View("b".into(), ViewEdit::Pick(7, Some("PAG".into()))).apply(&mut on_disk);
        let b = &on_disk.views["b"];
        assert_eq!((b.picked, b.picked_project.as_deref(), b.columns), (Some(7), Some("PAG"), Columns::Board));
    }

    #[test]
    fn the_board_s_filter_decides_which_cards_are_on_it() {
        let mut cs = cards();
        cs.push(card("B-1", status("1", Category::ToDo), None));
        cs[5].project_key = "B".into();
        for (i, c) in cs.iter_mut().enumerate() {
            c.id = format!("{}", 100 + i);
        }
        let b = board();
        let none = HashMap::new();
        // The filter picks B-1 (another project) and leaves A-4 out.
        let members: HashMap<String, (bool, i64)> = [("103".to_owned(), (false, cs[3].updated_ms)), ("105".to_owned(), (true, cs[5].updated_ms))].into();
        let mut i = input(ViewPrefs::default(), Some(&b), &none);
        i.members = Some(&members);
        let l = layout(&cs, &[0, 3, 5], &i);
        assert_eq!(titles(&l), ["A fazer", "Fazendo", "Feito", "Fora do board"]);
        assert_eq!(l.column(0), [0, 5], "unknown yet: by project; known: by the filter");
        assert_eq!(l.column(3), [3]);
    }

    #[test]
    fn by_status_the_project_s_empty_statuses_take_cards_too() {
        let cs = cards();
        let none = HashMap::new();
        let known = [status("1", Category::ToDo), status("4", Category::InProgress), status("2", Category::InProgress), status("9", Category::Done)];
        let mut i = input(ViewPrefs { columns: Columns::Status, ..ViewPrefs::default() }, None, &none);
        i.statuses = &known;
        let l = layout(&cs, &[0, 1], &i);
        assert_eq!(titles(&l), ["S1", "S2", "S4", "S9"], "one per status of the project, in category order");
        // With a board, only the statuses it shows.
        let b = board();
        i.board = Some(&b);
        assert_eq!(titles(&layout(&cs, &[0, 1], &i)), ["S1", "S2", "S9"]);
    }

    #[test]
    fn without_a_board_each_status_is_a_column_by_category() {
        let cs = cards();
        let none = HashMap::new();
        let l = layout(&cs, &[4, 2, 1, 0], &input(ViewPrefs::default(), None, &none));
        assert_eq!(titles(&l), ["S1", "S2", "S3", "S9"]);
        let cat = layout(&cs, &[4, 2, 1, 0], &input(ViewPrefs { columns: Columns::Category, ..ViewPrefs::default() }, None, &none));
        assert_eq!(titles(&cat), ["A fazer", "Em andamento", "Concluído"]);
        assert_eq!(cat.column(1), [2, 1], "the list's order within a column");
    }

    #[test]
    fn lanes_put_mine_first_and_nobodys_last() {
        let cs = cards();
        let none = HashMap::new();
        let l = layout(&cs, &[0, 1, 2, 3, 4], &input(ViewPrefs { columns: Columns::Category, lanes: Lanes::Assignee, ..ViewPrefs::default() }, None, &none));
        let ids: Vec<&str> = l.lanes.iter().map(|l| l.id.as_str()).collect();
        assert_eq!(ids, ["u-me", "u-bia", "u-none"]);
        assert_eq!(l.column(0), [0, 3], "a column reads down through the lanes");
        assert_eq!(l.lanes[2].count(), 2);
    }

    #[test]
    fn lanes_by_parent_keep_the_list_order_and_put_orphans_last() {
        let mut cs = cards();
        cs[1].parent = Some(ParentRef { id: "e".into(), key: "A-100".into(), summary: "Épico".into() });
        let none = HashMap::new();
        let l = layout(&cs, &[0, 1], &input(ViewPrefs { lanes: Lanes::Parent, ..ViewPrefs::default() }, None, &none));
        assert_eq!(l.lanes.iter().map(|l| l.title.as_str()).collect::<Vec<_>>(), ["A-100 Épico", "Sem épico ou pai"]);
    }

    #[test]
    fn old_done_cards_are_left_off_but_counted() {
        let mut cs = cards();
        cs[4].updated_ms = 0;
        let none = HashMap::new();
        let mut i = input(ViewPrefs::default(), None, &none);
        i.done_since = Some(jbb_core::time::now() - OLD_DONE_DAYS * 86_400);
        let l = layout(&cs, &[0, 4], &i);
        // The categories no card is in still take cards.
        assert_eq!((l.hidden, titles(&l)), (1, vec!["S1", "Em andamento", "Concluído"]));
    }

    #[test]
    fn a_card_on_its_way_shows_in_the_column_it_goes_to() {
        let cs = cards();
        let b = board();
        let moving = HashMap::from([("A-1".to_owned(), "b7-Feito".to_owned())]);
        let l = layout(&cs, &[0, 1], &input(ViewPrefs::default(), Some(&b), &moving));
        assert_eq!(l.find(0), Some((2, 0)));
    }

    #[test]
    fn the_keys_walk_columns_and_skip_empty_or_folded_ones() {
        let cs = cards();
        let none = HashMap::new();
        let l = layout(&cs, &[0, 1, 2, 3, 4], &input(ViewPrefs::default(), None, &none));
        // S1: [0, 3], S2: [1], S3: [2], S9: [4]
        let open = |_: &Col| false;
        assert_eq!(l.vertical(0, 1), Some(3));
        assert_eq!(l.vertical(3, 1), Some(3), "stops at the end");
        assert_eq!(l.horizontal(3, 1, &open), Some(1), "level, or the last card of a shorter column");
        assert_eq!(l.horizontal(1, 1, &|c: &Col| c.title == "S3"), Some(4), "a folded column is skipped");
        assert_eq!(l.horizontal(0, -1, &open), None);
        assert_eq!(l.neighbour(0, 1), Some(1));
        assert_eq!(l.first(&|c: &Col| c.title == "S1"), Some(1));
    }

    #[test]
    fn preferences_read_back_with_defaults_for_what_is_missing() {
        let p: Prefs = serde_json::from_str(r#"{"compact": true, "views": {"mine": {"board": true}}}"#).unwrap();
        assert!(p.compact && p.take_on_start && p.walk && p.hide_old_done);
        assert_eq!(p.views["mine"], ViewPrefs { board: true, ..ViewPrefs::default() });
        assert_eq!(Columns::Category.next(), Columns::Board);
        assert_eq!(Lanes::Kind.next(), Lanes::None);
    }
}
