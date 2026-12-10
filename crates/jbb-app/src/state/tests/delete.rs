//! Deleting a card: only once confirmed, by its id, with the subtasks shown.

use super::*;
use crate::engine::Cmd;
use crate::testing::detail_of;

const ISSUE: &str = "10001";

/// The demo with [`TOP`] read from Jira as [`ISSUE`] and open, its subtasks `subtasks` (key, id).
fn read_with(subtasks: &[(&str, &str)]) -> Runtime<App> {
    let mut rt = demo();
    let mut read = detail(&rt, TOP);
    read.card.id = ISSUE.into();
    read.embedded_ids = subtasks.iter().map(|(k, id)| ((*k).to_owned(), (*id).to_owned())).collect();
    deliver(&mut rt, from_jira(read));
    reselect(&mut rt, TOP);
    rt
}

/// The deletions sent, by issue.
fn deletes(rt: &Runtime<App>) -> Vec<String> {
    let mut out = Vec::new();
    rt.state.engine.waits(|c| {
        if let Cmd::Delete { issue, .. } = c {
            out.push(issue.clone());
        }
        false
    });
    out
}

fn deleted(result: Result<(), &str>) -> Ev {
    Ev::Deleted { key: TOP.into(), issue: ISSUE.into(), result: result.map_err(str::to_owned) }
}

#[test]
fn a_card_goes_only_once_confirmed_by_its_id_and_leaves_the_window() {
    let mut rt = read_with(&[]);
    rt.state.ask_delete(TOP);
    assert!(rt.state.deleting.is_some());
    press(&mut rt, Key::Escape, Mods::default());
    assert!(rt.state.deleting.is_none(), "Escape keeps the card");
    rt.state.ask_delete(TOP);
    rt.state.confirm_delete();
    rt.state.confirm_delete();
    assert_eq!(deletes(&rt), [ISSUE], "once, by id");
    press(&mut rt, Key::Escape, Mods::default());
    assert!(rt.state.deleting.is_some(), "on its way: stays until Jira answers");
    deliver(&mut rt, deleted(Ok(())));
    assert!(rt.state.deleting.is_none());
    assert_eq!(rt.state.selected, None);
    assert!(rt.state.card(TOP).is_none());
    assert!(rt.state.lists.values().all(|l| l.cards.iter().all(|c| c.key != TOP)));
    assert_eq!(notice(&rt), said(&format!("{TOP} excluído"), false));
}

#[test]
fn a_refused_deletion_stays_asked_with_why() {
    let mut rt = read_with(&[]);
    rt.state.ask_delete(TOP);
    rt.state.confirm_delete();
    deliver(&mut rt, deleted(Err("Você não tem permissão para excluir")));
    let d = rt.state.deleting.as_ref().expect("still asked");
    assert!(!d.sent);
    assert_eq!(d.problem.as_deref(), Some("Você não tem permissão para excluir"));
    assert!(rt.state.card(TOP).is_some(), "nothing taken out");
}

#[test]
fn a_card_not_read_from_jira_yet_isnt_deleted_by_its_key() {
    let mut rt = demo();
    rt.state.ask_delete(TOP);
    assert!(rt.state.deleting.is_none());
    assert!(notice(&rt).is_some_and(|(_, error)| error));
}

#[test]
fn the_subtasks_it_has_are_named_and_never_sent() {
    let mut rt = read_with(&[("PAG-2", "20"), ("PAG-3", "30")]);
    rt.state.ask_delete(TOP);
    let named = rt.state.delete_subtasks();
    assert!(["PAG-2", "PAG-3"].iter().all(|k| named.iter().any(|n| n == k)), "{named:?}");
    rt.state.confirm_delete();
    assert_eq!(deletes(&rt), [ISSUE], "the card alone: Jira refuses it while they're there");
}

#[test]
fn what_went_leaves_by_id_and_another_issue_under_its_old_key_stays() {
    let mut rt = read_with(&[]);
    // A stale copy of the card under another key, which names another issue in the window now.
    let other_key = rt.state.lists["mine"].cards[1].key.clone();
    let mut other = rt.state.card(&other_key).cloned().expect("another card");
    other.id = "30".into();
    deliver(&mut rt, from_jira(detail_of(other)));
    let stale = Card { key: other_key.clone(), ..rt.state.card(TOP).cloned().expect("the card") };
    rt.state.seen.push(stale);
    rt.state.ask_delete(TOP);
    rt.state.confirm_delete();
    deliver(&mut rt, deleted(Ok(())));
    assert!(rt.state.seen.iter().all(|c| c.id != ISSUE));
    assert_eq!(rt.state.card(&other_key).map(|c| c.id.as_str()), Some("30"), "the other issue stays");
    // A reading from before, answered late, doesn't bring it back.
    let mut late = detail(&rt, &other_key);
    late.card = Card { key: TOP.into(), id: ISSUE.into(), ..late.card };
    deliver(&mut rt, from_jira(late));
    assert!(rt.state.card(TOP).is_none());
}

