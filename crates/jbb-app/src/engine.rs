//! Everything slow happens here, never on the UI thread. Workers take commands from four queues
//! and hand events back through one inbox and the window's waker:
//!
//! - the account queue (load, sign in, forget the credentials), one at a time and in order on
//!   worker 0, so a sign-out's cleanup can never land after the next sign-in;
//! - the cache search behind Ctrl K, also on worker 0, which never waits on the network;
//! - what the person just asked for, on every other worker;
//! - prefetching, on all but worker 1, so a click always finds a worker free.
//!
//! Each signed-in account is a session with its own number. Commands carry the number they
//! were sent under and are dropped unrun if it changed; events carry it too and are dropped when
//! the window takes them if it changed meanwhile. One account's work never reaches another's.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};

use crate::filters::{Edit, Saved};

mod gather;
pub use gather::{InboxData, Notices};

use jbb_core::board::{Board, BoardSummary, Step, next_step};
use jbb_core::jira::{DevelopmentItems, DevelopmentKind, DevelopmentSummary};
use jbb_core::model::{Card, Detail, Filter, Status, Transition, User, is_issue_id};
use jbb_core::store::Scope;
use jbb_core::{Client, Config, FieldIds, StateDb, Store, capture, time, views};

const WORKERS: usize = 6;

/// How many visits the account keeps an eye on, and how many cards "Abertos aqui" shows.
const VISITS_KEPT: usize = 500;
const SEEN_SHOWN: usize = 30;
/// The cache's key for the project of the last card captured.
const CAPTURE_PROJECT: &str = "capture:project";
/// See [`KeptBoards`].
const KEPT_BOARDS: &str = "board:kept";
/// Answers kept per filter, the cards updated last.
const MEMBERS_KEPT: usize = 1000;
/// Filters whose answers are kept, the ones answered last.
const FILTERS_KEPT: usize = 20;

/// Which issues (by id) a board filter picks: whether it does, and the card's `updated_ms`
/// the answer was for.
pub type Picks = HashMap<String, (bool, i64)>;

/// Each board filter's (its JQL) [`Picks`].
pub type Members = HashMap<String, Picks>;

/// The boards as last read, kept in the cache: the next start shows the board as it was (its
/// columns, the cards where its filter put them) while each is read again.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct KeptBoards {
    /// Each project's boards, with when the last reading of the whole list started, and each
    /// board with when the reading that brought it did (Unix ms).
    pub projects: HashMap<String, (i64, Vec<(i64, Board)>)>,
    /// The boards picked by hand, by id, with when they were read (Unix ms); `None`: found gone
    /// or out of reach then.
    pub picked: HashMap<u64, (i64, Option<Board>)>,
    /// Each filter's answers, with when they last came (Unix ms).
    pub members: HashMap<String, (i64, KeptPicks)>,
}

impl KeptBoards {
    /// Keeps `project`'s boards read at `read_ms` (Unix ms), whole or in part, over older
    /// readings only (another window's may be newer).
    pub fn keep_project(&mut self, project: &str, read_ms: i64, boards: &[Board], complete: bool) {
        let (listed, by) = self.projects.entry(project.to_owned()).or_default();
        if complete {
            if read_ms < *listed {
                return;
            }
            *listed = read_ms;
            // A copy read since (in part) stays, even of a board this reading didn't have yet.
            let old = std::mem::take(by);
            *by = boards.iter().map(|b| old.iter().find(|(at, o)| o.id == b.id && *at > read_ms).cloned().unwrap_or_else(|| (read_ms, b.clone()))).collect();
            by.extend(old.into_iter().filter(|(at, o)| *at > read_ms && !boards.iter().any(|b| b.id == o.id)));
        } else {
            // Only the boards it brought, each over an older copy; one new to the list only if the
            // list isn't newer (it may have left since).
            for b in boards {
                match by.iter_mut().find(|(_, o)| o.id == b.id) {
                    Some(c) if c.0 <= read_ms => *c = (read_ms, b.clone()),
                    Some(_) => {}
                    None if read_ms >= *listed => by.push((read_ms, b.clone())),
                    None => {}
                }
            }
        }
    }

    /// Keeps board `id` picked by hand as read at `read_ms` (`None`: gone or out of reach), over
    /// an older reading only.
    pub fn keep_picked(&mut self, id: u64, read_ms: i64, board: Option<Board>) {
        if self.picked.get(&id).is_none_or(|(at, _)| read_ms >= *at) {
            self.picked.insert(id, (read_ms, board));
        }
    }
}

/// A filter's answers as kept: whether it picks the issue, the card's `updated_ms` the answer
/// was for, and when its question was asked (Unix ms; a filter edited in Jira may change the
/// answer about the same version).
pub type KeptPicks = HashMap<String, (bool, i64, i64)>;

use jbb_core::jira::pause;

/// Stores the cards `found` and gives each visit known by key in `resolved` its issue's id.
fn keep_resolved(state: &mut StateDb, cache: &mut Store, found: &[Card], resolved: &[(&str, Card)], changed: &mut bool) -> jbb_core::store::Result<()> {
    if !found.is_empty() {
        cache.put_cards(found)?;
        *changed = true;
    }
    for (old, c) in resolved.iter().filter(|(_, c)| !c.id.is_empty()) {
        state.resolve(old, &c.id, &c.key)?;
        *changed = true;
    }
    Ok(())
}

/// Whether the visits were brought up to date with Jira (see [`Engine::visits_online`]), by
/// session.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Found {
    Never,
    Running(u64),
    Done(u64),
    RetryAt(u64, std::time::Instant),
}

/// The scope list `list`'s answer `cards` sets, the cache's being `known`: "mine"'s projects
/// (or, with none assigned and no scope yet, "recent"'s), as one canonical set (see
/// [`views::scope`]); other lists, and empty answers, leave it alone.
fn rescope(list: &str, cards: &[Card], known: &[String]) -> Option<Vec<String>> {
    if cards.is_empty() || !(list == "mine" || (list == "recent" && known.is_empty())) {
        return None;
    }
    Some(views::scope(cards.iter().map(|c| c.project_key.clone())))
}

/// What the cache has of each list the window opens (the built-in ones, Todos included, and the
/// favourite filters'), as `Ev::Booted` takes them: opening one shows it at once. A list whose
/// own query was never answered shows its latest answer to another (rescoped, or its JQL written
/// another way by an older version), as fetched never (0): the window shows it faded, as another
/// query's cards, till its own answer comes.
fn boot_lists(cache: &Store, projects: &[String], filters: &[Filter]) -> Vec<(String, Vec<Card>, i64)> {
    views::desktop()
        .map(|v| (v.id.to_owned(), views::jql_for(v, projects)))
        .chain(filters.iter().map(|f| (crate::state::filter_view(f), f.jql.clone())))
        .filter_map(|(view, jql)| cache.list_or_latest(&view, &jql).map(|(cards, at, exact)| (view, cards, if exact { at } else { 0 })))
        .collect()
}

/// The cards of `visits` the cache has, in their order, each issue once: a visit known by its id shows
/// that issue's newest copy; one known only by its key, the card under that key.
fn shown_visits(cache: &Store, visits: &[jbb_core::state_db::Visit]) -> Vec<Card> {
    let mut cards: Vec<Card> = Vec::new();
    for c in cache.cards_for(visits.iter().map(|v| (v.key.as_str(), v.issue_id.as_deref()))) {
        if !cards.iter().any(|x| x.same_issue(&c) || x.key == c.key) {
            cards.push(c);
        }
        if cards.len() >= SEEN_SHOWN {
            break;
        }
    }
    cards
}

/// A move Jira refused for want of fields.
#[derive(Debug, Default)]
struct Refusal {
    /// The fields it named, by id.
    bad: Vec<String>,
    /// Named setting them on the card (before the move), not by the move.
    on_edit: bool,
    /// Fields set on the card before the move was refused, by id.
    saved: Vec<String>,
    /// Jira named none: `bad` is the transition's screen, each as required as it says.
    guessed: bool,
}

/// What a walk learnt on its way, whatever its end (see `Engine::advance`).
#[derive(Default)]
struct Walk {
    /// The last status read from Jira, or that Jira accepted a move to.
    seen: Option<Status>,
    /// The card's id, once read.
    issue: String,
    /// The statuses it stood in, by id: it never goes back to one.
    visited: HashSet<String>,
    /// The move Jira refused for want of fields, and how.
    refused: Option<(Transition, Refusal)>,
}

/// What to ask for before a transition Jira refused naming fields `bad`: each on its `screen`,
/// else among the fields editing the card may set (`editable`; only there when `on_edit`: the
/// card refused them), else one only Jira's own form fills. Required, whatever the field's settings
/// say (a workflow validator may demand it), unless `guessed` (Jira named none: only the screen,
/// with the move, and one gone from it is dropped).
fn needed(mut screen: Vec<capture::Field>, mut editable: Vec<capture::Field>, bad: &[String], on_edit: bool, guessed: bool) -> Vec<Needed> {
    let take = |from: &mut Vec<capture::Field>, id: &str| from.iter().position(|f| f.id == id).map(|at| from.swap_remove(at));
    bad.iter()
        .map(|b| {
            // Refused setting it on the card: only the card's edit screen says how to.
            let on_screen = |screen: &mut Vec<capture::Field>| take(screen, b).map(|f| (f, true));
            let found = match (on_edit, guessed) {
                (true, _) => take(&mut editable, b).map(|f| (f, false)),
                (false, true) => on_screen(&mut screen),
                (false, false) => on_screen(&mut screen).or_else(|| take(&mut editable, b).map(|f| (f, false))),
            };
            let (field, screen) = match found {
                Some(found) => found,
                None => (capture::Field { id: b.clone(), name: b.clone(), input: capture::Input::Unsupported, required: !guessed, default: false }, false),
            };
            let field = if guessed { field } else { capture::Field { required: true, default: false, ..field } };
            Needed { field, screen }
        })
        .collect()
}

/// The card a write was meant for, as the window showed it: the issue (by id) and its status
/// (by id), each empty when not known.
#[derive(Clone, Debug, Default)]
pub struct Was {
    pub issue: String,
    pub status: String,
}

/// Values a transition takes along (as Jira takes them, by field id): those on its screen go
/// with it; the rest are set on the card first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fill {
    pub screen: serde_json::Map<String, serde_json::Value>,
    pub edit: serde_json::Map<String, serde_json::Value>,
}

/// A walk's step Jira refused for want of fields, taken again with them (see [`Cmd::Advance`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Resume {
    pub transition: Transition,
    pub fill: Fill,
    /// The statuses the walk stood in before the refusal, by id: it never goes back to one.
    pub visited: Vec<String>,
}

/// A field Jira asks for before taking a transition; `screen`: on the transition's own screen
/// (else set on the card first, see [`Fill`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Needed {
    pub field: capture::Field,
    pub screen: bool,
}

#[derive(Debug, Clone)]
pub enum Cmd {
    /// Read the saved credentials and start their session (the first command of the app).
    Load,
    /// Read what the cache has (identity, lists, filters), then refresh identity and filters.
    Boot,
    /// `req` numbers the request, so the window takes only the answer to the latest one.
    /// `reconcile`: ids of cards changed lately (see `Client::search_all`).
    List { id: String, jql: String, req: u64, reconcile: Vec<u64> },
    /// `id`: the issue the window shows under `key` (empty: none known). Read by it, so a key
    /// Jira has since given to another issue never opens that one.
    Detail { key: String, id: String, need: Need },
    StartT3Thread { key: String, issue: String },
    /// `req` numbers the asking (see `App::status_req`): only the latest one's answer counts.
    /// With `issue` (an id; empty: none), that issue's, whatever key it has now.
    Transitions { key: String, req: u64, issue: String },
    /// Takes `transition` of card `key`; with `was`, of that issue (by id, whatever key it has
    /// now) once Jira says it's still in that status; with `fill`, those values too.
    Transition { key: String, transition: Box<Transition>, was: Option<Box<Was>>, fill: Option<Box<Fill>> },
    /// The boards that show the card and map its current status (their columns cached per
    /// session and project).
    Columns { key: String, project: String, status: String, req: u64 },
    /// Moves the card one transition at a time until it reaches column `column` of `board` (as
    /// the menu showed it), read afresh from Jira first: if it changed since, nothing moves.
    /// `from`: the status id the window showed when the person chose, and `issue` the issue the
    /// key named then (either empty: unknown). With `resume`, the first step is the one Jira
    /// refused for want of fields, taken with them, and the walk goes on from there.
    Advance { key: String, board: Box<Board>, column: String, from: String, issue: String, resume: Option<Box<Resume>> },
    /// `issue`: the id it goes to (empty: whatever is under `key`).
    Comment { key: String, issue: String, body: String },
    Assign { key: String, issue: String, to: Option<User> },
    /// Flags card `key` (`issue`: its id, empty when not known) as an impediment, or takes the
    /// flag off (see `Client::set_flag`).
    Flag { key: String, issue: String, on: bool },
    /// Deletes issue `issue` (shown as `key`) for good, never its subtasks (see
    /// `Client::delete_issue`). Answers with an [`Ev::Deleted`].
    Delete { key: String, issue: String },
    /// The fields card `key` lets the person change, with what they hold (see `jbb_core::edit`).
    /// `issue`: its id when known, read by it (empty: by key).
    Editables { key: String, issue: String, req: u64 },
    /// Sets `field` of card `key` (`issue`: its id, empty when not known) to `to`, only if it
    /// still holds `then` (see `Client::set_field`). `what`: the toast once Jira takes it.
    SetField { key: String, issue: String, field: Box<capture::Field>, then: Box<serde_json::Value>, to: Box<serde_json::Value>, what: String },
    /// People matching `query` for a user field of card `key`: those it can be assigned to when
    /// `assignable`.
    People { key: String, seq: u64, query: String, assignable: bool },
    /// Assigns card `key` to `me` if it is still issue `issue` (empty: not known), "in progress"
    /// and nobody's, as Jira has it now (the board's "take on start"). Answers with an
    /// [`Ev::Taken`].
    TakeIfFree { key: String, issue: String, me: Box<User> },
    /// Which of the issues `ids` (with the card's `updated_ms` asked about) board `board`'s
    /// filter (`predicate`) picks. `seq` numbers the asking: an answer counts for the cards it's
    /// still the latest ask of.
    BoardMembers { board: u64, predicate: String, ids: Vec<(String, i64)>, seq: u64 },
    /// Palette search in the cache, then in Jira.
    Local { seq: u64, query: String },
    Remote { seq: u64, query: String },
    /// A JQL list opened from the palette.
    Jql { seq: u64, jql: String, reconcile: Vec<u64> },
    SignIn(Config),
    /// Deletes the saved credentials (the session already ended in [`Engine::sign_out`]).
    Forget,
    /// Card `key` was opened; `id`: the issue the window showed under it, if it had the card.
    Seen { key: String, id: Option<String> },
    /// A reading told that `key`, opened before the window had its card, is issue `id`, now under
    /// `now_key`: its pending opening is recorded.
    Identified { key: String, now_key: String, id: String },
    /// Read the inbox from Jira (one reading at a time; a newer ask replaces one waiting).
    Inbox { req: u64 },
    /// The issue's Jira development summary and, when configured, its GitHub pull requests.
    Development { issue: String, key: String, project: String, summary: String },
    /// A category the user opened in the development panel.
    DevelopmentItems { issue: String, kind: DevelopmentKind, req: u64, providers: Vec<String> },
    /// A lookup still queued for a card no longer shown is skipped.
    KeepDevelopment { issue: Option<String> },
    /// A pull request on GitHub read whole by `gh`, to be shown in the app: [`Ev::PullRequest`],
    /// then [`Ev::PullRequestDiff`]. A newer one replaces one still waiting.
    PullRequest { url: String, req: u64 },
    /// Project `project`'s id and the issue types it allows creating (the capture form).
    CaptureKinds { project: String },
    /// The fields a card of type `kind` in `project` takes.
    CaptureFields { project: String, kind: String },
    /// Creates the card of capture draft `draft` in `project` (`body`: see `capture::body`).
    /// Never sent again by itself: an answer lost on the way is looked for instead.
    Capture { draft: String, project: String, body: serde_json::Value },
    /// Looks for the card of draft `draft`, sent at `sent_ms`, whose creation went unanswered.
    Confirm { draft: String, project: String, sent_ms: i64 },
    /// The card the capture form names as parent.
    CaptureParent { key: String },
    /// Issue `id` was shown complete at version `version_ms`, its newest comment `frontier`.
    MarkRead { id: String, version_ms: i64, frontier: Option<jbb_core::inbox::Frontier> },
    /// Triages issue `id` (`None`: takes it back).
    Triage { id: String, triage: Option<jbb_core::inbox::Triage> },
    /// Leaves issue `id`'s triage with the signals `had`, if it's still `seen` (see
    /// `Triage::narrowed`).
    Narrow { id: String, seen: jbb_core::inbox::Triage, had: u8 },
    /// Writes list `view`'s filters into account `slug`'s file, in the order asked; a newer save
    /// of the same list replaces one still waiting.
    /// `account` numbers the window's account (see `App::filters_gen`), echoed in a failure.
    SaveFilters { slug: String, view: String, edit: Box<Edit>, account: u64 },
    /// Reads account `slug`'s filters, after any save of it still waiting. `account` as above.
    LoadFilters { slug: String, account: u64 },
    /// The boards of project `project`, for the board view's columns.
    ProjectBoards { project: String },
    BoardCatalog,
    BoardConfig { board: u64 },
    /// Reads the board view's preferences (`kanban::load`).
    LoadBoardPrefs,
    /// Makes a change to them on disk.
    SaveBoardPrefs(crate::kanban::Edit),
    /// Reads the themes and the choice among them (`jbb_core::themes::load`), for change `seq`.
    LoadThemes { seq: u64 },
    /// Makes a change to them on disk (change `seq`), then reads them again.
    WriteThemes { seq: u64, change: jbb_core::themes::Change },
}

