//! The impediment flag set and taken off from here: `!`, the card's menus, the detail's chip and
//! the marked cards.

use super::*;

fn flagged(rt: &Runtime<App>, key: &str) -> bool {
    shown(rt, key).is_flagged()
}

fn click(rt: &mut Runtime<App>, element: &str) {
    let (x, y) = rt.find(element).unwrap_or_else(|| panic!("{element} should be visible"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(TICK);
}

#[test]
fn bang_takes_the_flag_off_at_once_and_a_refusal_puts_it_back() {
    let mut rt = demo();
    assert!(flagged(&rt, TOP), "the demo's open card is flagged");
    typed(&mut rt, "!");
    assert!(!flagged(&rt, TOP), "shown at once");
    assert!(rt.state.pending_change(TOP).is_some());
    deliver(&mut rt, changed(TOP, Err("sem permissão")));
    assert!(flagged(&rt, TOP), "refused: back as it was");
    assert_eq!(notice(&rt).map(|(_, error)| error), Some(true));
}

#[test]
fn bang_flags_an_unflagged_card_and_jiras_reading_settles_it() {
    let mut rt = demo();
    let key = rt.state.visible_keys().into_iter().find(|k| !flagged(&rt, k)).expect("an unflagged card");
    reselect(&mut rt, &key);
    typed(&mut rt, "!");
    assert!(flagged(&rt, &key));
    deliver(&mut rt, changed(&key, Ok(())));
    let change = rt.state.pending_change(&key).expect("pending until the refetch");
    // A reading made before the change landed still shows the flag (ours, on top).
    assert!(flagged(&rt, &key));
    let mut fresh = detail_or_card(&rt, &key);
    fresh.card.flagged = Some(true);
    fresh.card.updated_ms += 1_000;
    deliver(&mut rt, refetch(fresh, change));
    assert_eq!(rt.state.pending_change(&key), None);
    assert!(flagged(&rt, &key));
}

/// The detail of `key` the window has, else one of its card.
fn detail_or_card(rt: &Runtime<App>, key: &str) -> Detail {
    rt.state.details.get(key).cloned().unwrap_or_else(|| jbb_core::test_support::detail(shown(rt, key)))
}

#[test]
fn the_detail_s_flag_chip_takes_the_flag_off() {
    let mut rt = demo();
    click(&mut rt, "flag-chip");
    assert!(!flagged(&rt, TOP));
    assert!(rt.find("flag-chip").is_none(), "no flag, no chip");
}

#[test]
fn the_card_s_menu_offers_what_the_flag_isnt() {
    let mut rt = demo();
    let key = TOP.to_owned();
    let (x, y) = rt.find(&format!("row-{key}")).expect("its row");
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(TICK);
    click(&mut rt, "ctx-flag");
    assert!(!flagged(&rt, &key));
    assert_eq!(rt.state.menu, None);
}

#[test]
fn marked_cards_are_flagged_together_skipping_those_already_so_and_bang_unflags_them_all() {
    let mut rt = demo();
    super::bulk::marked(&mut rt, 3);
    let keys = rt.state.marked_keys();
    let already = keys.iter().filter(|k| flagged(&rt, k)).count();
    assert!(already > 0 && already < 3, "the demo has some flagged among them");
    typed(&mut rt, "!");
    assert!(keys.iter().all(|k| flagged(&rt, k)), "shown at once");
    for k in keys.iter().filter(|k| rt.state.pending_change(k).is_some()).cloned().collect::<Vec<_>>() {
        deliver(&mut rt, changed(&k, Ok(())));
    }
    let n = 3 - already;
    let skipped = if already == 1 { "1 já estava assim".to_owned() } else { format!("{already} já estavam assim") };
    assert_eq!(notice(&rt), said(&format!("{} com impedimento. {skipped}", crate::state::bulk::cards(n)), false));

    // All flagged now: `!` takes them off, once the refetches settle what's pending.
    for k in &keys {
        if let Some(change) = rt.state.pending_change(k) {
            let mut fresh = detail_or_card(&rt, k);
            fresh.card.flagged = Some(true);
            fresh.card.updated_ms += 1_000;
            deliver(&mut rt, refetch(fresh, change));
        }
    }
    assert!(rt.state.bulk_all_flagged());
    typed(&mut rt, "!");
    assert!(keys.iter().all(|k| !flagged(&rt, k)));
}
