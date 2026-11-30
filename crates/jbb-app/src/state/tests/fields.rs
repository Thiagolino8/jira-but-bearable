//! A move Jira refuses for want of fields: the form that asks for them, and the move again.

use jbb_core::capture::{Field, Input};
use serde_json::json;

use super::*;
use crate::engine::{Cmd, Fill, Needed, Was};

const REFUSED: &str = "O Jira respondeu 400. customfield_10016: Story Points é obrigatório.";

fn done() -> Transition {
    Transition { id: "31".into(), name: "Concluir".into(), to: Status { id: "3".into(), name: "Concluído".into(), category: Category::Done } }
}

/// Story points on the transition's screen, a resolution set on the card.
fn needed() -> Vec<Needed> {
    vec![
        Needed { field: Field { id: "customfield_10016".into(), name: "Story Points".into(), input: Input::Number, required: true, default: false }, screen: true },
        Needed { field: Field { id: "resolution".into(), name: "Resolução".into(), input: Input::Choice(vec![("1".into(), "Feito".into())]), required: true, default: false }, screen: false },
    ]
}

fn was(card: &Card) -> Was {
    Was { issue: card.id.clone(), status: card.status.id.clone() }
}

/// [`TOP`] moved to "Concluído" and refused for want of [`needed`]. The card as it was.
fn refused(rt: &mut Runtime<App>) -> Card {
    let card = shown(rt, TOP);
    assert!(rt.state.transition_of(TOP, &done(), Some(&card)));
    deliver(rt, Ev::Fields { key: TOP.into(), was: was(&card), transition: done(), fields: needed(), saved: Vec::new() });
    deliver(rt, changed(TOP, Err(REFUSED)));
    card
}

#[test]
fn a_move_refused_for_want_of_fields_asks_for_them_and_goes_again_with_them() {
    let mut rt = demo();
    let card = refused(&mut rt);
    assert!(rt.state.fields_open());
    let f = rt.state.fields_form.as_ref().expect("the form");
    assert_eq!(f.problem.as_deref(), Some(REFUSED), "Jira's refusal shows in the form");
    assert_ne!(notice(&rt), said(REFUSED, true), "not in a toast too");
    assert_eq!(shown(&rt, TOP).status, card.status, "the card stays where Jira has it");
    // Typing goes to the first field at once.
    typed(&mut rt, "3");
    rt.state.fields_form.as_mut().expect("the form").picks.insert("resolution".into(), "1".into());
    press(&mut rt, Key::Enter, ctrl());
    let fill = Fill { screen: json!({ "customfield_10016": 3.0 }).as_object().cloned().unwrap(), edit: json!({ "resolution": { "id": "1" } }).as_object().cloned().unwrap() };
    assert!(rt.state.engine.waits(|c| matches!(c, Cmd::Transition { key, transition, was: Some(w), fill: Some(f) }
        if key == TOP && **transition == done() && w.status == card.status.id && **f == fill)));
    assert!(!rt.state.fields_open(), "hidden while Jira answers");
    assert_eq!(shown(&rt, TOP).status.name, "Concluído", "shown moved meanwhile");
    deliver(&mut rt, changed(TOP, Ok(())));
    assert!(rt.state.fields_form.is_none(), "done with once Jira takes it");
}

#[test]
fn asked_again_the_form_comes_back_with_what_was_filled_and_every_field_named() {
    let mut rt = demo();
    let card = refused(&mut rt);
    let f = rt.state.fields_form.as_mut().expect("the form");
    f.texts.get_mut("customfield_10016").expect("points").text = "5".into();
    f.picks.insert("resolution".into(), "1".into());
    rt.state.submit_fields();
    // Named alone this time (the answer to that sending): the resolution asked before still goes.
    let points = needed().into_iter().take(1).collect();
    deliver(&mut rt, Ev::Fields { key: TOP.into(), was: was(&card), transition: done(), fields: points, saved: Vec::new() });
    deliver(&mut rt, changed(TOP, Err("O Jira respondeu 400. customfield_10016: valor inválido.")));
    let f = rt.state.fields_form.as_ref().expect("the form back");
    assert!(!f.sent && f.texts["customfield_10016"].text == "5" && f.picks["resolution"] == "1");
    assert_eq!(f.fields().map(|f| f.id.as_str()).collect::<Vec<_>>(), ["resolution", "customfield_10016"]);
    assert_eq!(f.problem.as_deref(), Some("O Jira respondeu 400. customfield_10016: valor inválido."));
}

