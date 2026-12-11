//! The inbox in the window: the engine's reading (see `engine::gather`) scored, cut into bands
//! and triaged here, again whenever my readings, a triage or the clock change what it shows.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use jbb_core::inbox::{self, Band, Bands, Entry, Facts, Frontier, Scored, Snooze, Triage, TriageState, Weights, Zone};
use jbb_core::model::{Card, Category};
use jbb_core::state_db::Read;
use rune::Tx;

use super::{App, Menu, Row, Source};
use crate::engine::{Cmd, InboxData, Notices};

/// The inbox's view id.
pub const VIEW: &str = "inbox";
/// How often the inbox is read again while the window is open.
const REFRESH_MS: i64 = 5 * 60_000;
/// How long a triage set here stands over readings that don't have it: the engine may have read
/// the triages before it wrote this one.
const LOCAL_MS: i64 = 60_000;
/// How soon a reading the budget cut short goes on (the budget counts by the minute).
const RESUME_AFTER_MS: i64 = 60_000;
/// Triages that `u` can take back, latest last.
const UNDO_KEPT: usize = 20;

#[derive(Default)]
pub struct Inbox {
    /// The cards as the engine read them.
    rows: Vec<inbox::Row>,
    /// My readings, by issue id.
    reads: HashMap<String, Read>,
    /// The triages, by issue id.
    triages: HashMap<String, Triage>,
    /// Triages set here, by issue id, with when: they stand until a reading has them.
    local: HashMap<String, (Option<Triage>, i64)>,
    /// What the last searches told of their sources.
    pub notices: Notices,
    weights: Weights,
    zone: Zone,
    /// Each card shown, by issue id: its score and facts.
    pub scored: HashMap<String, (Scored, Facts)>,
    /// The cards shown, by issue id (a key may change between readings).
    pub bands: Bands,
    /// Bands whose open state differs from the default.
    toggled_bands: HashSet<Band>,
    /// Triages done here, latest last: the issue and what it had before.
    undo: Vec<(String, Option<Triage>)>,
    /// The latest reading asked for; older answers are dropped.
    req: u64,
    /// A reading from Jira arrived (the cache's no longer counts).
    fresh: bool,
    /// When the scores change next with no new data (Unix ms).
    wake_ms: Option<i64>,
    /// When to read Jira again (Unix ms).
    next_read_ms: i64,
    /// The selected row was kept in a band it no longer belongs to: the bands are cut again at
    /// the next move.
    held: bool,
    /// A card of the inbox changed in the window (a change of ours, a newer reading of another
    /// list): scored again at the next tick.
    stale: bool,
    /// Cards seen out of their column in the window since the reading, by issue id, with the
    /// version that showed it: their time there counts again only from a reading that new.
    left_column: HashMap<String, i64>,
    /// Issues whose reading the state file didn't take, until their detail leaves the screen
    /// (sent again at once, a disk that keeps refusing would have it sent over and over).
    unsaved: HashSet<String>,
    /// Those whose detail left the screen since: sent again when shown whole, even if the
    /// reading doesn't move forward here.
    resend: HashSet<String>,
}

/// Whether `now`, a copy of the card of `row`, is out of the column the reading placed it in:
/// another status the column doesn't map, or another project (another board, whatever its
/// status ids). A board's column also holds no change but the status: its filter may leave
/// the card out (another assignee, a label gone) until a reading confirms it. The impediment
/// flag is no filter of a column: one copy may not have asked for it.
fn out_of_column(row: &inbox::Row, now: &Card) -> bool {
    let Some(t) = &row.facts.column else { return true };
    let unconfirmed = t.board && row.card != Card { status: row.card.status.clone(), updated_ms: row.card.updated_ms, flagged: row.card.flagged, ..now.clone() };
    unconfirmed || now.project_key != row.card.project_key || (now.status.id != row.card.status.id && !t.statuses.contains(&now.status.id))
}

/// A card's detail shown whole: its issue id, version and newest comment.
pub type WholeRead = (String, i64, Option<Frontier>);

/// The later of two readings, field by field: a reading never moves back.
fn merge_read(into: &mut Read, r: Read) {
    into.version_ms = into.version_ms.max(r.version_ms);
    if into.frontier.before(r.frontier.ms, &r.frontier.id) {
        into.frontier = r.frontier;
    }
}

impl Inbox {
    pub fn band_open(&self, band: Band) -> bool {
        (band != Band::Later) != self.toggled_bands.contains(&band)
    }

    /// The latest reading asked for (the one an answer must be for).
    pub fn req(&self) -> u64 {
        self.req
    }

