//! The app's state and everything that changes it: events from the engine, and the actions a
//! key, a click or the palette can take. Views only read this.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use jbb_core::board::Board;
use jbb_core::jira::{DevelopmentItems, DevelopmentKind, DevelopmentSummary};
use jbb_core::model::{Card, Category, Detail, Filter, Status, Transition, User, is_issue_id, looks_like_key};
use jbb_core::{Config, time, views};
use rune::{PointerPress, TextEdit, Tx};
use rune_kit::shell::PaneState;

use jbb_core::ipc::Message;

use crate::engine::{Change, Cmd, Engine, Ev, Made, Need, Read};
use crate::filters::{Choice, Dim, Edit, Filters, Saved};

mod appearance;
mod board;
mod bulk;
mod capture;
mod delete;
mod edit;
mod fields;
mod inbox;
mod pr;
mod shown;
mod update;
#[cfg(test)]
mod tests;
pub use appearance::{Draft, Role, ThemesScreen};
pub use board::{BOARD_PAD, BoardCatalog, Dragging, Move, MoveChoice};
pub use shown::{Columns as ShownColumns, Note, Shown};
#[cfg(test)]
pub use shown::Cards as ShownCards;
pub use bulk::{Bulk, cards};
pub use capture::Capture;
pub use delete::Deleting;
pub use edit::{ASSIGNEE, DESCRIPTION, Editables, Editing, Place, TITLE, typed};
pub use fields::{FieldsForm, on_move};
pub use inbox::{Inbox, VIEW as INBOX};
pub use pr::{PrScreen, PrTab};

/// Details kept in memory; the cache on disk keeps the rest.
const DETAILS_KEPT: usize = 400;
/// How many cards of a freshly loaded list get their detail fetched ahead of a click.
const PREFETCH: usize = 25;
/// Smaller batches use direct scans, as single-card edits do.
const INDEX_BATCH_MIN: usize = 8;

pub struct SignIn {
    pub site: TextEdit,
    pub email: TextEdit,
    pub token: TextEdit,
    pub busy: bool,
    pub error: Option<String>,
}

impl SignIn {
    pub fn new(prev: Option<&Config>) -> Self {
        let mut site = TextEdit::new(prev.map_or("", |c| c.site.as_str()));
        site.focused = true;
        Self { site, email: TextEdit::new(prev.map_or("", |c| c.email.as_str())), token: TextEdit::new(""), busy: false, error: None }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ViewKind {
    Inbox,
    Builtin,
    Filter,
    Seen,
    Search,
}

#[derive(Clone, Debug)]
pub struct ViewDef {
    pub id: String,
    pub title: String,
    pub hint: String,
    pub jql: String,
    pub kind: ViewKind,
}

pub const MY_WORK: &str = views::MY_WORK.id;
pub const ALL_WORK: &str = views::ALL_WORK.id;

#[derive(Default)]
pub struct ListState {
    pub cards: Vec<Card>,
    /// The requested query. Till its first answer (`fetched_ms` 0), `cards` can still be the
    /// previous query's (see [`App::showing_previous_query`]).
    pub jql: String,
    /// When the list last arrived (Unix ms; 0: never).
    pub fetched_ms: i64,
    pub loading: bool,
    pub error: Option<String>,
    /// The latest request for this list; older answers are dropped.
    pub req: u64,
    /// The ids of changed cards that request asked Jira to read as they are (see `reconcile`).
    pub reconciled: Vec<u64>,
}

/// See [`State::filter_at`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterAt {
    view: String,
    account: u64,
}

/// A row of the list pane: a group heading or a card (by index into the list's cards).
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    Group(Category, usize),
    /// A band of the inbox, with how many cards it has.
    Band(jbb_core::inbox::Band, usize),
    /// Cards that didn't fit "Agora", with the index of the first one shown in "Em seguida".
    InboxMore { count: usize, first: usize },
    /// A line of text about an inbox source.
    Note(String),
    Card(usize),
}

pub struct Palette {
    pub input: TextEdit,
    pub sel: usize,
    pub seq: u64,
    /// The query `local` answers; Enter waits for it to catch up with `seq` (see `choose`).
    pub local_seq: u64,
    /// Enter was pressed before the cache answered the current query: choose when it does.
    pub choose: bool,
    pub local: Vec<Card>,
    pub remote: Vec<Card>,
    previous: Vec<Card>,
    pub remote_pending: bool,
    /// When typing paused long enough to ask Jira (clock seconds), and whether it was asked.
    pub remote_due: f64,
    pub remote_sent: bool,
    pub remote_error: Option<String>,
}

const PALETTE_CARD_LIMIT: usize = 40;

impl Palette {
    fn searching(&self) -> bool {
        self.local_seq != self.seq || self.remote_pending
    }

    fn cards(&self, show_previous: bool) -> impl Iterator<Item = (&Card, bool)> {
        let local: &[Card] = if self.local_seq == self.seq { &self.local } else { &[] };
        let keys: HashSet<&str> = local.iter().map(|c| c.key.as_str()).collect();
        let remote: Vec<&Card> = self.remote.iter().filter(|c| !keys.contains(c.key.as_str())).collect();
        // The cache never crowds out what only Jira found: keep up to 15 places for Jira.
        let room = PALETTE_CARD_LIMIT - remote.len().min(15);
        let fresh: Vec<_> = local.iter().take(room).chain(remote).take(PALETTE_CARD_LIMIT).collect();
        let remaining = PALETTE_CARD_LIMIT - fresh.len();
        let keys: HashSet<_> = fresh.iter().map(|c| c.key.as_str()).collect();
        let previous = self.previous.iter().filter(move |c| !keys.contains(c.key.as_str())).take(if show_previous { remaining } else { 0 });
        fresh.into_iter().map(|c| (c, false)).chain(previous.map(|c| (c, true)))
    }
}

#[derive(Clone, Debug)]
pub enum PaletteItem {
    Open(String),
    Card(Box<Card>),
    Previous(Box<Card>),
    View(String),
    Jql(String),
    Action(Action),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Refresh,
    UseSystemTheme,
    InvertSystemTheme,
    Themes,
    Help,
    SignOut,
}

impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Action::Refresh => "Recarregar lista",
            Action::UseSystemTheme => "Tema — Padrão do sistema",
            Action::InvertSystemTheme => "Tema — Inverter padrão do sistema",
            Action::Themes => "Tema — Escolher ou criar temas",
            Action::Help => "Atalhos de teclado",
            Action::SignOut => "Sair desta conta",
        }
    }
    pub fn shortcut(self) -> &'static str {
        match self {
            Action::Refresh => "R",
            Action::UseSystemTheme | Action::InvertSystemTheme | Action::Themes => "",
            Action::Help => "?",
            Action::SignOut => "",
        }
    }
}

pub const ACTIONS: [Action; 6] = [Action::Refresh, Action::UseSystemTheme, Action::InvertSystemTheme, Action::Themes, Action::Help, Action::SignOut];

#[derive(Clone, PartialEq, Debug)]
pub enum Menu {
    Status,
    Assignee,
    /// A child of the open epic: its whole menu ("⋯"), or (`moving`) only where it can go, from
    /// the column it shows.
    ChildActions { key: String, id: String, status_failed: bool, moving: bool },
    Filter,
    /// Until when to snooze the selected card of the inbox.
    Snooze,
    BoardPicker,
    /// The board's columns, lanes and automations.
    BoardColumns,
    BoardLanes,
    BoardAuto,
    /// Where to move the marked cards (see `bulk`).
    BulkStatus,
    BulkAssignee,
    /// What a right-click (or the Menu key, Shift F10) landed on, and where: its menu (see
    /// `ui::context`). No point: the keys opened the open card's, under it.
    Context(Target, Option<PointerPress>),
}

/// What a context menu acts on.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Target {
    /// A card of the list or the board, by key and the issue id its row has (empty: not known):
    /// selected as its menu opens (see [`App::open_context`]).
    Card { key: String, id: String },
    /// A list of the sidebar, by view id.
    View(String),
    /// A column of the board, by id.
    Column(String),
    /// A card the open one names (a child, a link), by key and issue id (empty: not known).
    Related { key: String, id: String },
    /// A pull request of the open card, by URL.
    Pr(String),
    /// A comment of the open card, by the id Jira gave it (one sent from here too, until a
    /// reading has it).
    Comment(String),
    /// A comment sent from here Jira gave no id: by its text.
    Sent(String),
    /// An attachment of the open card, by URL.
    File(String),
}

pub struct Toast {
    pub text: String,
    pub error: bool,
    pub until: f64,
    /// Says nothing of any account's cards (a filters change not saved): stays across a switch.
    pub keep: bool,
    /// Must be seen (a failure, how a batch went): news never replaces it on screen.
    pub must: bool,
    /// Handed to the screen reader (once, whatever has focus: a menu open hides the toast).
    pub said: bool,
}

impl Toast {
    /// How long it stays on screen.
    pub fn lasts(&self) -> f64 {
        if self.error { 6.0 } else { 2.6 }
    }

    /// Still on screen at `now`: its time counts from the frame that shows it (see `poll`).
    pub fn live(&self, now: f64) -> bool {
        !self.said || now < self.until
    }
}

/// Where a reading of a card comes from: it decides a tie with the version known (a status
/// renamed in Jira doesn't change `updated`). Jira's latest word wins it; the cache's never does.
#[derive(Clone, Copy, PartialEq)]
pub enum Source {
    Jira,
    Cache,
}

/// What a change of ours sets on a card.
#[derive(Clone, Debug)]
enum Field {
    Status(Status),
    Assignee(Option<User>),
    /// The impediment flag: on or off (see `Card::flagged`).
    Flag(bool),
    /// Any other field, by id (see `state::edit`): the value sent, and what it shows. The row
    /// shows it too where it has the field (title, priority, labels).
    Other { id: String, to: serde_json::Value, text: String },
}

impl Field {
    fn set(&self, c: &mut Card) {
        match self {
            Field::Status(s) => c.status = s.clone(),
            Field::Assignee(u) => c.assignee = u.clone(),
            Field::Flag(on) => c.flagged = Some(*on),
            Field::Other { id, to, text } => match id.as_str() {
                "summary" => c.summary.clone_from(text),
                "priority" => {
                    c.priority = (!text.is_empty()).then(|| text.clone());
                    c.priority_id = to["id"].as_str().unwrap_or_default().to_owned();
                }
                "labels" => c.labels = to.as_array().into_iter().flatten().filter_map(|l| l.as_str().map(str::to_owned)).collect(),
                _ => {}
            },
        }
    }
}

/// A status or assignee change shown before Jira has the final word on it.
struct Pending {
    /// The card as it was, to put back if Jira refuses.
    before: Card,
    /// What it sets: only that goes on top of newer readings, which keep everything else.
    field: Field,
    /// The card as shown meanwhile: the newest reading with this change (and those under it) on top.
    shown: Card,
    /// Jira accepted it; shown until the refetch sent for it (or for one above it) answers,
    /// whatever it says. Another reading may have been read before the change landed, even a newer
    /// version of the card (with an older value of ours back, say): it never settles one.
    confirmed: bool,
    /// Numbers the change, so only its own refetch settles it.
    id: u64,
    /// The confirmed change it was made on top of, its refetch not back yet: it stands again if
    /// this one is refused.
    prior: Option<Box<Pending>>,
}

impl Pending {
    /// `card` with this change and the confirmed ones under it on top.
    fn over(&self, card: &Card) -> Card {
        let mut c = self.prior.as_ref().map_or_else(|| card.clone(), |p| p.over(card));
        self.field.set(&mut c);
        c
    }

    /// What the topmost change of field `id` in this chain shows (see `Field::Other`).
    fn text_of(&self, id: &str) -> Option<&str> {
        match &self.field {
            Field::Other { id: other, text, .. } if other == id => Some(text),
            Field::Assignee(to) if id == ASSIGNEE => Some(to.as_ref().map_or("", |u| u.name.as_str())),
            _ => self.prior.as_ref().and_then(|p| p.text_of(id)),
        }
    }

    /// This chain without its status changes.
    fn without_status(mut self: Box<Self>) -> Option<Box<Self>> {
        let prior = self.prior.take().and_then(|p| p.without_status());
        if matches!(self.field, Field::Status(_)) {
            prior
        } else {
            self.prior = prior;
            Some(self)
        }
    }

    /// Whether this chain shows a status of ours (on top of what Jira was last read to have).
    fn sets_status(&self) -> bool {
        matches!(self.field, Field::Status(_)) || self.prior.as_ref().is_some_and(|p| p.sets_status())
    }

    /// The change Jira confirmed nearest the top, if any: a refetch sent now settles it.
    fn confirmed_id(&self) -> Option<u64> {
        if self.confirmed { Some(self.id) } else { self.prior.as_ref().and_then(|p| p.confirmed_id()) }
    }

    /// Where the topmost change of this chain that `sets` a field stands with Jira.
    /// `checking`: whether a refetch able to settle the change numbered so is on its way (one
    /// Jira took confirms with it; with none, nothing shows it's on its way: the next refresh
    /// reads it).
    fn sync(&self, sets: &dyn Fn(&Field) -> bool, checking: &dyn Fn(u64) -> bool) -> Option<Sync> {
        if !sets(&self.field) {
            self.prior.as_ref().and_then(|p| p.sync(sets, checking))
        } else if !self.confirmed {
            Some(Sync::Saving)
        } else {
            checking(self.id).then_some(Sync::Confirming)
        }
    }
}

/// Where a change of ours to a card stands with Jira while it isn't settled.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Sync {
    /// On its way: Jira hasn't said yes yet (a refusal puts the card back).
    Saving,
    /// Jira said yes; shown until the card read again after it says where it is.
    Confirming,
}

/// The changes of ours still settling on a card, by field (see [`App::card_sync`]).
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Debug)]
pub struct CardSync {
    pub status: Option<Sync>,
    pub assignee: Option<Sync>,
}

/// A comment Jira took, shown in its card's thread until a reading of the card has it.
#[derive(Clone, Debug, PartialEq)]
pub struct Posted {
    /// The issue it went to, as its draft slot (`#<id>`, else the key it was sent under).
    slot: String,
    /// The id Jira gave it, and when Jira made it: a reading with this comment, or of the card
    /// as it was since (one that leaves it out says so in its note), settles it.
    made: Made,
    pub body: String,
}

impl Posted {
    /// The id Jira gave it.
    pub fn id(&self) -> &str {
        &self.made.id
    }

    /// Whether it was posted on the issue of `card`.
    fn on(&self, card: &Card) -> bool {
        match self.slot.strip_prefix('#') {
            Some(id) => id == card.id,
            None => self.slot == card.key,
        }
    }
}

/// The readings of a card's detail on their way for the person (see [`App::send_detail`]).
#[derive(Default)]
struct Asked {
    /// One to show it.
    show: bool,
    /// Refetches after changes, by number (one per ask).
    refetches: Vec<u64>,
}

/// A toast waiting for the one on screen (see `App::toast`).
struct Queued {
    text: String,
    error: bool,
    /// A lost-writes warning (`Toast::keep`).
    keep: bool,
    /// `Toast::must`.
    must: bool,
}

/// A toast as announced.
pub struct Spoken {
    pub text: String,
    pub error: bool,
    /// Stays through a sign-out (see `Toast::keep`).
    pub keep: bool,
}

/// What a frame announced, by the `poll` clock of that frame: its toasts and the card whose
/// waiting status menu it told how to retry. `retract`: part of it no longer holds (see `say`).
#[derive(Default)]
struct Said {
    at: f64,
    toasts: Vec<Spoken>,
    notice: Option<String>,
    retract: bool,
}

/// The retry notice of a status menu waiting on a failed refetch of `key`.
fn unconfirmed_text(key: &str) -> String {
    format!("Não deu para confirmar no Jira onde {key} está. Feche o menu e tecle R para tentar de novo.")
}

/// The id of favourite filter `f`'s view, under which its list is also cached.
pub fn filter_view(f: &Filter) -> String {
    format!("filter-{}", f.id)
}

/// A card's development data and when it was last requested.
#[derive(Clone, Debug, Default)]
pub struct Development {
    pub asked: f64,
    pub jira: Option<Result<DevelopmentSummary, String>>,
    /// Jira's summary asked for and not yet answered (`jira` holds the last one meanwhile).
    pub jira_reading: bool,
    pub github: Option<Result<jbb_core::github::Found, String>>,
    pub expanded: Option<DevelopmentKind>,
    pub items: HashMap<DevelopmentKind, DevelopmentReading>,
    /// "Possíveis" shown.
    pub open_possible: bool,
}

#[derive(Clone, Debug, Default)]
pub struct DevelopmentReading {
    pub req: u64,
    pub asked: f64,
    /// The last answer: a list stays (faded) while it's read again, till the new one comes.
    pub answer: Option<Result<DevelopmentItems, String>>,
    /// Asked for and not answered yet.
    pub reading: bool,
}

impl Development {
    pub fn lookup_key(c: &Card) -> &str {
        if is_issue_id(&c.id) {
            &c.id
        } else {
            &c.key
        }
    }
}

/// Seconds between lookups for the same issue.
const DEVELOPMENT_KEPT: f64 = 300.0;

#[derive(Clone, Copy, Default)]
pub enum ShortcutHold {
    #[default]
    Idle,
    Starting,
    Pressed(f64),
    Cancelled,
}