#[test]
fn the_move_goes_again_only_from_where_it_started_and_only_for_that_issue() {
    let mut rt = demo();
    let card = refused(&mut rt);
    // Where the refused move started, whatever shows now.
    let then = Was { issue: card.id.clone(), status: "9".into() };
    deliver(&mut rt, Ev::Fields { key: TOP.into(), was: then, transition: done(), fields: needed(), saved: Vec::new() });
    let f = rt.state.fields_form.as_mut().expect("the form");
    f.texts.get_mut("customfield_10016").expect("points").text = "2".into();
    f.picks.insert("resolution".into(), "1".into());
    rt.state.submit_fields();
    assert!(rt.state.engine.waits(|c| matches!(c, Cmd::Transition { was: Some(w), fill: Some(_), .. } if w.issue == card.id && w.status == "9")));
    // The key now names another issue: what was filled isn't carried over, nor sent.
    let mut rt = demo();
    let req = rt.state.lists["mine"].req;
    let cards = mine_with(&rt, TOP, |c| c.id = "1214".into());
    list_answer(&mut rt, "mine", req, cards);
    refused(&mut rt);
    rt.state.fields_form.as_mut().expect("the form").picks.insert("resolution".into(), "1".into());
    let other = Was { issue: "777".into(), status: card.status.id.clone() };
    deliver(&mut rt, Ev::Fields { key: TOP.into(), was: other, transition: done(), fields: needed(), saved: Vec::new() });
    let f = rt.state.fields_form.as_mut().expect("the form");
    assert!(f.picks.is_empty(), "a new form");
    f.texts.get_mut("customfield_10016").expect("points").text = "2".into();
    f.picks.insert("resolution".into(), "1".into());
    rt.state.submit_fields();
    assert_eq!(rt.state.fields_form.as_ref().and_then(|f| f.problem.as_deref()), Some("PAG-1214 agora é outro card no Jira; mova pelo Jira."));
    assert!(!rt.state.engine.waits(|c| matches!(c, Cmd::Transition { fill: Some(_), .. })));
}

#[test]
fn fields_jira_already_set_on_the_card_are_not_sent_again() {
    let mut rt = demo();
    let card = refused(&mut rt);
    let f = rt.state.fields_form.as_mut().expect("the form");
    f.texts.get_mut("customfield_10016").expect("points").text = "5".into();
    f.picks.insert("resolution".into(), "1".into());
    rt.state.submit_fields();
    // The resolution went on the card; the move was refused for something else.
    let other = Needed { field: Field { id: "customfield_7".into(), name: "Sprint".into(), input: Input::Text, required: true, default: false }, screen: true };
    deliver(&mut rt, Ev::Fields { key: TOP.into(), was: was(&card), transition: done(), fields: vec![other], saved: vec!["resolution".into()] });
    let f = rt.state.fields_form.as_ref().expect("the form back");
    assert_eq!(f.fields().map(|f| f.id.as_str()).collect::<Vec<_>>(), ["customfield_10016", "customfield_7"]);
    assert_eq!(f.saved, ["Resolução"]);
}

#[test]
fn a_form_back_closes_a_menu_opened_meanwhile() {
    let mut rt = demo();
    let card = refused(&mut rt);
    let f = rt.state.fields_form.as_mut().expect("the form");
    f.texts.get_mut("customfield_10016").expect("points").text = "5".into();
    f.picks.insert("resolution".into(), "1".into());
    rt.state.submit_fields();
    rt.state.menu = Some(crate::state::Menu::Assignee); // opened while Jira answers
    deliver(&mut rt, Ev::Fields { key: TOP.into(), was: was(&card), transition: done(), fields: needed(), saved: Vec::new() });
    assert!(rt.state.fields_open() && rt.state.menu.is_none());
}

#[test]
fn a_card_dropped_on_the_board_still_becomes_mine_once_moved_with_its_fields() {
    let mut rt = demo();
    let card = shown(&rt, TOP);
    assert!(rt.state.transition_of(TOP, &done(), Some(&card)));
    rt.state.take_after.insert(TOP.into(), card.clone());
    deliver(&mut rt, Ev::Fields { key: TOP.into(), was: was(&card), transition: done(), fields: needed(), saved: Vec::new() });
    deliver(&mut rt, changed(TOP, Err(REFUSED)));
    assert!(!rt.state.take_after.contains_key(TOP), "the refused move took it away");
    let f = rt.state.fields_form.as_mut().expect("the form");
    f.texts.get_mut("customfield_10016").expect("points").text = "1".into();
    f.picks.insert("resolution".into(), "1".into());
    rt.state.submit_fields();
    assert!(rt.state.take_after.contains_key(TOP), "back with the move that may land");
}

