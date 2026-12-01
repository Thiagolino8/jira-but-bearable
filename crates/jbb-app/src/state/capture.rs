//! Quick capture (Ctrl N): a draft that outlives closing the form, the form's fields as Jira gives
//! them, and a sending never repeated by itself (see `capture::Sent`).

use std::collections::BTreeMap;
use std::hash::BuildHasher;

use jbb_core::capture::{self, Field, Input, Kind, Sent};
use jbb_core::model::{Card, looks_like_key};
use jbb_core::{jira, time};
use rune::{TextEdit, Tx};

use super::App;
use crate::engine::Cmd;

/// How long, in seconds, a typed project or parent rests before Jira is asked about it.
const REST: f64 = 0.4;

/// A form field's answer from Jira: asked (`None`) or answered.
type Asked<K, T> = Option<(K, Option<Result<T, String>>)>;

pub struct Capture {
    pub open: bool,
    /// The draft's id, kept in the card it creates (see `capture::PROPERTY`).
    pub id: String,
    pub project: TextEdit,
    /// When Jira may be asked about the edited project or parent.
    pub lookup_due: f64,
    /// The project whose id and types were asked for.
    pub kinds: Asked<String, (String, Vec<Kind>)>,
    /// The chosen type's id.
    pub kind: String,
    /// The project and type whose fields were asked for.
    pub fields: Asked<(String, String), Vec<Field>>,
    pub texts: BTreeMap<String, TextEdit>,
    /// Chosen options and users, by field id (see `capture::body`).
    pub picks: BTreeMap<String, String>,
    /// The parent key looked up, and the card.
    pub parent: Asked<String, Box<Card>>,
    /// The select open: `"kind"` or a field's id.
    pub menu: Option<String>,
    pub sending: bool,
    /// The project and the time of the last sending.
    pub sent: Option<(String, i64)>,
    /// The project and the earliest sending that may have created the card, with no card found
    /// since: whatever fails after, sending again needs asking, and the search starts there.
    pub unsure: Option<(String, i64)>,
    /// Why the last sending (or the draft) didn't go.
    pub problem: Option<String>,
    /// The problem went to the screen reader: each new one is said once, the same one again too.
    pub said: bool,
    /// "Descartar rascunho" pressed: asking to confirm.
    pub discarding: bool,
}

impl Capture {
    fn new(project: &str) -> Self {
        let id = format!("{:x}-{:x}", time::now_ms(), std::collections::hash_map::RandomState::new().hash_one(std::process::id()));
        let mut summary = TextEdit::new("");
        summary.focused = !project.is_empty();
        let mut project = TextEdit::new(project);
        project.focused = !summary.focused;
        Self {
            open: true,
            id,
            project,
            lookup_due: f64::NEG_INFINITY,
            kinds: None,
            kind: String::new(),
            fields: None,
            texts: BTreeMap::from([("summary".to_owned(), summary)]),
            picks: BTreeMap::new(),
            parent: None,
            menu: None,
            sending: false,
            sent: None,
            unsure: None,
            problem: None,
            said: true,
            discarding: false,
        }
    }

    /// The project as typed, the way Jira keys it.
    pub fn project_key(&self) -> String {
        self.project.text.trim().to_uppercase()
    }

    /// The project's id and types, when they're the typed project's.
    pub fn kinds(&self) -> Option<&Result<(String, Vec<Kind>), String>> {
        self.kinds.as_ref().filter(|(p, _)| *p == self.project_key()).and_then(|(_, k)| k.as_ref())
    }

    /// The fields of the chosen type, when they're its.
    pub fn fields(&self) -> Option<&Result<Vec<Field>, String>> {
        self.fields.as_ref().filter(|(at, _)| at.0 == self.project_key() && at.1 == self.kind).and_then(|(_, f)| f.as_ref())
    }

    /// The parent key as typed, when the type has a parent field.
    pub fn parent_key(&self) -> Option<String> {
        let typed = self.fields().and_then(|f| f.as_ref().ok())?.iter().find(|f| f.input == Input::Parent)?;
        Some(self.texts.get(&typed.id)?.text.trim().to_uppercase()).filter(|k| looks_like_key(k))
    }

    /// The parent's card, when it's the typed one's.
    pub fn parent(&self) -> Option<&Result<Box<Card>, String>> {
        let key = self.parent_key()?;
        self.parent.as_ref().filter(|(k, _)| *k == key).and_then(|(_, c)| c.as_ref())
    }

    /// Whether a sending may have created the card: sending again needs asking.
    pub fn unsure(&self) -> bool {
        self.unsure.is_some()
    }