    /// Takes the engine's reading `d`, keeping the readings and triages made here since.
    fn take(&mut self, d: InboxData, now_ms: i64) {
        self.rows = d.rows;
        let rows = &self.rows;
        self.left_column.retain(|id, at| rows.iter().find(|r| &r.card.id == id).is_some_and(|r| r.card.updated_ms < *at));
        self.notices = d.notices;
        self.weights = d.weights;
        self.zone = d.zone;
        for (id, r) in d.reads {
            merge_read(self.reads.entry(id).or_default(), r);
        }
        self.local.retain(|id, (t, at)| d.triages.get(id) != t.as_ref() && now_ms - *at < LOCAL_MS);
        self.triages = d.triages;
        for (id, (t, _)) in &self.local {
            match t {
                Some(t) => self.triages.insert(id.clone(), t.clone()),
                None => self.triages.remove(id),
            };
        }
    }

    /// Records my reading of issue `id`: true when it moved forward.
    fn read(&mut self, id: &str, version_ms: i64, frontier: Option<&Frontier>) -> bool {
        let before = self.reads.get(id).cloned();
        let r = self.reads.entry(id.to_owned()).or_default();
        merge_read(r, Read { version_ms, frontier: frontier.cloned().unwrap_or_default() });
        before.as_ref() != Some(r)
    }

    /// Whether reading issue `id` at `version_ms` up to `frontier` moves its reading forward, or
    /// one of it the state file didn't take is to be sent again.
    pub(super) fn advances(&self, id: &str, version_ms: i64, frontier: Option<&Frontier>) -> bool {
        let before = self.reads.get(id);
        let mut r = before.cloned().unwrap_or_default();
        merge_read(&mut r, Read { version_ms, frontier: frontier.cloned().unwrap_or_default() });
        before != Some(&r) || self.resend.contains(id)
    }

    fn set_triage(&mut self, id: &str, t: Option<Triage>, now_ms: i64) {
        self.local.insert(id.to_owned(), (t.clone(), now_ms));
        match t {
            Some(t) => self.triages.insert(id.to_owned(), t),
            None => self.triages.remove(id),
        };
    }

    /// Scores every card, leaves out the triaged ones and cuts the rest into bands. `keep`: the
    /// selected row (by issue id), kept in the band it was in. `shown`: the window's copies of
    /// the cards, by issue id, where it has another (a change of ours, a reading of another
    /// list): each is scored as it is now (its time in the column unknown if it moved out of
    /// the column, until the next reading).
    /// Returns the triages that lost a signal the card no longer has (see `Triage::narrowed`),
    /// already taken here: by issue id, as they were, with the signals left.
    fn recompute(&mut self, me: &str, now_ms: i64, keep: Option<(&str, Band)>, shown: &HashMap<String, Card>) -> Vec<(String, Triage, u8)> {
        let mut narrowed = Vec::new();
        // The selected row, done or hidden again by its triage meanwhile (its news read, say),
        // stays only because it's selected.
        let mut kept_out = false;
        let mut entries = Vec::new();
        let mut scored = HashMap::new();
        let mut wake: Option<i64> = None;
        let mut soonest = |t: i64| wake = Some(wake.map_or(t, |w| w.min(t)));
        for read_row in &self.rows {
            let now_row;
            let r = match shown.get(&read_row.card.id).filter(|c| c.updated_ms >= read_row.card.updated_ms && **c != read_row.card) {
                Some(c) => {
                    let mut x = read_row.clone();
                    // Out of its column, now or since the reading (a move between two statuses
                    // of it keeps the time).
                    if out_of_column(read_row, c) || self.left_column.contains_key(&c.id) {
                        x.facts.column = None;
                    }
                    // Changed since: its newest comment may be another's answer now.
                    if c.updated_ms > read_row.card.updated_ms {
                        x.facts.asked = None;
                    }
                    x.card = c.clone();
                    now_row = x;
                    &now_row
                }
                None => read_row,
            };
            // Done here meanwhile: out of the inbox (the selected row stays until the next move).
            if r.card.status.category == Category::Done {
                if keep.is_none_or(|(k, _)| k != r.card.id) {
                    continue;
                }
                kept_out = true;
            }
            let read = inbox::reading(self.reads.get(&r.card.id), self.triages.get(&r.card.id));
            let f = r.facts(read.as_ref(), me);
            let s = inbox::score(&r.card, &f, &self.weights, now_ms, &self.zone);
            // A triaged card may come back with the clock too (a due date counted by the day).
            inbox::turns(&r.card, &f, &self.weights, now_ms, &self.zone).into_iter().for_each(&mut soonest);
            if let Some(t) = self.triages.get(&r.card.id) {
                let t = match t.narrowed(&r.card, &s) {
                    Some(n) => {
                        narrowed.push((r.card.id.clone(), t.clone(), n.had));
                        n
                    }
                    None => t.clone(),
                };
                if t.hides(&r.card, &f, &s, now_ms) {
                    t.until_ms.filter(|&u| u > now_ms).into_iter().for_each(&mut soonest);
                    if keep.is_none_or(|(k, _)| k != r.card.id) {
                        continue;
                    }
                    kept_out = true;
                }
            }
            entries.push(Entry { key: r.card.id.clone(), points: s.points, priority: inbox::priority_rank(&r.card), updated_ms: r.card.updated_ms, waiting: s.has(inbox::Signal::Waiting) });
            scored.insert(r.card.id.clone(), (s, f));
        }
        let mut bands = inbox::arrange(entries.clone(), &self.weights, None);
        self.held = kept_out || keep.is_some_and(|(id, band)| bands.band_of(id).is_some_and(|b| b != band));
        if self.held {
            bands = inbox::arrange(entries, &self.weights, keep);
        }
        self.bands = bands;
        self.scored = scored;
        self.wake_ms = wake;
        // Not as a triage of ours: a reading without it (taken back elsewhere) stands.
        for (id, _, had) in &narrowed {
            if let Some((Some(t), _)) = self.local.get_mut(id) {
                t.had = *had;
            }
            if let Some(t) = self.triages.get_mut(id) {
                t.had = *had;
            }
        }
        narrowed
    }