pub struct App {
    pub engine: Arc<Engine>,
    pub cfg: Option<Config>,
    pub signin: Option<SignIn>,
    pub me: Option<User>,
    pub views: Vec<ViewDef>,
    all_work: ViewDef,
    pub current: String,
    pub lists: HashMap<String, ListState>,
    pub rows: Vec<Row>,
    pub rows_version: u64,
    /// The board uses the filtered order even when some list sections are collapsed.
    filtered_card_indices: Vec<usize>,
    collapsed_groups: HashMap<String, HashSet<Category>>,
    pub collapsed_sidebar_sections: HashSet<&'static str>,
    filter_choices: [OnceCell<Vec<Choice>>; Dim::ALL.len()],
    pub selected: Option<String>,
    pub details: HashMap<String, Detail>,
    detail_order: VecDeque<String>,
    pub detail_loading: HashSet<String>,
    /// Readings of a card's detail asked of Jira for the person (not prefetches) and not answered
    /// yet, by the key they were asked under: the open card says it's being read again.
    detail_asked: HashMap<String, Asked>,
    pub detail_error: HashMap<String, String>,
    pub t3_launching: bool,
    pub transitions: HashMap<String, Vec<Transition>>,
    /// The statuses each card's project uses, read with its `boards` (empty: not known): a column
    /// of none of them isn't offered (see `Column::takes`).
    pub boards_live: HashMap<String, Vec<jbb_core::model::Status>>,
    /// The boards that show each card where it is now, for "Avançar até".
    pub boards: HashMap<String, Vec<Board>>,
    /// Per card, the engine's boards epoch its `boards` were read in: an option of a board found
    /// changed since (a walk saw it) refuses when chosen.
    boards_read: HashMap<String, u64>,
    /// Development data by issue ID, or by key for cards cached before IDs were kept.
    pub development: HashMap<String, Development>,
    /// The issue requested last, until its lookup finishes or is dropped.
    development_waiting: Option<String>,
    /// Lookups awaiting a response, including those already running when the card changed.
    development_asked: HashSet<String>,
    development_req: u64,
    /// The quick capture's draft, kept while the form is closed.
    pub capture: Option<Capture>,
    /// The editor open on a field of a card (see `edit`).
    pub editing: Option<Editing>,
    /// The dialog confirming a card's deletion (see `delete`).
    pub deleting: Option<Deleting>,
    /// Issues deleted here, by id, with the keys the window knew them by: a reading from before
    /// that answers late doesn't bring them back (see `is_deleted`).
    deleted: HashMap<String, Vec<String>>,
    /// The card's empty fields show too.
    pub empty_fields: bool,
    /// The fields the open card lets the person change, by key.
    pub editables: HashMap<String, Editables>,
    editables_seq: u64,
    people_seq: u64,
    /// The card open, and since when: its fields are read once it has stayed a moment.
    edit_rest: Option<(String, f64)>,
    /// The fields Jira asked for to take a transition, being filled.
    pub fields_form: Option<FieldsForm>,
    /// Other cards' forms, shown once that one closes.
    pub fields_waiting: VecDeque<FieldsForm>,
    /// The draft of a session Jira refused (the token went stale), with its site and account:
    /// back once the same account signs in on the same site, else dropped.
    held_capture: Option<(String, String, Capture)>,
    /// The project of the last card captured (the form's first).
    pub capture_project: Option<String>,
    /// Per card, the number of the latest status menu opening or status change: an answer about
    /// transitions or boards counts only if it's for that one.
    status_reqs: HashMap<String, u64>,
    status_seq: u64,
    /// The status each card showed when its menu last asked: answers are about that one.
    status_asked: HashMap<String, String>,
    /// Cards being walked to a later column (see `advance`).
    pub advancing: HashSet<String>,
    /// Where each walk goes: the board and its column (a step refused for want of fields goes
    /// on there once its form's move goes, see `FieldsForm::walk`).
    walk_to: HashMap<String, (Board, String)>,
    /// Cards whose walk ended and whose refetch (numbered as here, for this walk alone) hasn't
    /// yet shown where Jira has them: the status shown may be one the walk saw on its way, so
    /// their status menu still waits. Another reading (a comment's refetch, sent before) may be
    /// from before the walk ended.
    pub walk_unsettled: HashMap<String, u64>,
    /// An event closed a menu: keys until then (on the `poll` clock) were typed for it, before
    /// anyone could see it go, and act as nothing (see `drops_keys`).
    pub keys_dropped_until: f64,
    /// The status request whose open menu the last view built with something to choose (a
    /// transition or a column): set by `ui::detail`, cleared by each view first. A view may run
    /// without its frame being drawn (Rune routes keys through it): see `drawn_offer`.
    pub drawing_offer: std::cell::Cell<Option<u64>>,
    /// `drawing_offer` as of the last frame drawn on screen (see `frame_drawn`).
    drawn_offer: std::cell::Cell<Option<u64>>,
    /// The status each walk ending now last saw in Jira (see `Ev::Walked`).
    /// With the issue walked, by id (empty: not known): the status is only that issue's.
    walked: HashMap<String, (Status, String)>,
    pub menu: Option<Menu>,
    pub composer: TextEdit,
    /// Unsent comments of the cards not on screen; the selected card's is in `composer`.
    pub drafts: HashMap<String, String>,
    /// Cards with a comment on its way to Jira.
    /// Comments on their way, by the key sent to: the issue's draft slot and the text sent.
    pub sending: HashMap<String, (String, String)>,
    /// The issue each of `sending` goes to, by id, as the open card showed it (none: by key).
    sent_to: HashMap<String, String>,
    /// Comments Jira took, in the thread until a reading of their card has them (see `Ev::Detail`).
    posted: Vec<Posted>,
    /// Status or assignee changes not yet confirmed: the card as it was, and as shown.
    pending: HashMap<String, Pending>,
    /// Cards whose refetch after a change failed: sent again with the next refresh.
    refetch_failed: HashSet<String>,
    /// Each refetch that failed since last sent, by card and number (see `unconfirmed`).
    refetches_failed: HashSet<(String, u64)>,
    /// A status menu just found waiting on a refetch that failed: said to screen readers by the
    /// next `poll`, if still so (see `take_unconfirmed_notice`).
    unconfirmed_notice: Option<String>,
    /// What the last frame that announced anything said (see `say`).
    said: Option<Said>,
    /// The newest version of each card seen so far: answers that arrive late never undo it.
    known: HashMap<String, Card>,
    /// When each card was last opened in this session (a sequence): orders "Abertos aqui".
    opened: HashMap<String, u64>,
    /// Opened before the window had the card: goes into "Abertos aqui" when it arrives.
    awaited: HashSet<String>,
    /// Awaited keys a reading told the issue of (and its key now): into "Abertos aqui" once the
    /// event that read them is handled (after its copies moved to the new key).
    identified: Vec<(String, String)>,
    /// A row clicked whose key passed on to another issue: the key and the row's issue, asked of
    /// Jira by id and selected under the key it has now when the answer comes (see `select`).
    reopening: Option<(String, String)>,
    /// The card of `reopening` was right-clicked: its menu opens once it's selected.
    reopen_menu: bool,
    pub palette: Option<Palette>,
    pub help: bool,
    pub shortcut_hold: ShortcutHold,
    pub shortcuts_visible: bool,
    pub toast: Option<Toast>,
    /// The losses (see [`engine::Lost`]) a closing already warned about.
    pub lost_told: crate::engine::Lost,
    /// Failures (and news that must be seen, see `toast_always`) that came while a failure was
    /// on screen: shown after it, in order.
    queued: VecDeque<Queued>,
    pub sidebar: PaneState,
    pub projects: Vec<String>,
    /// The revision of `projects` (see `Scope`): an older scope never replaces it.
    projects_at: i64,
    pub filters: Vec<Filter>,
    pub seen: Vec<Card>,
    /// The themes and which one each mode uses (see `appearance`).
    pub themes: jbb_core::themes::Catalog,
    /// Counts the changes to `themes` made here: a reading asked for before one doesn't undo it.
    themes_seq: u64,
    pub themes_screen: Option<ThemesScreen>,
    /// The pull request dialog (see `pr`), its diff's files apart.
    pub pr: Option<PrScreen>,
    pub pr_diff: rune_kit::diff::DiffState,
    pr_req: u64,
    /// Light whatever the system says (headless renders).
    pub force_light: bool,
    pub search_seq: u64,
    jql_seq: u64,
    /// Cards changed here lately (key, when): searches read them as they are now, by Jira's id.
    changed: Vec<(String, i64)>,
    /// Of those, the ones whose id wasn't known when the open list was asked again (a card cached
    /// before ids were kept): asked once more when a reading brings it.
    changed_unknown: HashSet<String>,
    /// A card changed here while another list was open: the search, kept as it was (only asked
    /// when run), asks again when opened.
    search_stale: bool,
    /// Ids of cards read along the way (a walk, a detail's embedded children), for those cached
    /// without one.
    issue_ids: HashMap<String, u64>,
    pub search_title: String,
    /// What each list is narrowed to (see `filters`), saved per account.
    pub list_filters: Saved,
    /// The account (its cache slug) `list_filters` was read for.
    filters_slug: Option<String>,
    /// The account's saved filters couldn't be read: changes stay in this window and the file is
    /// left as it is.
    filters_unsaved: bool,
    /// The account's saved filters arrived (see `Ev::FiltersLoaded`): until then they can't be
    /// changed, so nothing typed before can clash with them.
    pub filters_ready: bool,
    /// Numbers each account's filters in this window, so a late answer about another (or an
    /// earlier load of the same) is ignored.
    filters_account: u64,
    /// The window was asked to close while filters were still being written or a sign-out was
    /// still forgetting the credentials: it closes once they're done (see `shell::poll`).
    pub closing: bool,
    pub updater: crate::updater::Updater,
    pub restarting: bool,
    /// Sign-outs whose credentials aren't forgotten yet (see `Ev::SignedOut`).
    pub signing_out: usize,
    pub pending_open: Option<String>,
    /// The first lists arrived; a key from outside can be opened now.
    pub booted: bool,
    list_req: u64,
    change_seq: u64,
    pub now: f64,
    /// The wall clock (Unix ms): what lists, the inbox and recent changes are dated by. Tests fix it.
    pub clock: fn() -> i64,
    pub inbox: Inbox,
    /// A frame was drawn since the last `poll`, with the selected card's whole detail as it
    /// showed it (none: no such detail): read by the next `poll` (see `mark_drawn_read`).
    drawn_read: std::cell::Cell<Option<Option<inbox::WholeRead>>>,
    /// How the board view looks and what it does on its own (see `kanban`).
    pub kanban: crate::kanban::Prefs,
    /// Until the saved preferences are read: the changes made meanwhile, made again over them.
    kanban_early: Option<Vec<crate::kanban::Edit>>,
    /// The panel with the selected card beside the board.
    pub board_detail: bool,
    /// A list just opened: what it shows comes in whole in the commit that opens it (see
    /// `pending::of_list`), till the `poll` after it's drawn (`opening_drawn`).
    opening: bool,
    opening_drawn: std::cell::Cell<bool>,
    /// When a time the window shows ("atualizado há 5 min") next says something else, in Unix
    /// seconds: the wake `poll` asked for it, and the redraw then (see `shell::poll`).
    pub labels_due: Option<i64>,
    /// When, on the window's clock, `poll` asked to be woken for `labels_due`.
    pub labels_wake: Option<f64>,
    /// A card just selected: what the detail pane shows of it comes in whole in that commit (see
    /// `pending::of_card`), till the `poll` after it's drawn, as `opening` for a list.
    card_opening: bool,
    card_opening_drawn: std::cell::Cell<bool>,
    /// The card being dragged on the board.
    pub dragging: Option<Dragging>,
    /// Where each column of the board was last drawn, in window points: its id, left and right.
    pub col_spans: std::cell::RefCell<Vec<(String, f32, f32)>>,
    /// The board's viewport as last drawn while a card was dragged, in window points.
    pub board_rect: std::cell::Cell<Option<[f32; 4]>>,
    /// Where the pointer holds the card carried, from the card's corner, as first drawn lifted.
    pub drag_grab: std::cell::Cell<Option<[f32; 2]>>,
    /// The open card's panel covers the board, as last drawn (too narrow a window for both).
    pub board_covered: std::cell::Cell<bool>,
    /// Several transitions lead a card into the column it was dropped on: which one.
    pub board_choice: Option<MoveChoice>,
    /// Cards being assigned to me on their own (`Cmd::TakeIfFree`): no other change of theirs
    /// starts meanwhile.
    taking: HashSet<String>,
    /// Which issues (by id) each Jira board filter (its JQL) picks, as read (this session, or a
    /// previous one through the cache), with the card's `updated_ms` then: a card changed since
    /// isn't known to a move, but the board shows its last answer till asked again.
    board_members: crate::engine::Members,
    /// Issues asked about a board filter and not answered yet: the card's `updated_ms` asked
    /// about, when (asked again after a while), and the ask (only its answer counts).
    members_asked: HashMap<String, HashMap<String, board::MemberAsk>>,
    /// The filter shown when `board_members` were last asked about.
    members_for: Option<String>,
    /// Answers of `board_members` (by filter and issue id) doubted since (their board read again,
    /// another filter shown meanwhile, or read from the cache): till asked again and answered,
    /// one leaving a card out stands, one taking it in is unknown to a move.
    members_unchecked: HashMap<String, HashSet<String>>,
    /// The issues (by filter and id) whose `board_members` answer came this session, not from
    /// the cache: a card re-checked with one stays put, not shown as a guess.
    members_live: HashMap<String, HashSet<String>>,
    /// The last ask of `members_asked`.
    members_seq: u64,
    board_copies: HashMap<u64, HashMap<board::BoardSource, board::BoardCopy>>,
    /// The boards epoch when a source was last reread for a board found changed.
    rereads: HashMap<board::BoardSource, u64>,
    /// Every status of each project, as last read with its boards.
    project_statuses: HashMap<String, Vec<jbb_core::model::Status>>,
    /// Other cards' choices, asked one at a time after it.
    choices_waiting: Vec<MoveChoice>,
    /// Each project's Jira boards (by key) as last read, with the boards epoch of that reading.
    pub project_boards: HashMap<String, (Vec<Board>, u64)>,
    /// Sources asked for in this session: when they are read again (`None`:
    /// on their way).
    boards_asked: HashMap<board::BoardSource, Option<f64>>,
    /// The boards (by source and id) that came from the cache and Jira hasn't confirmed this
    /// session: shown, but nothing moves by them (their columns may lead elsewhere now).
    boards_cached: HashSet<(board::BoardSource, u64)>,
    pub board_catalog: board::BoardCatalog,
    unavailable_picks: HashSet<u64>,
    /// Sources whose last reading failed: read again, they keep the fallback columns meanwhile
    /// (see [`App::board_columns_pending`]).
    boards_failed: HashSet<board::BoardSource>,
    /// Moves to another column still deciding how to get there, by card.
    pub moving: HashMap<String, Move>,
    /// The request, status and issue (by id) the board last asked a card's transitions for.
    move_asks: HashMap<String, (u64, String, String)>,
    /// Cards to assign to me once their move lands (`Prefs::take_on_start`), as they were then.
    take_after: HashMap<String, Card>,
    /// Cards marked in the list, and the changes sent to all of them at once.
    pub bulk: Bulk,
}

impl App {
    /// A window waiting for the engine's [`Ev::Loaded`]: no account and no sign-in form yet.
    pub fn new(engine: Arc<Engine>) -> Self {
        let mut app = Self {
            engine,
            cfg: None,
            signin: None,
            me: None,
            views: Vec::new(),
            all_work: ViewDef {
                id: ALL_WORK.into(),
                title: views::ALL_WORK.title.into(),
                hint: views::ALL_WORK.hint.into(),
                jql: String::new(),
                kind: ViewKind::Builtin,
            },
            current: INBOX.into(),
            lists: HashMap::new(),
            rows: Vec::new(),
            rows_version: 0,
            filtered_card_indices: Vec::new(),
            collapsed_groups: HashMap::new(),
            collapsed_sidebar_sections: HashSet::new(),
            filter_choices: Default::default(),
            selected: None,
            details: HashMap::new(),
            detail_order: VecDeque::new(),
            detail_loading: HashSet::new(),
            detail_asked: HashMap::new(),
            detail_error: HashMap::new(),
            t3_launching: false,
            transitions: HashMap::new(),
            boards: HashMap::new(),
            boards_live: HashMap::new(),
            boards_read: HashMap::new(),
            development: HashMap::new(),
            development_waiting: None,
            development_asked: HashSet::new(),
            development_req: 0,
            capture: None,
            editing: None,
            deleting: None,
            deleted: HashMap::new(),
            empty_fields: false,
            editables: HashMap::new(),
            editables_seq: 0,
            people_seq: 0,
            edit_rest: None,
            fields_form: None,
            fields_waiting: VecDeque::new(),
            held_capture: None,
            capture_project: None,
            status_reqs: HashMap::new(),
            status_seq: 0,
            status_asked: HashMap::new(),
            advancing: HashSet::new(),
            walk_to: HashMap::new(),
            walk_unsettled: HashMap::new(),
            keys_dropped_until: 0.0,
            drawing_offer: std::cell::Cell::new(None),
            drawn_offer: std::cell::Cell::new(None),
            walked: HashMap::new(),
            menu: None,
            composer: TextEdit::new(""),
            drafts: HashMap::new(),
            sending: HashMap::new(),
            sent_to: HashMap::new(),
            posted: Vec::new(),
            pending: HashMap::new(),
            refetch_failed: HashSet::new(),
            refetches_failed: HashSet::new(),
            unconfirmed_notice: None,
            said: None,
            known: HashMap::new(),
            opened: HashMap::new(),
            awaited: HashSet::new(),
            identified: Vec::new(),
            reopening: None,
            reopen_menu: false,
            palette: None,
            help: false,
            shortcut_hold: ShortcutHold::default(),
            shortcuts_visible: false,
            toast: None,
            lost_told: crate::engine::Lost::default(),
            queued: VecDeque::new(),
            sidebar: PaneState::new(232.0).range(180.0, 360.0),
            projects: Vec::new(),
            projects_at: 0,
            filters: Vec::new(),
            seen: Vec::new(),
            themes: jbb_core::themes::Catalog::default(),
            themes_seq: 0,
            themes_screen: None,
            pr: None,
            pr_diff: rune_kit::diff::DiffState::default(),
            pr_req: 0,
            force_light: false,
            search_seq: 0,
            jql_seq: 0,
            changed: Vec::new(),
            changed_unknown: HashSet::new(),
            search_stale: false,
            issue_ids: HashMap::new(),
            search_title: String::new(),
            list_filters: Saved::new(),
            filters_slug: None,
            filters_unsaved: false,
            filters_ready: false,
            filters_account: 0,
            closing: false,
            updater: crate::updater::Updater::default(),
            restarting: false,
            signing_out: 0,
            pending_open: None,
            booted: false,
            list_req: 0,
            change_seq: 0,
            now: 0.0,
            clock: time::now_ms,
            inbox: Inbox::default(),
            drawn_read: std::cell::Cell::new(None),
            kanban: crate::kanban::Prefs::default(),
            kanban_early: Some(Vec::new()),
            board_detail: false,
            opening: false,
            opening_drawn: std::cell::Cell::new(false),
            labels_due: None,
            labels_wake: None,
            card_opening: false,
            card_opening_drawn: std::cell::Cell::new(false),
            dragging: None,
            col_spans: std::cell::RefCell::new(Vec::new()),
            board_rect: std::cell::Cell::new(None),
            board_choice: None,
            choices_waiting: Vec::new(),
            drag_grab: std::cell::Cell::new(None),
            board_covered: std::cell::Cell::new(false),
            taking: HashSet::new(),
            board_members: HashMap::new(),
            members_asked: HashMap::new(),
            members_seq: 0,
            members_for: None,
            members_unchecked: HashMap::new(),
            members_live: HashMap::new(),
            rereads: HashMap::new(),
            board_copies: HashMap::new(),
            project_statuses: HashMap::new(),
            project_boards: HashMap::new(),
            boards_asked: HashMap::new(),
            board_catalog: board::BoardCatalog::default(),
            unavailable_picks: HashSet::new(),
            boards_failed: HashSet::new(),
            boards_cached: HashSet::new(),
            moving: HashMap::new(),
            move_asks: HashMap::new(),
            take_after: HashMap::new(),
            bulk: Bulk::default(),
        };
        app.rebuild_views();
        app
    }

    pub fn rebuild_views(&mut self) {
        self.all_work.jql = views::jql_for(&views::ALL_WORK, &self.projects);
        let mut v = vec![ViewDef { id: INBOX.into(), title: "Caixa de entrada".into(), hint: "O que pede sua atenção, mais urgente primeiro".into(), jql: String::new(), kind: ViewKind::Inbox }];
        v.extend(views::VIEWS
            .iter()
            .map(|d| ViewDef { id: d.id.into(), title: d.title.into(), hint: d.hint.into(), jql: views::jql_for(d, &self.projects), kind: ViewKind::Builtin }));
        v.push(ViewDef { id: "seen".into(), title: "Abertos aqui".into(), hint: "Os últimos cards que você abriu neste app".into(), jql: String::new(), kind: ViewKind::Seen });
        v.extend(self.filters.iter().map(|f| ViewDef { id: filter_view(f), title: f.name.clone(), hint: f.jql.clone(), jql: f.jql.clone(), kind: ViewKind::Filter }));
        if !self.search_title.is_empty() {
            v.push(ViewDef { id: "search".into(), title: self.search_title.clone(), hint: String::new(), jql: String::new(), kind: ViewKind::Search });
        }
        self.views = v;
    }

    pub fn view(&self, id: &str) -> Option<&ViewDef> {
        if id == ALL_WORK { Some(&self.all_work) } else { self.views.iter().find(|v| v.id == id) }
    }

    /// Both scopes of Meu trabalho share its sidebar entry and board preferences.
    pub fn current_section(&self) -> &str {
        if self.current == ALL_WORK { MY_WORK } else { &self.current }
    }

    pub fn list(&self) -> Option<&ListState> {
        self.lists.get(&self.current)
    }

    /// Whether the open list shows another query's cards while its own are read: a new search,
    /// or a list whose query changed (the sprint lists, rescoped).
    pub fn showing_previous_query(&self) -> bool {
        !self.in_inbox() && self.list().is_some_and(|l| l.loading && l.fetched_ms == 0 && !l.cards.is_empty())
    }

    pub fn cards(&self) -> &[Card] {
        self.list().map_or(&[], |l| l.cards.as_slice())
    }