    /// Back in a new session: a sending the old one never answered may have created the card.
    /// Questions to Jira it never answered, gone with it, are asked again (`capture_tick`).
    pub fn resumed(mut self) -> Self {
        if self.kinds.as_ref().is_some_and(|(_, k)| k.is_none()) {
            self.kinds = None;
        }
        if self.fields.as_ref().is_some_and(|(_, f)| f.is_none()) {
            self.fields = None;
        }
        if self.parent.as_ref().is_some_and(|(_, p)| p.is_none()) {
            self.parent = None;
        }
        if std::mem::take(&mut self.sending) {
            self.unsure = self.unsure.take().or_else(|| self.sent.clone());
            self.problem = Some("Não deu para confirmar se o card foi criado.".into());
            self.said = false;
        }
        self
    }
}

impl App {
    pub fn capture_open(&self) -> bool {
        self.capture.as_ref().is_some_and(|c| c.open)
    }

    /// Opens the form on the draft there is, or a new one in the last project used.
    pub fn open_capture(&mut self) {
        if let Some(c) = self.capture.as_mut() {
            c.open = true;
            // What failed is asked again.
            if c.kinds.as_ref().is_some_and(|(_, k)| k.as_ref().is_some_and(Result::is_err)) {
                c.kinds = None;
            }
            if c.fields.as_ref().is_some_and(|(_, f)| f.as_ref().is_some_and(Result::is_err)) {
                c.fields = None;
            }
            if c.parent.as_ref().is_some_and(|(_, p)| p.as_ref().is_some_and(Result::is_err)) {
                c.parent = None;
            }
            return;
        }
        let selected = self.selected.as_deref().and_then(|k| self.card(k)).map(|c| c.project_key.clone());
        let project = self.capture_project.clone().or(selected).unwrap_or_default();
        self.capture = Some(Capture::new(&project));
    }

    /// Drops the draft (confirmed): a sending on its way still says how it ended, in a toast.
    pub fn discard_capture(&mut self) {
        if self.capture.as_ref().is_some_and(|c| !c.sending) {
            self.capture = None;
        }
    }

    pub fn close_capture(&mut self) {
        if let Some(c) = self.capture.as_mut() {
            c.open = false;
            c.menu = None;
            c.discarding = false;
        }
    }

    /// A field the project or a parent depends on changed: Jira is asked once it rests.
    pub fn capture_edited(&mut self, tx: &mut Tx) {
        if let Some(c) = self.capture.as_mut() {
            c.lookup_due = tx.clock() + REST;
            tx.wake_at(c.lookup_due);
        }
    }

    pub fn choose_kind(&mut self, name: &str) {
        let Some(c) = self.capture.as_mut() else { return };
        c.menu = None;
        if let Some(k) = c.kinds().and_then(|k| k.as_ref().ok()).and_then(|(_, kinds)| kinds.iter().find(|k| k.name == name)) {
            c.kind = k.id.clone();
        }
    }

    /// Asks Jira for what the form needs and doesn't have: the project's types once it rests, the
    /// chosen type's fields, the parent typed.
    pub fn capture_tick(&mut self, tx: &mut Tx) {
        let Some(c) = self.capture.as_mut().filter(|c| c.open) else { return };
        let rested = self.now >= c.lookup_due;
        if !rested {
            tx.wake_at(c.lookup_due);
        }
        let project = c.project_key();
        if rested && jira::project_key(&project).is_ok() && c.kinds.as_ref().is_none_or(|(p, _)| *p != project) {
            c.kinds = Some((project.clone(), None));
            self.engine.send(Cmd::CaptureKinds { project: project.clone() });
        }
        if !c.kind.is_empty() && c.kinds().is_some_and(Result::is_ok) && c.fields.as_ref().is_none_or(|(at, _)| at.0 != project || at.1 != c.kind) {
            c.fields = Some(((project.clone(), c.kind.clone()), None));
            self.engine.send(Cmd::CaptureFields { project, kind: c.kind.clone() });
        }
        if let Some(key) = c.parent_key().filter(|k| rested && c.parent.as_ref().is_none_or(|(p, _)| p != k)) {
            c.parent = Some((key.clone(), None));
            self.engine.send(Cmd::CaptureParent { key });
        }
    }

