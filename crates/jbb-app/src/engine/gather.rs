//! The inbox's reading of Jira (see `jbb_core::inbox`): the candidate cards from four sources,
//! their histories, boards and comments, within the account's request budget.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use jbb_core::board::Board;
use jbb_core::inbox::{self, Asked, Context, Gathered, Latest, Row, Samples, Scan, ScanStep, StatusChange, Weights, Zone, assemble, reading, score};
use jbb_core::jira::{BulkChangelogPage, ChangelogPage};
use jbb_core::model::{Card, Category, ParentRef, is_issue_id};
use jbb_core::settings::Settings;
use jbb_core::inbox::Triage;
use jbb_core::state_db::{Read, Spender};
use jbb_core::{Client, Error, StateDb, Store, time};

use super::{Engine, lock};

/// The three searches of the inbox, by name: the fourth source is what they're linked to.
/// Highest first: past `PER_SOURCE`, what's left out is the least urgent.
const SOURCES: [(&str, &str); 3] = [
    ("Atribuídos a mim", "assignee = currentUser() AND statusCategory != Done ORDER BY priority DESC, duedate ASC, updated DESC"),
    ("Criados por mim", "reporter = currentUser() AND statusCategory != Done AND updated >= -14d ORDER BY priority DESC, duedate ASC, updated DESC"),
    ("Observando", "watcher = currentUser() AND statusCategory != Done AND updated >= -14d ORDER BY priority DESC, duedate ASC, updated DESC"),
];
const LINKED: &str = "Ligados (correções e pais)";
const PER_SOURCE: usize = 200;
/// How long a board's configuration, the statuses' categories and the link types hold.
const HOUR_MS: i64 = 3_600_000;
const COMMENT_PAGE: usize = 50;
/// The cache's entry of the cards seen in each column (see `inbox::Samples`): columns named by
/// the statuses they map since `v2`.
const SAMPLES: &str = "column_samples.v2";
/// The cache's entry of my Jira profile's time zone.
const ZONE: &str = "time_zone";
/// The cache's entry of the last searches (see `Searched`).
const SEARCHED: &str = "inbox_searched";
/// How long after its searches a reading the budget cut short goes on with their cards.
const RESUME_MS: i64 = 15 * 60_000;
// A token from the old, filtered request cannot resume an unfiltered batch.
const BULK_HISTORY: &str = "changelog_bulk.v2";
const BULK_UNAVAILABLE: &str = "changelog_bulk_unavailable_until";

/// What's read of a card's history (oldest first, append-only): how many entries, its changes of
/// status among them, and the card's version when it was read to the end (none: not yet).
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Changelog {
    entries: usize,
    changes: Vec<StatusChange>,
    whole_at: Option<i64>,
    /// A filtered bulk read knows the status changes but has no unfiltered offset.
    /// Keep it apart so readers of the old cache format also start at the right offset.
    #[serde(default)]
    filtered: Option<FilteredHistory>,
    /// This version needs the individual endpoint, even if it has yet to return a page.
    #[serde(default)]
    individual_at: Option<i64>,
    /// A version that returned an individual 403 or 404 waits behind other issues.
    #[serde(default)]
    inaccessible_at: Option<i64>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct FilteredHistory {
    whole_at: i64,
    changes: Vec<StatusChange>,
}

impl Changelog {
    fn whole(&self, version: i64) -> bool {
        self.whole_at == Some(version) || self.filtered.as_ref().is_some_and(|h| h.whole_at == version)
    }

    /// Reads from the saved offset and reports whether the session ended.
    fn read(&mut self, page: &impl Fn(&str, usize) -> Result<ChangelogPage, Error>, card: &Card, stopped: &mut bool) -> bool {
        self.individual_at = Some(card.updated_ms);
        self.whole_at = None;
        loop {
            match page(&card.id, self.entries) {
                // Shorter than what was read: not the same history, read it again.
                Ok(p) if p.total.is_some_and(|t| t < self.entries) => {
                    *self = Self { individual_at: self.individual_at, ..Self::default() };
                }
                Ok(p) => {
                    self.inaccessible_at = None;
                    if p.entries == 0 && !p.last {
                        return false; // more promised: keep the cursor and try again later
                    }
                    self.filtered = None;
                    self.entries += p.entries;
                    self.changes.extend(p.changes);
                    if p.last {
                        self.whole_at = Some(card.updated_ms);
                        self.individual_at = None;
                        return false;
                    }
                }
                Err(e) => {
                    *stopped = stops(&e);
                    if matches!(e, Error::Http(403 | 404, _)) {
                        self.inaccessible_at = Some(card.updated_ms);
                    }
                    if !*stopped {
                        eprintln!("jbb: histórico de {}: {e}", card.key);
                    }
                    return matches!(e, Error::Ended);
                }
            }
        }
    }
}

/// The original request and the pages read so far. A token is only valid for this exact request.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct BulkHistory {
    issues: Vec<(String, i64)>,
    logs: HashMap<String, Changelog>,
    next: Option<String>,
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum HistoryWrite {
    Issue(Changelog),
    Batch(Option<BulkHistory>),
    UnavailableUntil(i64),
}

impl BulkHistory {
    fn take(&mut self, mut page: BulkChangelogPage) {
        for (id, entries) in page.entries {
            let changes = page.changes.remove(&id).unwrap_or_default();
            let log = self.logs.entry(id).or_default();
            log.entries += entries;
            log.changes.extend(changes);
        }
        self.next = page.next;
    }

    fn read(&mut self, page: &impl Fn(&[String], Option<&str>) -> Result<BulkChangelogPage, Error>) -> Result<(), Error> {
        let ids: Vec<_> = self.issues.iter().map(|(id, _)| id.clone()).collect();
        let mut tokens: HashSet<_> = self.next.iter().cloned().collect();
        loop {
            let page = page(&ids, self.next.as_deref())?;
            if page.next.as_ref().is_some_and(|next| !tokens.insert(next.clone())) {
                return Err(Error::Parse("histórico em lote repetiu o token de paginação".into()));
            }
            self.take(page);
            if self.next.is_none() {
                return Ok(());
            }
        }
    }
}

/// What the inbox tells of its sources' last searches.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Notices {
    /// The sources that couldn't be read, with why: what they brought last time stands.
    pub missing: Vec<(String, String)>,
    /// The sources that had more cards than were read (the least urgent left out).
    pub cut: Vec<String>,
    /// The sources the budget stopped midway, with why: the rest of what they brought last time
    /// stands.
    pub partial: Vec<(String, String)>,
}

impl Notices {
    fn join(&mut self, n: Notices) {
        self.missing.extend(n.missing);
        self.cut.extend(n.cut);
        self.partial.extend(n.partial);
    }
}

/// What the inbox shows, as read now.
#[derive(Debug, Default)]
pub struct InboxData {
    pub rows: Vec<Row>,
    pub notices: Notices,
    pub reads: HashMap<String, Read>,
    pub triages: HashMap<String, jbb_core::inbox::Triage>,
    pub weights: Weights,
    /// The time zone of my Jira profile (else the computer's): days and "9h" count by it.
    pub zone: Zone,
    /// The budget stopped the reading before it read everything: the next one goes on soon.
    pub unfinished: bool,
}