    /// The card as shown: our pending change, else the newest version seen.
    pub fn card(&self, key: &str) -> Option<&Card> {
        self.pending
            .get(key)
            .map(|p| &p.shown)
            .or_else(|| self.known.get(key))
            .or_else(|| self.details.get(key).map(|d| &d.card))
            .or_else(|| self.lists.values().flat_map(|l| l.cards.iter()).find(|c| c.key == key))
            .or_else(|| self.seen.iter().find(|c| c.key == key))
    }

    /// The newest copy of each issue the window has, by id, read once for many lookups (see
    /// [`App::card_of_issue`]). Of copies of the same version, the last seen.
    pub(super) fn newest_by_issue(&self) -> HashMap<&str, &Card> {
        let copies = self.known.values().chain(self.details.values().map(|d| &d.card)).chain(self.lists.values().flat_map(|l| l.cards.iter())).chain(self.seen.iter());
        let mut out: HashMap<&str, &Card> = HashMap::new();
        for c in copies.filter(|c| !c.id.is_empty()) {
            out.entry(c.id.as_str()).and_modify(|n| if c.updated_ms >= n.updated_ms { *n = c }).or_insert(c);
        }
        out
    }

    /// Issue `id`'s card as shown, under whatever key the window last saw it: the newest copy
    /// (from `newest`, see [`App::newest_by_issue`]), then as [`App::card`] shows its key (our
    /// pending change over it).
    pub(super) fn card_of_issue<'a>(&'a self, newest: &HashMap<&str, &'a Card>, id: &str) -> Option<&'a Card> {
        let newest = *newest.get(id)?;
        self.card(&newest.key).filter(|c| c.id == id).or(Some(newest))
    }

    /// The card a click or a key press under `key` means: [`App::card`], unless the open list's
    /// row under the key is another issue (the key passed on since the list was read), then the
    /// row's, the one the person sees.
    fn meant(&self, key: &str) -> Option<&Card> {
        let row = self.lists.get(&self.current).and_then(|l| l.cards.iter().find(|c| c.key == key));
        match (self.card(key), row) {
            (Some(c), Some(r)) if !c.same_issue(r) => Some(r),
            (c, r) => c.or(r),
        }
    }

    /// Where `key`'s unsent comment is kept: under its issue (`#id`) once the id is known, so it
    /// outlives a change of key; else under the key.
    fn draft_slot(&self, key: &str) -> String {
        self.meant(key).filter(|c| !c.id.is_empty()).map_or_else(|| key.to_owned(), |c| format!("#{}", c.id))
    }

    /// Brings into the editor the comments of the issue selected as `key` (`id`, empty when
    /// unknown) kept apart, by id and under the key, ahead of anything typed meanwhile.
    fn pull_drafts(&mut self, key: &str, id: &str) {
        let by_id = (!id.is_empty()).then(|| format!("#{id}")).and_then(|slot| self.drafts.remove(&slot));
        for kept in [by_id, self.drafts.remove(key)].into_iter().flatten() {
            self.composer = TextEdit::new(joined(kept, &self.composer.text));
        }
    }

    /// The comments Jira took on the issue shown as `card` that no reading of it has yet.
    pub fn posted_on<'a>(&'a self, card: &'a Card) -> impl Iterator<Item = &'a Posted> {
        self.posted.iter().filter(move |p| p.on(card))
    }

    /// Whether a comment is on its way to the issue selected as `key`.
    pub fn is_sending(&self, key: &str) -> bool {
        let slot = self.draft_slot(key);
        self.sending.iter().any(|(k, (s, _))| k == key || *s == slot)
    }

    /// Asks for `key`'s detail by the issue meant under it ([`App::meant`]): Jira may have given
    /// the key to another issue since.
    fn ask_detail(&mut self, key: String, need: Need) {
        let id = self.meant(&key).map(|c| c.id.clone()).unwrap_or_default();
        self.send_detail(key, id, need);
    }

    /// Asks for `key`'s detail, noted until Jira answers unless it's a prefetch.
    fn send_detail(&mut self, key: String, id: String, need: Need) {
        match need {
            Need::Prefetch => {}
            Need::Show => self.detail_asked.entry(key.clone()).or_default().show = true,
            Need::Refetch(n) => self.detail_asked.entry(key.clone()).or_default().refetches.push(n),
        }
        self.engine.send(Cmd::Detail { key, id, need });
    }

    /// Jira answered a reading of `key` asked as `need`. A refetch answers for itself; a reading
    /// to show may come back as a prefetch's (the engine joins one asked while the other is on
    /// its way).
    fn detail_answered(&mut self, key: &str, need: Need) {
        let Some(a) = self.detail_asked.get_mut(key) else { return };
        match need {
            Need::Refetch(n) => {
                if let Some(i) = a.refetches.iter().position(|r| *r == n) {
                    a.refetches.swap_remove(i);
                }
            }
            Need::Show | Need::Prefetch => a.show = false,
        }
        if !a.show && a.refetches.is_empty() {
            self.detail_asked.remove(key);
        }
    }

    /// Whether Jira is being asked for `key`'s detail for the person.
    pub fn rereading(&self, key: &str) -> bool {
        self.detail_asked.contains_key(key)
    }

    /// Whether the open card's development summary shows Jira's last answer (a summary, or why
    /// there's none), faded, while it's read again.
    pub fn development_summary_stale(&self, c: &Card) -> bool {
        self.development.get(Development::lookup_key(c)).is_some_and(|p| p.jira_reading && p.jira.is_some())
    }

    /// Whether the open card's pull requests show GitHub's last answer (or why there's none),
    /// faded, while they're looked up again.
    pub fn pull_requests_stale(&self, c: &Card) -> bool {
        let lookup = Development::lookup_key(c);
        self.development.get(lookup).is_some_and(|p| p.github.is_some()) && self.development_reading(lookup)
    }

    /// Whether something the open card's reading shows of `c` is read again, faded: the card
    /// itself, its development summary or its pull requests. The header says "atualizando" till
    /// the last of them comes, never while one still shows faded.
    pub fn detail_refreshing(&self, c: &Card) -> bool {
        self.rereading(&c.key) || self.development_summary_stale(c) || self.pull_requests_stale(c)
    }

    /// Comments Jira took leave the thread once a reading of their card has them, or has the
    /// whole thread as it was after them (Jira bumps the card's time on each comment) without
    /// them: gone since. One that left some out keeps them.
    fn settle_posted(&mut self) {
        let details = &self.details;
        self.posted.retain(|p| !details.values().any(|d| p.on(&d.card) && (d.comments.iter().any(|c| c.id == p.made.id) || (d.card.updated_ms >= p.made.at_ms && !d.missing_comments()))));
    }

    /// Lists grouped by status read better: what's moving first, then what's next, then done.
    pub fn grouped(&self) -> bool {
        matches!(self.current_section(), MY_WORK | "sprint" | "watching" | "reported")
    }

    pub fn group_open(&self, category: Category) -> bool {
        !self.collapsed_groups.get(&self.current).is_some_and(|groups| groups.contains(&category))
    }

    pub fn toggle_group(&mut self, view: &str, category: Category) {
        if self.current != view {
            return;
        }
        let groups = self.collapsed_groups.entry(self.current.clone()).or_default();
        if !groups.remove(&category) {
            groups.insert(category);
        }
        self.rebuild_filtered_rows();
    }

    pub fn rebuild_rows(&mut self) {
        self.filter_choices = Default::default();
        self.rebuild_filtered_rows();
        // Another list, or its first cards: the board may want their project's boards.
        self.ask_boards();
    }

    fn rebuild_filtered_rows(&mut self) {
        if self.in_inbox() {
            self.rows = self.inbox_rows();
            self.filtered_card_indices.clear();
        } else {
            let cards = self.cards();
            let f = self.filter();
            let shown = |c: &Card| f.is_none_or(|f| f.matches(&self.display_card(c)));
            let mut rows = Vec::with_capacity(cards.len() + 3);
            let mut filtered = Vec::with_capacity(cards.len());
            if self.grouped() {
                for cat in [Category::InProgress, Category::ToDo, Category::Done] {
                    let start = filtered.len();
                    filtered.extend(cards.iter().enumerate().filter(|(_, c)| self.display_status(c).category == cat && shown(c)).map(|(i, _)| i));
                    let indices = &filtered[start..];
                    if indices.is_empty() {
                        continue;
                    }
                    rows.push(Row::Group(cat, indices.len()));
                    if self.group_open(cat) {
                        rows.extend(indices.iter().copied().map(Row::Card));
                    }
                }
            } else {
                filtered.extend(cards.iter().enumerate().filter(|(_, c)| shown(c)).map(|(i, _)| i));
                rows.extend(filtered.iter().copied().map(Row::Card));
            }
            self.rows = rows;
            self.filtered_card_indices = filtered;
        }
        self.rows_version += 1;
        self.prune_marks();
    }

    /// The open list's filters, if any are set.
    pub fn filter(&self) -> Option<&Filters> {
        self.list_filters.get(&self.current)
    }

    pub fn filter_choices(&self, dim: Dim) -> &[Choice] {
        self.filter_choices[dim as usize].get_or_init(|| {
            let empty = Filters::default();
            let filter = self.filter().unwrap_or(&empty);
            if dim == Dim::Status && self.fields_form.is_some() {
                let displayed: Vec<_> = self.cards().iter().map(|c| self.display_card(c)).collect();
                crate::filters::choices(displayed.iter().map(|c| c.as_ref()), dim, filter)
            } else {
                crate::filters::choices(self.cards(), dim, filter)
            }
        })
    }

    /// The list (and account) the filters on screen belong to: a control built for them acts only
    /// while they're still the ones open.
    pub fn filter_at(&self) -> FilterAt {
        FilterAt { view: self.current.clone(), account: self.filters_account }
    }

    /// Checks or unchecks `c` in the open list's filter on `d`.
    pub fn toggle_filter(&mut self, at: &FilterAt, d: Dim, c: &Choice) {
        let e = self.filter().cloned().unwrap_or_default().toggle_edit(d, c);
        self.edit_filter(at, e);
    }

    /// Changes the open list's filters, redraws the list at once and has a worker save the
    /// change (see `Cmd::SaveFilters`). Not before the saved ones arrived, nor once another list
    /// (or account) is open than the one `at` was shown for (an input queued before the switch).
    pub fn edit_filter(&mut self, at: &FilterAt, e: Edit) {
        if *at != self.filter_at() {
            return;
        }
        if !self.filters_ready {
            self.toast("Os filtros salvos ainda estão carregando.".into(), false);
            return;
        }
        let mut f = self.filter().cloned().unwrap_or_default();
        f.apply(&e);
        if f.is_empty() {
            self.list_filters.remove(&self.current);
        } else {
            self.list_filters.insert(self.current.clone(), f);
        }
        // Choice counts are over the full list and depend only on this dimension's picks.
        match &e {
            Edit::Change { dim, .. } | Edit::Clear(dim) => self.filter_choices[*dim as usize] = OnceCell::new(),
            Edit::ClearAll => self.filter_choices = Default::default(),
        }
        self.rebuild_filtered_rows();
        self.save_filter(e);
    }

    /// Has a worker apply `e` to the open list's saved filters (see `Cmd::SaveFilters`).
    fn save_filter(&self, e: Edit) {
        if let Some(slug) = self.filters_slug.clone().filter(|_| self.filters_ready && !self.filters_unsaved) {
            self.engine.send(Cmd::SaveFilters { slug, view: self.current.clone(), edit: Box::new(e), account: self.filters_account });
        }
    }

    /// Asks for the signed-in account's saved filters once its id is known, after any save of
    /// them still on its way. Another account's filters never carry over: `reset_account` drops
    /// them.
    fn load_filters(&mut self) {
        let Some(cfg) = &self.cfg else { return };
        let Some(id) = cfg.account_id().map(str::to_owned).or_else(|| self.me.as_ref().map(|u| u.account_id.clone())) else { return };
        let slug = cfg.cache_slug(&id);
        if self.filters_slug.as_ref() == Some(&slug) {
            return;
        }
        self.filters_slug = Some(slug.clone());
        self.filters_ready = false;
        self.filters_account += 1;
        self.engine.send(Cmd::LoadFilters { slug, account: self.filters_account });
    }

    fn filters_loaded(&mut self, account: u64, saved: Result<Saved, String>) {
        if account != self.filters_account || self.filters_ready {
            return;
        }
        self.filters_ready = true;
        match saved {
            Ok(saved) => {
                self.filters_unsaved = false;
                self.list_filters = saved;
            }
            Err(e) => {
                eprintln!("jbb: filtros salvos ilegíveis: {e}");
                self.filters_unsaved = true;
                self.toast("Não deu para ler os filtros salvos. O arquivo fica como está e os filtros desta sessão não serão guardados.".into(), true);
            }
        }
        self.rebuild_rows();
    }

    /// Cards in list order. The board uses the same order regardless of list section visibility.
    pub fn visible_keys(&self) -> Vec<String> {
        let cards = self.cards();
        if self.on_board() {
            return self.filtered_card_indices.iter().filter_map(|&i| cards.get(i).map(|c| c.key.clone())).collect();
        }
        self.rows.iter().filter_map(|r| if let Row::Card(i) = r { cards.get(*i).map(|c| c.key.clone()) } else { None }).collect()
    }

    // -----------------------------------------------------------------------------------------
    // Navigation

    /// The wall clock in Unix seconds, as the times shown read it ("há 5 min").
    pub fn wall_secs(&self) -> i64 {
        (self.clock)().div_euclid(1000)
    }

    /// Whether the open list was just opened (see `opening`), for the view drawing it.
    pub fn opening(&self) -> bool {
        self.opening_drawn.set(self.opening);
        self.opening
    }

    /// Once the list opened (or the card selected) is on screen, what changes in it moves as usual
    /// again.
    pub fn opened_drawn(&mut self) -> bool {
        let list = self.opening_drawn.take() && std::mem::take(&mut self.opening);
        let card = self.card_opening_drawn.take() && std::mem::take(&mut self.card_opening);
        list | card
    }

    /// Whether the selected card was just selected (see `card_opening`), for the detail pane.
    pub fn card_opening(&self) -> bool {
        self.card_opening_drawn.set(self.card_opening);
        self.card_opening
    }

    pub fn open_view(&mut self, id: &str, tx: &mut Tx) {
        // A view that no longer exists (a filter of the previous account) falls back to "mine".
        let Some(v) = self.view(id).or_else(|| self.view(MY_WORK)).cloned() else { return };
        let same = self.current == v.id;
        let narrowed_work = self.current == ALL_WORK && v.id == MY_WORK;
        if !same {
            self.engine.clear_prefetch(); // the old list's prefetching no longer helps
            self.opening = true;
        }
        // Reopening the same list (its first content arriving) keeps the filter menu open.
        self.current = v.id.clone();
        // Out of the inbox, its selected row kept out of place goes where it belongs.
        if !same {
            self.inbox_left();
            self.clear_marks();
        }
        self.menu = self.menu.take().filter(|m| same && *m == Menu::Filter);
        match v.kind {
            ViewKind::Seen => {
                let seen = self.seen.clone();
                let l = self.lists.entry(v.id.clone()).or_default();
                l.cards = seen;
                l.fetched_ms = (self.clock)();
            }
            ViewKind::Search if std::mem::take(&mut self.search_stale) => self.fetch_list(&v.id),
            ViewKind::Search => {}
            ViewKind::Inbox if self.lists.get(INBOX).is_some_and(|l| l.loading) => {}
            ViewKind::Builtin | ViewKind::Filter | ViewKind::Inbox => self.refresh(),
        }
        self.refetch_again(); // whatever the list (`refresh` did it already: nothing left then)
        self.rebuild_rows();
        // A new JQL search still shows the previous query's cards. Wait for its own first card.
        if !self.showing_previous_query() {
            let keys = self.visible_keys();
            if !self.selected.as_ref().is_some_and(|k| keys.contains(k)) {
                if let Some(first) = keys.first() {
                    self.select(first, false, tx);
                } else if narrowed_work {
                    self.reopening = None;
                    self.reopen_menu = false;
                    let prev = self.selected.take();
                    self.keep_draft(prev);
                }
            }
        }
        tx.scroll_to_instant("list-scroll", 0.0, 0.0);
    }

    pub fn refresh(&mut self) {
        let id = self.current.clone();
        if self.in_inbox() {
            self.fetch_inbox();
        }
        self.fetch_list(&id);
        self.refetch_again();
    }

    /// Cards whose refetch after a change failed: asked again, for the topmost change Jira already
    /// confirmed (one still on its way could be read from before it).
    fn refetch_again(&mut self) {
        self.refetches_failed.clear(); // all sent again below
        for key in std::mem::take(&mut self.refetch_failed) {
            let change = self.pending.get(&key).and_then(Pending::confirmed_id).unwrap_or(0);
            // A walk's own number too: only its refetch ends the wait for it.
            if let Some(walk) = self.walk_unsettled.get(&key).copied().filter(|&w| w != change) {
                self.ask_detail(key.clone(), Need::Refetch(walk));
            }
            self.ask_detail(key, Need::Refetch(change));
        }
    }

    /// The ids of the cards changed here in the last ten minutes, latest last (Jira takes 50):
    /// its search index may not have caught up with them yet.
    pub fn reconcile(&mut self) -> Vec<u64> {
        let now = (self.clock)() / 1000;
        self.changed.retain(|(_, at)| now - at < 600);
        let ids: Vec<u64> = self.changed.iter().filter_map(|(key, _)| self.issue_id(key)).collect();
        ids[ids.len().saturating_sub(50)..].to_vec()
    }

    /// Jira's id of a card, if known here.
    fn issue_id(&self, key: &str) -> Option<u64> {
        self.card(key).and_then(|c| c.id.parse().ok()).or_else(|| self.issue_ids.get(key).copied())
    }

    /// Cards changed here whose id the open list's request lacked, known now (any reading: a
    /// refetch, a list): the list asked again with them; the search, when next opened.
    fn changed_ids_known(&mut self) {
        // Only those a request would still send (changed lately, within Jira's 50).
        let eligible = self.reconcile();
        let changed = &self.changed;
        self.changed_unknown.retain(|k| changed.iter().any(|(c, _)| c == k));
        let known: Vec<(String, u64)> = self.changed_unknown.iter().filter_map(|k| Some((k.clone(), self.issue_id(k)?))).collect();
        if known.is_empty() {
            return;
        }
        for (k, _) in &known {
            self.changed_unknown.remove(k);
        }
        let known: Vec<(String, u64)> = known.into_iter().filter(|(_, id)| eligible.contains(id)).collect();
        // Only a list whose latest request lacked one of them (another may have had it already).
        let lacks = |l: Option<&ListState>| l.is_some_and(|l| known.iter().any(|(_, id)| !l.reconciled.contains(id)));
        self.search_stale |= self.current != "search" && lacks(self.lists.get("search"));
        if lacks(self.lists.get(&self.current)) {
            let id = self.current.clone();
            self.fetch_list_with(&id, eligible);
        }
    }

    /// Asks Jira for a list; only the answer to this latest request will be taken.
    pub fn fetch_list(&mut self, id: &str) {
        let reconcile = self.reconcile();
        self.fetch_list_with(id, reconcile);
    }

    /// [`State::fetch_list`], reading as they are now the cards of `reconcile` (see `reconcile`).
    fn fetch_list_with(&mut self, id: &str, reconcile: Vec<u64>) {
        let Some(v) = self.view(id).cloned() else { return };
        // The search keeps its query in its list: asked again, as a new search.
        if v.id == "search" {
            self.search_stale = false;
            if let Some(l) = self.lists.get_mut("search").filter(|l| !l.jql.is_empty()) {
                self.jql_seq += 1;
                l.loading = true;
                let jql = l.jql.clone();
                if let Some(l) = self.lists.get_mut("search") {
                    l.reconciled.clone_from(&reconcile);
                }
                self.engine.send(Cmd::Jql { seq: self.jql_seq, jql, reconcile });
            }
            return;
        }
        if v.jql.is_empty() {
            return;
        }
        self.list_req += 1;
        let l = self.lists.entry(v.id.clone()).or_default();
        if l.jql != v.jql {
            // What's shown answered another query: it stays, faded, till this one's answer takes
            // its place; a failure takes it away (see `Ev::List`).
            l.jql.clone_from(&v.jql);
            l.fetched_ms = 0;
            l.error = None;
        }
        l.loading = true;
        l.req = self.list_req;
        let l = self.lists.entry(v.id.clone()).or_default();
        l.reconciled.clone_from(&reconcile);
        self.engine.send(Cmd::List { id: v.id, jql: v.jql, req: self.list_req, reconcile });
    }