    /// The card of a row by issue id, as the engine read it.
    fn row(&self, id: &str) -> Option<&inbox::Row> {
        self.rows.iter().find(|r| r.card.id == id)
    }
}

/// "amanhã às 9h" and the like, for a snooze's toast.
fn snooze_label(s: Snooze) -> &'static str {
    match s {
        Snooze::Tomorrow => "até amanhã às 9h",
        Snooze::Monday => "até segunda às 9h",
        Snooze::News => "até ter novidade",
    }
}

impl App {
    /// Whether the open list is the inbox.
    pub fn in_inbox(&self) -> bool {
        self.current == VIEW
    }

    /// Asks the engine to read the inbox again.
    pub(super) fn fetch_inbox(&mut self) {
        if self.cfg.is_none() {
            return;
        }
        self.inbox.req += 1;
        self.inbox.next_read_ms = (self.clock)() + REFRESH_MS;
        self.lists.entry(VIEW.into()).or_default().loading = true;
        self.engine.send(Cmd::Inbox { req: self.inbox.req });
    }

    pub fn inbox_arrived(&mut self, req: u64, data: Result<Box<InboxData>, String>, cached: bool) {
        // The cache's reading counts only until Jira's comes; Jira's only if it's the latest.
        if (cached && self.inbox.fresh) || (!cached && req != self.inbox.req) {
            return;
        }
        if !cached {
            self.lists.entry(VIEW.into()).or_default().loading = false;
        }
        let mut d = match data {
            Ok(d) => d,
            Err(e) => {
                if self.in_inbox() {
                    self.toast(format!("Não deu para atualizar a caixa de entrada: {e}"), true);
                }
                self.lists.entry(VIEW.into()).or_default().error = Some(e);
                return;
            }
        };
        d.rows.retain(|r| !self.is_deleted(&r.card));
        let cards: Vec<Card> = d.rows.iter().map(|r| r.card.clone()).collect();
        let _ = self.take_newer(Ok(cards), if cached { Source::Cache } else { Source::Jira });
        let now = (self.clock)();
        // Cut short by the budget: it goes on as soon as the budget is back.
        if !cached && d.unfinished {
            self.inbox.next_read_ms = self.inbox.next_read_ms.min(now + RESUME_AFTER_MS);
        }
        self.inbox.take(*d, now);
        if !cached {
            self.inbox.fresh = true;
            let l = self.lists.entry(VIEW.into()).or_default();
            l.fetched_ms = now;
            l.error = None;
        }
        self.inbox_recompute();
    }

    /// Scores and cuts the inbox again, the selected row staying in its band, and lays out its
    /// list: the cards of each band in order.
    pub(super) fn inbox_recompute(&mut self) {
        self.inbox_rescore(true);
    }

    /// Takes the issues deleted here out of the inbox.
    pub(super) fn inbox_forget(&mut self) {
        let had = self.inbox.rows.len();
        let rows = std::mem::take(&mut self.inbox.rows);
        self.inbox.rows = rows.into_iter().filter(|r| !self.is_deleted(&r.card)).collect();
        if self.inbox.rows.len() != had {
            self.inbox_rescore(false);
        }
    }

