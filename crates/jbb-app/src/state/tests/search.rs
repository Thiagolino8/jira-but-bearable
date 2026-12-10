//! Searches: the project scope the lists run in, the ids of cards changed here that the next
//! searches read as they are, and the JQL search of the palette.

use super::*;
use crate::testing::detail_of;

#[test]
fn the_latest_scope_applies_even_from_a_stale_answer() {
    let mut rt = demo();
    let req = rt.state.lists["mine"].req;
    let jql = rt.state.view("mine").map(|v| v.jql.clone()).unwrap_or_default();
    let answer = |req, rev, p: &str| Ev::List { id: "mine".into(), jql: jql.clone(), req, cards: Ok(vec![]), projects: Some((rev, vec![p.to_owned()])) };
    // A refresh superseded by another still rescoped the cache: the window follows.
    rt.state.engine.emit(answer(req.wrapping_sub(1), 5, "NOVO"));
    deliver(&mut rt, answer(req, 4, "VELHO"));
    assert_eq!(rt.state.projects, ["NOVO"]);
    assert!(rt.state.view("sprint").is_some_and(|v| v.jql.contains("NOVO")));
    // The old project's sprint stays, as another query's, till the new one answers.
    let sprint = &rt.state.lists["sprint"];
    assert!(!sprint.cards.is_empty() && sprint.loading && sprint.fetched_ms == 0 && sprint.jql.contains("NOVO"));
    rt.state.open_view("sprint", &mut Tx::default());
    assert!(rt.state.showing_previous_query());
    // A failure takes it away, and its card with it: it was never this query's answer.
    let old = rt.state.lists["sprint"].cards[0].key.clone();
    rt.state.selected = Some(old);
    rt.state.composer = rune::TextEdit::new("um comentário pela metade");
    let (jql, req) = (sprint_jql(&rt), rt.state.lists["sprint"].req);
    deliver(&mut rt, Ev::List { id: "sprint".into(), jql, req, cards: Err("fora do ar".into()), projects: None });
    assert!(rt.state.lists["sprint"].cards.is_empty());
    assert!(rt.state.selected.is_none(), "the old scope's card not left selected");
    assert!(rt.state.drafts.values().any(|d| d == "um comentário pela metade"), "its unsent comment kept for it");
}

#[test]
fn a_rescoped_list_selects_from_its_own_cards() {
    let mut rt = demo();
    let req = rt.state.lists["mine"].req;
    let jql = rt.state.view("mine").map(|v| v.jql.clone()).unwrap_or_default();
    deliver(&mut rt, Ev::List { id: "mine".into(), jql, req, cards: Ok(vec![]), projects: Some((5, vec!["NOVO".into()])) });
    rt.state.open_view("sprint", &mut Tx::default());
    assert!(rt.state.showing_previous_query());
    let mut cards = rt.state.lists["sprint"].cards.clone();
    rt.state.selected = Some(cards[0].key.clone());
    // The new scope's answer, without the card selected: its first card instead.
    let old = cards.remove(0).key;
    let (jql, req) = (sprint_jql(&rt), rt.state.lists["sprint"].req);
    deliver(&mut rt, Ev::List { id: "sprint".into(), jql, req, cards: Ok(cards), projects: None });
    assert!(!rt.state.showing_previous_query());
    assert_ne!(rt.state.selected.as_deref(), Some(old.as_str()));
    assert_eq!(rt.state.selected, rt.state.visible_keys().first().cloned());
}

fn sprint_jql(rt: &Runtime<App>) -> String {
    rt.state.view("sprint").map(|v| v.jql.clone()).unwrap_or_default()
}

fn card_changed(key: &str) -> Ev {
    changed(key, Ok(()))
}

fn reconciled(rt: &Runtime<App>) -> Vec<u64> {
    rt.state.lists[&rt.state.current].reconciled.clone()
}

#[test]
fn a_card_changed_here_is_read_as_it_is_by_the_next_searches() {
    let mut rt = demo();
    // Jira's reading of TOP, with its id.
    let mut d = detail(&rt, TOP);
    d.card.id = "10042".into();
    deliver(&mut rt, from_jira(d));
    assert!(rt.state.reconcile().is_empty(), "nothing changed here yet");
    deliver(&mut rt, card_changed(TOP));
    assert_eq!(rt.state.reconcile(), vec![10042]);
    // A card cached before ids were kept: its refetch brings the id, and the list asks again.
    let other = rt.state.cards().iter().find(|c| c.key != TOP).cloned().expect("another card");
    deliver(&mut rt, card_changed(&other.key));
    assert_eq!(rt.state.reconcile(), vec![10042]);
    let before = rt.state.lists[&rt.state.current].req;
    deliver(&mut rt, refetch(detail_of(Card { id: "10043".into(), updated_ms: other.updated_ms + 1_000, ..other.clone() }), 0));
    assert_eq!(rt.state.reconcile(), vec![10042, 10043]);
    assert!(rt.state.lists[&rt.state.current].req > before, "the open list asked again");
    // A walk reads the id of a card cached without one: in the first request already.
    let third = rt.state.cards().iter().find(|c| c.key != TOP && c.key != other.key).cloned().expect("a third card");
    rt.state.engine.emit(Ev::Walked { key: third.key.clone(), status: None, issue: "10044".into() });
    deliver(&mut rt, card_changed(&third.key));
    assert_eq!(reconciled(&rt), vec![10042, 10043, 10044]);
    // An id known in the same batch as another change: the list asked once, with it.
    deliver(&mut rt, card_changed(&other.key));
    let before = rt.state.lists[&rt.state.current].req;
    deliver(&mut rt, card_changed(TOP));
    assert_eq!(rt.state.lists[&rt.state.current].req, before + 1);
}