    /// Sends the draft. `again`: the person asked to, knowing the last sending may have created
    /// it; otherwise an unsure sending is never repeated.
    pub fn submit_capture(&mut self, again: bool) {
        let me = self.me.as_ref().map(|m| m.account_id.clone()).unwrap_or_default();
        let Some(c) = self.capture.as_mut() else { return };
        // Asked whether to drop it: nothing goes before the answer.
        if c.sending || c.discarding || (c.unsure() && !again) {
            return;
        }
        // Each sending of an unsure draft goes to the project of the first: the one "Conferir
        // de novo" looks in, so a card created by any of them is found. The form keeps the
        // project from changing meanwhile; this holds it whatever the way in.
        if let Some((project, _)) = c.unsure.as_ref().filter(|(p, _)| *p != c.project_key()) {
            c.problem = Some(format!("O envio incerto foi para {project}: descarte o rascunho para criar em outro projeto."));
            c.said = false;
            return;
        }
        let ready = match (c.kinds(), c.fields()) {
            (Some(Ok((project_id, _))), Some(Ok(fields))) => Some((project_id.clone(), fields.clone())),
            _ => None,
        };
        let Some((project_id, fields)) = ready else {
            c.problem = Some("Espere o Jira mandar o projeto, o tipo e os campos.".into());
            c.said = false;
            return;
        };
        let values: BTreeMap<String, String> = c.texts.iter().map(|(id, t)| (id.clone(), t.text.clone())).chain(c.picks.clone()).collect();
        match capture::body(&project_id, &c.kind, &fields, &values, &me, &c.id) {
            Ok(body) => {
                let project = c.project_key();
                c.sending = true;
                c.problem = None;
                c.sent = Some((project.clone(), (self.clock)()));
                self.engine.send(Cmd::Capture { draft: c.id.clone(), project, body });
            }
            Err(e) => {
                c.problem = Some(e);
                c.said = false;
            }
        }
    }

    /// Looks again for the card of an unsure sending.
    pub fn confirm_capture(&mut self) {
        let Some(c) = self.capture.as_mut().filter(|c| !c.sending) else { return };
        let Some((project, sent_ms)) = c.unsure.clone() else { return };
        c.sending = true;
        self.engine.send(Cmd::Confirm { draft: c.id.clone(), project, sent_ms });
    }

    pub(super) fn on_capture_kinds(&mut self, project: String, kinds: Result<(String, Vec<Kind>), String>) {
        let Some(c) = self.capture.as_mut().filter(|c| c.kinds.as_ref().is_some_and(|(p, _)| *p == project)) else { return };
        if let Ok((_, list)) = &kinds
            && !list.iter().any(|k| k.id == c.kind)
        {
            c.kind = list.iter().find(|k| !k.subtask).or(list.first()).map(|k| k.id.clone()).unwrap_or_default();
        }
        c.kinds = Some((project, Some(kinds)));
    }

    pub(super) fn on_capture_fields(&mut self, project: String, kind: String, fields: Result<Vec<Field>, String>) {
        let at = (project, kind);
        let Some(c) = self.capture.as_mut().filter(|c| c.fields.as_ref().is_some_and(|(a, _)| *a == at)) else { return };
        for f in fields.iter().flatten() {
            match f.input {
                Input::Text | Input::LongText | Input::Parent | Input::Date | Input::DateTime | Input::Number | Input::Labels => {
                    c.texts.entry(f.id.clone()).or_insert_with(|| TextEdit::new(""));
                }
                _ => {}
            }
        }
        c.fields = Some((at, Some(fields)));
    }

    pub(super) fn on_capture_parent(&mut self, key: String, card: Result<Box<Card>, String>) {
        if let Some(c) = self.capture.as_mut().filter(|c| c.parent.as_ref().is_some_and(|(k, _)| *k == key)) {
            c.parent = Some((key, Some(card)));
        }
    }

    pub(super) fn on_captured(&mut self, draft: String, project: String, sent: Sent, tx: &mut Tx) {
        let mine = self.capture.as_mut().filter(|c| c.id == draft);
        match sent {
            Sent::Created(key) => {
                if mine.is_some() {
                    self.capture = None;
                }
                self.capture_project = Some(project);
                self.toast(format!("{key} criado"), false);
                self.open_key(&key, tx);
            }
            Sent::Refused(e) | Sent::Unsure(e) if mine.is_none() => self.toast(e, true),
            // An earlier sending still unsure stays so.
            Sent::Refused(e) => {
                if let Some(c) = mine {
                    c.sending = false;
                    c.problem = Some(e);
                    c.said = false;
                }
            }
            Sent::Unsure(e) => {
                if let Some(c) = mine {
                    c.sending = false;
                    c.unsure = c.unsure.take().or_else(|| c.sent.clone());
                    c.problem = Some(e);
                    c.said = false;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resumed_draft_asks_again_what_its_old_session_never_answered() {
        let mut c = Capture::new("PAG");
        c.kinds = Some(("PAG".into(), None));
        c.fields = Some((("PAG".into(), "1".into()), Some(Ok(Vec::new()))));
        c.parent = Some(("PAG-1".into(), None));
        let c = c.resumed();
        assert!(c.kinds.is_none() && c.parent.is_none(), "unanswered: asked again");
        assert!(c.fields.is_some(), "an answer stays");
        assert!(!c.unsure() && c.problem.is_none(), "nothing was on its way");
    }
}