    /// [`App::inbox_recompute`]; `keep_selected` false: the selected row goes where it belongs at
    /// once (a triage of it takes it out).
    fn inbox_rescore(&mut self, keep_selected: bool) {
        let me = self.me.as_ref().map(|u| u.account_id.clone()).unwrap_or_default();
        let keep = if self.in_inbox() && keep_selected { self.selected.as_ref().and_then(|k| self.inbox_id(k)).and_then(|id| Some((id.clone(), self.inbox.bands.band_of(&id)?))) } else { None };
        // The window's copy of each card, where it has another.
        let newest = self.newest_by_issue();
        let shown: HashMap<String, Card> = self
            .inbox
            .rows
            .iter()
            .filter_map(|r| {
                // By issue: a card hidden by its triage may have moved to another key meanwhile.
                let c = self.card_of_issue(&newest, &r.card.id).filter(|c| **c != r.card)?;
                Some((r.card.id.clone(), c.clone()))
            })
            .collect();
        self.inbox.stale = false;
        for (id, seen, had) in self.inbox.recompute(&me, (self.clock)(), keep.as_ref().map(|(id, b)| (id.as_str(), *b)), &shown) {
            self.engine.send(Cmd::Narrow { id, seen, had });
        }
        let b = &self.inbox.bands;
        let newest = self.newest_by_issue();
        // Shown as the window has it now (a change of ours, a newer reading, a new key).
        let cards: Vec<Card> = b
            .now
            .iter()
            .chain(&b.next)
            .chain(&b.waiting)
            .chain(&b.later)
            .filter_map(|id| {
                let r = &self.inbox.row(id)?.card;
                Some(self.card_of_issue(&newest, id).unwrap_or(r).clone())
            })
            .collect();
        self.lists.entry(VIEW.into()).or_default().cards = cards;
        if self.in_inbox() {
            self.rebuild_rows();
        }
        // The card left the inbox under the snooze menu: the menu goes with it.
        if self.menu == Some(Menu::Snooze) && !self.can_triage() {
            self.menu = None;
        }
    }

    /// The issue id of the inbox's card shown as `key`.
    fn inbox_id(&self, key: &str) -> Option<String> {
        let c = self.lists.get(VIEW)?.cards.iter().find(|c| c.key == key)?;
        Some(c.id.clone()).filter(|id| self.inbox.row(id).is_some())
    }

    /// Why the inbox shows card `c`: its score and facts, and its band.
    pub fn inbox_scored(&self, c: &Card) -> Option<(&Scored, &Facts, Option<Band>)> {
        let (s, f) = self.inbox.scored.get(&c.id).filter(|_| self.in_inbox() && !c.id.is_empty())?;
        Some((s, f, self.inbox.bands.band_of(&c.id)))
    }

    /// The rows of the inbox: its notes, then each band's heading and cards ("Pode esperar"
    /// only when open).
    pub(super) fn inbox_rows(&self) -> Vec<Row> {
        let cards = self.cards();
        let f = self.list_filters.get(&self.current);
        let shown = |i: &usize| cards.get(*i).is_some_and(|c| f.is_none_or(|f| f.matches(c)));
        let n = &self.inbox.notices;
        let mut rows: Vec<Row> = n.missing.iter().map(|(name, why)| Row::Note(format!("Fonte “{name}” indisponível, mostrando o que ela trouxe da última vez: {why}"))).collect();
        rows.extend(n.partial.iter().map(|(name, why)| Row::Note(format!("“{name}” foi lida em parte, o restante é o que ela trouxe da última vez: {why}"))));
        rows.extend(n.cut.iter().map(|name| Row::Note(format!("“{name}” tem cards demais: ficaram de fora os de prioridade mais baixa."))));
        let b = &self.inbox.bands;
        let mut spilled = b.spilled.iter().filter_map(|id| b.next.iter().position(|k| k == id)).map(|i| b.now.len() + i).filter(shown);
        let mut more = spilled.next().map(|first| Row::InboxMore { count: 1 + spilled.count(), first });
        let mut at = 0;
        for (band, n) in [(Band::Now, b.now.len()), (Band::Next, b.next.len()), (Band::Waiting, b.waiting.len()), (Band::Later, b.later.len())] {
            let idx: Vec<usize> = (at..at + n).filter(shown).collect();
            at += n;
            let open = self.inbox.band_open(band);
            if !idx.is_empty() {
                rows.push(Row::Band(band, idx.len()));
                if open {
                    rows.extend(idx.iter().copied().map(Row::Card));
                }
            }
            if band == Band::Now && (open || idx.is_empty()) {
                rows.extend(more.take());
            }
        }
        rows
    }

    pub fn toggle_band(&mut self, band: Band) {
        if !self.in_inbox() {
            return;
        }
        if !self.inbox.toggled_bands.remove(&band) {
            self.inbox.toggled_bands.insert(band);
        }
        self.rebuild_filtered_rows();
    }

    /// A card the window now shows otherwise: if it's one of the inbox's, the inbox is scored
    /// again at the next tick.
    pub(super) fn inbox_touched(&mut self, card: &Card) {
        let Some(r) = self.inbox.rows.iter().find(|r| r.card.same_issue(card)) else { return };
        self.inbox.stale = true;
        // Seen out of its column: its time there no longer counts, even back in it, until a
        // reading of a version at least as new (its history then covers the way back).
        if card.updated_ms > r.card.updated_ms && out_of_column(r, card) {
            let at = self.inbox.left_column.entry(r.card.id.clone()).or_default();
            *at = (*at).max(card.updated_ms);
        }
    }