/// Why a detail is fetched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Ahead of a click: from the cache if it's there, quietly dropped on failure.
    Prefetch,
    /// The person opened it: the cache at once, then Jira. Joins a fetch already on its way.
    Show,
    /// After a change of ours (numbered by the window): a fetch that starts now, never an older
    /// one in flight. Its answer settles that change, whatever it says.
    Refetch(u64),
}

/// The children a detail's reading brought, apart from its list.
#[derive(Debug)]
pub struct Read {
    /// Got whole from Jira.
    pub jira: Vec<Card>,
    /// Newer copies in the cache (another window) of any child the reading brought.
    pub cache: Vec<Card>,
    /// A newer copy of the card itself in the cache (another window).
    pub card: Option<Card>,
}

#[derive(Debug)]
pub enum Ev {
    /// The saved credentials were read at start and their session began; `None` when there are
    /// none and the person has to sign in.
    Loaded(Option<Config>),
    /// The credentials can't be used (a site that isn't Jira Cloud, an account that changed):
    /// the session ended, and `cfg` prefills the sign-in form.
    Rejected { cfg: Option<Config>, error: String },
    /// `projects`: the sprint lists' scope, with its version (see [`Store::projects`]).
    /// "Abertos aqui" comes after, as [`Ev::Seen`].
    /// `capture_project`: the project of the last card captured here.
    /// `boards`: the boards as last read.
    Booted { me: Option<User>, lists: Vec<(String, Vec<Card>, i64)>, filters: Vec<Filter>, projects: Scope, capture_project: Option<String>, boards: Box<KeptBoards> },
    Me(User),
    Filters(Vec<Filter>),
    /// `projects`: the scope this answer of "mine" (or "recent") set for the sprint lists, with
    /// its version: only a newer version than the window has applies.
    List { id: String, jql: String, req: u64, cards: Result<Vec<Card>, String>, projects: Option<Scope> },
    /// `need`: why it was fetched; a [`Need::Refetch`] answer started after our change landed.
    /// `read`: the children this reading got whole from Jira, when its list became the cache's
    /// (see `Store::put_detail`); `None`: the first `full_children`.
    Detail { key: String, detail: Result<Box<Detail>, String>, cached: bool, need: Need, read: Option<Box<Read>> },
    T3Thread(Result<String, String>),
    Transitions { key: String, req: u64, list: Result<Vec<Transition>, String> },
    /// Empty: no board of the card's project shows it.
    /// `epoch`: [`Engine::boards_epoch`] when the boards were read; a board forgotten since may
    /// be among them. `statuses`: those the project's workflows use (empty: not known).
    Columns { key: String, req: u64, status: String, boards: Vec<Board>, statuses: Vec<Status>, epoch: u64 },
    /// A step of an [`Cmd::Advance`] landed; the walk goes on.
    Progress { text: String },
    /// An [`Cmd::Advance`] ended (its `Changed` comes next): the last status it read from Jira or
    /// had Jira accept, if any.
    /// `issue`: the card's id, read on the way (empty: not read).
    Walked { key: String, status: Option<Status>, issue: String },
    /// "Abertos aqui" as the cache has it once the openings of an earlier session are written.
    Seen(Vec<Card>),
    /// The inbox: as the cache had it (`cached`, at boot), or as just read from Jira.
    Inbox { req: u64, data: Result<Box<InboxData>, String>, cached: bool },
    DevelopmentSummary { issue: String, summary: Result<DevelopmentSummary, String> },
    DevelopmentItems { issue: String, kind: DevelopmentKind, req: u64, result: Result<DevelopmentItems, String> },
    Development { issue: String, found: Result<Option<jbb_core::github::Found>, String> },
    DevelopmentSkipped { issue: String },
    PullRequest { url: String, req: u64, result: Result<jbb_core::github::PrView, String> },
    /// Its diff, as gh gives it (parsed by the window: a parsed diff stays on its thread).
    PullRequestDiff { url: String, req: u64, result: Result<String, String> },
    /// Jira refused `transition` of card `key` for want of these fields; `was`: the card's issue
    /// and status the move started from, where taking it again starts from (empty: unknown, the
    /// form only offers Jira's). `saved`: fields set on the card before the refusal, by id. The
    /// refusal's own `Changed` comes next. `visited`: refused at a walk's step, the statuses the
    /// walk stood in, by id (see [`Resume`]); else empty.
    Fields { key: String, was: Was, transition: Transition, fields: Vec<Needed>, saved: Vec<String>, visited: Vec<String> },
    CaptureKinds { project: String, kinds: Result<(String, Vec<capture::Kind>), String> },
    CaptureFields { project: String, kind: String, fields: Result<Vec<capture::Field>, String> },
    /// What came of draft `draft`'s creation; `project` where it was sent.
    Captured { draft: String, project: String, sent: capture::Sent },
    CaptureParent { key: String, card: Result<Box<Card>, String> },
    /// A reading or a triage of the inbox couldn't be recorded: what to tell.
    /// A reading or triage lost after its tries: what to tell, and the issue whose reading it
    /// was (the window sends it again the next time it shows that card whole).
    NotKept(String, Option<String>),
    /// A change landed (or didn't): `what` says it in a toast.
    Changed { key: String, change: Change, what: String, result: Result<(), String> },
    Local { seq: u64, cards: Vec<Card> },
    Remote { seq: u64, cards: Result<Vec<Card>, String> },
    Jql { seq: u64, cards: Result<Vec<Card>, String> },
    SignedIn(Result<(Config, User), String>),
    SignedOut(Result<(), String>),
    /// A [`Cmd::SaveFilters`] of account `slug` failed: the literal error, for the log.
    FiltersNotSaved { account: u64 },
    FiltersLoaded { account: u64, saved: Result<Saved, String> },
    /// A [`Cmd::ProjectBoards`] answered.
    /// `epoch`: [`Engine::boards_epoch`] when they were read.
    /// `complete`: every board was read (else some couldn't be, and are missing).
    /// `statuses`: every status of the project (empty when they couldn't be read).
    /// `read_at`: when Jira was read for `boards` (a cached reading keeps its own time).
    ProjectBoards { project: String, boards: Result<Vec<Board>, String>, statuses: Vec<Status>, epoch: u64, read_at: std::time::Instant, complete: bool },
    BoardCatalog(Result<Vec<BoardSummary>, String>),
    BoardConfig { id: u64, board: Result<Option<Board>, String>, epoch: u64, read_at: std::time::Instant },
    /// A [`Cmd::TakeIfFree`] ended: whether it assigned the card.
    /// `issue`: the id it was asked by (empty: by `key`).
    Taken { key: String, issue: String, result: Result<bool, String> },
    /// The answer to `Cmd::Editables`: the issue's id and its fields.
    /// `points`: the story points' field id, when the site has one.
    /// `missed`: the sprints to choose from couldn't be read (the rest could).
    Editables { key: String, req: u64, result: Result<(String, Vec<jbb_core::edit::Editable>), String>, points: Option<String>, missed: bool },
    People { seq: u64, result: Result<Vec<User>, String> },
    /// A [`Cmd::Delete`] ended.
    Deleted { key: String, issue: String, result: Result<(), String> },
    /// A [`Cmd::BoardMembers`] answered: of the ids asked, those `settled` are members of filter
    /// `predicate` if `picked` (both empty when the search failed).
    BoardMembers { predicate: String, seq: u64, picked: HashSet<String>, settled: HashSet<String> },
    BoardPrefs(Result<crate::kanban::Prefs, String>),
    /// The board's preferences couldn't be written: they hold in this window only.
    BoardPrefsNotSaved,
    /// A [`Cmd::LoadThemes`] read them.
    Themes { seq: u64, catalog: jbb_core::themes::Catalog },
    /// A [`Cmd::WriteThemes`] failed: why, and the theme it wrote before failing (see
    /// `jbb_core::themes::Failed`).
    ThemesNotSaved { seq: u64, why: String, saved: Option<String> },
    /// Another process (the CLI, the MCP server) asked the window for something.
    External(jbb_core::ipc::Message),
}

/// What a [`Ev::Changed`] changed: the card itself (status, assignee), or its comments (with
/// the id Jira gave the comment, when it took it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Card,
    Comment(Option<Made>),
}

/// A comment Jira took: its id, and when Jira says it was made (Unix milliseconds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    pub id: String,
    pub at_ms: i64,
}

/// A command with the session it was sent under and when it was sent.
struct Job {
    session: u64,
    /// From [`Engine::stamp`]: orders list answers and records when a card was opened.
    sent: i64,
    cmd: Cmd,
}

#[derive(Default)]
struct Queues {
    account: VecDeque<Cmd>,
    /// Files of ours to read and write, one at a time.
    disk: VecDeque<Cmd>,
    /// The disk worker is on one of them.
    disk_busy: bool,
    /// Filters writes that failed since the start (see [`Engine::disk_settled`]).
    disk_failed: usize,
    /// Board preferences not saved (see [`Lost::board`]).
    board_failed: usize,
    themes_failed: usize,
    /// Openings that couldn't be recorded, since the start.
    visits_lost: usize,
    /// Readings and triages of the inbox that couldn't be recorded, since the start.
    marks_lost: usize,
    /// The latest board discovery asked for, run by one worker at a time.
    columns: Option<Job>,
    /// Projects' boards (one reading per project) asked for by the board view, run in the same
    /// slot after the open card's discovery.
    projects: VecDeque<Job>,
    discovering: bool,
    /// The latest inbox reading asked for, and whether one is running.
    gather: Option<Job>,
    gathering: bool,
    /// The open card's queued development lookup, with at most one lookup running at a time.
    development: Option<Job>,
    reading_development: bool,
    /// The pull request to show, queued, with at most one read by `gh` at a time.
    pull_request: Option<Job>,
    reading_pr: bool,
    local: VecDeque<Job>,
    /// Details as cached: the account worker reads them, so a check of the account or a slow
    /// Jira never holds them up.
    cached: VecDeque<Job>,
    /// Openings to record in the cache: the disk worker's, so a write waiting on the database
    /// never holds up a reading, and closing waits for them.
    visits: VecDeque<Visit>,
    now: VecDeque<Job>,
    later: VecDeque<Job>,
    /// Details being fetched, by session, key and the issue asked for under it (see
    /// `Cmd::Detail`), and whether the person is waiting for one (not just a prefetch).
    inflight: HashMap<(u64, String, String), bool>,
    /// Openings of a card the window didn't have yet, by session and key, with when they
    /// happened: recorded (and taken out) when a detail tells which issue it is.
    unseen: HashMap<(u64, String), i64>,
}

/// A project's boards and when they were read.
type Boards = (std::time::Instant, Vec<Board>);

/// Whether `cmd` runs in the board discovery slot (see `Queues::discovering`): one at a time.
fn discovers(cmd: &Cmd) -> bool {
    matches!(cmd, Cmd::Columns { .. } | Cmd::ProjectBoards { .. })
}

/// Frees the board discovery slot when dropped (see `Queues::discovering`).
struct Discovery<'a>(&'a Engine);

impl Drop for Discovery<'_> {
    fn drop(&mut self) {
        lock(&self.0.queues).discovering = false;
        self.0.ready.notify_all();
    }
}

/// Frees the development lookup slot when dropped (see `Queues::reading_development`).
struct ReadingDevelopment<'a>(&'a Engine);

impl Drop for ReadingDevelopment<'_> {
    fn drop(&mut self) {
        lock(&self.0.queues).reading_development = false;
        self.0.ready.notify_all();
    }
}

/// Frees the pull request slot when dropped (see `Queues::reading_pr`).
struct ReadingPr<'a>(&'a Engine);

impl Drop for ReadingPr<'_> {
    fn drop(&mut self) {
        lock(&self.0.queues).reading_pr = false;
        self.0.ready.notify_all();
    }
}

/// Frees the inbox reading slot when dropped (see `Queues::gathering`).
struct Gathering<'a>(&'a Engine);

impl Drop for Gathering<'_> {
    fn drop(&mut self) {
        lock(&self.0.queues).gathering = false;
        self.0.ready.notify_all();
    }
}

/// An opening to record in the cache of the account it happened under, whatever becomes of the
/// session meanwhile.
struct Visit {
    session: u64,
    cfg: Config,
    job: Visiting,
}

enum Visiting {
    /// Record an opening at `at` of issue `issue` (empty for a card cached without its id), now
    /// under `key` (the key opened, or the one Jira answered with for an old key of a moved card).
    Open { key: String, issue: String, at: i64, tries: u8 },
    /// Read "Abertos aqui" for the session, the openings queued before written (see `Cmd::Boot`).
    List,
    /// See [`Cmd::MarkRead`].
    Read { issue: String, version_ms: i64, frontier: Option<jbb_core::inbox::Frontier>, tries: u8 },
    /// See [`Cmd::Triage`].
    Triage { issue: String, triage: Option<jbb_core::inbox::Triage>, tries: u8 },
    /// See [`Cmd::Narrow`].
    Narrow { issue: String, seen: jbb_core::inbox::Triage, had: u8, tries: u8 },
}

/// Writes of ours that failed for good, counted since the start: the window compares with what
/// it already told.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lost {
    pub filters: usize,
    /// Openings not recorded in "Abertos aqui".
    pub visits: usize,
    /// Readings and triages of the inbox not recorded.
    pub marks: usize,
    /// Changes to the board's preferences not saved.
    pub board: usize,
    /// Changes to the themes not saved.
    pub themes: usize,
}

/// What a worker takes besides a session's job: the account's and the disk's own work.
enum Own {
    Cmd(Cmd),
    Visit(Box<Visit>),
}

/// The signed-in account and the session number it runs under.
struct Session {
    id: u64,
    cfg: Config,
    fields: Option<FieldIds>,
    /// Jira answered these credentials for the account the session was opened for.
    checked: bool,
    /// Jira asked to wait this long before the check is tried again (see `account_holds`).
    held: Option<std::time::Instant>,
    /// The session's client, cloned by every worker: a pause Jira asks of one holds them all.
    /// `None` for a site the token may not go to.
    client: Option<Client>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    /// Account changes and the cache: never waits on Jira for someone else's work.
    Account,
    /// Writes to the app's own files: never waits on Jira at all.
    Disk,
    /// Only what was asked for now.
    Now,
    /// What was asked for now, else prefetching.
    Any,
}

