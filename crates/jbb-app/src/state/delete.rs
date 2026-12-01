//! Deleting a card for good, once the person confirms it in a dialog. Never its subtasks: Jira
//! refuses a card that has any, and each goes first on its own.

use super::*;
use jbb_core::model::{Detail, Kind};

/// The card the person asked to delete: the dialog confirming it.
pub struct Deleting {
    /// The key it showed when asked.
    pub key: String,
    /// The issue, by id: what goes, whatever key it has by then.
    pub issue: String,
    pub summary: String,
    /// Sent, Jira's answer awaited.
    pub sent: bool,
    /// Why the last try didn't go.
    pub problem: Option<String>,
}

impl App {
    /// Asks the person to confirm deleting card `key`. One not read from Jira yet (its id
    /// unknown) waits: a key alone could name another issue by then.
    pub fn ask_delete(&mut self, key: &str) {
        let Some((issue, summary)) = self.card(key).map(|c| (c.id.clone(), c.summary.clone())) else { return };
        if issue.is_empty() {
            self.toast(format!("{key} ainda está sendo lido do Jira; exclua em instantes."), true);
            return;
        }
        self.menu = None;
        self.deleting = Some(Deleting { key: key.to_owned(), issue, summary, sent: false, problem: None });
    }

    /// The keys of the subtasks the last reading of the card being deleted names: Jira refuses
    /// it while it has any.
    pub fn delete_subtasks(&self) -> Vec<String> {
        let Some(d) = self.deleting.as_ref().and_then(|x| self.details.values().find(|d| d.card.id == x.issue)) else { return Vec::new() };
        let mut out: Vec<String> = d.embedded_ids.iter().map(|(key, _)| key.clone()).collect();
        for c in d.children.iter().filter(|c| c.kind.kind() == Kind::Subtask) {
            if !out.contains(&c.key) {
                out.push(c.key.clone());
            }
        }
        out
    }

    /// Sends the deletion the dialog asks to confirm.
    pub fn confirm_delete(&mut self) {
        let Some(d) = self.deleting.as_mut().filter(|d| !d.sent) else { return };
        d.sent = true;
        d.problem = None;
        self.engine.send(Cmd::Delete { key: d.key.clone(), issue: d.issue.clone() });
    }

    /// Closes the dialog, unless the deletion is on its way.
    pub fn cancel_delete(&mut self) {
        if self.deleting.as_ref().is_some_and(|d| !d.sent) {
            self.deleting = None;
        }
    }

    pub(super) fn on_deleted(&mut self, key: &str, issue: &str, result: Result<(), String>) {
        let ours = self.deleting.as_ref().is_some_and(|d| d.issue == issue && d.sent);
        match result {
            Ok(()) => {
                if ours {
                    self.deleting = None;
                }
                // The key it was asked under, and the one it has in the window now (it may have
                // moved since).
                let mut keys = vec![key.to_owned()];
                keys.extend(self.known.values().filter(|c| c.id == issue && c.key != key).map(|c| c.key.clone()));
                self.deleted.insert(issue.to_owned(), keys);
                self.drop_deleted();
                self.toast(format!("{key} excluído"), false);
                self.refresh();
            }
            Err(why) => {
                match self.deleting.as_mut().filter(|_| ours) {
                    Some(d) => {
                        d.sent = false;
                        d.problem = Some(why);
                    }
                    None => self.toast(why, true),
                }
                // Subtasks it has now may be why: read again, the dialog names them.
                if let Some(k) = self.known.values().find(|c| c.id == issue).map(|c| c.key.clone()) {
                    self.send_detail(k, issue.to_owned(), Need::Show);
                }
            }
        }
    }

    /// Whether `c` is a copy of an issue deleted here, by its id: a copy without one (cached
    /// before ids were kept) proves nothing, its key may name another issue by now.
    pub(super) fn is_deleted(&self, c: &Card) -> bool {
        !c.id.is_empty() && self.deleted.contains_key(&c.id)
    }

    /// Takes the issues deleted here out of `d`'s children, by id. Whether `d` should be read
    /// again: one went, or a copy without an id goes by a key one of them had.
    pub(super) fn forget_children(&self, d: &mut Detail) -> bool {
        if self.deleted.is_empty() {
            return false;
        }
        let had = d.children.len() + d.embedded_ids.len();
        let full = d.full_children.min(d.children.len());
        let gone = d.children[..full].iter().filter(|c| self.is_deleted(c)).count();
        d.children.retain(|c| !self.is_deleted(c));
        d.full_children = full - gone;
        d.embedded_ids.retain(|(_, id)| id.is_empty() || !self.deleted.contains_key(id));
        let was = |key: &str| self.deleted.values().flatten().any(|k| k == key);
        let unsure = d.children.iter().any(|c| c.id.is_empty() && was(&c.key)) || d.embedded_ids.iter().any(|(key, id)| id.is_empty() && was(key));
        unsure || d.children.len() + d.embedded_ids.len() != had
    }

    /// Takes the issues deleted here out of the window: lists, "Abertos aqui", the inbox, the
    /// palette's results, other cards' children, the open card, and what was kept or going on
    /// about them. By id: a key may name another issue now.
    fn drop_deleted(&mut self) {
        // The keys that name them as the window has them now.
        let keys: HashSet<String> = self.known.keys().chain(self.details.keys()).filter(|k| self.card(k).is_some_and(|c| self.is_deleted(c))).cloned().collect();
        let open = self.selected.as_deref().and_then(|k| self.card(k)).is_some_and(|c| self.is_deleted(c));
        let mut lists = std::mem::take(&mut self.lists);
        for l in lists.values_mut() {
            l.cards.retain(|c| !self.is_deleted(c));
        }
        self.lists = lists;
        let mut cards = std::mem::take(&mut self.seen);
        cards.retain(|c| !self.is_deleted(c));
        self.seen = cards;
        let mut known = std::mem::take(&mut self.known);
        known.retain(|_, c| !self.is_deleted(c));
        self.known = known;
        let mut details = std::mem::take(&mut self.details);
        details.retain(|_, d| !self.is_deleted(&d.card));
        // A parent whose children changed, or may have: read again from Jira, its word on them.
        let mut reread = Vec::new();
        for (k, d) in &mut details {
            if self.forget_children(d) {
                reread.push((k.clone(), d.card.id.clone()));
            }
        }
        self.details = details;
        let mut pending = std::mem::take(&mut self.pending);
        pending.retain(|_, p| !self.is_deleted(&p.before));
        self.pending = pending;
        if let Some(mut p) = self.palette.take() {
            for list in [&mut p.local, &mut p.remote, &mut p.previous] {
                list.retain(|c| !self.is_deleted(c));
            }
            self.palette = Some(p);
        }
        let deleted = &self.deleted;
        self.editables.retain(|_, e| !deleted.contains_key(&e.issue));
        for k in &keys {
            self.drafts.remove(k);
            self.detail_error.remove(k);
        }
        for id in deleted.keys() {
            self.drafts.remove(&format!("#{id}"));
        }
        self.changed.retain(|(k, _)| !keys.contains(k));
        if self.editing.as_ref().is_some_and(|e| deleted.contains_key(&e.issue) || (e.issue.is_empty() && keys.contains(&e.key))) {
            self.editing = None;
        }
        if open {
            self.selected = None;
            self.composer = TextEdit::new("");
            self.board_detail = false;
            self.menu = None;
        }
        self.inbox_forget();
        self.rebuild_rows();
        for (k, id) in reread {
            self.send_detail(k, id, Need::Refetch(0)); // no change of ours: Jira's reading, not the cache's
        }
    }
}