#[test]
fn an_embedded_child_gives_its_id_to_the_searches() {
    let mut rt = demo();
    let mut d = detail(&rt, TOP);
    let child = d.children[0].key.clone();
    deliver(&mut rt, card_changed(&child));
    assert!(rt.state.reconcile().is_empty());
    // Its parent's reading: the search for children failed, only the embedded copy has it.
    d.children[0].updated_ms = 0;
    d.children[0].id = "10077".into();
    d.full_children = 0;
    d.children_partial = true;
    deliver(&mut rt, from_jira(d));
    assert_eq!(rt.state.reconcile(), vec![10077]);
    // One the search left out (moved meanwhile) still gives the id its parent embedded.
    let gone = detail(&rt, TOP).children[1].key.clone();
    deliver(&mut rt, card_changed(&gone));
    let mut whole = detail(&rt, TOP);
    whole.children.retain(|c| c.key != gone);
    whole.children_partial = false;
    whole.embedded_ids = vec![(gone, "10078".into())];
    deliver(&mut rt, from_jira(whole));
    assert_eq!(rt.state.reconcile(), vec![10077, 10078]);
}

/// ":status = Revisão" searched from the palette, and Jira's answer: the cards of "Meus cards".
fn searched(rt: &mut Runtime<App>) -> Vec<Card> {
    palette(rt, ":status = Revisão");
    press(rt, Key::Enter, Mods::default());
    assert_eq!(rt.state.current, "search");
    let cards = rt.state.lists["mine"].cards.clone();
    let seq = rt.state.jql_seq();
    deliver(rt, Ev::Jql { seq, cards: Ok(cards.clone()) });
    cards
}

#[test]
fn a_refresh_asks_the_search_again_and_keeps_the_selection() {
    let mut rt = demo();
    let cards = searched(&mut rt);
    press(&mut rt, Key::Down, Mods::default());
    let chosen = rt.state.selected.clone();
    assert!(chosen.is_some());
    // A refresh (as after advancing a card) asks the same query again, as a new search.
    let before = rt.state.jql_seq();
    typed(&mut rt, "r");
    assert_eq!(rt.state.jql_seq(), before + 1);
    assert!(rt.state.lists["search"].loading);
    // Its results stay on screen meanwhile, faded: being read again.
    let stale = |o: f32| (o - crate::ui::pending::STALE).abs() < 0.05;
    advance(&mut rt, 0.25);
    let row = rt.presented(&format!("row-{}", cards[0].key));
    assert!(row.is_some_and(|(_, o)| stale(o)), "list row presentation: {row:?}");
    no_boards(&mut rt);
    typed(&mut rt, "v");
    advance(&mut rt, 0.25);
    let board_card = rt.presented(&format!("bcard-{}", cards[0].key));
    assert!(board_card.is_some_and(|(_, o)| stale(o)), "board card presentation: {board_card:?}");
    typed(&mut rt, "v");
    let seq = rt.state.jql_seq();
    deliver(&mut rt, Ev::Jql { seq, cards: Ok(cards.clone()) });
    assert_eq!(rt.state.selected, chosen, "the card stays selected");
    advance(&mut rt, 0.5);
    let row = rt.presented(&format!("row-{}", cards[0].key));
    assert!(row.is_some_and(|(_, o)| o > 0.99), "read again, in full: {row:?}");
}

#[test]
fn a_failed_search_says_so() {
    let mut rt = demo();
    let cards = searched(&mut rt);
    rt.state.refresh();
    let seq = rt.state.jql_seq();
    deliver(&mut rt, Ev::Jql { seq, cards: Err("rede".into()) });
    assert_eq!(notice(&rt), said("Não deu para buscar: rede", true));
    assert_eq!(rt.state.cards().len(), cards.len(), "the same query keeps its results");

    palette(&mut rt, ":status = Feito");
    press(&mut rt, Key::Enter, Mods::default());
    let seq = rt.state.jql_seq();
    deliver(&mut rt, Ev::Jql { seq, cards: Err("rede".into()) });
    assert!(rt.state.cards().is_empty(), "a failed new query drops the previous query's cards");
    assert!(rt.find("list-empty").is_some());
}

