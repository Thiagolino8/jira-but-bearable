//! A card is its issue, whatever key it goes by: "Abertos aqui", the selection and unsent
//! comments follow an issue to a new key, and another issue that takes a key replaces nothing.

use super::*;
use crate::testing::{self, detail_of};

/// Jira's reading of [`TOP`] as issue `id`, then [`TOP`] opened again in this session: its
/// detail as the window has it now.
fn opened_as(rt: &mut Runtime<App>, id: &str) -> Detail {
    let mut d = detail(rt, TOP);
    d.card.id = id.into();
    deliver(rt, from_jira(d));
    reselect(rt, TOP);
    let d = detail(rt, TOP);
    assert_eq!(d.card.id, id);
    d
}

/// `d` under `key`, `ms` newer.
fn moved(mut d: Detail, key: &str, ms: i64) -> Detail {
    d.card.key = key.into();
    d.card.updated_ms += ms;
    d
}

/// The first three cards of "Meus cards" opened, the first last: "Abertos aqui" in their order.
fn opened_three(rt: &mut Runtime<App>) -> Vec<String> {
    let keys: Vec<String> = rt.state.lists["mine"].cards.iter().take(3).map(|c| c.key.clone()).collect();
    for k in keys.iter().rev() {
        reselect(rt, k);
    }
    assert_eq!(seen_keys(rt)[..3], keys[..]);
    keys
}

#[test]
fn each_card_keeps_its_own_draft() {
    let mut rt = demo();
    rt.state.composer = rune::TextEdit::new("rascunho do 1214");
    typed(&mut rt, "j");
    assert_eq!(rt.state.selected.as_deref(), Some("PAG-1209"));
    assert_eq!(rt.state.composer.text, "");
    typed(&mut rt, "k");
    assert_eq!(rt.state.composer.text, "rascunho do 1214");
}

#[test]
fn a_late_list_of_openings_keeps_the_ones_opened_since_on_top() {
    let mut rt = demo();
    let cards: Vec<Card> = rt.state.lists["mine"].cards.iter().take(2).cloned().collect();
    // Opened in this session (again: the cache has it further down).
    reselect(&mut rt, &cards[1].key);
    let first = cards[1].key.clone();
    // The cache's list: an opening of the earlier session, then the older ones.
    let extra = Card { key: "PAG-9999".into(), ..cards[0].clone() };
    deliver(&mut rt, Ev::Seen(vec![extra.clone(), cards[0].clone(), cards[1].clone()]));
    assert_eq!(seen_keys(&rt), [first.as_str(), "PAG-9999", cards[0].key.as_str()]);
    // A later reading (the boot found a card the cache lacked): the part from disk is
    // replaced, in its order; the opening of this session stays on top.
    deliver(&mut rt, Ev::Seen(vec![cards[0].clone(), extra]));
    assert_eq!(seen_keys(&rt), [first.as_str(), cards[0].key.as_str(), "PAG-9999"]);
}

#[test]
fn a_card_opened_by_its_old_key_follows_it_to_the_new_one() {
    let mut rt = demo();
    reselect(&mut rt, "PAG-77"); // a key the window has no card under
    let mut d = detail_of(testing::card("OPS-77"));
    d.card.id = "777".into();
    deliver(&mut rt, answer("PAG-77", d, false, Need::Show));
    assert_eq!(rt.state.selected.as_deref(), Some("OPS-77"));
    assert_eq!(seen_keys(&rt).first().map(String::as_str), Some("OPS-77"));
    // The same issue read again under its new key, and under its old one: one entry.
    let new = rt.state.seen[0].clone();
    let old = Card { key: "PAG-77".into(), ..new.clone() };
    deliver(&mut rt, Ev::Seen(vec![new, old]));
    assert_eq!(rt.state.seen.iter().filter(|c| c.id == "777").count(), 1);
}

#[test]
fn another_issue_taking_a_key_opened_here_replaces_nothing_there() {
    let mut rt = demo();
    let a = opened_as(&mut rt, "101").card;
    go_to(&mut rt, "seen"); // "Abertos aqui" on screen
    // Another issue got the key since, read later.
    let mut b = moved(detail(&rt, TOP), TOP, 60_000);
    b.card.id = "202".into();
    b.card.summary = "Outro issue".into();
    deliver(&mut rt, from_jira(b));
    // The disk's list, with the opened issue's copy under the key.
    deliver(&mut rt, Ev::Seen(vec![a]));
    assert_eq!(rt.state.seen.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["101"]);
    let list = &rt.state.lists["seen"].cards;
    assert!(list.iter().any(|c| c.id == "101") && list.iter().all(|c| c.id != "202"));
}

