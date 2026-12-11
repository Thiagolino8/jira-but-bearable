//! Changing a card where it's read (see `jbb_core::edit`): its title, its description and every
//! field Jira lets the person change, one editor at a time. A change shows at once, as a status
//! change does (see `Pending`); one Jira refuses comes back in its editor with why, what was
//! typed kept.

use jbb_core::capture::{ACCOUNT, Field as Meta, Input, ME, NOBODY};
use jbb_core::edit::{self, Editable};
use jbb_core::model::User;
use rune::{TextEdit, Tx};
use serde_json::{Value, json};

use super::{App, Field, Sync};
use crate::engine::Cmd;

/// How long, in seconds, a card stays open before its fields are read: `j` and `k` go past
/// cards without reading theirs.
const REST: f64 = 0.4;
/// How long a name typed in a person field rests before Jira is asked for people.
const PEOPLE_REST: f64 = 0.25;
/// How long after a reading that missed the sprints the open card's fields are read again.
const SPRINTS_AGAIN: f64 = 30.0;

/// The title's field id.
pub const TITLE: &str = "summary";
/// The description's field id.
pub const DESCRIPTION: &str = "description";
/// The assignee's field id: shown changing as the menu changes it (see `App::assign_of`).
pub const ASSIGNEE: &str = "assignee";

/// Where an editor opens: by what was pressed to open it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// The card's head: its title, a property chip.
    Head,
    /// Its row among the card's fields.
    Fields,
}

/// The fields of a card the person may change, as last read.
pub struct Editables {
    /// The issue they're of (empty: asked by key, not answered yet).
    pub issue: String,
    /// The issue the card showed when they were asked for, and when it was updated: read again
    /// once it shows another, or a newer reading of it.
    card: String,
    updated: i64,
    pub list: Option<Result<Vec<Editable>, String>>,
    /// The reading on its way, by number.
    asked: Option<u64>,
    /// A change landed since the last reading: read again.
    pub(super) stale: bool,
    /// The last reading failed (what was read before stays shown, not trusted to save on).
    failed: bool,
    /// The sprints to choose from couldn't be read: read again a while later (see
    /// [`SPRINTS_AGAIN`]), on coming back, or on `R`.
    pub missed: bool,
    /// When the last reading answered.
    read: f64,
    /// The story points' field id, when the site has one.
    pub points: Option<String>,
}

impl Editables {
    pub fn get(&self, id: &str) -> Option<&Editable> {
        self.list.as_ref()?.as_ref().ok()?.iter().find(|e| e.field.id == id)
    }

    /// Being read (again).
    pub fn reading(&self) -> bool {
        self.asked.is_some()
    }
}

/// One choice a picker offers (see [`Editing::choices`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pick {
    /// What choosing it puts in the field's value (see `capture::values_of`).
    pub value: String,
    pub label: String,
    /// The field holds it (for a multiple choice), or would once saved.
    pub chosen: bool,
}

/// The editor open: one field of one card.
pub struct Editing {
    pub key: String,
    pub place: Place,
    /// The issue it changes (empty: not known, sent by key).
    pub issue: String,
    pub field: Meta,
    /// What the field held as the editing started (long text: its Markdown), which Jira must
    /// still have for the change to go (see `edit::unchanged`).
    pub then: Value,
    /// What the editor started with (see `Editable::initial`).
    initial: String,
    /// The text typed: the value itself, or what a picker looks for.
    pub text: TextEdit,
    /// A picker's choice (see `capture::values_of`).
    pub pick: String,
    /// The name of the person (or option) picked, for what shows while it saves.
    picked_name: String,
    /// The names of the people a field of many holds or was given, by value.
    named: Vec<(String, String)>,
    /// The picker's choice under the keys, by its place in [`Editing::choices`].
    pub at: usize,
    /// People Jira found for what was typed: the number of the search, its query, its answer.
    people_seq: u64,
    people_query: Option<String>,
    /// What the people held were found for.
    people_for: Option<String>,
    pub people: Option<Result<Vec<User>, String>>,
    /// When the name typed has rested enough to look for.
    people_due: f64,
    /// Why Jira refused it, or what's wrong in it.
    pub problem: Option<String>,
    /// The problem went to the screen reader.
    pub said: bool,
    /// Sent: hidden while Jira answers, back with why if it refuses.
    pub sent: bool,
    /// The value sent and what it shows, for the fields as read until they're read again.
    sending: Option<(Value, String)>,
    /// Escape pressed once on long text that changed: again drops it.
    pub discarding: bool,
    /// Jira refused it: the next reading of the fields becomes what it changes from.
    rebase: bool,
    /// Saved before the fields were read: it goes once they are.
    waiting: bool,
    /// The choice under the keys changed on its own (a search answered): to say.
    pub heard: Option<String>,
    /// Jira refused it: it goes again only when saved, never by a press outside.
    refused: bool,
}

/// Whether the field takes typing as its value (else a picker chooses it).
pub fn typed(input: &Input) -> bool {
    matches!(input, Input::Text | Input::LongText | Input::Number | Input::Date | Input::DateTime | Input::Parent | Input::Labels)
}

impl Editing {
    fn new(key: String, place: Place, issue: String, field: Meta, then: Value, initial: String) -> Self {
        let typing = typed(&field.input);
        let mut text = TextEdit::new(if typing { initial.as_str() } else { "" });
        text.focused = true;
        let pick = if typing { String::new() } else { initial.clone() };
        let picked_name = then["displayName"].as_str().unwrap_or_default().to_owned();
        let named = people(&then);
        Self {
            key,
            place,
            issue,
            field,
            then,
            initial,
            text,
            pick,
            picked_name,
            named,
            at: 0,
            people_seq: 0,
            people_query: None,
            people_for: None,
            people: None,
            people_due: f64::NEG_INFINITY,
            problem: None,
            said: true,
            sent: false,
            sending: None,
            discarding: false,
            rebase: false,
            waiting: false,
            heard: None,
            refused: false,
        }
    }