pub struct Engine {
    queues: Mutex<Queues>,
    ready: Condvar,
    inbox: Mutex<Vec<(Option<u64>, Ev)>>,
    waker: Mutex<Option<rune::Waker>>,
    session: RwLock<Option<Session>>,
    /// Bumped on every session start and end; commands and events need it unchanged.
    generation: Arc<AtomicU64>,
    /// The last [`Engine::stamp`].
    clock: Mutex<i64>,
    /// Each project's boards, by session, for [`Cmd::Columns`]: read again after a few minutes.
    boards: Mutex<HashMap<(u64, String), Boards>>,
    /// Bumped (under `boards`) whenever a board is forgotten.
    boards_epoch: AtomicU64,
    /// See [`Engine::visits_online`].
    visits_found: Mutex<Found>,
    /// The epoch each board was last forgotten at, by session (under `boards`).
    forgotten: Mutex<HashMap<(u64, u64), u64>>,
    /// One account check at a time (see `account_holds`).
    checking: Mutex<()>,
    /// Held while a write (a move, an assignment, a comment) checks the session and goes to
    /// Jira, and by signing out before it forgets the credentials: a sign-out finishes only after
    /// a write already let through, and none starts after it.
    moving: Mutex<()>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Engine {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            queues: Mutex::default(),
            ready: Condvar::new(),
            inbox: Mutex::default(),
            waker: Mutex::default(),
            session: RwLock::new(None),
            generation: Arc::new(AtomicU64::new(0)),
            clock: Mutex::new(0),
            boards: Mutex::default(),
            boards_epoch: AtomicU64::new(0),
            visits_found: Mutex::new(Found::Never),
            forgotten: Mutex::default(),
            checking: Mutex::new(()),
            moving: Mutex::default(),
        })
    }

    /// Changes the boards kept in the cache (see [`KeptBoards`]), read and written in one
    /// transaction (other workers and windows write them too).
    fn keep_boards(store: &Option<Store>, change: impl FnOnce(&mut KeptBoards)) {
        if let Some(s) = store
            && let Err(e) = s.update(KEPT_BOARDS, change)
        {
            eprintln!("jbb: não deu para guardar os boards: {e}");
        }
    }

    /// Keeps boards read at `epoch` (see [`KeptBoards`]) unless a board was found changed since:
    /// the window drops that reading, and so does the cache. The boards' lock, held throughout,
    /// keeps a finding (see `forget_board`) from landing between the check and the write.
    fn keep_boards_read(&self, store: &Option<Store>, epoch: u64, change: impl FnOnce(&mut KeptBoards)) {
        let _held = lock(&self.boards);
        if epoch == self.boards_epoch() {
            Self::keep_boards(store, change);
        }
    }

    /// Starts the workers and reads the saved credentials on one of them ([`Ev::Loaded`]).
    pub fn start() -> Arc<Self> {
        let engine = Self::new();
        for i in 0..WORKERS {
            let e = engine.clone();
            let role = match i {
                0 => Role::Account,
                1 => Role::Disk,
                2 => Role::Now,
                _ => Role::Any,
            };
            let _ = std::thread::Builder::new().name(format!("jbb-worker-{i}")).spawn(move || e.work(role));
        }
        engine.send(Cmd::Load);
        engine
    }

    /// An engine with no workers, for headless scenes and tests: commands queue and never run.
    pub fn idle() -> Arc<Self> {
        Self::new()
    }

    pub fn set_waker(&self, w: rune::Waker) {
        let mut waker = lock(&self.waker);
        // Events that came before the window could be woken (the credentials, read at start).
        // Checked with the waker in place, so an event pushed meanwhile wakes it itself.
        if !lock(&self.inbox).is_empty() {
            w();
        }
        *waker = Some(w);
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Microseconds since the epoch, strictly increasing: two commands never share one.
    fn stamp(&self) -> i64 {
        let mut clock = lock(&self.clock);
        *clock = (time::now_ms() * 1000).max(*clock + 1);
        *clock
    }

    pub fn send(&self, cmd: Cmd) {
        let (session, sent) = (self.generation(), self.stamp());
        let job = match cmd {
            Cmd::Seen { key, id } => return self.seen(session, key, id, sent),
            Cmd::Identified { key, now_key, id } => return self.opened(session, &key, &now_key, &id),
            Cmd::KeepDevelopment { issue } => return self.keep_development(issue.as_deref()),
            Cmd::MarkRead { id, version_ms, frontier } => return self.keep_state(session, Visiting::Read { issue: id, version_ms, frontier, tries: 0 }),
            Cmd::Triage { id, triage } => return self.keep_state(session, Visiting::Triage { issue: id, triage, tries: 0 }),
            Cmd::Narrow { id, seen, had } => return self.keep_state(session, Visiting::Narrow { issue: id, seen, had, tries: 0 }),
            cmd => Job { session, sent, cmd },
        };
        let mut q = lock(&self.queues);
        match job.cmd {
            Cmd::Load | Cmd::SignIn(_) | Cmd::Forget => q.account.push_back(job.cmd),
            // Each edit in turn: one is a change, not the whole list, so none can stand for another.
            Cmd::SaveFilters { .. } | Cmd::LoadFilters { .. } | Cmd::LoadBoardPrefs | Cmd::SaveBoardPrefs(_) | Cmd::LoadThemes { .. } | Cmd::WriteThemes { .. } => q.disk.push_back(job.cmd),
            // Board discovery waits behind what was asked for now (the transitions themselves),
            // runs on one worker at a time, and a newer one replaces any still waiting: only the
            // open card's matters.
            Cmd::Columns { .. } => q.columns = Some(job),
            Cmd::ProjectBoards { ref project } => {
                let p = project.clone();
                q.projects.retain(|j| !matches!(&j.cmd, Cmd::ProjectBoards { project } if *project == p));
                q.projects.push_back(job);
            }
            // What the board shown waits on, faded: never behind another project's discovery.
            Cmd::BoardMembers { .. } | Cmd::BoardCatalog | Cmd::BoardConfig { .. } => q.now.push_back(job),
            Cmd::Inbox { .. } => q.gather = Some(job),
            // The window waits only on the latest: the one it replaces is never answered.
            Cmd::PullRequest { .. } => q.pull_request = Some(job),
            // The one it replaces never runs: the window asks again when it shows that card.
            Cmd::Development { .. } => {
                if let Some(Job { session, cmd: Cmd::Development { issue, .. }, .. }) = q.development.replace(job) {
                    drop(q);
                    self.emit_in(session, Ev::DevelopmentSkipped { issue });
                    self.ready.notify_all();
                    return;
                }
            }
            // A newer search supersedes queued ones of its kind; nobody wants an older keystroke.
            Cmd::Local { .. } => {
                q.local.clear();
                q.local.push_back(job);
            }
            // The window takes only the answer to a list's latest request: an older one still
            // waiting would only spend a worker and the budget.
            Cmd::List { ref id, .. } => {
                let list = id.clone();
                q.now.retain(|j| !matches!(&j.cmd, Cmd::List { id, .. } if *id == list));
                q.now.push_back(job);
            }
            Cmd::Remote { .. } | Cmd::Jql { .. } | Cmd::People { .. } => {
                let same = std::mem::discriminant(&job.cmd);
                q.now.retain(|j| std::mem::discriminant(&j.cmd) != same);
                q.now.push_back(job);
            }
            Cmd::Detail { need: Need::Refetch(_), .. } => q.now.push_back(job),
            // The cache first (see `detail_cached`), then Jira.
            Cmd::Detail { ref key, ref id, need: Need::Prefetch } => {
                if q.inflight.contains_key(&(job.session, key.clone(), id.clone())) || q.cached.iter().chain(&q.later).chain(&q.now).any(|j| is_detail(j, key, id)) {
                    return;
                }
                q.cached.push_back(job);
            }
            Cmd::Detail { ref key, ref id, .. } => {
                // Asked for now: it no longer waits in the prefetch line.
                let (key, id) = (key.clone(), id.clone());
                q.cached.retain(|j| !(matches!(j.cmd, Cmd::Detail { need: Need::Prefetch, .. }) && is_detail(j, &key, &id)));
                q.later.retain(|j| !is_detail(j, &key, &id));
                q.cached.push_back(job);
            }
            _ => q.now.push_back(job),
        }
        drop(q);
        self.ready.notify_all();
    }

    /// A write of `job` to session `id`'s account state, by the disk worker, in order with the
    /// openings.
    fn keep_state(&self, id: u64, job: Visiting) {
        let Some(cfg) = self.session.read().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|s| s.id == id).map(|s| s.cfg.clone()) else { return };
        lock(&self.queues).visits.push_back(Visit { session: id, cfg, job });
        self.ready.notify_all();
    }

    /// An opening of `key` (issue `issue`, if the window knew it) under session `id`: recorded
    /// now with the issue the window showed, else pending until a detail read tells which card
    /// it is (the visit time never moves back, whoever writes last).
    fn seen(&self, id: u64, key: String, issue: Option<String>, sent: i64) {
        let Some(cfg) = self.session.read().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|s| s.id == id).map(|s| s.cfg.clone()) else { return };
        let mut q = lock(&self.queues);
        match issue {
            Some(issue) => q.visits.push_back(Visit { session: id, cfg, job: Visiting::Open { issue, key, at: sent, tries: 0 } }),
            None => {
                let at = q.unseen.get(&(id, key.clone())).map_or(sent, |&had| had.max(sent));
                q.unseen.insert((id, key), at);
            }
        }
        drop(q);
        self.ready.notify_all();
    }

    /// Issue `issue`, now under `now_key`, was read for key `key` under session `id`: an opening
    /// waiting for it is recorded now, once, by the disk worker (every visit is written there, in
    /// order). A session ended since: none, its next session's list may already be read.
    fn opened(&self, id: u64, key: &str, now_key: &str, issue: &str) {
        let cfg = self.session.read().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|s| s.id == id).map(|s| s.cfg.clone());
        let mut q = lock(&self.queues);
        if let Some(cfg) = cfg
            && self.generation() == id
            && let Some(at) = q.unseen.remove(&(id, key.to_owned()))
        {
            q.visits.push_back(Visit { session: id, cfg, job: Visiting::Open { key: now_key.to_owned(), issue: issue.to_owned(), at, tries: 0 } });
            drop(q);
            self.ready.notify_all();
        }
    }

    /// Records visit `v` in its account's state (or reads the list, for `Visiting::List`). A write
    /// that fails (the database busy with another window, say) is tried again first, a few times.
    fn record(&self, mut v: Visit) {
        let mut again = false;
        match &mut v.job {
            Visiting::List => {
                let visits = StateDb::open_for(&v.cfg).and_then(|state| state.visits(VISITS_KEPT).map_err(|e| e.to_string()));
                match (Store::open_for(&v.cfg), visits) {
                    (Ok(cache), Ok(visits)) => self.emit_in(v.session, Ev::Seen(shown_visits(&cache, &visits))),
                    (_, Err(e)) => eprintln!("jbb: estado da conta indisponível: {e}"),
                    (Err(_), _) => (),
                }
            }
            // Microseconds in the queue (they order the openings), milliseconds on disk.
            // A state that doesn't open (a newer jbb's, say) goes to the log only in this phase; a
            // write refused by one that opened is a visit lost, told on closing.
            Visiting::Open { key, issue, at, tries } => match StateDb::open_for(&v.cfg).map(|mut state| state.visit(Some(issue), key, at.div_euclid(1000))) {
                Ok(Ok(())) => {}
                Ok(Err(_)) | Err(_) if *tries < 5 => {
                    *tries += 1;
                    again = true;
                }
                Err(e) => eprintln!("jbb: estado da conta indisponível; a abertura de {key} não foi registrada: {e}"),
                Ok(Err(e)) => {
                    eprintln!("jbb: não deu para registrar a abertura de {key}: {e}");
                    lock(&self.queues).visits_lost += 1;
                }
            },
            // Lost for good: counted (told on closing) and told to the window now.
            Visiting::Read { issue, version_ms, frontier, tries } => match StateDb::open_for(&v.cfg).and_then(|mut state| state.mark_read(issue, *version_ms, frontier.as_ref()).map_err(|e| e.to_string())) {
                Ok(()) => {}
                Err(_) if *tries < 5 => {
                    *tries += 1;
                    again = true;
                }
                Err(e) => {
                    eprintln!("jbb: não deu para registrar a leitura de {issue}: {e}");
                    lock(&self.queues).marks_lost += 1;
                    self.emit_in(v.session, Ev::NotKept(format!("Não deu para guardar a leitura de um card: ele pode voltar à caixa. {e}"), Some(issue.clone())));
                }
            },
            Visiting::Triage { issue, triage, tries } => match StateDb::open_for(&v.cfg).and_then(|mut state| state.set_triage(issue, triage.as_ref()).map_err(|e| e.to_string())) {
                Ok(()) => {}
                Err(_) if *tries < 5 => {
                    *tries += 1;
                    again = true;
                }
                Err(e) => {
                    eprintln!("jbb: não deu para registrar a triagem de {issue}: {e}");
                    lock(&self.queues).marks_lost += 1;
                    self.emit_in(v.session, Ev::NotKept(format!("Não deu para guardar a triagem: o card volta à caixa na próxima leitura. {e}"), None));
                }
            },
            // Another window changed or took back the triage meanwhile: it stands as it is.
            Visiting::Narrow { issue, seen, had, tries } => match StateDb::open_for(&v.cfg).and_then(|mut state| state.narrow_triage(issue, seen, *had).map_err(|e| e.to_string())) {
                Ok(_) => {}
                Err(_) if *tries < 5 => {
                    *tries += 1;
                    again = true;
                }
                // The next scoring narrows it again.
                Err(e) => eprintln!("jbb: não deu para atualizar a triagem de {issue}: {e}"),
            },
        }
        let mut q = lock(&self.queues);
        if again {
            q.visits.push_front(v); // ahead of a list read that counts on it
        }
        drop(q);
        self.disk_done(false);
    }

    /// Ends the session at once (its queued work is dropped, its late answers too) and forgets
    /// the saved credentials on the account worker. The cache stays, so signing back in is
    /// instant.
    pub fn sign_out(&self) {
        self.end_session(None);
        lock(&self.queues).account.push_back(Cmd::Forget);
        self.ready.notify_all();
    }

    /// Ends the current session, or only session `only` if it's still the current one (checked
    /// under the lock a new session starts under). The new generation if it ended.
    fn end_session(&self, only: Option<u64>) -> Option<u64> {
        let mut session = self.session.write().unwrap_or_else(|e| e.into_inner());
        if only.is_some_and(|id| self.generation() != id) {
            return None;
        }
        let now = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        *session = None;
        // Cleared before a new session can start (it waits on `session`): none of its work goes.
        lock(&self.boards).clear();
        let mut q = lock(&self.queues);
        q.local.clear();
        q.cached.clear();
        q.now.clear();
        q.later.clear();
        q.columns = None;
        q.projects.clear();
        q.development = None;
        q.pull_request = None;
        q.unseen.clear(); // no detail of that session will come to complete them
        Some(now)
    }

    /// Starts a session for `cfg`. `checked`: Jira just answered for its account (a sign-in);
    /// saved credentials are checked before the session's first call to Jira.
    fn begin_session(&self, cfg: Config, checked: bool) {
        let mut session = self.session.write().unwrap_or_else(|e| e.into_inner());
        let id = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let generation = Arc::clone(&self.generation);
        let client = Client::new(&cfg).ok().map(|c| c.until(move || generation.load(Ordering::SeqCst) == id));
        *session = Some(Session { id, cfg, fields: None, checked, held: None, client });
    }

    /// Whether session `id` may call Jira: once per session, Jira must answer its credentials for
    /// the account it was opened for (they could now belong to someone else). Refused, or someone
    /// else's: the session ends. Not answered (offline, Jira down): nothing goes to Jira, the
    /// caller fails with why, the cache still standing, and the next call checks again.
    fn account_holds(&self, id: u64, client: &Client, store: &Option<Store>) -> Result<(), String> {
        let _one = lock(&self.checking);
        let ended = || "Sessão encerrada".to_owned();
        let wait = || "O Jira pediu uma pausa; a conta será confirmada em seguida".to_owned();
        let expected = match self.session.read().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|s| s.id == id) {
            Some(s) if s.checked => return Ok(()),
            Some(s) if s.held.is_some_and(|until| std::time::Instant::now() < until) => return Err(wait()),
            Some(s) => s.cfg.account_id().map(str::to_owned),
            None => return Err(ended()),
        };
        match client.myself() {
            Ok(me) if expected.as_ref().is_none_or(|a| *a == me.account_id) => {
                if let Some(s) = self.session.write().unwrap_or_else(|e| e.into_inner()).as_mut().filter(|s| s.id == id) {
                    s.checked = true;
                }
                if let Some(s) = store.as_ref() {
                    let _ = s.set("me", &me);
                }
                self.emit_in(id, Ev::Me(me));
                Ok(())
            }
            Ok(_) => {
                self.reject(id, "As credenciais salvas agora pertencem a outra conta do Jira. Entre de novo.");
                Err(ended())
            }
            Err(jbb_core::Error::Http(401, _)) => {
                self.reject(id, "O Jira recusou as credenciais salvas (401). Gere um novo API token e entre de novo.");
                Err(ended())
            }
            // Nothing goes to Jira until the pause it asked for is over.
            Err(e @ jbb_core::Error::RateLimited { retry_after, .. }) => {
                if let Some(s) = self.session.write().unwrap_or_else(|e| e.into_inner()).as_mut().filter(|s| s.id == id) {
                    s.held = Some(std::time::Instant::now() + pause(retry_after));
                }
                Err(format!("Não deu para confirmar a conta no Jira: {e}"))
            }
            Err(e) => Err(format!("Não deu para confirmar a conta no Jira: {e}")),
        }
    }

    /// The cache's copy of a detail, then (unless a prefetch found it there: fresh as of the
    /// card's `updated`, the cache drops it otherwise) Jira's, queued for the network workers.
    fn detail_cached(&self, job: Job, store: &Option<Store>) {
        let Cmd::Detail { ref key, ref id, need } = job.cmd else { return };
        if let Some(d) = store.as_ref().and_then(|s| s.detail(key)).filter(|d| id.is_empty() || d.card.id == *id) {
            if need != Need::Prefetch {
                self.opened(job.session, key, &d.card.key, &d.card.id); // the card shown, until Jira's arrives
            }
            self.emit_in(job.session, Ev::Detail { key: key.clone(), detail: Ok(Box::new(d)), cached: true, need, read: None });
            if need == Need::Prefetch {
                return;
            }
        }
        let mut q = lock(&self.queues);
        // Checked under the queues, which an ending session clears after its bump.
        if self.generation() != job.session {
            return;
        }
        if need == Need::Prefetch {
            if !q.later.iter().chain(&q.now).any(|j| is_detail(j, key, id)) {
                q.later.push_back(job);
            }
        } else {
            let (key, id) = (key.clone(), id.clone());
            q.later.retain(|j| !is_detail(j, &key, &id));
            q.now.push_back(job);
        }
        drop(q);
        self.ready.notify_all();
    }

    /// Runs write `w` of session `id`, unless that session has ended: checked under `moving`,
    /// which signing out takes before forgetting the credentials.
    fn write<T>(&self, id: u64, w: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let _moving = lock(&self.moving);
        if self.generation() != id {
            return Err("Sessão encerrada".to_owned());
        }
        w()
    }

    fn keep_development(&self, issue: Option<&str>) {
        let mut q = lock(&self.queues);
        if let Some(Job { session, cmd: Cmd::Development { issue: other, .. }, .. }) = q.development.take_if(|j| !matches!(&j.cmd, Cmd::Development { issue: queued, .. } if Some(queued.as_str()) == issue)) {
            drop(q);
            self.emit_in(session, Ev::DevelopmentSkipped { issue: other });
        }
    }

    /// Answers `cmd` with `error` instead of running it: Jira can't be called (see `account_holds`).
    fn refuse(&self, id: u64, cmd: Cmd, error: String) {
        let ev = match cmd {
            Cmd::List { id: list, jql, req, .. } => Ev::List { id: list, jql, req, cards: Err(error), projects: None },
            Cmd::Detail { need: Need::Prefetch, .. } => return, // not worth an error on screen
            Cmd::Detail { key, need, .. } => Ev::Detail { key, detail: Err(error), cached: false, need, read: None },
            Cmd::StartT3Thread { .. } => Ev::T3Thread(Err(error)),
            Cmd::Transitions { key, req, .. } => Ev::Transitions { key, req, list: Err(error) },
            Cmd::Columns { key, status, req, .. } => Ev::Columns { key, req, status, boards: Vec::new(), statuses: Vec::new(), epoch: self.boards_epoch() },
            Cmd::TakeIfFree { key, issue, .. } => Ev::Taken { key, issue, result: Err(error) },
            Cmd::BoardMembers { predicate, seq, .. } => Ev::BoardMembers { predicate, seq, picked: HashSet::new(), settled: HashSet::new() },
            Cmd::Advance { key, column, .. } => {
                eprintln!("jbb: avanço de {key} até {column} parou: {error}");
                Ev::Changed { key, change: Change::Card, what: String::new(), result: Err(error) }
            }
            Cmd::Transition { key, .. } | Cmd::Assign { key, .. } | Cmd::Flag { key, .. } | Cmd::SetField { key, .. } => Ev::Changed { key, change: Change::Card, what: String::new(), result: Err(error) },
            Cmd::Comment { key, .. } => Ev::Changed { key, change: Change::Comment(None), what: String::new(), result: Err(error) },
            Cmd::Remote { seq, .. } => Ev::Remote { seq, cards: Err(error) },
            Cmd::Editables { key, req, .. } => Ev::Editables { key, req, result: Err(error), points: None, missed: false },
            Cmd::People { seq, .. } => Ev::People { seq, result: Err(error) },
            Cmd::Delete { key, issue } => Ev::Deleted { key, issue, result: Err(error) },
            Cmd::Jql { seq, .. } => Ev::Jql { seq, cards: Err(error) },
            Cmd::Inbox { req } => Ev::Inbox { req, data: Err(error), cached: false },
            Cmd::DevelopmentItems { issue, kind, req, .. } => Ev::DevelopmentItems { issue, kind, req, result: Err(error) },
            Cmd::CaptureKinds { project } => Ev::CaptureKinds { project, kinds: Err(error) },
            Cmd::CaptureFields { project, kind } => Ev::CaptureFields { project, kind, fields: Err(error) },
            // Not sent: nothing to look for.
            Cmd::Capture { draft, project, .. } => Ev::Captured { draft, project, sent: capture::Sent::Refused(error) },
            Cmd::Confirm { draft, project, .. } => Ev::Captured { draft, project, sent: capture::Sent::Unsure(error) },
            Cmd::CaptureParent { key } => Ev::CaptureParent { key, card: Err(error) },
            Cmd::ProjectBoards { project } => Ev::ProjectBoards { project, boards: Err(error), statuses: Vec::new(), epoch: self.boards_epoch(), read_at: std::time::Instant::now(), complete: false },
            Cmd::BoardCatalog => Ev::BoardCatalog(Err(error)),
            Cmd::BoardConfig { board: id } => Ev::BoardConfig { id, board: Err(error), epoch: self.boards_epoch(), read_at: std::time::Instant::now() },
            _ => return, // nothing waits on it
        };
        self.emit_in(id, ev);
    }

    fn disk_done(&self, failed: bool) {
        let mut q = lock(&self.queues);
        q.disk_busy = false;
        q.disk_failed += usize::from(failed);
        drop(q);
        self.ready.notify_all();
        // A window waiting to close checks again.
        self.wake();
    }

    /// Wakes the window: its `poll` runs soon.
    pub fn wake(&self) {
        if let Some(w) = lock(&self.waker).as_ref() {
            w();
        }
    }

    /// For closing: `None` while files are still being written; else what was lost that the
    /// window hasn't shown yet (taken, in the same look).
    pub fn disk_settled(&self) -> Option<Lost> {
        let q = lock(&self.queues);
        if !q.disk.is_empty() || !q.visits.is_empty() || q.disk_busy {
            return None;
        }
        Some(Lost { filters: q.disk_failed, visits: q.visits_lost, marks: q.marks_lost, board: q.board_failed, themes: q.themes_failed })
    }

    /// Prefetching that hasn't started yet is dropped: the person moved on.
    pub fn clear_prefetch(&self) {
        let mut q = lock(&self.queues);
        q.later.clear();
        q.cached.retain(|j| !matches!(j.cmd, Cmd::Detail { need: Need::Prefetch, .. }));
    }

    /// Events since the last call, minus those of a session that has ended since.
    pub fn drain(&self) -> Vec<Ev> {
        // Taken first: an event pushed after its session's bump comes in the next call.
        let evs = std::mem::take(&mut *lock(&self.inbox));
        let current = self.generation();
        evs.into_iter().filter(|(g, _)| g.is_none_or(|g| g == current)).map(|(_, ev)| ev).collect()
    }

    /// An event for the window whatever the session (account changes, other processes).
    pub fn emit(&self, ev: Ev) {
        self.push(None, ev);
    }

    /// Walks `key` to column `column` of board `board_id`, one transition at a time. The board
    /// (the person picked it: its columns give the order) is read afresh; before each move the
    /// card is read, then read again right before the move, with the session checked, so a
    /// change by someone else stops the walk instead of being undone. Jira has no conditional
    /// transition, so a change landing between that last read and the move can't be ruled out.
    /// Stops, saying the last status seen, when nothing available leads on, when there's a choice
    /// between ways (the person's), or when the card isn't where the last move put it. The number
    /// of moves. With `resume`, the first step is that one, with its values: those set on the
    /// card first, then the board and the card checked again before the move. `walk` gathers
    /// what it learnt on its way, whatever its end.
    #[expect(clippy::too_many_arguments, reason = "the fields of `Cmd::Advance`, borrowed")]
    fn advance(&self, id: u64, client: &Client, key: &str, shown: &Board, column: &str, (from, was): (&str, &str), mut resume: Option<&Resume>, walk: &mut Walk) -> Result<usize, String> {
        let log = |what: &str, e: &dyn std::fmt::Display, last: &str| {
            eprintln!("jbb: avanço de {key}: {what}: {e}");
            format!("{key}: não deu para {what} no Jira (último status confirmado: {last})")
        };
        let ended = |last: &str| format!("Sessão encerrada; {key} parou em {last}");
        // Gone, out of reach, renamed, columns moved: what the person chose no longer holds, and
        // the menu reads the boards afresh next time.
        let forget = || self.forget_board(id, shown.id);
        if self.generation() != id {
            return Err(ended("não lido"));
        }
        let board = client.board(shown.id).map_err(|e| {
            forget();
            log("ler o board", &e, "não lido")
        })?;
        if board != *shown {
            forget();
            return Err(format!("O board {} mudou no Jira desde que o menu abriu; nada foi movido. Abra o menu de novo", shown.name));
        }
        let Some(target) = board.columns.iter().position(|c| c.name == column && !c.statuses.is_empty()) else {
            return Err(format!("{key}: a coluna {column} não existe mais em {} ou não tem status", board.name));
        };
        // The issue the key named when the person chose (else when first read): every read and
        // move goes to it by id, whatever key it has meanwhile.
        let mut at = if was.is_empty() { key.to_owned() } else { was.to_owned() };
        // A column of no status the card's workflows use (deleted from Jira, or only another
        // project's) never takes it: nothing moves toward it. Each read checks it's still in
        // that project (moved, its workflow is another).
        let (_, first_id, project) = client.place_of(&at).map_err(|e| log("ler o card", &e, "não lido"))?;
        // By id from here on: the one chosen, if known; else the one the key names now.
        if !is_issue_id(&first_id) || (!was.is_empty() && first_id != was) {
            return Err(format!("{key}: o Jira não confirmou que é o card escolhido; nada foi movido"));
        }
        at = first_id;
        let live = client.project_statuses(&project).map_err(|e| log("ler os status do projeto", &e, "não lido"))?;
        if live.is_empty() {
            return Err(format!("{key}: o Jira não disse quais status {project} usa; nada foi movido"));
        }
        if !board.columns[target].takes(&live) {
            return Err(format!("{key}: nenhum status da coluna {column} existe no workflow de {project}; nada foi movido"));
        }
        // Read by id: another one in its place (or none said) isn't the card chosen.
        let status_of = |at: &str, last: &str| -> Result<(Status, String), String> {
            let (status, id, now) = client.place_of(at).map_err(|e| log("ler o status", &e, last))?;
            if id != at {
                return Err(format!("{key} não é mais o card que você escolheu; parei em {last}"));
            }
            if now != project {
                return Err(format!("{key} foi para o projeto {now} durante o avanço; parei em {last}"));
            }
            Ok((status, id))
        };
        let mut expected: Option<Status> = None;
        let mut steps = 0;
        let mut last = String::from("não lido");
        let mut first = true;
        // The board as chosen still, or the columns (and the goal) may differ: read again before
        // each move, and before a status read after one decides the walk is done.
        let same_board = |last: &str| -> Result<(), String> {
            let again = client.board(shown.id).map_err(|e| {
                forget();
                log("ler o board", &e, last)
            })?;
            if again != *shown {
                forget();
                return Err(format!("O board {} mudou no Jira durante o avanço; parei em {last}", shown.name));
            }
            Ok(())
        };
        loop {
            if self.generation() != id {
                return Err(ended(&last));
            }
            if steps > 0 {
                same_board(&last)?;
            }
            let (status, read_id) = status_of(&at, &last)?;
            walk.issue = read_id;
            walk.seen = Some(status.clone());
            last.clone_from(&status.name); // `last` names what `seen` holds, always
            // Someone moved it since the person chose: the walk was planned from where it was.
            if std::mem::take(&mut first) && !from.is_empty() && status.id != from {
                return Err(format!("{key} está em {} no Jira, não onde estava quando você escolheu; nada foi movido", status.name));
            }
            if let Some(want) = expected.take() {
                if want.id != status.id {
                    return Err(format!("{key} foi para {} em vez de {}: parei para não atropelar outra mudança", status.name, want.name));
                }
                self.emit_in(id, Ev::Progress { text: format!("{key} em {} (passo {steps})", status.name) });
            }
            let Some(current) = board.column_of(&status.id) else {
                return Err(format!("{key} está em {}, que não aparece em nenhuma coluna de {}", status.name, board.name));
            };
            if current == target {
                return Ok(steps);
            }
            if current > target {
                return Err(format!("{key} já passou de {column} (está em {})", status.name));
            }
            walk.visited.insert(status.id.clone());
            if self.generation() != id {
                return Err(ended(&last));
            }
            let available = client.transitions(&at).map_err(|e| log("ler as transições", &e, &last))?;
            let (t, fill) = match resume.take() {
                // The step Jira refused for want of fields, with them: the same move (to the same
                // status: a workflow edited meanwhile may lead it elsewhere), still offered.
                Some(r) => match available.iter().find(|t| t.id == r.transition.id && t.to.id == r.transition.to.id) {
                    Some(t) => (t, Some(&r.fill)),
                    None => return Err(format!("{key} parou em {last}: a mudança para {} não está mais disponível", r.transition.to.name)),
                },
                None => match next_step(&board, current, target, &available, &walk.visited) {
                    Step::Go(t) => (t, None),
                    Step::Stuck => return Err(format!("{key} parou em {last}: nenhuma transição disponível leva a {column}")),
                    Step::Ambiguous(ts) => {
                        let names: Vec<&str> = ts.iter().map(|t| t.to.name.as_str()).collect();
                        return Err(format!("{key} parou em {last}: há mais de um caminho ({}); escolha o próximo no menu", names.join(", ")));
                    }
                },
            };
            {
                let _moving = lock(&self.moving);
                // The board as chosen, and the card where this step starts, right before writing:
                // a sign-out during the reads stops here, one after waits on `moving`.
                let still = |walk: &mut Walk, last: &mut String| -> Result<(), String> {
                    if self.generation() != id {
                        return Err(ended(last));
                    }
                    same_board(last)?;
                    let (now, _) = status_of(&at, last)?;
                    walk.seen = Some(now.clone());
                    last.clone_from(&now.name);
                    if self.generation() != id {
                        return Err(ended(last));
                    }
                    if now.id != status.id {
                        return Err(match steps {
                            0 => format!("{key} foi para {} enquanto eu decidia o próximo passo; parei sem mexer nele", now.name),
                            n => format!("{key} foi para {} por outra mudança depois de {n} {} do avanço; parei antes do próximo", now.name, if n == 1 { "passo" } else { "passos" }),
                        });
                    }
                    Ok(())
                };
                // Jira refused a write: for want of fields, asked for; the form's own step says
                // Jira's reason, so what's wrong in it can be fixed there.
                let refuse = |e: &jbb_core::Error, what: &str, refusal: Refusal, walk: &mut Walk, last: &str| {
                    if let jbb_core::Error::Fields { fields, guessed, .. } = e {
                        walk.refused = Some((t.clone(), Refusal { bad: fields.clone(), guessed: *guessed, ..refusal }));
                    }
                    let said = log(what, e, last);
                    if fill.is_some() { e.to_string() } else { said }
                };
                still(walk, &mut last)?;
                let mut saved = Vec::new();
                if let Some(edit) = fill.map(|f| &f.edit).filter(|e| !e.is_empty()) {
                    client.set_fields(&at, edit).map_err(|e| refuse(&e, &format!("gravar os campos de {}", t.to.name), Refusal { on_edit: true, ..Refusal::default() }, walk, &last))?;
                    // Set on the card from here on, whatever fails next: said with it.
                    saved = edit.keys().cloned().collect();
                    still(walk, &mut last).map_err(|e| format!("{e} Os campos do formulário já foram gravados no card."))?;
                }
                let screen = fill.map(|f| f.screen.clone()).unwrap_or_default();
                client.transition(&at, &t.id, &screen).map_err(|e| {
                    let e = refuse(&e, &format!("mover para {}", t.to.name), Refusal { saved: saved.clone(), ..Refusal::default() }, walk, &last);
                    if saved.is_empty() { e } else { format!("{e} Os campos do formulário já foram gravados no card.") }
                })?;
                walk.seen = Some(t.to.clone());
                // Jira took the move: that's where it is, whatever fails next.
                last.clone_from(&t.to.name);
            }
            steps += 1;
            expected = Some(t.to.clone());
        }
    }

    /// Jira refused `transition` of card `key` (`issue`: its id or key) as `refusal` says: what
    /// to fill goes to the window ([`Ev::Fields`]), with where the move started (`was`, when
    /// whole; else read now). Whatever can't be read leaves the fields to Jira's own form.
    /// `visited`: a walk's statuses so far (see [`Resume`]).
    #[expect(clippy::too_many_arguments, reason = "the refused move and where it started")]
    fn ask_fields(&self, id: u64, client: &Client, key: &str, issue: &str, was: Option<Was>, transition: Transition, refusal: Refusal, visited: Vec<String>) {
        let read = || client.status_of(issue).ok().filter(|(_, id)| !id.is_empty()).map(|(status, issue)| Was { issue, status: status.id });
        let was = was.filter(|w| !w.issue.is_empty() && !w.status.is_empty()).or_else(read);
        let screen = was.as_ref().and_then(|_| client.transition_fields(issue, &transition.id).ok());
        let elsewhere = refusal.on_edit || (!refusal.guessed && screen.as_ref().is_some_and(|s| refusal.bad.iter().any(|b| !s.iter().any(|f| f.id == *b))));
        let editable = if elsewhere && screen.is_some() { client.edit_fields(issue).unwrap_or_default() } else { Vec::new() };
        let fields = needed(screen.unwrap_or_default(), editable, &refusal.bad, refusal.on_edit, refusal.guessed);
        // Nowhere to start from: only Jira's form (the fields stay unsupported, sending refused).
        let fields = if was.is_some() { fields } else { fields.into_iter().map(|n| Needed { field: capture::Field { input: capture::Input::Unsupported, ..n.field }, ..n }).collect() };
        self.emit_in(id, Ev::Fields { key: key.to_owned(), was: was.unwrap_or_default(), transition, fields, saved: refusal.saved, visited });
    }

    /// The boards of `project`, cached when the list is complete. A board found unusable meanwhile
    /// (see `forget_board`) must not come back from a reading made before: that reading starts
    /// over. On failure none: the menu just lacks "Avançar até", asked again next time.
    fn discover(&self, client: &Client, id: u64, project: String) -> Vec<Board> {
        self.read_boards(client, id, project).map(|(b, ..)| b).unwrap_or_default()
    }

    /// [`Engine::discover`], telling a failure (`None`), whether the list is complete, and when
    /// the reading started (kept with the cached copy).
    fn read_boards(&self, client: &Client, id: u64, project: String) -> Option<(Vec<Board>, bool, std::time::Instant)> {
        for _ in 0..3 {
            let epoch = self.boards_epoch.load(Ordering::SeqCst);
            let started = std::time::Instant::now();
            let (boards, complete) = client.project_boards(&project, &|| self.generation() == id).ok()?;
            let mut cache = lock(&self.boards);
            if self.boards_epoch.load(Ordering::SeqCst) == epoch {
                if complete {
                    cache.insert((id, project), (started, boards.clone()));
                }
                return Some((boards, complete, started));
            }
        }
        None
    }

    /// Bumped whenever a board is forgotten: boards read before then may include it.
    pub fn boards_epoch(&self) -> u64 {
        self.boards_epoch.load(Ordering::SeqCst)
    }

    /// Board `board` no longer holds as the menu showed it: dropped from the cache, and any
    /// discovery on its way reads again.
    fn forget_board(&self, session: u64, board: u64) {
        let mut cache = lock(&self.boards);
        // Only for the session that found it so: another one's boards (the same id on another
        // site, say) stay, and its readings aren't started over.
        if self.generation() != session {
            return;
        }
        let epoch = self.boards_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        lock(&self.forgotten).insert((session, board), epoch);
        cache.retain(|&(s, _), (_, bs)| s != session || bs.iter().all(|b| b.id != board));
    }

    /// Whether board `board` was found changed after epoch `read` (when it was read): what was
    /// offered from that reading no longer holds.
    pub fn board_forgotten_since(&self, board: u64, read: u64) -> bool {
        lock(&self.forgotten).get(&(self.generation(), board)).is_some_and(|&e| e > read)
    }

    /// As an advance does on finding board `board` changed.
    /// Whether a command like `cmd` waits to run (no worker takes it on an idle engine).
    #[cfg(test)]
    pub fn waits(&self, mut cmd: impl FnMut(&Cmd) -> bool) -> bool {
        let q = lock(&self.queues);
        q.now.iter().chain(&q.projects).any(|j| cmd(&j.cmd))
    }

    /// As a worker does on taking the development lookup: running, no longer waiting.
    #[cfg(test)]
    pub fn run_development(&self) -> bool {
        lock(&self.queues).development.take().is_some()
    }

    /// The pull request waiting to be read, if any.
    #[cfg(test)]
    pub fn pull_request_waiting(&self) -> Option<(String, u64)> {
        match lock(&self.queues).pull_request.as_ref().map(|j| &j.cmd) {
            Some(Cmd::PullRequest { url, req }) => Some((url.clone(), *req)),
            _ => None,
        }
    }

    #[cfg(test)]
    pub fn forget_board_now(&self, board: u64) {
        self.forget_board(self.generation(), board);
    }

    /// An event of session `id`: dropped now or when taken if that session has ended.
    fn emit_in(&self, id: u64, ev: Ev) {
        if self.generation() == id {
            self.push(Some(id), ev);
        }
    }

    fn push(&self, id: Option<u64>, ev: Ev) {
        lock(&self.inbox).push((id, ev));
        self.wake();
    }

    fn next(&self, role: Role) -> Result<Job, Own> {
        let mut q = lock(&self.queues);
        loop {
            let job = match role {
                Role::Account => match q.account.pop_front() {
                    Some(c) => return Err(Own::Cmd(c)),
                    None => q.local.pop_front().or_else(|| q.cached.pop_front()),
                },
                Role::Disk => match q.disk.pop_front() {
                    Some(c) => {
                        q.disk_busy = true;
                        return Err(Own::Cmd(c));
                    }
                    None => match q.visits.pop_front() {
                        Some(v) => {
                            q.disk_busy = true;
                            return Err(Own::Visit(Box::new(v)));
                        }
                        None => None,
                    },
                },
                Role::Now => q.now.pop_front(),
                Role::Any => q.now.pop_front().or_else(|| {
                    if !q.gathering
                        && let Some(job) = q.gather.take()
                    {
                        q.gathering = true;
                        return Some(job);
                    }
                    if !q.reading_development
                        && let Some(job) = q.development.take()
                    {
                        q.reading_development = true;
                        return Some(job);
                    }
                    if !q.reading_pr
                        && let Some(job) = q.pull_request.take()
                    {
                        q.reading_pr = true;
                        return Some(job);
                    }
                    if q.discovering {
                        return q.later.pop_front();
                    }
                    let job = q.columns.take().or_else(|| q.projects.pop_front()).or_else(|| q.later.pop_front());
                    q.discovering = job.as_ref().is_some_and(|j| discovers(&j.cmd));
                    job
                }),
            };
            if let Some(job) = job {
                return Ok(job);
            }
            q = self.ready.wait(q).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn work(self: Arc<Self>, role: Role) {
        // Each worker keeps its own client and cache connection for the current session.
        let mut current: Option<(u64, Client, Option<Store>)> = None;
        loop {
            let Job { session: id, sent, cmd } = match self.next(role) {
                Ok(job) => job,
                Err(Own::Visit(v)) => {
                    self.record(*v);
                    continue;
                }
                Err(Own::Cmd(Cmd::SaveFilters { slug, view, edit, account })) => {
                    let failed = crate::filters::save(&slug, &view, &edit).err();
                    if let Some(e) = &failed {
                        eprintln!("jbb: não deu para guardar os filtros: {e}");
                    }
                    self.disk_done(failed.is_some());
                    if failed.is_some() {
                        self.emit(Ev::FiltersNotSaved { account });
                    }
                    continue;
                }
                Err(Own::Cmd(Cmd::LoadFilters { slug, account })) => {
                    let saved = crate::filters::load(&slug).map_err(|e| e.to_string());
                    self.emit(Ev::FiltersLoaded { account, saved });
                    self.disk_done(false);
                    continue;
                }
                Err(Own::Cmd(Cmd::LoadBoardPrefs)) => {
                    self.emit(Ev::BoardPrefs(crate::kanban::load().map_err(|e| e.to_string())));
                    self.disk_done(false);
                    continue;
                }
                Err(Own::Cmd(Cmd::SaveBoardPrefs(edit))) => {
                    // Counted apart from the filters: told on closing as what it is.
                    let failed = crate::kanban::save(&edit).err();
                    if let Some(e) = &failed {
                        eprintln!("jbb: não deu para guardar as preferências do quadro: {e}");
                        lock(&self.queues).board_failed += 1;
                    }
                    self.disk_done(false);
                    if failed.is_some() {
                        self.emit(Ev::BoardPrefsNotSaved);
                    }
                    continue;
                }
                Err(Own::Cmd(Cmd::LoadThemes { seq })) => {
                    self.emit(Ev::Themes { seq, catalog: jbb_core::themes::load() });
                    self.disk_done(false);
                    continue;
                }
                Err(Own::Cmd(Cmd::WriteThemes { seq, change })) => {
                    let done = jbb_core::themes::change(&change);
                    if let Err(e) = &done {
                        eprintln!("jbb: não deu para guardar o tema: {}", e.why);
                        lock(&self.queues).themes_failed += 1;
                    }
                    // What is saved now, the change made or not, replaces what the window shows.
                    let (catalog, failed) = match done {
                        Ok((c, _)) => (c, None),
                        Err(e) => (jbb_core::themes::load(), Some(e)),
                    };
                    self.disk_done(false);
                    if let Some(e) = failed {
                        self.emit(Ev::ThemesNotSaved { seq, why: e.why, saved: e.saved });
                    }
                    self.emit(Ev::Themes { seq, catalog });
                    continue;
                }
                Err(Own::Cmd(account)) => {
                    self.account(account);
                    continue;
                }
            };
            // A discovery frees its slot however it ends (run, or dropped with its session).
            let _slot = discovers(&cmd).then(|| Discovery(&self));
            let _gathering = matches!(cmd, Cmd::Inbox { .. }).then(|| Gathering(&self));
            let _searching = matches!(cmd, Cmd::Development { .. }).then(|| ReadingDevelopment(&self));
            let _reading_pr = matches!(cmd, Cmd::PullRequest { .. }).then(|| ReadingPr(&self));
            let (cfg, client) = match self.session.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
                Some(s) if s.id == id && self.generation() == id => (s.cfg.clone(), s.client.clone()),
                _ => {
                    // Sent under a session that has ended: never run it under another.
                    if current.as_ref().is_some_and(|(at, ..)| *at != self.generation()) {
                        current = None;
                    }
                    continue;
                }
            };
            if current.as_ref().is_none_or(|(at, ..)| *at != id) {
                current = client.map(|client| (id, client, Store::open_for(&cfg).ok()));
                if let Some((_, client, Some(store))) = current.as_ref() {
                    seed_flag_field(client, store);
                }
            } else if let Some((_, client, store @ None)) = current.as_mut() {
                *store = Store::open_for(&cfg).ok(); // busy or locked last time: tried again
                if let Some(store) = store.as_ref() {
                    seed_flag_field(client, store);
                }
            }
            let Some((_, client, store)) = current.as_mut() else { continue };
            if role == Role::Account
                && let cmd @ Cmd::Detail { .. } = cmd
            {
                self.detail_cached(Job { session: id, sent, cmd }, store);
                continue;
            }
            // The cache answers before the account is checked (Boot shows it, then checks);
            // everything else waits for Jira to answer for the right account.
            if !matches!(cmd, Cmd::Local { .. } | Cmd::Boot | Cmd::Development { .. } | Cmd::PullRequest { .. })
                && let Err(e) = self.account_holds(id, client, store)
            {
                self.refuse(id, cmd, e);
                continue;
            }
            let local = matches!(cmd, Cmd::Local { .. } | Cmd::Development { .. } | Cmd::PullRequest { .. });
            self.run(id, sent, cmd, client, store);
            if !local {
                self.visits_online(id, client, store);
            }
        }
    }

    /// Load, sign in, forget: one at a time, in the order asked.
    fn account(&self, cmd: Cmd) {
        match cmd {
            Cmd::Load => match Config::load() {
                None => self.emit(Ev::Loaded(None)),
                Some(cfg) => match verified(cfg.clone()) {
                    Ok(cfg) => {
                        self.begin_session(cfg.clone(), false);
                        self.emit(Ev::Loaded(Some(cfg)));
                    }
                    Err(error) => self.emit(Ev::Rejected { cfg: Some(cfg), error }),
                },
            },
            Cmd::SignIn(cfg) => {
                let result = Client::new(&cfg).map_err(|e| e.to_string()).and_then(|client| {
                    let me = client.myself().map_err(|e| e.to_string())?;
                    let cfg = cfg.with_account(me.account_id.clone());
                    cfg.save().map_err(|e| format!("Não deu para salvar a configuração: {e}"))?;
                    if let Ok(s) = Store::open_for(&cfg) {
                        let _ = s.set("me", &me);
                    }
                    self.begin_session(cfg.clone(), true);
                    Ok((cfg, me))
                });
                self.emit(Ev::SignedIn(result));
            }
            Cmd::Forget => {
                drop(lock(&self.moving)); // a move already let through lands first
                self.emit(Ev::SignedOut(Config::forget().map_err(|e| format!("Não deu para apagar as credenciais salvas: {e}"))));
            }
            _ => unreachable!("only account commands go to the account queue"),
        }
    }

    /// Brings "Abertos aqui" up to date with Jira once per session, the first time a command gets
    /// through to it with the account confirmed (the boot, or any later one if that was offline).
    /// A pass cut short (offline, Jira asking to slow down, the state or the cache unavailable) is
    /// tried again after a while, on a later command.
    fn visits_online(&self, id: u64, client: &Client, store: &mut Option<Store>) {
        if !self.session.read().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|s| s.id == id && s.checked) {
            return;
        }
        {
            let mut v = lock(&self.visits_found);
            let due = match *v {
                Found::Done(s) | Found::Running(s) => s != id,
                Found::RetryAt(s, at) => s != id || std::time::Instant::now() >= at,
                Found::Never => true,
            };
            if !due {
                return;
            }
            *v = Found::Running(id);
        }
        let Some(cfg) = self.session.read().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|s| s.id == id).map(|s| s.cfg.clone()) else { return };
        let _ = self.fields(id, client, store); // the cards it reads carry the flag
        let mut changed = false;
        let outcome = self.find_visited(&cfg, client, store, &mut changed);
        // What came is shown, even if the rest waits; a pass that found everything already on disk
        // (another window brought it) shows it too.
        if changed || outcome.is_ok() {
            lock(&self.queues).visits.push_back(Visit { session: id, cfg, job: Visiting::List });
            self.ready.notify_all();
        }
        let mut v = lock(&self.visits_found);
        if *v == Found::Running(id) {
            *v = match outcome {
                Ok(()) => Found::Done(id),
                Err(wait) => Found::RetryAt(id, std::time::Instant::now() + wait),
            };
        }
    }

    /// One pass of [`Engine::visits_online`]: each visit known only by its key (imported from a
    /// cache before version 3) takes its issue's id, found by that key, old or new. Then the
    /// visits are walked from the most recent, and the cards the cache lacks (it starts empty on
    /// an upgrade) read, until the first [`SEEN_SHOWN`] it can show are known or the visits run
    /// out. A card Jira answers 404 for (deleted, or out of reach for now) is skipped and asked
    /// again in a later pass, ten minutes on; its visit goes only after 404s on
    /// [`jbb_core::state_db::MISSES`] different days (see `StateDb::missed`).
    /// `changed`: the visits or their cards changed. `Err`: how long to wait before another pass
    /// (what Jira asked for, if longer than a local failure's).
    fn find_visited(&self, cfg: &Config, client: &Client, store: &mut Option<Store>, changed: &mut bool) -> Result<(), std::time::Duration> {
        use jbb_core::Error;
        use std::time::Duration;
        let later = |e: &Error| match e {
            Error::RateLimited { retry_after, .. } => Some(pause(*retry_after)),
            Error::Network(_) | Error::Http(500.., _) => Some(Duration::from_secs(60)),
            _ => None,
        };
        let local = |e: &dyn std::fmt::Display| {
            eprintln!("jbb: cards abertos não atualizados agora: {e}");
            Duration::from_secs(30)
        };
        // A visit Jira answered 404 for stays (see `StateDb::missed`) and is asked again later.
        const MISSED_AGAIN: Duration = Duration::from_secs(600);
        let mut missed = false;
        let mut state = StateDb::open_for(cfg).map_err(|e| local(&e))?;
        let cache = store.as_mut().ok_or_else(|| local(&"cache indisponível"))?;
        let provisional = state.provisional(VISITS_KEPT).map_err(|e| local(&e))?;
        let (valid, invalid): (Vec<_>, Vec<_>) = provisional.into_iter().partition(|v| jbb_core::model::looks_like_key(&v.key));
        for v in &invalid {
            state.forget(v).map_err(|e| local(&e))?;
            *changed = true;
        }
        for batch in valid.chunks(50) {
            // One search for the batch. It answers a moved card under its new key, and a key Jira
            // doesn't know fails it whole: those not answered under their own key are asked one by
            // one (a GET follows a move).
            let keys: Vec<&str> = batch.iter().map(|v| v.key.as_str()).collect();
            let mut found: Vec<Card> = match client.search(&format!("key in ({})", keys.join(", ")), batch.len()) {
                Ok(cards) => cards,
                Err(Error::Ended) => return Ok(()),
                Err(e) => match later(&e) {
                    Some(wait) => return Err(wait),
                    None => Vec::new(),
                },
            };
            let mut resolved: Vec<(&str, Card)> = Vec::new();
            for v in batch {
                if let Some(c) = found.iter().find(|c| c.key == v.key) {
                    resolved.push((&v.key, c.clone()));
                    continue;
                }
                match client.card(&v.key) {
                    Ok(c) => {
                        found.push(c.clone());
                        resolved.push((&v.key, c));
                    }
                    Err(Error::Ended) => return Ok(()),
                    Err(Error::Http(404, _)) => {
                        *changed |= state.missed(v, time::now_ms()).map_err(|e| local(&e))?;
                        missed = true;
                    }
                    Err(e) => {
                        if let Some(wait) = later(&e) {
                            // What this batch found so far stays.
                            keep_resolved(&mut state, cache, &found, &resolved, changed).map_err(|e| local(&e).max(wait))?;
                            return Err(wait);
                        }
                    }
                }
            }
            keep_resolved(&mut state, cache, &found, &resolved, changed).map_err(|e| local(&e))?;
        }
        // The cards to show, from the most recent visit (each asked once).
        let mut asked: HashSet<String> = HashSet::new();
        loop {
            let visits = state.visits(VISITS_KEPT).map_err(|e| local(&e))?;
            let mut shown: HashSet<String> = HashSet::new();
            let mut missing: Vec<&jbb_core::state_db::Visit> = Vec::new();
            for v in &visits {
                if shown.len() + missing.len() >= SEEN_SHOWN || missing.len() >= 50 {
                    break;
                }
                let card = match &v.issue_id {
                    Some(i) => cache.card_by_id(i),
                    None => cache.card(&v.key),
                };
                match (card, &v.issue_id) {
                    (Some(c), _) => {
                        shown.insert(c.key);
                    }
                    (None, Some(i)) if !asked.contains(i) && jbb_core::model::is_issue_id(i) => missing.push(v),
                    _ => {}
                }
            }
            if missing.is_empty() {
                return if missed { Err(MISSED_AGAIN) } else { Ok(()) };
            }
            let ids: Vec<&str> = missing.iter().filter_map(|v| v.issue_id.as_deref()).collect();
            asked.extend(ids.iter().map(|i| (*i).to_owned()));
            let mut found: Vec<Card> = match client.search(&format!("id in ({})", ids.join(", ")), ids.len()) {
                Ok(cards) => cards,
                Err(Error::Ended) => return Ok(()),
                Err(e) => match later(&e) {
                    Some(wait) => return Err(wait),
                    None => Vec::new(),
                },
            };
            let mut deferred = None;
            let unanswered: Vec<&jbb_core::state_db::Visit> = missing.iter().copied().filter(|v| !found.iter().any(|c| Some(c.id.as_str()) == v.issue_id.as_deref())).collect();
            for v in unanswered {
                let Some(i) = v.issue_id.as_deref() else { continue };
                match client.card_by_id(i) {
                    Ok(c) => found.push(c),
                    Err(Error::Ended) => return Ok(()),
                    Err(Error::Http(404, _)) => {
                        *changed |= state.missed(v, time::now_ms()).map_err(|e| local(&e))?;
                        missed = true;
                    }
                    Err(e) => {
                        if let Some(wait) = later(&e) {
                            deferred = Some(wait);
                            break;
                        }
                    }
                }
            }
            if !found.is_empty() {
                let fail = |e: &dyn std::fmt::Display| deferred.map_or_else(|| local(e), |wait| local(e).max(wait));
                cache.put_cards(&found).map_err(|e| fail(&e))?;
                for c in &found {
                    state.found(&c.id).map_err(|e| fail(&e))?;
                }
                *changed = true;
            }
            if let Some(wait) = deferred {
                return Err(wait);
            }
        }
    }

    /// The site's custom field ids: from the session, else the cache, else Jira (once). A pause
    /// Jira asked for fails it, so the caller sends nothing more; any other failure reads as none.
    fn fields(&self, id: u64, client: &Client, store: &Option<Store>) -> Result<FieldIds, String> {
        if let Some(f) = self.session.read().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|s| s.id == id).and_then(|s| s.fields.clone()) {
            client.set_flag_field(f.flagged.clone());
            return Ok(f);
        }
        // "fields.v2": the earlier entry predates `flagged`, which it would read as absent.
        let ids = match store.as_ref().and_then(|s| s.get::<FieldIds>("fields.v2")) {
            Some(ids) => Some(ids),
            None => match client.field_ids() {
                Ok(ids) => {
                    if let Some(s) = store {
                        let _ = s.set("fields.v2", &ids);
                    }
                    Some(ids)
                }
                Err(e @ jbb_core::Error::RateLimited { .. }) => return Err(e.to_string()),
                // This reading goes without sprint and points; the next one asks again.
                Err(_) => return Ok(FieldIds::default()),
            },
        };
        let ids = ids.unwrap_or_default();
        client.set_flag_field(ids.flagged.clone());
        if let Some(s) = self.session.write().unwrap_or_else(|e| e.into_inner()).as_mut().filter(|s| s.id == id) {
            s.fields = Some(ids.clone());
        }
        Ok(ids)
    }

    fn run(&self, id: u64, sent: i64, cmd: Cmd, client: &Client, store: &mut Option<Store>) {
        match cmd {
            Cmd::Boot => {
                // "Abertos aqui" is read in line after the openings still being written (of a session
                // before this one, signed out and back in): it has them all, in order.
                let cfg = self.session.read().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|s| s.id == id).map(|s| s.cfg.clone());
                if let Some(cfg) = cfg {
                    lock(&self.queues).visits.push_back(Visit { session: id, cfg, job: Visiting::List });
                    self.ready.notify_all();
                }
                let s = store.as_ref();
                let projects = s.map(Store::projects).unwrap_or_default();
                let filters: Vec<Filter> = s.and_then(|s| s.get("filters")).unwrap_or_default();
                let lists = s.map(|s| boot_lists(s, &projects.1, &filters)).unwrap_or_default();
                self.emit_in(
                    id,
                    Ev::Booted {
                        me: s.and_then(|s| s.get("me")),
                        lists,
                        filters,
                        projects,
                        capture_project: s.and_then(|s| s.get(CAPTURE_PROJECT)),
                        boards: Box::new(s.and_then(|s| s.get(KEPT_BOARDS)).unwrap_or_default()),
                    },
                );
                // The inbox as last read, with my readings and triage as they are now.
                let rows: Option<Vec<jbb_core::inbox::Row>> = s.and_then(|s| s.get("inbox"));
                let cfg = cfg_of(self, id);
                let state = cfg.as_ref().map(StateDb::open_for);
                if let (Some(rows), Some(Ok(state)), Some(cfg)) = (rows, state, &cfg) {
                    let weights = jbb_core::settings::Settings::load(cfg).map(|s| s.inbox).unwrap_or_default();
                    let data = InboxData { rows, notices: gather::stored_notices(store), reads: state.reads().unwrap_or_default(), triages: state.triages().unwrap_or_default(), weights, zone: gather::stored_zone(store), unfinished: false };
                    self.emit_in(id, Ev::Inbox { req: 0, data: Ok(Box::new(data)), cached: true });
                }
                if self.account_holds(id, client, store).is_err() {
                    return; // offline: the cache shown stands; the next call checks again
                }
                if let Ok(f) = client.favourite_filters() {
                    if let Some(s) = store.as_ref() {
                        let _ = s.set("filters", &f);
                    }
                    self.emit_in(id, Ev::Filters(f));
                }
                let _ = self.fields(id, client, store);
            }
            Cmd::Inbox { req } => {
                let data = self.gather_inbox(id, client, store).map(Box::new);
                self.emit_in(id, Ev::Inbox { req, data, cached: false });
            }
            Cmd::List { id: list, jql, req, reconcile } => {
                let _ = self.fields(id, client, store); // the flag's field, so the cards read it
                let cards = client.search_all(&jql, 300, &reconcile).map(|(c, _)| c).map_err(|e| e.to_string());
                // The projects of the person's own work (or, with none assigned and no scope yet,
                // of what they've been looking at) scope the sprint lists. Decided in the same
                // transaction that accepts the answer, so "mine" always wins over "recent".
                let projects = match (&cards, store.as_mut()) {
                    (Ok(cards), Some(s)) => {
                        s.put_list(&list, &jql, cards, sent, |known| rescope(&list, cards, &known)).map(|(_, p)| p).unwrap_or(None)
                    }
                    _ => None,
                };
                self.emit_in(id, Ev::List { id: list, jql, req, cards, projects });
            }
            Cmd::Detail { key, id: issue, need } => {
                let prefetch = need == Need::Prefetch;
                let refetch = matches!(need, Need::Refetch(_));
                // A refetch runs on its own, outside `inflight`: the reading in flight (if any)
                // still reports as asked, and nothing else ever joins the refetch.
                if !refetch {
                    let mut q = lock(&self.queues);
                    match q.inflight.get_mut(&(id, key.clone(), issue.clone())) {
                        // Already on its way: its answer will be shown, errors included.
                        Some(waited) => {
                            *waited |= !prefetch;
                            return;
                        }
                        None => {
                            q.inflight.insert((id, key.clone(), issue.clone()), !prefetch);
                        }
                    }
                }
                let mut detail = self.fields(id, client, store).and_then(|ids| client.detail(if issue.is_empty() { &key } else { &issue }, &ids, true).map_err(|e| e.to_string()));
                let mut read = None;
                if let (Ok(d), Some(s)) = (&mut detail, store.as_mut()) {
                    // The children as the cache has them now, joined with these by when their
                    // searches started (another window may have searched since), in its order and
                    // each as its newest copy, read in the same transaction. Those this reading got
                    // whole go apart: read from Jira, even if no longer in the list.
                    if let Ok(jbb_core::store::Stored { children: j, brought, card }) = s.put_detail(d) {
                        let jira = d.children[..d.full_children.min(d.children.len())].to_vec();
                        // Newer in the cache (another window) than any child brought, read whole or
                        // embedded, even if no longer in the list.
                        let cache = brought.into_iter().filter(|c| d.children.iter().any(|r| r.key == c.key && r.updated_ms < c.updated_ms)).collect();
                        let card = Some(card).filter(|c| c.updated_ms > d.card.updated_ms);
                        read = Some(Box::new(Read { jira, cache, card }));
                        d.children_from(&j);
                    }
                }
                // Recorded with the card as Jira gave it, cached or not.
                if let Ok(d) = &detail {
                    self.opened(id, &key, &d.card.key, &d.card.id);
                }
                let waited = if refetch { true } else { lock(&self.queues).inflight.remove(&(id, key.clone(), issue.clone())).unwrap_or(!prefetch) };
                if !waited && detail.is_err() {
                    return; // a failed prefetch isn't worth an error on screen
                }
                self.emit_in(id, Ev::Detail { key, detail: detail.map(Box::new), cached: false, need, read });
            }
            Cmd::StartT3Thread { key, issue } => {
                let result = (|| {
                    let cfg = cfg_of(self, id).ok_or("Sessão encerrada")?;
                    let settings = jbb_core::settings::Settings::load(&cfg)?;
                    // Unset: T3 Code's "No project"; the agent finds the repositories on its own.
                    let project = settings.t3_project.as_deref().map(str::trim).filter(|p| !p.is_empty());
                    let fields = self.fields(id, client, store)?;
                    let detail = client.detail(if issue.is_empty() { &key } else { &issue }, &fields, false).map_err(|e| e.to_string())?;
                    let hint = project.is_none().then(|| {
                        let path = jbb_core::settings::Settings::path_for(&cfg).map(|p| p.display().to_string()).unwrap_or_else(|_| "settings.toml".into());
                        format!("Abra uma conversa em No project no T3 Code uma vez ou preencha t3_project em {path} com o ID ou caminho absoluto de um projeto do T3 Code.")
                    });
                    let child = self.write(id, || jbb_core::t3::start(project, &detail.card.key))?;
                    jbb_core::t3::finish(child, &cfg, &detail, hint.as_deref())?;
                    Ok(detail.card.key)
                })();
                self.emit_in(id, Ev::T3Thread(result));
            }
            Cmd::Transitions { key, req, issue } => {
                let list = client.transitions(if issue.is_empty() { &key } else { &issue }).map_err(|e| e.to_string());
                self.emit_in(id, Ev::Transitions { key, req, list });
            }
            Cmd::Transition { key, transition, was, fill } => {
                let target = was.as_ref().map_or(key.as_str(), |w| if w.issue.is_empty() { key.as_str() } else { w.issue.as_str() });
                let fill = fill.map(|f| *f).unwrap_or_default();
                let mut refused: Option<Refusal> = None;
                let result = self.write(id, || {
                    // Still where the person moved it from: before setting fields, and again
                    // before the move (someone may move it in between).
                    let still = || -> Result<(), String> {
                        if let Some(was) = was.as_ref().filter(|w| !w.status.is_empty()) {
                            let (now, _) = client.status_of(target).map_err(|e| e.to_string())?;
                            if now.id != was.status {
                                return Err(format!("{key} está em {} no Jira, não onde estava; nada foi movido", now.name));
                            }
                        }
                        Ok(())
                    };
                    let note = |e: jbb_core::Error, refusal: Refusal, refused: &mut Option<Refusal>| {
                        if let jbb_core::Error::Fields { fields, guessed, .. } = &e {
                            *refused = Some(Refusal { bad: fields.clone(), guessed: *guessed, ..refusal });
                        }
                        e.to_string()
                    };
                    still()?;
                    if fill.edit.is_empty() {
                        return client.transition(target, &transition.id, &fill.screen).map_err(|e| note(e, Refusal::default(), &mut refused));
                    }
                    client.set_fields(target, &fill.edit).map_err(|e| note(e, Refusal { on_edit: true, ..Refusal::default() }, &mut refused))?;
                    // Set on the card from here on, whatever fails next: said with it.
                    let saved = fill.edit.keys().cloned().collect();
                    still()
                        .and_then(|()| client.transition(target, &transition.id, &fill.screen).map_err(|e| note(e, Refusal { saved, ..Refusal::default() }, &mut refused)))
                        .map_err(|e| format!("{e} Os campos do formulário já foram gravados no card."))
                });
                if let Some(refusal) = refused {
                    self.ask_fields(id, client, &key, target, was.as_deref().cloned(), (*transition).clone(), refusal, Vec::new());
                }
                self.emit_in(id, Ev::Changed { key: key.clone(), change: Change::Card, what: format!("{key} → {}", transition.to.name), result });
            }
            Cmd::Columns { key, project, status, req } => {
                let epoch = self.boards_epoch.load(Ordering::SeqCst);
                const FRESH: std::time::Duration = std::time::Duration::from_secs(300);
                let cached = lock(&self.boards).get(&(id, project.clone())).filter(|(at, _)| at.elapsed() < FRESH).map(|(_, b)| b.clone());
                let boards = match cached {
                    Some(b) => b,
                    None => self.discover(client, id, project.clone()),
                };
                // Boards that map where the card is; the person picks one by name.
                let boards: Vec<Board> = boards.into_iter().filter(|b| b.column_of(&status).is_some()).collect();
                // What the project's workflows use: a column of none of it can't take the card.
                let statuses = if boards.is_empty() {
                    Vec::new()
                } else {
                    client.project_statuses(&project).unwrap_or_else(|e| {
                        eprintln!("jbb: status de {project}: {e}");
                        Vec::new()
                    })
                };
                self.emit_in(id, Ev::Columns { key, req, status, boards, statuses, epoch });
            }
            Cmd::ProjectBoards { project } => {
                let epoch = self.boards_epoch.load(Ordering::SeqCst);
                const FRESH: std::time::Duration = std::time::Duration::from_secs(300);
                let cached = lock(&self.boards).get(&(id, project.clone())).filter(|(at, _)| at.elapsed() < FRESH).map(|(at, b)| (b.clone(), true, *at));
                let read = match cached {
                    Some(b) => Ok(b),
                    None => self.read_boards(client, id, project.clone()).ok_or_else(|| format!("Não deu para ler os boards de {project}")),
                };
                let complete = read.as_ref().is_ok_and(|(_, c, _)| *c);
                let read_at = read.as_ref().map_or_else(|_| std::time::Instant::now(), |(_, _, at)| *at);
                let statuses = client.project_statuses(&project).unwrap_or_else(|e| {
                    eprintln!("jbb: status de {project}: {e}");
                    Vec::new()
                });
                // A reading in part keeps the boards it left out (as the window does).
                if let Ok((boards, complete, _)) = &read {
                    // Not over a newer reading (another window's, say).
                    let read_ms = time::now_ms() - i64::try_from(read_at.elapsed().as_millis()).unwrap_or(i64::MAX);
                    self.keep_boards_read(store, epoch, |kept| {
                        kept.keep_project(&project, read_ms, boards, *complete);
                    });
                }
                self.emit_in(id, Ev::ProjectBoards { project, boards: read.map(|(b, ..)| b), statuses, epoch, read_at, complete });
            }
            Cmd::BoardCatalog => {
                let boards = client.board_catalog(&|| self.generation() == id).map_err(|e| e.to_string());
                self.emit_in(id, Ev::BoardCatalog(boards));
            }
            Cmd::BoardConfig { board } => {
                let epoch = self.boards_epoch();
                let read_at = std::time::Instant::now();
                let read_ms = time::now_ms();
                let config = match client.board(board) {
                    Ok(config) => Ok(Some(config)),
                    Err(jbb_core::Error::Http(403 | 404, _)) => Ok(None),
                    Err(e) => Err(e.to_string()),
                };
                if let Ok(config) = &config {
                    self.keep_boards_read(store, epoch, |kept| kept.keep_picked(board, read_ms, config.clone()));
                }
                self.emit_in(id, Ev::BoardConfig { id: board, board: config, epoch, read_at });
            }
            Cmd::BoardMembers { board, predicate, ids, seq } => {
                let asked: Vec<String> = ids.iter().map(|(id, _)| id.clone()).collect();
                let asked_ms = time::now_ms();
                let (picked, settled) = match client.members(&predicate, &asked) {
                    Ok(m) => {
                        let settled: HashSet<String> = m.settled.into_iter().chain(m.picked.iter().cloned()).collect();
                        if !settled.is_empty() {
                            let now = time::now_ms();
                            Self::keep_boards(store, |kept| {
                                let (at, by) = kept.members.entry(predicate.clone()).or_default();
                                *at = now;
                                // Each answer over an older one only: about an older version, or
                                // the same asked before (another window's may be newer).
                                for (id, v) in ids.iter().filter(|(id, _)| settled.contains(id)) {
                                    if by.get(id).is_none_or(|&(_, old, at)| (*v, asked_ms) >= (old, at)) {
                                        by.insert(id.clone(), (m.picked.contains(id), *v, asked_ms));
                                    }
                                }
                                if by.len() > MEMBERS_KEPT {
                                    let mut all: Vec<_> = by.drain().collect();
                                    all.sort_unstable_by_key(|&(_, (_, v, at))| std::cmp::Reverse((v, at)));
                                    all.truncate(MEMBERS_KEPT);
                                    by.extend(all);
                                }
                                if kept.members.len() > FILTERS_KEPT {
                                    let mut all: Vec<_> = kept.members.drain().collect();
                                    all.sort_unstable_by_key(|(_, (at, _))| std::cmp::Reverse(*at));
                                    all.truncate(FILTERS_KEPT);
                                    kept.members.extend(all);
                                }
                            });
                        }
                        (m.picked, settled)
                    }
                    Err(e) => {
                        eprintln!("jbb: cards do board {board}: {e}");
                        (HashSet::new(), HashSet::new())
                    }
                };
                self.emit_in(id, Ev::BoardMembers { predicate, seq, picked, settled });
            }
            Cmd::Advance { key, board, column, from, issue: was, resume } => {
                let mut walk = Walk { visited: resume.as_ref().map(|r| r.visited.iter().cloned().collect()).unwrap_or_default(), ..Walk::default() };
                let result = self.advance(id, client, &key, &board, &column, (&from, &was), resume.as_deref(), &mut walk);
                let Walk { seen, issue, visited, refused } = walk;
                // Refused at a step: it started where the walk last read the card, and goes on
                // from there with the fields (see `Resume`).
                if let Some((t, refusal)) = refused {
                    let at = seen.as_ref().map(|s| Was { issue: issue.clone(), status: s.id.clone() });
                    self.ask_fields(id, client, &key, if issue.is_empty() { &key } else { &issue }, at, t, refusal, visited.into_iter().collect());
                }
                self.emit_in(id, Ev::Walked { key: key.clone(), status: seen, issue });
                if let Err(e) = &result {
                    eprintln!("jbb: avanço de {key} até {column} parou: {e}");
                }
                let what = match &result {
                    Ok(0) => format!("{key} já está em {column}"),
                    Ok(n) => format!("{key} → {column} ({n} {})", if *n == 1 { "passo" } else { "passos" }),
                    Err(_) => String::new(),
                };
                self.emit_in(id, Ev::Changed { key: key.clone(), change: Change::Card, what, result: result.map(drop) });
            }
            Cmd::Comment { key, issue, body } => {
                let target = if issue.is_empty() { key.as_str() } else { issue.as_str() };
                let result = self.write(id, || client.add_comment(target, &body).map_err(|e| e.to_string()));
                let made = result.as_ref().ok().map(|c| Made { id: c.id.clone(), at_ms: c.created_ms });
                self.emit_in(id, Ev::Changed { key: key.clone(), change: Change::Comment(made), what: format!("Comentário enviado em {key}"), result: result.map(drop) });
            }
            Cmd::Assign { key, issue, to } => {
                let target = if issue.is_empty() { &key } else { &issue };
                let result = self.write(id, || client.assign(target, to.as_ref().map(|u| u.account_id.as_str())).map_err(|e| e.to_string()));
                let who = to.map_or_else(|| "ninguém".to_owned(), |u| u.name);
                self.emit_in(id, Ev::Changed { key: key.clone(), change: Change::Card, what: format!("{key} atribuído a {who}"), result });
            }
            Cmd::Flag { key, issue, on } => {
                let target = if issue.is_empty() { &key } else { &issue };
                let field = self.fields(id, client, store).and_then(|ids| ids.flagged.ok_or_else(|| jbb_core::jira::NO_FLAG_FIELD.to_owned()));
                let result = field.and_then(|field| self.write(id, || client.set_flag(target, &field, on).map_err(|e| e.to_string())));
                let what = if on { format!("Impedimento adicionado em {key}") } else { format!("Impedimento removido de {key}") };
                self.emit_in(id, Ev::Changed { key: key.clone(), change: Change::Card, what, result });
            }
            Cmd::Delete { key, issue } => {
                let result = self.write(id, || client.delete_issue(&issue).map_err(|e| e.to_string()));
                self.emit_in(id, Ev::Deleted { key, issue, result });
            }
            Cmd::Editables { key, issue, req } => {
                let ids = self.fields(id, client, store);
                let points = ids.as_ref().ok().and_then(|ids| ids.points.clone());
                let target = if issue.is_empty() { &key } else { &issue };
                let read = ids.and_then(|ids| client.editables(target, &ids).map_err(|e| e.to_string()));
                let missed = read.as_ref().is_ok_and(|r| r.2);
                let result = read.map(|(issue, list, _)| (issue, list));
                self.emit_in(id, Ev::Editables { key, req, result, points, missed });
            }
            Cmd::SetField { key, issue, field, then, to, what } => {
                let target = if issue.is_empty() { &key } else { &issue };
                let result = self.write(id, || client.set_field(target, &field, &then, &to).map_err(|e| e.to_string()));
                self.emit_in(id, Ev::Changed { key: key.clone(), change: Change::Card, what, result });
            }
            Cmd::People { key, seq, query, assignable } => {
                let result = client.people(&key, &query, assignable).map_err(|e| e.to_string());
                self.emit_in(id, Ev::People { seq, result });
            }
            Cmd::TakeIfFree { key, issue, me } => {
                let result = self.write(id, || {
                    let target = if issue.is_empty() { key.as_str() } else { issue.as_str() };
                    let (status, _, assigned) = client.status_and_assigned(target).map_err(|e| e.to_string())?;
                    if assigned || status.category != jbb_core::model::Category::InProgress {
                        return Ok(false);
                    }
                    client.assign(target, Some(&me.account_id)).map(|()| true).map_err(|e| e.to_string())
                });
                self.emit_in(id, Ev::Taken { key, issue, result });
            }
            Cmd::Development { issue, key, project, summary } => {
                if is_issue_id(&issue) {
                    let jira = self.account_holds(id, client, store).and_then(|()| {
                        client.development_summary(&issue).map_err(|e| match e {
                            jbb_core::Error::Http(code @ (401 | 403 | 404), _) => format!("O Jira não disponibilizou o resumo de desenvolvimento ({code})."),
                            e => e.to_string(),
                        })
                    });
                    self.emit_in(id, Ev::DevelopmentSummary { issue: issue.clone(), summary: jira });
                }
                let found = cfg_of(self, id).ok_or_else(|| "Sessão encerrada".to_owned()).and_then(|cfg| {
                    let settings = jbb_core::settings::Settings::load(&cfg)?;
                    let repo = settings.repos.get(&project).and_then(|r| r.github.as_deref());
                    repo.map(|repo| jbb_core::github::find(repo, &key, &jbb_core::github::branch(&key, &summary))).transpose()
                });
                self.emit_in(id, Ev::Development { issue, found });
            }
            Cmd::DevelopmentItems { issue, kind, req, providers } => {
                let result = client.development_items(&issue, kind, &providers).map_err(|e| match e {
                    jbb_core::Error::Http(code @ (401 | 403 | 404), _) => format!("O Jira não disponibilizou a lista de desenvolvimento ({code})."),
                    e => e.to_string(),
                });
                self.emit_in(id, Ev::DevelopmentItems { issue, kind, req, result });
            }
            // Read by gh, Jira's account aside. The diff waits for the rest: shown first.
            Cmd::PullRequest { url, req } => {
                let result = jbb_core::github::view(&url);
                let failed = result.as_ref().err().cloned();
                self.emit_in(id, Ev::PullRequest { url: url.clone(), req, result });
                let result = match failed {
                    Some(e) => Err(e),
                    None => jbb_core::github::diff(&url),
                };
                self.emit_in(id, Ev::PullRequestDiff { url, req, result });
            }
            Cmd::CaptureKinds { project } => {
                let kinds = client.create_kinds(&project).map_err(|e| e.to_string());
                self.emit_in(id, Ev::CaptureKinds { project, kinds });
            }
            Cmd::CaptureFields { project, kind } => {
                let fields = client.create_fields(&project, &kind).map(capture::form).map_err(|e| e.to_string());
                self.emit_in(id, Ev::CaptureFields { project, kind, fields });
            }
            Cmd::Capture { draft, project, body } => {
                let sent_ms = time::now_ms();
                let sent = match self.write(id, || Ok(client.create_from(&body))) {
                    Ok(Ok(key)) => capture::Sent::Created(key),
                    Ok(Err(e)) if capture::unsure(&e) => confirm(client, &draft, &project, sent_ms),
                    Ok(Err(e)) => capture::Sent::Refused(e.to_string()),
                    Err(e) => capture::Sent::Refused(e), // nothing sent
                };
                if let (capture::Sent::Created(_), Some(s)) = (&sent, store.as_ref()) {
                    let _ = s.set(CAPTURE_PROJECT, &project);
                }
                self.emit_in(id, Ev::Captured { draft, project, sent });
            }
            Cmd::Confirm { draft, project, sent_ms } => {
                let sent = confirm(client, &draft, &project, sent_ms);
                if let (capture::Sent::Created(_), Some(s)) = (&sent, store.as_ref()) {
                    let _ = s.set(CAPTURE_PROJECT, &project);
                }
                self.emit_in(id, Ev::Captured { draft, project, sent });
            }
            Cmd::CaptureParent { key } => {
                let _ = self.fields(id, client, store);
                let card = client.card(&key).map(Box::new).map_err(|e| e.to_string());
                self.emit_in(id, Ev::CaptureParent { key, card });
            }
            Cmd::Local { seq, query } => {
                let cards = store.as_ref().map(|s| s.search(&query, 40)).unwrap_or_default();
                self.emit_in(id, Ev::Local { seq, cards });
            }
            Cmd::Remote { seq, query } => {
                let _ = self.fields(id, client, store);
                let cards = client.text_search(&query, 30).map_err(|e| e.to_string());
                if let (Ok(c), Some(s)) = (&cards, store.as_mut()) {
                    let _ = s.put_cards(c);
                }
                self.emit_in(id, Ev::Remote { seq, cards });
            }
            Cmd::Jql { seq, jql, reconcile } => {
                let _ = self.fields(id, client, store);
                let cards = client.search_all(&jql, 200, &reconcile).map(|(c, _)| c).map_err(|e| e.to_string());
                if let (Ok(c), Some(s)) = (&cards, store.as_mut()) {
                    let _ = s.put_cards(c);
                }
                self.emit_in(id, Ev::Jql { seq, cards });
            }
            Cmd::Load | Cmd::SignIn(_) | Cmd::Forget | Cmd::SaveFilters { .. } | Cmd::LoadFilters { .. } | Cmd::Seen { .. } | Cmd::Identified { .. } | Cmd::KeepDevelopment { .. } | Cmd::MarkRead { .. } | Cmd::Triage { .. } | Cmd::Narrow { .. } | Cmd::LoadBoardPrefs | Cmd::SaveBoardPrefs(_) | Cmd::LoadThemes { .. } | Cmd::WriteThemes { .. } => unreachable!("account and disk commands never reach `run`"),
        }
    }
}