    pub fn select(&mut self, key: &str, reveal: bool, tx: &mut Tx) {
        self.select_as(key, "", reveal, tx);
    }

    /// Empties the comment editor, what it had going back under `prev`'s issue. Empty, nothing
    /// is removed: what it loaded was taken out then, and anything kept since is another comment.
    fn keep_draft(&mut self, prev: Option<String>) {
        let draft = std::mem::replace(&mut self.composer, TextEdit::new(""));
        if let Some(prev) = prev
            && !draft.text.trim().is_empty()
        {
            let prev_slot = self.draft_slot(&prev);
            let text = match self.drafts.remove(&prev_slot) {
                Some(kept) => joined(kept, &draft.text),
                None => draft.text.clone(),
            };
            self.drafts.insert(prev_slot, text);
        }
    }

    /// [`App::select`], `hint` being the issue id the place clicked knows `key` by (empty: none),
    /// for when the window has no card under the key yet.
    fn select_as(&mut self, key: &str, hint: &str, reveal: bool, tx: &mut Tx) {
        // A row whose key passed on to another issue since the list was read: its issue is asked
        // for by id and selected under the key Jira gives it now. Until then (or if Jira can't
        // say) nothing is selected under the key, so nothing done here reaches the other issue.
        if let Some(row) = self.meant(key).filter(|m| self.card(key).is_some_and(|c| !c.same_issue(m))).cloned() {
            self.reopening = Some((key.to_owned(), row.id.clone()));
            self.reopen_menu = false;
            self.send_detail(key.to_owned(), row.id, Need::Show);
            return;
        }
        self.reopening = None; // another card chosen since: a late answer selects nothing
        self.reopen_menu = false;
        if self.selected.as_deref() != Some(key) {
            self.card_opening = true;
            // The card's menus go with it; the list's filter stays open.
            self.menu = self.menu.take().filter(|m| *m == Menu::Filter);
            // Each issue keeps its own unsent comment; the same one under another key (an alias)
            // keeps the editor as it is.
            let slot = match self.draft_slot(key) {
                slot if slot == key && !hint.is_empty() => format!("#{hint}"),
                slot => slot,
            };
            match self.selected.take() {
                Some(prev) if self.draft_slot(&prev) == slot => {}
                prev => {
                    self.keep_draft(prev);
                    let id = self.meant(key).map(|c| c.id.clone()).filter(|i| !i.is_empty()).unwrap_or_else(|| hint.to_owned());
                    self.pull_drafts(key, &id);
                }
            }
        }
        self.selected = Some(key.to_owned());
        self.release_held();
        self.detail_loading.insert(key.to_owned());
        self.detail_error.remove(key);
        // Recorded now if the window has the card, else when its detail tells which issue it is:
        // pending before the detail is asked for, so its answer always finds the opening.
        // A card the window lacks, clicked where its id is known (a link, a child, the parent):
        // recorded and asked for by that id.
        let meant = self.meant(key).cloned();
        let id = meant.as_ref().map(|c| c.id.clone()).filter(|i| !i.is_empty()).or_else(|| (!hint.is_empty()).then(|| hint.to_owned()));
        self.engine.send(Cmd::Seen { key: key.to_owned(), id: id.clone() });
        self.send_detail(key.to_owned(), id.unwrap_or_default(), Need::Show);
        self.opened.insert(key.to_owned(), self.opened.values().max().map_or(1, |m| m + 1));
        self.awaited.insert(key.to_owned());
        if let Some(c) = meant {
            self.awaited.remove(key);
            self.seen.retain(|x| !x.same_issue(&c) && x.key != c.key);
            self.seen.insert(0, c);
            self.seen.truncate(30);
            self.seen_to_list();
        }
        if reveal {
            tx.scroll_into_view(format!("row-{key}"));
        }
        tx.scroll_to_instant("detail-scroll", 0.0, 0.0);
        // Prefetch the neighbours so j/k never waits.
        let keys = self.visible_keys();
        if let Some(i) = keys.iter().position(|k| k == key) {
            for k in keys.iter().skip(i.saturating_sub(2)).take(6) {
                if !self.details.contains_key(k) && k != key {
                    self.ask_detail(k.clone(), Need::Prefetch);
                }
            }
        }
    }

    /// Opens any card by key, in place of the list's selection.
    pub fn open_key(&mut self, key: &str, tx: &mut Tx) {
        self.open_issue(key, "", tx);
    }

    /// [`App::open_key`], the card being issue `id` (empty: unknown) as the place clicked knows it.
    pub fn open_issue(&mut self, key: &str, id: &str, tx: &mut Tx) {
        let key = key.trim().to_uppercase();
        if !looks_like_key(&key) {
            return;
        }
        self.palette = None;
        // On the board, a card opened by name shows in the panel beside it.
        if self.on_board() {
            self.board_detail = true;
        }
        self.select_as(&key, id, true, tx);
    }

    pub fn step(&mut self, delta: isize, tx: &mut Tx) {
        let keys = self.visible_keys();
        if keys.is_empty() {
            return;
        }
        let at = self.selected.as_ref().and_then(|k| keys.iter().position(|x| x == k));
        let next = match at {
            Some(i) => (i as isize + delta).clamp(0, keys.len() as isize - 1) as usize,
            None => 0,
        };
        let key = keys[next].clone();
        if Some(&key) != self.selected.as_ref() {
            self.select(&key, true, tx);
        }
    }

    pub fn step_view(&mut self, delta: isize, tx: &mut Tx) {
        let Some(i) = self.views.iter().position(|v| v.id == self.current_section()) else { return };
        let n = self.views.len() as isize;
        let id = self.views[((i as isize + delta).rem_euclid(n)) as usize].id.clone();
        self.open_view(&id, tx);
    }

    // -----------------------------------------------------------------------------------------
    // Changes

    /// Whether the status menu of `key` waits instead of asking: the status shown may not be the
    /// one Jira has, so options read now could be another's. A walk of the card still going, or
    /// ended with its refetch not landed; or a status change of ours shown on top, until its
    /// refetch settles it (see `Ev::Detail`, which asks then).
    pub fn status_waits(&self, key: &str) -> bool {
        self.advancing.contains(key) || self.walk_unsettled.contains_key(key) || self.pending.get(key).is_some_and(Pending::sets_status)
    }

    /// Where each change of ours to card `key` stands with Jira, by field: a move or walk still
    /// on its way, a change shown before Jira's yes, or one Jira took whose refetch hasn't landed.
    pub fn card_sync(&self, key: &str) -> CardSync {
        let pending = self.pending.get(key);
        // A change's refetch settles it and those under it (numbered before it); one after no
        // change (a comment's, 0) settles none.
        let asked = self.detail_asked.get(key);
        let checking = |id: u64| asked.is_some_and(|a| a.refetches.iter().any(|n| *n != 0 && *n >= id));
        // A move waiting for the person to pick its transition isn't on its way yet.
        let status = if self.advancing.contains(key) || self.move_reading(key) {
            Some(Sync::Saving)
        } else {
            pending.and_then(|p| p.sync(&|f| matches!(f, Field::Status(_)), &checking)).or_else(|| self.walk_unsettled.get(key).filter(|id| checking(**id)).map(|_| Sync::Confirming))
        };
        // One taken once a move lands isn't on its way until then.
        let assignee = if self.taking.contains(key) {
            Some(Sync::Saving)
        } else {
            pending.and_then(|p| p.sync(&|f| matches!(f, Field::Assignee(_)), &checking))
        };
        CardSync { status, assignee }
    }

    /// Whether the refetch of `key` after a change failed (asked again with the next refresh):
    /// its status menu, waiting on it, says so.
    pub fn unconfirmed(&self, key: &str) -> bool {
        let failed = |id: u64| self.refetches_failed.contains(&(key.to_owned(), id));
        let walk = self.walk_unsettled.get(key).copied();
        let ours = self.pending.get(key).filter(|p| p.sets_status()).and_then(|p| p.confirmed_id());
        self.status_waits(key) && walk.into_iter().chain(ours).any(failed)
    }

    /// Has the next `poll` tell screen readers that the status menu of `key` waits on a refetch
    /// that failed, and how to try again (the menu shows it). Not a toast: one queued behind
    /// another failure could come after the retry already worked.
    fn tell_unconfirmed(&mut self, key: &str) {
        self.unconfirmed_notice = Some(key.to_owned());
    }

    /// What to announce for a `poll` at `now` saying `toast` and the retry notice for `notice`
    /// (see `take_unconfirmed_notice`). Rune keeps one announcement per frame, the last, and
    /// leaves it in the accessibility tree until another replaces it. So what a poll earlier in
    /// the same frame said (polls of one frame share its clock) is said again in front: its
    /// toasts, and its notice if still true. And when what was last said no longer holds (its
    /// notice, in that frame; a card's news, after a sign-out, in any frame since) and nothing
    /// new comes, it's replaced by what's left of it, even nothing. Assertive if any part is.
    pub fn say(&mut self, now: f64, toast: Option<Spoken>, notice: Option<String>) -> Option<(String, bool)> {
        let mut last = self.said.take().unwrap_or_default();
        let same = last.at == now;
        if same && last.notice.as_ref().is_some_and(|k| !self.still_unconfirmed(k)) {
            last.notice = None;
            last.retract = true;
        }
        let notice = notice.filter(|k| self.still_unconfirmed(k));
        if toast.is_none() && notice.is_none() && !last.retract {
            self.said = Some(last); // still what the tree holds
            return None;
        }
        let (mut toasts, earlier) = if same || last.retract { (last.toasts, last.notice) } else { (Vec::new(), None) };
        toasts.extend(toast);
        let notice = notice.or(earlier);
        let mut texts: Vec<String> = toasts.iter().map(|t| t.text.clone()).collect();
        texts.extend(notice.as_deref().map(unconfirmed_text));
        let assertive = notice.is_some() || toasts.iter().any(|t| t.error);
        let text = texts.join(" ");
        self.said = Some(Said { at: now, toasts, notice, retract: false });
        Some((text, assertive))
    }

    /// Whether the open status menu of `key` waits on a failed refetch.
    fn still_unconfirmed(&self, key: &str) -> bool {
        self.status_menu_key() == Some(key) && self.unconfirmed(key)
    }

    /// What to tell screen readers now (see `tell_unconfirmed`): only if that menu still waits
    /// on a failed refetch.
    pub fn take_unconfirmed_notice(&mut self) -> Option<String> {
        self.unconfirmed_notice.take().filter(|k| self.still_unconfirmed(k))
    }

    /// Opens menu `m` from its trigger. Not while keys typed for a menu an event just closed
    /// still arrive (see `drops_keys`): they'd go to this one.
    pub fn open_menu(&mut self, m: Menu) {
        if self.drops_keys(self.now) {
            return;
        }
        match m {
            Menu::Status => {
                self.open_status_menu();
                // Opened by the person onto a wait that can't end by itself: told how to retry.
                if let Some(key) = self.selected.clone().filter(|k| self.unconfirmed(k)) {
                    self.tell_unconfirmed(&key);
                }
            }
            Menu::BoardPicker => {
                self.menu = Some(m);
                self.ask_board_catalog();
            }
            m => self.menu = Some(m),
        }
    }

    /// Opens the context menu of `t` at `at`. A card not open is opened first, so what its menu
    /// does acts on it, unless it's one of the cards marked: its menu acts on all of them.
    pub fn open_context(&mut self, t: Target, at: Option<PointerPress>, tx: &mut Tx) {
        if self.drops_keys(self.now) {
            return;
        }
        self.reopen_menu = false; // this menu takes the place of one still waiting
        if let Target::Card { key, id } = &t
            && !self.context_holds(key, id)
            && !(self.bulk_on() && self.marked_as(key, id))
        {
            // The same key over another issue: `select` looks for the one clicked.
            if self.on_board() && self.selected.as_deref() != Some(key.as_str()) {
                self.board_select(key, false, tx);
            } else {
                self.select(key, false, tx);
            }
            // The key passed on to another issue: the row's is looked for (see `select`), its
            // menu opening once it's found.
            if !self.context_holds(key, id) {
                self.reopen_menu = self.reopening.as_ref().is_some_and(|(k, _)| k == key);
                return;
            }
        }
        self.menu = Some(Menu::Context(t, at));
    }

    /// Whether menu `m` still stands after another card got selected under it: not one of the
    /// card's, and what it acts on (the cards marked) still there.
    fn menu_stays(&self, m: &Menu) -> bool {
        match m {
            Menu::Status | Menu::Assignee | Menu::ChildActions { .. } | Menu::Snooze => false,
            Menu::BulkStatus | Menu::BulkAssignee => self.bulk_on(),
            Menu::Context(Target::Card { key, id }, _) => self.bulk_on() && self.marked_as(key, id),
            Menu::Context(t, _) => matches!(t, Target::View(_) | Target::Column(_)),
            Menu::Filter | Menu::BoardPicker | Menu::BoardColumns | Menu::BoardLanes | Menu::BoardAuto => true,
        }
    }

    /// Whether the open card is still the issue a context menu on `key` (`id`: the issue its
    /// row had, empty if not known) was opened for: none of its actions reach another.
    pub fn context_holds(&self, key: &str, id: &str) -> bool {
        self.selected.as_deref() == Some(key) && self.card(key).is_none_or(|c| id.is_empty() || c.id == id)
    }

    /// The Menu key (or Shift F10) nothing focused took: the open card's menu, under it.
    pub fn open_card_context(&mut self, tx: &mut Tx) {
        let Some(key) = self.selected.clone() else { return };
        let id = self.card(&key).map(|c| c.id.clone()).unwrap_or_default();
        self.open_context(Target::Card { key, id }, None, tx);
    }

    pub fn open_status_menu(&mut self) {
        let Some(key) = self.selected.clone() else { return };
        self.menu = Some(Menu::Status);
        self.request_status_menu(&key);
    }

    fn has_epic_child(&self, key: &str, id: &str) -> bool {
        self.selected.as_deref().and_then(|parent| self.details.get(parent)).is_some_and(|d| {
            let epic = self.card(&d.card.key).unwrap_or(&d.card);
            epic.same_issue(&d.card) && epic.kind.kind() == jbb_core::model::Kind::Epic && d.children.iter().any(|c| c.key == key && c.id == id)
        })
    }

    pub fn open_child_actions(&mut self, key: &str, id: &str) {
        self.open_child(key, id, false);
    }

    /// The menu of where child `key` of the open epic can go, from the column it shows.
    pub fn open_child_move(&mut self, key: &str, id: &str) {
        self.open_child(key, id, true);
    }

    fn open_child(&mut self, key: &str, id: &str, moving: bool) {
        if self.drops_keys(self.now) || !self.has_epic_child(key, id) {
            return;
        }
        // The child's other menu open: the same one in the other form, what it read still good.
        if let Some(Menu::ChildActions { key: open, id: issue, moving: m, .. }) = &mut self.menu
            && open == key
            && issue == id
        {
            *m = moving;
            return;
        }
        self.menu = Some(Menu::ChildActions { key: key.to_owned(), id: id.to_owned(), status_failed: false, moving });
        if self.status_menu_key() == Some(key) {
            self.request_status_menu(key);
            if self.unconfirmed(key) {
                self.tell_unconfirmed(key);
            }
        } else {
            self.status_asked.remove(key);
        }
    }

    pub fn child_actions_hold(&self, key: &str, id: &str) -> bool {
        matches!(&self.menu, Some(Menu::ChildActions { key: open, id: issue, .. }) if open == key && issue == id) && self.has_epic_child(key, id)
    }

    fn status_menu_key(&self) -> Option<&str> {
        match self.menu.as_ref()? {
            Menu::Status => self.selected.as_deref(),
            Menu::ChildActions { key, id, .. } if !id.is_empty() && self.child_actions_hold(key, id) && self.card(key).is_some_and(|c| c.id == *id) => Some(key),
            _ => None,
        }
    }

    fn request_status_menu(&mut self, key: &str) {
        let issue = match &mut self.menu {
            Some(Menu::ChildActions { id, status_failed, .. }) => {
                *status_failed = false;
                id.clone()
            }
            _ => String::new(),
        };
        let req = self.next_status_req(key);
        // What was offered before may be about another status: offered again only when asked.
        self.transitions.remove(key);
        self.boards.remove(key);
        self.boards_live.remove(key);
        self.status_asked.insert(key.to_owned(), self.card(key).map(|c| c.status.id.clone()).unwrap_or_default());
        if self.status_waits(key) {
            return;
        }
        // Transitions first: they're what the menu is mostly for.
        self.engine.send(Cmd::Transitions { key: key.to_owned(), req, issue });
        if let Some(c) = self.card(key) {
            self.engine.send(Cmd::Columns { key: key.to_owned(), project: c.project_key.clone(), status: c.status.id.clone(), req });
        }
    }

    /// An open status menu whose card now shows another status than the one it asked about
    /// asks again (someone moved the card, a list refresh showed it): nothing stale is offered.
    pub fn recheck_status_menu(&mut self) {
        if let Some(Menu::ChildActions { key, id, .. }) = &self.menu
            && !self.has_epic_child(key, id)
        {
            self.menu = None;
            return;
        }
        let Some(key) = self.status_menu_key().map(str::to_owned) else { return };
        self.settle_status_menu(&key, false);
    }

    /// The open status menu of `key` after news about the card. Options on screen never change
    /// under the keyboard: they stay while the card shows the status they were read for, and
    /// close with the menu (and a notice) once it shows another. A menu with nothing to choose
    /// yet asks again when the status moved, or when `ask` (a change just settled).
    fn settle_status_menu(&mut self, key: &str, ask: bool) {
        let now = self.card(key).map(|c| c.status.id.clone()).unwrap_or_default();
        let moved = self.status_asked.get(key) != Some(&now);
        if self.offers(key) {
            if moved {
                self.menu = None;
                self.toast(format!("{key} mudou de status. Abra o menu de novo para ver as opções atuais."), true);
            }
        } else if moved || ask {
            self.request_status_menu(key);
        }
    }

    /// Whether the open status menu of `key`, as last drawn, showed anything to choose for its
    /// current request (answers taken since aren't on screen yet; see `drawn_offer`).
    fn offers(&self, key: &str) -> bool {
        self.status_menu_key() == Some(key) && self.status_req(key).is_some_and(|r| self.drawn_offer.get() == Some(r))
    }

    /// A frame was drawn on screen: what its view offered is what the person sees.
    pub fn frame_drawn(&self) {
        self.drawn_offer.set(self.drawing_offer.get());
        let read = self.shown_whole();
        let new = read.as_ref().is_some_and(|(id, v, f)| self.inbox.advances(id, *v, f.as_ref()));
        let before = self.drawn_read.replace(Some(read.clone()));
        // Rune may not poll again after a frame that leaves the window idle: one wake takes it.
        if new && before != Some(read) {
            self.engine.wake();
        }
    }

    /// Whether keys arriving at `now` (a handler's `tx.clock()`) are dropped: an event closed a
    /// menu a moment ago, and they were typed for it.
    pub fn drops_keys(&self, now: f64) -> bool {
        now < self.keys_dropped_until
    }

    /// The request behind the status menu of `key` now: its options carry it.
    pub fn status_req(&self, key: &str) -> Option<u64> {
        self.status_reqs.get(key).copied()
    }

    /// Whether an option of the status menu, built for `key` under request `req`, still stands:
    /// the same card's menu open, nothing asked again since (a click queued before
    /// the card moved or another card got selected does nothing).
    pub fn offer_holds(&self, key: &str, req: Option<u64>) -> bool {
        self.status_menu_key() == Some(key) && req.is_some() && self.status_req(key) == req && self.card(key).is_some_and(|c| self.status_asked.get(key) == Some(&c.status.id))
    }

