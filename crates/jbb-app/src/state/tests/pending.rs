//! Changes of ours (a status, an assignee, a walk "Avançar até") shown at once, on top of every
//! reading, until Jira's word on them: a refusal, or the refetch sent for them.

use super::*;

#[test]
fn a_refused_change_puts_the_card_back() {
    let mut rt = demo();
    let before = assignee(&rt, TOP);
    assert!(before.is_some());
    rt.state.assign(None);
    assert_eq!(assignee(&rt, TOP), None, "shown at once");
    assert!(card_in_lists(&rt, TOP).iter().all(|c| c.assignee.is_none()), "in the lists too");
    // A second change waits for the first.
    rt.state.take_it();
    assert_eq!(assignee(&rt, TOP), None);
    deliver(&mut rt, changed(TOP, Err("sem permissão")));
    assert_eq!(assignee(&rt, TOP), before);
    assert!(card_in_lists(&rt, TOP).iter().all(|c| c.assignee == before), "lists too");
    assert_eq!(rt.state.pending_change(TOP), None);
}

#[test]
fn an_accepted_change_stays_until_the_fresh_card_arrives() {
    let mut rt = demo();
    let change = unassigned_confirmed(&mut rt);
    // The cache answers first, with the card as it was before the change.
    let stale = detail(&rt, TOP);
    let mut before = stale.clone();
    before.card.assignee = rt.state.me.clone();
    deliver(&mut rt, from_cache(before));
    assert_eq!(assignee(&rt, TOP), None);
    // Then Jira, with the change in it.
    let mut fresh = stale;
    fresh.card.updated_ms += 1_000;
    fresh.card.assignee = None;
    deliver(&mut rt, refetch(fresh, change));
    assert_eq!(assignee(&rt, TOP), None);
    assert_eq!(rt.state.pending_change(TOP), None, "settled");
    rt.state.take_it(); // nothing pending any more
    assert!(assignee(&rt, TOP).is_some());
}

#[test]
fn a_failed_refetch_keeps_the_change_until_it_answers() {
    let mut rt = demo();
    let change = unassigned_confirmed(&mut rt);
    deliver(&mut rt, refetch_failed(TOP, change));
    // A copy of the version before the change can't undo it.
    let mut stale = detail(&rt, TOP);
    stale.card.assignee = rt.state.me.clone();
    deliver(&mut rt, from_cache(stale.clone()));
    assert_eq!(assignee(&rt, TOP), None);
    // Nor a newer one that may have left before the move.
    stale.card.updated_ms += 1_000;
    deliver(&mut rt, from_jira(stale.clone()));
    assert_eq!(assignee(&rt, TOP), None);
    // It holds nothing back, and the next refresh asks again: that answer is Jira's word.
    assert_eq!(rt.state.pending_change(TOP), Some(change));
    rt.state.refresh();
    stale.card.updated_ms += 1_000;
    deliver(&mut rt, refetch(stale, change));
    assert!(assignee(&rt, TOP).is_some());
    assert_eq!(rt.state.pending_change(TOP), None);
}

#[test]
fn a_failed_walk_leaves_an_earlier_change_alone() {
    let mut rt = demo();
    let change = unassigned_confirmed(&mut rt);
    deliver(&mut rt, refetch_failed(TOP, change));
    rt.state.advance(TOP, board(1), "Concluído".into());
    assert!(rt.state.advancing.contains(TOP), "walking");
    deliver(&mut rt, changed(TOP, Err("sem caminho")));
    assert_eq!(assignee(&rt, TOP), None);
    assert_eq!(rt.state.pending_change(TOP), Some(change));
}

#[test]
fn a_refused_change_falls_back_to_the_confirmed_one_under_it() {
    let mut rt = demo();
    let change = unassigned_confirmed(&mut rt);
    deliver(&mut rt, refetch_failed(TOP, change));
    rt.state.take_it();
    assert_eq!(assignee(&rt, TOP), rt.state.me, "the second one shown on top");
    deliver(&mut rt, changed(TOP, Err("recusado")));
    assert_eq!(assignee(&rt, TOP), None);
    assert_eq!(rt.state.pending_change(TOP), Some(change));
}

#[test]
fn the_refetch_of_a_change_under_another_settles_it() {
    let mut rt = demo();
    let first = unassigned_confirmed(&mut rt);
    rt.state.take_it(); // on top of the first, its refetch not back yet
    // The first one's refetch: Jira already has it, and a status someone else set since.
    let mut fresh = detail(&rt, TOP);
    fresh.card.updated_ms += 1_000;
    fresh.card.assignee = None;
    fresh.card.status.name = "Homologação".into();
    deliver(&mut rt, refetch(fresh, first));
    assert!(assignee(&rt, TOP).is_some(), "the second one still on top");
    deliver(&mut rt, changed(TOP, Err("recusado")));
    let c = shown(&rt, TOP);
    assert_eq!((c.status.name.as_str(), c.assignee.is_none()), ("Homologação", true));
    assert_eq!(rt.state.pending_change(TOP), None);
}

#[test]
fn only_the_field_changed_stays_on_top_of_a_newer_reading() {
    let mut rt = demo();
    unassigned_confirmed(&mut rt);
    // A newer reading that left before the move: someone else's status, the old assignee.
    let mut other = detail(&rt, TOP);
    other.card.updated_ms += 1_000;
    other.card.assignee = rt.state.me.clone();
    other.card.status.name = "Homologação".into();
    deliver(&mut rt, from_jira(other));
    let c = shown(&rt, TOP);
    assert_eq!((c.status.name.as_str(), c.assignee.is_none()), ("Homologação", true));
    assert!(card_in_lists(&rt, TOP).iter().all(|c| c.status.name == "Homologação" && c.assignee.is_none()));
}

