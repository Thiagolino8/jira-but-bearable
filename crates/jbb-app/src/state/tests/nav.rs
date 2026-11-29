//! Moving around: j/k and clicks, list digits, filters per list, the open card's pull requests,
//! and when single-key shortcuts are off.

use super::*;
use crate::filters;

#[test]
fn j_and_k_walk_the_list_in_its_grouped_order() {
    let mut rt = demo();
    assert_eq!(rt.state.selected.as_deref(), Some(TOP));
    typed(&mut rt, "j");
    assert_eq!(rt.state.selected.as_deref(), Some("PAG-1209"));
    typed(&mut rt, "jj");
    // Past the last "Em andamento" card into "A fazer", skipping the group heading.
    assert_eq!(rt.state.selected.as_deref(), Some("PAG-1226"));
    typed(&mut rt, "k");
    assert_eq!(rt.state.selected.as_deref(), Some("PAG-1201"));
}

#[test]
fn clicking_a_row_opens_it() {
    let mut rt = demo();
    let (x, y) = rt.find("row-PAG-1230").expect("row is built");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(TICK);
    assert_eq!(rt.state.selected.as_deref(), Some("PAG-1230"));
}

#[test]
fn digit_zero_opens_no_view() {
    let mut rt = demo();
    typed(&mut rt, "0");
    assert_eq!(rt.state.current, "mine");
    go_to(&mut rt, "sprint"); // a digit of a view opens it
}

#[test]
fn shortcuts_stay_off_with_modifiers_or_while_typing() {
    let mut rt = inbox();
    let triaged = |rt: &Runtime<App>| !rt.state.visible_keys().iter().any(|k| k == TOP);
    press(&mut rt, Key::Text("e".into()), Mods { alt: true, ..Mods::default() });
    assert!(!triaged(&rt), "Alt E");
    typed(&mut rt, "c"); // into the comment's editor
    assert!(rt.state.composer.focused);
    typed(&mut rt, "e");
    assert!(!triaged(&rt), "typed into the comment");
    press(&mut rt, Key::Escape, Mods::default()); // out of it
    typed(&mut rt, "e");
    assert!(triaged(&rt), "E alone triages");
}

#[test]
fn a_filter_control_acts_only_on_the_list_it_was_shown_for() {
    let mut rt = demo();
    let at = rt.state.filter_at();
    let c = filters::choices(rt.state.cards(), filters::Dim::Status, &Default::default()).remove(0);
    rt.state.toggle_filter(&at, filters::Dim::Status, &c);
    assert!(rt.state.filter().is_some());
    // Another list opened before the press was handled: nothing changes there.
    go_to(&mut rt, "sprint");
    rt.state.edit_filter(&at, filters::Edit::ClearAll);
    rt.state.toggle_filter(&at, filters::Dim::Status, &c);
    assert!(rt.state.filter().is_none());
}

#[test]
fn the_open_cards_prs_are_asked_for_again_only_after_five_minutes() {
    let mut rt = demo();
    typed(&mut rt, "j");
    let key = rt.state.selected.clone().expect("a card selected");
    let asked = rt.state.prs.get(&key).map(|p| p.asked).expect("asked for once shown");
    deliver(&mut rt, Ev::Prs { key: key.clone(), found: Err("sem gh".into()) });
    assert_eq!(rt.state.prs[&key].found, Some(Err("sem gh".into())));
    // The poll's ticks, minutes later (frames that long would animate every step between).
    rt.state.now = asked + 299.0;
    assert_eq!(rt.state.prs_tick(), Some(asked + 300.0), "the window wakes when they expire");
    assert_eq!(rt.state.prs[&key].asked, asked, "kept for five minutes");
    rt.state.now = asked + 300.0;
    assert_eq!(rt.state.prs_tick(), Some(asked + 600.0));
    assert_eq!(rt.state.prs[&key].asked, asked + 300.0, "asked again");
    assert!(rt.state.prs[&key].found.is_some(), "the last answer stays shown meanwhile");
    deliver(&mut rt, Ev::PrsSkipped { key });
    assert_eq!(rt.state.prs_tick(), Some(rt.state.now + 300.0), "a search dropped unrun is asked again at once");
}

#[test]
fn b_copies_the_open_card_s_branch_whatever_github_said() {
    let mut rt = demo();
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    typed(&mut rt, "j");
    let key = rt.state.selected.clone().expect("a card selected");
    // Its pull requests: a failed search, then one dropped unrun.
    deliver(&mut rt, Ev::Prs { key: key.clone(), found: Err("sem gh".into()) });
    deliver(&mut rt, Ev::PrsSkipped { key: key.clone() });
    typed(&mut rt, "b");
    let c = shown(&rt, &key);
    let branch = jbb_core::github::branch(&c.key, &c.summary);
    assert_eq!(clipboard.text().map(|t| t.to_string()), Some(branch.clone()));
    assert_eq!(notice(&rt), said(&format!("Branch {branch} copiada"), false));
}

#[test]
fn filter_choices_update_after_an_edit_and_a_list_refresh() {
    use crate::filters::Dim;

    let mut rt = demo();
    let at = rt.state.filter_at();
    let status = rt.state.filter_choices(Dim::Status)[0].clone();
    let initial_assignees = rt.state.filter_choices(Dim::Assignee).to_vec();
    rt.state.toggle_filter(&at, Dim::Status, &status);
    assert!(rt.state.filter_choices(Dim::Status)[0].checked);
    assert_eq!(rt.state.filter_choices(Dim::Assignee), initial_assignees);
    assert_eq!(rt.state.rows.iter().filter(|row| matches!(row, crate::state::Row::Card(_))).count(), status.count);

    rt.state.refresh();
    let list = rt.state.list().unwrap();
    let (jql, req) = (list.jql.clone(), list.req);
    let mut cards = list.cards.clone();
    cards[0].updated_ms += 1_000;
    cards[0].assignee = None;
    rt.state.engine.emit(Ev::List { id: "mine".into(), jql, req, cards: Ok(cards), projects: None });
    rt.frame(0.1);

    assert_ne!(rt.state.filter_choices(Dim::Assignee), initial_assignees);
    assert!(rt.state.filter_choices(Dim::Status)[0].checked);
    assert_eq!(rt.state.rows.iter().filter(|row| matches!(row, crate::state::Row::Card(_))).count(), status.count);
}