    /// Whether it holds what it started with no longer.
    pub fn dirty(&self) -> bool {
        self.value() != self.initial
    }

    /// The field's value as the editor has it (see `capture::values_of`).
    fn value(&self) -> &str {
        if typed(&self.field.input) { &self.text.text } else { &self.pick }
    }

    /// The person field searches Jira as it's typed in.
    pub fn searches(&self) -> bool {
        matches!(self.field.input, Input::User | Input::Users)
    }

    /// Jira is asked (or about to be) for the people what's typed names: till it answers, those
    /// found for another name aren't the answer, and "Nada encontrado." isn't either.
    pub fn people_searching(&self) -> bool {
        let typed = self.text.text.trim();
        self.searches() && (!typed.is_empty() || self.field.id == ASSIGNEE) && self.people_for.as_deref() != Some(typed)
    }

    /// Its picker turns each choice on or off, and saves them all at once.
    pub fn many(&self) -> bool {
        matches!(self.field.input, Input::Multi(_) | Input::Users)
    }

    /// What a picker offers for what's typed, in order: for a person, me and nobody, then those
    /// Jira found (and the one the field holds, when nothing's typed); for a choice, none first
    /// when the field may be empty.
    pub fn choices(&self, me: Option<&User>) -> Vec<Pick> {
        let typed = self.text.text.trim();
        let query = fold(typed);
        let hit = |label: &str| query.is_empty() || fold(label).contains(&query);
        let picked: Vec<&str> = self.pick.split(',').filter(|v| !v.is_empty()).collect();
        let one = |value: String, label: String| Pick { chosen: self.pick == value, value, label };
        // Those Jira found for what's typed now; for an earlier search, only those it still names.
        let fresh = self.people_for.as_deref() == Some(typed);
        let found = self.people.iter().flatten().flatten().filter(|u| fresh || (!typed.is_empty() && hit(&u.name)));
        let mine = |id: &str| me.is_some_and(|m| m.account_id == id);
        let mut out = Vec::new();
        match &self.field.input {
            Input::Choice(options) | Input::Cascade(options) | Input::Sprint(options) => {
                if !self.field.required && hit("Nenhum") {
                    out.push(one(String::new(), "Nenhum".into()));
                }
                out.extend(options.iter().filter(|(_, name)| hit(name)).map(|(id, name)| one(id.clone(), name.clone())));
                // Chosen, and no longer offered (a sprint closed meanwhile): shown, to choose again.
                if !self.pick.is_empty() && !options.iter().any(|(id, _)| *id == self.pick) {
                    let name = if self.picked_name.is_empty() { self.pick.clone() } else { self.picked_name.clone() };
                    out.push(one(self.pick.clone(), format!("{name} (indisponível)")));
                }
            }
            Input::Multi(options) => {
                out.extend(options.iter().filter(|(_, name)| hit(name)).map(|(id, name)| Pick { value: id.clone(), label: name.clone(), chosen: picked.contains(&id.as_str()) }));
                // Marked, and no longer offered: shown, to take out.
                for v in picked.iter().filter(|v| !options.iter().any(|(id, _)| id == *v)) {
                    let name = self.named.iter().find(|(n, _)| n == v).map_or(*v, |(_, name)| name.as_str());
                    out.push(Pick { value: (*v).to_owned(), label: format!("{name} (indisponível)"), chosen: true });
                }
            }
            Input::User => {
                if let Some(me) = me.filter(|m| hit(&m.name) || hit("eu")) {
                    out.push(one(ME.into(), format!("Eu ({})", me.name)));
                }
                if !self.field.required && hit("Ninguém") {
                    out.push(one(NOBODY.into(), "Ninguém".into()));
                }
                // The one it holds, while the search hasn't said otherwise.
                if let Some(id) = self.then["accountId"].as_str().filter(|id| query.is_empty() && !mine(id)) {
                    out.push(one(format!("{ACCOUNT}{id}"), self.then["displayName"].as_str().unwrap_or(id).to_owned()));
                }
                for u in found.filter(|u| !mine(&u.account_id)) {
                    let value = format!("{ACCOUNT}{}", u.account_id);
                    if !out.iter().any(|c| c.value == value) {
                        out.push(one(value, u.name.clone()));
                    }
                }
            }
            // Me, those it holds or was given (taken out, they stay to put back), then those
            // Jira found.
            Input::Users => {
                let many = |value: String, label: String| Pick { chosen: picked.contains(&value.as_str()), value, label };
                if let Some(me) = me.filter(|m| hit(&m.name) || hit("eu")) {
                    out.push(many(format!("{ACCOUNT}{}", me.account_id), format!("Eu ({})", me.name)));
                }
                let named = self.named.iter().filter(|(value, name)| !value.strip_prefix(ACCOUNT).is_some_and(mine) && hit(name));
                let found = found.filter(|u| !mine(&u.account_id)).map(|u| (format!("{ACCOUNT}{}", u.account_id), u.name.clone()));
                for (value, name) in named.cloned().chain(found) {
                    if !out.iter().any(|c| c.value == value) {
                        out.push(many(value, name));
                    }
                }
            }
            _ => {}
        }
        // What's picked shows as chosen, mine too when the field holds me.
        if let Some(me) = me {
            let held = format!("{ACCOUNT}{}", me.account_id);
            for c in &mut out {
                c.chosen |= c.value == ME && self.pick == held;
            }
        }
        out
    }
}

/// `s` lowercase, without accents: "ninguem" finds "Ninguém".
fn fold(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            c => c,
        })
        .collect()
}