/// A value of the cache's that holds for an hour.
#[derive(serde::Serialize, serde::Deserialize)]
struct Dated<T> {
    at_ms: i64,
    value: T,
}

impl<T> Dated<T> {
    /// Read less than an hour before `now_ms`.
    fn holds_at(&self, now_ms: i64) -> bool {
        now_ms - self.at_ms < HOUR_MS
    }
}

/// `now` is the wall clock (`time::now_ms`) in these: read once the cache has answered.
fn fresh<T: serde::de::DeserializeOwned>(store: &Option<Store>, key: &str, now: impl FnOnce() -> i64) -> Option<T> {
    store.as_ref()?.get::<Dated<T>>(key).filter(|d| d.holds_at(now())).map(|d| d.value)
}

fn keep<T: serde::Serialize>(store: &Option<Store>, key: &str, value: &T, now: impl FnOnce() -> i64) {
    if let Some(s) = store {
        let _ = s.set(key, &Dated { at_ms: now(), value });
    }
}

/// A value of the cache's read within the hour; else Jira's (`read`, kept); else the cache's
/// however old. A stop (the budget out, a pause) marks the reading `stopped`: it goes on soon.
fn kept_or<T: serde::Serialize + serde::de::DeserializeOwned>(store: &Option<Store>, key: &str, now: impl Fn() -> i64, stopped: &mut bool, read: impl FnOnce() -> Result<T, Error>) -> Option<T> {
    if let Some(v) = fresh(store, key, &now) {
        return Some(v);
    }
    if !*stopped {
        match read() {
            Ok(v) => {
                keep(store, key, &v, now);
                return Some(v);
            }
            Err(e) => *stopped |= stops(&e),
        }
    }
    store.as_ref()?.get::<Dated<T>>(key).map(|d| d.value)
}

/// The time zone of my Jira profile last read, however old; else the computer's.
pub(super) fn stored_zone(store: &Option<Store>) -> Zone {
    store.as_ref().and_then(|s| s.get::<Dated<Option<String>>>(ZONE)).and_then(|d| d.value).and_then(|z| Zone::named(&z)).unwrap_or_else(Zone::system)
}

/// What the last searches told of their sources, however old (see [`Notices`]).
pub(super) fn stored_notices(store: &Option<Store>) -> Notices {
    store.as_ref().and_then(|s| s.get::<Searched>(SEARCHED)).map(|s| s.notices).unwrap_or_default()
}

/// Whether `e` means no more requests now: the session ended, Jira asked for a pause, or the
/// budget ran out.
fn stops(e: &Error) -> bool {
    matches!(e, Error::Ended | Error::RateLimited { .. } | Error::Budget { .. })
}

/// Adds `found` to `rows`, each issue once (the newest copy).
fn merge(rows: &mut Vec<Gathered>, found: Vec<Gathered>) {
    for g in found {
        match rows.iter_mut().find(|r| r.card.same_issue(&g.card)) {
            Some(r) if r.card.updated_ms < g.card.updated_ms => *r = g,
            Some(_) => {}
            None => rows.push(g),
        }
    }
}

/// The open issues linked to `rows` as corrections or parents that aren't among them, by id.
fn related(rows: &[Gathered], settings: &Settings) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for g in rows {
        // Embedded subtasks don't say whose they are: they're this card's.
        let parent = ParentRef { id: g.card.id.clone(), key: g.card.key.clone(), summary: g.card.summary.clone() };
        let subtasks: Vec<Card> = g.subtasks.iter().map(|c| Card { parent: Some(parent.clone()), ..c.clone() }).collect();
        let bonds = settings.corrections.parents(&g.card, &g.links).into_iter().chain(settings.corrections.of_parent(&g.card, &g.links, &subtasks));
        for b in bonds.filter(|b| !b.done && jbb_core::model::is_issue_id(&b.issue_id)) {
            if !rows.iter().any(|r| r.card.id == b.issue_id) && !out.contains(&b.issue_id) {
                out.push(b.issue_id);
            }
        }
    }
    out
}

/// The cards the searches found, kept for the next reading: a source that fails then keeps its
/// own, and a reading the budget cut short goes on with these before searching again.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Searched {
    /// When the searches ran.
    at_ms: i64,
    rows: Vec<Gathered>,
    /// The ids each source brought (one that failed: those of its last answer).
    sources: HashMap<String, Vec<String>>,
    #[serde(default)]
    notices: Notices,
    /// The sources the budget kept from getting any answer in this round: going on with it,
    /// only these are searched.
    #[serde(default)]
    pending: Vec<String>,
    /// The budget stopped the reading before its searches, comments, histories or boards were
    /// all read.
    unfinished: bool,
}

