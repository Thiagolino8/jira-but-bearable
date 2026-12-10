//! The inbox as it runs: triage keys and undo, cards that change in the window, and when Jira is
//! read again.

use jbb_core::inbox::{self, Band, Signal};

use super::*;
use crate::engine::InboxData;
use crate::state::{INBOX, Menu, Row};
use crate::testing::{NOW, detail_of, set_clock};

#[test]
fn inbox_band_header_hides_cards_and_keeps_its_count() {
    let mut rt = inbox();
    let before = rt.state.visible_keys();
    let count = rt.state.inbox.bands.now.len();
    let (x, y) = rt.find("band-Now").expect("Agora heading");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(TICK);

    assert!(!visible(&rt, "PAG-1209"));
    assert!(rt.state.rows.contains(&Row::Band(Band::Now, count)));
    assert_eq!(rt.state.visible_keys().len(), before.len() - count);
    typed(&mut rt, " ");
    assert_eq!(rt.state.visible_keys(), before);
}

/// The band of the inbox's card `key` (the demo's inbox has the keys' numbers as issue ids).
fn band(rt: &Runtime<App>, key: &str) -> Option<Band> {
    rt.state.inbox.bands.band_of(key.trim_start_matches("PAG-"))
}

/// The inbox's copy of `key`, with its issue id.
fn in_inbox(rt: &Runtime<App>, key: &str) -> Card {
    rt.state.lists[INBOX].cards.iter().find(|c| c.key == key).cloned().unwrap_or_else(|| panic!("{key} in the inbox"))
}

fn visible(rt: &Runtime<App>, key: &str) -> bool {
    rt.state.visible_keys().iter().any(|k| k == key)
}

#[test]
fn a_triaged_card_leaves_the_inbox_and_comes_back_with_undo() {
    let mut rt = inbox();
    assert_eq!(rt.state.selected.as_deref(), Some(TOP));
    assert_eq!(band(&rt, TOP), Some(Band::Now));
    typed(&mut rt, "e");
    assert_eq!(band(&rt, TOP), None);
    assert!(!visible(&rt, TOP));
    assert_eq!(rt.state.selected.as_deref(), Some("PAG-1226"), "the next row takes the selection");
    typed(&mut rt, "m");
    assert_eq!(band(&rt, "PAG-1226"), None);
    typed(&mut rt, "u");
    assert_eq!(band(&rt, "PAG-1226"), Some(Band::Next));
    assert_eq!(rt.state.selected.as_deref(), Some("PAG-1226"));
    typed(&mut rt, "u");
    assert_eq!(band(&rt, TOP), Some(Band::Now));
    assert_eq!(rt.state.selected.as_deref(), Some(TOP), "the card undone is selected again");
}

#[test]
fn z_opens_the_snooze_menu_only_for_a_card_of_the_inbox() {
    let mut rt = inbox();
    typed(&mut rt, "z");
    assert_eq!(rt.state.menu, Some(Menu::Snooze));
    press(&mut rt, Key::Escape, Mods::default());
    go_to(&mut rt, "mine");
    typed(&mut rt, "z");
    assert_eq!(rt.state.menu, None);
}

#[test]
fn triage_keys_do_nothing_outside_the_inbox() {
    let mut rt = inbox();
    go_to(&mut rt, "mine");
    assert_eq!(rt.state.selected.as_deref(), Some(TOP), "a card of the inbox, selected elsewhere");
    typed(&mut rt, "em");
    assert_eq!(band(&rt, TOP), Some(Band::Now));
}

#[test]
fn a_card_that_moved_to_another_key_is_still_triaged() {
    let mut rt = inbox();
    // Jira answers for it under its new key.
    let mut moved = detail_of(in_inbox(&rt, TOP));
    moved.card.key = "OPS-7".into();
    moved.card.updated_ms += 1;
    deliver(&mut rt, answer(TOP, moved.clone(), false, Need::Show));
    assert!(visible(&rt, "OPS-7") && !visible(&rt, TOP));
    assert_eq!(rt.state.selected.as_deref(), Some("OPS-7"), "the selection follows the issue");
    assert!(rt.state.can_triage());
    typed(&mut rt, "e");
    assert_eq!(band(&rt, TOP), None);
    assert!(!visible(&rt, "OPS-7") && !visible(&rt, TOP));
    // A newer version under the new key, hidden as it is: found by its id, it comes back.
    moved.card.updated_ms += 1;
    deliver(&mut rt, from_jira(moved));
    assert!(band(&rt, TOP).is_some(), "changed since it was seen");
    assert!(visible(&rt, "OPS-7"));
}

