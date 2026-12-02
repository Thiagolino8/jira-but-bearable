//! The fields Jira asks for before a card takes a transition (see `Ev::Fields`): a form to fill
//! them, and the transition taken again with them. One form shows at a time; refusals of other
//! cards (a bulk move) wait their turn.

use std::borrow::Cow;
use std::collections::BTreeMap;

use jbb_core::board::Board;
use jbb_core::capture::{self, Field, Input};
use jbb_core::model::{Card, Status, Transition};
use rune::TextEdit;

use super::App;
use crate::engine::{Fill, Needed, Resume, Was};

/// Where a walk ("Avançar até") was taking the card when Jira refused its step for want of
/// fields: with them, it goes on there (see [`Resume`]).
#[derive(Clone)]
pub struct Walking {
    pub board: Board,
    pub column: String,
    /// The statuses it stood in so far, by id.
    pub visited: Vec<String>,
}

pub struct FieldsForm {
    pub key: String,
    /// The card's issue and status when Jira refused: taking it again starts only from there.
    pub was: Was,
    pub transition: Transition,
    pub fields: Vec<Needed>,
    pub texts: BTreeMap<String, TextEdit>,
    /// Chosen options and users, by field id (see `capture::values_of`).
    pub picks: BTreeMap<String, String>,
    /// The select open: a field's id.
    pub menu: Option<String>,
    /// The card as dropped on the board, to become mine once moved (see `take_after`).
    pub take: Option<Card>,
    /// Refused at a walk's step: the walk, which goes on from this form's move.
    pub walk: Option<Walking>,
    /// Fields Jira already set on the card in a sending whose move it refused, by name.
    pub saved: Vec<String>,
    /// Sent with the transition: hidden while Jira answers, back if it asks again.
    pub sent: bool,
    /// The refusal that opened the form is still on its way (its `Changed`): it shows here.
    pub refusal_due: bool,
    /// Why Jira refused, or what's missing or wrong in the form.
    pub problem: Option<String>,
    /// The problem went to the screen reader.
    pub said: bool,
}

impl FieldsForm {
    /// The form can still move this issue from the status Jira refused.
    pub(super) fn previews(&self, card: &Card) -> bool {
        self.key == card.key && !self.was.status.is_empty()
            && (card.id.is_empty() || self.was.issue == card.id)
            && (self.was.status == card.status.id || (self.walk.is_some() && (self.sent || self.refusal_due)))
            && self.blocker().is_none() && self.shown().next().is_some()
    }

    pub fn fields(&self) -> impl Iterator<Item = &Field> {
        self.fields.iter().map(|n| &n.field)
    }

    /// The fields this form can fill (one only Jira's form fills shows when demanded: a blocker).
    pub fn shown(&self) -> impl Iterator<Item = &Field> {
        self.fields().filter(|f| f.input != Input::Unsupported || f.needed())
    }

    /// The first field Jira demands that only its own form fills.
    pub fn blocker(&self) -> Option<&Field> {
        self.fields().find(|f| f.needed() && f.input == Input::Unsupported)
    }

    /// Asked again for the same move: the fields named before stay (Jira names only what it
    /// checked this time), and what was filled; those Jira set on the card (`saved`, by id) go,
    /// unless named again, so a later sending never writes them over someone's change.
    fn again(&mut self, was: Was, fields: Vec<Needed>, saved: &[String], visited: Vec<String>) {
        let (gone, kept): (Vec<Needed>, Vec<Needed>) = self.fields.drain(..).filter(|old| !fields.iter().any(|n| n.field.id == old.field.id)).partition(|old| saved.contains(&old.field.id));
        self.saved.extend(gone.into_iter().map(|n| n.field.name));
        self.fields = kept.into_iter().chain(fields).collect();
        self.was = was;
        if let Some(w) = &mut self.walk {
            w.visited = visited;
        }
        self.sent = false;
        self.refusal_due = true;
        self.menu = None;
        self.typing_ready();
    }

