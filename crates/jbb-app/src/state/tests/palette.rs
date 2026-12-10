//! The palette (Ctrl K): a key typed opens it, cards found by the cache and by Jira, each shown
//! as the window has it now, and ":" for a JQL search.

use std::collections::HashSet;

use super::*;
use crate::state::PaletteItem;
use crate::testing;

/// The keys of the cards the palette offers, in order.
fn offered(rt: &Runtime<App>) -> Vec<String> {
    rt.state
        .palette_items(false)
        .into_iter()
        .filter_map(|i| match i {
            PaletteItem::Card(c) => Some(c.key),
            _ => None,
        })
        .collect()
}

fn seq(rt: &Runtime<App>) -> u64 {
    rt.state.palette.as_ref().map(|p| p.seq).expect("the palette open")
}

#[test]
fn the_palette_opens_a_typed_key() {
    let mut rt = demo();
    palette(&mut rt, "pag-1198");
    assert!(rt.state.palette.is_some());
    press(&mut rt, Key::Enter, Mods::default());
    assert!(rt.state.palette.is_none());
    assert_eq!(rt.state.selected.as_deref(), Some("PAG-1198"));
}

#[test]
fn the_palette_shows_a_newer_card_the_cache_found() {
    let mut rt = demo();
    palette(&mut rt, "pi");
    let mut newer = shown(&rt, TOP);
    newer.updated_ms += 1_000;
    newer.summary = "Pix com título novo".into();
    let seq = seq(&rt);
    deliver(&mut rt, Ev::Local { seq, cards: vec![newer] });
    let summary = rt.state.palette_items(false).into_iter().find_map(|i| match i {
        PaletteItem::Card(c) if c.key == TOP => Some(c.summary),
        _ => None,
    });
    assert_eq!(summary.as_deref(), Some("Pix com título novo"));
    assert_eq!(shown(&rt, TOP).summary, "Pix com título novo");
}

#[test]
fn the_palette_keeps_previous_cards_visible_until_the_current_search_finishes() {
    let mut rt = demo();
    palette(&mut rt, "pix");
    let local = testing::card("PAG-1");
    let remote = testing::card("PAG-2");
    let first = seq(&rt);
    deliver(&mut rt, Ev::Local { seq: first, cards: vec![local.clone()] });
    deliver(&mut rt, Ev::Remote { seq: first, cards: Ok(vec![remote]) });

    typed(&mut rt, "zz");
    advance(&mut rt, 0.25);
    assert!(offered(&rt).is_empty(), "awaiting the current query");
    let (x, y) = rt.find("pal-card-PAG-1").expect("the previous cache match is still visible");
    assert!(rt.presented("pal-card-PAG-1").is_some_and(|(_, o)| o < 0.9));
    assert!(rt.find("pal-card-PAG-2").is_some());
    assert!(rt.find("pal-skeleton").is_none());
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    advance(&mut rt, TICK);
    assert!(rt.state.palette.as_ref().is_some_and(|p| p.input.focused), "clicking a previous result keeps the search input focused");

    let seq = seq(&rt);
    deliver(&mut rt, Ev::Local { seq, cards: vec![local] });
    assert_eq!(offered(&rt), ["PAG-1"]);
    advance(&mut rt, 0.25);
    // The cache's match, selectable, faded while Jira is still asked.
    let cached = rt.presented("pal-card-PAG-1");
    assert!(cached.is_some_and(|(_, o)| (o - crate::ui::pending::STALE).abs() < 0.01), "cached card presentation: {cached:?}");
    assert!(matches!(rt.state.palette_items(true).as_slice(), [PaletteItem::Card(_), PaletteItem::Previous(c)] if c.key == "PAG-2"));
    deliver(&mut rt, Ev::Remote { seq: first, cards: Ok(Vec::new()) });
    assert!(rt.find("pal-card-PAG-2").is_some(), "an old response cannot end the current search");

    deliver(&mut rt, Ev::Remote { seq, cards: Ok(Vec::new()) });
    assert!(rt.find("pal-card-PAG-2").is_none());
    assert_eq!(offered(&rt), ["PAG-1"]);
    advance(&mut rt, 0.25);
    let fresh = rt.presented("pal-card-PAG-1");
    assert!(fresh.is_some_and(|(_, o)| o > 0.99), "fresh card presentation: {fresh:?}");
}