impl Engine {
    /// Ends session `id` (if still current) because its credentials no longer hold.
    fn reject(&self, id: u64, error: &str) {
        let cfg = self.session.read().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|s| s.id == id).map(|s| Config::new(s.cfg.site.clone(), s.cfg.email.clone(), String::new()));
        // Dropped, like the session, if another one starts before the window takes it.
        if let Some(now) = self.end_session(Some(id)) {
            self.push(Some(now), Ev::Rejected { cfg, error: error.to_owned() });
        }
    }
}

/// The configuration of session `id`, if still current.
/// Looks among the cards I created in `project` since `sent_ms` for the one of draft `draft`
/// (see `capture::PROPERTY`).
/// The impediment field the cache knows for this site (see `Engine::fields`), told to `client`
/// before its first reading: the cards read then come flagged or not. Left as is when the cache
/// doesn't know the field yet (the session's first `fields` tells it).
fn seed_flag_field(client: &Client, store: &Store) {
    if let Some(ids) = store.get::<FieldIds>("fields.v2") {
        client.set_flag_field(ids.flagged);
    }
}

fn confirm(client: &Client, draft: &str, project: &str, sent_ms: i64) -> capture::Sent {
    let unsure = |e: jbb_core::jira::Error| capture::Sent::Unsure(format!("Não deu para confirmar se o card foi criado: {e}"));
    let cards = match client.search(&capture::recent(project, sent_ms, time::now_ms()), 100) {
        Ok(cards) => cards,
        Err(e) => return unsure(e),
    };
    for c in cards {
        match client.captured_from(&c.key) {
            Ok(Some(d)) if d == draft => return capture::Sent::Created(c.key),
            Ok(_) => {}
            Err(e) => return unsure(e),
        }
    }
    capture::Sent::Unsure("Não deu para confirmar se o card foi criado.".into())
}