#[test]
fn a_click_on_a_row_whose_key_passed_on_opens_the_row_s_issue() {
    let mut rt = demo();
    let a = opened_as(&mut rt, "101").card;
    go_to(&mut rt, "seen");
    assert!(rt.state.lists["seen"].cards.iter().any(|c| c.id == "101"));
    // Another issue got the key since, read later.
    let mut b = moved(detail(&rt, TOP), TOP, 60_000);
    b.card.id = "202".into();
    deliver(&mut rt, from_jira(b));
    reselect(&mut rt, TOP);
    assert_ne!(rt.state.selected.as_deref(), Some(TOP), "the other issue under the key is never selected");
    assert_eq!(rt.state.seen.first().map(|c| c.id.as_str()), Some("101"));
    // Jira answers for it (asked by its id) under its new key: the selection follows it.
    let moved = moved(detail_of(a), "OPS-9", 120_000);
    deliver(&mut rt, answer(TOP, moved, false, Need::Show));
    assert_eq!(rt.state.selected.as_deref(), Some("OPS-9"));
    assert_eq!(rt.state.seen.iter().map(|c| (c.id.as_str(), c.key.as_str())).collect::<Vec<_>>(), [("101", "OPS-9")]);
}

#[test]
fn a_change_refused_after_another_issue_took_the_key_leaves_ours_off_it() {
    let mut rt = demo();
    opened_as(&mut rt, "101");
    unassigned_confirmed(&mut rt);
    let to = Status { id: "t-rev".into(), name: "Revisão".into(), category: Category::InProgress };
    rt.state.transition(&Transition { id: "31".into(), name: "Para revisão".into(), to });
    // Another issue got the key since, read before the refusal.
    let mut b = moved(detail(&rt, TOP), TOP, 60_000);
    b.card.id = "202".into();
    b.card.summary = "Outro issue".into();
    assert!(b.card.assignee.is_some(), "Jira has someone on it");
    deliver(&mut rt, from_jira(b.clone()));
    deliver(&mut rt, changed(TOP, Err("sem permissão")));
    assert_eq!(rt.state.card(TOP), Some(&b.card), "the other issue as Jira has it");
    assert!(rt.state.pending_change(TOP).is_none(), "nothing of ours over the other issue");
}

#[test]
fn a_late_reading_from_before_a_move_never_brings_the_old_key_back() {
    let mut rt = demo();
    let read = opened_as(&mut rt, "301");
    let ops = moved(read.clone(), "OPS-5", 60_000);
    deliver(&mut rt, from_jira(ops.clone()));
    let shown = |rt: &Runtime<App>| rt.state.seen.iter().map(|c| (c.id.clone(), c.key.clone())).collect::<Vec<_>>();
    let after = [("301".to_owned(), "OPS-5".to_owned())];
    assert_eq!(shown(&rt), after);
    // The disk's list, read before the move, arrives late; then the same version again.
    deliver(&mut rt, Ev::Seen(vec![read.card]));
    assert_eq!(shown(&rt), after);
    deliver(&mut rt, Ev::Seen(vec![ops.card]));
    assert_eq!(shown(&rt), after);
}

#[test]
fn an_unsent_comment_follows_its_card_to_a_new_key() {
    let mut rt = demo();
    let read = opened_as(&mut rt, "301");
    rt.state.drafts.insert(TOP.into(), "rascunho".into()); // kept by key, its id unknown then
    deliver(&mut rt, from_jira(moved(read, "OPS-5", 60_000)));
    rt.state.select("OPS-5", false, &mut Tx::default());
    assert_eq!(rt.state.composer.text, "rascunho");
}

#[test]
fn a_card_opened_by_its_new_key_before_the_window_knew_it_moved_takes_its_draft_and_place() {
    let mut rt = demo();
    // Opened in order: the card (with a comment left unsent), another, then the card again by
    // its new key, typed before the window knew it moved.
    let read = opened_as(&mut rt, "301");
    reselect(&mut rt, "PAG-1209");
    rt.state.drafts.insert(TOP.into(), "rascunho".into());
    rt.state.select("OPS-5", false, &mut Tx::default());
    rt.state.composer = rune::TextEdit::new("novo");
    deliver(&mut rt, from_jira(moved(read, "OPS-5", 60_000)));
    assert_eq!(rt.state.composer.text, "rascunho\n\nnovo");
    assert_eq!(seen_keys(&rt), ["OPS-5", "PAG-1209"]);
}

