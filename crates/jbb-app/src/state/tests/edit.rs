//! Editing a card in place: its title, description and any field Jira lets change, shown at
//! once, kept on a refusal, one editor at a time.

use jbb_core::capture::{Field as Meta, Input};
use jbb_core::edit::Editable;
use rune::TextEdit;
use serde_json::{Value, json};

use super::*;
use crate::engine::Cmd;
use crate::state::{ASSIGNEE, DESCRIPTION, Place, TITLE};

/// The demo with [`TOP`] read from Jira, its issue id known.
fn demo_read() -> Runtime<App> {
    let mut rt = demo();
    let mut read = detail(&rt, TOP);
    read.card.id = ISSUE.into();
    deliver(&mut rt, from_jira(read));
    reselect(&mut rt, TOP);
    rt
}

/// The editor open, with `text` typed in it.
fn type_in(rt: &mut Runtime<App>, text: &str) {
    let e = rt.state.editing.as_mut().expect("an editor open");
    e.text = TextEdit::new(text);
    e.text.focused = true;
}

/// The number of the latest reading of `key`'s fields sent, if one was (the idle engine keeps
/// them all).
fn editables_asked(rt: &Runtime<App>, key: &str) -> Option<u64> {
    let mut req = None;
    rt.state.engine.waits(|c| {
        if let Cmd::Editables { key: k, req: r, .. } = c
            && k == key
        {
            req = req.max(Some(*r));
        }
        false
    });
    req
}

fn priority() -> Editable {
    let input = Input::Choice(vec![("1".into(), "Highest".into()), ("3".into(), "Medium".into())]);
    Editable { field: Meta { id: "priority".into(), name: "Prioridade".into(), input, required: false, default: false }, value: json!({ "id": "1", "name": "Highest" }), lossy: None }
}

/// [`TOP`]'s issue id, as its fields' reading says.
const ISSUE: &str = "10001";

/// The title and the description, as Jira's form has them.
fn basics() -> Vec<Editable> {
    let field = |id: &str, name: &str, input, required| Meta { id: id.into(), name: name.into(), input, required, default: false };
    vec![
        Editable { field: field(TITLE, "Título", Input::Text, true), value: Value::Null, lossy: None },
        Editable { field: field(DESCRIPTION, "Descrição", Input::LongText, false), value: Value::Null, lossy: None },
    ]
}

/// The title, the description and `more`.
fn with_basics(more: Vec<Editable>) -> Vec<Editable> {
    basics().into_iter().chain(more).collect()
}

/// The reading `req` of [`TOP`]'s fields answered with `list`, its title the card's.
fn answer_fields(rt: &mut Runtime<App>, req: u64, mut list: Vec<Editable>) {
    let card = shown(rt, TOP);
    for x in list.iter_mut().filter(|x| x.field.id == TITLE && x.value.is_null()) {
        x.value = json!(card.summary);
    }
    // As `edit::editables` gives it: assigning takes its own permission.
    if !list.iter().any(|x| x.field.id == ASSIGNEE) {
        let value = card.assignee.as_ref().map_or(Value::Null, |u| json!({ "accountId": u.account_id, "displayName": u.name }));
        list.push(Editable { field: Meta { id: ASSIGNEE.into(), name: "Responsável".into(), input: Input::User, required: false, default: false }, value, lossy: None });
    }
    deliver(rt, Ev::Editables { key: TOP.into(), req, result: Ok((ISSUE.into(), list)), points: Some("customfield_10016".into()), missed: false });
}

/// The fields of [`TOP`] read, once it has rested open.
fn fields_read(rt: &mut Runtime<App>, list: Vec<Editable>) {
    advance(rt, 1.0);
    let req = editables_asked(rt, TOP).expect("the fields asked for");
    answer_fields(rt, req, list);
}

#[test]
fn the_fields_are_read_once_the_card_rests_open() {
    let mut rt = demo_read();
    advance(&mut rt, 0.1);
    assert_eq!(editables_asked(&rt, TOP), None, "not while it's passed over");
    advance(&mut rt, 1.0);
    assert!(editables_asked(&rt, TOP).is_some());
}

#[test]
fn a_title_saved_shows_at_once_and_goes_to_jira() {
    let mut rt = demo_read();
    fields_read(&mut rt, basics());
    let before = shown(&rt, TOP).summary;
    press(&mut rt, Key::Function(2), Mods::default());
    let e = rt.state.editor(TOP, TITLE).expect("title editor");
    assert_eq!(e.text.text, before, "starts with the title");
    type_in(&mut rt, "Pix: QR code expira cedo");
    rt.state.save_edit();
    rt.frame(TICK);
    assert_eq!(shown(&rt, TOP).summary, "Pix: QR code expira cedo");
    assert!(rt.state.engine.waits(|c| matches!(c, Cmd::SetField { key, to, then, .. } if key == TOP && **to == json!("Pix: QR code expira cedo") && **then == json!(before))));
    assert!(rt.state.editor(TOP, TITLE).is_none(), "hidden while Jira answers");
    deliver(&mut rt, changed(TOP, Ok(())));
    assert!(rt.state.editing.is_none());
    assert_eq!(shown(&rt, TOP).summary, "Pix: QR code expira cedo");
}