impl App {
    /// The fields of `key` the person may change, as last read for the issue it shows.
    pub fn editables_of(&self, key: &str) -> Option<&Editables> {
        let id = self.card(key).map(|c| c.id.as_str()).unwrap_or_default();
        self.editables.get(key).filter(|e| id.is_empty() || e.issue.is_empty() || e.issue == id)
    }

    /// The editor of field `id` of card `key`, if it's open (not sent).
    pub fn editor(&self, key: &str, id: &str) -> Option<&Editing> {
        self.editing.as_ref().filter(|e| !e.sent && e.field.id == id && self.edits(e, key))
    }

    /// An editor not sent yet on screen: the selected card's, in its page (on the board, the
    /// panel open). One left open on another card waits there, as typed, for that card.
    pub fn editor_shown(&self) -> bool {
        let Some(e) = self.editing.as_ref().filter(|e| !e.sent) else { return false };
        self.selected.as_deref().is_some_and(|key| self.edits(e, key)) && (!self.on_board() || self.board_detail)
    }

    /// Whether `e` edits the card shown as `key`: the same issue, whatever its key now (by key
    /// while either id is unknown).
    fn edits(&self, e: &Editing, key: &str) -> bool {
        match self.card(key).map(|c| c.id.as_str()).filter(|id| !id.is_empty()) {
            // Its issue shows nowhere here anymore (its key passed on): the draft stays under the
            // key, to copy, and can't go (see `save_edit`).
            Some(id) if !e.issue.is_empty() => id == e.issue || (e.key == key && !self.known.values().any(|c| c.id == e.issue)),
            _ => e.key == key,
        }
    }

    /// What a change of field `id` of card `key` still settling shows, and where it stands.
    pub fn pending_field(&self, key: &str, id: &str) -> Option<(&str, Option<Sync>)> {
        let p = self.pending.get(key)?;
        let asked = self.detail_asked.get(key);
        let checking = |n: u64| asked.is_some_and(|a| a.refetches.iter().any(|r| *r != 0 && *r >= n));
        let text = p.text_of(id)?;
        let sets = |f: &Field| match f {
            Field::Other { id: other, .. } => other == id,
            Field::Assignee(_) => id == ASSIGNEE,
            Field::Status(_) | Field::Flag(_) => false,
        };
        Some((text, p.sync(&sets, &checking)))
    }

    /// Opens the editor of field `id` of the selected card, at `place`: its title, description
    /// and assignee at once, any other once its fields are read. One editor at a time: one with
    /// changes isn't dropped.
    pub fn edit(&mut self, id: &str, place: Place, tx: &mut Tx) {
        let Some(key) = self.selected.clone() else { return };
        // On the board, the card's panel shows it.
        if self.on_board() {
            self.board_detail = true;
        }
        let here = self.editing.as_ref().is_some_and(|e| self.edits(e, &key));
        if let Some(e) = &mut self.editing {
            if here && e.field.id == id && !e.sent {
                e.place = place;
                e.text.focused = true;
                return;
            }
            if e.sent {
                let (name, key) = (e.field.name.clone(), e.key.clone());
                self.toast(format!("{key} ainda está salvando {name}"), true);
                return;
            }
            if e.dirty() {
                let (name, key) = (e.field.name.clone(), e.key.clone());
                self.toast(format!("Salve ou cancele a edição de {name} em {key} antes"), true);
                return;
            }
        }
        let Some(card) = self.card(&key).cloned() else { return };
        let listed = self.editables_of(&key).and_then(|e| e.get(id)).cloned();
        // Read, and Jira's form leaves it out: the person may not change it (assigning takes
        // its own permission).
        let read = self.editables_of(&key).is_some_and(|e| e.list.as_ref().is_some_and(Result::is_ok));
        if read && listed.is_none() && id != ASSIGNEE {
            self.toast(format!("Este campo não pode ser editado em {key}"), true);
            return;
        }
        if let Some(x) = &listed {
            let refusal = match &x.lossy {
                Some(kind) => Some(format!("{} tem conteúdo que o Markdown não preserva ({kind}); edite no Jira", x.field.name)),
                None if !x.editable() => Some(format!("{} só pode ser editado no Jira", x.field.name)),
                None => None,
            };
            if let Some(r) = refusal {
                self.toast(r, true);
                return;
            }
        }
        // Empty for a card cached before its id was kept: saving confirms the issue first.
        let issue = card.id.clone();
        let editing = match (id, listed) {
            // The title as the card shows it now: the newest reading.
            (TITLE, x) => {
                let field = x.map_or_else(|| Meta { id: TITLE.into(), name: "Título".into(), input: Input::Text, required: true, default: false }, |x| x.field);
                Editing::new(key, place, issue, field, json!(card.summary), card.summary.clone())
            }
            // The description as read with the card, when it's this card's.
            (DESCRIPTION, x) => {
                let read = self.details.get(&key).filter(|d| d.card.same_issue(&card)).map(|d| d.description.trim().to_owned());
                let Some(markdown) = read.or_else(|| x.as_ref().map(Editable::initial)) else { return };
                let field = x.map_or_else(|| Meta { id: DESCRIPTION.into(), name: "Descrição".into(), input: Input::LongText, required: false, default: false }, |x| x.field);
                Editing::new(key, place, issue, field, json!(markdown), markdown)
            }
            // The assignee as the card shows it now.
            (ASSIGNEE, x) => {
                let field = x.map_or_else(|| Meta { id: ASSIGNEE.into(), name: "Responsável".into(), input: Input::User, required: false, default: false }, |x| x.field);
                let then = card.assignee.as_ref().map_or(Value::Null, |u| json!({ "accountId": u.account_id, "displayName": u.name }));
                let initial = card.assignee.as_ref().map_or_else(String::new, |u| format!("{ACCOUNT}{}", u.account_id));
                Editing::new(key, place, issue, field, then, initial)
            }
            (_, Some(x)) => {
                let (then, initial) = (then_of(&x), x.initial());
                Editing::new(key, place, issue, x.field, then, initial)
            }
            (_, None) => {
                self.toast("Os campos do card ainda estão sendo lidos".into(), true);
                return;
            }
        };
        self.menu = None;
        self.editing = Some(editing);
        // Nothing typed to rest on yet: whom a person field offers is asked for at once.
        tx.wake_at(tx.clock());
    }