fn cfg_of(e: &Engine, id: u64) -> Option<Config> {
    e.session.read().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|s| s.id == id).map(|s| s.cfg.clone())
}

/// Whether `job` reads `key`'s detail for the same issue (`id`, empty when unknown).
fn is_detail(job: &Job, key: &str, id: &str) -> bool {
    matches!(&job.cmd, Cmd::Detail { key: k, id: i, .. } if k == key && i == id)
}

/// `cfg` checked for use: a site the token may go to, and the account it belongs to (asked of
/// Jira when the credentials came from the environment and never named one).
fn verified(cfg: Config) -> Result<Config, String> {
    let client = Client::new(&cfg).map_err(|e| e.to_string())?;
    if cfg.account_id().is_some() {
        return Ok(cfg);
    }
    let me = client.myself().map_err(|e| format!("Não deu para confirmar a conta no Jira: {e}"))?;
    Ok(cfg.with_account(me.account_id))
}

#[cfg(test)]
mod tests {
    use jbb_core::state_db::Visit;

    use super::*;

    /// The cache with `cards`, each issue `id` under `key` at version `ms`.
    fn cache(cards: &[(&str, &str, i64)]) -> Store {
        let mut s = Store::memory().expect("a store in memory");
        let cards: Vec<Card> = cards.iter().map(|&(key, id, ms)| Card { id: id.into(), updated_ms: ms, ..crate::testing::card(key) }).collect();
        s.put_cards(&cards).expect("stored");
        s
    }