#[test]
fn a_card_done_here_stays_while_selected_and_leaves_at_the_next_move() {
    // The next move: a step to another row, or another list and back.
    for (keys, selected) in [("k", Some("PAG-1209")), ("21", None)] {
        let mut rt = inbox();
        let mut done = detail_of(in_inbox(&rt, TOP));
        done.card.status = Status { id: "done".into(), name: "Concluído".into(), category: Category::Done };
        done.card.updated_ms += 1;
        deliver(&mut rt, from_jira(done));
        assert!(band(&rt, TOP).is_some(), "selected: it stays");
        typed(&mut rt, keys);
        assert!(rt.state.in_inbox());
        assert_eq!(band(&rt, TOP), None, "after {keys:?}");
        if let Some(s) = selected {
            assert_eq!(rt.state.selected.as_deref(), Some(s));
        }
    }
}

#[test]
fn a_card_changed_in_the_window_is_scored_again() {
    let mut rt = inbox();
    // Why it's there: a correction, its priority named and counted while it's high.
    let correction = |rt: &Runtime<App>| rt.state.inbox.scored["1214"].0.reasons.iter().find(|r| r.signal == Signal::Correction).map(|r| (r.text.clone(), r.points)).expect("a correction");
    let (before, points) = correction(&rt);
    assert!(before.ends_with(" · Highest"), "{before}");
    let mut low = detail_of(in_inbox(&rt, TOP));
    low.card.priority = Some("Low".into());
    low.card.updated_ms += 1;
    deliver(&mut rt, from_jira(low));
    let (after, lower) = correction(&rt);
    assert_eq!(after, before.trim_end_matches(" · Highest"), "scored as the window shows it");
    assert!(lower < points, "{lower} < {points}");
}

#[test]
fn a_card_back_in_its_column_before_a_reading_has_no_time_there() {
    let mut rt = inbox();
    let column = |rt: &Runtime<App>| rt.state.inbox.scored["1209"].0.has(Signal::Column);
    assert!(column(&rt));
    let mut d = detail_of(in_inbox(&rt, "PAG-1209"));
    let back = d.card.status.clone();
    d.card.status.id = "elsewhere".into();
    d.card.updated_ms += 1;
    deliver(&mut rt, from_jira(d.clone()));
    assert!(!column(&rt), "out of the column");
    d.card.status = back;
    d.card.updated_ms += 1;
    deliver(&mut rt, from_jira(d));
    assert!(!column(&rt), "back in it: its time there starts over, unknown until a reading");
}

#[test]
fn tab_opens_the_band_that_can_wait() {
    let mut rt = inbox();
    assert!(rt.state.rows.iter().any(|r| matches!(r, Row::Band(Band::Later, _))), "the band is there, closed");
    assert!(!visible(&rt, "PAG-1230"));
    press(&mut rt, Key::Tab, Mods::default());
    assert!(visible(&rt, "PAG-1230"));
    press(&mut rt, Key::Tab, Mods::default());
    assert!(!visible(&rt, "PAG-1230"));
}