#[test]
fn what_the_form_lacks_is_said_there_and_nothing_goes() {
    let mut rt = demo();
    refused(&mut rt);
    rt.state.fields_form.as_mut().expect("the form").texts.get_mut("customfield_10016").expect("points").text = "três".into();
    rt.state.submit_fields();
    let f = rt.state.fields_form.as_ref().expect("the form");
    assert_eq!(f.problem.as_deref(), Some("Story Points: escreva um número."));
    assert!(!f.sent);
    assert!(!rt.state.engine.waits(|c| matches!(c, Cmd::Transition { fill: Some(_), .. })));
}

#[test]
fn another_card_s_refusal_waits_its_turn_and_escape_shows_it() {
    let mut rt = demo();
    refused(&mut rt);
    let other = Was { issue: "9".into(), status: "1".into() };
    deliver(&mut rt, Ev::Fields { key: "PAG-9".into(), was: other, transition: done(), fields: needed(), saved: Vec::new() });
    deliver(&mut rt, changed("PAG-9", Err(REFUSED)));
    assert_eq!(rt.state.fields_form.as_ref().map(|f| f.key.as_str()), Some(TOP), "the open form stays");
    assert_eq!(rt.state.fields_waiting.front().and_then(|f| f.problem.as_deref()), Some(REFUSED), "its refusal kept with it");
    escape(&mut rt, false);
    assert_eq!(rt.state.fields_form.as_ref().map(|f| f.key.as_str()), Some("PAG-9"));
    // Held down, Escape closed one form, not the next as well.
    escape(&mut rt, true);
    assert_eq!(rt.state.fields_form.as_ref().map(|f| f.key.as_str()), Some("PAG-9"));
    escape(&mut rt, false);
    assert!(rt.state.fields_form.is_none());
}

/// Escape as a keyboard sends it: pressed, or `repeat`ed while held down.
fn escape(rt: &mut Runtime<App>, repeat: bool) {
    let mods = Mods::default();
    let physical = rune::PhysicalInput::Key { key: rune::PhysicalKeyCode::Escape, mods, pressed: true, repeat, text: None, consumed_mods: Default::default() };
    rt.physical_key_input(physical, KeyEvent { key: Key::Escape, mods }, None);
    rt.frame(TICK);
}

#[test]
fn a_form_waiting_goes_once_the_card_moves_by_another_change() {
    let mut rt = demo();
    deliver(&mut rt, Ev::Fields { key: "PAG-9".into(), was: Was { issue: "9".into(), status: "1".into() }, transition: done(), fields: needed(), saved: Vec::new() });
    let card = refused(&mut rt);
    assert_eq!(rt.state.fields_waiting.front().map(|f| f.key.as_str()), Some(TOP));
    // Another change that leaves the status (its assignee's) keeps it.
    deliver(&mut rt, changed(TOP, Ok(())));
    assert_eq!(rt.state.fields_waiting.len(), 1, "still from where it was");
    // Moved meanwhile: it could only be refused.
    let doing = Transition { id: "21".into(), name: "Fazer".into(), to: Status { id: "77".into(), name: "Fazendo".into(), category: Category::InProgress } };
    assert!(rt.state.transition_of(TOP, &doing, Some(&card)));
    deliver(&mut rt, changed(TOP, Ok(())));
    assert!(rt.state.fields_waiting.is_empty());
    assert_eq!(rt.state.fields_form.as_ref().map(|f| f.key.as_str()), Some("PAG-9"), "the one shown stays");
    // A walk that moved it and then failed: the status it read is Jira's.
    let mut rt = demo();
    deliver(&mut rt, Ev::Fields { key: "PAG-9".into(), was: Was { issue: "9".into(), status: "1".into() }, transition: done(), fields: needed(), saved: Vec::new() });
    refused(&mut rt);
    rt.state.advance(TOP, board(1), "Concluído".into());
    let read = Status { id: "77".into(), name: "Fazendo".into(), category: Category::InProgress };
    rt.state.engine.emit(Ev::Walked { key: TOP.into(), status: Some(read), issue: String::new() });
    deliver(&mut rt, changed(TOP, Err("parou")));
    assert!(rt.state.fields_waiting.is_empty());
    // One that read nothing says nothing of where the card is.
    let mut rt = demo();
    deliver(&mut rt, Ev::Fields { key: "PAG-9".into(), was: Was { issue: "9".into(), status: "1".into() }, transition: done(), fields: needed(), saved: Vec::new() });
    let card = refused(&mut rt);
    let doing = Transition { id: "21".into(), name: "Fazer".into(), to: Status { id: "77".into(), name: "Fazendo".into(), category: Category::InProgress } };
    assert!(rt.state.transition_of(TOP, &doing, Some(&card)));
    rt.state.advancing.insert(TOP.into());
    rt.state.engine.emit(Ev::Walked { key: TOP.into(), status: None, issue: String::new() });
    deliver(&mut rt, changed(TOP, Err("board")));
    assert_eq!(rt.state.fields_waiting.len(), 1);
}

