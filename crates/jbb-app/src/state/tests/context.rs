//! Right-clicks: the menu of what was clicked, its items doing what their keys do.

use super::*;
use crate::shell::scene_board;
use crate::state::{Menu, Target};

fn right_click(rt: &mut Runtime<App>, element: &str) {
    let (x, y) = rt.find(element).unwrap_or_else(|| panic!("{element} should be visible"));
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(TICK);
}

fn click(rt: &mut Runtime<App>, element: &str) {
    let (x, y) = rt.find(element).unwrap_or_else(|| panic!("{element} should be visible"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(TICK);
}

fn target(rt: &Runtime<App>) -> Option<Target> {
    match &rt.state.menu {
        Some(Menu::Context(t, _)) => Some(t.clone()),
        _ => None,
    }
}

#[test]
fn right_clicking_a_row_opens_it_with_its_menu() {
    let mut rt = demo();
    let key = rt.state.visible_keys()[2].clone();
    right_click(&mut rt, &format!("row-{key}"));
    assert_eq!(rt.state.selected.as_deref(), Some(key.as_str()), "the card the menu acts on is the open one");
    assert!(matches!(target(&rt), Some(Target::Card { key: k, .. }) if k == key));

    click(&mut rt, "ctx-copy-key");
    assert_eq!(rt.state.menu, None);
    assert_eq!(toast(&rt), Some(format!("{key} copiado")));

    right_click(&mut rt, &format!("row-{key}"));
    click(&mut rt, "ctx-status");
    assert_eq!(rt.state.menu, Some(Menu::Status), "the card's status menu takes the context menu's place");
}

#[test]
fn right_clicking_a_marked_card_acts_on_all_the_marked() {
    let mut rt = demo();
    let keys = rt.state.visible_keys();
    rt.state.select(&keys[0], false, &mut Tx::default());
    typed(&mut rt, "xx");
    let open = rt.state.selected.clone();
    right_click(&mut rt, &format!("row-{}", keys[1]));
    assert_eq!(rt.state.selected, open, "the open card stays");
    assert!(rt.find("ctx-bulk-status").is_some(), "the actions on all of them");

    click(&mut rt, "ctx-unmark-all");
    assert!(!rt.state.bulk_on());
    assert_eq!(rt.state.menu, None);
}

#[test]
fn right_clicking_a_card_on_the_board_selects_it_without_its_panel() {
    let mut rt = runtime(scene_board);
    let key = rt.state.cards().iter().find(|c| rt.state.selected.as_deref() != Some(c.key.as_str())).map(|c| c.key.clone()).expect("another card");
    right_click(&mut rt, &format!("bcard-{key}"));
    assert_eq!(rt.state.selected.as_deref(), Some(key.as_str()));
    assert!(!rt.state.board_detail);

    click(&mut rt, "ctx-open");
    assert!(rt.state.board_detail, "Abrir opens the panel");
    assert_eq!(rt.state.menu, None);
}

#[test]
fn a_list_of_the_sidebar_opens_as_a_board_from_its_menu() {
    let mut rt = demo();
    right_click(&mut rt, "nav-sprint");
    assert_eq!(target(&rt), Some(Target::View("sprint".into())));
    assert_eq!(rt.state.current, "mine", "the menu alone opens nothing");

    click(&mut rt, "ctx-view-as");
    assert_eq!(rt.state.current, "sprint");
    assert!(rt.state.on_board());
}

#[test]
fn the_menu_key_and_shift_f10_open_the_open_cards_menu_under_it() {
    let mut rt = demo();
    for mods in [Mods::default(), Mods { shift: true, ..Mods::default() }] {
        let key = if mods.shift { Key::Function(10) } else { Key::ContextMenu };
        press(&mut rt, key, mods);
        assert!(matches!(&rt.state.menu, Some(Menu::Context(Target::Card { key, .. }, None)) if *key == TOP));
        assert!(rt.find("ctx-status").is_some());
        press(&mut rt, Key::Escape, Mods::default());
        assert_eq!(rt.state.menu, None);
        advance(&mut rt, 1.0); // past the keys a closed menu drops
    }
}

#[test]
fn the_menu_key_on_a_focused_card_of_the_board_opens_its_own_menu() {
    let mut rt = runtime(scene_board);
    let key = rt.state.selected.clone().expect("a card selected");
    click(&mut rt, &format!("bcard-{key}"));
    press(&mut rt, Key::ContextMenu, Mods::default());
    // Rune's way, at the focused card: a point given (the global key opens with none).
    assert!(matches!(&rt.state.menu, Some(Menu::Context(Target::Card { key: k, .. }, Some(_))) if *k == key));
}