    #[test]
    fn the_same_projects_answered_in_any_order_set_the_same_scope() {
        let cards = |keys: &[&str]| keys.iter().map(|k| Card { project_key: k.split('-').next().unwrap_or_default().into(), ..crate::testing::card(k) }).collect::<Vec<_>>();
        let a = rescope("mine", &cards(&["VUL-1", "ACC-1", "PROD-1", "ACC-2"]), &[]);
        let b = rescope("mine", &cards(&["ACC-3", "PROD-2", "VUL-2"]), &[]);
        assert_eq!(a, Some(vec!["ACC".to_owned(), "PROD".to_owned(), "VUL".to_owned()]));
        assert_eq!(a, b);
        assert_eq!(rescope("recent", &cards(&["OPS-1"]), &[]), Some(vec!["OPS".to_owned()]), "no scope yet");
        assert_eq!(rescope("recent", &cards(&["OPS-1"]), &["ACC".to_owned()]), None, "mine's stands");
        assert_eq!(rescope("sprint", &cards(&["OPS-1"]), &[]), None);
        assert_eq!(rescope("mine", &[], &[]), None);
    }

    #[test]
    fn launch_shows_every_list_kept_its_own_answer_first() {
        let mut cache = Store::memory().expect("a store in memory");
        let projects = vec!["ACC".to_owned(), "VUL".to_owned()];
        let card = |key: &str| Card { id: key.trim_start_matches("ACC-").into(), ..crate::testing::card(key) };
        let all_work = views::jql_for(&views::ALL_WORK, &projects);
        let sprint = views::jql_for(views::find("sprint").unwrap(), &projects);
        let old_sprint = sprint.replace("\"ACC\", \"VUL\"", "\"VUL\", \"ACC\"");
        assert_ne!(sprint, old_sprint);
        cache.put_list(views::ALL_WORK.id, &all_work, &[card("ACC-1")], 10, |_| None).unwrap();
        // Sprint: only the older version's answer, the projects in another order.
        cache.put_list("sprint", &old_sprint, &[card("ACC-2")], 10, |_| None).unwrap();
        // Mine: its own answer, and a later one to another query that mustn't win.
        cache.put_list("mine", views::MY_WORK.jql, &[card("ACC-3")], 10, |_| None).unwrap();
        cache.put_list("mine", "outra", &[card("ACC-4")], 20, |_| None).unwrap();
        let filter = Filter { id: "7".into(), name: "Bugs".into(), jql: "type = Bug".into() };
        cache.put_list(&crate::state::filter_view(&filter), &filter.jql, &[card("ACC-5")], 10, |_| None).unwrap();
        let lists = boot_lists(&cache, &projects, std::slice::from_ref(&filter));
        let got = |id: &str| lists.iter().find(|(v, ..)| v == id).map(|(_, cards, at)| (keys(cards.clone()), *at));
        let fetched = |id: &str, jql: &str| cache.list(id, jql).unwrap().1;
        assert_eq!(got(views::ALL_WORK.id), Some((vec!["ACC-1".to_owned()], fetched(views::ALL_WORK.id, &all_work))), "Todos too");
        assert_eq!(got("sprint"), Some((vec!["ACC-2".to_owned()], 0)), "another query's answer: never fetched for this one");
        assert_eq!(got("mine"), Some((vec!["ACC-3".to_owned()], fetched("mine", views::MY_WORK.jql))));
        assert_eq!(got(&crate::state::filter_view(&filter)), Some((vec!["ACC-5".to_owned()], fetched(&crate::state::filter_view(&filter), &filter.jql))));
        assert_eq!(got("watching"), None, "never answered");
    }