#[test]
fn a_refused_change_comes_back_with_why_and_what_was_typed() {
    let mut rt = demo_read();
    fields_read(&mut rt, basics());
    let before = shown(&rt, TOP).summary;
    press(&mut rt, Key::Function(2), Mods::default());
    type_in(&mut rt, "Outro título");
    rt.state.save_edit();
    deliver(&mut rt, changed(TOP, Err("Título mudou no Jira enquanto você editava")));
    assert_eq!(shown(&rt, TOP).summary, before, "undone");
    let e = rt.state.editor(TOP, TITLE).expect("back open");
    assert_eq!(e.text.text, "Outro título", "nothing typed is lost");
    assert_eq!(e.problem.as_deref(), Some("Título mudou no Jira enquanto você editava"));
    assert_eq!(toast(&rt), None, "the editor in sight says it");
}

#[test]
fn an_empty_title_is_refused_before_it_goes() {
    let mut rt = demo_read();
    fields_read(&mut rt, basics());
    press(&mut rt, Key::Function(2), Mods::default());
    type_in(&mut rt, "   ");
    rt.state.save_edit();
    let e = rt.state.editor(TOP, TITLE).expect("still open");
    assert_eq!(e.problem.as_deref(), Some("Título não pode ficar vazio."));
    assert!(!rt.state.engine.waits(|c| matches!(c, Cmd::SetField { .. })));
}

#[test]
fn nothing_changed_just_closes() {
    let mut rt = demo_read();
    fields_read(&mut rt, basics());
    press(&mut rt, Key::Function(2), Mods::default());
    rt.state.save_edit();
    assert!(rt.state.editing.is_none());
    assert!(!rt.state.engine.waits(|c| matches!(c, Cmd::SetField { .. })));
}

#[test]
fn one_editor_at_a_time_keeps_what_was_typed() {
    let mut rt = demo_read();
    press(&mut rt, Key::Function(2), Mods::default());
    type_in(&mut rt, "Pela metade");
    rt.state.edit(DESCRIPTION, Place::Head, &mut Tx::default());
    assert!(rt.state.editor(TOP, TITLE).is_some_and(|e| e.text.text == "Pela metade"));
    assert_eq!(toast(&rt).as_deref(), Some(format!("Salve ou cancele a edição de Título em {TOP} antes").as_str()));
}

#[test]
fn a_changed_description_takes_two_escapes_to_drop() {
    let mut rt = demo_read();
    rt.state.edit(DESCRIPTION, Place::Head, &mut Tx::default());
    rt.frame(TICK);
    type_in(&mut rt, "Texto novo da descrição");
    rt.state.escape_edit(&mut Tx::default());
    let e = rt.state.editor(TOP, DESCRIPTION).expect("kept after one");
    assert_eq!(e.problem.as_deref(), Some("Esc de novo descarta o que você escreveu."));
    rt.state.escape_edit(&mut Tx::default());
    assert!(rt.state.editing.is_none(), "dropped after two");
}

#[test]
fn a_choice_from_the_fields_saves_and_the_fields_are_read_again() {
    let mut rt = demo_read();
    fields_read(&mut rt, with_basics(vec![priority()]));
    rt.state.edit("priority", Place::Fields, &mut Tx::default());
    rt.state.edit_choose("3");
    rt.frame(TICK);
    assert_eq!(shown(&rt, TOP).priority.as_deref(), Some("Medium"), "shown at once");
    assert!(rt.state.engine.waits(|c| matches!(c, Cmd::SetField { field, to, .. } if field.id == "priority" && **to == json!({ "id": "3" }))));
    deliver(&mut rt, changed(TOP, Ok(())));
    let read = rt.state.editables_of(TOP).and_then(|e| e.get("priority")).expect("the field");
    assert_eq!(read.text(), "Medium", "what Jira took, until read again");
    advance(&mut rt, 1.0);
    assert!(editables_asked(&rt, TOP).is_some(), "read again after the change");
}

#[test]
fn a_field_with_what_markdown_loses_only_edits_in_jira() {
    let mut rt = demo_read();
    let mut lossy = priority();
    lossy.field = Meta { id: "customfield_1".into(), name: "Notas".into(), input: Input::LongText, required: false, default: false };
    lossy.lossy = Some("menção".into());
    fields_read(&mut rt, with_basics(vec![lossy]));
    rt.state.edit("customfield_1", Place::Fields, &mut Tx::default());
    assert!(rt.state.editing.is_none());
    assert!(toast(&rt).is_some_and(|t| t.contains("edite no Jira")));
}

/// The latest people search sent, by number and what it looks for.
fn people_asked(rt: &Runtime<App>) -> Option<(u64, String)> {
    let mut asked: Option<(u64, String)> = None;
    rt.state.engine.waits(|c| {
        if let Cmd::People { seq, query, .. } = c
            && asked.as_ref().is_none_or(|(s, _)| seq > s)
        {
            asked = Some((*seq, query.clone()));
        }
        false
    });
    asked
}

#[test]
fn the_assignee_picker_finds_people_and_assigns_if_nobody_changed_it_meanwhile() {
    let mut rt = demo_read();
    fields_read(&mut rt, basics());
    let before = assignee(&rt, TOP).expect("assigned in the demo");
    rt.state.edit(ASSIGNEE, Place::Head, &mut Tx::default());
    advance(&mut rt, 1.0);
    let (seq, query) = people_asked(&rt).expect("everyone assignable asked for");
    assert_eq!(query, "");
    let bia = User { account_id: "b-1".into(), name: "Bia Souza".into() };
    deliver(&mut rt, Ev::People { seq, result: Ok(vec![bia.clone()]) });
    let me = rt.state.me.clone();
    let e = rt.state.editor(TOP, ASSIGNEE).expect("picker");
    assert!(e.choices(me.as_ref()).iter().any(|c| c.label == "Bia Souza"));
    rt.state.edit_choose("account:b-1");
    rt.frame(TICK);
    assert_eq!(assignee(&rt, TOP), Some(bia));
    let then = json!({ "accountId": before.account_id, "displayName": before.name });
    assert!(rt.state.engine.waits(|c| matches!(c, Cmd::SetField { key, issue, field, then: t, to, .. } if key == TOP && issue == ISSUE && field.id == ASSIGNEE && **t == then && **to == json!({ "accountId": "b-1" }))));
}

