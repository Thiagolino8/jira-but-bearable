//! Cards marked in the list (`x`, Shift X, Ctrl and Shift clicks) and the actions on all of them.

use super::*;
use crate::state::Menu;
use crate::state::bulk::BulkTargets;

fn status(id: &str, name: &str) -> Status {
    Status { id: id.into(), name: name.into(), category: Category::Done }
}

fn to(id: &str, name: &str) -> Transition {
    Transition { id: format!("t{id}"), name: name.into(), to: status(id, name) }
}

/// Every card of the demo known by its id (`id-<key>`), as Jira's readings have them.
fn with_ids(rt: &mut Runtime<App>) {
    let s = &mut rt.state;
    for c in s.lists.values_mut().flat_map(|l| l.cards.iter_mut()).chain(s.details.values_mut().map(|d| &mut d.card)).chain(s.known.values_mut()) {
        c.id = format!("id-{}", c.key);
    }
}

/// The first `n` cards of the list, known by their ids, marked with `x` from the first one.
pub(super) fn marked(rt: &mut Runtime<App>, n: usize) -> Vec<String> {
    with_ids(rt);
    let keys = rt.state.visible_keys();
    rt.state.select(&keys[0], false, &mut Tx::default());
    typed(rt, &"x".repeat(n));
    keys[..n].to_vec()
}

/// The bulk status menu open, each card's transitions as given.
fn status_menu(rt: &mut Runtime<App>, each: &[(&str, Vec<Transition>)]) {
    typed(rt, "s");
    assert_eq!(rt.state.menu, Some(Menu::BulkStatus));
    for (key, list) in each {
        let req = rt.state.status_req(key).expect("asked");
        deliver(rt, Ev::Transitions { key: (*key).into(), req, list: Ok(list.clone()) });
    }
}

#[test]
fn x_marks_and_steps_shift_x_marks_all_and_escape_clears() {
    let mut rt = demo();
    let keys = marked(&mut rt, 2);
    assert_eq!(rt.state.marked_keys(), keys);
    assert_eq!(rt.state.selected.as_ref(), rt.state.visible_keys().get(2), "went on past the cards marked");
    assert!(rt.state.bulk_on());

    typed(&mut rt, "X");
    assert_eq!(rt.state.marked_keys(), rt.state.visible_keys());
    typed(&mut rt, "X");
    assert!(rt.state.marked_keys().is_empty(), "all marked: Shift X unmarks them");

    marked(&mut rt, 1);
    press(&mut rt, Key::Escape, Mods::default());
    assert!(!rt.state.bulk_on());
}

#[test]
fn a_range_marks_from_the_last_mark_and_another_list_drops_marks() {
    let mut rt = demo();
    let keys = rt.state.visible_keys();
    rt.state.toggle_mark(&keys[0]);
    rt.state.mark_range(&keys[2]);
    assert_eq!(rt.state.marked_keys(), keys[..3].to_vec());
    rt.state.toggle_mark(&keys[1]);
    assert_eq!(rt.state.marked_keys(), vec![keys[0].clone(), keys[2].clone()]);

    typed(&mut rt, "]");
    assert!(!keys.iter().any(|k| rt.state.is_marked(k)));
}

#[test]
fn bulk_status_offers_what_each_card_can_reach_and_says_once_how_it_went() {
    let mut rt = demo();
    let keys = marked(&mut rt, 2);
    let (a, b) = (keys[0].as_str(), keys[1].as_str());
    status_menu(&mut rt, &[(a, vec![to("done", "Concluído"), to("qa", "Em QA")])]);
    let t = rt.state.bulk_targets();
    assert_eq!(t.loading, 1, "{b}'s transitions still on their way");
    let req = rt.state.status_req(b).expect("asked");
    deliver(&mut rt, Ev::Transitions { key: b.into(), req, list: Ok(vec![to("done", "Concluído")]) });
    assert_eq!(rt.state.bulk_targets(), BulkTargets { options: vec![(status("done", "Concluído"), 2), (status("qa", "Em QA"), 1)], loading: 0, unknown: 0 });

    rt.state.bulk_transition(&status("done", "Concluído"));
    assert_eq!(rt.state.menu, None);
    assert_eq!(status_name(&rt, a).as_deref(), Some("Concluído"), "shown at once");
    assert_eq!(status_name(&rt, b).as_deref(), Some("Concluído"));
    assert_eq!(toast(&rt).as_deref(), Some("Salvando 2 cards…"));

    deliver(&mut rt, changed(a, Ok(())));
    assert_eq!(toast(&rt).as_deref(), Some("Salvando 2 cards…"), "no toast per card");
    deliver(&mut rt, changed(b, Err("sem permissão")));
    assert_eq!(notice(&rt), said(&format!("1 de 2 cards → Concluído. Falharam {b}: sem permissão"), true));
    assert_ne!(status_name(&rt, b).as_deref(), Some("Concluído"), "refused: back as it was");
}