    pub fn transition_from_menu(&mut self, key: &str, req: Option<u64>, transition: &Transition) {
        if self.offer_holds(key, req) {
            if self.menu == Some(Menu::Status) {
                self.transition(transition);
            } else if let Some(child) = self.card(key).cloned() {
                self.transition_of(key, transition, Some(&child));
            }
        }
    }

    fn next_status_req(&mut self, key: &str) -> u64 {
        self.status_seq += 1;
        self.status_reqs.insert(key.to_owned(), self.status_seq);
        self.status_seq
    }

    /// The card's status is about to change: answers about where it was no longer apply.
    fn forget_status(&mut self, key: &str) {
        self.next_status_req(key);
        self.transitions.remove(key);
        self.boards.remove(key);
        self.boards_live.remove(key);
    }

    /// Moves the open card to column `column` of board `board`, through every column the
    /// workflow demands on the way. Jira's answer comes as an [`Ev::Changed`]. Waits for any
    /// change of the card still settling, so the walk never races it.
    pub fn advance(&mut self, key: &str, board: Board, column: String) {
        self.menu = None;
        let (from, issue) = self.card(key).map(|c| (c.status.id.clone(), c.id.clone())).unwrap_or_default();
        self.walk(key, board, column, (from, issue), None);
    }

    /// [`App::advance`] from status `from` of issue `issue` (either empty: unknown), with
    /// `resume` its first step (see [`crate::engine::Resume`]); whether it went.
    pub(super) fn walk(&mut self, key: &str, board: Board, column: String, (from, issue): (String, String), resume: Option<crate::engine::Resume>) -> bool {
        let key = key.to_owned();
        // Offered from a reading of the board made before a walk found it changed (that walk's
        // worker may have found it just now): the open menu isn't rebuilt under the pointer or
        // the keyboard, the choice refuses here instead.
        if self.engine.board_forgotten_since(board.id, self.boards_read.get(&key).copied().unwrap_or_default()) {
            self.toast(format!("O board {} mudou no Jira. Abra o menu de status de novo para ver as colunas atuais.", board.name), true);
            return false;
        }
        if self.saving(&key) {
            self.toast(format!("{key} ainda está salvando a mudança anterior"), true);
            return false;
        }
        self.advancing.insert(key.clone());
        self.walk_to.insert(key.clone(), (board.clone(), column.clone()));
        self.forget_status(&key);
        self.toast(format!("Movendo {key} até {column}…"), false);
        self.engine.send(Cmd::Advance { key, board: Box::new(board), column, from, issue, resume: resume.map(Box::new) });
        true
    }

    /// A change of card `key` still on its way to Jira: no other starts meanwhile.
    fn saving(&self, key: &str) -> bool {
        self.advancing.contains(key) || self.taking.contains(key) || self.pending.get(key).is_some_and(|p| !p.confirmed)
    }

    /// Shows a status or assignee change of card `key` at once and remembers how the card was,
    /// so a refusal from Jira puts it back. One change per card at a time.
    fn change_card_of(&mut self, key: &str, field: Field) -> Option<String> {
        let key = key.to_owned();
        self.menu = None;
        if self.saving(&key) {
            self.toast(format!("{key} ainda está salvando a mudança anterior"), true);
            return None;
        }
        let before = self.card(&key)?.clone();
        let mut shown = before.clone();
        field.set(&mut shown);
        self.put_card(&shown);
        self.change_seq += 1;
        let prior = self.pending.remove(&key).map(Box::new); // confirmed, or we'd have stopped above
        self.pending.insert(key.clone(), Pending { before, field, shown, confirmed: false, id: self.change_seq, prior });
        Some(key)
    }

    /// The number of the latest search asked.
    #[cfg(test)]
    pub fn jql_seq(&self) -> u64 {
        self.jql_seq
    }

    /// The number of the change still pending on `key`.
    #[cfg(test)]
    pub fn pending_change(&self, key: &str) -> Option<u64> {
        self.pending.get(key).map(|p| p.id)
    }

    /// Takes transition `t` of the selected card, from where it shows (Jira must still have it
    /// there: a refusal's form starts from there too).
    pub fn transition(&mut self, t: &Transition) {
        let Some(key) = self.selected.clone() else { return };
        let was = self.card(&key).cloned();
        self.transition_of(&key, t, was.as_ref());
    }

    /// Takes transition `t` of card `key`; whether it went (none while another change settles).
    /// `was`: the card as the person moved it, which Jira must still have under that key, in
    /// that status (none: not checked).
    pub fn transition_of(&mut self, key: &str, t: &Transition, was: Option<&Card>) -> bool {
        self.transition_with(key, t, was.map(|c| crate::engine::Was { issue: c.id.clone(), status: c.status.id.clone() }), None)
    }

    /// [`App::transition_of`], with `was` as Jira had it, and the values `fill` (see
    /// [`crate::engine::Fill`]).
    fn transition_with(&mut self, key: &str, t: &Transition, was: Option<crate::engine::Was>, fill: Option<crate::engine::Fill>) -> bool {
        let was = was.map(Box::new);
        let Some(key) = self.change_card_of(key, Field::Status(t.to.clone())) else { return false };
        self.forget_status(&key);
        self.engine.send(Cmd::Transition { key, transition: Box::new(t.clone()), was, fill: fill.map(Box::new) });
        true
    }

    pub fn assign(&mut self, to: Option<User>) {
        let Some(key) = self.selected.clone() else { return };
        self.assign_of(&key, to);
    }

    /// Assigns card `key` to `to` (none: nobody); whether it went (none while another change settles).
    pub fn assign_of(&mut self, key: &str, to: Option<User>) -> bool {
        let Some(key) = self.change_card_of(key, Field::Assignee(to.clone())) else { return false };
        let issue = self.pending[&key].shown.id.clone();
        self.engine.send(Cmd::Assign { key, issue, to });
        true
    }

    /// `!`: flags the selected card as an impediment, or takes the flag off.
    pub fn toggle_flag(&mut self) {
        let Some(key) = self.selected.clone() else { return };
        let on = !self.card(&key).is_some_and(Card::is_flagged);
        self.flag_of(&key, on);
    }

    /// Flags card `key` as an impediment (`on`) or takes the flag off; whether it went (none
    /// while another change settles).
    pub fn flag_of(&mut self, key: &str, on: bool) -> bool {
        let Some(key) = self.change_card_of(key, Field::Flag(on)) else { return false };
        let issue = self.pending[&key].shown.id.clone();
        self.engine.send(Cmd::Flag { key, issue, on });
        true
    }

    pub fn assign_child(&mut self, key: &str, id: &str, to: Option<User>) {
        if self.child_actions_hold(key, id) && self.status_menu_key() == Some(key) {
            self.assign_of(key, to);
        }
    }

    pub fn take_it(&mut self) {
        if let Some(me) = self.me.clone() {
            self.assign(Some(me));
        }
    }

    pub fn send_comment(&mut self, tx: &mut Tx) {
        let body = self.composer.text.trim().to_owned();
        let Some(key) = self.selected.clone() else { return };
        if body.is_empty() || self.is_sending(&key) {
            return;
        }
        // Sent to the issue the open card shows, by id: the key may name another by the time it
        // lands (a list's older row too, meanwhile). Not read yet: by key, as Jira has it.
        let issue = self.details.get(&key).map(|d| d.card.id.clone()).unwrap_or_default();
        if !issue.is_empty() {
            self.sent_to.insert(key.clone(), issue.clone());
        }
        self.sending.insert(key.clone(), (self.draft_slot(&key), body.clone()));
        self.engine.send(Cmd::Comment { key, issue, body });
        tx.blur();
    }

    pub fn copy_key(&mut self, link: bool, tx: &mut Tx) {
        let Some(key) = self.selected.clone() else { return };
        self.copy_key_of(&key, link, tx);
    }

    pub fn copy_key_of(&mut self, key: &str, link: bool, tx: &mut Tx) {
        let text = if link { self.cfg.as_ref().map_or_else(|| key.to_owned(), |c| c.browse_url(key)) } else { key.to_owned() };
        tx.copy(text);
        self.toast(if link { "Link copiado".into() } else { format!("{key} copiado") }, false);
    }

    /// Copies the branch suggested for the selected card (see `jbb_core::github::branch`).
    pub fn copy_branch(&mut self, tx: &mut Tx) {
        let Some(c) = self.selected.as_deref().and_then(|k| self.card(k)) else { return };
        let branch = jbb_core::github::branch(&c.key, &c.summary);
        tx.copy(branch.clone());
        self.toast(format!("Branch {branch} copiada"), false);
    }

    /// What is being read with a sign of it on screen (faded, a loader, a note): a timer's tick
    /// that starts a reading changes it, and the window redraws for it. Every list loading has
    /// its loader in the sidebar, the open one or not (the inbox read in the background).
    /// The board's filter asks count by their sequence: each fades its own cards.
    pub fn reading_shown(&self) -> ([bool; 5], Vec<String>, u64) {
        let selected = self.selected.as_deref().unwrap_or_default();
        let shown = [
            self.shown().columns_reading(),
            self.card(selected).is_some_and(|c| self.development_reading(Development::lookup_key(c))),
            self.rereading(selected),
            self.palette.as_ref().is_some_and(|p| p.remote_pending),
            self.editables_of(selected).is_some_and(Editables::reading),
        ];
        let mut loading: Vec<String> = self.lists.iter().filter(|(_, l)| l.loading).map(|(id, _)| id.clone()).collect();
        loading.sort_unstable();
        (shown, loading, self.members_seq)
    }

    pub fn development_reading(&self, issue: &str) -> bool {
        self.development_asked.contains(issue)
    }

    pub fn toggle_development_items(&mut self, issue: &str, kind: DevelopmentKind) {
        let Some(p) = self.development.get_mut(issue) else { return };
        p.expanded = (p.expanded != Some(kind)).then_some(kind);
        if p.expanded.is_some() {
            self.request_development_items(issue, kind);
        }
    }

    fn request_development_items(&mut self, issue: &str, kind: DevelopmentKind) {
        let Some(p) = self.development.get_mut(issue) else { return };
        if p.items.get(&kind).is_some_and(|reading| {
            reading.reading || (reading.answer.as_ref().is_some_and(Result::is_ok) && self.now - reading.asked < DEVELOPMENT_KEPT)
        }) {
            return;
        }
        let Some(providers) = p.jira.as_ref().and_then(|r| r.as_ref().ok()).and_then(|d| d.providers.get(&kind)) else { return };
        self.development_req += 1;
        let req = self.development_req;
        // The last list stays till the new one comes; a failure doesn't (the loader says it's read).
        let answer = p.items.remove(&kind).and_then(|r| r.answer).filter(Result::is_ok);
        p.items.insert(kind, DevelopmentReading { req, asked: self.now, answer, reading: true });
        self.engine.send(Cmd::DevelopmentItems { issue: issue.to_owned(), kind, req, providers: providers.clone() });
    }

    /// Refreshes the open card's development data and returns the time of its next lookup.
    pub fn development_tick(&mut self) -> Option<f64> {
        // Another card shown (or none): the lookup still waiting for the one left never runs.
        let current_issue = self.selected.as_deref().and_then(|k| self.card(k)).map(Development::lookup_key);
        if self.development_waiting.is_some() && self.development_waiting.as_deref() != current_issue {
            let issue = current_issue.map(str::to_owned);
            self.development_waiting = None;
            self.engine.send(Cmd::KeepDevelopment { issue });
        }
        let c = self.selected.as_deref().and_then(|k| self.card(k)).filter(|c| is_issue_id(&c.id) || !c.project_key.is_empty())?;
        let lookup = Development::lookup_key(c);
        if let Some(p) = self.development.get(lookup).filter(|p| self.now - p.asked < DEVELOPMENT_KEPT) {
            return Some(p.asked + DEVELOPMENT_KEPT).filter(|at| at.is_finite()); // the demo's never expire
        }
        if self.development_reading(lookup) {
            return None;
        }
        let (issue, key, project, summary) = (lookup.to_owned(), c.key.clone(), c.project_key.clone(), c.summary.clone());
        let p = self.development.entry(issue.clone()).or_default();
        p.asked = self.now;
        p.jira_reading = is_issue_id(&issue); // the only ones the engine asks Jira about
        self.development_waiting = Some(issue.clone());
        self.development_asked.insert(issue.clone());
        self.engine.send(Cmd::Development { issue, key, project, summary });
        Some(self.now + DEVELOPMENT_KEPT)
    }

    pub fn open_in_browser(&mut self, tx: &mut Tx) {
        if let Some(key) = self.selected.as_deref() {
            self.open_in_browser_for(key, tx);
        }
    }

    pub fn open_in_t3(&mut self, key: &str, issue: &str) {
        if self.t3_launching || self.cfg.is_none() || !self.context_holds(key, issue) {
            return;
        }
        self.t3_launching = true;
        self.engine.send(Cmd::StartT3Thread { key: key.to_owned(), issue: issue.to_owned() });
    }

    pub fn open_in_browser_for(&self, key: &str, tx: &mut Tx) {
        if let Some(cfg) = &self.cfg {
            let _ = tx.open_url(&cfg.browse_url(key));
        }
    }

    /// Says a write of ours was lost (filters, openings): shown over any other failure (which
    /// comes back after it), its full time. Another such warning on screen: it waits its turn,
    /// unless `now` (the one that stops a closing): then that one comes back after.
    pub fn warn_lost(&mut self, text: &str, now: bool) {
        match self.toast.take().filter(|t| t.live(self.now)) {
            Some(t) if t.keep && now => self.queued.push_front(Queued { text: t.text, error: true, keep: true, must: true }),
            Some(t) if t.keep => {
                self.toast = Some(t);
                self.queued.push_back(Queued { text: text.to_owned(), error: true, keep: true, must: true });
                return;
            }
            Some(t) if t.must => self.queued.push_front(Queued { text: t.text, error: t.error, keep: false, must: true }),
            _ => {}
        }
        self.show(Queued { text: text.to_owned(), error: true, keep: true, must: true });
    }

    /// The toast's time is up (or there's none): the next one waiting, if any, takes its
    /// place. Whether anything changed.
    pub fn toast_done(&mut self) -> bool {
        let had = self.toast.take().is_some();
        match self.queued.pop_front() {
            Some(q) => {
                self.show(q);
                true
            }
            None => had,
        }
    }

    /// Shows `text` for a few seconds. Failures show one after another, in order, each its full
    /// time; news never hides one.
    pub fn toast(&mut self, text: String, error: bool) {
        self.toast_as(text, error, error);
    }

    /// [`App::toast`] for news that must be seen too (how a batch of changes went): behind a
    /// failure on screen it waits its turn instead of being dropped.
    pub fn toast_always(&mut self, text: String, error: bool) {
        self.toast_as(text, error, true);
    }

    /// `waits`: must be seen ([`Toast::must`]): behind another on screen, it's shown after it
    /// (else dropped).
    fn toast_as(&mut self, text: String, error: bool, waits: bool) {
        let this = Queued { text, error, keep: false, must: waits };
        // A failure (or a batch's summary) on screen stays its time: another waits its turn,
        // news is dropped.
        if self.toast.as_ref().is_some_and(|t| t.live(self.now) && t.must) {
            if waits {
                self.queued.push_back(this);
            }
            return;
        }
        // Failures still waiting (the warning's time just ran out) go first, in order; news
        // never goes ahead of them.
        match self.queued.pop_front() {
            Some(first) => {
                if waits {
                    self.queued.push_back(this);
                }
                self.show(first);
            }
            None => self.show(this),
        }
    }

    fn show(&mut self, q: Queued) {
        let Queued { text, error, keep, must } = q;
        // Its time starts when it shows (see `poll`).
        self.toast = Some(Toast { text, error, until: f64::INFINITY, keep, must, said: false });
    }

    pub fn submit_signin(&mut self) {
        let Some(f) = self.signin.as_mut().filter(|f| !f.busy) else { return };
        // `Config::base_url` accepts `acme`, `acme.atlassian.net` or a URL.
        let (site, email, token) = (f.site.text.trim().to_owned(), f.email.text.trim().to_owned(), f.token.text.trim().to_owned());
        if site.is_empty() || email.is_empty() || token.is_empty() {
            f.error = Some("Preencha o site, o e-mail e o token.".into());
            return;
        }
        f.busy = true;
        f.error = None;
        self.engine.send(Cmd::SignIn(Config::new(site, email, token)));
    }

    // -----------------------------------------------------------------------------------------
    // Palette

    pub fn open_palette(&mut self, initial: &str) {
        let mut input = TextEdit::new(initial);
        input.focused = true;
        self.menu = None;
        self.help = false;
        self.palette = Some(Palette {
            input,
            sel: 0,
            seq: 0,
            local_seq: 0,
            choose: false,
            local: Vec::new(),
            remote: Vec::new(),
            previous: Vec::new(),
            remote_pending: false,
            remote_due: 0.0,
            remote_sent: false,
            remote_error: None,
        });
        self.palette_changed(self.now);
    }

    /// Searches the cache at once and schedules Jira's search for when typing pauses.
    pub fn palette_changed(&mut self, clock: f64) {
        self.search_seq += 1;
        let seq = self.search_seq;
        let Some(p) = self.palette.as_mut() else { return };
        let q = p.input.text.trim().to_owned();
        let search = !q.is_empty() && !q.starts_with(':');
        if search {
            p.previous = p.cards(true).map(|(c, _)| c.clone()).collect();
        } else {
            p.previous.clear();
        }
        p.seq = seq;
        p.sel = 0;
        p.choose = false;
        p.remote.clear();
        p.remote_error = None;
        if !search {
            p.local.clear();
            p.local_seq = seq;
            p.remote_pending = false;
            return;
        }
        self.engine.send(Cmd::Local { seq, query: q.clone() });
        // Jira's full-text search is slow; wait until typing pauses (see `poll`).
        p.remote_pending = q.chars().count() >= 3;
        p.remote_sent = false;
        p.remote_due = clock + 0.28;
    }

    pub fn palette_items(&self, show_previous: bool) -> Vec<PaletteItem> {
        let Some(p) = self.palette.as_ref() else { return Vec::new() };
        let q = p.input.text.trim();
        let ql = q.to_lowercase();
        let mut out = Vec::new();
        if let Some(jql) = q.strip_prefix(':') {
            if !jql.trim().is_empty() {
                out.push(PaletteItem::Jql(jql.trim().to_owned()));
            }
            return out;
        }
        if looks_like_key(q) {
            out.push(PaletteItem::Open(q.to_uppercase()));
        }
        // Each as the window shows it now (a newer reading, a change of ours), wherever it came from.
        let shown = |c: &Card| Box::new(self.card(&c.key).unwrap_or(c).clone());
        out.extend(p.cards(show_previous).map(|(c, previous)| {
            if previous { PaletteItem::Previous(shown(c)) } else { PaletteItem::Card(shown(c)) }
        }));
        if q.is_empty() {
            out.extend(self.seen.iter().take(8).map(|c| PaletteItem::Card(shown(c))));
        }
        for v in &self.views {
            if q.is_empty() || v.title.to_lowercase().contains(&ql) {
                out.push(PaletteItem::View(v.id.clone()));
            }
        }
        for a in ACTIONS {
            if !q.is_empty() && a.label().to_lowercase().contains(&ql) {
                out.push(PaletteItem::Action(a));
            }
        }
        out
    }

    /// Enter in the palette: the highlighted item, once the cache has answered what's typed.
    pub fn palette_submit(&mut self, i: usize, tx: &mut Tx) {
        match self.palette.as_mut() {
            // A typed key always comes first, so it needs no answer to wait for.
            Some(p) if p.local_seq != p.seq && !looks_like_key(p.input.text.trim()) => p.choose = true,
            Some(_) => self.palette_choose(i, tx),
            None => {}
        }
    }

    pub fn palette_choose(&mut self, i: usize, tx: &mut Tx) {
        let items = self.palette_items(false);
        // The item lit: the last, when the list shrank under the one chosen (as drawn).
        let i = i.min(items.len().saturating_sub(1));
        if let Some(item) = items.into_iter().nth(i) {
            self.palette_open(item, tx);
        }
    }