    fn visit(id: Option<&str>, key: &str) -> Visit {
        Visit { issue_id: id.map(Into::into), key: key.into(), at_ms: 0, rev: 0 }
    }

    fn keys(cards: Vec<Card>) -> Vec<String> {
        cards.into_iter().map(|c| c.key).collect()
    }

    #[test]
    fn openings_show_each_issue_once_as_the_cache_has_it_newest() {
        // Issue 1 moved from PAG-1 to OPS-1; PAG-3 opened before its id was known.
        let cache = cache(&[("PAG-1", "1", 10), ("OPS-1", "1", 20), ("PAG-2", "2", 10), ("PAG-3", "3", 10)]);
        let visits = [
            visit(Some("1"), "PAG-1"), // its newest copy, under the new key
            visit(None, "PAG-3"),      // by key
            visit(Some("1"), "OPS-1"), // the same issue again
            visit(None, "OPS-1"),      // and by its key
            visit(Some("9"), "PAG-9"), // not in the cache
            visit(Some("2"), "PAG-2"),
        ];
        assert_eq!(keys(shown_visits(&cache, &visits)), ["OPS-1", "PAG-3", "PAG-2"]);
    }

    #[test]
    fn openings_shown_stop_at_the_ones_kept() {
        let cards: Vec<(String, String)> = (1..=SEEN_SHOWN + 5).map(|i| (format!("PAG-{i}"), i.to_string())).collect();
        let cache = cache(&cards.iter().map(|(k, id)| (k.as_str(), id.as_str(), 1)).collect::<Vec<_>>());
        let visits: Vec<Visit> = cards.iter().map(|(k, id)| visit(Some(id), k)).collect();
        let shown = keys(shown_visits(&cache, &visits));
        assert_eq!(shown.len(), SEEN_SHOWN);
        assert_eq!(shown.first().map(String::as_str), Some("PAG-1"));
    }