/// The inbox's searches: the three sources, then the cards they're linked to. A source that
/// fails keeps the cards it brought last time (as they were then) that no other brought now,
/// and what they're linked to; one the budget stopped midway keeps the rest of its last answer
/// behind what it brought now (up to `PER_SOURCE`). Fails when all three fail and none for the
/// budget (the inbox stays as it was). `resume`: going on with the round `last` that the budget
/// cut short, only the sources that got no answer in it are searched (the others' cards, read
/// whole or in part, are this round's: one read in part is read again in the next round, after
/// the rest of this one), and the linked ones if they got none or new ones came.
fn search(client: &Client, ids: &jbb_core::FieldIds, settings: &Settings, last: Searched, resume: bool) -> Result<Searched, String> {
    let only = resume.then(|| last.pending.clone());
    let wanted = |name: &str| only.as_ref().is_none_or(|p| p.iter().any(|n| n == name));
    // What the round's sources already searched said stands.
    let stood = |name: &str| {
        let mut n = Notices::default();
        if resume && !wanted(name) {
            n.missing = last.notices.missing.iter().filter(|(m, _)| m == name).cloned().collect();
            n.cut = last.notices.cut.iter().filter(|m| *m == name).cloned().collect();
            n.partial = last.notices.partial.iter().filter(|(m, _)| m == name).cloned().collect();
        }
        n
    };
    let mut notices = Notices::default();
    let mut pending = Vec::new();
    let mut stopped = false;
    let mut rows: Vec<Gathered> = Vec::new();
    let mut sources = last.sources;
    let ids_of = |found: &[Gathered]| found.iter().map(|g| g.card.id.clone()).collect::<Vec<_>>();
    let kept = |rows: &mut Vec<Gathered>, ids: &[String], also: &dyn Fn(&str) -> bool| {
        for g in last.rows.iter().filter(|g| ids.contains(&g.card.id) && also(&g.card.id)) {
            if !rows.iter().any(|r| r.card.same_issue(&g.card)) {
                rows.push(g.clone());
            }
        }
    };
    // What a search brought: whole, cut at `PER_SOURCE`, or stopped midway by the budget (then
    // with the rest of its last answer, `before`, behind it, the most urgent `PER_SOURCE` of
    // them all).
    let took = |rows: &mut Vec<Gathered>, sources: &mut HashMap<String, Vec<String>>, name: &str, before: Vec<String>, p: jbb_core::jira::Pages<Gathered>| -> Notices {
        let mut n = Notices::default();
        let mut got = ids_of(&p.items);
        merge(rows, p.items);
        if let Some(e) = p.stopped {
            got.extend(before.into_iter().filter(|i| !got.contains(i)).collect::<Vec<_>>());
            if got.len() > PER_SOURCE {
                got.truncate(PER_SOURCE);
                n.cut.push(name.to_owned());
            }
            kept(rows, &got, &|_| true);
            n.partial.push((name.to_owned(), e.to_string()));
        } else if !p.all {
            n.cut.push(name.to_owned());
        }
        sources.insert(name.to_owned(), got);
        n
    };
    let mut failed = 0;
    for (name, jql) in SOURCES {
        if !wanted(name) {
            kept(&mut rows, sources.get(name).map_or(&[], Vec::as_slice), &|_| true);
            notices.join(stood(name));
            continue;
        }
        match client.gather(jql, ids, PER_SOURCE) {
            Ok(p) => {
                stopped |= p.stopped.is_some();
                let before = sources.get(name).cloned().unwrap_or_default();
                notices.join(took(&mut rows, &mut sources, name, before, p));
            }
            Err(Error::Ended) => return Err(Error::Ended.to_string()),
            Err(e) => {
                failed += 1;
                if stops(&e) {
                    stopped = true;
                    pending.push(name.to_owned());
                }
                notices.join(Notices { missing: vec![(name.to_owned(), e.to_string())], ..Notices::default() });
            }
        }
    }
    // All three failed, none for the budget: nothing to go on with.
    if failed == SOURCES.len() && pending.is_empty() {
        return Err(notices.missing.iter().map(|(n, e)| format!("{n}: {e}")).collect::<Vec<_>>().join("; "));
    }
    let failing: Vec<String> = notices.missing.iter().map(|(n, _)| n.clone()).collect();
    for name in &failing {
        kept(&mut rows, sources.get(name).map_or(&[], Vec::as_slice), &|_| true);
    }
    let linked = related(&rows, settings);
    // Those still linked to a card here.
    let still = |id: &str| linked.iter().any(|l| l == id);
    let before: Vec<String> = sources.get(LINKED).map_or(Vec::new(), |b| b.iter().filter(|i| still(i)).cloned().collect());
    // Going on: the linked ones as this round read them, unless they got no answer or new ones came.
    let fresh_links = linked.iter().any(|l| !sources.get(LINKED).is_some_and(|b| b.contains(l)));
    if linked.is_empty() {
        sources.insert(LINKED.to_owned(), Vec::new());
    } else if resume && !wanted(LINKED) && !fresh_links {
        kept(&mut rows, &before, &|_| true);
        sources.insert(LINKED.to_owned(), before);
        notices.join(stood(LINKED));
    } else {
        let jql = format!("id in ({}) AND statusCategory != Done ORDER BY priority DESC, duedate ASC, updated DESC", linked.join(", "));
        match client.gather(&jql, ids, PER_SOURCE) {
            Ok(p) => {
                stopped |= p.stopped.is_some();
                notices.join(took(&mut rows, &mut sources, LINKED, before, p));
            }
            Err(Error::Ended) => return Err(Error::Ended.to_string()),
            Err(e) => {
                if stops(&e) {
                    stopped = true;
                    pending.push(LINKED.to_owned());
                }
                notices.join(Notices { missing: vec![(LINKED.to_owned(), e.to_string())], ..Notices::default() });
                kept(&mut rows, &before, &|_| true);
                sources.insert(LINKED.to_owned(), before);
            }
        }
    }
    let at_ms = if resume { last.at_ms } else { time::now_ms() };
    Ok(Searched { at_ms, rows, sources, notices, unfinished: stopped, pending })
}

/// Where the cards count (see `Engine::boards_of`): the board of each, by issue id; those it
/// couldn't tell; and the boards each is known not to be in.
struct Placed {
    boards: HashMap<String, Board>,
    undecided: HashSet<String>,
    not_in: HashMap<String, Vec<u64>>,
}