#[test]
fn an_unsent_comment_is_kept_by_issue_whatever_its_key_or_the_history() {
    let mut rt = demo();
    let read = opened_as(&mut rt, "301");
    rt.state.composer = rune::TextEdit::new("rascunho");
    rt.state.select("PAG-1209", false, &mut Tx::default());
    // Out of "Abertos aqui" by now (past the 30 kept), then moved.
    rt.state.seen.clear();
    deliver(&mut rt, answer("OPS-5", moved(read, "OPS-5", 60_000), false, Need::Prefetch));
    rt.state.select("OPS-5", false, &mut Tx::default());
    assert_eq!(rt.state.composer.text, "rascunho");
}

#[test]
fn a_comment_kept_by_id_reaches_a_card_opened_by_a_key_the_window_did_not_know() {
    let mut rt = demo();
    rt.state.drafts.insert("#301".into(), "rascunho".into());
    reselect(&mut rt, "OPS-5");
    rt.state.composer = rune::TextEdit::new("novo");
    deliver(&mut rt, from_jira(detail_of(Card { id: "301".into(), ..testing::card("OPS-5") })));
    assert_eq!(rt.state.composer.text, "rascunho\n\nnovo");
}

#[test]
fn a_comment_kept_by_id_reaches_a_card_opened_by_an_alias_the_window_did_not_know() {
    let mut rt = demo();
    rt.state.drafts.insert("#301".into(), "rascunho".into());
    reselect(&mut rt, "OLD-9");
    rt.state.composer = rune::TextEdit::new("novo");
    let read = detail_of(Card { id: "301".into(), ..testing::card("OPS-5") });
    deliver(&mut rt, answer("OLD-9", read, false, Need::Show));
    assert_eq!(rt.state.selected.as_deref(), Some("OPS-5"));
    assert_eq!(rt.state.composer.text, "rascunho\n\nnovo");
    rt.state.select("PAG-1209", false, &mut Tx::default());
    assert_eq!(rt.state.drafts.get("#301").map(String::as_str), Some("rascunho\n\nnovo"));
}

#[test]
fn a_comment_kept_by_id_joins_when_a_list_first_tells_the_selected_card_s_id() {
    let mut rt = demo();
    let card = Card { id: "301".into(), ..testing::card("OPS-5") };
    rt.state.drafts.insert("#301".into(), "rascunho".into());
    // Left with nothing typed before any reading told which issue it is: the kept one stays.
    reselect(&mut rt, "OPS-5");
    rt.state.select("PAG-1209", false, &mut Tx::default());
    assert_eq!(rt.state.drafts.get("#301").map(String::as_str), Some("rascunho"));
    rt.state.select("OPS-5", false, &mut Tx::default());
    rt.state.composer = rune::TextEdit::new("novo");
    deliver(&mut rt, Ev::Seen(vec![card]));
    assert_eq!(rt.state.composer.text, "rascunho\n\nnovo");
    rt.state.select("PAG-1209", false, &mut Tx::default());
    assert_eq!(rt.state.drafts.get("#301").map(String::as_str), Some("rascunho\n\nnovo"));
}

#[test]
fn a_card_opened_from_the_panel_goes_by_the_id_the_panel_knows() {
    let mut rt = demo();
    rt.state.drafts.insert("#909".into(), "rascunho".into());
    rt.state.open_issue("OPS-9", "909", &mut Tx::default());
    assert_eq!(rt.state.selected.as_deref(), Some("OPS-9"));
    assert_eq!(rt.state.composer.text, "rascunho");
}

#[test]
fn a_card_opened_before_the_window_had_it_is_kept_as_opened_once_a_list_tells_it() {
    let mut rt = demo();
    reselect(&mut rt, "OPS-5"); // a key the window has no card under
    let req = rt.state.lists["mine"].req;
    let mut cards = rt.state.lists["mine"].cards.clone();
    cards.push(Card { id: "301".into(), ..testing::card("OPS-5") });
    list_answer(&mut rt, "mine", req, cards);
    // Its detail never comes (a timeout) and another card is opened: the first one stays.
    rt.state.select("PAG-1209", false, &mut Tx::default());
    assert_eq!(seen_keys(&rt)[..2], ["PAG-1209", "OPS-5"]);
}

