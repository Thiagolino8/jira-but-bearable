//! Readings of a card arriving in any order, from Jira and from the cache: the newest version
//! wins everywhere, the cache never wins a tie, and the children are read by the latest search.

use super::*;
use crate::engine::Read;
use crate::testing::detail_of;

#[test]
fn an_older_detail_never_moves_the_lists_back() {
    let mut rt = demo();
    let now = detail(&rt, TOP);
    let mut old = now.clone();
    old.card.updated_ms -= 60_000;
    old.card.summary = "Título antigo".into();
    deliver(&mut rt, from_cache(old));
    assert!(card_in_lists(&rt, TOP).iter().all(|c| c.summary == now.card.summary));
    let kept = detail(&rt, TOP).card;
    assert_eq!((kept.summary, kept.updated_ms), (now.card.summary, now.card.updated_ms));
}

#[test]
fn the_newest_version_wins_whatever_order_answers_arrive_in() {
    let mut rt = demo();
    let v1 = detail(&rt, TOP);
    let at = |ms: i64, status: &str| {
        let mut d = v1.clone();
        d.card.updated_ms += ms;
        d.card.status.name = status.into();
        d
    };
    // A list brings v3; then a detail of v2 arrives late.
    let req = rt.state.lists["mine"].req;
    let v3 = at(3_000, "v3").card;
    let cards = mine_with(&rt, TOP, |c| *c = v3.clone());
    list_answer(&mut rt, "mine", req, cards);
    // The open panel's header and every other list follow the list that brought v3 at once.
    assert_eq!(status_name(&rt, TOP).as_deref(), Some("v3"));
    assert!(card_in_lists(&rt, TOP).iter().all(|c| c.status.name == "v3"));
    deliver(&mut rt, from_jira(at(2_000, "v2")));
    assert_eq!(status_name(&rt, TOP).as_deref(), Some("v3"));
    assert_eq!(detail(&rt, TOP).card.updated_ms, v1.card.updated_ms + 2_000, "the newer body is kept");
    assert!(card_in_lists(&rt, TOP).iter().all(|c| c.status.name == "v3"));
}

#[test]
fn an_older_reading_still_gives_the_card_its_id() {
    let mut rt = demo();
    let known = shown(&rt, TOP);
    assert!(known.id.is_empty());
    let req = rt.state.lists["mine"].req;
    let cards = mine_with(&rt, TOP, |c| {
        c.updated_ms -= 1_000;
        c.id = "10042".into();
    });
    list_answer(&mut rt, "mine", req, cards);
    let c = shown(&rt, TOP);
    assert_eq!((c.id.as_str(), c.updated_ms), ("10042", known.updated_ms));
}

#[test]
fn a_list_answer_already_superseded_still_brings_newer_cards() {
    let mut rt = demo();
    let req = rt.state.lists["mine"].req;
    let cards = mine_with(&rt, TOP, |c| {
        c.updated_ms += 1_000;
        c.status.name = "Renomeado".into();
    });
    list_answer(&mut rt, "mine", req.wrapping_sub(1), cards);
    assert_eq!(status_name(&rt, TOP).as_deref(), Some("Renomeado"));
    assert!(card_in_lists(&rt, TOP).iter().all(|c| c.status.name == "Renomeado"));
}

#[test]
fn the_cache_never_wins_a_tie_but_a_newer_child_from_it_counts() {
    let mut rt = demo();
    // A list from Jira read the status renamed; the cache's detail of the same version, not yet.
    let mut read = detail(&rt, TOP);
    let req = rt.state.lists["mine"].req;
    let cards = mine_with(&rt, TOP, |c| c.status.name = "Nome novo".into());
    list_answer(&mut rt, "mine", req, cards);
    // Meanwhile another window finished a child: the cache has it newer.
    let child = read.children[1].key.clone();
    read.children[1].updated_ms += 1_000;
    read.children[1].status.name = "Concluído".into();
    deliver(&mut rt, from_cache(read));
    assert_eq!(status_name(&rt, TOP).as_deref(), Some("Nome novo"));
    assert_eq!(status_name(&rt, &child).as_deref(), Some("Concluído"));
}