#[test]
fn bulk_status_moves_only_the_cards_that_can_go() {
    let mut rt = demo();
    let keys = marked(&mut rt, 2);
    let (a, b) = (keys[0].as_str(), keys[1].as_str());
    status_menu(&mut rt, &[(a, vec![to("qa", "Em QA")]), (b, vec![to("done", "Concluído")])]);
    rt.state.bulk_transition(&status("qa", "Em QA"));
    assert!(rt.state.pending_change(a).is_some());
    assert!(rt.state.pending_change(b).is_none());
    deliver(&mut rt, changed(a, Ok(())));
    assert_eq!(notice(&rt), said("1 card → Em QA. 1 ficou de fora (sem essa transição agora, com outra mudança salvando ou ainda não lido do Jira)", false));
}

#[test]
fn bulk_status_says_which_cards_it_couldnt_read() {
    let mut rt = demo();
    let keys = marked(&mut rt, 2);
    status_menu(&mut rt, &[(&keys[0], vec![to("done", "Concluído")])]);
    let req = rt.state.status_req(&keys[1]).expect("asked");
    deliver(&mut rt, Ev::Transitions { key: keys[1].clone(), req, list: Err("rede".into()) });
    assert_eq!(rt.state.menu, Some(Menu::BulkStatus), "stays open for the cards it could read");
    assert_eq!(rt.state.bulk_targets().unknown, 1);
    assert_eq!(toast(&rt), None, "said in the menu, not in a toast");
}

#[test]
fn i_takes_every_marked_card_but_those_already_mine() {
    let mut rt = demo();
    go_to(&mut rt, "sprint");
    with_ids(&mut rt);
    let me = rt.state.me.clone().expect("signed in");
    let keys = rt.state.visible_keys();
    let mine: Vec<String> = keys.iter().filter(|k| assignee(&rt, k).is_some_and(|u| u.account_id == me.account_id)).take(1).cloned().collect();
    let others: Vec<String> = keys.iter().filter(|k| assignee(&rt, k).is_none_or(|u| u.account_id != me.account_id)).take(2).cloned().collect();
    assert_eq!((mine.len(), others.len()), (1, 2), "the demo has cards of both");
    for k in mine.iter().chain(&others) {
        rt.state.toggle_mark(k);
    }
    typed(&mut rt, "i");
    assert!(rt.state.pending_change(&mine[0]).is_none(), "already mine: left alone");
    for k in &others {
        assert_eq!(assignee(&rt, k).map(|u| u.account_id), Some(me.account_id.clone()));
        deliver(&mut rt, changed(k, Ok(())));
    }
    assert_eq!(notice(&rt), said("2 cards → você. 1 já estava assim", false));
}

#[test]
fn another_bulk_action_waits_for_the_one_saving() {
    let mut rt = demo();
    let keys = marked(&mut rt, 2);
    rt.state.bulk_assign(None);
    let first = rt.state.pending_change(&keys[0]);
    assert!(first.is_some(), "the first one went");
    rt.state.bulk_take();
    assert_eq!(rt.state.pending_change(&keys[0]), first);
    assert_eq!(notice(&rt), said("A ação em massa anterior ainda está salvando", false));
    // The batch's summary still shows when it ends.
    for k in &keys {
        deliver(&mut rt, changed(k, Ok(())));
    }
    assert_eq!(notice(&rt), said("2 cards → sem responsável", false));
}