#[test]
fn the_palette_keeps_keyboard_focus_during_search_with_a_draft() {
    let mut rt = demo();
    press(&mut rt, Key::Command('n'), ctrl());
    typed(&mut rt, "Meu rascunho");

    palette(&mut rt, "pix");
    let first = seq(&rt);
    advance(&mut rt, 0.3);
    assert!(rt.state.palette.as_ref().is_some_and(|p| p.remote_sent && p.remote_pending));
    typed(&mut rt, " e");
    deliver(&mut rt, Ev::Remote { seq: first, cards: Ok(vec![testing::card("PAG-1")]) });
    assert!(rt.state.palette.as_ref().is_some_and(|p| p.remote_pending && p.remote.is_empty()));
    typed(&mut rt, "storno");
    let p = rt.state.palette.as_ref().expect("the palette open");
    assert_eq!(p.input.text, "pix estorno");
    assert!(p.input.focused);

    press(&mut rt, Key::Escape, Mods::default());
    assert!(rt.state.palette.is_none() && rt.state.capture_open());
    typed(&mut rt, " de teste");
    let draft = rt.state.capture.as_ref().expect("the draft");
    assert_eq!(draft.texts["summary"].text, "Meu rascunho de teste");
}

#[test]
fn the_palette_keeps_room_for_what_only_jira_found() {
    let mut rt = demo();
    palette(&mut rt, "zz");
    let cards = |from: u32, n: u32| (from..from + n).map(|i| testing::card(&format!("ZZ-{i}"))).collect::<Vec<_>>();
    let local = cards(1, 40);
    // Twenty from Jira, the first of them also in the cache's.
    let mut remote = vec![local[0].clone()];
    remote.extend(cards(101, 19));
    let seq = seq(&rt);
    rt.state.engine.emit(Ev::Local { seq, cards: local.clone() });
    deliver(&mut rt, Ev::Remote { seq, cards: Ok(remote) });
    let from_cache: HashSet<String> = local.into_iter().map(|c| c.key).collect();
    let shown = offered(&rt);
    let cached = shown.iter().filter(|k| from_cache.contains(*k)).count();
    assert_eq!((shown.len(), cached), (40, 25), "40 at most, 15 of them only Jira's");
    assert_eq!(shown.iter().collect::<HashSet<_>>().len(), shown.len(), "each card once: {shown:?}");
}

#[test]
fn a_bare_colon_offers_nothing() {
    let mut rt = demo();
    palette(&mut rt, ":");
    assert!(rt.state.palette_items(false).is_empty());
    typed(&mut rt, "x");
    assert!(matches!(rt.state.palette_items(false)[..], [PaletteItem::Jql(ref q)] if q == "x"));
}

#[test]
fn a_short_query_says_it_searches_till_the_cache_answers() {
    let mut rt = demo();
    palette(&mut rt, "zz");
    let p = rt.state.palette.as_ref().expect("palette open");
    assert!(p.local_seq != p.seq, "the cache's answer on its way");
    assert!(rt.find("palette-busy").is_some(), "no sign of the search");
    assert!(rt.find("pal-empty").is_none(), "\"Continue digitando…\" before the cache answered");
}

#[test]
fn enter_opens_the_item_lit_after_the_palette_s_items_shrank() {
    let mut rt = demo();
    let f1 = jbb_core::model::Filter { id: "1".into(), name: "Filtro A".into(), jql: "project = PAG".into() };
    let f2 = jbb_core::model::Filter { id: "2".into(), name: "Filtro B".into(), jql: "project = OPS".into() };
    deliver(&mut rt, Ev::Filters(vec![f1, f2]));
    press(&mut rt, Key::Command('k'), ctrl());
    let total = rt.state.palette_items(false).len();
    for _ in 0..total {
        press(&mut rt, Key::Down, Mods::default());
    }
    assert_eq!(rt.state.palette.as_ref().unwrap().sel, total - 1);
    deliver(&mut rt, Ev::Filters(Vec::new()));
    assert!(rt.state.palette_items(false).len() < total);
    press(&mut rt, Key::Enter, Mods::default());
    assert!(rt.state.palette.is_none(), "Enter did nothing");
}