#[test]
fn the_cache_gives_ids_to_the_known_version_and_its_whole_children_count() {
    let mut rt = demo();
    // A list brings a card as cached before ids were kept.
    let with_ids = Card { key: "PAG-1400".into(), ..shown(&rt, TOP) };
    assert!(!with_ids.status.id.is_empty());
    let mut bare = with_ids.clone();
    bare.status.id.clear();
    let req = rt.state.lists["mine"].req;
    let mut cards = rt.state.lists["mine"].cards.clone();
    cards.push(bare);
    list_answer(&mut rt, "mine", req, cards);
    assert!(shown(&rt, "PAG-1400").status.id.is_empty());
    // The cache has it with ids now (another window), and a child outside the search's part.
    let mut children = detail(&rt, TOP).children;
    let child = children[2].key.clone();
    children[2].updated_ms += 1_000;
    children[2].status.name = "Concluído".into();
    deliver(&mut rt, from_cache(Detail { children, full_children: 0, ..detail_of(with_ids.clone()) }));
    assert_eq!(shown(&rt, "PAG-1400").status.id, with_ids.status.id);
    assert_eq!(status_name(&rt, &child).as_deref(), Some("Concluído"));
}

#[test]
fn a_child_read_from_jira_counts_even_off_the_list_the_cache_kept() {
    let mut rt = demo();
    let mut d = detail(&rt, TOP);
    // Read whole here, but another window's later search no longer lists it (moved away).
    let mut moved = d.children.remove(0);
    moved.updated_ms += 1_000;
    moved.status.name = "Concluído".into();
    d.full_children = d.children.len();
    let order: Vec<String> = d.children.iter().rev().map(|c| c.key.clone()).collect();
    d.children.reverse(); // the cache's order
    d.children_read_ms = 10;
    // The card itself, stored newer by another window while this reading went on.
    let mut parent = d.card.clone();
    parent.updated_ms += 5_000;
    parent.status.name = "Concluído".into();
    // Another child read here, older than the cache's copy (done in that window), also gone.
    let mut done = moved.clone();
    done.key = d.children[0].key.clone();
    let mut stale = rt.state.card(&done.key).cloned().unwrap_or_else(|| done.clone());
    stale.updated_ms = done.updated_ms - 1;
    d.children.remove(0);
    let order: Vec<String> = order.into_iter().filter(|k| *k != done.key).collect();
    let read = Box::new(Read { jira: vec![moved.clone(), stale], cache: vec![done.clone()], card: Some(parent) });
    deliver(&mut rt, Ev::Detail { key: TOP.into(), detail: Ok(Box::new(d)), cached: false, need: Need::Show, read: Some(read) });
    assert_eq!(status_name(&rt, &moved.key).as_deref(), Some("Concluído"));
    assert_eq!(status_name(&rt, &done.key).as_deref(), Some("Concluído"));
    assert_eq!(status_name(&rt, TOP).as_deref(), Some("Concluído"));
    assert_eq!(detail(&rt, TOP).children.iter().map(|c| c.key.clone()).collect::<Vec<_>>(), order);
}

#[test]
fn a_later_search_for_children_counts_even_with_an_older_body() {
    let mut rt = demo();
    let d = detail(&rt, TOP);
    // The refetch after a move: newer body, children search failed (a removed child stays).
    let mut partial = d.clone();
    partial.card.updated_ms += 1_000;
    partial.description = "corpo mais novo".into();
    partial.children_partial = true;
    partial.children_read_ms = 10;
    deliver(&mut rt, from_jira(partial));
    assert!(detail(&rt, TOP).children_partial);
    // A reading of the older body whose search started before that failed one: no order.
    let mut whole = d;
    let gone = whole.children.remove(0).key;
    whole.full_children = whole.children.len();
    whole.children_partial = false;
    whole.children_read_ms = 5;
    deliver(&mut rt, from_jira(whole.clone()));
    assert!(detail(&rt, TOP).children_partial);
    // A refetch of the newer body, same version, whose search failed after both (the child
    // left meanwhile; it embeds the rest): the last search, whatever the body's version.
    let mut same = detail(&rt, TOP);
    same.children.retain(|c| c.key != gone);
    same.children_read_ms = 30;
    deliver(&mut rt, from_jira(same));
    // So one that worked but started before it only adds (the warning stays)...
    whole.children_read_ms = 20;
    deliver(&mut rt, from_jira(whole.clone()));
    assert!(detail(&rt, TOP).children_partial);
    // ...and one that started after it is the list, under the newer body.
    whole.children_read_ms = 40;
    deliver(&mut rt, from_jira(whole));
    let have = detail(&rt, TOP);
    assert_eq!(have.description, "corpo mais novo");
    assert!(!have.children_partial && have.children.iter().all(|c| c.key != gone));
}