#[test]
fn a_card_changed_elsewhere_has_the_search_ask_again_once_back() {
    let mut rt = demo();
    searched(&mut rt);
    go_to(&mut rt, "mine");
    deliver(&mut rt, card_changed(TOP));
    let before = rt.state.jql_seq();
    // The search is the last list: one back from the first.
    typed(&mut rt, "1[");
    assert_eq!(rt.state.current, "search");
    assert_eq!(rt.state.jql_seq(), before + 1);
}

#[test]
fn a_new_query_asks_once_even_with_the_search_stale() {
    let mut rt = demo();
    let cards = searched(&mut rt);
    go_to(&mut rt, "mine");
    deliver(&mut rt, card_changed(TOP));
    rt.state.selected = None;
    let before = rt.state.jql_seq();
    palette(&mut rt, ":status = Feito");
    press(&mut rt, Key::Enter, Mods::default());
    assert_eq!(rt.state.current, "search");
    assert_eq!(rt.state.jql_seq(), before + 1);
    assert_eq!(rt.state.cards().len(), cards.len());
    assert!(rt.state.selected.is_none(), "the previous query's list doesn't take the selection");
    // Past the list's entrance: it comes in as a list of its own (see `pending::of_list`).
    advance(&mut rt, 0.5);
    let row = rt.presented(&format!("row-{}", cards[0].key));
    assert!(row.is_some_and(|(_, o)| (o - 0.55).abs() < 0.01), "list row presentation: {row:?}");
    assert!(rt.find("list-skeleton").is_none());
    no_boards(&mut rt);
    typed(&mut rt, "v");
    assert!(rt.state.selected.is_none(), "the previous query's board doesn't take the selection");
    advance(&mut rt, 0.25);
    let board_card = rt.presented(&format!("bcard-{}", cards[0].key));
    assert!(board_card.is_some_and(|(_, o)| (0.5..0.6).contains(&o)), "board card presentation: {board_card:?}");
    typed(&mut rt, "v");

    deliver(&mut rt, Ev::Jql { seq: before + 1, cards: Ok(Vec::new()) });
    assert!(rt.state.cards().is_empty());
    assert!(rt.find("list-empty").is_some());
}

#[test]
fn a_new_query_over_the_open_search_shows_the_last_one_s_cards_faded_from_its_first_frame() {
    let mut rt = demo();
    palette(&mut rt, ":status = Revisão");
    press(&mut rt, Key::Enter, Mods::default());
    assert_eq!(rt.state.current, "search");
    let cards = rt.state.lists["mine"].cards.clone();
    let seq = rt.state.jql_seq();
    deliver(&mut rt, Ev::Jql { seq, cards: Ok(cards.clone()) });
    advance(&mut rt, 1.0);
    let row = format!("row-{}", cards[0].key);
    assert_eq!(drawn(&rt, &row), Some(1.0));
    // Another query, from the search itself: the last one's cards under its title, faded at
    // once, never at full tone fading down as if they were its own.
    palette(&mut rt, ":status = Feito");
    press(&mut rt, Key::Enter, Mods::default());
    assert_eq!(rt.state.shown().cards, crate::state::ShownCards::Previous);
    assert_eq!(drawn(&rt, "list-sweep-run"), Some(1.0));
    let at = drawn(&rt, &row).expect("the last query's card");
    assert!((at - crate::ui::pending::STALE).abs() < 0.01, "another query's card at {at}, the frame the search starts");
}

#[test]
fn an_open_list_scoped_anew_shows_its_old_cards_faded_from_the_first_frame() {
    let mut rt = demo();
    go_to(&mut rt, "sprint");
    let cards = rt.state.lists["sprint"].cards.clone();
    let req = rt.state.lists["sprint"].req;
    let row = format!("row-{}", cards[0].key);
    list_answer(&mut rt, "sprint", req, cards);
    advance(&mut rt, 1.0);
    assert_eq!(drawn(&rt, &row), Some(1.0));
    let mine = &rt.state.lists["mine"];
    let ev = Ev::List { id: "mine".into(), jql: mine.jql.clone(), req: mine.req, cards: Ok(mine.cards.clone()), projects: Some((5, vec!["NOVO".into()])) };
    deliver(&mut rt, ev);
    assert_eq!(rt.state.shown().cards, crate::state::ShownCards::Previous);
    let at = drawn(&rt, &row).expect("the old scope's card");
    assert!((at - crate::ui::pending::STALE).abs() < 0.01, "the old scope's card at {at}, the frame the new one is asked for");
}