#[test]
fn y_copies_every_marked_key() {
    let mut rt = demo();
    marked(&mut rt, 3);
    typed(&mut rt, "y");
    assert_eq!(toast(&rt).as_deref(), Some("3 chaves copiadas"));
}

#[test]
fn nothing_moves_while_a_marked_card_s_transitions_are_on_their_way() {
    let mut rt = demo();
    let keys = marked(&mut rt, 2);
    status_menu(&mut rt, &[(&keys[0], vec![to("done", "Concluído")])]);
    rt.state.bulk_transition(&status("done", "Concluído"));
    assert!(rt.state.pending_change(&keys[0]).is_none(), "the other card could still go too");
}

#[test]
fn a_card_whose_status_change_still_settles_has_nothing_to_offer_rather_than_loading() {
    let mut rt = demo();
    let keys = marked(&mut rt, 2);
    rt.state.transition_of(&keys[0], &to("qa", "Em QA"), None);
    status_menu(&mut rt, &[(&keys[1], vec![to("done", "Concluído")])]);
    let t = rt.state.bulk_targets();
    assert_eq!((t.loading, t.unknown), (0, 1));
    rt.state.bulk_transition(&status("done", "Concluído"));
    assert!(rt.state.pending_change(&keys[1]).is_some());
}

#[test]
fn a_bulk_change_with_nothing_to_send_says_why() {
    let mut rt = demo();
    marked(&mut rt, 2);
    let me = rt.state.me.clone();
    rt.state.bulk_assign(me);
    assert_eq!(notice(&rt), said("Nada mudou nos cards marcados: 2 já estavam assim", true));
}

#[test]
fn a_range_starts_at_the_open_card_once_the_last_mark_is_hidden() {
    let mut rt = demo();
    let keys = rt.state.visible_keys();
    rt.state.toggle_mark(&keys[3]);
    rt.state.toggle_mark(&keys[0]);
    rt.state.toggle_mark(&keys[0]); // unmarked again: the anchor
    rt.state.select(&keys[1], false, &mut Tx::default());
    rt.state.rows.retain(|r| !matches!(r, crate::state::Row::Card(0))); // the anchor's row hidden
    rt.state.mark_range(&keys[2]);
    assert!(rt.state.is_marked(&keys[1]) && rt.state.is_marked(&keys[2]));
}

#[test]
fn a_card_with_another_change_on_its_way_isn_t_counted_as_able_to_go() {
    let mut rt = demo();
    let keys = marked(&mut rt, 2);
    rt.state.assign_of(&keys[0], None);
    status_menu(&mut rt, &[(&keys[1], vec![to("done", "Concluído")])]);
    assert_eq!(rt.state.bulk_targets(), BulkTargets { options: vec![(status("done", "Concluído"), 1)], loading: 0, unknown: 1 });
}

#[test]
fn a_mark_never_carries_over_to_another_issue_under_its_key() {
    let mut rt = demo();
    let key = rt.state.visible_keys()[0].clone();
    let set_id = |rt: &mut Runtime<App>, id: &str| {
        for c in rt.state.lists.values_mut().flat_map(|l| l.cards.iter_mut()).filter(|c| c.key == key) {
            c.id = id.into();
        }
        if let Some(d) = rt.state.details.get_mut(&key) {
            d.card.id = id.into();
        }
        rt.state.known.remove(&key);
    };
    // Cached without an id: marked, but never changed in bulk, and dropped once read with one.
    set_id(&mut rt, "");
    rt.state.toggle_mark(&key);
    assert!(rt.state.bulk_target(&key).is_none());
    set_id(&mut rt, "101");
    rt.state.rebuild_rows();
    assert!(!rt.state.is_marked(&key));
    rt.state.toggle_mark(&key);
    assert_eq!(rt.state.bulk_target(&key).map(|c| c.id.as_str()), Some("101"));
    // Read again, the row is another issue that took the key.
    set_id(&mut rt, "202");
    assert!(rt.state.bulk_target(&key).is_none(), "nothing reaches the other issue");
    rt.state.rebuild_rows();
    assert!(!rt.state.is_marked(&key), "its mark goes with the issue marked");
}