    /// Opens `item`: the one clicked, whatever the list shows by the time the click lands.
    pub fn palette_open(&mut self, item: PaletteItem, tx: &mut Tx) {
        if matches!(item, PaletteItem::Previous(_)) {
            return;
        }
        self.palette = None;
        match item {
            PaletteItem::Open(k) => self.open_key(&k, tx),
            PaletteItem::Card(c) => self.open_key(&c.key, tx),
            PaletteItem::View(id) => self.open_view(&id, tx),
            PaletteItem::Jql(jql) => self.run_jql(jql, tx),
            PaletteItem::Action(a) => self.act(a, tx),
            PaletteItem::Previous(_) => {}
        }
    }

    pub fn run_jql(&mut self, jql: String, tx: &mut Tx) {
        self.jql_seq += 1;
        self.search_title = format!("JQL: {}", jql.chars().take(40).collect::<String>());
        self.rebuild_views();
        let l = self.lists.entry("search".into()).or_default();
        l.loading = true;
        l.error = None;
        if l.jql != jql {
            l.jql.clone_from(&jql);
            l.fetched_ms = 0;
            // Another query's cards under the new one's title: already faded, as when the
            // search is opened from another list (`open_view`).
            self.opening = true;
        }
        let reconcile = self.reconcile();
        self.search_stale = false; // asked now, as it is
        if let Some(l) = self.lists.get_mut("search") {
            l.reconciled.clone_from(&reconcile);
        }
        self.engine.send(Cmd::Jql { seq: self.jql_seq, jql, reconcile });
        self.open_view("search", tx);
    }

    pub fn act(&mut self, a: Action, tx: &mut Tx) {
        match a {
            Action::Refresh => {
                self.refresh();
                // The open card's fields too (sprints that couldn't be read, say).
                if let Some(key) = self.selected.clone() {
                    self.editables_stale(&key);
                }
            }
            Action::UseSystemTheme => self.set_invert(false),
            Action::InvertSystemTheme => self.set_invert(true),
            Action::Themes => self.open_themes(),
            Action::Help => self.help = !self.help,
            Action::SignOut => {
                self.engine.sign_out();
                self.signing_out += 1;
                self.signin = Some(SignIn::new(self.cfg.as_ref()));
                self.cfg = None;
                self.reset_account();
                self.held_capture = None;
                tx.instant();
            }
        }
    }

    /// Asks Jira once typing has paused. Called from `poll`.
    pub fn palette_tick(&mut self, now: f64, tx: &mut Tx) {
        let Some(p) = self.palette.as_mut() else { return };
        if !p.remote_pending || p.remote_sent {
            return;
        }
        if now >= p.remote_due {
            p.remote_sent = true;
            self.engine.send(Cmd::Remote { seq: p.seq, query: p.input.text.trim().to_owned() });
        } else {
            tx.wake_at(p.remote_due);
        }
    }

    // -----------------------------------------------------------------------------------------
    // Engine events

    /// Shows `card` wherever it appears (lists, "Abertos aqui"; the open detail's header reads
    /// [`App::card`]), regrouping the open list when one of its cards changed.
    fn put_card(&mut self, card: &Card) {
        if self.spread(card) {
            self.rebuild_rows();
        }
    }

    /// [`App::put_card`] without regrouping: true when the open list needs it.
    fn spread(&mut self, card: &Card) -> bool {
        let mut moved = false;
        self.inbox_touched(card);
        // The selected card turns out to be under another key now: the selection (and its
        // opening) follows the issue, and its detail is asked for under the new key. The editor
        // stays as it is: it's the same issue's.
        if let Some(old) = self.selected.clone().filter(|k| *k != card.key && !card.id.is_empty() && self.meant(k).is_some_and(|c| c.same_issue(card))) {
            self.selected = Some(card.key.clone());
            if let Some(at) = self.opened.remove(&old) {
                let o = self.opened.entry(card.key.clone()).or_insert(at);
                *o = (*o).max(at);
            }
            if self.awaited.remove(&old) {
                self.awaited.insert(card.key.clone());
            }
            self.detail_loading.remove(&old);
            self.detail_loading.insert(card.key.clone());
            self.send_detail(card.key.clone(), card.id.clone(), Need::Show);
            moved = true;
        }
        for (id, l) in &mut self.lists {
            // By issue: a card moved to another key is replaced where it stood under the old one,
            // and another issue under its key is left alone.
            for c in l.cards.iter_mut().filter(|c| c.same_issue(card)) {
                moved |= id == &self.current && c != card;
                *c = card.clone();
            }
        }
        self.spread_seen(card);
        moved
    }

    fn spread_seen(&mut self, card: &Card) {
        // "Abertos aqui" by issue: a card moved to another key takes its opening along; another
        // issue that took a key opened here replaces nothing.
        if let Some(c) = self.seen.iter_mut().find(|c| c.same_issue(card)) {
            if c.key != card.key {
                // The latest opening stands (it may be one under the new key already).
                if let Some(o) = self.opened.remove(&c.key) {
                    let at = self.opened.entry(card.key.clone()).or_insert(o);
                    *at = (*at).max(o);
                }
                // An unsent comment kept under the old key (its id unknown back then) joins the
                // issue's: in the editor, if the card is open (ahead of anything typed there
                // meanwhile), else under its id.
                if let Some(d) = self.drafts.remove(&c.key) {
                    if self.selected.as_ref() == Some(&card.key) {
                        self.composer = TextEdit::new(joined(d, &self.composer.text));
                    } else if !card.id.is_empty() {
                        self.drafts.entry(format!("#{}", card.id)).or_insert(d);
                    } else {
                        self.drafts.insert(c.key.clone(), d);
                    }
                }
            }
            *c = card.clone();
        }
    }