    /// Reads Jira again when it's time, and scores again when the clock changed a score (or
    /// brought a snoozed card back), or a card of it changed in the window. Also after a sleep:
    /// the wall clock is what counts.
    pub fn inbox_tick(&mut self, tx: &mut Tx) -> bool {
        if self.cfg.is_none() || !self.booted {
            return false;
        }
        let now = (self.clock)();
        let loading = self.lists.get(VIEW).is_some_and(|l| l.loading);
        if !loading && now >= self.inbox.next_read_ms {
            self.fetch_inbox();
        }
        let mut changed = false;
        if self.inbox.stale || self.inbox.wake_ms.is_some_and(|w| now >= w) {
            self.inbox_recompute();
            changed = true;
        }
        // A reading on its way wakes the window when it lands.
        let read = (!self.lists.get(VIEW).is_some_and(|l| l.loading)).then_some(self.inbox.next_read_ms);
        if let Some(due) = self.inbox.wake_ms.into_iter().chain(read).min() {
            tx.wake_after(Duration::from_millis((due - now).max(0).unsigned_abs()));
        }
        changed
    }

    /// The selected card's detail as the reading pane shows it, if it has every comment: its
    /// issue, version and newest comment.
    pub(super) fn shown_whole(&self) -> Option<WholeRead> {
        // On the board, its panel closed, the card's detail isn't shown at all.
        if self.on_board() && !self.board_detail {
            return None;
        }
        let key = self.selected.as_ref()?;
        let d = self.details.get(key).filter(|d| self.card(key).is_none_or(|c| c.same_issue(&d.card)))?;
        if d.card.id.is_empty() || d.comments_partial || d.comments.len() < d.comments_total {
            return None;
        }
        Some((d.card.id.clone(), d.card.updated_ms, Frontier::of(&d.comments)))
    }

    /// Records as read the card whose whole detail the last frame drew (see `frame_drawn`).
    pub fn mark_drawn_read(&mut self) -> bool {
        let Some(drawn) = self.drawn_read.take() else { return false };
        // A reading lost while its detail was on screen is sent again once it left and came back.
        let on = drawn.as_ref().map(|(id, ..)| id.clone());
        let left: Vec<String> = self.inbox.unsaved.iter().filter(|u| on.as_ref() != Some(*u)).cloned().collect();
        for u in left {
            self.inbox.unsaved.remove(&u);
            self.inbox.resend.insert(u);
        }
        let Some((id, version_ms, frontier)) = drawn else { return false };
        let lost = self.inbox.resend.remove(&id);
        if !self.inbox.read(&id, version_ms, frontier.as_ref()) && !lost {
            return false;
        }
        self.engine.send(Cmd::MarkRead { id: id.clone(), version_ms, frontier });
        if self.inbox.rows.iter().any(|r| r.card.id == id) {
            self.inbox_recompute();
            return true;
        }
        false
    }

    /// The reading of issue `id` wasn't kept: sent again the next time the card shows whole.
    pub(super) fn inbox_read_lost(&mut self, id: String) {
        self.inbox.unsaved.insert(id);
    }

    /// The selected card, if the inbox shows it.
    fn inbox_selected(&self) -> Option<(String, String)> {
        let key = self.selected.clone().filter(|_| self.in_inbox())?;
        let id = self.inbox_id(&key).filter(|id| !id.is_empty() && self.inbox.scored.contains_key(id))?;
        Some((key, id))
    }

    /// Whether the selected card can be triaged now.
    pub fn can_triage(&self) -> bool {
        self.inbox_selected().is_some()
    }

    /// Opens the snooze menu for the selected card.
    pub fn open_snooze(&mut self) {
        if self.can_triage() {
            self.menu = Some(Menu::Snooze);
        }
    }

    /// Triages the selected card: `e` (seen), `z` (snoozed, `snooze` saying until when) or `m`
    /// (muted). It leaves the inbox and the next row takes the selection.
    pub fn triage(&mut self, state: TriageState, snooze: Option<Snooze>, tx: &mut Tx) {
        self.menu = None;
        let Some((key, id)) = self.inbox_selected() else { return };
        let Some((scored, _)) = self.inbox.scored.get(&id) else { return };
        let Some(row) = self.inbox.row(&id) else { return };
        let now = (self.clock)();
        // At the version the window shows: what was seen is that one.
        let card = self.card(&key).filter(|c| c.same_issue(&row.card) && c.updated_ms > row.card.updated_ms).unwrap_or(&row.card);
        let until = snooze.and_then(|s| inbox::snooze_until(s, now, &self.inbox.zone));
        let t = Triage::new(state, until, card, scored, now);
        let before = self.inbox.triages.get(&id).cloned();
        self.inbox.undo.push((id.clone(), before));
        if self.inbox.undo.len() > UNDO_KEPT {
            self.inbox.undo.remove(0);
        }
        self.engine.send(Cmd::Triage { id: id.clone(), triage: Some(t.clone()) });
        self.inbox.set_triage(&id, Some(t), now);
        let old = self.visible_keys();
        self.inbox_rescore(false);
        self.select_after(&key, &old, tx);
        let what = match (state, snooze) {
            (TriageState::Seen, _) => "marcado como visto".to_owned(),
            (TriageState::Snoozed, s) => format!("adiado {}", snooze_label(s.unwrap_or(Snooze::News))),
            (TriageState::Muted, _) => "silenciado".to_owned(),
        };
        self.toast(format!("{key} {what}. U desfaz."), false);
    }