impl Engine {
    /// The inbox as Jira has it now. Fails only when the session ended or the account's state
    /// can't be opened; a source that fails is told in `missing`, and what the budget didn't
    /// reach stays unknown (or partial) until the next reading.
    pub(super) fn gather_inbox(&self, id: u64, client: &Client, store: &mut Option<Store>) -> Result<InboxData, String> {
        let cfg = self.session.read().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|s| s.id == id).map(|s| s.cfg.clone()).ok_or("sessão encerrada")?;
        let settings = Settings::load(&cfg).unwrap_or_else(|e| {
            eprintln!("jbb: settings.toml ignorado: {e}");
            Settings::default()
        });
        let state = Arc::new(Mutex::new(StateDb::open_for(&cfg)?));
        let per_minute = settings.api.per_minute;
        let meter = state.clone();
        // The inbox's readings spend from the reserved share of the account's budget; one that
        // can't be counted (the state file busy) waits instead of going uncounted.
        let client = client.clone().metered(move || match lock(&meter).take_budget(time::now_ms(), per_minute, Spender::Reserved) {
            Ok(None) => Ok(()),
            Ok(Some(secs)) => Err(Error::Budget { retry_after: secs }),
            Err(_) => Err(Error::Budget { retry_after: 1 }),
        });
        let ids = self.fields(id, &client, store)?;
        let last: Searched = store.as_ref().and_then(|s| s.get(SEARCHED)).unwrap_or_default();
        // The last reading stopped for the budget before its comments, histories or boards: this
        // one goes on with them on the same cards (searched a while ago) before searching again.
        let resume = last.unfinished && time::now_ms() - last.at_ms < RESUME_MS;
        let mut searched = if resume && last.pending.is_empty() { last } else { search(&client, &ids, &settings, last, resume)? };
        let rows = std::mem::take(&mut searched.rows);
        let mut stopped = false;
        let categories: HashMap<String, Category> = kept_or(store, "statuses", time::now_ms, &mut stopped, || client.status_categories()).unwrap_or_default();
        let blocks_type: Option<String> = kept_or(store, "blocks_type", time::now_ms, &mut stopped, || client.blocks_type()).flatten();
        let zone = kept_or::<Option<String>>(store, ZONE, time::now_ms, &mut stopped, || client.time_zone()).flatten().and_then(|z| Zone::named(&z)).unwrap_or_else(Zone::system);
        let reads = lock(&state).reads().map_err(|e| e.to_string())?;
        let triages = lock(&state).triages().map_err(|e| e.to_string())?;
        let mut samples: Samples = store.as_ref().and_then(|s| s.get(SAMPLES)).unwrap_or_default();
        // The cards known to have left their column (done, say), by their newest copy, this
        // reading's or the cache's: even with no history to place them anew.
        let here: HashMap<&str, &Card> = rows.iter().map(|g| (g.card.id.as_str(), &g.card)).collect();
        let latest = |c: &Card| Latest { project: c.project_key.clone(), status: c.status.id.clone(), version_ms: c.updated_ms };
        let newest = |id: &str| {
            let cached = store.as_ref().and_then(|s| s.card_by_id(id)).map(|c| latest(&c));
            let read = here.get(id).map(|c| latest(c));
            match (read, cached) {
                (Some(r), Some(c)) => Some(if c.version_ms > r.version_ms { c } else { r }),
                (r, c) => r.or(c),
            }
        };
        jbb_core::inbox::forget_left(&mut samples, newest);
        // The rows the cache knows changed since (a reading going on with older searches): placed
        // as they were, they'd count again where they may no longer be (another status, project,
        // or a label a board's filter asks for), until a search reads them anew.
        let moved: HashSet<String> = rows.iter().filter(|g| newest(&g.card.id).is_some_and(|l| l.version_ms > g.card.updated_ms || l.status != g.card.status.id || l.project != g.card.project_key)).map(|g| g.card.id.clone()).collect();
        let now = time::now_ms();
        let ctx = |changes, boards, undecided| Context { corrections: &settings.corrections, weights: &settings.inbox, blocks_type: blocks_type.as_deref(), boards, undecided, changes, categories: &categories, now_ms: now };
        // The comments first, the strongest cards first (by what's known before the histories and
        // the boards are read): the budget left after the searches goes to them before anything.
        let all: HashSet<String> = rows.iter().map(|g| g.card.id.clone()).collect();
        let no_boards = HashMap::new();
        let bulk_page = |ids: &[String], next: Option<&str>| client.bulk_changelog_page(ids, next);
        let page = |id: &str, start| client.changelog_page(id, start);
        let known = Self::histories(&rows, store, false, &mut stopped, bulk_page, page)?;
        let first = assemble(&rows, &ctx(&known, &no_boards, &all), &mut samples.clone());
        let mut out: Vec<Row> = rows.iter().zip(first).map(|(g, facts)| Row { card: g.card.clone(), facts, found: Vec::new(), partial: false }).collect();
        let me = cfg.account_id().unwrap_or_default();
        let asked = self.read_comments(&client, &mut out, &reads, &triages, &settings.inbox, &zone, store, me, &mut stopped);
        let changes = Self::histories(&rows, store, true, &mut stopped, bulk_page, page)?;
        let Placed { boards, mut undecided, not_in } = self.boards_of(id, &client, &rows, &settings, store, &mut stopped);
        undecided.extend(moved);
        // Out of a board, its samples there go, wherever the card counts now (maybe not known yet).
        jbb_core::inbox::forget_out_of(&mut samples, &not_in);
        for (r, facts) in out.iter_mut().zip(assemble(&rows, &ctx(&changes, &boards, &undecided), &mut samples)) {
            r.facts = facts;
        }
        self.asked(&client, &mut out, me, store, asked, &mut stopped);
        searched.rows = rows;
        searched.unfinished = stopped || !searched.pending.is_empty();
        if let Some(s) = store.as_mut() {
            // The cards' own cache too: what's opened from the inbox is there offline.
            let cards: Vec<Card> = searched.rows.iter().map(|g| g.card.clone()).collect();
            if let Err(e) = s.put_cards(&cards) {
                eprintln!("jbb: cards da caixa no cache: {e}");
            }
            let _ = s.set("inbox", &out);
            let _ = s.set(SEARCHED, &searched);
            let _ = s.set(SAMPLES, &samples);
        }
        // Triaged or read meanwhile (the reading may take minutes): as the state file has them now.
        let reads = lock(&state).reads().unwrap_or(reads);
        let triages = lock(&state).triages().unwrap_or(triages);
        Ok(InboxData { rows: out, notices: searched.notices, reads, triages, weights: settings.inbox, zone, unfinished: searched.unfinished })
    }

    /// Each card's status changes, by issue id: the search's when whole, else the cache's of the
    /// same version, else Jira's from where the cache's stopped (while requests can go: `fetch`,
    /// and the budget not out). Without `fetch`, also what's known of the others so far.
    fn histories(
        rows: &[Gathered], store: &Option<Store>, fetch: bool, stopped: &mut bool,
        bulk_page: impl Fn(&[String], Option<&str>) -> Result<BulkChangelogPage, Error>,
        page: impl Fn(&str, usize) -> Result<ChangelogPage, Error>,
    ) -> Result<HashMap<String, Vec<StatusChange>>, String> {
        let mut out = HashMap::new();
        let mut logs = Vec::new();
        for g in rows.iter().filter(|g| !g.card.id.is_empty()) {
            if let Some(c) = &g.changes {
                out.insert(g.card.id.clone(), c.clone());
                continue;
            }
            let key = format!("changelog:{}", g.card.id);
            let log: Changelog = store.as_ref().and_then(|s| s.get(&key)).unwrap_or_default();
            logs.push((g, key, log, false));
        }
        let mut pending: Option<BulkHistory> = store.as_ref().and_then(|s| s.get(BULK_HISTORY));
        let had_pending = pending.is_some();
        let mut completed = HashMap::new();
        let mut fallback = HashSet::new();
        let mut writes = Vec::new();
        let mut ended = false;
        // A previous batch already spent time on these versions. Give their fallback the
        // first request unless that version already returned an individual 403 or 404.
        for (g, _, log, dirty) in &mut logs {
            let version = g.card.updated_ms;
            if fetch && !*stopped && log.individual_at == Some(version) && !log.whole(version) && log.inaccessible_at != Some(version) {
                ended = log.read(&page, &g.card, stopped);
                *dirty = true;
            }
        }
        let try_bulk = fetch && !*stopped;
        if try_bulk {
            let now = time::now_ms();
            let available = store.as_ref().and_then(|s| s.get::<i64>(BULK_UNAVAILABLE)).is_none_or(|until| now >= until);
            let cold: Vec<_> = logs.iter().filter(|(g, _, log, _)| {
                available && log.entries == 0 && log.filtered.is_none() && !log.whole(g.card.updated_ms)
                    && log.individual_at != Some(g.card.updated_ms) && is_issue_id(&g.card.id)
            })
                .map(|(g, _, _, _)| (g.card.id.clone(), g.card.updated_ms)).collect();
            let wanted: HashMap<_, _> = cold.iter().map(|(id, version)| (id.as_str(), *version)).collect();
            let resumed = pending.take().filter(|batch| batch.issues.iter().any(|(id, version)| wanted.get(id.as_str()) == Some(version)));
            let in_flight: HashSet<_> = resumed.iter().flat_map(|batch| &batch.issues).collect();
            let remaining: Vec<_> = cold.iter().filter(|issue| !in_flight.contains(issue)).cloned().collect();
            let batches = resumed.into_iter().chain(remaining.chunks(1000).map(|issues| BulkHistory { issues: issues.to_vec(), ..BulkHistory::default() }));
            for mut batch in batches {
                match batch.read(&bulk_page) {
                    Ok(()) => {
                        for (id, version) in batch.issues {
                            // An omitted issue may no longer be accessible. Try it individually.
                            if wanted.get(id.as_str()) != Some(&version) {
                                continue;
                            }
                            if let Some(mut log) = batch.logs.remove(&id) {
                                log.whole_at = Some(version);
                                completed.insert(id, log);
                            } else {
                                fallback.insert(id);
                            }
                        }
                    }
                    Err(e) if stops(&e) => {
                        *stopped = true;
                        ended = matches!(e, Error::Ended);
                        pending = batch.next.is_some().then_some(batch);
                        break;
                    }
                    Err(e) => {
                        if matches!(e, Error::Http(400 | 403 | 404, _) | Error::Fields { .. }) {
                            writes.push((BULK_UNAVAILABLE.into(), HistoryWrite::UnavailableUntil(now + 60 * 60_000)));
                        }
                        fallback.extend(batch.issues.into_iter()
                            .filter(|(id, version)| wanted.get(id.as_str()) == Some(version))
                            .map(|(id, _)| id));
                        break;
                    }
                }
            }
            // Retry inaccessible versions after fresh work, including other individual reads.
            logs.sort_by_key(|(g, _, log, _)| log.inaccessible_at == Some(g.card.updated_ms));
        }
        for (g, key, mut log, mut dirty) in logs {
            let version = g.card.updated_ms;
            if let Some(complete) = completed.remove(&g.card.id) {
                log = complete;
                dirty = true;
            } else if !dirty && !log.whole(version) {
                if fetch && !*stopped {
                    ended = log.read(&page, &g.card, stopped);
                    dirty = true;
                } else if fallback.contains(&g.card.id) {
                    log.individual_at = Some(version);
                    dirty = true;
                }
            }
            if log.whole(version) || !fetch {
                let cached = log.filtered.as_ref().map_or(&log.changes, |h| &h.changes);
                let mut changes = pending.as_ref()
                    .filter(|batch| !fetch && log.entries == 0 && !log.whole(version) && batch.issues.iter().any(|(id, v)| id == &g.card.id && *v == version))
                    .and_then(|batch| batch.logs.get(&g.card.id).map(|log| &log.changes))
                    .unwrap_or(cached).clone();
                changes.sort_by_key(|c| c.at_ms);
                out.insert(g.card.id.clone(), changes);
            }
            if dirty {
                writes.push((key, HistoryWrite::Issue(log)));
            }
        }
        if try_bulk && (had_pending || pending.is_some()) {
            writes.push((BULK_HISTORY.into(), HistoryWrite::Batch(pending)));
        }
        if let Some(s) = store.as_ref() {
            let _ = s.set_many(&writes);
        }
        if ended {
            return Err(Error::Ended.to_string());
        }
        Ok(out)
    }

    /// The board each card counts on, by issue id: of the boards of its project that map its
    /// status and whose filter picks it, the project's main one (`settings.toml`), else the
    /// first by id. With them, the cards it couldn't tell: a board that would come first
    /// couldn't say whether it has the card (its filter unknown, or not read now and never
    /// before).
    fn boards_of(&self, id: u64, client: &Client, rows: &[Gathered], settings: &Settings, store: &Option<Store>, stopped: &mut bool) -> Placed {
        let mut out = HashMap::new();
        let mut undecided = HashSet::new();
        // The boards each card is known not to be in, by issue id.
        let mut not_in: HashMap<String, Vec<u64>> = HashMap::new();
        // Each answer, by "board:issue": the card's version it was for, when, and whether it's in.
        let mut known: HashMap<String, (i64, i64, bool)> = store.as_ref().and_then(|s| s.get("members")).unwrap_or_default();
        let now = time::now_ms();
        let mut projects: Vec<&str> = rows.iter().map(|g| g.card.project_key.as_str()).filter(|p| !p.is_empty()).collect();
        projects.sort_unstable();
        projects.dedup();
        for project in projects {
            let cached = lock(&self.boards).get(&(id, project.to_owned())).filter(|(at, _)| at.elapsed().as_millis() < HOUR_MS as u128).map(|(_, b)| b.clone());
            let cards: Vec<&Gathered> = rows.iter().filter(|g| g.card.project_key == project && !g.card.id.is_empty()).collect();
            // Boards not all known: no card of the project can tell where it counts.
            let Some(boards) = cached.or_else(|| self.inbox_boards(id, client, project, store, stopped)) else {
                undecided.extend(cards.iter().map(|g| g.card.id.clone()));
                continue;
            };
            let main = settings.boards.get(project).copied();
            let mut order: Vec<&Board> = boards.iter().collect();
            order.sort_by_key(|b| (Some(b.id) != main, b.id));
            // Per board: in, out, or unknown (`None`), for each card whose status it maps.
            let mut answers: HashMap<(u64, String), Option<bool>> = HashMap::new();
            for b in &order {
                let mapped: Vec<&Gathered> = cards.iter().copied().filter(|g| b.shows(&g.card.status.id)).collect();
                // An answer holds for the board's filter it was asked with.
                let predicate = b.predicate();
                let tag = predicate.as_deref().map_or(0, |p| {
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    std::hash::Hash::hash(p, &mut h);
                    std::hash::Hasher::finish(&h)
                });
                let slot = |g: &Gathered| format!("{}:{tag:x}:{}", b.id, g.card.id);
                let ask: Vec<String> = mapped.iter().filter(|g| known.get(&slot(g)).is_none_or(|(v, at, _)| *v != g.card.updated_ms || now - at >= HOUR_MS)).map(|g| g.card.id.clone()).collect();
                let asked = match predicate {
                    Some(p) if !ask.is_empty() && !*stopped => match client.members(&p, &ask) {
                        Ok(m) => {
                            // The batches answered stand; the rest are asked in the next reading.
                            *stopped |= m.stopped.as_ref().is_some_and(stops);
                            Some(m)
                        }
                        Err(e) => {
                            *stopped |= stops(&e);
                            None
                        }
                    },
                    _ => None,
                };
                let asked = asked.map(|m| (m, ask.into_iter().collect::<HashSet<_>>()));
                for g in mapped {
                    let k = slot(g);
                    // Only the cards asked: in if picked, out only if its batch went to its end
                    // (else, as when it failed, the last answer stands).
                    if let Some((m, _)) = asked.as_ref().filter(|(_, ids)| ids.contains(&g.card.id)) {
                        let on = m.picked.contains(&g.card.id);
                        if on || m.settled.contains(&g.card.id) {
                            known.insert(k.clone(), (g.card.updated_ms, now, on));
                        }
                    }
                    // Not asked now: the last answer for this version, if any (one for another
                    // may no longer hold: a label the filter asks for removed, say).
                    let answer = known.get(&k).filter(|(v, _, _)| *v == g.card.updated_ms).map(|(_, _, on)| *on);
                    if answer == Some(false) {
                        not_in.entry(g.card.id.clone()).or_default().push(b.id);
                    }
                    answers.insert((b.id, g.card.id.clone()), answer);
                }
            }
            for g in cards {
                for b in &order {
                    match answers.get(&(b.id, g.card.id.clone())) {
                        None | Some(Some(false)) => continue,
                        Some(Some(true)) => {
                            out.insert(g.card.id.clone(), (*b).clone());
                        }
                        Some(None) => {
                            undecided.insert(g.card.id.clone());
                        }
                    }
                    break;
                }
            }
        }
        known.retain(|_, (_, at, _)| now - *at < 30 * 24 * HOUR_MS);
        if let Some(s) = store.as_ref() {
            let _ = s.set("members", &known);
        }
        Placed { boards: out, undecided, not_in }
    }

    /// The boards of `project`, if all are known: the list and each configuration, read within the
    /// hour, kept one by one (what the budget didn't reach is read in the next cycle). Past the
    /// hour, the copies kept stand while they're read again (the list page by page, the
    /// configurations the oldest first): a budget too short to read them all within the hour
    /// doesn't leave the project without them. A board found changed since it was kept (see
    /// `Engine::forget_board`) is read again, and is unknown until it is.
    fn inbox_boards(&self, id: u64, client: &Client, project: &str, store: &Option<Store>, stopped: &mut bool) -> Option<Vec<Board>> {
        let now = time::now_ms();
        let list = format!("board_ids:{project}");
        let kept_list: Option<Dated<Vec<u64>>> = store.as_ref().and_then(|s| s.get(&list));
        let ids: Vec<u64> = match kept_list {
            Some(d) if d.holds_at(now) => d.value,
            kept => match self.board_ids(id, client, project, store, stopped) {
                Some(ids) => {
                    keep(store, &list, &ids, time::now_ms);
                    ids
                }
                None => kept?.value,
            },
        };
        let mut have: HashMap<u64, Board> = HashMap::new();
        // Those to read: none kept first, then the oldest.
        let mut due: Vec<(Option<i64>, u64)> = Vec::new();
        for &b in &ids {
            let kept = store.as_ref().and_then(|s| s.get::<Dated<(u64, Board)>>(&format!("board:{b}"))).filter(|d| !self.board_forgotten_since(b, d.value.0));
            match kept {
                Some(d) => {
                    if !d.holds_at(now) {
                        due.push((Some(d.at_ms), b));
                    }
                    have.insert(b, d.value.1);
                }
                None => due.push((None, b)),
            }
        }
        due.sort_unstable();
        for (_, b) in due {
            if *stopped || self.generation() != id {
                break;
            }
            let epoch = self.boards_epoch();
            match client.board(b) {
                Ok(board) => {
                    keep(store, &format!("board:{b}"), &(epoch, &board), time::now_ms);
                    have.insert(b, board);
                }
                Err(e) => *stopped |= stops(&e),
            }
        }
        ids.iter().map(|b| have.remove(b)).collect()
    }

    /// The ids of `project`'s boards read to their end, page by page, going on from where the
    /// budget stopped the last reading (within the hour); none until they're all read.
    fn board_ids(&self, id: u64, client: &Client, project: &str, store: &Option<Store>, stopped: &mut bool) -> Option<Vec<u64>> {
        let partial = format!("board_ids_partial:{project}");
        let (mut got, mut start): (Vec<u64>, u64) = fresh(store, &partial, time::now_ms).unwrap_or_default();
        loop {
            if *stopped || self.generation() != id {
                keep(store, &partial, &(&got, start), time::now_ms);
                return None;
            }
            match client.board_ids_page(project, start) {
                Ok(p) => {
                    got.extend(p.ids.into_iter().filter(|b| !got.contains(b)).collect::<Vec<_>>());
                    match p.next {
                        Some(next) => start = next,
                        None => {
                            keep(store, &partial, &(Vec::<u64>::new(), 0u64), time::now_ms);
                            return p.trusted.then_some(got);
                        }
                    }
                }
                Err(e) => {
                    *stopped |= stops(&e);
                    keep(store, &partial, &(&got, start), time::now_ms);
                    return None;
                }
            }
        }
    }

    /// What each card's newest comment asks of others, if it's mine (see `inbox::asked`): from a
    /// cached detail with all its comments, else the light reading's newest (it reads from the
    /// top), else the answer kept for the card's version, else Jira's newest comment, with the
    /// budget left after everything else. One it doesn't reach waits for nothing until the next
    /// reading.
    fn asked(&self, client: &Client, rows: &mut [Row], me: &str, store: &Option<Store>, mut cached: HashMap<String, Option<Asked>>, stopped: &mut bool) {
        for row in rows.iter_mut().filter(|r| !r.card.id.is_empty()) {
            // The suffix is the question finder's version: a change to it drops the answers kept.
            let key = format!("asked.v2:{}", row.card.id);
            let version = row.card.updated_ms;
            let detail = cached.remove(&row.card.id).or_else(|| {
                let comments = store.as_ref()?.complete_comments(&row.card)?;
                Some(inbox::newest(&comments).and_then(|c| inbox::asked(c, me)))
            });
            let known = if detail.is_some() {
                detail
            } else if let Some(c) = inbox::newest(&row.found) {
                Some(inbox::asked(c, me))
            } else if let Some((_, a)) = store.as_ref().and_then(|s| s.get::<(i64, Option<Asked>)>(&key)).filter(|(v, _)| *v == version) {
                Some(a)
            } else if *stopped {
                None
            } else {
                match client.newest_comments(&row.card.id, 0, 1) {
                    Ok((page, _)) => Some(page.first().and_then(|c| inbox::asked(c, me))),
                    Err(e) => {
                        *stopped |= stops(&e);
                        if !stops(&e) {
                            eprintln!("jbb: último comentário de {}: {e}", row.card.key);
                        }
                        None
                    }
                }
            };
            if let (Some(a), Some(s)) = (&known, store.as_ref()) {
                let _ = s.set(&key, &(version, a));
            }
            row.facts.asked = known.flatten();
        }
    }

    /// The comments past my reading of each card changed since I read it, strongest card first:
    /// from a cached detail with all of them, else a light reading page by page, which goes on in
    /// the next cycle from where the budget stopped it.
    /// A card triaged and never read counts its comments from the triage (see `inbox::reading`).
    #[allow(clippy::too_many_arguments)]
    fn read_comments(&self, client: &Client, rows: &mut [Row], reads: &HashMap<String, Read>, triages: &HashMap<String, Triage>, weights: &Weights, zone: &Zone, store: &Option<Store>, me: &str, stopped: &mut bool) -> HashMap<String, Option<Asked>> {
        let mut asked = HashMap::new();
        let now = time::now_ms();
        let reads: HashMap<String, Read> = rows.iter().filter_map(|r| Some((r.card.id.clone(), reading(reads.get(&r.card.id), triages.get(&r.card.id))?))).collect();
        let mut order: Vec<usize> = (0..rows.len()).filter(|&i| reads.get(&rows[i].card.id).is_some_and(|r| rows[i].card.updated_ms > r.version_ms)).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(score(&rows[i].card, &rows[i].facts, weights, now, zone).points));
        for i in order {
            let row = &mut rows[i];
            let Some(read) = reads.get(&row.card.id) else { continue };
            if let Some(comments) = store.as_ref().and_then(|s| s.complete_comments(&row.card)) {
                asked.insert(row.card.id.clone(), inbox::newest(&comments).and_then(|c| inbox::asked(c, me)));
                row.found = comments.into_iter().filter(|c| read.frontier.before(c.created_ms, &c.id)).collect();
                continue;
            }
            let key = format!("scan:{}", row.card.id);
            let mut scan = store.as_ref().and_then(|s| s.get::<Scan>(&key)).filter(|s| s.reads(row.card.updated_ms, &read.frontier)).unwrap_or_else(|| Scan::new(row.card.updated_ms, read.frontier.clone()));
            scan.resume();
            let mut step = scan.next();
            while let ScanStep::Fetch(at) = step {
                if *stopped {
                    break;
                }
                match client.newest_comments(&row.card.id, at, COMMENT_PAGE) {
                    Ok((page, total)) => step = scan.take(at, &page, total, &read.frontier),
                    Err(e) => {
                        *stopped |= stops(&e);
                        if !stops(&e) {
                            eprintln!("jbb: comentários de {}: {e}", row.card.key);
                        }
                        break;
                    }
                }
            }
            row.partial = !scan.done;
            row.found = scan.found.clone();
            if let Some(s) = store.as_ref() {
                let _ = s.set(&key, &scan);
            }
        }
        asked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{NOW, card};
    use jbb_core::model::{IssueType, Status};
    use std::cell::Cell;

    fn row(id: &str, updated_ms: i64) -> Gathered {
        gathered(Card { id: id.into(), updated_ms, ..card(&format!("PAG-{id}")) })
    }

    fn cycle(
        rows: &[Gathered], store: &Option<Store>,
        bulk: impl Fn(&[String], Option<&str>) -> Result<BulkChangelogPage, Error>,
        individual: impl Fn(&str, usize) -> Result<ChangelogPage, Error>,
    ) -> (HashMap<String, Vec<StatusChange>>, bool) {
        let spent = Cell::new(false);
        let take = || if spent.replace(true) { Err(Error::Budget { retry_after: 1 }) } else { Ok(()) };
        let mut stopped = false;
        let changes = Engine::histories(rows, store, true, &mut stopped, |ids, next| {
            take()?;
            bulk(ids, next)
        }, |id, start| {
            take()?;
            individual(id, start)
        }).unwrap();
        (changes, stopped)
    }

    fn bulk_page(id: &str, entries: usize, changes: Vec<StatusChange>, next: Option<&str>) -> BulkChangelogPage {
        BulkChangelogPage {
            changes: HashMap::from([(id.into(), changes)]),
            entries: HashMap::from([(id.into(), entries)]),
            next: next.map(str::to_owned),
        }
    }

    #[test]
    fn a_batch_omission_gets_the_first_request_of_the_next_cycle() {
        let store = Some(Store::memory().unwrap());
        let (changes, stopped) = cycle(&[row("1", 10), row("2", 10)], &store, |ids, next| {
            assert_eq!(ids, ["1", "2"]);
            assert_eq!(next, None);
            Ok(bulk_page("2", 0, vec![], None))
        }, |_, _| panic!("budget already spent"));
        assert!(stopped);
        assert!(changes.contains_key("2") && !changes.contains_key("1"));

        let (changes, stopped) = cycle(&[row("3", 10), row("1", 10), row("2", 10)], &store,
            |_, _| panic!("new cold issue must wait for the omitted one"), |id, start| {
                assert_eq!((id, start), ("1", 0));
                Ok(ChangelogPage { changes: vec![], entries: 0, last: true, total: Some(0) })
            });
        assert!(stopped);
        assert!(changes.contains_key("1") && !changes.contains_key("3"));
    }

    #[test]
    fn an_inaccessible_issue_leaves_the_next_cycles_request_for_other_issues() {
        for status in [403, 404] {
            let store = Some(Store::memory().unwrap());
            let rows = [row("1", 10), row("2", 10)];
            let (_, stopped) = cycle(&rows, &store, |_, _| Ok(bulk_page("2", 0, vec![], None)),
                |_, _| panic!("budget already spent"));
            assert!(stopped);

            let rows = [row("1", 10), row("3", 10)];
            let (_, stopped) = cycle(&rows, &store, |_, _| panic!("the omission gets the first request"), |id, start| {
                assert_eq!((id, start), ("1", 0));
                Err(Error::Http(status, String::new()))
            });
            assert!(stopped);

            let (changes, stopped) = cycle(&rows, &store, |ids, next| {
                assert_eq!(ids, ["3"]);
                assert_eq!(next, None);
                Ok(bulk_page("3", 0, vec![], None))
            }, |_, _| panic!("budget already spent on the batch"));
            assert!(stopped);
            assert!(changes.contains_key("3") && !changes.contains_key("1"));

            let cache = store.as_ref().unwrap();
            cache.set(BULK_UNAVAILABLE, &i64::MAX).unwrap();
            let (changes, stopped) = cycle(&[row("1", 10), row("4", 10)], &store,
                |_, _| panic!("bulk endpoint is unavailable"), |id, start| {
                    assert_eq!((id, start), ("4", 0));
                    Ok(ChangelogPage { changes: vec![], entries: 0, last: true, total: Some(0) })
                });
            assert!(stopped);
            assert!(changes.contains_key("4") && !changes.contains_key("1"));

            cache.set(BULK_UNAVAILABLE, &0i64).unwrap();
            let (changes, stopped) = cycle(&[row("1", 11)], &store, |ids, _| {
                assert_eq!(ids, ["1"]);
                Ok(bulk_page("1", 0, vec![], None))
            }, |_, _| panic!("the new version can be read in bulk"));
            assert!(!stopped);
            assert!(changes.contains_key("1"));
        }
    }

    #[test]
    fn an_individual_http_error_keeps_reading_other_issues_within_the_budget() {
        let store = Some(Store::memory().unwrap());
        store.as_ref().unwrap().set(BULK_UNAVAILABLE, &i64::MAX).unwrap();
        let mut stopped = false;
        let changes = Engine::histories(&[row("1", 10), row("2", 10)], &store, true, &mut stopped,
            |_, _| panic!("bulk endpoint is unavailable"), |id, _| match id {
                "1" => Err(Error::Http(403, String::new())),
                "2" => Ok(ChangelogPage { changes: vec![], entries: 0, last: true, total: Some(0) }),
                _ => panic!("unexpected issue {id}"),
            }).unwrap();
        assert!(!stopped);
        assert!(changes.contains_key("2") && !changes.contains_key("1"));
    }

    #[test]
    fn a_missing_bulk_endpoint_stays_disabled_even_for_fresh_issues() {
        let store = Some(Store::memory().unwrap());
        let (_, stopped) = cycle(&[row("1", 10)], &store, |_, _| Err(Error::Http(404, String::new())),
            |_, _| panic!("budget already spent"));
        assert!(stopped);
        let (changes, stopped) = cycle(&[row("2", 10)], &store, |_, _| panic!("bulk endpoint is unavailable"), |id, start| {
            assert_eq!((id, start), ("2", 0));
            Ok(ChangelogPage { changes: vec![], entries: 0, last: true, total: Some(0) })
        });
        assert!(!stopped);
        assert!(changes.contains_key("2"));
    }

    #[test]
    fn a_batch_resumes_the_same_request_and_only_completes_at_the_last_token() {
        let store = Some(Store::memory().unwrap());
        let a = StatusChange { at_ms: 1, from: "1".into(), to: "2".into() };
        let b = StatusChange { at_ms: 3, from: "2".into(), to: "3".into() };
        let rows = [row("1", 10), row("2", 10)];
        let (changes, stopped) = cycle(&rows, &store, |ids, next| {
            assert_eq!(ids, ["1", "2"]);
            assert_eq!(next, None);
            let mut page = bulk_page("1", 2, vec![a.clone()], Some("next"));
            page.entries.insert("2".into(), 1);
            page.changes.insert("2".into(), vec![]);
            Ok(page)
        }, |_, _| panic!("still reading the batch"));
        assert!(stopped && changes.is_empty());
        assert!(store.as_ref().unwrap().get::<Changelog>("changelog:1").is_none());

        let (changes, stopped) = cycle(&rows, &store, |ids, next| {
            assert_eq!(ids, ["1", "2"]);
            assert_eq!(next, Some("next"));
            Ok(bulk_page("1", 1, vec![b.clone()], None))
        }, |_, _| panic!("all issues were returned"));
        assert!(!stopped);
        assert_eq!(changes["1"], [a, b]);
        assert!(changes["2"].is_empty());
        let cached: Changelog = store.as_ref().unwrap().get("changelog:1").unwrap();
        assert_eq!((cached.entries, cached.whole_at), (3, Some(10)));
    }

    #[test]
    fn the_next_version_starts_at_the_unfiltered_bulk_count() {
        let store = Some(Store::memory().unwrap());
        let a = StatusChange { at_ms: 1, from: "1".into(), to: "2".into() };
        let b = StatusChange { at_ms: 3, from: "2".into(), to: "3".into() };
        cycle(&[row("1", 10)], &store, |_, _| Ok(bulk_page("1", 200, vec![a.clone()], None)),
            |_, _| panic!("bulk history is complete"));

        let (changes, stopped) = cycle(&[row("1", 20)], &store, |_, _| panic!("already has an incremental offset"), |id, start| {
            assert_eq!((id, start), ("1", 200));
            Ok(ChangelogPage { entries: 2, changes: vec![b.clone()], last: true, total: Some(202) })
        });
        assert!(!stopped);
        assert_eq!(changes["1"], [a, b]);
        let cached: Changelog = store.as_ref().unwrap().get("changelog:1").unwrap();
        assert_eq!((cached.entries, cached.whole_at), (202, Some(20)));
    }
    fn store() -> Option<Store> {
        Some(Store::memory().expect("a store in memory"))
    }

    /// `value` stored under `key` `age_ms` ago.
    fn stored(store: &Option<Store>, key: &str, value: &str, age_ms: i64) {
        let s = store.as_ref().expect("a store");
        s.set(key, &Dated { at_ms: NOW - age_ms, value }).expect("stored");
    }

    fn gathered(card: Card) -> Gathered {
        Gathered { card, links: Vec::new(), subtasks: Vec::new(), due_day: None, flagged: false, sprint_end_ms: None, changes: None }
    }

    /// A bug subtask (a correction, as the default settings read it) `key`, issue `id`, of
    /// parent `parent` (its issue id).
    fn fix(key: &str, id: &str, parent: &str) -> Card {
        let kind = IssueType { id: "10003".into(), name: "Bug".into(), subtask: true, level: -1 };
        Card { id: id.into(), kind, parent: Some(ParentRef { id: parent.into(), key: format!("PAG-{parent}"), summary: String::new() }), ..card(key) }
    }

    #[test]
    fn merge_keeps_the_newest_copy_of_each_issue() {
        let at = |key: &str, id: &str, ms: i64| gathered(Card { id: id.into(), updated_ms: ms, ..card(key) });
        let mut rows = vec![at("PAG-1", "1", 10), at("PAG-2", "2", 10)];
        // Issue 1 newer under a new key, issue 2 older, issue 3 new.
        merge(&mut rows, vec![at("OPS-1", "1", 20), at("PAG-2", "2", 5), at("PAG-3", "3", 1)]);
        let got: Vec<(&str, i64)> = rows.iter().map(|g| (g.card.key.as_str(), g.card.updated_ms)).collect();
        assert_eq!(got, [("OPS-1", 20), ("PAG-2", 10), ("PAG-3", 1)]);
    }

    #[test]
    fn related_asks_for_open_parents_and_corrections_not_read_yet() {
        let done = Status { id: "3".into(), name: "Concluído".into(), category: Category::Done };
        let mut story = gathered(Card { id: "4".into(), ..card("PAG-4") });
        // Its embedded subtasks: an open correction, a done one, and one that isn't a correction.
        story.subtasks = vec![fix("PAG-5", "600", ""), Card { status: done, ..fix("PAG-6", "601", "") }, Card { id: "602".into(), ..card("PAG-7") }];
        let rows = [
            gathered(fix("PAG-1", "1", "500")),
            gathered(fix("PAG-2", "2", "500")), // the same parent: asked once
            gathered(fix("PAG-3", "3", "2")),   // a parent read already
            gathered(fix("PAG-8", "8", "PAG-9")), // no issue id to ask by
            story,
        ];
        assert_eq!(related(&rows, &Settings::default()), ["500", "600"]);
    }

    #[test]
    fn a_cached_value_holds_for_just_under_an_hour() {
        let at = |age_ms: i64| Dated { at_ms: NOW - age_ms, value: () }.holds_at(NOW);
        assert!(at(0) && at(HOUR_MS - 1));
        assert!(!at(HOUR_MS), "an hour old: read again");
    }

    #[test]
    fn kept_or_reads_jira_only_when_the_cache_is_over_an_hour_old() {
        let store = store();
        let mut stopped = false;
        stored(&store, "k", "kept", 0);
        let unread = || -> Result<String, Error> { panic!("read within the hour") };
        assert_eq!(kept_or(&store, "k", || NOW, &mut stopped, unread).as_deref(), Some("kept"));
        stored(&store, "k", "kept", 2 * HOUR_MS);
        assert_eq!(kept_or(&store, "k", || NOW, &mut stopped, || Ok("lido".to_owned())).as_deref(), Some("lido"));
        assert_eq!(fresh::<String>(&store, "k", || NOW + HOUR_MS - 1).as_deref(), Some("lido"), "kept for the next hour");
        assert!(!stopped);
        assert_eq!(kept_or(&None, "k", || NOW, &mut stopped, || Ok("lido".to_owned())).as_deref(), Some("lido"), "no cache: Jira's");
    }

    #[test]
    fn a_stop_marks_the_reading_and_keeps_the_old_value() {
        let store = store();
        stored(&store, "k", "velho", 2 * HOUR_MS);
        for (e, stops) in [(Error::RateLimited { status: 429, retry_after: Some(5) }, true), (Error::Budget { retry_after: 30 }, true), (Error::Ended, true), (Error::Network("rede".into()), false)] {
            let mut stopped = false;
            let what = e.to_string();
            assert_eq!(kept_or(&store, "k", || NOW, &mut stopped, || Err::<String, _>(e)).as_deref(), Some("velho"), "{what}");
            assert_eq!(stopped, stops, "{what}");
        }
    }

    #[test]
    fn once_stopped_nothing_more_is_read() {
        let store = store();
        let mut stopped = true;
        let unread = || -> Result<String, Error> { panic!("read after a stop") };
        assert_eq!(kept_or(&store, "k", || NOW, &mut stopped, unread), None);
        stored(&store, "k", "velho", 2 * HOUR_MS);
        assert_eq!(kept_or(&store, "k", || NOW, &mut stopped, unread).as_deref(), Some("velho"));
    }
}
