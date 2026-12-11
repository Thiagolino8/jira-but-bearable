//! Cards marked in the list and what's done to all of them at once: status, assignee, copying
//! their keys and opening them together in Jira. Only in the list (the board moves card by card).

use std::collections::{HashMap, HashSet};

use jbb_core::model::{Card, Status, Transition, User};
use rune::Tx;

use super::{App, Menu};
use crate::engine::Cmd;

#[derive(Default)]
pub struct Bulk {
    /// Cards marked, by key, with the issue (its id; empty: not known) the row showed then. Only
    /// those the open list still shows as that issue (see `App::prune_marks`); only those with
    /// an id are changed (see `App::bulk_target`).
    marked: HashMap<String, String>,
    /// Where a Shift click's range starts: the last card marked or unmarked.
    anchor: Option<String>,
    /// The transitions the open bulk status menu asked for, by card: the request's number.
    asked: HashMap<String, u64>,
    /// Cards whose transitions the open bulk status menu couldn't read.
    failed: HashSet<String>,
    /// Changes sent together and not all answered yet: one toast tells how they went.
    batch: Option<Batch>,
}

struct Batch {
    /// Where the cards it took went: "→ Concluído".
    done: String,
    /// Cards still waiting for Jira's answer.
    left: HashSet<String>,
    ok: usize,
    /// Cards Jira refused, with why.
    failed: Vec<(String, String)>,
    /// The cards left out when it was sent, and why (empty: none).
    skipped: String,
}

/// What the bulk status menu offers: every status some marked card can go to, with how many can.
#[derive(Debug, Default, PartialEq)]
pub struct BulkTargets {
    pub options: Vec<(Status, usize)>,
    /// Marked cards whose transitions are still on their way: nothing can be chosen meanwhile.
    pub loading: usize,
    /// Marked cards with nothing to offer now: their transitions couldn't be read, weren't asked
    /// (another change of theirs still settling) or are about a status they no longer show.
    pub unknown: usize,
}

pub fn cards(n: usize) -> String {
    if n == 1 { "1 card".into() } else { format!("{n} cards") }
}

/// "1 ficou de fora (…)", "2 ficaram de fora (…)"; none: empty.
fn left_out(n: usize, why: &str) -> String {
    match n {
        0 => String::new(),
        1 => format!("1 ficou de fora ({why})"),
        n => format!("{n} ficaram de fora ({why})"),
    }
}