    /// After `key` left the list, selects the row that followed it in `old` (else the one before).
    fn select_after(&mut self, key: &str, old: &[String], tx: &mut Tx) {
        let now = self.visible_keys();
        let Some(i) = old.iter().position(|k| k == key) else { return };
        if now.iter().any(|k| k == key) {
            return;
        }
        // None left: the card stays open, so nothing typed into it is lost.
        if let Some(next) = old[i + 1..].iter().chain(old[..i].iter().rev()).find(|k| now.contains(k)).cloned() {
            self.select(&next, true, tx);
        }
    }

    /// Takes the latest triage done here back.
    pub fn undo_triage(&mut self, tx: &mut Tx) {
        let Some((id, before)) = self.inbox.undo.pop() else {
            self.toast("Nenhuma triagem para desfazer.".into(), false);
            return;
        };
        self.engine.send(Cmd::Triage { id: id.clone(), triage: before.clone() });
        self.inbox.set_triage(&id, before, (self.clock)());
        self.inbox_recompute();
        let shown = self.lists.get(VIEW).and_then(|l| l.cards.iter().find(|c| c.id == id));
        let key = shown.or_else(|| self.inbox.row(&id).map(|r| &r.card)).map(|c| c.key.clone());
        match key {
            Some(key) if self.in_inbox() && self.visible_keys().contains(&key) => {
                self.select(&key, true, tx);
                self.toast(format!("{key} voltou para a caixa."), false);
            }
            Some(key) => self.toast(format!("Triagem de {key} desfeita."), false),
            None => self.toast("Triagem desfeita.".into(), false),
        }
    }

    /// Scores the bands again if the selected row was held in place (see `Inbox::held`).
    pub(super) fn release_held(&mut self) {
        if self.inbox.held && self.in_inbox() {
            self.inbox_recompute();
        }
    }

    /// Another list opened: the inbox's selected row kept out of place goes where it belongs.
    pub(super) fn inbox_left(&mut self) {
        if self.inbox.held {
            self.inbox_recompute();
        }
    }

    /// Everything of the inbox goes with the account.
    pub(super) fn reset_inbox(&mut self) {
        self.inbox = Inbox::default();
        self.drawn_read.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, NOW};
    use jbb_core::model::{Category, Status};

    fn card(key: &str, id: &str, priority: &str, updated_ms: i64) -> Card {
        Card { id: id.into(), priority: Some(priority.into()), created_ms: updated_ms, updated_ms, ..testing::card(key) }
    }

    fn row(c: Card, facts: Facts) -> inbox::Row {
        inbox::Row { card: c, facts, found: Vec::new(), partial: false }
    }

    fn flagged() -> Facts {
        Facts { flagged: true, ..Facts::default() }
    }

    fn data(rows: Vec<inbox::Row>) -> InboxData {
        InboxData { rows, weights: Weights::default(), ..InboxData::default() }
    }

    #[test]
    fn a_seen_card_leaves_until_it_changes() {
        let mut i = Inbox::default();
        let c = card("PAG-3", "3", "Low", NOW);
        i.take(data(vec![row(c.clone(), flagged())]), NOW);
        i.recompute("me", NOW, None, &HashMap::new());
        let (s, _) = i.scored["3"].clone();
        i.set_triage("3", Some(Triage::new(TriageState::Seen, None, &c, &s, NOW)), NOW);
        i.recompute("me", NOW, None, &HashMap::new());
        assert!(i.bands.band_of("3").is_none());
        // A reading made before the triage was written doesn't bring it back.
        i.take(data(vec![row(c.clone(), flagged())]), NOW + 1000);
        i.recompute("me", NOW + 1000, None, &HashMap::new());
        assert!(i.bands.band_of("3").is_none());
        // A newer version of the card does.
        let mut newer = c;
        newer.updated_ms += 1;
        i.take(data(vec![row(newer, flagged())]), NOW + 2000);
        i.recompute("me", NOW + 2000, None, &HashMap::new());
        assert_eq!(i.bands.band_of("3"), Some(Band::Next));
    }