#[test]
fn people_found_for_another_name_are_not_offered_for_this_one() {
    let mut rt = demo_read();
    rt.state.edit(ASSIGNEE, Place::Head, &mut Tx::default());
    type_in(&mut rt, "bia");
    rt.state.edit_typed(&mut Tx::default());
    advance(&mut rt, 1.0);
    let (seq, _) = people_asked(&rt).expect("asked for bia");
    let bia = User { account_id: "b-1".into(), name: "Bia Souza".into() };
    deliver(&mut rt, Ev::People { seq, result: Ok(vec![bia]) });
    let labels = |rt: &Runtime<App>| rt.state.editor(TOP, ASSIGNEE).expect("picker").choices(None).into_iter().map(|c| c.label).collect::<Vec<_>>();
    assert!(labels(&rt).contains(&"Bia Souza".to_owned()));
    // Typed on before the next search goes: Bia no longer matches, so she's not offered.
    type_in(&mut rt, "caio");
    assert!(!labels(&rt).contains(&"Bia Souza".to_owned()));
}

#[test]
fn a_conflict_shows_what_jira_has_now_and_saving_again_changes_from_it() {
    let mut rt = demo_read();
    fields_read(&mut rt, with_basics(vec![priority()]));
    rt.state.edit("priority", Place::Fields, &mut Tx::default());
    rt.state.edit_choose("3");
    deliver(&mut rt, changed(TOP, Err("Prioridade mudou no Jira enquanto você editava; confira o valor novo e edite de novo.")));
    assert!(rt.state.editor(TOP, "priority").is_some(), "back open");
    advance(&mut rt, 1.0);
    let req = editables_asked(&rt, TOP).expect("read again after the refusal");
    let mut now = priority();
    now.value = json!({ "id": "3", "name": "Medium" });
    answer_fields(&mut rt, req, with_basics(vec![now]));
    let e = rt.state.editor(TOP, "priority").expect("still open");
    assert!(e.problem.as_deref().is_some_and(|p| p.contains("No Jira agora: “Medium”")), "{:?}", e.problem);
    assert_eq!(e.then, json!({ "id": "3", "name": "Medium" }), "changes from what Jira has now");
}

#[test]
fn a_save_waits_for_the_reading_on_its_way_and_a_later_one_is_asked_after_it_lands() {
    let mut rt = demo_read();
    fields_read(&mut rt, with_basics(vec![priority()]));
    rt.state.editables_stale(TOP);
    advance(&mut rt, 1.0);
    let old = editables_asked(&rt, TOP).expect("read again");
    rt.state.edit("priority", Place::Fields, &mut Tx::default());
    rt.state.edit_choose("3");
    assert!(!rt.state.engine.waits(|c| matches!(c, Cmd::SetField { .. })), "not on a form being read again");
    answer_fields(&mut rt, old, with_basics(vec![priority()]));
    assert!(rt.state.engine.waits(|c| matches!(c, Cmd::SetField { to, .. } if **to == json!({ "id": "3" }))), "goes once it's read");
    deliver(&mut rt, changed(TOP, Ok(())));
    let read = rt.state.editables_of(TOP).and_then(|e| e.get("priority")).expect("the field");
    assert_eq!(read.text(), "Medium", "what Jira took, until read again");
    // A reading from before the change, answering late, is not taken.
    answer_fields(&mut rt, old, with_basics(vec![priority()]));
    let read = rt.state.editables_of(TOP).and_then(|e| e.get("priority")).expect("the field");
    assert_eq!(read.text(), "Medium");
}

#[test]
fn a_field_of_many_people_toggles_them_and_saves_all_at_once() {
    let mut rt = demo_read();
    let ana = json!({ "accountId": "a-1", "displayName": "Ana" });
    let reviewers = Editable { field: Meta { id: "customfield_2".into(), name: "Revisores".into(), input: Input::Users, required: false, default: false }, value: json!([ana]), lossy: None };
    fields_read(&mut rt, with_basics(vec![reviewers]));
    rt.state.edit("customfield_2", Place::Fields, &mut Tx::default());
    type_in(&mut rt, "bia");
    rt.state.edit_typed(&mut Tx::default());
    advance(&mut rt, 1.0);
    let (seq, _) = people_asked(&rt).expect("searched");
    deliver(&mut rt, Ev::People { seq, result: Ok(vec![User { account_id: "b-1".into(), name: "Bia".into() }]) });
    rt.state.edit_choose("account:b-1");
    rt.state.edit_choose("account:a-1");
    assert!(rt.state.editor(TOP, "customfield_2").is_some(), "toggling doesn't save");
    rt.state.save_edit();
    assert!(rt.state.engine.waits(|c| matches!(c, Cmd::SetField { to, .. } if **to == json!([{ "accountId": "b-1" }]))));
    deliver(&mut rt, changed(TOP, Ok(())));
    let read = rt.state.editables_of(TOP).and_then(|e| e.get("customfield_2")).expect("the field");
    assert_eq!(read.text(), "Bia", "named as picked until read again");
}