#[test]
fn a_row_without_an_id_is_never_changed_in_bulk_whatever_the_key_reads_as_now() {
    let mut rt = demo();
    let key = rt.state.visible_keys()[0].clone();
    // The row, cached without an id; a reading under the key since says issue 202.
    let mut d = detail(&rt, &key);
    d.card.id = "202".into();
    d.card.updated_ms += 60_000;
    deliver(&mut rt, from_jira(d));
    for c in rt.state.lists.get_mut("mine").expect("mine").cards.iter_mut().filter(|c| c.key == key) {
        c.id.clear();
    }
    rt.state.toggle_mark(&key);
    assert!(rt.state.bulk_target(&key).is_none());
    typed(&mut rt, "i");
    assert!(rt.state.pending_change(&key).is_none());
}

#[test]
fn a_batch_s_summary_waits_behind_a_failure_on_screen() {
    let mut rt = demo();
    let keys = marked(&mut rt, 2);
    rt.state.bulk_assign(None);
    // A change of a marked card tried meanwhile, from the open card's menu: refused.
    rt.state.assign_of(&keys[0], None);
    assert_eq!(notice(&rt), said(&format!("{} ainda está salvando a mudança anterior", keys[0]), true));
    for k in &keys {
        deliver(&mut rt, changed(k, Ok(())));
    }
    assert_eq!(notice(&rt), said(&format!("{} ainda está salvando a mudança anterior", keys[0]), true), "the failure stays its time");
    assert!(rt.state.toast_done());
    assert_eq!(notice(&rt), said("2 cards → sem responsável", false));
}

#[test]
fn news_in_the_same_frame_never_hides_a_batch_s_summary() {
    let mut rt = demo();
    let keys = marked(&mut rt, 2);
    rt.state.bulk_assign(None);
    deliver(&mut rt, changed(&keys[0], Ok(())));
    // The batch's last answer and some news, read in one frame.
    rt.state.engine.emit(changed(&keys[1], Ok(())));
    rt.state.engine.emit(Ev::Progress { text: "Algo aconteceu".into() });
    advance(&mut rt, TICK);
    assert_eq!(notice(&rt), said("2 cards → sem responsável", false));
    // A lost write goes ahead of it; the summary comes back after.
    rt.state.warn_lost("Filtros não salvos", false);
    assert_eq!(notice(&rt), said("Filtros não salvos", true));
    assert!(rt.state.toast_done());
    assert_eq!(notice(&rt), said("2 cards → sem responsável", false));
}

#[test]
fn one_card_copied_is_said_in_the_singular() {
    let mut rt = demo();
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    rt.state.toggle_mark(TOP);
    rt.state.bulk_copy(false, &mut Tx::default());
    assert_eq!(toast(&rt).as_deref(), Some("1 chave copiada"));
    rt.state.bulk_copy(true, &mut Tx::default());
    assert_eq!(toast(&rt).as_deref(), Some("1 link copiado"));
}

#[test]
fn one_card_marked_is_said_in_the_singular() {
    let mut rt = demo();
    rt.state.toggle_mark(TOP);
    rt.invalidate();
    rt.frame(TICK);
    let bar = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("bulk-bar") && !e.exiting).expect("bulk bar");
    assert_eq!(bar.label.as_deref(), Some("Ações para 1 card marcado"));
    // Each menu of the bar, open, is named for the one card.
    for (key, said) in [("s", "Mover 1 card para"), ("a", "Responsável de 1 card")] {
        typed(&mut rt, key);
        advance(&mut rt, 0.5);
        let labels: Vec<String> = rt.elements().into_iter().filter(|e| !e.exiting).filter_map(|e| e.label).collect();
        assert!(labels.iter().any(|l| l == said), "{said:?} not in {labels:?}");
        rt.state.menu = None;
        rt.invalidate();
        advance(&mut rt, 0.5);
    }
}