    #[test]
    fn a_snoozed_card_comes_back_when_its_time_comes() {
        let mut i = Inbox::default();
        let c = card("PAG-3", "3", "Low", NOW);
        i.take(data(vec![row(c.clone(), flagged())]), NOW);
        i.recompute("me", NOW, None, &HashMap::new());
        let (s, _) = i.scored["3"].clone();
        i.set_triage("3", Some(Triage::new(TriageState::Snoozed, Some(NOW + 3_600_000), &c, &s, NOW)), NOW);
        i.recompute("me", NOW, None, &HashMap::new());
        assert!(i.bands.band_of("3").is_none());
        assert!(i.wake_ms.is_some_and(|w| w <= NOW + 3_600_000), "wakes up for it");
        i.recompute("me", NOW + 3_600_000, None, &HashMap::new());
        assert_eq!(i.bands.band_of("3"), Some(Band::Next));
    }

    #[test]
    fn reading_a_card_drops_its_comment_signal() {
        let mut i = Inbox::default();
        let c = card("PAG-5", "5", "Low", NOW);
        let comment = jbb_core::model::Comment { id: "9".into(), author: Some(jbb_core::model::User { account_id: "ana".into(), name: "Ana".into() }), created_ms: NOW - 1000, edited: false, body: String::new(), mentions: Vec::new(), mention_names: Vec::new() };
        let mut r = row(c, Facts::default());
        r.found = vec![comment];
        i.take(InboxData { reads: HashMap::from([("5".to_owned(), Read { version_ms: NOW - 5000, frontier: Frontier { ms: NOW - 9000, id: "1".into() } })]), ..data(vec![r]) }, NOW);
        i.recompute("me", NOW, None, &HashMap::new());
        assert!(i.scored["5"].0.has(inbox::Signal::Comment));
        assert!(i.read("5", NOW, Some(&Frontier { ms: NOW - 1000, id: "9".into() })));
        assert!(!i.read("5", NOW - 1, None), "never moves back");
        i.recompute("me", NOW, None, &HashMap::new());
        assert!(!i.scored["5"].0.has(inbox::Signal::Comment));
    }

    #[test]
    fn a_card_muted_before_it_was_read_comes_back_for_a_mention() {
        let mut i = Inbox::default();
        let c = card("PAG-6", "6", "Low", NOW);
        i.take(data(vec![row(c.clone(), flagged())]), NOW);
        i.recompute("me", NOW, None, &HashMap::new());
        let (s, _) = i.scored["6"].clone();
        i.set_triage("6", Some(Triage::new(TriageState::Muted, None, &c, &s, NOW)), NOW);
        let ana = Some(jbb_core::model::User { account_id: "ana".into(), name: "Ana".into() });
        let mention = jbb_core::model::Comment { id: "9".into(), author: ana, created_ms: NOW + 1000, edited: false, body: String::new(), mentions: vec!["me".into()], mention_names: Vec::new() };
        let mut newer = c;
        newer.updated_ms = NOW + 1000;
        let mut r = row(newer, flagged());
        r.found = vec![mention];
        i.take(data(vec![r]), NOW + 2000);
        i.recompute("me", NOW + 2000, None, &HashMap::new());
        assert!(i.scored.get("6").is_some_and(|(s, _)| s.has(inbox::Signal::Mention)));
    }

    #[test]
    fn a_card_changed_here_is_scored_as_it_is_now() {
        let mut i = Inbox::default();
        let mut c = card("PAG-7", "7", "Low", NOW);
        c.status = Status { id: "td".into(), name: "A fazer".into(), category: Category::ToDo };
        i.take(data(vec![row(c.clone(), Facts { sprint_end_ms: Some(NOW + 3_600_000), ..Facts::default() })]), NOW);
        i.recompute("me", NOW, None, &HashMap::new());
        assert!(i.scored["7"].0.has(inbox::Signal::SprintEnd));
        let mut moved = c;
        moved.status = Status { id: "1".into(), name: "Em andamento".into(), category: Category::InProgress };
        i.recompute("me", NOW, None, &HashMap::from([("7".to_owned(), moved)]));
        assert!(!i.scored["7"].0.has(inbox::Signal::SprintEnd));
    }

    #[test]
    fn a_card_done_here_leaves_the_inbox_once_not_selected() {
        let mut i = Inbox::default();
        let c = card("PAG-9", "9", "Highest", NOW);
        i.take(data(vec![row(c.clone(), flagged())]), NOW);
        let mut done = c;
        done.status = Status { id: "d".into(), name: "Feito".into(), category: Category::Done };
        let shown = HashMap::from([("9".to_owned(), done)]);
        i.recompute("me", NOW, Some(("9", Band::Now)), &shown);
        assert!(i.bands.band_of("9").is_some(), "selected: stays until the next move");
        assert!(i.held, "the next move takes it out, even in the same band");
        i.recompute("me", NOW, None, &shown);
        assert_eq!(i.bands.band_of("9"), None);
    }