    /// Closes the editor open, dropping what it holds.
    pub fn cancel_edit(&mut self, tx: &mut Tx) {
        if self.editing.as_ref().is_some_and(|e| !e.sent) {
            self.editing = None;
            tx.blur();
        }
    }

    /// Escape in the editor: it closes, but long text that changed asks first (a second Escape
    /// drops it).
    pub fn escape_edit(&mut self, tx: &mut Tx) {
        let Some(e) = self.editing.as_mut().filter(|e| !e.sent) else { return };
        // A save waiting for the fields doesn't go meanwhile.
        e.waiting = false;
        if e.field.input == Input::LongText && e.dirty() && !e.discarding {
            e.discarding = true;
            e.problem = Some("Esc de novo descarta o que você escreveu.".into());
            e.said = false;
            return;
        }
        self.cancel_edit(tx);
    }

    /// A press outside the editor's popover: what was typed or marked is saved, as Jira does; a
    /// choice Jira refused stays until saved or cancelled; an untouched picker just closes.
    pub fn dismiss_edit(&mut self, tx: &mut Tx) {
        match self.editing.as_ref().filter(|e| !e.sent) {
            // Refused (or waiting): it goes again only when the person says so.
            Some(e) if e.problem.is_some() || e.refused => {}
            Some(e) if e.dirty() && (typed(&e.field.input) || e.many()) => self.save_edit(),
            Some(e) if e.dirty() => {}
            Some(_) => self.cancel_edit(tx),
            None => {}
        }
    }

    /// What's typed in the editor changed: the picker starts over, and a person field looks for
    /// the name once it rests.
    pub fn edit_typed(&mut self, tx: &mut Tx) {
        let now = self.now;
        if let Some(e) = self.editing.as_mut() {
            e.at = 0;
            // Changed since it was saved: it waits to be saved again.
            let waited = std::mem::take(&mut e.waiting);
            if e.discarding || waited {
                e.discarding = false;
                e.problem = None;
            }
            if e.searches() {
                e.people_due = now + PEOPLE_REST;
                tx.wake_at(e.people_due);
            }
        }
    }

    /// Moves the picker's choice under the keys by `step`, round.
    pub fn edit_step(&mut self, step: isize) {
        let me = self.me.clone();
        let Some(e) = self.editing.as_mut() else { return };
        let n = e.choices(me.as_ref()).len();
        if n > 0 {
            e.at = (e.at as isize + step).rem_euclid(n as isize) as usize;
        }
    }

    /// The picker's choice `value`: a multiple choice turns it on or off; any other is saved.
    pub fn edit_choose(&mut self, value: &str) {
        let me = self.me.clone();
        let Some(e) = self.editing.as_mut().filter(|e| !e.sent) else { return };
        if e.many() {
            let mut picked: Vec<String> = e.pick.split(',').filter(|v| !v.is_empty()).map(str::to_owned).collect();
            match picked.iter().position(|v| v == value) {
                Some(i) => {
                    picked.remove(i);
                }
                None => picked.push(value.to_owned()),
            }
            e.pick = picked.join(",");
            // One no longer offered, taken out, leaves the list: the keys stay on it.
            e.at = e.at.min(e.choices(me.as_ref()).len().saturating_sub(1));
            if std::mem::take(&mut e.waiting) {
                e.problem = None;
            }
            // A person found stays named, to show and to take out again.
            if let Some(c) = e.choices(me.as_ref()).into_iter().find(|c| c.value == value)
                && !e.named.iter().any(|(v, _)| v == value)
            {
                let name = me.as_ref().filter(|m| value == format!("{ACCOUNT}{}", m.account_id)).map_or(c.label, |m| m.name.clone());
                e.named.push((value.to_owned(), name));
            }
            return;
        }
        // The same one again keeps its name (one no longer offered shows marked as such).
        if e.pick != value {
            e.picked_name = e.choices(me.as_ref()).into_iter().find(|c| c.value == value).map(|c| c.label).unwrap_or_default();
        }
        if value == ME {
            e.picked_name = me.as_ref().map(|m| m.name.clone()).unwrap_or_default();
        }
        e.pick = value.to_owned();
        self.save_edit();
    }

    /// The picker's choice under the keys, as [`App::edit_choose`].
    pub fn edit_choose_at(&mut self) {
        let me = self.me.clone();
        let Some(value) = self.editing.as_ref().and_then(|e| e.choices(me.as_ref()).into_iter().nth(e.at)).map(|c| c.value) else { return };
        self.edit_choose(&value);
    }