#[test]
fn a_cascading_choice_sends_the_option_and_its_child() {
    let mut rt = demo_read();
    let input = Input::Cascade(vec![("1".into(), "BR".into()), ("1>2".into(), "BR › SP".into())]);
    let region = Editable { field: Meta { id: "customfield_3".into(), name: "Região".into(), input, required: false, default: false }, value: Value::Null, lossy: None };
    fields_read(&mut rt, with_basics(vec![region]));
    rt.state.edit("customfield_3", Place::Fields, &mut Tx::default());
    rt.state.edit_choose("1>2");
    assert!(rt.state.engine.waits(|c| matches!(c, Cmd::SetField { to, .. } if **to == json!({ "id": "1", "child": { "id": "2" } }))));
    deliver(&mut rt, changed(TOP, Ok(())));
    assert_eq!(rt.state.editables_of(TOP).and_then(|e| e.get("customfield_3")).expect("the field").text(), "BR › SP");
}

#[test]
fn a_field_the_form_leaves_out_isnt_offered() {
    let mut rt = demo_read();
    fields_read(&mut rt, vec![priority()]);
    rt.state.edit(DESCRIPTION, Place::Head, &mut Tx::default());
    assert!(rt.state.editing.is_none());
    assert_eq!(toast(&rt), Some(format!("Este campo não pode ser editado em {TOP}")));
}

#[test]
fn signing_out_drops_the_editor() {
    let mut rt = demo_read();
    press(&mut rt, Key::Function(2), Mods::default());
    type_in(&mut rt, "Pela metade");
    rt.state.act(crate::state::Action::SignOut, &mut Tx::default());
    assert!(rt.state.editing.is_none() && rt.state.editables.is_empty());
}

#[test]
fn saved_before_the_fields_are_read_it_goes_once_they_are() {
    let mut rt = demo_read();
    press(&mut rt, Key::Function(2), Mods::default());
    type_in(&mut rt, "Pix: QR code expira cedo");
    rt.state.save_edit();
    let e = rt.state.editor(TOP, TITLE).expect("still open");
    assert_eq!(e.problem.as_deref(), Some("Lendo os campos do card; salva assim que chegarem."));
    assert!(!rt.state.engine.waits(|c| matches!(c, Cmd::SetField { .. })), "not before Jira's form is known");
    let req = editables_asked(&rt, TOP).expect("asked at once");
    answer_fields(&mut rt, req, basics());
    assert!(rt.state.engine.waits(|c| matches!(c, Cmd::SetField { issue, .. } if issue == ISSUE)), "by the issue's id");
    assert_eq!(shown(&rt, TOP).summary, "Pix: QR code expira cedo");
}

#[test]
fn a_picker_with_choices_marked_saves_on_a_press_outside() {
    let mut rt = demo_read();
    let input = Input::Multi(vec![("10".into(), "Backend".into()), ("11".into(), "App".into())]);
    let parts = Editable { field: Meta { id: "components".into(), name: "Componentes".into(), input, required: false, default: false }, value: json!([]), lossy: None };
    fields_read(&mut rt, with_basics(vec![parts]));
    rt.state.edit("components", Place::Fields, &mut Tx::default());
    rt.state.edit_choose("11");
    rt.state.dismiss_edit(&mut Tx::default());
    assert!(rt.state.engine.waits(|c| matches!(c, Cmd::SetField { to, .. } if **to == json!([{ "id": "11" }]))));
}

/// How many changes of a field went to Jira.
fn set_fields_sent(rt: &Runtime<App>) -> usize {
    let mut n = 0;
    rt.state.engine.waits(|c| {
        n += usize::from(matches!(c, Cmd::SetField { .. }));
        false
    });
    n
}

#[test]
fn typed_on_after_saving_while_the_fields_are_read_it_waits_to_be_saved_again() {
    let mut rt = demo_read();
    press(&mut rt, Key::Function(2), Mods::default());
    type_in(&mut rt, "Pix: QR code");
    rt.state.save_edit();
    type_in(&mut rt, "Pix: QR code expira ced");
    rt.state.edit_typed(&mut Tx::default());
    let req = editables_asked(&rt, TOP).expect("asked");
    answer_fields(&mut rt, req, basics());
    assert_eq!(set_fields_sent(&rt), 0, "what's still being written doesn't go");
    assert!(rt.state.editor(TOP, TITLE).is_some_and(|e| e.problem.is_none()));
}

#[test]
fn a_press_outside_after_a_refusal_sends_nothing_again() {
    let mut rt = demo_read();
    fields_read(&mut rt, basics());
    press(&mut rt, Key::Function(2), Mods::default());
    type_in(&mut rt, "Outro título");
    rt.state.save_edit();
    deliver(&mut rt, changed(TOP, Err("Título mudou no Jira enquanto você editava")));
    rt.state.dismiss_edit(&mut Tx::default());
    assert!(rt.state.editor(TOP, TITLE).is_some(), "kept");
    assert_eq!(set_fields_sent(&rt), 1, "only saving again sends it");
}

#[test]
fn a_change_is_read_again_by_the_issue_it_went_to() {
    let mut rt = demo_read();
    fields_read(&mut rt, basics());
    press(&mut rt, Key::Function(2), Mods::default());
    type_in(&mut rt, "Pix: QR code expira cedo");
    rt.state.save_edit();
    deliver(&mut rt, changed(TOP, Ok(())));
    assert!(rt.state.engine.waits(|c| matches!(c, Cmd::Detail { key, id, need: Need::Refetch(_) } if key == TOP && id == ISSUE)));
}