#[test]
fn a_reading_with_our_changes_in_settles_none_of_them() {
    let mut rt = demo();
    moved_confirmed(&mut rt, "Homologação");
    unassigned_confirmed(&mut rt);
    // A reading from before both (old status) happens to show nobody assigned.
    let mut old = detail(&rt, TOP);
    old.card.updated_ms += 1_000;
    old.card.assignee = None;
    deliver(&mut rt, from_jira(old));
    let c = shown(&rt, TOP);
    assert_eq!((c.status.name.as_str(), c.assignee.is_none()), ("Homologação", true));
    assert!(rt.state.pending_change(TOP).is_some(), "only a refetch settles them");
}

#[test]
fn the_refetch_of_the_top_change_settles_those_under_it() {
    let mut rt = demo();
    moved_confirmed(&mut rt, "Homologação");
    let assign = unassigned_confirmed(&mut rt);
    // A reading with the assignment in comes first: it may have left before it, settles nothing.
    let mut early = detail(&rt, TOP);
    early.card.updated_ms += 1_000;
    early.card.assignee = None;
    deliver(&mut rt, from_jira(early.clone()));
    assert_eq!(status_name(&rt, TOP).as_deref(), Some("Homologação"));
    // Then that refetch: read after both changes, it's Jira's word on the move too.
    early.card.updated_ms += 1_000;
    early.card.status.name = "Concluído".into();
    early.card.status.id = "t-Concluído".into();
    deliver(&mut rt, refetch(early, assign));
    assert_eq!(status_name(&rt, TOP).as_deref(), Some("Concluído"));
    assert_eq!(rt.state.pending_change(TOP), None);
}

#[test]
fn a_walk_lets_go_of_an_earlier_status_change_and_keeps_the_rest() {
    let mut rt = demo();
    let mut read = shown(&rt, TOP).status;
    read.name = "Lido no Jira".into();
    moved_confirmed(&mut rt, "Homologação");
    let assign = unassigned_confirmed(&mut rt);
    rt.state.advance(TOP, board(1), "Concluído".into());
    rt.state.engine.emit(Ev::Walked { key: TOP.into(), status: Some(read), issue: String::new() });
    deliver(&mut rt, changed(TOP, Err("parou")));
    let c = shown(&rt, TOP);
    assert_eq!((c.status.name.as_str(), c.assignee.is_none()), ("Lido no Jira", true));
    // Both on top, as one chain, until the walk's refetch.
    assert!(rt.state.pending_change(TOP).is_some_and(|id| id > assign));
}

#[test]
fn a_walk_that_read_nothing_leaves_our_changes_alone() {
    let mut rt = demo();
    let change = moved_confirmed(&mut rt, "Homologação");
    rt.state.advance(TOP, board(1), "Concluído".into());
    rt.state.engine.emit(Ev::Walked { key: TOP.into(), status: None, issue: String::new() });
    deliver(&mut rt, changed(TOP, Err("board")));
    assert_eq!(status_name(&rt, TOP).as_deref(), Some("Homologação"));
    assert_eq!(rt.state.pending_change(TOP), Some(change));
}

#[test]
fn a_walk_shows_the_status_it_read_even_with_nothing_of_ours_pending() {
    let mut rt = demo();
    let read = Status { id: "t-Concluído".into(), name: "Concluído".into(), ..shown(&rt, TOP).status };
    rt.state.advance(TOP, board(1), "Concluído".into());
    rt.state.engine.emit(Ev::Walked { key: TOP.into(), status: Some(read), issue: String::new() });
    deliver(&mut rt, Ev::Changed { key: TOP.into(), change: Change::Card, what: "ok".into(), result: Ok(()) });
    assert_eq!(status_name(&rt, TOP).as_deref(), Some("Concluído"));
    assert!(card_in_lists(&rt, TOP).iter().all(|c| c.status.name == "Concluído"));
}

#[test]
fn a_reading_never_renames_our_status_before_its_refetch() {
    let mut rt = demo();
    moved_confirmed(&mut rt, "Homologação");
    let mut old = detail(&rt, TOP);
    old.card.status.id = "t-Homologação".into();
    old.card.status.name = "Nome antigo".into();
    deliver(&mut rt, from_cache(old));
    assert_eq!(status_name(&rt, TOP).as_deref(), Some("Homologação"));
}

#[test]
fn a_newer_card_without_our_change_never_settles_it() {
    let mut rt = demo();
    let change = unassigned_confirmed(&mut rt);
    // A list that left before the change brings someone else's later edit, still assigned.
    let mut other = detail(&rt, TOP);
    other.card.updated_ms += 1_000;
    other.card.assignee = rt.state.me.clone();
    deliver(&mut rt, from_jira(other.clone()));
    assert_eq!(assignee(&rt, TOP), None, "ours stays on top");
    // A refetch sent for another change (a comment) settles nothing.
    other.card.updated_ms += 1_000;
    deliver(&mut rt, refetch(other.clone(), 0));
    assert_eq!(assignee(&rt, TOP), None);
    // This change's own refetch is the truth, whatever it says.
    other.card.updated_ms += 1_000;
    assert_eq!(rt.state.pending_change(TOP), Some(change), "still pending");
    deliver(&mut rt, refetch(other, change));
    assert!(assignee(&rt, TOP).is_some());
    assert!(card_in_lists(&rt, TOP).iter().all(|c| c.assignee.is_some()));
}