    /// Sends the editor's value: shown at once, the editor hidden until Jira answers. Nothing
    /// changed, it just closes.
    pub fn save_edit(&mut self) {
        let me = self.me.clone();
        let Some(e) = self.editing.as_ref().filter(|e| !e.sent) else { return };
        // Nothing changed: it just closes (a value that reads apart from Jira's, a parent by key
        // say, isn't sent for nothing).
        if !e.dirty() {
            self.editing = None;
            return;
        }
        // The issue it changes, under the key it shows now (the same issue, moved, keeps it).
        let key = self.selected.clone().filter(|k| self.edits(e, k)).unwrap_or_else(|| e.key.clone());
        // The issue the card showed as the editing started. One cached before its id was kept
        // gets it once read from Jira: shown first, it takes the change only once confirmed.
        let bound = !e.issue.is_empty();
        let shown = self.card(&key).map(|c| c.id.clone()).filter(|id| !id.is_empty());
        let issue = if bound { Some(e.issue.clone()) } else { shown };
        // The form as read for that issue and the card's version shown, after any change landed
        // and with no newer reading on its way: a field Jira's form leaves out (or the app can't
        // carry) isn't sent, nor one whose form isn't known yet (it goes once it is).
        let read = self.fresh_form(&key, issue.as_deref());
        let meta = read.map(|list| list.iter().find(|x| x.field.id == e.field.id).filter(|x| x.editable()).map(|x| x.field.clone()));
        // The key names another issue by now (the one edited moved on, out of sight).
        let elsewhere = bound && self.card(&key).map(|c| c.id.as_str()) != Some(e.issue.as_str());
        let problem = match (&issue, &meta) {
            _ if elsewhere => Some(format!("{key} agora é outro card no Jira; copie o que escreveu e edite o card certo.")),
            (None, _) => Some(format!("{key} ainda está sendo lido do Jira; salve de novo em instantes.")),
            (Some(_), Some(None)) => Some(format!("{} não pode mais ser editado aqui em {key}; copie o que escreveu e edite no Jira.", e.field.name)),
            _ => None,
        };
        let confirm = problem.is_none() && !bound;
        // Refused: what Jira has now is read before it goes again.
        let waiting = problem.is_none() && !confirm && (meta.is_none() || e.rebase);
        if waiting && self.editables.get(&key).is_none_or(|x| x.asked.is_none()) {
            self.ask_editables(&key);
        }
        let Some(e) = self.editing.as_mut() else { return };
        e.key = key;
        if let Some(Some(field)) = meta {
            e.field = field;
        }
        e.waiting = waiting;
        if confirm {
            e.issue = issue.unwrap_or_default();
        }
        let why = problem
            .or_else(|| confirm.then(|| format!("{} acabou de ser lido do Jira; confira o card e salve de novo.", e.key)))
            .or_else(|| waiting.then(|| "Lendo os campos do card; salva assim que chegarem.".to_owned()));
        if let Some(why) = why {
            e.problem = Some(why);
            e.said = false;
            return;
        }
        let to = match edit::value(&e.field, e.value(), me.as_ref().map(|m| m.account_id.as_str()).unwrap_or_default()) {
            Ok(to) => to,
            Err(why) => {
                e.problem = Some(why);
                e.said = false;
                return;
            }
        };
        if edit::unchanged(&to, &e.then) {
            self.editing = None;
            return;
        }
        if e.field.input == Input::Users {
            let picked: Vec<&str> = e.pick.split(',').filter(|v| !v.is_empty()).collect();
            e.picked_name = picked.iter().filter_map(|v| e.named.iter().find(|(n, _)| n == v)).map(|(_, name)| name.as_str()).collect::<Vec<_>>().join(", ");
        }
        let text = shows(&e.field, &to, &e.text.text, &e.picked_name);
        let (key, issue, field, then) = (e.key.clone(), e.issue.clone(), e.field.clone(), e.then.clone());
        e.sending = Some((shown_value(&e.field.input, to.clone(), &text, &e.named), text.clone()));
        let (shown, what) = if field.id == ASSIGNEE {
            let user = to["accountId"].as_str().map(|id| User { account_id: id.to_owned(), name: text.clone() });
            let who = if text.is_empty() { "ninguém" } else { text.as_str() };
            (Field::Assignee(user), format!("{key} atribuído a {who}"))
        } else {
            let what = if text.is_empty() { format!("{key}: {} limpo", field.name) } else { format!("{key}: {} salvo", field.name) };
            (Field::Other { id: field.id.clone(), to: to.clone(), text }, what)
        };
        let went = match self.change_card_of(&key, shown) {
            Some(key) => {
                // A reading on its way may predate the change: it's read again once it lands.
                if let Some(x) = self.editables.get_mut(&key) {
                    x.asked = None;
                }
                self.engine.send(Cmd::SetField { key, issue, field: Box::new(field), then: Box::new(then), to: Box::new(to), what });
                true
            }
            None => false,
        };
        if let Some(e) = self.editing.as_mut() {
            e.sent = went;
            e.problem = None;
            e.refused &= !went;
        }
    }

    /// A change of card `key` landed: its fields are read again, any reading on its way being
    /// from before.
    pub(super) fn editables_stale(&mut self, key: &str) {
        if let Some(x) = self.editables.get_mut(key) {
            x.stale = true;
            x.asked = None;
        }
    }

    /// Jira answered a change of card `key`: the editor that sent it closes, or comes back with
    /// why Jira refused (whether it shows the refusal, so no toast needs to).
    pub(super) fn edit_answered(&mut self, key: &str, result: &Result<(), String>) -> bool {
        let Some(issue) = self.editing.as_ref().filter(|e| e.sent && e.key == key).map(|e| e.issue.clone()) else { return false };
        // Where the issue shows now: the open card, if it moved there meanwhile.
        let now = self.selected.clone().filter(|k| !issue.is_empty() && self.card(k).is_some_and(|c| c.id == issue)).unwrap_or_else(|| key.to_owned());
        let Some(e) = self.editing.as_mut() else { return false };
        match result {
            Ok(()) => {
                let (id, sent) = (e.field.id.clone(), e.sending.take());
                self.editing = None;
                // What Jira took shows in the fields until they're read again.
                if let Some(x) = self.editables.get_mut(key)
                    && let (Some((to, _)), Some(Ok(list))) = (sent, x.list.as_mut())
                    && let Some(f) = list.iter_mut().find(|f| f.field.id == id)
                {
                    f.value = to;
                }
                self.editables_stale(key);
                false
            }
            Err(why) => {
                e.sent = false;
                e.sending = None;
                e.problem = Some(why.clone());
                e.said = false;
                e.text.focused = true;
                // What it changes from is read again, to show and to change from; its editor
                // moves to the field's row, which stays while it's open (a chip may go).
                e.rebase = true;
                e.refused = true;
                e.key = now.clone();
                if ![TITLE, DESCRIPTION, ASSIGNEE].contains(&e.field.id.as_str()) {
                    e.place = Place::Fields;
                }
                self.editables_stale(key);
                self.editables_stale(&now);
                // Not in sight (another issue open under the key, say): a toast says it.
                let seen = self.selected.as_deref() == Some(now.as_str()) && self.editing.as_ref().is_some_and(|e| self.edits(e, &now));
                if !seen {
                    return false;
                }
                // On the board, the card's panel shows it again.
                if self.on_board() {
                    self.board_detail = true;
                }
                true
            }
        }
    }