    /// An editor for each field that takes text; typing goes to the first at once.
    fn typing_ready(&mut self) {
        for n in &self.fields {
            if matches!(n.field.input, Input::Text | Input::LongText | Input::Parent | Input::Date | Input::DateTime | Input::Number | Input::Labels) {
                self.texts.entry(n.field.id.clone()).or_insert_with(|| TextEdit::new(""));
            }
        }
        if !self.texts.values().any(|t| t.focused)
            && let Some(t) = self.fields.first().and_then(|n| self.texts.get_mut(&n.field.id))
        {
            t.focused = true;
        }
    }
}

impl App {
    /// A direct move keeps its destination on screen while its form is open or waiting.
    /// Commands and reconciliation still use the card as Jira last reported it.
    pub fn display_status<'a>(&'a self, card: &'a Card) -> &'a Status {
        self.fields_form.iter().chain(&self.fields_waiting).find(|f| f.walk.is_none() && f.previews(card)).map_or(&card.status, |f| &f.transition.to)
    }

    pub fn display_card<'a>(&self, card: &'a Card) -> Cow<'a, Card> {
        let status = self.display_status(card);
        if status == &card.status {
            Cow::Borrowed(card)
        } else {
            Cow::Owned(Card { status: status.clone(), ..card.clone() })
        }
    }

    pub fn fields_open(&self) -> bool {
        self.fields_form.as_ref().is_some_and(|f| !f.sent)
    }

    /// Closes the form shown; the next card waiting, if any, shows.
    pub fn close_fields(&mut self) {
        self.fields_form = self.fields_waiting.pop_front();
        self.fields_shown();
    }

    /// A form shows (again): over any menu opened meanwhile, which closes, and one still waiting
    /// to reopen doesn't.
    fn fields_shown(&mut self) {
        self.filter_choices[crate::filters::Dim::Status as usize].take();
        self.rebuild_filtered_rows();
        if self.fields_open() {
            self.menu = None;
            self.reopen_menu = false;
        }
    }

    /// Jira refused `transition` of card `key` for want of `fields`: their form, or the same
    /// move's again with what was filled; behind the one showing when that's another card's.
    /// `saved`: fields Jira set on the card before refusing, by id; `visited`: a walk's statuses.
    pub(crate) fn on_fields(&mut self, key: String, was: Was, transition: Transition, fields: Vec<Needed>, saved: &[String], visited: Vec<String>) {
        // A move dropped on the board: the card becomes mine once it goes after all.
        let take = self.take_after.get(&key).cloned();
        // A step of a walk: it goes on from there.
        let walk = self.walk_to.get(&key).filter(|_| self.advancing.contains(&key)).map(|(board, column)| Walking { board: board.clone(), column: column.clone(), visited: visited.clone() });
        // The answer to the form's own sending: the same move of the same issue (a key may name
        // another one by now) from the same status. Any other refusal is a move of its own.
        let same = |f: &FieldsForm| f.sent && f.key == key && f.transition.id == transition.id && f.was.issue == was.issue && f.was.status == was.status;
        if let Some(f) = self.fields_form.as_mut().filter(|f| same(f)) {
            f.again(was, fields, saved, visited);
            self.fields_shown();
            return;
        }
        let mut form = FieldsForm {
            key,
            was,
            transition,
            fields,
            texts: BTreeMap::new(),
            picks: BTreeMap::new(),
            menu: None,
            take,
            walk,
            saved: Vec::new(),
            sent: false,
            refusal_due: true,
            problem: None,
            said: true,
        };
        form.typing_ready();
        // Another move of the same card replaces its form: only the latest can still go.
        self.fields_waiting.retain(|f| f.key != form.key);
        match &self.fields_form {
            Some(shown) if shown.key != form.key => self.fields_waiting.push_back(form),
            _ => self.fields_form = Some(form),
        }
        self.fields_shown();
    }

    /// Card `key`'s change landed or didn't: the refusal that opened its form shows in it (whether
    /// it took `error`); a form sent is done with once Jira answers without asking again, and one
    /// not sent once another change of the card moved it from where the form starts. `moved`: the
    /// status shown now is Jira's (a change it took, or the status a walk read), not one put back.
    pub(super) fn fields_answered(&mut self, key: &str, error: Option<&str>, moved: bool) -> bool {
        let status = self.card(key).map(|c| c.status.id.clone());
        let in_shown = self.fields_form.as_ref().is_some_and(|f| f.key == key);
        let f = if in_shown { self.fields_form.as_mut() } else { self.fields_waiting.iter_mut().find(|f| f.key == key) };
        let Some(f) = f else { return false };
        if std::mem::take(&mut f.refusal_due) {
            if let Some(e) = error {
                f.problem = Some(e.to_owned());
                f.said = false;
                return true;
            }
        } else if f.sent {
            self.close_fields();
        } else if moved && !f.was.status.is_empty() && status.is_some_and(|s| s != f.was.status) {
            // Moved meanwhile (a change of its assignee leaves it): the form could only be refused.
            if in_shown {
                self.close_fields();
            } else {
                self.fields_waiting.retain(|f| f.key != key);
            }
        }
        false
    }

    /// Takes the transition again with the form's values; a walk's goes on to where it was going.
    pub fn submit_fields(&mut self) {
        let Some(f) = self.fields_form.as_ref().filter(|f| !f.sent) else { return };
        let ready = self.filled(f).map(|fill| (f.key.clone(), f.transition.clone(), f.was.clone(), f.take.clone(), f.walk.clone(), fill));
        // Refused here (another change of the card still settling): a toast says so.
        let sent = ready.map(|(key, transition, was, take, walk, fill)| {
            let sent = match walk {
                // From where Jira refused, the issue it refused (not the card shown, maybe read
                // from the cache without its id), the walk's statuses so far.
                Some(Walking { board, column, visited }) => self.walk(&key, board, column, (was.status, was.issue), Some(Resume { transition, fill, visited })),
                None => self.transition_with(&key, &transition, Some(was), Some(fill)),
            };
            if let Some(card) = take.filter(|_| sent) {
                self.take_after.insert(key, card);
            }
            sent
        });
        let Some(f) = self.fields_form.as_mut() else { return };
        match sent {
            Ok(true) => {
                f.sent = true;
                f.menu = None;
            }
            Ok(false) => {}
            Err(e) => {
                f.problem = Some(e);
                f.said = false;
            }
        }
    }

    /// The values form `f` sends, or what's wrong in it.
    fn filled(&self, f: &FieldsForm) -> Result<Fill, String> {
        if let Some(b) = f.blocker() {
            return Err(format!("{} só pode ser preenchido no Jira.", b.name));
        }
        if f.shown().next().is_none() {
            return Err(format!("Nada aqui para preencher; mova {} pelo Jira.", f.key));
        }
        // Only the issue Jira refused, from where it was then (the engine checks the status).
        match self.card(&f.key) {
            None => return Err(format!("{} não está mais na tela; abra o card e tente de novo.", f.key)),
            Some(c) if f.was.status.is_empty() || (!c.id.is_empty() && c.id != f.was.issue) => {
                return Err(format!("{} agora é outro card no Jira; mova pelo Jira.", f.key));
            }
            Some(_) => {}
        }
        let me = self.me.as_ref().map(|m| m.account_id.clone()).unwrap_or_default();
        let values: BTreeMap<String, String> = f.texts.iter().map(|(id, t)| (id.clone(), t.text.clone())).chain(f.picks.clone()).collect();
        let part = |screen: bool| f.fields.iter().filter(|n| n.screen == screen).map(|n| on_move(&n.field)).collect::<Vec<_>>();
        Ok(Fill { screen: capture::values_of(&part(true), &values, &me)?, edit: capture::values_of(&part(false), &values, &me)? })
    }
}

/// Field `f` as a move takes it: an optional user left empty stays as the card has it (its
/// "default" here, see `capture::values_of`; "Ninguém" clears it), unlike a new card's.
pub fn on_move(f: &Field) -> Field {
    Field { default: f.default || (f.input == Input::User && !f.required), ..f.clone() }
}