    /// Unique, identified updates can share one pass over the lists. A row without an id takes
    /// the first update under its key. After that it has the update's id and won't match again.
    fn spread_distinct<'a>(
        &mut self,
        updates: impl Clone + ExactSizeIterator<Item = &'a Card>,
        replacing: Option<(&str, &[Card])>,
    ) -> Option<bool> {
        let mut ids = HashMap::with_capacity(updates.len());
        for card in updates.clone() {
            if card.id.is_empty() || ids.insert(card.id.as_str(), card).is_some() {
                return None;
            }
        }
        if let Some(key) = self.selected.as_deref() {
            // Selection follows a move before that update touches the lists. If any copy under
            // the selected key could make it follow, keep the per-card order. A copy arriving
            // at this key during propagation can't move again: each id occurs only once.
            let moves = |c: &Card| c.key == key && ids.get(c.id.as_str()).is_some_and(|new| new.key != key);
            if self.card(key).is_some_and(moves)
                || self.lists.values().any(|l| l.cards.iter().any(moves))
                || self.seen.iter().any(moves)
                || replacing.is_some_and(|(_, cards)| cards.iter().any(moves))
            {
                return None;
            }
        }
        let mut moved = false;
        let mut keys = None;
        let mut replacement = |c: &Card| {
            if c.id.is_empty() {
                keys.get_or_insert_with(|| {
                    let mut keys = HashMap::with_capacity(updates.len());
                    for card in updates.clone() {
                        keys.entry(card.key.as_str()).or_insert(card);
                    }
                    keys
                })
                .get(c.key.as_str())
                .copied()
            } else {
                ids.get(c.id.as_str()).copied()
            }
        };
        // The incoming list is installed after this pass. Only borrow its updates if they
        // already match the copies it will install, including any duplicates in the answer.
        if replacing.is_some_and(|(_, cards)| {
            cards.iter().any(|c| replacement(c).is_some_and(|new| !std::ptr::eq(new, c) && new != c))
        }) {
            return None;
        }
        // With selection fixed, the list writes are independent of the inbox and editor.
        for (id, list) in &mut self.lists {
            if replacing.is_some_and(|(replaced, _)| replaced == id) {
                continue;
            }
            for c in &mut list.cards {
                if let Some(new) = replacement(c).filter(|&new| new != c) {
                    moved |= id == &self.current;
                    c.clone_from(new);
                }
            }
        }
        for card in updates {
            self.inbox_touched(card);
            self.spread_seen(card);
        }
        Some(moved)
    }

    fn spread_all<'a, T>(&mut self, fresh: &'a [T], card: impl Copy + Fn(&'a T) -> &'a Card) -> bool {
        if fresh.len() < INDEX_BATCH_MIN {
            return fresh.iter().map(card).fold(false, |moved, c| self.spread(c) | moved);
        }
        if let Some(moved) = self.spread_distinct(fresh.iter().map(card), None) {
            return moved;
        }
        // Keep an exceptional update in order without returning the entire batch to scans.
        let (earlier, later) = fresh.split_at(fresh.len() / 2);
        self.spread_all(earlier, card) | self.spread_all(later, card)
    }

    fn replace_list(&mut self, id: &str, cards: Vec<Card>, fresh: &[usize]) -> bool {
        if fresh.len() >= INDEX_BATCH_MIN
            && let Some(moved) = self.spread_distinct(fresh.iter().map(|&i| &cards[i]), Some((id, &cards)))
        {
            self.lists.get_mut(id).expect("list being refreshed").cards = cards;
            return moved;
        }
        let updates: Vec<_> = fresh.iter().map(|&i| cards[i].clone()).collect();
        self.lists.get_mut(id).expect("list being refreshed").cards = cards;
        self.spread_all(&updates, |c| c)
    }

    /// A card opened before the window had it, arrived: into "Abertos aqui" where its opening
    /// goes (after the ones opened since).
    fn seen_arrived(&mut self, key: &str) {
        if let Some(c) = self.card(key).cloned() {
            self.seen_arrived_as(key, c);
        }
    }

    /// [`Self::seen_arrived`], `key` being card `c` (maybe under a new key).
    fn seen_arrived_as(&mut self, key: &str, c: Card) {
        let Some(&at) = self.opened.get(key) else { return };
        if !self.awaited.remove(key) {
            return;
        }
        self.seen.retain(|x| !x.same_issue(&c) && x.key != key);
        let pos = self.seen.iter().take_while(|c| self.opened.get(&c.key).is_some_and(|&o| o > at)).count();
        self.seen.insert(pos, c);
        self.seen.truncate(30);
        self.seen_to_list();
    }

    /// "Abertos aqui", if loaded, as `seen` now is. On screen, the cards already there keep their
    /// places (j/k walk it: opening one never moves it under the cursor) and new ones go in
    /// where `seen` has them; it's in `seen`'s order again the next time it opens.
    fn seen_to_list(&mut self) {
        let Some(l) = self.lists.get_mut("seen") else { return };
        if self.current != "seen" {
            l.cards = self.seen.clone();
            return;
        }
        // By issue: one still there takes `seen`'s copy (its key may have changed).
        l.cards.retain(|x| self.seen.iter().any(|c| c.same_issue(x)));
        for (i, c) in self.seen.iter().enumerate() {
            match l.cards.iter_mut().find(|x| x.same_issue(c)) {
                Some(x) => *x = c.clone(),
                None => l.cards.insert(i.min(l.cards.len()), c.clone()),
            }
        }
        self.rebuild_rows();
    }

    /// Records `card` if it's the newest version seen, and returns what to show for it — the
    /// newest version, with a change of ours on top until it's settled — and whether that differs
    /// from what the other places showing the card have (a newer version, or our change settled).
    /// `settles`: the change whose refetch read this card, after Jira accepted it: the truth.
    fn settle(&mut self, card: Card, settles: Option<u64>, from: Source, stable_key: bool) -> (Card, bool) {
        let (key, id) = (card.key.clone(), card.id.clone());
        let out = self.settle_card(card, settles, from, stable_key);
        // Any reading may be the first to tell which issue a card opened before the window had it
        // is (a list, before its detail — which may never come): its opening is recorded then.
        if !id.is_empty() && out.0.id == id && self.awaited.contains(&key) {
            self.engine.send(Cmd::Identified { key: key.clone(), now_key: out.0.key.clone(), id });
            self.identified.push((key, out.0.key.clone()));
        }
        out
    }

    /// [`Self::settle`], but for the opening a reading may complete.
    fn settle_card(&mut self, mut card: Card, settles: Option<u64>, from: Source, stable_key: bool) -> (Card, bool) {
        // Any reading may be the first to tell the selected card's id (a list, before its detail):
        // its comments kept apart by id join the editor then.
        if self.selected.as_ref() == Some(&card.key) && !card.id.is_empty() {
            self.pull_drafts(&card.key, &card.id);
        }
        // A copy of the same version cached before ids were kept takes them from the one known.
        if let Some(k) = self.known.get(&card.key) {
            card.fill_ids(k);
        }
        // The first reading of an issue under a new key (it moved): what was known of it under the
        // old one goes, and the places still showing it there take this one (found by id even
        // when another issue has the old key by now).
        let mut moved = false;
        if !stable_key && !card.id.is_empty() {
            // A late reading from before the issue moved (a newer version is known under its new
            // key): the newer one stands, and the old key goes nowhere.
            if let Some(newer) = self.known.values().find(|c| c.id == card.id && c.key != card.key && c.updated_ms > card.updated_ms) {
                return (newer.clone(), false);
            }
            if self.known.get(&card.key).is_none_or(|k| !k.same_issue(&card))
                && let Some(old) = self.known.iter().find(|(k, c)| **k != card.key && c.id == card.id).map(|(k, _)| k.clone())
            {
                self.known.remove(&old);
                moved = true;
            }
            // Copies still under another key (any reading, the same version included) take this one.
            let elsewhere = |c: &Card| c.id == card.id && c.key != card.key;
            moved |= self.seen.iter().any(elsewhere) || self.lists.values().any(|l| l.cards.iter().any(elsewhere));
        }
        let (newest, mut advanced) = match self.known.get_mut(&card.key) {
            // Another issue took the key since this copy was read: the copy stands as it is, of
            // its own issue, and changes nothing shown for the other.
            Some(k) if !k.same_issue(&card) && (k.updated_ms > card.updated_ms || (from == Source::Cache && k.updated_ms == card.updated_ms)) => return (card, false),
            Some(k) if k.updated_ms > card.updated_ms || (from == Source::Cache && k.updated_ms == card.updated_ms) => {
                // The same version may know ids the one known lacks (another window got them);
                // any version, the issue's own.
                let filled = k.fill_ids(&card);
                (k.clone(), filled || moved)
            }
            Some(k) if k.updated_ms == card.updated_ms && *k == card => (card, moved),
            had => {
                let advanced = moved || had.is_some();
                self.known.insert(card.key.clone(), card.clone());
                (card, advanced)
            }
        };
        // The refetch of a confirmed change under the one on top: that one (and any under it) is in
        // this reading, so a refusal of the top one falls back to what Jira has, not to it.
        if let Some(id) = settles
            && let Some(p) = self.pending.get_mut(&newest.key)
        {
            let mut link = p;
            loop {
                match link.prior {
                    Some(ref prior) if prior.id == id => {
                        link.prior = None;
                        break;
                    }
                    Some(ref mut prior) => link = prior,
                    None => break,
                }
            }
        }
        let key = newest.key.clone();
        // Not over another issue the key names by now: the change waits for its own refetch.
        let Some(p) = self.pending.get_mut(&key).filter(|p| p.before.same_issue(&newest)) else { return (newest, advanced) };
        let shown = if p.confirmed && settles == Some(p.id) {
            // This change's own refetch: Jira's word on it and everything under it.
            self.pending.remove(&key);
            advanced = true;
            newest
        } else {
            // Ours stays on top of the newest reading; the rest of it shows.
            let shown = p.over(&newest);
            advanced = shown != p.shown;
            p.shown = shown.clone();
            shown
        };
        (shown, advanced)
    }

    /// Keeps a detail unless the body here is newer. `d.card` stays the version of its body; the
    /// card itself is settled against the newest version seen (an answer from the cache can race
    /// a list refresh) and shown everywhere.
    pub fn keep_detail(&mut self, mut d: Detail, settles: Option<u64>, from: Source) -> bool {
        let key = d.card.key.clone();
        if let Some(k) = self.known.get(&key) {
            d.card.fill_ids(k);
        }
        // The cache's body of the same version may be older than the one here (read from Jira).
        // Of another issue under the key (it passed on), the one updated later holds it now.
        let older = self.details.get(&key).is_some_and(|have| d.card.updated_ms < have.card.updated_ms || (from == Source::Cache && d.card.updated_ms == have.card.updated_ms));
        let same = self.details.get(&key).is_none_or(|have| have.card.same_issue(&d.card));
        // The children join by when their searches started, whichever body is kept; another
        // issue's lend nothing.
        if let Some(have) = self.details.get_mut(&key).filter(|_| same) {
            have.join_children(&d);
            if !older {
                d.children_from(have);
            }
        }
        let (card, advanced) = self.settle(d.card.clone(), settles, from, false);
        if older {
            if advanced {
                self.put_card(&card);
            }
            return false;
        }
        self.detail_order.retain(|k| k != &key);
        self.detail_order.push_back(key.clone());
        self.details.insert(key, d);
        self.put_card(&card);
        while self.detail_order.len() > DETAILS_KEPT {
            if let Some(old) = self.detail_order.pop_front()
                && self.selected.as_ref() != Some(&old)
            {
                self.details.remove(&old);
            }
        }
        true
    }

    /// Settles a list's answer: the cards to show, and those every other place must now show.
    fn settle_all(&mut self, cards: Result<Vec<Card>, String>, from: Source) -> (Result<Vec<Card>, String>, Vec<usize>) {
        let mut fresh = Vec::new();
        let cards = cards.map(|mut cards| {
            // Read before they were deleted here, answered after.
            cards.retain(|c| !self.is_deleted(c));
            let stable = self.stable_keys(&cards);
            cards
                .into_iter()
                .enumerate()
                .map(|(i, c)| {
                    let (shown, advanced) = self.settle(c, None, from, stable.get(i) == Some(&true));
                    if advanced {
                        fresh.push(i);
                    }
                    shown
                })
                .collect()
        });
        (cards, fresh)
    }

    /// Prove which ids stay under a single key throughout settling. Lists and seen don't change
    /// in this phase, and known can only get an id from the batch or from the same key.
    fn stable_keys(&self, cards: &[Card]) -> Vec<bool> {
        if cards.len() < INDEX_BATCH_MIN {
            return Vec::new();
        }
        let mut keys = HashMap::with_capacity(cards.len());
        for c in cards.iter().filter(|c| !c.id.is_empty()) {
            let key = keys.entry(c.id.as_str()).or_insert(Some(c.key.as_str()));
            if *key != Some(c.key.as_str()) {
                *key = None;
            }
        }
        for c in self.known.values().chain(&self.seen).chain(self.lists.values().flat_map(|l| &l.cards)) {
            if let Some(key) = keys.get_mut(c.id.as_str())
                && *key != Some(c.key.as_str())
            {
                *key = None;
            }
        }
        cards.iter().map(|c| keys.get(c.id.as_str()) == Some(&Some(c.key.as_str()))).collect()
    }

    /// Full readings of cards outside a list: the newer versions go everywhere.
    fn take_newer(&mut self, cards: Result<Vec<Card>, String>, from: Source) -> Result<Vec<Card>, String> {
        let (cards, fresh) = self.settle_all(cards, from);
        let Ok(cards) = cards else { return cards };
        if self.spread_all(&fresh, |&i| &cards[i]) {
            self.rebuild_rows();
        }
        Ok(cards)
    }

    /// Forgets everything that belonged to the signed-in account.
    fn reset_account(&mut self) {
        self.bulk = Bulk::default();
        // An editor and the fields read belong to the account's cards.
        self.editing = None;
        self.deleting = None; // the issue's id is another site's, or another account's
        self.deleted.clear();
        self.editables.clear();
        self.edit_rest = None;
        self.me = None;
        self.booted = false;
        self.lists.clear();
        self.changed.clear(); // cards of another site
        self.changed_unknown.clear();
        self.issue_ids.clear();
        self.rows.clear();
        self.filtered_card_indices.clear();
        self.collapsed_groups.clear();
        self.collapsed_sidebar_sections.clear();
        self.filter_choices = Default::default();
        self.rows_version += 1;
        self.selected = None;
        self.details.clear();
        self.detail_order.clear();
        self.detail_loading.clear();
        self.detail_asked.clear();
        self.detail_error.clear();
        self.t3_launching = false;
        self.transitions.clear();
        self.boards.clear();
        self.boards_live.clear();
        self.boards_read.clear();
        self.reset_board();
        self.development.clear();
        self.close_pr(); // read for the account's card
        self.development_waiting = None;
        self.development_asked.clear();
        self.capture = None;
        self.fields_form = None;
        self.fields_waiting.clear();
        self.capture_project = None;
        self.status_asked.clear();
        self.advancing.clear();
        self.walk_to.clear();
        self.walk_unsettled.clear();
        self.walked.clear();
        self.pending.clear();
        self.refetch_failed.clear();
        self.refetches_failed.clear();
        self.unconfirmed_notice = None;
        self.known.clear();
        self.opened.clear();
        self.awaited.clear();
        self.drafts.clear();
        self.composer = TextEdit::new("");
        self.sending.clear();
        self.sent_to.clear();
        self.posted.clear();
        self.menu = None;
        self.current = INBOX.into();
        self.reset_inbox();
        self.palette = None;
        self.projects.clear();
        self.projects_at = 0;
        self.filters.clear();
        self.seen.clear();
        self.search_title.clear();
        self.list_filters.clear();
        self.filters_slug = None;
        self.filters_unsaved = false;
        self.filters_ready = false;
        self.filters_account += 1;
        // It may name a card of the account that left; a lost filters change stays until read.
        self.queued.retain(|q| q.keep);
        // Said this frame about the account left: not said again (see `say`).
        if let Some(s) = self.said.as_mut() {
            s.retract |= s.notice.take().is_some() || s.toasts.iter().any(|t| !t.keep);
            s.toasts.retain(|t| t.keep);
        }
        if !self.toast.as_ref().is_some_and(|t| t.keep && t.live(self.now)) {
            self.toast = None;
        }
        self.rebuild_views();
    }

    /// Handles everything the engine has said since the last frame. True when the view changed.
    pub fn absorb(&mut self, tx: &mut Tx) -> bool {
        // A menu up since a right-click waits on its card: that card opens without its menu.
        if self.menu.is_some() {
            self.reopen_menu = false;
        }
        let events = self.engine.drain();
        if events.is_empty() {
            return false;
        }
        for ev in events {
            // Signed out: only the sign-in flow and other processes still have a say.
            if self.cfg.is_none() && !matches!(ev, Ev::Loaded(_) | Ev::Rejected { .. } | Ev::SignedIn(_) | Ev::SignedOut(_) | Ev::External(_) | Ev::FiltersNotSaved { .. } | Ev::BoardPrefs(_) | Ev::BoardPrefsNotSaved | Ev::Themes { .. } | Ev::ThemesNotSaved { .. }) {
                continue;
            }
            self.on_event(ev, tx);
            for (key, now_key) in std::mem::take(&mut self.identified) {
                if let Some(c) = self.card(&now_key).cloned() {
                    self.seen_arrived_as(&key, c);
                }
            }
        }
        self.changed_ids_known();
        true
    }

    fn on_event(&mut self, ev: Ev, tx: &mut Tx) {
        // A card change that landed (or didn't) ends the board's part in it, after the rest.
        let landed = match &ev {
            Ev::Changed { key, change: Change::Card, result, .. } => Some((key.clone(), result.is_ok())),
            _ => None,
        };
        self.handle_event(ev, tx);
        if let Some((key, ok)) = landed {
            self.move_landed(&key, ok);
        }
        self.settle_moves();
        if !self.posted.is_empty() {
            self.settle_posted();
        }
    }

    fn handle_event(&mut self, ev: Ev, tx: &mut Tx) {
        match ev {
            Ev::Loaded(Some(cfg)) => {
                tx.instant();
                self.cfg = Some(cfg);
                self.load_filters();
                self.engine.send(Cmd::Boot);
            }
            Ev::Loaded(None) => {
                tx.instant();
                self.signin = Some(SignIn::new(None));
            }
            Ev::Rejected { cfg, error } => {
                tx.instant();
                // The account: as known, else as the refused credentials were confirmed for
                // (typing starts before `/myself` answers on an empty cache).
                let refused = self.cfg.as_ref().or(cfg.as_ref());
                let site = refused.map(|c| c.base_url());
                let account = self.me.as_ref().map(|m| m.account_id.clone()).or_else(|| refused.and_then(|c| c.account_id()).map(str::to_owned));
                if let (Some(site), Some(account), Some(c)) = (site, account, self.capture.take()) {
                    self.held_capture = Some((site, account, c));
                }
                self.reset_account();
                self.cfg = None;
                let mut form = SignIn::new(cfg.as_ref());
                form.error = Some(error);
                self.signin = Some(form);
            }
            Ev::Booted { me, lists, filters, projects, capture_project, boards } => {
                tx.instant();
                self.booted = true;
                self.boards_kept(*boards);
                self.capture_project = capture_project.or(self.capture_project.take());
                self.me = me.or(self.me.take());
                self.load_filters();
                self.filters = filters;
                (self.projects_at, self.projects) = projects;
                self.rebuild_views();
                for (id, cards, at) in lists {
                    if self.lists.get(&id).is_none_or(|l| l.cards.is_empty()) {
                        let stable = self.stable_keys(&cards);
                        // A key change can make the following card settle against a different
                        // copy. Keep settling and spreading in order when that can happen.
                        let batch = cards.len() >= INDEX_BATCH_MIN && stable.iter().all(|&key| key);
                        let mut restored = Vec::with_capacity(cards.len());
                        let mut fresh = Vec::new();
                        for card in cards {
                            let (card, advanced) = self.settle(card, None, Source::Cache, batch);
                            if advanced {
                                if batch {
                                    fresh.push(restored.len());
                                } else {
                                    self.spread(&card);
                                }
                            }
                            restored.push(card);
                        }
                        self.spread_all(&fresh, |&i| &restored[i]);
                        // Read from the cache for the query the view runs now.
                        let jql = self.view(&id).map(|v| v.jql.clone()).unwrap_or_default();
                        let l = self.lists.entry(id).or_default();
                        l.cards = restored;
                        l.jql = jql;
                        l.fetched_ms = at;
                    }
                }
                let current = self.current.clone();
                self.open_view(&current, tx);
                if let Some(k) = self.pending_open.take() {
                    self.open_key(&k, tx);
                }
                // Warm the other everyday lists in the background.
                for id in ["mine", "sprint", "watching"] {
                    if id != self.current {
                        self.fetch_list(id);
                    }
                }
            }
            Ev::Fields { key, was, transition, fields, saved, visited } => self.on_fields(key, was, transition, fields, &saved, visited),
            Ev::CaptureKinds { project, kinds } => self.on_capture_kinds(project, kinds),
            Ev::CaptureFields { project, kind, fields } => self.on_capture_fields(project, kind, fields),
            Ev::CaptureParent { key, card } => self.on_capture_parent(key, card),
            Ev::Captured { draft, project, sent } => self.on_captured(draft, project, sent, tx),
            Ev::T3Thread(result) => {
                self.t3_launching = false;
                match result {
                    Ok(key) => self.toast_always(format!("Thread de {key} criada no T3 Code."), false),
                    Err(error) => self.toast_always(error, true),
                }
            }
            // Never asked, after all: asked again when that card shows (not waiting five minutes).
            Ev::DevelopmentSkipped { issue } => {
                self.development_waiting.take_if(|id| *id == issue);
                self.development_asked.remove(&issue);
                if let Some(p) = self.development.get_mut(&issue) {
                    p.asked = f64::NEG_INFINITY;
                    p.jira_reading = false;
                }
            }
            Ev::DevelopmentSummary { issue, summary } => {
                if let Some(p) = self.development.get_mut(&issue) {
                    let refreshed = summary.is_ok();
                    if let (Some(Ok(previous)), Ok(next)) = (&p.jira, &summary) {
                        p.items.retain(|kind, _| previous.providers.get(kind) == next.providers.get(kind));
                    } else if !refreshed {
                        p.items.clear();
                    }
                    p.jira = Some(summary);
                    p.jira_reading = false;
                    if refreshed && let Some(kind) = p.expanded {
                        self.request_development_items(&issue, kind);
                    }
                }
            }
            Ev::DevelopmentItems { issue, kind, req, result } => {
                if let Some(reading) = self.development.get_mut(&issue).and_then(|p| p.items.get_mut(&kind)).filter(|r| r.req == req) {
                    reading.answer = Some(result);
                    reading.reading = false;
                }
            }
            Ev::PullRequest { url, req, result } => self.pr_arrived(&url, req, result),
            Ev::PullRequestDiff { url, req, result } => self.pr_diff_arrived(&url, req, result),
            Ev::Development { issue, found } => {
                self.development_waiting.take_if(|id| *id == issue);
                self.development_asked.remove(&issue);
                if let Some(p) = self.development.get_mut(&issue) {
                    p.github = found.transpose();
                    p.jira_reading = false; // sent after the summary: none is coming any more
                }
            }
            Ev::Inbox { req, data, cached } => {
                self.inbox_arrived(req, data, cached);
                // The inbox open with nothing chosen (its cards came after the start): the first.
                if self.in_inbox()
                    && self.selected.is_none()
                    && let Some(k) = self.visible_keys().first().cloned()
                {
                    self.select(&k, false, tx);
                }
            }
            Ev::NotKept(text, read) => {
                self.toast(text, true);
                if let Some(id) = read {
                    self.inbox_read_lost(id);
                }
            }
            Ev::Me(me) => {
                self.me = Some(me);
                self.load_filters();
            }
            Ev::Filters(f) => {
                self.filters = f;
                self.rebuild_views();
                // A filter gone from Jira (deleted, or no longer a favourite): its reading counts
                // for nothing now (its answer is dropped), and its list, open, leaves for one that is.
                let gone: Vec<String> = self.lists.keys().filter(|id| id.starts_with("filter-") && self.view(id).is_none()).cloned().collect();
                for id in &gone {
                    if let Some(l) = self.lists.get_mut(id) {
                        l.loading = false;
                    }
                }
                if self.view(&self.current).is_none() {
                    self.open_view(MY_WORK, tx);
                }
                // A filter edited in Jira since: the list showing it, or reading it, runs its
                // query now (the answer to the old one is dropped, and none would come else).
                let edited: Vec<String> = self.lists.iter().filter(|(id, l)| (**id == self.current || l.loading) && self.view(id).is_some_and(|v| v.kind == ViewKind::Filter && !l.jql.is_empty() && v.jql != l.jql)).map(|(id, _)| id.clone()).collect();
                for id in &edited {
                    self.fetch_list(id);
                }
                if edited.contains(&self.current) {
                    // Its old query's cards under the edited one: already faded, as when a new
                    // search runs over the open one (`run_jql`).
                    self.opening = true;
                    self.rebuild_rows();
                }
            }
            Ev::List { id, jql, req, cards, projects } => {
                // The scope it stored is the cache's latest if its revision is: applied even when
                // the cards themselves are stale for the view.
                if let Some((rev, p)) = projects.filter(|(rev, _)| *rev > self.projects_at) {
                    self.projects_at = rev;
                    if p != self.projects {
                        self.projects = p;
                        self.rebuild_views();
                        let mut scoped = vec!["sprint", "up-for-grabs"];
                        // Todos once asked for this session: only kept from the cache at
                        // launch (never asked, `req` 0), it's read when opened, its old cards
                        // shown faded meanwhile (another query's).
                        if self.lists.get(ALL_WORK).is_some_and(|l| l.req != 0) {
                            scoped.push(ALL_WORK);
                        }
                        for other in &scoped {
                            self.fetch_list(other);
                        }
                        // The one open: its old scope's cards come in faded already, as under an
                        // edited filter.
                        if scoped.contains(&self.current.as_str()) {
                            self.opening = true;
                        }
                    }
                }
                // An answer to an older request, or to a query the view no longer runs, is stale as
                // a list; its cards were read whole all the same (and cached): newer ones count.
                if self.view(&id).is_none_or(|v| v.jql != jql) || self.lists.get(&id).is_none_or(|l| l.req != req) {
                    let _ = self.take_newer(cards, Source::Jira);
                    return;
                }
                let first_load = self.lists.get(&id).is_none_or(|l| l.cards.is_empty());
                // Another query's cards shown till now: the selection waited for this one's.
                let previous = id == self.current && self.showing_previous_query();
                // The header says it, but a menu open over the list hides it from screen readers.
                // As a failure toast: announced in turn with the others, never over one.
                if let (Err(e), true) = (&cards, id == self.current) {
                    let title = self.view(&id).map_or_else(String::new, |v| v.title.clone());
                    self.toast(format!("Não deu para atualizar {title}: {e}"), true);
                }
                let (cards, fresh) = self.settle_all(cards, Source::Jira);
                let l = self.lists.entry(id.clone()).or_default();
                l.loading = false;
                let moved = match cards {
                    Ok(cards) => {
                        l.jql = jql;
                        l.fetched_ms = (self.clock)();
                        l.error = None;
                        self.replace_list(&id, cards, &fresh)
                    }
                    Err(e) => {
                        // Another query's cards, shown till this one's came: not its answer.
                        if l.fetched_ms == 0 {
                            l.cards.clear();
                        }
                        l.error = Some(e);
                        false
                    }
                };
                if id == self.current || moved {
                    if first_load && id == self.current {
                        tx.instant();
                    }
                    self.rebuild_rows();
                    // Kept if this query has it too (as when the list opens); else the first.
                    // A card of the other query's, not in this one: not left selected.
                    let keys = self.visible_keys();
                    let stale = previous && !self.selected.as_ref().is_some_and(|k| keys.contains(k));
                    if self.selected.is_none() || stale {
                        match keys.first().cloned() {
                            Some(k) => self.select(&k, false, tx),
                            None => {
                                let prev = self.selected.take();
                                self.keep_draft(prev);
                            }
                        }
                    }
                }
                // Fetch the top of the open list ahead of clicks: opening a card should never wait.
                // A list in the background waits until it's opened (each detail is a few requests
                // of the account's budget, and switching lists drops them unstarted anyway).
                if id == self.current {
                    let keys: Vec<String> = self.lists.get(&id).map(|l| l.cards.iter().take(PREFETCH).filter(|c| !self.details.contains_key(&c.key)).map(|c| c.key.clone()).collect()).unwrap_or_default();
                    for k in keys {
                        self.ask_detail(k, Need::Prefetch);
                    }
                }
            }
            Ev::Detail { key, detail, cached, need, read } => {
                if !cached {
                    self.detail_loading.remove(&key);
                    self.detail_answered(&key, need);
                }
                match detail {
                    // Read before it was deleted here, answered after.
                    Ok(d) if self.is_deleted(&d.card) => {}
                    Ok(mut d) => {
                        // A copy from before a child of it was deleted here: Jira's word on its
                        // children (a reading from Jira has them by id already).
                        if self.forget_children(&mut d) && cached {
                            self.send_detail(key.clone(), d.card.id.clone(), Need::Refetch(0));
                        }
                        let selected = self.selected.as_ref() == Some(&key);
                        let first = selected && !self.details.contains_key(&key);
                        // Answers arrive out of order (cache, prefetch, a click); older ones are dropped.
                        let settles = match need {
                            Need::Refetch(change) if !cached => Some(change),
                            _ => None,
                        };
                        // The walk's own refetch: where Jira has the card now.
                        if settles.is_some() && self.walk_unsettled.get(&key).copied() == settles {
                            self.walk_unsettled.remove(&key);
                        }
                        // From Jira, `read` (or its first `full_children`) were just read whole; the
                        // rest are stand-ins, as the cache's (those it has whole: embedded copies
                        // have no `updated`). From the cache, all are the cache's.
                        let from = if cached { Source::Cache } else { Source::Jira };
                        let (read, newer, card) = match read {
                            Some(r) => {
                                let Read { jira, cache, card } = *r;
                                (jira, cache, card)
                            }
                            None if cached => (Vec::new(), Vec::new(), None),
                            None => (d.children[..d.full_children.min(d.children.len())].to_vec(), Vec::new(), None),
                        };
                        let mut stand_ins: Vec<Card> = d.children.iter().filter(|c| c.updated_ms > 0 && !read.iter().any(|r| r.key == c.key && r.updated_ms >= c.updated_ms)).cloned().collect();
                        stand_ins.extend(newer.into_iter().filter(|c| !d.children.iter().any(|x| x.key == c.key)));
                        // Every id read, the embedded copies' too (their cards stay as they are).
                        let embedded = d.embedded_ids.iter().map(|(k, i)| (k, i));
                        for (key, id) in std::iter::once(&d.card).chain(&d.children).chain(&read).map(|c| (&c.key, &c.id)).chain(embedded) {
                            if let Ok(id) = id.parse() {
                                self.issue_ids.insert(key.clone(), id);
                            }
                        }
                        // Asked by an old key of a moved card: Jira answered under the new one,
                        // where the detail goes; the selection and the opening follow it.
                        let now_key = d.card.key.clone();
                        // Jira's answer only: the cache's copy may still have it under the old key.
                        let reopened = (!cached && self.reopening.as_ref().is_some_and(|(k, i)| *k == key && *i == d.card.id)).then(|| d.card.clone());
                        // Only when this is the card the window had under the key (or it had none):
                        // a late answer for an issue that left the key moves nothing.
                        let expected = self.meant(&key).is_none_or(|c| c.same_issue(&d.card));
                        if now_key != key && expected {
                            self.detail_loading.remove(&key);
                            if self.selected.as_ref() == Some(&key) {
                                self.selected = Some(now_key.clone());
                            }
                            if let Some(at) = self.opened.remove(&key) {
                                let o = self.opened.entry(now_key.clone()).or_insert(at);
                                *o = (*o).max(at);
                            }
                            if self.awaited.remove(&key) {
                                self.awaited.insert(now_key.clone());
                            }
                        }
                        // The selected card's id may be news (opened by a key, or an alias, before
                        // the window knew which issue it is): once the selection is where Jira has
                        // the card, its comments kept apart join the editor.
                        if self.selected.as_ref() == Some(&now_key) {
                            self.pull_drafts(&now_key, &d.card.id);
                        }
                        // A change's own refetch reading the issue under a new key: done with it
                        // here (its settling looks under the new key).
                        if let Some(id) = settles
                            && now_key != key
                            && self.pending.get(&key).is_some_and(|p| p.confirmed && p.id == id && p.before.same_issue(&d.card))
                        {
                            self.pending.remove(&key);
                        }
                        let kept = self.keep_detail(*d, settles, from);
                        let _ = self.take_newer(Ok(read), Source::Jira);
                        let _ = self.take_newer(Ok(stand_ins), Source::Cache);
                        // Another window stored it newer meanwhile: shown, after this reading
                        // settled our change (the change is settled by its own refetch).
                        let _ = self.take_newer(Ok(card.into_iter().collect()), Source::Cache);
                        // The truth after a change (whichever body was kept): a status menu open
                        // on the card asks again about where it is now.
                        if settles.is_some() && self.status_menu_key() == Some(key.as_str()) {
                            self.settle_status_menu(&key, true);
                        }
                        if let Some(issue) = reopened {
                            self.reopening = None;
                            // Unless another menu came up since.
                            let menu = std::mem::take(&mut self.reopen_menu) && self.menu.is_none();
                            // Selected only where the window now shows that issue: never back into
                            // the other one's place.
                            if self.card(&now_key).is_some_and(|c| c.same_issue(&issue)) {
                                // A menu of something else open meanwhile stays (the card's go with it).
                                let other = self.menu.take();
                                self.select(&now_key, true, tx);
                                if self.menu.is_none() {
                                    self.menu = other.filter(|m| self.menu_stays(m));
                                }
                                // Its right-click's menu, under it now (the row may have moved).
                                if menu && self.selected.as_deref() == Some(now_key.as_str()) {
                                    self.menu = Some(Menu::Context(Target::Card { key: now_key.clone(), id: issue.id.clone() }, None));
                                }
                            } else {
                                self.toast(format!("Não deu para abrir o card que estava em {key}."), true);
                            }
                            return;
                        }
                        if !kept {
                            return;
                        }
                        if first {
                            tx.instant(); // first paint of the selected card: no fade-in from nothing
                        }
                        self.seen_arrived(&now_key);
                    }
                    Err(e) => {
                        // The card after a change, unknown: asked again with the next refresh. A change
                        // still pending stays on top meanwhile (confirmed, it holds nothing back).
                        let was = self.unconfirmed(&key);
                        if let Need::Refetch(id) = need {
                            self.refetch_failed.insert(key.clone());
                            self.refetches_failed.insert((key.clone(), id));
                        }
                        if matches!(need, Need::Refetch(_)) && self.status_menu_key() == Some(key.as_str()) {
                            self.settle_status_menu(&key, true);
                            // Its wait just came to rest on a failed refetch: told, once.
                            if !was && self.unconfirmed(&key) {
                                self.tell_unconfirmed(&key);
                            }
                        }
                        if self.reopening.as_ref().is_some_and(|(k, _)| *k == key) {
                            self.reopening = None;
                            self.reopen_menu = false;
                            self.toast(format!("Não deu para abrir o card que estava em {key}: {e}"), true);
                        }
                        self.detail_error.insert(key, e);
                    }
                }
            }
            Ev::Transitions { ref key, req, .. } | Ev::Columns { ref key, req, .. } if self.status_reqs.get(key) != Some(&req) => {}
            Ev::Transitions { key, list, .. } => match list {
                Ok(l) => {
                    self.transitions.insert(key.clone(), l);
                    self.resolve_move(&key);
                }
                Err(e) => {
                    self.moves_failed(&key);
                    // The bulk menu says which cards it couldn't read: no toast for each.
                    if !self.bulk_transitions_failed(&key) {
                        if self.status_menu_key() == Some(key.as_str()) {
                            if let Some(Menu::ChildActions { status_failed, .. }) = &mut self.menu {
                                *status_failed = true;
                            } else {
                                self.menu = None;
                            }
                        }
                        self.toast(e, true);
                    }
                }
            },
            Ev::Columns { key, status, boards, statuses, epoch, req } => {
                // Only about where the card is shown to be now.
                let project = self.card(&key).filter(|c| c.status.id == status).map(|c| c.project_key.clone());
                match project {
                    Some(_) if epoch == self.engine.boards_epoch() => {
                        self.boards_read.insert(key.clone(), epoch);
                        self.boards_live.insert(key.clone(), statuses);
                        self.boards.insert(key, boards);
                    }
                    // A board was found unusable while these were read: read them again, if the
                    // menu still waits on them.
                    Some(project) => {
                        self.boards.remove(&key);
                        self.boards_live.remove(&key);
                        if self.status_menu_key() == Some(key.as_str()) {
                            self.engine.send(Cmd::Columns { key, project, status, req });
                        }
                    }
                    None => {
                        self.boards.remove(&key);
                        self.boards_live.remove(&key);
                    }
                }
            }
            Ev::Progress { text } => self.toast(text, false),
            Ev::Walked { key, status, issue } => {
                if let Ok(id) = issue.parse() {
                    self.issue_ids.insert(key.clone(), id);
                }
                if let Some(s) = status {
                    self.walked.insert(key, (s, issue));
                }
            }
            Ev::Seen(cards) => {
                // The cards opened in this session, after anything on disk: on top, in their own
                // order. The rest is what the disk has now, in its order, in place of what an
                // earlier reading put here (a later one may have found more).
                let mut read = Vec::new();
                let cards: Vec<Card> = cards.into_iter().filter(|c| !self.is_deleted(c)).collect();
                for c in cards {
                    let (c, advanced) = self.settle(c, None, Source::Cache, false);
                    if advanced {
                        self.put_card(&c); // a newer version (another window wrote it): everywhere
                    }
                    read.push(c);
                }
                let cards = read;
                // An issue in both (moved since it was opened here) keeps its place on top, as the
                // disk has it.
                let mut fresh = cards;
                let mut seen: Vec<Card> = Vec::new();
                for c in self.seen.iter().filter(|c| self.opened.contains_key(&c.key)) {
                    match fresh.iter().position(|f| f.same_issue(c)) {
                        Some(i) => seen.push(fresh.remove(i)),
                        None => seen.push(c.clone()),
                    }
                }
                let fresh: Vec<Card> = fresh.into_iter().filter(|c| !seen.iter().any(|x| x.same_issue(c) || x.key == c.key)).collect();
                seen.extend(fresh);
                seen.truncate(30);
                self.seen = seen;
                self.seen_to_list();
            }
            Ev::FiltersNotSaved { account } => {
                self.closing = false; // stay open so the failure is seen
                let text = if account == self.filters_account {
                    "Não deu para guardar os filtros. Eles valem nesta janela, mas não serão lembrados."
                } else {
                    "Não deu para guardar a última mudança de filtros da conta anterior."
                };
                self.warn_lost(text, false);
            }
            Ev::FiltersLoaded { account, saved } => self.filters_loaded(account, saved),
            Ev::Editables { key, req, result, points, missed } => self.on_editables(&key, req, result, points, missed),
            Ev::People { seq, result } => self.on_people(seq, result),
            Ev::Deleted { key, issue, result } => self.on_deleted(&key, &issue, result),
            Ev::Changed { key, change, what, result } => {
                // A walk ("Avançar até") made no change shown here: its result leaves alone any
                // earlier one still pending, which the refetch below settles.
                let walked = change == Change::Card && self.advancing.remove(&key);
                if walked {
                    self.walk_to.remove(&key);
                }
                let made = match &change {
                    Change::Comment(made) => made.clone(),
                    Change::Card => None,
                };
                // The number of the walk's refetch: that of the status it read, else a new one.
                let mut walk_id = None;
                if change == Change::Card {
                    // Moved, or maybe (a walk may stop midway): lists ask Jira for it as it is.
                    self.search_stale |= self.current != "search";
                    self.changed.retain(|(k, _)| *k != key);
                    self.changed.push((key.clone(), (self.clock)() / 1000));
                    if self.issue_id(&key).is_none() {
                        self.changed_unknown.insert(key.clone());
                    }
                    // Its status menu, reopened while this went on, with options shown: closed, not
                    // emptied under the keyboard (focus would fall to a neighbouring option). One
                    // reopened during a walk shows none: it waits, and asks once the refetch below
                    // shows where the card is (see `Ev::Detail`).
                    if self.offers(&key) {
                        self.menu = None;
                    }
                    self.forget_status(&key);
                    // A status menu still waiting asks again once the refetch below shows where
                    // the card really is (see `Ev::Detail`).
                }
                // A comment's issue is read again by its id: the key may name another one by now.
                let mut by_id = None;
                match change {
                    Change::Comment(_) => {
                        by_id = self.sent_to.remove(&key);
                        // Only the text sent goes: one typed (or kept) since stays.
                        if let Some((slot, body)) = self.sending.remove(&key)
                            && result.is_ok()
                        {
                            for k in [&slot, &key] {
                                if self.drafts.get(k).is_some_and(|d| d.trim() == body) {
                                    self.drafts.remove(k);
                                }
                            }
                            let open = self.selected.as_ref().is_some_and(|k| *k == key || self.draft_slot(k) == slot);
                            if open && self.composer.text.trim() == body {
                                self.composer = TextEdit::new("");
                            }
                            // In the thread until a reading has it (the refetch below, mostly).
                            // Settled after the event if a reading already has it.
                            // Shown on the issue it went to.
                            if let Some(made) = made {
                                let slot = by_id.as_ref().map_or(slot, |id| format!("#{id}"));
                                self.posted.push(Posted { slot, made, body });
                            }
                        }
                    }
                    Change::Card if walked => {
                        // A walk that read the status from Jira (or had a move accepted): an earlier
                        // status change of ours says nothing anymore, that status shows; the rest
                        // stays on top until the refetch below. One that read nothing leaves all.
                        // That status goes on top like a change of ours Jira confirmed: shown
                        // everywhere until the refetch below (sent for it) answers.
                        // Not to another issue the key names by now (the walk went by id).
                        let base = self.known.get(&key).or_else(|| self.card(&key)).cloned();
                        if let Some((status, _)) = self.walked.remove(&key).filter(|(_, id)| id.is_empty() || base.as_ref().is_none_or(|b| b.id.is_empty() || b.id == *id)) {
                            let prior = self.pending.remove(&key).and_then(|p| Box::new(p).without_status());
                            if let Some(mut base) = base {
                                base.status = status.clone(); // fresher than any reading here
                                self.change_seq += 1;
                                let mut p = Pending { before: base.clone(), field: Field::Status(status), shown: base.clone(), confirmed: true, id: self.change_seq, prior };
                                p.shown = p.over(&base);
                                self.put_card(&p.shown);
                                self.pending.insert(key.clone(), p);
                                walk_id = Some(self.change_seq);
                            }
                        }
                    }
                    Change::Card => match (&result, self.pending.get_mut(&key)) {
                        (Ok(()), Some(p)) => p.confirmed = true, // shown until the refetch below lands
                        (Err(_), Some(_)) => {
                            // Didn't happen: back to the confirmed change it was made on top of, if one
                            // is still settling; else the card as Jira has it (as it was, or newer).
                            // A key read meanwhile as another issue shows that one, none of ours on it.
                            if let Some(p) = self.pending.remove(&key) {
                                let other = self.known.get(&key).filter(|k| !k.same_issue(&p.before)).cloned();
                                match (other, p.prior) {
                                    (Some(k), _) => self.put_card(&k),
                                    (None, Some(mut prior)) => {
                                        if let Some(k) = self.known.get(&key) {
                                            prior.shown = prior.over(k);
                                        }
                                        self.put_card(&prior.shown);
                                        self.pending.insert(key.clone(), *prior);
                                    }
                                    (None, None) => {
                                        let c = self.known.get(&key).filter(|k| k.updated_ms >= p.before.updated_ms).cloned().unwrap_or(p.before);
                                        self.put_card(&c);
                                    }
                                }
                            }
                        }
                        (_, None) => {}
                    },
                }
                // A change sent with others (see `bulk`): one toast for all, the list read again
                // once the last answers.
                let batch = if change == Change::Card && !walked { self.batch_answered(&key, &result) } else { None };
                // An edit's issue is read again by its id, as it went.
                if change == Change::Card && !walked && by_id.is_none() {
                    by_id = self.edit_issue(&key);
                }
                // A refusal for want of fields shows in their form instead; an edit's, in its
                // editor. Its fields, changed, are read again.
                let in_form = change == Change::Card && self.fields_answered(&key, result.as_ref().err().map(String::as_str), result.is_ok() || walk_id.is_some());
                let in_form = (change == Change::Card && !walked && self.edit_answered(&key, &result)) || in_form;
                if change == Change::Card && result.is_ok() {
                    self.editables_stale(&key);
                }
                match (batch, result) {
                    (Some(_), _) => {}
                    (None, Err(_)) if in_form => {}
                    (None, Ok(())) => self.toast(what, false),
                    (None, Err(e)) => self.toast(e, true),
                }
                // The truth after any change: refetch the card and the open list. Only a card
                // change's own refetch may settle it (0 numbers no change).
                let change = if change == Change::Card { self.pending.get(&key).map_or(0, |p| p.id) } else { 0 };
                if walked {
                    // Read nothing: a number of its own, the refetch for the change under it sent
                    // too, as before.
                    let id = walk_id.unwrap_or_else(|| {
                        self.change_seq += 1;
                        self.change_seq
                    });
                    self.walk_unsettled.insert(key.clone(), id);
                    if id != change {
                        self.ask_detail(key.clone(), Need::Refetch(id));
                    }
                }
                match by_id {
                    Some(id) => self.send_detail(key, id, Need::Refetch(change)),
                    None => self.ask_detail(key, Need::Refetch(change)),
                }
                if batch != Some(false) {
                    self.refresh();
                }
            }
            Ev::Local { seq, mut cards } => {
                cards.retain(|c| !self.is_deleted(c));
                // The cache may hold newer versions than the window (another window wrote them).
                let _ = self.take_newer(Ok(cards.clone()), Source::Cache);
                let Some(p) = self.palette.as_mut().filter(|p| p.seq == seq) else { return };
                p.local = cards;
                p.local_seq = seq;
                if !p.searching() {
                    p.previous.clear();
                }
                if std::mem::take(&mut p.choose) {
                    let sel = p.sel;
                    self.palette_choose(sel, tx);
                }
            }
            Ev::Remote { seq, cards } => {
                // Full readings, cached as the lists' are: newer versions go everywhere.
                let cards = self.take_newer(cards, Source::Jira);
                if let Some(p) = self.palette.as_mut().filter(|p| p.seq == seq) {
                    match cards {
                        Ok(c) => p.remote = c,
                        Err(e) => p.remote_error = Some(e),
                    }
                    p.remote_pending = false;
                    if !p.searching() {
                        p.previous.clear();
                    }
                }
            }
            Ev::Jql { seq, cards } => {
                if seq != self.jql_seq {
                    let _ = self.take_newer(cards, Source::Jira);
                    return;
                }
                let (cards, fresh) = self.settle_all(cards, Source::Jira);
                let failed = cards.is_err();
                // As a failure toast too: announced in turn, even with the filter menu open.
                if let (Err(e), true) = (&cards, self.current == "search") {
                    self.toast(format!("Não deu para buscar: {e}"), true);
                }
                let l = self.lists.entry("search".into()).or_default();
                l.loading = false;
                let moved = match cards {
                    Ok(c) => {
                        l.fetched_ms = (self.clock)();
                        l.error = None;
                        self.replace_list("search", c, &fresh)
                    }
                    Err(e) => {
                        if l.fetched_ms == 0 {
                            l.cards.clear();
                        }
                        l.error = Some(e);
                        false
                    }
                };
                if self.current != "search" && moved {
                    self.rebuild_rows();
                }
                if self.current == "search" {
                    self.rebuild_rows();
                    // A refresh keeps the card selected if it's still there; a failure, whatever.
                    let keys = self.visible_keys();
                    if !failed
                        && !self.selected.as_ref().is_some_and(|k| keys.contains(k))
                        && let Some(k) = keys.first().cloned()
                    {
                        self.select(&k, false, tx);
                    }
                }
            }
            Ev::External(msg) => match msg {
                Message::Open(key) if self.booted => self.open_key(&key, tx),
                Message::Open(key) => self.pending_open = Some(key),
                Message::Search(q) if self.signin.is_none() => self.open_palette(&q),
                Message::Themes => self.reload_themes(),
                Message::Search(_) | Message::Focus => {}
            },
            Ev::SignedIn(result) => match result {
                Ok((cfg, me)) => {
                    tx.instant();
                    self.reset_account();
                    if let Some((_, _, c)) = self.held_capture.take().filter(|(site, account, _)| *site == cfg.base_url() && *account == me.account_id) {
                        self.capture = Some(c.resumed());
                    }
                    self.cfg = Some(cfg);
                    self.me = Some(me);
                    self.load_filters();
                    self.signin = None;
                    self.engine.send(Cmd::Boot);
                }
                Err(e) => {
                    if let Some(s) = self.signin.as_mut() {
                        s.busy = false;
                        s.error = Some(e);
                    }
                }
            },
            Ev::SignedOut(result) => {
                self.signing_out = self.signing_out.saturating_sub(1);
                if result.is_err() {
                    self.closing = false; // stay open so the failure is seen
                }
                if let (Err(e), Some(s)) = (result, self.signin.as_mut()) {
                    s.error = Some(e);
                }
            }
            Ev::ProjectBoards { project, boards, statuses, epoch, read_at, complete } => self.boards_arrived(project, boards, statuses, (epoch, read_at), complete),
            Ev::BoardCatalog(boards) => self.board_catalog_arrived(boards),
            Ev::BoardConfig { id, board, epoch, read_at } => self.board_config_arrived(id, board, (epoch, read_at)),
            Ev::Taken { key, issue, result } => self.taken(key, &issue, result),
            Ev::BoardMembers { predicate, seq, picked, settled } => self.members_arrived(&predicate, seq, &picked, settled),
            Ev::BoardPrefs(prefs) => self.board_prefs_arrived(prefs),
            Ev::BoardPrefsNotSaved => self.toast("Não deu para guardar as preferências do quadro. Elas valem nesta janela, mas não serão lembradas.".into(), true),
            Ev::Themes { seq, catalog } => self.themes_arrived(seq, catalog),
            Ev::ThemesNotSaved { seq, why, saved } => self.themes_not_saved(seq, why, saved),
        }
    }
}