    /// Reads the fields of the open card once it has stayed open a moment (again when a change
    /// landed since), and looks for the people a person field's name asks for once it rests.
    pub fn edit_tick(&mut self, tx: &mut Tx) {
        let now = self.now;
        self.ask_people(now, tx);
        let Some(key) = self.selected.clone() else {
            self.edit_rest = None;
            return;
        };
        let Some((id, updated)) = self.card(&key).map(|c| (c.id.clone(), c.updated_ms)) else { return };
        let since = match &self.edit_rest {
            Some((k, since)) if *k == key => *since,
            _ => {
                self.edit_rest = Some((key.clone(), now));
                // A failed reading is tried again on coming back to the card.
                if self.editables.get(&key).is_some_and(|e| e.asked.is_none() && (e.missed || e.list.as_ref().is_some_and(Result::is_err))) {
                    self.editables.remove(&key);
                }
                now
            }
        };
        if now < since + REST {
            tx.wake_at(since + REST);
            return;
        }
        let due = match self.editables.get(&key) {
            None => true,
            Some(e) if e.asked.is_some() => false,
            Some(e) if e.stale || (!id.is_empty() && e.card != id) || e.updated != updated => true,
            Some(e) if e.missed && now < e.read + SPRINTS_AGAIN => {
                tx.wake_at(e.read + SPRINTS_AGAIN);
                false
            }
            Some(e) => e.missed,
        };
        if due {
            self.ask_editables(&key);
        }
    }

    fn ask_editables(&mut self, key: &str) {
        self.editables_seq += 1;
        let req = self.editables_seq;
        // Only the open card's (and the editor's) are kept: another is read again when it opens.
        let editing = self.editing.as_ref().map(|e| e.key.clone());
        self.editables.retain(|k, _| k == key || editing.as_deref() == Some(k.as_str()));
        let (id, updated) = self.card(key).map_or_else(Default::default, |c| (c.id.clone(), c.updated_ms));
        let e = self.editables.entry(key.to_owned()).or_insert_with(|| Editables { issue: id.clone(), card: id.clone(), updated, list: None, asked: None, stale: false, failed: false, missed: false, read: 0.0, points: None });
        // Another issue under the key now: what was read is of no use. Unknown, the issue read
        // stands.
        if !id.is_empty() {
            if !e.issue.is_empty() && e.issue != id {
                e.list = None;
            }
            e.issue = id.clone();
        }
        e.card = id.clone();
        e.updated = updated;
        e.asked = Some(req);
        e.stale = false;
        self.engine.send(Cmd::Editables { key: key.to_owned(), issue: id, req });
    }

    pub(super) fn on_editables(&mut self, key: &str, req: u64, result: Result<(String, Vec<Editable>), String>, points: Option<String>, missed: bool) {
        let now = self.now;
        let Some(e) = self.editables.get_mut(key).filter(|e| e.asked == Some(req)) else { return };
        // A reading that failed says nothing of the sprints: still missed, tried again.
        if result.is_ok() {
            e.missed = missed;
        }
        e.read = now;
        e.asked = None;
        e.points = points.or(e.points.take());
        let failed = match result {
            Ok((issue, list)) => {
                e.issue = issue;
                e.list = Some(Ok(list));
                e.failed = false;
                None
            }
            // What was read stays shown: a change still checks Jira has it (`Client::set_field`).
            Err(why) => {
                if !e.list.as_ref().is_some_and(Result::is_ok) {
                    e.list = Some(Err(why.clone()));
                }
                e.failed = true;
                Some(why)
            }
        };
        self.editor_read(key, failed);
    }