#[test]
fn a_failed_reading_of_the_fields_stops_the_wait() {
    let mut rt = demo_read();
    press(&mut rt, Key::Function(2), Mods::default());
    type_in(&mut rt, "Pix: QR code expira cedo");
    rt.state.editing.as_mut().expect("editor").issue = ISSUE.into();
    rt.state.save_edit();
    let req = editables_asked(&rt, TOP).expect("asked");
    deliver(&mut rt, Ev::Editables { key: TOP.into(), req, result: Err("sem rede".into()), points: None, missed: false });
    let e = rt.state.editor(TOP, TITLE).expect("still open");
    assert_eq!(e.problem.as_deref(), Some("Não deu para ler os campos do card: sem rede. Salve de novo para tentar."));
    assert_eq!(set_fields_sent(&rt), 0);
}

#[test]
fn a_field_gone_from_the_form_after_a_refusal_keeps_what_was_chosen_and_cant_go() {
    let mut rt = demo_read();
    fields_read(&mut rt, with_basics(vec![priority()]));
    rt.state.edit("priority", Place::Fields, &mut Tx::default());
    rt.state.edit_choose("3");
    deliver(&mut rt, changed(TOP, Err("Prioridade mudou no Jira enquanto você editava")));
    advance(&mut rt, 1.0);
    let req = editables_asked(&rt, TOP).expect("read again");
    answer_fields(&mut rt, req, basics());
    let e = rt.state.editor(TOP, "priority").expect("kept, to copy or cancel");
    assert!(e.problem.as_deref().is_some_and(|p| p.contains("não pode mais ser editado")), "{:?}", e.problem);
    rt.state.save_edit();
    assert_eq!(set_fields_sent(&rt), 1, "not sent again");
}

#[test]
fn an_assignee_refused_goes_again_only_from_who_jira_has_now() {
    let mut rt = demo_read();
    fields_read(&mut rt, basics());
    rt.state.edit(ASSIGNEE, Place::Head, &mut Tx::default());
    rt.state.edit_choose(jbb_core::capture::NOBODY);
    assert_eq!(set_fields_sent(&rt), 1);
    deliver(&mut rt, changed(TOP, Err("Responsável mudou no Jira enquanto você editava")));
    rt.state.save_edit();
    assert_eq!(set_fields_sent(&rt), 1, "waits for who Jira has now");
    advance(&mut rt, 1.0);
    let req = editables_asked(&rt, TOP).expect("read again");
    let dani = json!({ "accountId": "d-1", "displayName": "Dani" });
    let assignee = Editable { field: Meta { id: ASSIGNEE.into(), name: "Responsável".into(), input: Input::User, required: false, default: false }, value: dani.clone(), lossy: None };
    answer_fields(&mut rt, req, with_basics(vec![assignee]));
    let e = rt.state.editor(TOP, ASSIGNEE).expect("still open");
    assert_eq!(e.then, dani, "changes from Dani");
    assert!(e.problem.as_deref().is_some_and(|p| p.contains("No Jira agora: “Dani”")), "{:?}", e.problem);
    assert_eq!(set_fields_sent(&rt), 1, "shown before it goes over Dani");
    rt.state.save_edit();
    assert!(rt.state.engine.waits(|c| matches!(c, Cmd::SetField { then, .. } if **then == dani)));
}

#[test]
fn a_new_search_keeps_the_one_under_the_keys_or_says_who_is_now() {
    let mut rt = demo_read();
    rt.state.edit(ASSIGNEE, Place::Head, &mut Tx::default());
    let user = |id: &str, name: &str| User { account_id: id.into(), name: name.into() };
    let search = |rt: &mut Runtime<App>, typed: &str, found: Vec<User>| {
        type_in(rt, typed);
        rt.state.edit_typed(&mut Tx::default());
        advance(rt, 1.0);
        let (seq, query) = people_asked(rt).expect("asked");
        assert_eq!(query, typed);
        deliver(rt, Ev::People { seq, result: Ok(found) });
    };
    let me = rt.state.me.clone();
    let under = |rt: &Runtime<App>| rt.state.editing.as_ref().and_then(|e| e.choices(me.as_ref()).into_iter().nth(e.at)).map(|c| c.label);
    search(&mut rt, "a", vec![user("a-1", "Ana"), user("b-1", "Bia")]);
    while under(&rt).as_deref() != Some("Bia") {
        rt.state.edit_step(1);
    }
    // Typed on: Bia still matches and is chosen under the keys while the search goes.
    type_in(&mut rt, "bi");
    rt.state.edit_typed(&mut Tx::default());
    while under(&rt).as_deref() != Some("Bia") {
        rt.state.edit_step(1);
    }
    advance(&mut rt, 1.0);
    let (seq, _) = people_asked(&rt).expect("asked for bi");
    deliver(&mut rt, Ev::People { seq, result: Ok(vec![user("f-1", "Fabi"), user("b-1", "Bia")]) });
    assert_eq!(under(&rt).as_deref(), Some("Bia"), "the same one, wherever it is now");
    assert_eq!(rt.state.editing.as_ref().and_then(|e| e.heard.clone()), None);
    // Gone from the answer: the first is under the keys, and said (on the next frame).
    rt.state.on_people(seq, Ok(vec![user("f-1", "Fabi")]));
    assert_eq!(under(&rt).as_deref(), Some("Fabi"));
    assert_eq!(rt.state.editing.as_ref().and_then(|e| e.heard.clone()).as_deref(), Some("Fabi"));
}