    #[test]
    fn a_card_waiting_for_an_answer_leaves_its_band_once_changed_here() {
        let mut i = Inbox::default();
        let c = card("PAG-7", "7", "Low", NOW);
        let asked = inbox::Asked { at_ms: NOW - 3 * 86_400_000, to: None };
        i.take(data(vec![row(c.clone(), Facts { asked: Some(asked), ..Facts::default() })]), NOW);
        i.recompute("me", NOW, None, &HashMap::new());
        assert_eq!(i.bands.band_of("7"), Some(Band::Waiting));
        let mut answered = c;
        answered.updated_ms = NOW + 1;
        i.recompute("me", NOW, None, &HashMap::from([("7".to_owned(), answered)]));
        assert_ne!(i.bands.band_of("7"), Some(Band::Waiting), "maybe answered: unknown until the next reading");
    }

    #[test]
    fn a_card_left_in_review_moves_to_now_without_a_jira_update() {
        const DAY: i64 = 86_400_000;
        let mut i = Inbox::default();
        let c = card("PAG-8", "8", "Low", NOW - 14 * DAY);
        let column = inbox::ColumnTime {
            column: "Revisão".into(), since_ms: NOW + 1 - 15 * DAY / 2, median_ms: 14 * DAY,
            limit: false, statuses: vec![c.status.id.clone()], board: true,
        };
        i.take(data(vec![row(c, Facts { column: Some(column), ..Facts::default() })]), NOW);
        i.recompute("me", NOW, None, &HashMap::new());
        assert_eq!(i.bands.band_of("8"), Some(Band::Next));
        assert_eq!(i.wake_ms, Some(NOW + 1));

        i.recompute("me", NOW + 1, None, &HashMap::new());
        assert_eq!(i.bands.band_of("8"), Some(Band::Now));
        assert_eq!(i.scored["8"].0.points, i.weights.now_at);
        assert!(i.scored["8"].0.has(inbox::Signal::Column));
    }

    #[test]
    fn a_move_within_the_column_keeps_its_time() {
        let mut i = Inbox::default();
        let mut c = card("PAG-8", "8", "Low", NOW);
        c.status = Status { id: "r1".into(), name: "Revisão".into(), category: Category::InProgress };
        let column = inbox::ColumnTime { column: "Revisão".into(), since_ms: NOW - 9 * 86_400_000, median_ms: 3 * 86_400_000, limit: false, statuses: vec!["r1".into(), "r2".into()], board: true };
        i.take(data(vec![row(c.clone(), Facts { column: Some(column), ..Facts::default() })]), NOW);
        let at = |i: &mut Inbox, status: &str| {
            let mut moved = c.clone();
            moved.status.id = status.into();
            moved.updated_ms = NOW + 1;
            i.recompute("me", NOW, None, &HashMap::from([("8".to_owned(), moved)]));
            i.scored["8"].0.has(inbox::Signal::Column)
        };
        assert!(at(&mut i, "r2"), "another status of the column");
        assert!(!at(&mut i, "d"), "out of the column");
        let mut elsewhere = c.clone();
        elsewhere.project_key = "OPS".into();
        i.recompute("me", NOW, None, &HashMap::from([("8".to_owned(), elsewhere)]));
        assert!(!i.scored["8"].0.has(inbox::Signal::Column), "another project, another board");
        let mut relabeled = c.clone();
        relabeled.labels.push("outro-time".into());
        relabeled.updated_ms = NOW + 1;
        i.recompute("me", NOW, None, &HashMap::from([("8".to_owned(), relabeled)]));
        assert!(!i.scored["8"].0.has(inbox::Signal::Column), "the board's filter may leave it out: unknown until a reading");
        let flagged = Card { flagged: Some(true), updated_ms: NOW + 1, ..c.clone() };
        i.recompute("me", NOW, None, &HashMap::from([("8".to_owned(), flagged)]));
        assert!(i.scored["8"].0.has(inbox::Signal::Column), "the impediment flag is no filter of the column");
    }

    #[test]
    fn the_selected_row_keeps_its_band_until_the_next_move() {
        let mut i = Inbox::default();
        let c = card("PAG-3", "3", "Low", NOW);
        i.take(data(vec![row(c.clone(), flagged())]), NOW);
        i.recompute("me", NOW, None, &HashMap::new());
        assert_eq!(i.bands.band_of("3"), Some(Band::Next));
        i.take(data(vec![row(c, Facts::default())]), NOW);
        i.recompute("me", NOW, Some(("3", Band::Next)), &HashMap::new());
        assert_eq!(i.bands.band_of("3"), Some(Band::Next));
        assert!(i.held);
        i.recompute("me", NOW, None, &HashMap::new());
        assert_eq!(i.bands.band_of("3"), Some(Band::Later));
    }
}