#[test]
fn a_form_whose_start_jira_didnt_say_stays_through_other_changes() {
    let mut rt = demo();
    let card = shown(&rt, TOP);
    assert!(rt.state.transition_of(TOP, &done(), None));
    let unknown = Was { issue: card.id.clone(), status: String::new() };
    let only_jira = Needed { field: Field { id: "customfield_10016".into(), name: "Story Points".into(), input: Input::Unsupported, required: true, default: false }, screen: true };
    deliver(&mut rt, Ev::Fields { key: TOP.into(), was: unknown, transition: done(), fields: vec![only_jira], saved: Vec::new() });
    deliver(&mut rt, changed(TOP, Err(REFUSED)));
    // Its assignee changed: the way out ("Abrir no Jira") stays.
    deliver(&mut rt, changed(TOP, Ok(())));
    assert!(rt.state.fields_open());
}

#[test]
fn a_user_left_empty_on_a_move_stays_as_it_is() {
    let mut rt = demo();
    let card = shown(&rt, TOP);
    assert!(rt.state.transition_of(TOP, &done(), Some(&card)));
    let who = Needed { field: Field { id: "assignee".into(), name: "Responsável".into(), input: Input::User, required: false, default: false }, screen: true };
    deliver(&mut rt, Ev::Fields { key: TOP.into(), was: was(&card), transition: done(), fields: vec![who], saved: Vec::new() });
    deliver(&mut rt, changed(TOP, Err(REFUSED)));
    rt.state.submit_fields();
    assert!(rt.state.engine.waits(|c| matches!(c, Cmd::Transition { fill: Some(f), .. } if f.screen.is_empty())), "not sent: the card keeps it");
    // "Ninguém", chosen, clears it.
    deliver(&mut rt, Ev::Fields { key: TOP.into(), was: was(&card), transition: done(), fields: Vec::new(), saved: Vec::new() });
    deliver(&mut rt, changed(TOP, Err(REFUSED)));
    rt.state.fields_form.as_mut().expect("the form back").picks.insert("assignee".into(), jbb_core::capture::NOBODY.into());
    rt.state.submit_fields();
    assert!(rt.state.engine.waits(|c| matches!(c, Cmd::Transition { fill: Some(f), .. } if f.screen.get("assignee") == Some(&serde_json::Value::Null))));
}

#[test]
fn a_user_jira_names_must_be_chosen_and_a_form_with_nothing_to_fill_sends_nothing() {
    let mut rt = demo();
    let card = shown(&rt, TOP);
    assert!(rt.state.transition_of(TOP, &done(), Some(&card)));
    let who = Needed { field: Field { id: "assignee".into(), name: "Responsável".into(), input: Input::User, required: true, default: false }, screen: true };
    deliver(&mut rt, Ev::Fields { key: TOP.into(), was: was(&card), transition: done(), fields: vec![who], saved: Vec::new() });
    deliver(&mut rt, changed(TOP, Err(REFUSED)));
    rt.state.submit_fields();
    assert_eq!(rt.state.fields_form.as_ref().and_then(|f| f.problem.as_deref()), Some("Escolha alguém em Responsável."));
    // Only a field gone from the screen, not demanded: nothing here to fill.
    let mut rt = demo();
    let card = shown(&rt, TOP);
    assert!(rt.state.transition_of(TOP, &done(), Some(&card)));
    let gone = Needed { field: Field { id: "customfield_3".into(), name: "customfield_3".into(), input: Input::Unsupported, required: false, default: false }, screen: false };
    deliver(&mut rt, Ev::Fields { key: TOP.into(), was: was(&card), transition: done(), fields: vec![gone], saved: Vec::new() });
    deliver(&mut rt, changed(TOP, Err(REFUSED)));
    rt.state.submit_fields();
    assert_eq!(rt.state.fields_form.as_ref().and_then(|f| f.problem.as_deref()), Some("Nada aqui para preencher; mova PAG-1214 pelo Jira."));
    assert!(!rt.state.engine.waits(|c| matches!(c, Cmd::Transition { fill: Some(_), .. })));
}