/// The cards a bulk change left out: `same` already so, `busy` with another change on its way
/// or not read from Jira yet (empty: none).
fn skipped(same: usize, busy: usize) -> String {
    let same = match same {
        0 => String::new(),
        1 => "1 já estava assim".to_owned(),
        n => format!("{n} já estavam assim"),
    };
    [same, left_out(busy, "com outra mudança salvando ou ainda não lido do Jira")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("; ")
}

impl App {
    /// The marked cards, in the list's order. None on the board.
    pub fn marked_keys(&self) -> Vec<String> {
        if !self.bulk_on() {
            return Vec::new();
        }
        self.visible_keys().into_iter().filter(|k| self.bulk.marked.contains_key(k)).collect()
    }

    pub fn is_marked(&self, key: &str) -> bool {
        self.bulk.marked.contains_key(key)
    }

    /// The issue (its id; empty: not known) the open list's row under `key` shows, as that row
    /// has it: what the person marks.
    fn row_id(&self, key: &str) -> String {
        self.cards().iter().find(|c| c.key == key).map(|c| c.id.clone()).unwrap_or_default()
    }

    fn mark(&mut self, key: &str) {
        let issue = self.row_id(key);
        self.bulk.marked.insert(key.to_owned(), issue);
    }

    /// Whether keys and the list's bar act on the marked cards instead of the open one.
    pub fn bulk_on(&self) -> bool {
        !self.bulk.marked.is_empty() && !self.on_board()
    }

    /// Drops marks on cards the list no longer shows (another filter, a refresh without them),
    /// or shows as another issue now (the key passed on: nobody marked that one). A mark made
    /// with no id goes once the row has one: nothing tells it's the issue marked.
    pub(super) fn prune_marks(&mut self) {
        if self.bulk.marked.is_empty() {
            return;
        }
        let rows: HashMap<String, String> = self
            .visible_keys()
            .into_iter()
            .map(|k| {
                let id = self.row_id(&k);
                (k, id)
            })
            .collect();
        self.bulk.marked.retain(|k, id| rows.get(k) == Some(id));
        self.close_bulk_menu_if_empty();
    }

    pub fn toggle_mark(&mut self, key: &str) {
        if self.bulk.marked.remove(key).is_none() {
            self.mark(key);
        }
        self.bulk.anchor = Some(key.to_owned());
        self.close_bulk_menu_if_empty();
    }

    /// Whether `key` is marked as the issue `id` (empty: not known, any).
    pub fn marked_as(&self, key: &str, id: &str) -> bool {
        self.bulk.marked.get(key).is_some_and(|m| id.is_empty() || m == id)
    }

    /// Whether `key` is a row of the list showing the issue `id` (empty: not known, any): what
    /// a mark of it would take.
    pub fn can_mark(&self, key: &str, id: &str) -> bool {
        self.visible_keys().iter().any(|k| k == key) && (id.is_empty() || self.row_id(key) == id)
    }

    /// Unmarks `key`, if marked.
    pub fn unmark(&mut self, key: &str) {
        if self.bulk.marked.remove(key).is_some() {
            self.close_bulk_menu_if_empty();
        }
    }

    /// `x`: marks or unmarks the open card and goes to the next, so a run of `x` marks a run of cards.
    pub fn mark_and_step(&mut self, tx: &mut Tx) {
        let Some(key) = self.selected.clone().filter(|k| self.visible_keys().contains(k)) else { return };
        self.toggle_mark(&key);
        self.step(1, tx);
    }

    /// `Shift X`: marks every card the list shows; all already marked, unmarks them.
    pub fn mark_all(&mut self) {
        let keys = self.visible_keys();
        if !keys.is_empty() && keys.iter().all(|k| self.is_marked(k)) {
            self.clear_marks();
        } else {
            let new: Vec<String> = keys.into_iter().filter(|k| !self.is_marked(k)).collect();
            new.iter().for_each(|k| self.mark(k));
        }
    }

    /// Unmarks everything; whether anything was marked.
    pub fn clear_marks(&mut self) -> bool {
        let had = !self.bulk.marked.is_empty();
        self.bulk.marked.clear();
        self.bulk.anchor = None;
        self.close_bulk_menu_if_empty();
        had
    }

    fn close_bulk_menu_if_empty(&mut self) {
        if self.bulk.marked.is_empty() && matches!(self.menu, Some(Menu::BulkStatus | Menu::BulkAssignee)) {
            self.menu = None;
        }
    }

    /// A click on a row: Ctrl (Cmd) toggles its mark, Shift marks the cards from the last one
    /// marked (or the open one) to it; a plain click opens it.
    pub fn click_row(&mut self, key: &str, tx: &mut Tx) {
        let mods = tx.mods();
        if mods.ctrl || mods.cmd {
            crate::shell::cancel_shortcut_hold(self, tx);
            self.toggle_mark(key);
        } else if mods.shift {
            self.mark_range(key);
        } else {
            self.select(key, false, tx);
        }
    }

    /// Marks the cards from the last one marked (or, that one hidden, the open one) to `to`.
    pub fn mark_range(&mut self, to: &str) {
        let keys = self.visible_keys();
        let at = |k: &str| keys.iter().position(|x| x == k);
        let from = [self.bulk.anchor.as_deref(), self.selected.as_deref()].into_iter().flatten().find_map(at);
        let (Some(a), Some(b)) = (from, at(to)) else {
            self.toggle_mark(to);
            return;
        };
        let new: Vec<String> = keys[a.min(b)..=a.max(b)].iter().filter(|k| !self.is_marked(k)).cloned().collect();
        new.iter().for_each(|k| self.mark(k));
        self.bulk.anchor = Some(to.to_owned());
    }

    /// The card a bulk action on `key` changes: the issue marked, by its id, which the list's
    /// row and the card the window has under the key must both have. None otherwise: the key
    /// passed on to another issue (since the list was read or the card was marked), or the row
    /// was cached without an id, so nothing tells it's the issue marked. No change reaches an
    /// issue nobody marked.
    pub(super) fn bulk_target(&self, key: &str) -> Option<&Card> {
        let id = self.bulk.marked.get(key).filter(|id| !id.is_empty())?;
        let card = self.card(key).filter(|c| c.id == *id)?;
        (self.row_id(key) == *id).then_some(card)
    }

    /// A change of `key` still on its way, or a move of the board: nothing else starts meanwhile.
    fn bulk_busy(&self, key: &str) -> bool {
        self.saving(key) || self.moving.contains_key(key)
    }

    /// Opens a bulk menu over the list's bar. The status one asks each marked card's transitions.
    pub fn open_bulk_menu(&mut self, m: Menu) {
        if self.drops_keys(self.now) || !self.bulk_on() {
            return;
        }
        if m == Menu::BulkStatus {
            self.bulk.failed.clear();
            self.bulk.asked.clear();
            for key in self.marked_keys() {
                // A move of the board waits on its own request for these: left alone, as are
                // cards with another change of theirs still on its way.
                if self.bulk_busy(&key) || self.status_waits(&key) {
                    continue;
                }
                let Some((issue, status)) = self.bulk_target(&key).map(|c| (c.id.clone(), c.status.id.clone())) else { continue };
                let req = self.next_status_req(&key);
                self.transitions.remove(&key);
                self.status_asked.insert(key.clone(), status);
                self.bulk.asked.insert(key.clone(), req);
                self.engine.send(Cmd::Transitions { key, req, issue });
            }
        }
        self.menu = Some(m);
    }

    /// The transitions of `key` couldn't be read: the open bulk status menu says so.
    pub(super) fn bulk_transitions_failed(&mut self, key: &str) -> bool {
        let open = self.menu == Some(Menu::BulkStatus) && self.bulk.asked.contains_key(key);
        if open {
            self.bulk.failed.insert(key.to_owned());
        }
        open
    }

    /// The transitions the bulk menu read for `key`, if they're still about the status it shows.
    fn current_transitions(&self, key: &str) -> Option<&[Transition]> {
        let card = self.bulk_target(key)?;
        if self.status_asked.get(key) != Some(&card.status.id) || self.bulk.asked.get(key) != self.status_reqs.get(key) {
            return None;
        }
        self.transitions.get(key).map(Vec::as_slice)
    }

    /// Whether the bulk menu's request for `key` may still answer: asked, not answered, failed
    /// or overtaken by another (a change of the card asks no more), the card where it was.
    fn bulk_reading(&self, key: &str) -> bool {
        let Some(card) = self.bulk_target(key) else { return false };
        self.bulk.asked.get(key).is_some_and(|r| self.status_reqs.get(key) == Some(r))
            && self.status_asked.get(key) == Some(&card.status.id)
            && !self.bulk.failed.contains(key)
            && !self.transitions.contains_key(key)
    }

    pub fn bulk_targets(&self) -> BulkTargets {
        let mut t = BulkTargets::default();
        for key in self.marked_keys() {
            // Another change still on its way: left out when sent, so not counted as able to go.
            if self.bulk_busy(&key) {
                t.unknown += 1;
                continue;
            }
            match self.current_transitions(&key) {
                Some(ts) => {
                    // A status reached by two transitions counts the card once.
                    let mut seen = HashSet::new();
                    for tr in ts.iter().filter(|tr| seen.insert(tr.to.id.clone())) {
                        match t.options.iter_mut().find(|(s, _)| s.id == tr.to.id) {
                            Some((_, n)) => *n += 1,
                            None => t.options.push((tr.to.clone(), 1)),
                        }
                    }
                }
                None if self.bulk_reading(&key) => t.loading += 1,
                None => t.unknown += 1,
            }
        }
        t
    }

    /// Moves every marked card that can go to status `to`, each by its own transition. Not while
    /// any marked card's transitions are still on their way (the menu offers nothing then).
    pub fn bulk_transition(&mut self, to: &Status) {
        self.menu = None;
        if self.batch_running() || self.bulk_targets().loading > 0 {
            return;
        }
        let keys = self.marked_keys();
        let mut go = Vec::new();
        for key in &keys {
            let t = self.current_transitions(key).and_then(|ts| ts.iter().find(|t| t.to.id == to.id)).cloned();
            if let (Some(t), Some(card)) = (t, self.bulk_target(key).cloned())
                && !self.bulk_busy(key)
            {
                go.push((key.clone(), t, card));
            }
        }
        let sent: Vec<String> = go.into_iter().filter(|(key, t, card)| self.transition_of(key, t, Some(card))).map(|(key, ..)| key).collect();
        let skipped = left_out(keys.len() - sent.len(), "sem essa transição agora, com outra mudança salvando ou ainda não lido do Jira");
        self.start_batch(format!("→ {}", to.name), sent, skipped, &format!("Nenhum card marcado pode ir para {} agora", to.name));
    }

    /// Assigns every marked card to `to` (none: nobody), skipping those already so.
    pub fn bulk_assign(&mut self, to: Option<User>) {
        self.menu = None;
        if self.batch_running() {
            return;
        }
        let account = to.as_ref().map(|u| u.account_id.clone());
        let (mut sent, mut same, mut busy) = (Vec::new(), 0, 0);
        for key in self.marked_keys() {
            match self.bulk_target(&key).map(|c| c.assignee.as_ref().map(|u| &u.account_id) == account.as_ref()) {
                Some(true) => same += 1,
                Some(false) if !self.bulk_busy(&key) && self.assign_of(&key, to.clone()) => sent.push(key),
                _ => busy += 1,
            }
        }
        let done = match &to {
            Some(u) if self.me.as_ref().is_some_and(|me| me.account_id == u.account_id) => "→ você".to_owned(),
            Some(u) => format!("→ {}", u.name),
            None => "→ sem responsável".to_owned(),
        };
        self.start_batch(done, sent, skipped(same, busy), "Nada mudou nos cards marcados");
    }

    /// Flags every marked card as an impediment (`on`) or takes the flag off, skipping those
    /// already so.
    pub fn bulk_flag(&mut self, on: bool) {
        self.menu = None;
        if self.batch_running() {
            return;
        }
        let (mut sent, mut same, mut busy) = (Vec::new(), 0, 0);
        for key in self.marked_keys() {
            match self.bulk_target(&key).map(|c| c.is_flagged() == on) {
                Some(true) => same += 1,
                Some(false) if !self.bulk_busy(&key) && self.flag_of(&key, on) => sent.push(key),
                _ => busy += 1,
            }
        }
        let done = if on { "com impedimento" } else { "sem impedimento" };
        self.start_batch(done.to_owned(), sent, skipped(same, busy), "Nada mudou nos cards marcados");
    }

    /// `!` with cards marked: flags them all; all flagged already, takes the flags off.
    pub fn bulk_toggle_flag(&mut self) {
        let all = self.bulk_all_flagged();
        self.bulk_flag(!all);
    }

    /// Whether every marked card is flagged: `!` takes the flags off.
    pub fn bulk_all_flagged(&self) -> bool {
        let keys = self.marked_keys();
        !keys.is_empty() && keys.iter().all(|k| self.bulk_target(k).is_some_and(Card::is_flagged))
    }

    /// `i` with cards marked: all of them to me.
    pub fn bulk_take(&mut self) {
        if let Some(me) = self.me.clone() {
            self.bulk_assign(Some(me));
        }
    }

    fn batch_running(&mut self) -> bool {
        let running = self.bulk.batch.is_some();
        if running {
            // Not a failure: the batch's summary, coming soon, takes its place on screen.
            self.toast("A ação em massa anterior ainda está salvando".into(), false);
        }
        running
    }

    fn start_batch(&mut self, done: String, sent: Vec<String>, skipped: String, none: &str) {
        if sent.is_empty() {
            self.toast(if skipped.is_empty() { none.to_owned() } else { format!("{none}: {skipped}") }, true);
            return;
        }
        self.toast(format!("Salvando {}…", cards(sent.len())), false);
        self.bulk.batch = Some(Batch { done, left: sent.into_iter().collect(), ok: 0, failed: Vec::new(), skipped });
    }

    /// Jira answered the change of `key`. `None`: not part of a batch, toasted as usual. `Some`:
    /// whether that was the batch's last answer (its summary toasted, the list read again).
    pub(super) fn batch_answered(&mut self, key: &str, result: &Result<(), String>) -> Option<bool> {
        let b = self.bulk.batch.as_mut().filter(|b| b.left.contains(key))?;
        b.left.remove(key);
        match result {
            Ok(()) => b.ok += 1,
            Err(e) => b.failed.push((key.to_owned(), e.clone())),
        }
        if !b.left.is_empty() {
            return Some(false);
        }
        let b = self.bulk.batch.take()?;
        let mut text = if b.failed.is_empty() {
            format!("{} {}", cards(b.ok), b.done)
        } else {
            let keys: Vec<&str> = b.failed.iter().map(|(k, _)| k.as_str()).collect();
            format!("{} de {} {}. Falharam {}: {}", b.ok, cards(b.ok + b.failed.len()), b.done, keys.join(", "), b.failed[0].1)
        };
        if !b.skipped.is_empty() {
            text.push_str(&format!(". {}", b.skipped));
        }
        self.toast_always(text, !b.failed.is_empty());
        Some(true)
    }

    /// Copies the marked cards' keys (or links), one per line.
    pub fn bulk_copy(&mut self, link: bool, tx: &mut Tx) {
        let keys = self.marked_keys();
        let lines: Vec<String> = match (&self.cfg, link) {
            (Some(c), true) => keys.iter().map(|k| c.browse_url(k)).collect(),
            _ => keys.clone(),
        };
        tx.copy(lines.join("\n"));
        let n = keys.len();
        self.toast(
            match (link, n) {
                (true, 1) => "1 link copiado".to_owned(),
                (true, n) => format!("{n} links copiados"),
                (false, 1) => "1 chave copiada".to_owned(),
                (false, n) => format!("{n} chaves copiadas"),
            },
            false,
        );
    }

    /// Opens the marked cards in Jira's issue search, all in one tab.
    pub fn bulk_open(&self, tx: &mut Tx) {
        let Some(cfg) = &self.cfg else { return };
        let keys = self.marked_keys();
        if !keys.is_empty() {
            // Keys are letters, digits, `-` and `_`: only the JQL around them needs escaping.
            let _ = tx.open_url(&format!("{}/issues/?jql=key%20in%20({})", cfg.base_url(), keys.join("%2C")));
        }
    }
}