/// How many times Jira (not the cache) was asked for `key`'s detail again.
fn reads_again(rt: &Runtime<App>, key: &str) -> usize {
    let mut n = 0;
    rt.state.engine.waits(|c| {
        n += usize::from(matches!(c, Cmd::Detail { key: k, need: Need::Refetch(_), .. } if k == key));
        false
    });
    n
}

/// The demo with [`TOP`] read as issue `20` and open, and another card read as its parent `10`
/// with `child` among its children. The parent's key.
fn parent_of(rt: &mut Runtime<App>, child: impl Fn(&Card) -> Card) -> (String, Detail) {
    let mut sub = detail(rt, TOP);
    sub.card.id = "20".into();
    deliver(rt, from_jira(sub.clone()));
    let key = rt.state.lists["mine"].cards[1].key.clone();
    let mut parent = detail_of(rt.state.card(&key).cloned().expect("another card"));
    parent.card.id = "10".into();
    parent.children = vec![child(&sub.card)];
    parent.full_children = 1;
    deliver(rt, from_jira(parent.clone()));
    reselect(rt, TOP);
    rt.state.ask_delete(TOP);
    rt.state.confirm_delete();
    deliver(rt, Ev::Deleted { key: TOP.into(), issue: "20".into(), result: Ok(()) });
    (key, parent)
}

#[test]
fn a_deleted_subtask_leaves_its_parent_s_children() {
    let mut rt = demo();
    let (key, _) = parent_of(&mut rt, Card::clone);
    let d = &rt.state.details[&key];
    assert!(d.children.is_empty() && d.full_children == 0);
    assert_eq!(reads_again(&rt, &key), 1);
    // "Abertos aqui" read from disk late, with it: left out.
    let gone = Card { key: TOP.into(), id: "20".into(), ..d.card.clone() };
    deliver(&mut rt, Ev::Seen(vec![gone]));
    assert!(rt.state.seen.iter().all(|c| c.id != "20"));
}

#[test]
fn a_copy_without_an_id_under_its_key_proves_nothing_and_is_read_again() {
    let mut rt = demo();
    // The parent's copy of it read before ids were kept: maybe another issue by now.
    let (key, mut parent) = parent_of(&mut rt, |c| Card { id: String::new(), ..c.clone() });
    assert_eq!(rt.state.details[&key].children.len(), 1, "not taken out on a key alone");
    assert_eq!(reads_again(&rt, &key), 1, "Jira says");
    parent.children.clear();
    parent.full_children = 0;
    parent.card.updated_ms += 1_000;
    parent.children_read_ms += 1_000; // a later search of them
    deliver(&mut rt, from_jira(parent));
    assert!(rt.state.details[&key].children.is_empty());
    // The cache's copy of the parent from before, answering a prefetch late: read again too.
    let mut cached = detail_of(rt.state.card(&key).cloned().expect("the parent"));
    cached.children = vec![Card { key: TOP.into(), id: String::new(), ..cached.card.clone() }];
    cached.full_children = 1;
    deliver(&mut rt, Ev::Detail { key: key.clone(), detail: Ok(Box::new(cached)), cached: true, need: Need::Prefetch, read: None });
    assert_eq!(reads_again(&rt, &key), 2, "Jira says, not the cache");
    // Nor is a copy of "Abertos aqui" without an id under the key.
    let other = Card { key: TOP.into(), id: String::new(), ..rt.state.lists["mine"].cards[2].clone() };
    deliver(&mut rt, Ev::Seen(vec![other]));
    assert!(rt.state.seen.iter().any(|c| c.key == TOP));
}

#[test]
fn a_dialog_of_another_account_closes_with_it() {
    let mut rt = read_with(&[]);
    rt.state.ask_delete(TOP);
    rt.state.reset_account();
    assert!(rt.state.deleting.is_none());
    rt.state.confirm_delete();
    assert!(deletes(&rt).is_empty());
}

#[test]
fn ctrl_n_does_not_open_a_new_card_behind_the_delete_dialog() {
    let mut rt = read_with(&[]);
    rt.state.ask_delete(TOP);
    rt.invalidate();
    rt.frame(TICK);
    assert!(rt.state.deleting.is_some());
    press(&mut rt, Key::Command('n'), ctrl());
    assert!(!rt.state.capture_open(), "a new card opened behind the dialog");
}