#[test]
fn the_extra_attention_button_reveals_the_cards_in_next() {
    let mut rt = runtime_with_size(scene_inbox, (1320.0, 460.0));
    let rows = (1..=9)
        .map(|i| inbox::Row {
            card: Card { id: i.to_string(), ..crate::testing::card(&format!("PAG-{i}")) },
            facts: inbox::Facts { corrects: vec!["PAG-100".into()], flagged: true, ..inbox::Facts::default() },
            found: Vec::new(),
            partial: false,
        })
        .collect();
    let req = rt.state.inbox.req();
    deliver(&mut rt, Ev::Inbox { req, data: Ok(Box::new(InboxData { rows, ..InboxData::default() })), cached: false });
    let selected = rt.state.selected.clone();
    rt.update(|s, _| s.toggle_band(Band::Next));
    assert!(!rt.state.inbox.band_open(Band::Next));
    rt.update(|_, tx| tx.scroll_into_view("inbox-more"));
    rt.frame(TICK);
    let on_screen = |rt: &Runtime<App>, key: &str| rt.elements().iter().any(|el| el.key.as_deref() == Some(key) && el.visible[3] > 0.0);
    assert!(!on_screen(&rt, "row-PAG-8"));
    let (x, y) = rt.find("inbox-more").expect("the extra attention button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    advance(&mut rt, 1.0);
    assert!(rt.state.inbox.band_open(Band::Next));
    assert!(on_screen(&rt, "row-PAG-8"));
    assert!(on_screen(&rt, "row-PAG-9"));
    assert_eq!(rt.state.selected, selected);
}

#[test]
fn a_card_shown_whole_is_read_and_moves_only_at_the_next_step() {
    let mut rt = inbox();
    assert!(rt.state.inbox.scored["1209"].0.has(Signal::Comment));
    typed(&mut rt, "k");
    assert_eq!(rt.state.selected.as_deref(), Some("PAG-1209"));
    // Its detail with every comment there is (none): read whole once drawn.
    let whole = detail_of(shown(&rt, "PAG-1209"));
    deliver(&mut rt, from_jira(whole));
    rt.state.frame_drawn(); // headless: no window draws, so as one would
    rt.frame(TICK);
    assert!(!rt.state.inbox.scored["1209"].0.has(Signal::Comment), "read: no new comment");
    assert_eq!(band(&rt, "PAG-1209"), Some(Band::Now), "kept where it was while selected");
    typed(&mut rt, "j");
    assert_eq!(band(&rt, "PAG-1209"), Some(Band::Next));
}

#[test]
fn an_older_reading_of_the_inbox_is_dropped() {
    let mut rt = inbox();
    let old = rt.state.inbox.req();
    rt.state.refresh();
    assert!(rt.state.inbox.req() > old);
    let empty = |req, cached| Ev::Inbox { req, data: Ok(Box::default()), cached };
    deliver(&mut rt, empty(old, false));
    assert!(band(&rt, "PAG-1209").is_some(), "an answer to an earlier request");
    deliver(&mut rt, empty(old, true));
    assert!(band(&rt, "PAG-1209").is_some(), "the cache after Jira");
    let req = rt.state.inbox.req();
    deliver(&mut rt, empty(req, false));
    assert_eq!(band(&rt, "PAG-1209"), None, "the latest request's answer is taken");
}

#[test]
fn an_unfinished_reading_is_resumed_soon() {
    // Cut short by the budget: read again in a minute; else in five.
    for (unfinished, wait) in [(true, 60_000), (false, 300_000)] {
        let mut rt = inbox();
        let req = rt.state.inbox.req();
        let data = InboxData { unfinished, ..InboxData::default() };
        deliver(&mut rt, Ev::Inbox { req, data: Ok(Box::new(data)), cached: false });
        set_clock(NOW + wait - 1);
        rt.frame(TICK);
        assert_eq!(rt.state.inbox.req(), req, "not yet ({unfinished})");
        set_clock(NOW + wait);
        rt.frame(TICK);
        assert_eq!(rt.state.inbox.req(), req + 1, "read again {wait} ms after ({unfinished})");
    }
}

#[test]
fn a_card_picked_on_the_board_with_its_pane_closed_keeps_its_comments_unread() {
    let mut rt = inbox();
    assert!(rt.state.inbox.scored["1209"].0.has(Signal::Comment));
    go_to(&mut rt, "mine");
    no_boards(&mut rt);
    typed(&mut rt, "v");
    assert!(rt.state.on_board() && !rt.state.board_detail);
    rt.update(|s, tx| s.board_select("PAG-1209", true, tx));
    rt.frame(TICK);
    assert!(rt.find("detail-scroll").is_none());
    let mut d = detail_of(shown(&rt, "PAG-1209"));
    d.card.id = "1209".into();
    deliver(&mut rt, from_jira(d));
    rt.state.frame_drawn();
    rt.frame(TICK);
    assert!(rt.state.inbox.scored["1209"].0.has(Signal::Comment), "read without being shown");
}