/// A child of `d` under another key.
fn another_child(d: &Detail, key: &str) -> Card {
    Card { key: key.into(), ..d.children[0].clone() }
}

#[test]
fn the_cache_never_takes_the_children_of_the_version_shown() {
    let mut rt = demo();
    let d = detail(&rt, TOP);
    let mut cached = d.clone();
    cached.children.truncate(1);
    deliver(&mut rt, from_cache(cached));
    assert_eq!(detail(&rt, TOP).children.len(), d.children.len());
}

/// The demo, then Jira's reading of a newer version whose search for children failed: the
/// children shown stay, the one it embeds (PAG-1299) joins them. The demo's detail.
fn failed_search(rt: &mut Runtime<App>) -> Detail {
    let d = detail(rt, TOP);
    let mut failed = d.clone();
    failed.card.updated_ms += 1_000;
    failed.children = vec![Card { updated_ms: 0, ..another_child(&d, "PAG-1299") }]; // as embedded in the issue
    failed.full_children = 0;
    failed.children_partial = true;
    deliver(rt, from_jira(failed));
    let have = detail(rt, TOP);
    assert_eq!(have.children.len(), d.children.len() + 1);
    assert!(have.children_partial);
    d
}

#[test]
fn a_failed_search_keeps_the_children_and_adds_those_embedded() {
    let mut rt = demo();
    let d = failed_search(&mut rt);
    let have = detail(&rt, TOP);
    assert!(d.children.iter().all(|c| have.children.iter().any(|h| h.key == c.key)));
    assert!(have.children.iter().any(|c| c.key == "PAG-1299"));
}

#[test]
fn the_cache_only_adds_children_after_ours_until_jira_reads_them_whole() {
    let mut rt = demo();
    let d = failed_search(&mut rt);
    // A stand-in from the cache too (another failed search): its children join.
    let mut other = detail(&rt, TOP);
    other.children = vec![another_child(&d, "PAG-1301")];
    deliver(&mut rt, from_cache(other));
    let have = detail(&rt, TOP);
    assert!(have.children.iter().any(|c| c.key == "PAG-1301") && have.children_partial);
    // Then the cache's reading of the same version with a search that worked: it may be older
    // than ours (no order between them), so it only adds what it knows, and its body never
    // replaces ours; the warning stays until Jira's next.
    let mut whole = have.clone();
    whole.children.retain(|c| c.key != "PAG-1299" && c.key != "PAG-1301");
    whole.children_partial = false;
    whole.children.push(another_child(&d, "PAG-1300"));
    whole.description = "corpo do cache".into();
    deliver(&mut rt, from_cache(whole));
    let after = detail(&rt, TOP);
    assert!(["PAG-1299", "PAG-1300", "PAG-1301"].iter().all(|k| after.children.iter().any(|c| c.key == *k)));
    assert!(after.children_partial);
    assert_eq!(after.children.last().map(|c| c.key.as_str()), Some("PAG-1300"), "what the cache adds goes after ours");
    assert_eq!(after.description, have.description);
}

#[test]
fn a_newer_body_from_the_cache_keeps_the_children_here() {
    let mut rt = demo();
    failed_search(&mut rt);
    let before: Vec<String> = detail(&rt, TOP).children.iter().map(|c| c.key.clone()).collect();
    let mut newer = detail(&rt, TOP);
    newer.card.updated_ms += 1_000;
    newer.description = "corpo mais novo".into();
    newer.children_partial = false;
    newer.children.truncate(1);
    deliver(&mut rt, from_cache(newer));
    let have = detail(&rt, TOP);
    assert_eq!(have.description, "corpo mais novo");
    assert_eq!(have.children.iter().map(|c| c.key.clone()).collect::<Vec<_>>(), before);
    assert!(have.children_partial);
}

#[test]
fn an_older_reading_from_the_cache_adds_each_child_missing_once() {
    let mut rt = demo();
    let d = failed_search(&mut rt);
    let before = detail(&rt, TOP);
    // Read before the version shown: the body stays, its children the list lacks join it, once.
    let mut older = before.clone();
    older.card.updated_ms -= 5_000;
    older.description = "corpo antigo".into();
    let extra = another_child(&d, "PAG-1302");
    older.children = vec![extra.clone(), extra, d.children[0].clone()];
    deliver(&mut rt, from_cache(older));
    let have = detail(&rt, TOP);
    assert_eq!(have.description, before.description);
    assert_eq!(have.children.iter().filter(|c| c.key == "PAG-1302").count(), 1);
    assert_eq!(have.children.len(), before.children.len() + 1);
}