#[test]
fn escape_after_saving_while_the_fields_are_read_keeps_it_from_going() {
    let mut rt = demo_read();
    rt.state.edit(DESCRIPTION, Place::Head, &mut Tx::default());
    rt.frame(TICK);
    type_in(&mut rt, "Texto novo");
    rt.state.save_edit();
    rt.state.escape_edit(&mut Tx::default());
    let req = editables_asked(&rt, TOP).expect("asked");
    answer_fields(&mut rt, req, basics());
    assert_eq!(set_fields_sent(&rt), 0, "Escape, not saved, is the last word");
    assert!(rt.state.editor(TOP, DESCRIPTION).is_some(), "one more drops it");
}

#[test]
fn a_form_read_before_the_card_changed_is_read_again_before_saving() {
    let mut rt = demo_read();
    fields_read(&mut rt, with_basics(vec![priority()]));
    let mut newer = detail(&rt, TOP);
    newer.card.updated_ms += 1;
    deliver(&mut rt, from_jira(newer));
    rt.state.edit("priority", Place::Fields, &mut Tx::default());
    rt.state.edit_choose("3");
    assert_eq!(set_fields_sent(&rt), 0, "not on the form of the older version");
    let req = editables_asked(&rt, TOP).expect("read again");
    answer_fields(&mut rt, req, with_basics(vec![priority()]));
    assert_eq!(set_fields_sent(&rt), 1);
}

#[test]
fn a_card_not_read_from_jira_yet_takes_the_change_only_once_its_issue_is_confirmed() {
    let mut rt = demo();
    press(&mut rt, Key::Function(2), Mods::default());
    type_in(&mut rt, "Pix: QR code expira cedo");
    rt.state.save_edit();
    let problem = |rt: &Runtime<App>| rt.state.editing.as_ref().and_then(|e| e.problem.clone());
    assert_eq!(problem(&rt), Some(format!("{TOP} ainda está sendo lido do Jira; salve de novo em instantes.")), "its issue unknown");
    let mut read = detail(&rt, TOP);
    read.card.id = ISSUE.into();
    read.card.summary = "Outro card com esta chave".into();
    deliver(&mut rt, from_jira(read));
    rt.state.save_edit();
    assert_eq!(problem(&rt), Some(format!("{TOP} acabou de ser lido do Jira; confira o card e salve de novo.")), "shown first");
    assert_eq!(set_fields_sent(&rt), 0);
    rt.state.save_edit();
    let req = editables_asked(&rt, TOP).expect("its form asked");
    answer_fields(&mut rt, req, basics());
    assert!(rt.state.engine.waits(|c| matches!(c, Cmd::SetField { issue, .. } if issue == ISSUE)), "confirmed");
}

#[test]
fn a_save_waiting_while_its_key_passed_to_another_issue_doesnt_go_there() {
    let mut rt = demo_read();
    press(&mut rt, Key::Function(2), Mods::default());
    type_in(&mut rt, "Pix: QR code expira cedo");
    rt.state.save_edit();
    let req = editables_asked(&rt, TOP).expect("asked");
    let mut other = detail(&rt, TOP);
    other.card.id = "20002".into();
    other.card.updated_ms += 1;
    deliver(&mut rt, from_jira(other));
    answer_fields(&mut rt, req, basics());
    let e = rt.state.editor(TOP, TITLE).expect("kept in sight, to copy");
    assert!(e.problem.as_deref().is_some_and(|p| p.contains("agora é outro card")), "{:?}", e.problem);
    rt.state.save_edit();
    assert_eq!(set_fields_sent(&rt), 0);
}

#[test]
fn a_refused_field_out_of_reach_for_a_while_shows_what_jira_has_once_back() {
    let mut rt = demo_read();
    fields_read(&mut rt, with_basics(vec![priority()]));
    rt.state.edit("priority", Place::Fields, &mut Tx::default());
    rt.state.edit_choose("3");
    deliver(&mut rt, changed(TOP, Err("Prioridade mudou no Jira enquanto você editava")));
    advance(&mut rt, 1.0);
    let mut out = priority();
    out.field.input = Input::Unsupported;
    out.value = json!({ "id": "3", "name": "Medium" });
    let req = editables_asked(&rt, TOP).expect("read again");
    answer_fields(&mut rt, req, with_basics(vec![out]));
    let problem = |rt: &Runtime<App>| rt.state.editor(TOP, "priority").and_then(|e| e.problem.clone()).unwrap_or_default();
    assert!(problem(&rt).contains("não pode mais ser editado"), "{}", problem(&rt));
    rt.state.act(crate::state::Action::Refresh, &mut Tx::default());
    advance(&mut rt, 1.0);
    let mut back = priority();
    back.value = json!({ "id": "3", "name": "Medium" });
    let req = editables_asked(&rt, TOP).expect("read again");
    answer_fields(&mut rt, req, with_basics(vec![back]));
    assert_eq!(problem(&rt), "No Jira agora: “Medium”. Salve para trocar pelo seu.");
    assert_eq!(set_fields_sent(&rt), 1, "only saving again sends it");
}