    #[test]
    fn a_refusal_naming_fields_asks_for_them_where_they_can_be_set() {
        use capture::{Field, Input};
        let f = |id: &str, required| Field { id: id.into(), name: id.into(), input: Input::Text, required, default: false };
        let bad = |ids: &[&str]| ids.iter().map(|&b| b.to_owned()).collect::<Vec<_>>();
        let ids = |n: Vec<Needed>| n.into_iter().map(|n| (n.field.id, n.screen, n.field.required, n.field.input)).collect::<Vec<_>>();
        let screen = || vec![f("comment", false), f("resolution", true), f("points", false)];
        // Only what Jira named, required now (a validator), even if the screen says otherwise.
        assert_eq!(ids(needed(screen(), Vec::new(), &bad(&["points"]), false, false)), [("points".into(), true, true, Input::Text)]);
        // Refused setting it on the card: set there again, though the screen has it too; only on
        // the screen, Jira's form sets it.
        assert_eq!(ids(needed(screen(), vec![f("points", false)], &bad(&["points"]), true, false)), [("points".into(), false, true, Input::Text)]);
        assert_eq!(ids(needed(screen(), Vec::new(), &bad(&["points"]), true, false)), [("points".into(), false, true, Input::Unsupported)]);
        // Not on the screen: set on the card first. Nowhere to set it: only in Jira.
        assert_eq!(ids(needed(screen(), vec![f("team", false)], &bad(&["team", "sprint"]), false, false)), [
            ("team".into(), false, true, Input::Text),
            ("sprint".into(), false, true, Input::Unsupported),
        ]);
        // Jira named none: its screen, each as required as it says; one gone from it isn't set
        // on the card (dropped: not required).
        assert_eq!(ids(needed(screen(), vec![f("team", false)], &bad(&["comment", "resolution", "team"]), false, true)), [
            ("comment".into(), true, false, Input::Text),
            ("resolution".into(), true, true, Input::Text),
            ("team".into(), false, false, Input::Unsupported),
        ]);
    }

    /// Issue `id` of project `project` in status `status`, as Jira answers it.
    fn issue_json(id: &str, status: &str, project: &str) -> (u16, serde_json::Value) {
        (200, serde_json::json!({ "id": id, "fields": { "status": { "id": status, "name": format!("S{status}"), "statusCategory": { "key": "new" } }, "project": { "key": project } } }))
    }

    /// A walk of ACC-1 (issue `was`; empty: the one the key names) from status 1 to `column` of
    /// board 7 ("A" holds status 1, "B" 2, "Morta" 99), against a Jira whose project ACC uses the
    /// statuses `live` answers, ACC-1 is `by_key` and issue 1001 `by_id`, in turn. The walk's end
    /// and the requests.
    fn walked(was: &str, column: &str, live: (u16, serde_json::Value), by_key: Vec<(u16, serde_json::Value)>, by_id: Vec<(u16, serde_json::Value)>) -> (Result<usize, String>, Vec<(String, String)>) {
        use serde_json::json;
        let to_b = json!({ "transitions": [{ "id": "11", "name": "ir", "to": { "id": "2", "name": "S2", "statusCategory": { "key": "indeterminate" } } }] });
        let config = json!({ "name": "ACC", "filter": { "id": "10" }, "columnConfig": { "columns": [
            { "name": "A", "statuses": [{ "id": "1" }] }, { "name": "B", "statuses": [{ "id": "2" }] }, { "name": "Morta", "statuses": [{ "id": "99" }] },
        ] } });
        let (client, jira) = jbb_core::test_support::FakeJira::start(vec![
            ("GET", "/rest/agile/1.0/board/7/configuration".to_owned(), vec![(200, config)]),
            ("GET", "/rest/api/3/project/ACC/statuses".to_owned(), vec![live]),
            ("GET", "/rest/api/3/issue/1001/transitions".to_owned(), vec![(200, to_b)]),
            ("POST", "/rest/api/3/issue/1001/transitions".to_owned(), vec![(204, serde_json::Value::Null)]),
            ("GET", "/rest/api/3/issue/ACC-1?".to_owned(), by_key),
            ("GET", "/rest/api/3/issue/1001?".to_owned(), by_id),
        ]);
        let shown = client.board(7).expect("the board");
        let e = Engine::idle();
        e.begin_session(Config::default(), true);
        let result = e.advance(e.generation(), &client, "ACC-1", &shown, column, ("1", was), None, &mut Walk::default());
        (result, jira.requests())
    }

    #[test]
    fn a_walk_goes_only_to_a_column_the_card_s_workflows_use_and_only_with_that_card() {
        use serde_json::json;
        let used = |ids: &[&str]| (200, json!([{ "statuses": ids.iter().map(|id| json!({ "id": id, "name": id, "statusCategory": { "key": "new" } })).collect::<Vec<_>>() }]));
        let at = |status: &str| issue_json("1001", status, "ACC");
        let wrote = |requests: &[(String, String)]| requests.iter().any(|(m, _)| m != "GET");
        let (result, requests) = walked("1001", "B", used(&["1", "2"]), Vec::new(), vec![at("1"), at("1"), at("1"), at("2")]);
        assert_eq!(result, Ok(1), "{requests:?}");
        assert!(wrote(&requests));
        // Its status deleted from Jira, the project's workflows not read, or read empty: nothing
        // is written.
        for live in [used(&["1", "2"]), (500, serde_json::Value::Null), used(&[])] {
            let (result, requests) = walked("1001", "Morta", live, Vec::new(), vec![at("1")]);
            assert!(result.is_err());
            assert!(!wrote(&requests), "{requests:?}");
        }
        // Moved to another project on the way: it stops before the move.
        let (result, requests) = walked("1001", "B", used(&["1", "2"]), Vec::new(), vec![at("1"), at("1"), issue_json("1001", "1", "OPS")]);
        assert!(result.as_ref().is_err_and(|e| e.contains("projeto OPS")), "{result:?}");
        assert!(!wrote(&requests), "{requests:?}");
        // From the key alone: the issue it named first, by id, even once the key names another.
        let (result, requests) = walked("", "B", used(&["1", "2"]), vec![at("1"), issue_json("2002", "1", "ACC")], vec![at("1"), at("1"), at("2")]);
        assert_eq!(result, Ok(1), "{requests:?}");
        assert_eq!(requests.iter().filter(|(_, p)| p.starts_with("/rest/api/3/issue/ACC-1")).count(), 1, "{requests:?}");
        // Jira not saying which issue (or a key for it), another one by that id, or another one
        // right before the move: nothing is written.
        let (first, later) = ("não confirmou que é o card escolhido", "não é mais o card que você escolheu");
        for (was, by_key, by_id, why) in [
            ("", vec![issue_json("", "1", "ACC")], vec![at("1")], first),
            ("", vec![issue_json("ACC-1", "1", "ACC")], vec![at("1")], first),
            ("", vec![at("1")], vec![issue_json("2002", "1", "ACC")], later),
            ("1001", Vec::new(), vec![issue_json("2002", "1", "ACC")], first),
            ("1001", Vec::new(), vec![at("1"), at("1"), issue_json("", "1", "ACC")], later),
            ("1001", Vec::new(), vec![at("1"), at("1"), issue_json("2002", "1", "ACC")], later),
        ] {
            let (result, requests) = walked(was, "B", used(&["1", "2"]), by_key, by_id);
            assert!(result.as_ref().is_err_and(|e| e.contains(why)), "{was:?}: {result:?}");
            assert!(!wrote(&requests), "{requests:?}");
        }
    }

    #[test]
    fn an_ended_session_takes_its_work_and_its_answers_with_it() {
        let e = Engine::idle();
        e.begin_session(Config::default(), true);
        let id = e.generation();
        let to = Status { id: "3".into(), name: "Feito".into(), category: jbb_core::model::Category::Done };
        e.send(Cmd::Transition { key: "A-1".into(), transition: Box::new(Transition { id: "1".into(), name: "Feito".into(), to }), was: None, fill: None });
        e.emit_in(id, Ev::Me(User { account_id: "a".into(), name: "A".into() }));
        e.sign_out();
        assert!(lock(&e.queues).now.is_empty(), "queued work of the old session is gone");
        assert!(matches!(lock(&e.queues).account.front(), Some(Cmd::Forget)));
        e.begin_session(Config::default(), true);
        e.emit(Ev::SignedOut(Ok(())));
        let evs = e.drain();
        assert_eq!(evs.len(), 1, "only the session-less event survives: {evs:?}");
    }

    #[test]
    fn a_newer_request_of_a_list_replaces_one_still_waiting() {
        let e = Engine::idle();
        let list = |id: &str, req| Cmd::List { id: id.into(), jql: "x".into(), req, reconcile: Vec::new() };
        e.send(list("mine", 1));
        e.send(list("sprint", 2));
        e.send(list("mine", 3));
        let reqs: Vec<(String, u64)> = lock(&e.queues).now.iter().filter_map(|j| if let Cmd::List { id, req, .. } = &j.cmd { Some((id.clone(), *req)) } else { None }).collect();
        assert_eq!(reqs, [("sprint".to_owned(), 2), ("mine".to_owned(), 3)]);
    }

    /// The recording: another project's boards read in the discovery slot, the board shown asks
    /// its filter about the list's cards. The ask doesn't wait for that reading, nor frees the
    /// slot it doesn't hold when done.
    #[test]
    fn the_board_shown_asks_its_filter_without_waiting_for_another_project_s_boards() {
        let e = Engine::idle();
        e.send(Cmd::ProjectBoards { project: "OUT".into() });
        assert!(matches!(e.next(Role::Any).map(|j| j.cmd), Ok(Cmd::ProjectBoards { .. })));
        assert!(lock(&e.queues).discovering, "the slot taken");
        e.send(Cmd::BoardMembers { board: 7, predicate: "filter = 10".into(), ids: vec![("1".into(), 1)], seq: 1 });
        assert!(lock(&e.queues).now.iter().any(|j| matches!(j.cmd, Cmd::BoardMembers { .. })), "in the line of what's asked for now");
        assert!(matches!(e.next(Role::Now).map(|j| j.cmd), Ok(Cmd::BoardMembers { .. })), "taken at once, beside the reading");
        assert!(!discovers(&Cmd::BoardMembers { board: 7, predicate: String::new(), ids: Vec::new(), seq: 1 }), "its end frees no slot");
        assert!(discovers(&Cmd::ProjectBoards { project: "OUT".into() }));
        assert!(lock(&e.queues).discovering, "still the other project's");
    }

    #[test]
    fn a_prefetch_is_never_queued_twice() {
        let e = Engine::idle();
        e.send(Cmd::Detail { key: "A-1".into(), id: String::new(), need: Need::Prefetch });
        e.send(Cmd::Detail { key: "A-1".into(), id: String::new(), need: Need::Prefetch });
        assert_eq!(lock(&e.queues).cached.len(), 1);
        lock(&e.queues).inflight.insert((e.generation(), "A-2".into(), String::new()), false);
        e.send(Cmd::Detail { key: "A-2".into(), id: String::new(), need: Need::Prefetch });
        assert_eq!(lock(&e.queues).cached.len(), 1, "already on its way");
        e.send(Cmd::Detail { key: "A-1".into(), id: String::new(), need: Need::Show });
        let q = lock(&e.queues);
        assert!(q.cached.iter().all(|j| matches!(j.cmd, Cmd::Detail { need: Need::Show, .. })), "asked for now: out of the prefetch line");
        drop(q);
        // Its cache read done (nothing there), it goes on to the network workers: just once.
        let job = lock(&e.queues).cached.pop_front().expect("queued");
        e.detail_cached(job, &None);
        assert_eq!(lock(&e.queues).now.len(), 1);
    }

    #[test]
    fn a_development_lookup_waiting_for_a_card_no_longer_shown_never_runs() {
        let e = Engine::idle();
        let development = |issue: &str| Cmd::Development { issue: issue.into(), key: "PAG-1".into(), project: "PAG".into(), summary: String::new() };
        let skipped = |e: &Engine| e.drain().into_iter().filter_map(|ev| if let Ev::DevelopmentSkipped { issue } = ev { Some(issue) } else { None }).collect::<Vec<_>>();
        e.send(development("101"));
        e.send(Cmd::KeepDevelopment { issue: Some("101".into()) });
        assert!(lock(&e.queues).development.is_some() && skipped(&e).is_empty(), "still the card shown");
        e.send(Cmd::KeepDevelopment { issue: Some("102".into()) });
        assert!(lock(&e.queues).development.is_none());
        assert_eq!(skipped(&e), ["101"]);
        e.send(development("103"));
        e.send(Cmd::KeepDevelopment { issue: None });
        assert_eq!(skipped(&e), ["103"], "no card shown");
    }

    #[test]
    fn a_late_rejection_never_ends_the_next_session() {
        let e = Engine::idle();
        e.begin_session(Config::default(), true);
        let old = e.generation();
        e.begin_session(Config::default(), true);
        e.reject(old, "recusado");
        assert!(e.session.read().unwrap_or_else(|e| e.into_inner()).is_some());
        assert!(e.drain().is_empty());
    }

    #[test]
    fn an_opening_pending_its_card_is_recorded_once_by_the_first_reading_that_tells_it() {
        let e = Engine::idle();
        e.begin_session(Config::default(), true);
        e.send(Cmd::Seen { key: "A-1".into(), id: None });
        assert!(lock(&e.queues).visits.is_empty(), "pending: the window did not have the card");
        e.send(Cmd::Identified { key: "A-1".into(), now_key: "B-1".into(), id: "11".into() });
        e.send(Cmd::Identified { key: "A-1".into(), now_key: "B-1".into(), id: "11".into() });
        let q = lock(&e.queues);
        assert_eq!(q.visits.len(), 1);
        assert!(matches!(&q.visits[0].job, Visiting::Open { key, issue, .. } if key == "B-1" && issue == "11"));
        assert!(q.unseen.is_empty());
    }

    #[test]
    fn no_write_starts_once_the_session_ended() {
        let e = Engine::idle();
        e.begin_session(Config::default(), true);
        let id = e.generation();
        e.sign_out();
        let mut ran = false;
        assert!(e.write(id, || -> Result<(), String> {
            ran = true;
            Ok(())
        })
        .is_err());
        assert!(!ran);
    }
}