#[test]
fn a_comment_sent_under_an_old_key_is_one_send_for_the_issue_and_clears_only_itself() {
    let mut rt = demo();
    let read = opened_as(&mut rt, "301");
    rt.state.composer = rune::TextEdit::new("olá");
    rt.state.send_comment(&mut Tx::default());
    // Jira answers the old key under the new one: the selection follows, the send stays.
    deliver(&mut rt, answer(TOP, moved(read, "OPS-5", 60_000), false, Need::Show));
    assert_eq!(rt.state.selected.as_deref(), Some("OPS-5"));
    assert!(rt.state.is_sending("OPS-5"));
    deliver(&mut rt, Ev::Changed { key: TOP.into(), change: Change::Comment(Some(Made { id: "c-1".into(), at_ms: 0 })), what: String::new(), result: Ok(()) });
    assert!(!rt.state.is_sending("OPS-5"));
    assert_eq!(rt.state.composer.text, "");
}

#[test]
fn an_unsent_comment_survives_reopening_its_card_by_the_old_key() {
    let mut rt = demo();
    let read = opened_as(&mut rt, "301");
    rt.state.selected = None;
    rt.state.drafts.insert(TOP.into(), "rascunho".into()); // kept by key, its id unknown then
    let ops = moved(read, "OPS-5", 60_000);
    deliver(&mut rt, from_jira(ops.clone()));
    // Opened again by the old key (an alias in Jira): Jira answers under the new one.
    rt.state.select(TOP, false, &mut Tx::default());
    deliver(&mut rt, answer(TOP, ops, false, Need::Show));
    assert_eq!(rt.state.selected.as_deref(), Some("OPS-5"));
    assert_eq!(rt.state.composer.text, "rascunho");
    rt.state.select("PAG-1209", false, &mut Tx::default());
    assert_eq!(rt.state.drafts.get("#301").map(String::as_str), Some("rascunho"));
}

#[test]
fn a_card_opened_before_it_arrived_goes_under_the_ones_opened_since() {
    let mut rt = demo();
    open_by_palette(&mut rt, "pag-9999");
    open_by_palette(&mut rt, "pag-1214");
    deliver(&mut rt, from_jira(detail_of(testing::card("PAG-9999"))));
    assert_eq!(seen_keys(&rt)[..2], ["PAG-1214", "PAG-9999"]);
}

#[test]
fn a_card_opened_shows_in_the_open_list_of_openings() {
    let mut rt = demo();
    go_to(&mut rt, "seen");
    let listed = |rt: &Runtime<App>| rt.state.lists["seen"].cards.iter().any(|c| c.key == "PAG-1209");
    assert!(!listed(&rt));
    open_by_palette(&mut rt, "pag-1209");
    assert!(listed(&rt));
}

#[test]
fn j_walks_the_list_of_openings_without_reordering_it() {
    let mut rt = demo();
    let keys = opened_three(&mut rt);
    go_to(&mut rt, "seen");
    assert_eq!(rt.state.selected.as_deref(), Some(keys[0].as_str()));
    let mut walked = Vec::new();
    for _ in 0..2 {
        typed(&mut rt, "j");
        walked.push(rt.state.selected.clone().unwrap_or_default());
    }
    assert_eq!(walked, keys[1..]);
}

#[test]
fn the_list_of_openings_on_screen_keeps_its_order_when_the_cache_answers() {
    let mut rt = demo();
    opened_three(&mut rt);
    go_to(&mut rt, "seen");
    typed(&mut rt, "j");
    let listed = |rt: &Runtime<App>| rt.state.lists["seen"].cards.iter().map(|c| c.key.clone()).collect::<Vec<_>>();
    let shown = listed(&rt);
    deliver(&mut rt, Ev::Seen(Vec::new()));
    assert_eq!(listed(&rt), shown);
    // What left `seen` (past 30) leaves the list on screen too.
    rt.state.seen.pop();
    deliver(&mut rt, Ev::Seen(Vec::new()));
    assert_eq!(listed(&rt).len(), shown.len() - 1);
}

#[test]
fn a_right_click_on_a_row_whose_key_passed_on_opens_the_menu_of_the_row_s_issue() {
    use crate::state::{Menu, Target};
    let mut rt = demo();
    let a = opened_as(&mut rt, "101").card;
    let mut b = moved(detail(&rt, TOP), TOP, 60_000);
    b.card.id = "202".into();
    deliver(&mut rt, from_jira(b));
    rt.state.selected = None;
    rt.state.open_context(Target::Card { key: TOP.into(), id: "101".into() }, None, &mut Tx::default());
    assert_eq!(rt.state.menu, None, "no menu over the other issue under the key");
    deliver(&mut rt, answer(TOP, moved(detail_of(a), "OPS-9", 120_000), false, Need::Show));
    assert_eq!(rt.state.selected.as_deref(), Some("OPS-9"));
    assert_eq!(rt.state.menu, Some(Menu::Context(Target::Card { key: "OPS-9".into(), id: "101".into() }, None)));
}