    /// The fields of `key` read (or not, with why): its editor refused changes from what Jira
    /// holds now, said so; one saved before they were read goes.
    fn editor_read(&mut self, key: &str, failed: Option<String>) {
        if let Some(why) = failed {
            let ours = self.editing.as_ref().is_some_and(|ed| !ed.sent && self.edits(ed, key));
            if let Some(ed) = self.editing.as_mut().filter(|_| ours)
                && std::mem::take(&mut ed.waiting)
            {
                ed.problem = Some(format!("Não deu para ler os campos do card: {why}. Salve de novo para tentar."));
                ed.said = false;
            }
            return;
        }
        // Its issue's, under whatever key it shows now.
        let Some(ed) = self.editing.as_ref().filter(|ed| !ed.sent && !ed.issue.is_empty() && self.edits(ed, key)) else { return };
        let Some(read) = self.fresh_form(key, Some(&ed.issue)) else {
            // Of another version than the card shows: a save waiting asks again.
            if ed.waiting {
                self.save_edit();
            }
            return;
        };
        let x = read.iter().find(|x| x.field.id == ed.field.id).cloned();
        let Some(ed) = self.editing.as_mut() else { return };
        ed.key = key.to_owned();
        // Gone from what the person may change since Jira refused it: what was written stays to
        // copy, and can't go. What Jira has is shown once it can be changed here again.
        let gone = format!("{} não pode mais ser editado aqui em {key}; copie o que escreveu e edite no Jira.", ed.field.name);
        if ed.rebase && !x.as_ref().is_some_and(Editable::editable) {
            ed.waiting = false;
            ed.problem = Some(gone);
            ed.said = false;
            return;
        }
        if let Some(x) = x.as_ref().filter(|_| ed.rebase) {
            ed.rebase = false;
            let then = then_of(x);
            if ed.problem.as_deref() == Some(gone.as_str()) {
                ed.problem = None; // back within reach
            }
            if !edit::unchanged(&then, &ed.then) {
                // Seen first: a save asked meanwhile was over what Jira had before.
                ed.waiting = false;
                let now = x.text();
                let now = if now.is_empty() { "vazio".to_owned() } else { format!("“{now}”") };
                let why = ed.problem.as_deref().filter(|p| *p != gone).unwrap_or_default();
                ed.problem = Some(format!("{why} No Jira agora: {now}. Salve para trocar pelo seu.").trim().to_owned());
                ed.said = false;
            }
            // What the editor holds now reads as a change from it. The choice made keeps its
            // name, should the new options leave it out.
            ed.then = then;
            ed.initial = x.initial();
            match &ed.field.input {
                Input::Choice(options) | Input::Cascade(options) | Input::Sprint(options) => {
                    if let Some((_, name)) = options.iter().find(|(id, _)| *id == ed.pick) {
                        ed.picked_name = name.clone();
                    }
                }
                Input::Multi(options) => {
                    for (id, name) in options.iter().filter(|(id, _)| ed.pick.split(',').any(|v| v == id)) {
                        if !ed.named.iter().any(|(n, _)| n == id) {
                            ed.named.push((id.clone(), name.clone()));
                        }
                    }
                }
                _ => {}
            }
            ed.field = x.field.clone();
            for (value, name) in people(&x.value) {
                if !ed.named.iter().any(|(n, _)| *n == value) {
                    ed.named.push((value, name));
                }
            }
        }
        if std::mem::take(&mut ed.waiting) {
            self.save_edit();
        }
    }

    fn ask_people(&mut self, now: f64, tx: &mut Tx) {
        let Some(e) = self.editing.as_mut().filter(|e| !e.sent && e.searches()) else { return };
        let query = e.text.text.trim().to_owned();
        let assignable = e.field.id == ASSIGNEE;
        // Anyone, by name: only once there's one (an assignee's list starts with everyone). The
        // name cleared, the next one typed is looked for even if the same (a failure tried again).
        if query.is_empty() && !assignable {
            e.people_query = None;
            e.people_for = None;
            return;
        }
        if e.people_query.as_deref() == Some(query.as_str()) {
            return;
        }
        if now < e.people_due {
            tx.wake_at(e.people_due);
            return;
        }
        self.people_seq += 1;
        e.people_seq = self.people_seq;
        // Those found before stay until the answer, as the picker offers them (see `choices`).
        e.people_query = Some(query.clone());
        self.engine.send(Cmd::People { key: e.key.clone(), seq: e.people_seq, query, assignable });
    }

    pub(super) fn on_people(&mut self, seq: u64, result: Result<Vec<User>, String>) {
        let me = self.me.clone();
        let Some(e) = self.editing.as_mut().filter(|e| e.people_seq == seq) else { return };
        // The choice under the keys stays on the same one, else back to the first.
        let was = e.choices(me.as_ref()).into_iter().nth(e.at).map(|c| c.value);
        e.people = Some(result);
        e.people_for = e.people_query.clone();
        let choices = e.choices(me.as_ref());
        match was.as_ref().and_then(|v| choices.iter().position(|c| c.value == *v)) {
            Some(at) => e.at = at,
            // Gone: the first is under the keys now, and said.
            None => {
                e.at = 0;
                e.heard = was.and(choices.into_iter().next().map(|c| c.label));
            }
        }
    }

    /// The form of `key` as read for `issue` and the version of the card shown, when nothing
    /// changed since and no newer reading is on its way.
    fn fresh_form(&self, key: &str, issue: Option<&str>) -> Option<&Vec<Editable>> {
        let card = self.card(key).filter(|c| Some(c.id.as_str()) == issue)?;
        let x = self.editables.get(key).filter(|x| !x.stale && !x.failed && x.asked.is_none() && x.updated == card.updated_ms && Some(x.issue.as_str()) == issue)?;
        x.list.as_ref()?.as_ref().ok()
    }

    /// The issue the editor's change of card `key` went to, while Jira answers it.
    pub(super) fn edit_issue(&self, key: &str) -> Option<String> {
        self.editing.as_ref().filter(|e| e.sent && e.key == key && !e.issue.is_empty()).map(|e| e.issue.clone())
    }
}

/// What field `f` set to `to` shows: the typed text, the name chosen, the names of the
/// choices.
fn shows(f: &Meta, to: &Value, typed: &str, picked: &str) -> String {
    match &f.input {
        Input::Choice(options) | Input::Multi(options) => {
            let ids: Vec<&str> = match to {
                Value::Array(items) => items.iter().filter_map(|x| x["id"].as_str()).collect(),
                x => x["id"].as_str().into_iter().collect(),
            };
            ids.iter().filter_map(|id| options.iter().find(|(o, _)| o == id)).map(|(_, n)| n.as_str()).collect::<Vec<_>>().join(", ")
        }
        Input::User | Input::Cascade(_) | Input::Sprint(_) if to.is_null() => String::new(),
        Input::User | Input::Users | Input::Cascade(_) | Input::Sprint(_) => picked.to_owned(),
        Input::Labels => to.as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(", "),
        Input::Number => edit::shown(to),
        Input::Parent => to["key"].as_str().unwrap_or_default().to_owned(),
        _ if to.is_null() => String::new(),
        // Markdown as sent: leading spaces may make a code block.
        Input::LongText => typed.trim_start_matches(['\n', '\r']).trim_end().to_owned(),
        _ => typed.trim().to_owned(),
    }
}