#[test]
fn sprints_that_couldnt_be_read_are_read_again_on_refresh() {
    let mut rt = demo_read();
    advance(&mut rt, 1.0);
    let req = editables_asked(&rt, TOP).expect("asked");
    deliver(&mut rt, Ev::Editables { key: TOP.into(), req, result: Ok((ISSUE.into(), basics())), points: None, missed: true });
    assert!(rt.state.editables_of(TOP).is_some_and(|x| x.missed));
    rt.state.act(crate::state::Action::Refresh, &mut Tx::default());
    advance(&mut rt, 1.0);
    assert!(editables_asked(&rt, TOP).is_some_and(|r| r > req), "read again");
}

#[test]
fn sprints_that_couldnt_be_read_are_read_again_a_while_later() {
    let mut rt = demo_read();
    advance(&mut rt, 1.0);
    let req = editables_asked(&rt, TOP).expect("asked");
    deliver(&mut rt, Ev::Editables { key: TOP.into(), req, result: Ok((ISSUE.into(), basics())), points: None, missed: true });
    advance(&mut rt, 10.0);
    assert_eq!(editables_asked(&rt, TOP), Some(req), "not yet");
    advance(&mut rt, 25.0);
    let again = editables_asked(&rt, TOP).expect("read again");
    assert!(again > req);
    // A reading that fails says nothing of the sprints: tried again later still.
    deliver(&mut rt, Ev::Editables { key: TOP.into(), req: again, result: Err("rede".into()), points: None, missed: false });
    advance(&mut rt, 35.0);
    let again = editables_asked(&rt, TOP).filter(|r| *r > again).expect("read again after a failure");
    // Read in full this time: no more.
    deliver(&mut rt, Ev::Editables { key: TOP.into(), req: again, result: Ok((ISSUE.into(), basics())), points: None, missed: false });
    advance(&mut rt, 60.0);
    assert_eq!(editables_asked(&rt, TOP), Some(again));
}

#[test]
fn a_refused_title_back_within_reach_goes_only_when_saved_again() {
    let mut rt = demo_read();
    fields_read(&mut rt, basics());
    press(&mut rt, Key::Function(2), Mods::default());
    type_in(&mut rt, "Outro título");
    rt.state.save_edit();
    deliver(&mut rt, changed(TOP, Err("Título mudou no Jira enquanto você editava")));
    for input in [Input::Unsupported, Input::Text] {
        advance(&mut rt, 1.0);
        rt.state.editables_stale(TOP);
        advance(&mut rt, 1.0);
        let mut list = basics();
        list[0].field.input = input;
        let req = editables_asked(&rt, TOP).expect("read again");
        answer_fields(&mut rt, req, list);
    }
    assert_eq!(rt.state.editor(TOP, TITLE).and_then(|e| e.problem.clone()), None, "within reach again, the same as before");
    rt.state.dismiss_edit(&mut Tx::default());
    assert_eq!(set_fields_sent(&rt), 1, "a press outside doesn't send it again");
    assert!(rt.state.editor(TOP, TITLE).is_some());
}

#[test]
fn the_assignee_picker_asks_for_people_as_it_opens() {
    let mut rt = demo();
    advance(&mut rt, 1.0);
    typed(&mut rt, "a"); // the assignee picker, nothing typed in it yet
    assert_eq!(rt.state.editing.as_ref().map(|e| e.field.id.as_str()), Some(ASSIGNEE));
    assert!(people_asked(&rt).is_some(), "nothing typed to rest on: everyone assignable asked for at once");
}

#[test]
fn a_name_typed_in_the_person_picker_never_reads_nothing_found_before_jira_answers() {
    let mut rt = demo();
    advance(&mut rt, 1.0);
    typed(&mut rt, "a");
    advance(&mut rt, 0.3);
    let (seq, _) = people_asked(&rt).expect("everyone assignable asked for");
    let bia = User { account_id: "b-1".into(), name: "Bia Souza".into() };
    deliver(&mut rt, Ev::People { seq, result: Ok(vec![bia]) });
    advance(&mut rt, 1.0);
    // A name nobody found so far has: while it rests, then while Jira is asked for it.
    let said = |rt: &Runtime<App>| rt.elements().iter().filter(|e| e.path.contains("edit-choices") && !e.exiting).filter_map(|e| e.text.clone()).collect::<Vec<_>>();
    typed(&mut rt, "zeca");
    for asked in [false, true] {
        if asked {
            advance(&mut rt, 0.3);
            assert_eq!(people_asked(&rt).map(|(_, q)| q).as_deref(), Some("zeca"));
        }
        let texts = said(&rt);
        assert!(!texts.iter().any(|t| t == "Nada encontrado.") && texts.iter().any(|t| t == "Buscando pessoas…"), "asked: {asked}, {texts:?}");
    }
    // Jira found nobody: now it says so.
    let (seq, _) = people_asked(&rt).expect("asked for zeca");
    deliver(&mut rt, Ev::People { seq, result: Ok(Vec::new()) });
    assert!(said(&rt).iter().any(|t| t == "Nada encontrado."));
}