#[test]
fn a_right_click_on_the_open_cards_row_after_its_key_passed_on_looks_for_the_row_s_issue() {
    use crate::state::{Menu, Target};
    let mut rt = demo();
    let a = opened_as(&mut rt, "101").card;
    let mut b = moved(detail(&rt, TOP), TOP, 60_000);
    b.card.id = "202".into();
    deliver(&mut rt, from_jira(b));
    assert_eq!(rt.state.selected.as_deref(), Some(TOP), "the key stays open, another issue under it");
    rt.state.open_context(Target::Card { key: TOP.into(), id: "101".into() }, None, &mut Tx::default());
    assert_eq!(rt.state.menu, None);
    deliver(&mut rt, answer(TOP, moved(detail_of(a), "OPS-9", 120_000), false, Need::Show));
    assert_eq!(rt.state.menu, Some(Menu::Context(Target::Card { key: "OPS-9".into(), id: "101".into() }, None)));
}

#[test]
fn a_menu_opened_meanwhile_keeps_its_place_when_the_right_clicked_card_is_found() {
    use crate::state::{Menu, Target};
    let mut rt = demo();
    let a = opened_as(&mut rt, "101").card;
    let mut b = moved(detail(&rt, TOP), TOP, 60_000);
    b.card.id = "202".into();
    deliver(&mut rt, from_jira(b));
    rt.state.selected = None;
    rt.state.open_context(Target::Card { key: TOP.into(), id: "101".into() }, None, &mut Tx::default());
    rt.state.open_context(Target::View("sprint".into()), None, &mut Tx::default());
    rt.frame(TICK);
    deliver(&mut rt, answer(TOP, moved(detail_of(a), "OPS-9", 120_000), false, Need::Show));
    assert_eq!(rt.state.selected.as_deref(), Some("OPS-9"));
    assert_eq!(rt.state.menu, Some(Menu::Context(Target::View("sprint".into()), None)), "the menu opened since stays, no card menu over it");
}

#[test]
fn a_right_click_on_the_board_after_the_open_cards_key_passed_on_looks_for_the_card_s_issue() {
    use crate::state::{Menu, Target};
    let mut rt = demo();
    let a = opened_as(&mut rt, "101").card;
    typed(&mut rt, "v");
    assert!(rt.state.on_board());
    let mut b = moved(detail(&rt, TOP), TOP, 60_000);
    b.card.id = "202".into();
    deliver(&mut rt, from_jira(b));
    rt.state.open_context(Target::Card { key: TOP.into(), id: "101".into() }, None, &mut Tx::default());
    assert_eq!(rt.state.menu, None);
    deliver(&mut rt, answer(TOP, moved(detail_of(a), "OPS-9", 120_000), false, Need::Show));
    assert_eq!(rt.state.menu, Some(Menu::Context(Target::Card { key: "OPS-9".into(), id: "101".into() }, None)));
}

#[test]
fn a_bulk_menu_open_meanwhile_stays_while_its_cards_stay_marked() {
    use crate::state::{Menu, Target};
    let mut rt = demo();
    let a = opened_as(&mut rt, "101").card;
    let mut b = moved(detail(&rt, TOP), TOP, 60_000);
    b.card.id = "202".into();
    deliver(&mut rt, from_jira(b));
    rt.state.selected = None;
    rt.state.open_context(Target::Card { key: TOP.into(), id: "101".into() }, None, &mut Tx::default());
    let others: Vec<String> = rt.state.visible_keys().into_iter().filter(|k| k != TOP).take(2).collect();
    others.iter().for_each(|k| rt.state.toggle_mark(k));
    rt.state.open_bulk_menu(Menu::BulkStatus);
    rt.frame(TICK);
    deliver(&mut rt, answer(TOP, moved(detail_of(a), "OPS-9", 120_000), false, Need::Show));
    assert_eq!(rt.state.selected.as_deref(), Some("OPS-9"));
    assert!(rt.state.bulk_on());
    assert_eq!(rt.state.menu, Some(Menu::BulkStatus));
}