/// `to` (sent) as a reading would have it, as far as showing it goes: `text` names a person,
/// `named` people by value.
fn shown_value(input: &Input, to: Value, text: &str, named: &[(String, String)]) -> Value {
    match input {
        Input::User if !to.is_null() => json!({ "accountId": to["accountId"], "displayName": text }),
        Input::Users => {
            let name = |id: &str| named.iter().find(|(v, _)| v.strip_prefix(ACCOUNT) == Some(id)).map_or(id, |(_, n)| n.as_str()).to_owned();
            let people = to.as_array().into_iter().flatten().filter_map(|u| u["accountId"].as_str());
            json!(people.map(|id| json!({ "accountId": id, "displayName": name(id) })).collect::<Vec<_>>())
        }
        Input::Parent if !to.is_null() => json!({ "key": to["key"] }),
        Input::Sprint(_) if !to.is_null() => json!([{ "id": to, "name": text }]),
        _ => to,
    }
}

/// What the editor of `x` changes from, as Jira must still have it (long text: its Markdown).
fn then_of(x: &Editable) -> Value {
    if x.field.input == Input::LongText { json!(x.initial()) } else { x.value.clone() }
}

/// The people (value, name) a field of many holds.
fn people(v: &Value) -> Vec<(String, String)> {
    let all = v.as_array().into_iter().flatten();
    all.filter_map(|u| Some((format!("{ACCOUNT}{}", u["accountId"].as_str()?), u["displayName"].as_str().unwrap_or_default().to_owned()))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(input: Input, required: bool) -> Meta {
        Meta { id: "f".into(), name: "Campo".into(), input, required, default: false }
    }

    fn me() -> User {
        User { account_id: "me-1".into(), name: "Rafa".into() }
    }

    #[test]
    fn a_person_picker_offers_me_nobody_the_one_it_holds_and_who_jira_found() {
        let then = json!({ "accountId": "a-2", "displayName": "Bia" });
        let mut e = Editing::new("PAG-1".into(), Place::Head, "1".into(), field(Input::User, false), then, format!("{ACCOUNT}a-2"));
        let labels = |e: &Editing| e.choices(Some(&me())).into_iter().map(|c| (c.label, c.chosen)).collect::<Vec<_>>();
        assert_eq!(labels(&e), [("Eu (Rafa)".to_owned(), false), ("Ninguém".to_owned(), false), ("Bia".to_owned(), true)]);
        e.text.text = "car".into();
        e.people = Some(Ok(vec![User { account_id: "a-3".into(), name: "Carla".into() }, me()]));
        assert_eq!(labels(&e), [("Carla".to_owned(), false)], "me once, and only what the name finds");
        e.text.text = "ningu".into();
        e.people = None;
        assert_eq!(labels(&e), [("Ninguém".to_owned(), false)], "without accents too");
    }

    #[test]
    fn choices_marked_and_no_longer_offered_stay_to_take_out() {
        let options = vec![("1".into(), "App".into())];
        let mut e = Editing::new("PAG-1".into(), Place::Fields, "1".into(), field(Input::Multi(options), false), json!([]), "1,2".into());
        e.named.push(("2".into(), "Backend".into()));
        let labels: Vec<(String, bool)> = e.choices(None).into_iter().map(|c| (c.label, c.chosen)).collect();
        assert_eq!(labels, [("App".to_owned(), true), ("Backend (indisponível)".to_owned(), true)]);
    }

    #[test]
    fn a_choice_no_longer_offered_stays_shown_by_name() {
        let options = vec![("8".into(), "Sprint 8".into())];
        let mut e = Editing::new("PAG-1".into(), Place::Fields, "1".into(), field(Input::Sprint(options), false), json!([]), "7".into());
        e.picked_name = "Sprint 7".into();
        let labels: Vec<(String, bool)> = e.choices(None).into_iter().map(|c| (c.label, c.chosen)).collect();
        assert_eq!(labels, [("Nenhum".to_owned(), false), ("Sprint 8".to_owned(), false), ("Sprint 7 (indisponível)".to_owned(), true)]);
    }

    #[test]
    fn a_choice_offers_none_only_when_the_field_may_be_empty_and_marks_whats_picked() {
        let options = vec![("1".into(), "Alta".into()), ("2".into(), "Baixa".into())];
        let e = Editing::new("PAG-1".into(), Place::Fields, "1".into(), field(Input::Choice(options.clone()), false), json!({ "id": "2" }), "2".into());
        assert_eq!(e.choices(None).iter().map(|c| (c.label.as_str(), c.chosen)).collect::<Vec<_>>(), [("Nenhum", false), ("Alta", false), ("Baixa", true)]);
        let e = Editing::new("PAG-1".into(), Place::Fields, "1".into(), field(Input::Multi(options), true), json!([]), "1,2".into());
        assert_eq!(e.choices(None).iter().map(|c| c.chosen).collect::<Vec<_>>(), [true, true]);
    }

    #[test]
    fn what_shows_while_it_saves_names_the_choices() {
        let options = vec![("1".into(), "Backend".into()), ("2".into(), "App".into())];
        assert_eq!(shows(&field(Input::Multi(options), false), &json!([{ "id": "2" }, { "id": "1" }]), "", ""), "App, Backend");
        assert_eq!(shows(&field(Input::Labels, false), &json!(["a", "b"]), "a  b", ""), "a, b");
        assert_eq!(shows(&field(Input::Number, false), &json!(2.0), "2,0", ""), "2");
        assert_eq!(shows(&field(Input::User, false), &Value::Null, "", "Bia"), "");
        assert_eq!(shows(&field(Input::Text, false), &json!("Novo"), " Novo ", ""), "Novo");
    }
}