#[test]
fn the_fields_read_again_say_so_without_fading_what_they_hold() {
    let mut rt = demo_read();
    fields_read(&mut rt, with_basics(vec![priority()]));
    advance(&mut rt, 1.0);
    assert_eq!(drawn(&rt, "fields-rereading"), None);
    // Someone changed the card in Jira: a newer reading of it, and its fields read again. The
    // last reading stays, whole, the heading saying it's read again.
    let mut newer = detail(&rt, TOP);
    newer.card.updated_ms += 1_000;
    deliver(&mut rt, from_jira(newer));
    advance(&mut rt, 1.0);
    let req = editables_asked(&rt, TOP).expect("read again");
    assert!(rt.state.editables_of(TOP).is_some_and(|e| e.reading()));
    assert_eq!(drawn(&rt, "fields-rereading"), Some(1.0));
    assert!(drawn(&rt, "field-priority").is_some_and(|o| o > 0.99), "the fields, whole");
    // Jira answers: the note goes.
    answer_fields(&mut rt, req, with_basics(vec![priority()]));
    advance(&mut rt, 1.0);
    assert_eq!(drawn(&rt, "fields-rereading"), None);
}

#[test]
fn a_person_field_with_no_name_typed_asks_for_one_not_searching() {
    let mut rt = demo_read();
    let reviewer = Editable { field: Meta { id: "customfield_2".into(), name: "Revisor".into(), input: Input::User, required: false, default: false }, value: Value::Null, lossy: None };
    fields_read(&mut rt, with_basics(vec![reviewer]));
    rt.state.empty_fields = true;
    rt.update(|s, tx| s.edit("customfield_2", Place::Fields, tx));
    advance(&mut rt, 1.0);
    // Anyone, by name: nothing is asked for till a name is typed, so nothing says it's searching.
    assert!(rt.state.editing.as_ref().is_some_and(|e| !e.people_searching()));
    assert_eq!(people_asked(&rt), None);
    let texts: Vec<String> = rt.elements().iter().filter(|e| e.path.contains("edit-choices") && !e.exiting).filter_map(|e| e.text.clone()).collect();
    assert!(!texts.is_empty() && !texts.iter().any(|t| t == "Buscando pessoas…"), "{texts:?}");
}

#[test]
fn escape_on_another_card_is_for_that_card_not_the_editor_left_open() {
    let mut rt = demo();
    press(&mut rt, Key::Function(2), Mods::default());
    rt.state.editing.as_mut().unwrap().text = rune::TextEdit::new("Título importante pela metade");
    let other = rt.state.visible_keys()[1].clone();
    reselect(&mut rt, &other);
    rt.frame(TICK);
    typed(&mut rt, "x");
    assert!(rt.state.bulk_on());
    press(&mut rt, Key::Escape, Mods::default());
    assert!(!rt.state.bulk_on(), "Escape unmarks the cards shown");
    assert!(rt.state.editing.is_some(), "the title left half typed on another card kept");
}

#[test]
fn fields_read_again_after_failing_say_they_are_read() {
    let mut rt = demo();
    let mut d = detail(&rt, TOP);
    d.card.id = "10001".into();
    deliver(&mut rt, from_jira(d));
    reselect(&mut rt, TOP);
    advance(&mut rt, 1.0);
    let mut req = None;
    rt.state.engine.waits(|c| {
        if let Cmd::Editables { key, req: r, .. } = c && key == TOP {
            req = req.max(Some(*r));
        }
        false
    });
    deliver(&mut rt, Ev::Editables { key: TOP.into(), req: req.unwrap(), result: Err("sem rede".into()), points: None, missed: false });
    advance(&mut rt, 1.0);
    assert_eq!(drawn(&rt, "fields-failed"), Some(1.0));
    typed(&mut rt, "r");
    advance(&mut rt, 0.5);
    assert!(rt.state.editables_of(TOP).is_some_and(|e| e.reading()));
    assert!(drawn(&rt, "fields-reading").is_some() || drawn(&rt, "fields-rereading").is_some(), "no sign of the new read (fields-failed {:?})", drawn(&rt, "fields-failed"));
}

#[test]
fn a_person_field_cleared_after_a_failed_search_searches_again_for_the_same_name() {
    let mut rt = demo_read();
    let reviewer = Editable { field: Meta { id: "customfield_2".into(), name: "Revisor".into(), input: Input::User, required: false, default: false }, value: Value::Null, lossy: None };
    fields_read(&mut rt, with_basics(vec![reviewer]));
    rt.state.empty_fields = true;
    rt.update(|s, tx| s.edit("customfield_2", Place::Fields, tx));
    rt.frame(TICK);
    type_in(&mut rt, "bia");
    rt.update(|s, tx| s.edit_typed(tx));
    advance(&mut rt, 0.5);
    let (seq1, _) = people_asked(&rt).expect("first people ask");
    deliver(&mut rt, Ev::People { seq: seq1, result: Err("sem rede".into()) });
    type_in(&mut rt, "");
    rt.update(|s, tx| s.edit_typed(tx));
    advance(&mut rt, 0.5);
    type_in(&mut rt, "bia");
    rt.update(|s, tx| s.edit_typed(tx));
    advance(&mut rt, 0.5);
    let (seq2, _) = people_asked(&rt).expect("asked again");
    assert!(seq2 > seq1, "never asked again (still {seq1})");
    assert!(rt.state.editing.as_ref().is_some_and(|e| e.people_searching()), "the old failure shown as the answer");
}

#[test]
fn one_empty_field_is_offered_in_the_singular() {
    let mut rt = demo_read();
    let one = Editable { field: Meta { id: "duedate".into(), name: "Prazo".into(), input: Input::Date, required: false, default: false }, value: Value::Null, lossy: None };
    fields_read(&mut rt, vec![one]);
    let said: Vec<_> = rt.elements().into_iter().filter(|e| e.path.contains("fields-empty")).filter_map(|e| e.text).collect();
    assert_eq!(said, vec!["Mostrar 1 campo vazio"]);
}