/// A comment kept apart (`kept`) ahead of what's `typed` in the editor.
fn joined(kept: String, typed: &str) -> String {
    let typed = typed.trim();
    if typed.is_empty() { kept } else { format!("{kept}\n\n{typed}") }
}

#[cfg(test)]
mod refresh_tests {
    use super::*;

    #[test]
    fn refresh_matches_per_card_propagation() {
        let mut demo = App::new(Engine::idle());
        crate::demo::load(&mut demo);
        let template = &demo.cards()[0];
        let initial: Vec<_> = (0..16)
            .map(|i| Card { key: format!("SYN-{i}"), id: i.to_string(), updated_ms: 100, ..template.clone() })
            .collect();
        for moved_selection in [false, true] {
            for from in [Source::Jira, Source::Cache] {
                let selection = &initial[usize::from(!moved_selection)];
                let fixture = || {
                    let mut app = App::new(Engine::idle());
                    app.opened = initial.iter().enumerate().map(|(i, c)| (c.key.clone(), (initial.len() - i) as u64)).collect();
                    app.seen = initial.clone();
                    app.known = initial.iter().map(|c| (c.key.clone(), c.clone())).collect();
                    app.selected = Some(selection.key.clone());
                    app.opened.insert(selection.key.clone(), initial.len() as u64 + 1);
                    app.awaited.insert(selection.key.clone());
                    app.composer = TextEdit::new("rascunho atual");
                    app.drafts.insert(initial[0].key.clone(), "rascunho antes da troca".into());
                    app.drafts.insert(format!("#{}", selection.id), "rascunho pelo id".into());
                    for view in ["mine", "watching"] {
                        let mut cards = initial.clone();
                        cards[2].id.clear();
                        cards.push(cards[2].clone());
                        app.lists.insert(view.into(), ListState { cards, ..ListState::default() });
                    }
                    app
                };
                let mut read = initial.clone();
                read.iter_mut().for_each(|c| c.updated_ms += 1);
                read[0].key = "OPS-1".into();
                let mut late = initial[0].clone();
                late.updated_ms -= 1;
                read.push(late);
                let reused = Card { id: "100".into(), updated_ms: 102, ..initial[0].clone() };
                read.push(reused);
                let mut partial = initial[3].clone();
                partial.id.clear();
                read.push(partial);

                let mut reference = fixture();
                let (shown, fresh): (Vec<_>, Vec<_>) = read.iter().cloned().map(|c| reference.settle(c, None, from, false)).unzip();
                let mut moved = false;
                for (card, fresh) in shown.iter().zip(fresh) {
                    if fresh {
                        moved |= reference.spread(card);
                    }
                }
                let mut app = fixture();
                let (cards, fresh) = app.settle_all(Ok(read), from);
                let cards = cards.unwrap();
                assert_eq!(cards, shown);
                assert_eq!(app.identified, reference.identified);
                assert_eq!(app.spread_all(&fresh, |&i| &cards[i]), moved);
                assert_eq!(app.known, reference.known);
                for (id, list) in &app.lists {
                    assert_eq!(list.cards, reference.lists[id].cards);
                }
                assert_eq!(app.selected, reference.selected);
                assert_eq!(app.awaited, reference.awaited);
                assert_eq!(app.detail_loading, reference.detail_loading);
                assert_eq!(app.opened, reference.opened);
                assert_eq!(app.seen, reference.seen);
                assert_eq!(app.drafts, reference.drafts);
                assert_eq!(app.composer.text, reference.composer.text);
            }
        }
    }
}
