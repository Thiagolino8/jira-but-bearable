//! What waits shows where it waits: skeletons until the first answer, a sweep while what's shown
//! is read again, and each change of ours on the field it changes until Jira settles it.

use super::*;
use jbb_core::model::Comment;

use crate::state::{CardSync, Sync};

fn sync(rt: &Runtime<App>, key: &str) -> CardSync {
    rt.state.card_sync(key)
}

/// The window drawn again after its state was changed by hand.
fn redraw(rt: &mut Runtime<App>) {
    rt.invalidate();
    rt.frame(TICK);
}

/// Whether `key` is seen at `whole` opacity (what it's in gives it) now and a while later:
/// still, not breathing nor coming in.
fn seen_still(rt: &mut Runtime<App>, key: &str, whole: f32) -> bool {
    rt.frame(1.0);
    (0..2).all(|_| {
        let whole = rt.presented(key).is_some_and(|(_, o)| (o - whole).abs() < 0.01);
        rt.frame(0.4);
        whole
    })
}

#[test]
fn a_list_not_read_yet_shows_its_skeleton_then_its_cards() {
    let mut rt = demo();
    let l = rt.state.lists.get_mut("mine").expect("mine");
    l.cards.clear();
    l.fetched_ms = 0;
    rt.state.rebuild_rows();
    rt.state.fetch_list("mine");
    redraw(&mut rt);
    assert!(rt.find("list-skeleton").is_some(), "the shape of the cards on their way");
    assert!(rt.find("list-sweep-run").is_none(), "no sweep over nothing");
    let req = rt.state.lists["mine"].req;
    let cards = rt.state.seen.clone();
    list_answer(&mut rt, "mine", req, cards);
    assert!(rt.find("list-skeleton").is_none());
    assert!(rt.find(&format!("row-{TOP}")).is_some(), "the cards in its place");
}

#[test]
fn a_list_read_again_keeps_its_cards_under_a_sweep() {
    let mut rt = demo();
    rt.state.refresh();
    redraw(&mut rt);
    assert!(rt.find("list-sweep-run").is_some(), "read again");
    assert!(rt.find("list-skeleton").is_none(), "what's here stays");
    assert!(rt.find(&format!("row-{TOP}")).is_some());
    let req = rt.state.lists["mine"].req;
    let cards = rt.state.lists["mine"].cards.clone();
    list_answer(&mut rt, "mine", req, cards);
    assert!(rt.find("list-sweep-run").is_none(), "answered");
}

#[test]
fn a_list_read_again_after_failing_with_nothing_shows_its_skeleton_not_a_sweep() {
    let mut rt = demo();
    let l = rt.state.lists.get_mut("mine").expect("mine");
    l.cards.clear();
    l.fetched_ms = 0;
    l.error = Some("sem rede".into());
    rt.state.rebuild_rows();
    redraw(&mut rt);
    assert!(rt.find("list-skeleton").is_none(), "the failure says so");
    rt.state.fetch_list("mine");
    redraw(&mut rt);
    assert!(rt.find("list-skeleton").is_some(), "tried again: the shape of the cards on their way");
    assert!(rt.find("list-sweep-run").is_none(), "no sweep over nothing");
}

#[test]
fn a_list_read_empty_keeps_saying_so_while_read_again() {
    let mut rt = demo();
    let req = rt.state.lists["mine"].req;
    list_answer(&mut rt, "mine", req, Vec::new());
    assert!(rt.state.lists["mine"].cards.is_empty() && rt.state.lists["mine"].fetched_ms > 0, "read, empty");
    rt.state.fetch_list("mine");
    redraw(&mut rt);
    assert!(rt.find("list-skeleton").is_none(), "known empty, not on its way");
    assert!(rt.find("list-sweep-run").is_some(), "read again");
    assert!(rt.find("list-empty").is_some(), "what it said stays");
    assert!(rt.find("list-status").is_some());
}

#[test]
fn another_refetch_failing_leaves_a_change_confirming_while_its_own_is_on_its_way() {
    let mut rt = demo();
    rt.state.assign(None);
    deliver(&mut rt, changed(TOP, Ok(())));
    let change = rt.state.pending_change(TOP).expect("pending");
    deliver(&mut rt, refetch_failed(TOP, change + 100));
    assert_eq!(sync(&rt, TOP).assignee, Some(Sync::Confirming), "its own refetch is still on its way");
}

#[test]
fn a_comment_s_refetch_doesn_t_keep_a_change_confirming() {
    let mut rt = demo();
    reselect(&mut rt, TOP);
    rt.state.composer = rune::TextEdit::new("oi");
    rt.state.send_comment(&mut Tx::default());
    deliver(&mut rt, Ev::Changed { key: TOP.into(), change: Change::Comment(Some(Made { id: "c-new".into(), at_ms: MADE })), what: String::new(), result: Ok(()) });
    rt.state.assign(None);
    deliver(&mut rt, changed(TOP, Ok(())));
    let change = rt.state.pending_change(TOP).expect("pending");
    deliver(&mut rt, refetch_failed(TOP, change));
    assert!(rt.state.rereading(TOP), "the comment's refetch is still on its way");
    assert_eq!(sync(&rt, TOP).assignee, None, "but it can't settle the change");
}

#[test]
fn a_board_read_empty_keeps_its_columns_while_read_again() {
    let mut rt = runtime(crate::shell::scene_board);
    let id = rt.state.current.clone();
    let req = rt.state.lists[&id].req;
    list_answer(&mut rt, &id, req, Vec::new());
    rt.state.fetch_list(&id);
    redraw(&mut rt);
    assert!(rt.find("board-skeleton").is_none(), "known empty, not on its way");
    assert!(rt.find("board-sweep-run").is_some(), "read again");
}

/// The board's list emptied and read again, as when a filter takes another query: `picked`, on
/// the board picked for it, else on the project's.
fn board_not_read_yet(scene: fn(&mut App), picked: bool) -> Runtime<App> {
    let mut rt = runtime(scene);
    if picked {
        rt.state.pick_board(7);
    }
    let id = rt.state.current.clone();
    let l = rt.state.lists.get_mut(&id).expect("the board's list");
    l.cards.clear();
    l.fetched_ms = 0;
    rt.state.rebuild_rows();
    rt.state.fetch_list(&id);
    redraw(&mut rt);
    rt
}

#[test]
fn a_board_not_read_yet_shows_its_own_columns_waiting() {
    let rt = board_not_read_yet(crate::shell::scene_board, true);
    let cols = rt.state.board_layout().cols;
    assert!(cols.len() > 1, "the board's columns are known before its cards");
    assert!(rt.find("board-skeleton").is_some(), "the shape of the cards on their way");
    for c in &cols {
        assert!(rt.find(&format!("khead-{}", c.id)).is_some(), "column {} where it'll be", c.title);
    }
    assert!(rt.find("sk-col-0").is_none(), "no made-up columns");
    assert!(rt.find("board-sweep-run").is_none(), "no sweep over nothing");
}

#[test]
fn a_board_with_lanes_not_read_yet_shows_its_own_columns_waiting() {
    let rt = board_not_read_yet(crate::shell::scene_board_lanes, true);
    let cols = rt.state.board_layout().cols;
    assert!(rt.find("board-skeleton").is_some());
    for c in &cols {
        assert!(rt.find(&format!("khead-{}", c.id)).is_some(), "column {} where it'll be", c.title);
    }
    assert!(rt.find("sk-col-0").is_none(), "no made-up columns");
}

#[test]
fn a_board_whose_columns_aren_t_known_yet_shows_made_up_ones() {
    // No card to tell the project, no board picked: no telling which board's columns come.
    let rt = board_not_read_yet(crate::shell::scene_board, false);
    assert!(!rt.state.shown().columns_known());
    assert!(rt.find("sk-col-0").is_some(), "the shape of a board stands in");
}

#[test]
fn a_board_by_status_not_read_yet_shows_made_up_columns() {
    // The statuses come with the cards (and their project): none of them known yet.
    let mut rt = runtime(crate::shell::scene_board);
    rt.state.set_columns(crate::kanban::Columns::Status);
    let id = rt.state.current.clone();
    let l = rt.state.lists.get_mut(&id).expect("the board's list");
    l.cards.clear();
    l.fetched_ms = 0;
    rt.state.rebuild_rows();
    rt.state.fetch_list(&id);
    redraw(&mut rt);
    assert!(!rt.state.shown().columns_known());
    assert!(rt.find("sk-col-0").is_some(), "not the categories standing in for the statuses");
}

#[test]
fn a_picked_board_out_of_reach_not_read_yet_shows_made_up_columns() {
    let mut rt = runtime(crate::shell::scene_board);
    rt.state.pick_board(7);
    rt.state.unavailable_picks.insert(7);
    // Read already, and out of reach: no other reading to wait for.
    rt.state.boards_asked.insert(crate::state::board::BoardSource::Picked(7), Some(rt.state.now + 3600.0));
    let id = rt.state.current.clone();
    let l = rt.state.lists.get_mut(&id).expect("the board's list");
    l.cards.clear();
    l.fetched_ms = 0;
    rt.state.rebuild_rows();
    rt.state.fetch_list(&id);
    redraw(&mut rt);
    assert!(rt.state.board_layout().board.is_none(), "no board to draw the columns from");
    assert!(rt.find("sk-col-0").is_some(), "not the statuses' stand-ins");
}

#[test]
fn a_change_whose_refetch_failed_stops_saying_it_settles() {
    let mut rt = demo();
    rt.state.assign(None);
    deliver(&mut rt, changed(TOP, Ok(())));
    assert_eq!(sync(&rt, TOP).assignee, Some(Sync::Confirming));
    let change = rt.state.pending_change(TOP).expect("pending");
    deliver(&mut rt, refetch_failed(TOP, change));
    assert_eq!(sync(&rt, TOP), CardSync::default(), "nothing on its way until the next refresh");
}

#[test]
fn an_assignee_on_its_way_shows_a_loader_that_stays_still() {
    let mut rt = demo();
    rt.set_system_reduced_motion(true);
    rt.state.assign(None);
    redraw(&mut rt);
    assert!(seen_still(&mut rt, "card-assigning", 1.0), "beside the avatar, seen whole with the breathing stilled");
}

#[test]
fn a_board_card_shows_each_field_settling_on_its_own() {
    let mut rt = runtime(crate::shell::scene_board);
    rt.set_system_reduced_motion(true);
    let key = "PAG-1224";
    rt.state.advancing.insert(key.into());
    rt.state.taking.insert(key.into());
    redraw(&mut rt);
    assert_eq!(sync(&rt, key), CardSync { status: Some(Sync::Saving), assignee: Some(Sync::Saving) });
    // The board's columns read again: not dimmed as on their way.
    let boards = rt.state.project_boards.get("PAG").map(|(b, _)| b.clone()).unwrap_or_default();
    let epoch = rt.state.engine.boards_epoch();
    deliver(&mut rt, Ev::ProjectBoards { project: "PAG".into(), boards: Ok(boards), statuses: Vec::new(), epoch, read_at: std::time::Instant::now(), complete: true });
    // The card dims while its move is on its way: what's in it shows at that.
    assert!(seen_still(&mut rt, "bcard-moving", 0.75), "its move");
    assert!(seen_still(&mut rt, "bcard-assigning", 0.75), "its assignee, apart");
}

#[test]
fn a_card_opened_before_the_window_has_it_shows_its_shape() {
    let mut rt = demo();
    rt.state.open_key("OPS-77", &mut Tx::default());
    redraw(&mut rt);
    assert!(rt.find("opening-OPS-77").is_some());
    assert!(rt.find("reading-skeleton").is_some());
}

#[test]
fn a_card_known_but_not_read_shows_its_head_over_the_shape_of_its_body() {
    let mut rt = demo();
    rt.state.details.remove(TOP);
    reselect(&mut rt, TOP);
    redraw(&mut rt);
    assert!(rt.find("status-chip").is_some(), "its head, at once");
    assert!(rt.find("reading-skeleton").is_some());
    let read = testing::detail_of(shown(&rt, TOP));
    deliver(&mut rt, from_jira(read));
    assert!(rt.find("reading-skeleton").is_none());
}

#[test]
fn a_card_read_again_says_so_by_its_key() {
    let mut rt = demo();
    reselect(&mut rt, TOP);
    redraw(&mut rt);
    assert!(rt.find("detail-rereading").is_some(), "shown from what's here while Jira is asked");
    let read = detail(&rt, TOP);
    deliver(&mut rt, from_jira(read));
    assert!(rt.find("detail-rereading").is_none());
}

#[test]
fn an_assignee_change_is_saving_then_confirming_then_settled() {
    let mut rt = demo();
    rt.state.assign(None);
    assert_eq!(sync(&rt, TOP), CardSync { status: None, assignee: Some(Sync::Saving) });
    deliver(&mut rt, changed(TOP, Ok(())));
    assert_eq!(sync(&rt, TOP), CardSync { status: None, assignee: Some(Sync::Confirming) });
    let mut fresh = detail(&rt, TOP);
    fresh.card.updated_ms += 1_000;
    fresh.card.assignee = None;
    let change = rt.state.pending_change(TOP).expect("pending");
    deliver(&mut rt, refetch(fresh, change));
    assert_eq!(sync(&rt, TOP), CardSync::default());
}

#[test]
fn a_refused_change_stops_saving() {
    let mut rt = demo();
    rt.state.assign(None);
    deliver(&mut rt, changed(TOP, Err("sem permissão")));
    assert_eq!(sync(&rt, TOP), CardSync::default());
}

#[test]
fn a_status_change_shows_on_the_status_alone_over_a_confirmed_assignee() {
    let mut rt = demo();
    unassigned_confirmed(&mut rt);
    let to = Status { id: "t-rev".into(), name: "Revisão".into(), category: Category::InProgress };
    rt.state.transition(&Transition { id: "31".into(), name: "Para revisão".into(), to });
    assert_eq!(sync(&rt, TOP), CardSync { status: Some(Sync::Saving), assignee: Some(Sync::Confirming) });
}

#[test]
fn a_walk_is_saving_until_it_ends_then_confirming_until_its_refetch() {
    let mut rt = demo();
    rt.state.advance(TOP, board(1), "Concluído".into());
    assert_eq!(sync(&rt, TOP).status, Some(Sync::Saving));
    deliver(&mut rt, changed(TOP, Ok(())));
    assert_eq!(sync(&rt, TOP).status, Some(Sync::Confirming));
    let walk = rt.state.walk_unsettled.get(TOP).copied().expect("its refetch");
    let mut fresh = detail(&rt, TOP);
    fresh.card.updated_ms += 1_000;
    deliver(&mut rt, refetch(fresh, walk));
    assert_eq!(sync(&rt, TOP).status, None, "where Jira has it now");
}

fn posted(rt: &Runtime<App>) -> usize {
    rt.state.posted_on(&shown(rt, TOP)).count()
}

/// When Jira made the comment sent in these tests: after every reading `detail` gives.
const MADE: i64 = testing::NOW + 60_000;

/// Card `TOP` read again by Jira, with comment `id` in its thread or not, as it was before the
/// comment was made.
fn read_with(rt: &Runtime<App>, id: Option<&str>) -> Detail {
    let mut read = detail(rt, TOP);
    if let Some(id) = id {
        read.comments.push(Comment { id: id.into(), author: None, created_ms: testing::NOW, edited: false, body: "pronto para revisão".into(), mentions: Vec::new(), mention_names: Vec::new() });
    }
    read.comments_total = read.comments.len();
    read.comments_partial = false;
    read
}

fn comment_sent(rt: &mut Runtime<App>, body: &str, made: Result<&str, &str>) {
    reselect(rt, TOP);
    let read = detail(rt, TOP);
    deliver(rt, from_jira(read));
    rt.state.composer = rune::TextEdit::new(body);
    rt.state.send_comment(&mut Tx::default());
    let (change, result) = match made {
        Ok(id) => (Change::Comment(Some(Made { id: id.into(), at_ms: MADE })), Ok(())),
        Err(e) => (Change::Comment(None), Err(e.into())),
    };
    deliver(rt, Ev::Changed { key: TOP.into(), change, what: String::new(), result });
}

#[test]
fn a_comment_jira_took_stays_in_the_thread_until_jira_reads_it() {
    let mut rt = demo();
    comment_sent(&mut rt, "pronto para revisão", Ok("c-new"));
    assert_eq!(rt.state.posted_on(&shown(&rt, TOP)).map(|p| p.body.as_str()).collect::<Vec<_>>(), ["pronto para revisão"]);
    assert!(rt.find(&format!("posted-{TOP}-0")).is_some(), "in the thread");
    // The cache's copy is from before it.
    let read = read_with(&rt, None);
    deliver(&mut rt, from_cache(read));
    assert_eq!(posted(&rt), 1);
    // A reading from before it landed (a refetch sent earlier) doesn't have it either.
    let read = read_with(&rt, None);
    deliver(&mut rt, refetch(read, 0));
    assert_eq!(posted(&rt), 1, "not in that reading: stays");
    let read = read_with(&rt, Some("c-new"));
    deliver(&mut rt, refetch(read, 0));
    assert_eq!(posted(&rt), 0, "Jira's reading has it, in its place");
    assert!(rt.find(&format!("posted-{TOP}-0")).is_none());
}

#[test]
fn a_comment_jira_took_goes_once_the_whole_thread_read_since_leaves_it_out() {
    let mut rt = demo();
    comment_sent(&mut rt, "pronto para revisão", Ok("c-new"));
    let mut read = read_with(&rt, None);
    read.comments_partial = true;
    deliver(&mut rt, refetch(read, 0));
    assert_eq!(posted(&rt), 1, "a reading from before it says nothing of it");
    let mut read = read_with(&rt, None);
    read.card.updated_ms = MADE;
    read.comments_partial = true;
    deliver(&mut rt, refetch(read, 0));
    assert_eq!(posted(&rt), 1, "read since, but some left out: it may be one of them");
    let mut read = read_with(&rt, None);
    read.card.updated_ms = MADE;
    deliver(&mut rt, refetch(read, 0));
    assert_eq!(posted(&rt), 0, "the whole thread read since, without it: gone");
}

#[test]
fn a_comment_already_read_when_jira_says_it_took_it_is_not_shown_twice() {
    let mut rt = demo();
    reselect(&mut rt, TOP);
    rt.state.composer = rune::TextEdit::new("pronto para revisão");
    rt.state.send_comment(&mut Tx::default());
    let read = read_with(&rt, Some("c-new"));
    deliver(&mut rt, refetch(read, 0));
    deliver(&mut rt, Ev::Changed { key: TOP.into(), change: Change::Comment(Some(Made { id: "c-new".into(), at_ms: MADE })), what: String::new(), result: Ok(()) });
    assert_eq!(posted(&rt), 0);
    assert!(rt.find(&format!("posted-{TOP}-0")).is_none());
}

#[test]
fn a_comment_sent_says_the_card_is_read_again_until_jira_answers() {
    let mut rt = demo();
    comment_sent(&mut rt, "pronto para revisão", Ok("c-new"));
    redraw(&mut rt);
    assert!(rt.find("detail-rereading").is_some(), "its refetch on its way");
    let read = read_with(&rt, Some("c-new"));
    deliver(&mut rt, refetch(read, 0));
    assert!(rt.find("detail-rereading").is_none());
}

#[test]
fn a_comment_whose_card_is_no_longer_read_shows_still() {
    let mut rt = demo();
    comment_sent(&mut rt, "pronto para revisão", Ok("c-new"));
    assert!(rt.state.rereading(TOP));
    deliver(&mut rt, refetch_failed(TOP, 0));
    assert!(!rt.state.rereading(TOP), "nothing on its way");
    assert_eq!(posted(&rt), 1, "kept, as Jira took it");
}

#[test]
fn a_comment_goes_to_the_issue_it_was_written_on() {
    let mut rt = demo();
    let mut read = detail(&rt, TOP);
    read.card.id = "301".into();
    deliver(&mut rt, from_jira(read));
    reselect(&mut rt, TOP);
    rt.state.composer = rune::TextEdit::new("oi");
    rt.state.send_comment(&mut Tx::default());
    assert!(rt.state.engine.waits(|c| matches!(c, crate::engine::Cmd::Comment { issue, .. } if issue == "301")), "by its id, as the open card shows it");
    deliver(&mut rt, Ev::Changed { key: TOP.into(), change: Change::Comment(Some(Made { id: "c-new".into(), at_ms: MADE })), what: String::new(), result: Ok(()) });
    assert_eq!(posted(&rt), 1, "shown on that issue");
    assert!(rt.state.engine.waits(|c| matches!(c, crate::engine::Cmd::Detail { id, need: Need::Refetch(_), .. } if id == "301")), "read again by its id");
}

#[test]
fn another_query_shows_its_skeleton_not_the_last_one_s_emptiness() {
    let mut rt = demo();
    rt.state.run_jql("project = OPS".into(), &mut Tx::default());
    let seq = rt.state.jql_seq();
    deliver(&mut rt, Ev::Jql { seq, cards: Ok(Vec::new()) });
    assert!(rt.state.lists["search"].fetched_ms > 0, "read, empty");
    rt.state.run_jql("project = PAG".into(), &mut Tx::default());
    redraw(&mut rt);
    assert!(rt.find("list-skeleton").is_some(), "not read yet");
    assert!(rt.find("list-empty").is_none());
}

#[test]
fn a_reading_to_show_doesn_t_end_a_refetch_still_on_its_way() {
    let mut rt = demo();
    reselect(&mut rt, TOP);
    rt.state.composer = rune::TextEdit::new("oi");
    rt.state.send_comment(&mut Tx::default());
    deliver(&mut rt, Ev::Changed { key: TOP.into(), change: Change::Comment(Some(Made { id: "c-new".into(), at_ms: MADE })), what: String::new(), result: Ok(()) });
    // The reading asked on opening comes back first.
    let read = detail(&rt, TOP);
    deliver(&mut rt, from_jira(read));
    assert!(rt.state.rereading(TOP), "the comment's refetch is still on its way");
    let read = read_with(&rt, Some("c-new"));
    deliver(&mut rt, refetch(read, 0));
    assert!(!rt.state.rereading(TOP));
}

#[test]
fn a_comment_refused_is_never_posted() {
    let mut rt = demo();
    comment_sent(&mut rt, "oi", Err("sem permissão"));
    assert_eq!(posted(&rt), 0);
    assert_eq!(rt.state.composer.text, "oi", "kept to send again");
}

#[test]
fn a_card_jira_gave_me_is_mine_and_confirming_until_its_refetch() {
    let mut rt = demo();
    rt.state.taking.insert(TOP.into());
    assert_eq!(sync(&rt, TOP).assignee, Some(Sync::Saving));
    let issue = shown(&rt, TOP).id;
    deliver(&mut rt, Ev::Taken { key: TOP.into(), issue, result: Ok(true) });
    assert_eq!(sync(&rt, TOP).assignee, Some(Sync::Confirming), "still shown as settling");
    let me = rt.state.me.as_ref().map(|u| u.account_id.clone());
    assert_eq!(shown(&rt, TOP).assignee.map(|u| u.account_id), me, "mine at once");
    let change = rt.state.pending_change(TOP).expect("pending");
    let mut fresh = detail(&rt, TOP);
    fresh.card.updated_ms += 1_000;
    deliver(&mut rt, refetch(fresh, change));
    assert_eq!(sync(&rt, TOP), CardSync::default());
}

#[test]
fn a_card_given_to_me_under_a_key_now_another_issue_s_leaves_that_one_alone() {
    let mut rt = demo();
    rt.state.taking.insert(TOP.into());
    let before = shown(&rt, TOP);
    deliver(&mut rt, Ev::Taken { key: TOP.into(), issue: "another-issue".into(), result: Ok(true) });
    assert_eq!(rt.state.pending_change(TOP), None);
    assert_eq!(shown(&rt, TOP).assignee, before.assignee);
}

#[test]
fn a_card_given_to_me_under_a_key_it_has_left_is_only_read_again() {
    let mut rt = demo();
    // Jira says which issue `TOP` is.
    let issue = "301".to_owned();
    let mut read = detail(&rt, TOP);
    read.card.id = issue.clone();
    deliver(&mut rt, from_jira(read));
    rt.state.taking.insert(TOP.into());
    let mut moved = shown(&rt, TOP);
    assert_eq!(moved.id, issue);
    moved.key = "OPS-5".into();
    rt.state.lists.get_mut("mine").expect("mine").cards.push(moved);
    deliver(&mut rt, Ev::Taken { key: TOP.into(), issue, result: Ok(true) });
    assert_eq!(rt.state.pending_change(TOP), None, "the old key isn't brought back");
}

#[test]
fn a_card_given_to_me_read_under_a_new_key_is_settled_there() {
    let mut rt = demo();
    let mut read = detail(&rt, TOP);
    read.card.id = "301".into();
    deliver(&mut rt, from_jira(read));
    rt.state.taking.insert(TOP.into());
    deliver(&mut rt, Ev::Taken { key: TOP.into(), issue: "301".into(), result: Ok(true) });
    let change = rt.state.pending_change(TOP).expect("pending");
    let mut fresh = detail(&rt, TOP);
    fresh.card.key = "OPS-5".into();
    fresh.card.updated_ms += 1_000;
    // Asked under the old key, answered with the new one.
    deliver(&mut rt, answer(TOP, fresh, false, Need::Refetch(change)));
    assert_eq!(rt.state.pending_change(TOP), None, "nothing left under the old key");
    assert_eq!(rt.state.pending_change("OPS-5"), None);
}

#[test]
fn a_change_isn_t_shown_on_another_issue_that_took_its_key() {
    let mut rt = demo();
    let mut read = detail(&rt, TOP);
    read.card.id = "301".into();
    deliver(&mut rt, from_jira(read));
    rt.state.taking.insert(TOP.into());
    deliver(&mut rt, Ev::Taken { key: TOP.into(), issue: "301".into(), result: Ok(true) });
    let change = rt.state.pending_change(TOP).expect("pending");
    // Another issue has the key now; ours moved to another.
    let mut other = detail(&rt, TOP);
    other.card.id = "999".into();
    other.card.assignee = None;
    other.card.updated_ms += 2_000;
    deliver(&mut rt, from_jira(other));
    let d = &rt.state.details[TOP].card;
    assert_eq!((d.id.as_str(), d.assignee.as_ref()), ("999", None), "the other issue as Jira has it");
    let mut ours = detail(&rt, TOP);
    ours.card.id = "301".into();
    ours.card.key = "OPS-5".into();
    ours.card.updated_ms += 1_000;
    deliver(&mut rt, answer(TOP, ours, false, Need::Refetch(change)));
    assert_eq!(rt.state.pending_change(TOP), None, "settled by its own refetch");
}

#[test]
fn a_card_jira_left_or_could_not_give_me_settles_at_once() {
    for result in [Ok(false), Err("sem permissão".to_owned())] {
        let mut rt = demo();
        rt.state.taking.insert(TOP.into());
        let issue = shown(&rt, TOP).id;
        deliver(&mut rt, Ev::Taken { key: TOP.into(), issue, result });
        assert_eq!(sync(&rt, TOP), CardSync::default());
        assert_eq!(rt.state.pending_change(TOP), None);
    }
}

#[test]
fn the_inbox_read_again_in_the_background_shows_its_loader_from_the_frame_it_starts() {
    use crate::state::INBOX;

    let mut rt = demo();
    assert_ne!(rt.state.current, INBOX);
    let req = rt.state.inbox.req();
    deliver(&mut rt, Ev::Inbox { req, data: Ok(Box::default()), cached: false });
    advance(&mut rt, 1.0);
    assert!(!rt.state.lists[INBOX].loading);
    assert_eq!(drawn(&rt, &format!("nav-loading-{INBOX}")), None);
    // Five minutes on, `poll`'s timer reads it again, with nothing else changing on screen.
    testing::set_clock(testing::NOW + 5 * 60_000 + 1);
    advance(&mut rt, TICK);
    assert!(rt.state.lists[INBOX].loading, "read again");
    assert_eq!(drawn(&rt, &format!("nav-loading-{INBOX}")), Some(1.0), "its loader beside its row");
}

#[test]
fn the_cards_fields_say_they_are_read_from_the_frame_a_timer_asks_for_them() {
    let issue = "10001";
    let mut rt = demo();
    let mut read = detail(&rt, TOP);
    read.card.id = issue.into();
    deliver(&mut rt, from_jira(read));
    reselect(&mut rt, TOP);
    rt.frame(TICK);
    let mut read = detail(&rt, TOP);
    read.card.id = issue.into();
    deliver(&mut rt, from_jira(read));
    assert!(!rt.state.rereading(TOP));
    assert!(rt.state.editables_of(TOP).is_none(), "not while it's passed over");
    // The card rests open: `poll`'s timer asks for its fields, nothing else changing on screen.
    advance(&mut rt, 1.0);
    assert!(rt.state.editables_of(TOP).is_some_and(|e| e.reading() && e.list.is_none()));
    assert!(drawn(&rt, "fields-reading").is_some(), "\"Lendo os campos…\" while they're read");
}

#[test]
fn a_list_not_read_yet_doesn_t_count_zero_cards() {
    let mut rt = demo();
    // Todos, never read: its skeleton while its first reading is on its way.
    let (x, y) = rt.find("work-scope/segment1").expect("work scope control");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(TICK);
    assert!(rt.state.shown().skeleton() && !rt.state.shown().count_known());
    let els = rt.elements();
    let header = els.iter().find(|e| e.key.as_deref() == Some("list-header")).map(|e| format!("{}/", e.path)).expect("the header");
    let said: Vec<String> = els.iter().filter(|e| e.path.starts_with(&header) && !e.exiting).filter_map(|e| e.text.clone()).collect();
    assert!(!said.iter().any(|t| t == "0"), "how many isn't known yet, not zero: {said:?}");
}

#[test]
fn a_card_selected_again_says_it_is_read_again_from_the_first_frame() {
    let mut rt = demo();
    let read = detail(&rt, TOP);
    deliver(&mut rt, from_jira(read));
    typed(&mut rt, "j");
    advance(&mut rt, 1.0);
    // Back on it: its kept reading, already faded, and the note by its key, whole.
    typed(&mut rt, "k");
    assert_eq!(rt.state.selected.as_deref(), Some(TOP));
    assert!(rt.state.rereading(TOP));
    assert_eq!(drawn(&rt, "detail-rereading"), Some(1.0), "the note, whole");
    let description = drawn(&rt, &format!("md-desc-{TOP}")).expect("the kept description");
    assert!((description - crate::ui::pending::STALE).abs() < 0.01, "the kept description at {description}");
}

#[test]
fn a_card_not_read_yet_shows_its_shape_from_the_first_frame() {
    let mut rt = demo();
    let next = rt.state.visible_keys()[1].clone();
    assert!(!rt.state.details.contains_key(&next));
    typed(&mut rt, "j");
    assert_eq!(rt.state.selected.as_deref(), Some(next.as_str()));
    assert_eq!(drawn(&rt, "reading-skeleton"), Some(1.0), "the shape of what's coming, whole");
}

#[test]
fn development_items_read_again_stay_faded_till_the_new_ones_come() {
    use jbb_core::jira::{DevelopmentItem, DevelopmentItems, DevelopmentKind, DevelopmentSummary};

    let mut rt = runtime_with_size(crate::shell::scene_demo, (1320.0, 1440.0));
    let issue = "10042".to_owned();
    let mut d = detail(&rt, TOP);
    d.card.id.clone_from(&issue);
    deliver(&mut rt, from_jira(d));
    let providers: std::collections::HashMap<_, _> = [(DevelopmentKind::Commit, vec!["github".to_owned()])].into();
    let summary = DevelopmentSummary { commits: 1, providers, ..Default::default() };
    deliver(&mut rt, Ev::DevelopmentSummary { issue: issue.clone(), summary: Ok(summary.clone()) });
    deliver(&mut rt, Ev::Development { issue: issue.clone(), found: Ok(None) });
    // The first lookup taken off the idle engine's queue, as if it had run.
    rt.state.engine.send(crate::engine::Cmd::KeepDevelopment { issue: None });
    let _ = rt.state.engine.drain();
    rt.update(|s, _| s.toggle_development_items(&issue, DevelopmentKind::Commit));
    let req = rt.state.development[&issue].items[&DevelopmentKind::Commit].req;
    let items = || Ok(DevelopmentItems { items: vec![DevelopmentItem { title: "Corrige o QR code".into(), ..Default::default() }], partial: false });
    deliver(&mut rt, Ev::DevelopmentItems { issue: issue.clone(), kind: DevelopmentKind::Commit, req, result: items() });
    advance(&mut rt, 1.0);
    let at = |rt: &Runtime<App>, o: f32| drawn(rt, "development-Commit-0").is_some_and(|d| (d - o).abs() < 0.01);
    assert!(at(&rt, 1.0), "the commit listed");
    // Five minutes on, the summary read again and answered: its items asked for again.
    advance(&mut rt, 300.0);
    deliver(&mut rt, Ev::DevelopmentSummary { issue: issue.clone(), summary: Ok(summary) });
    advance(&mut rt, 1.0);
    let again = rt.state.development[&issue].items[&DevelopmentKind::Commit].req;
    assert!(again > req, "asked again");
    // The last list stays, faded; no loader in its place.
    assert_eq!(drawn(&rt, "development-loading"), None);
    assert!(at(&rt, crate::ui::pending::STALE), "the last list at {:?}", drawn(&rt, "development-Commit-0"));
    deliver(&mut rt, Ev::DevelopmentItems { issue: issue.clone(), kind: DevelopmentKind::Commit, req: again, result: items() });
    advance(&mut rt, 1.0);
    assert!(at(&rt, 1.0));
}

/// The text of the element keyed `key`, or of its first descendant with text.
fn text_of(rt: &Runtime<App>, key: &str) -> Option<String> {
    let els = rt.elements();
    let e = els.iter().find(|e| e.key.as_deref() == Some(key) && !e.exiting)?;
    if let Some(t) = &e.text {
        return Some(t.clone());
    }
    let inside = format!("{}/", e.path);
    els.iter().filter(|d| d.path.starts_with(&inside) && !d.exiting).find_map(|d| d.text.clone())
}

#[test]
fn the_times_on_the_list_move_on_with_the_clock_in_a_window_left_alone() {
    let mut rt = demo();
    let req = rt.state.inbox.req();
    deliver(&mut rt, Ev::Inbox { req, data: Ok(Box::default()), cached: false });
    // Read now, one of its cards changed 43 s ago: "agora", both.
    let key = rt.state.visible_keys()[3].clone();
    let cards = mine_with(&rt, &key, |c| c.updated_ms = testing::clock() - 43_000);
    let req = rt.state.lists["mine"].req;
    list_answer(&mut rt, "mine", req, cards);
    advance(&mut rt, 1.0);
    let age = |rt: &Runtime<App>| text_of(rt, &format!("row-{key}")).and_then(|_| {
        let els = rt.elements();
        let row = els.iter().find(|e| e.key.as_deref() == Some(&format!("row-{key}")) && !e.exiting)?.path.clone() + "/";
        els.iter().filter(|e| e.path.starts_with(&row) && !e.exiting).filter_map(|e| e.text.clone()).find(|t| t == "agora" || t.ends_with(" min"))
    });
    assert_eq!(text_of(&rt, "list-status").as_deref(), Some("atualizado agora"));
    assert_eq!(age(&rt).as_deref(), Some("agora"));
    // A minute on, nothing else happening: the window wakes for them, and only for them.
    let frames = left_alone(&mut rt, 60.0);
    assert!(frames < 10, "a window left alone, not drawing all along: {frames} frames");
    assert_eq!(text_of(&rt, "list-status").as_deref(), Some("atualizado há 1 min"));
    assert_eq!(age(&rt).as_deref(), Some("1 min"));
    // And again for the next change.
    left_alone(&mut rt, 65.0);
    assert_eq!(text_of(&rt, "list-status").as_deref(), Some("atualizado há 2 min"));
    assert_eq!(age(&rt).as_deref(), Some("2 min"));
}

#[test]
fn the_open_cards_times_move_on_with_the_clock_in_a_window_left_alone() {
    let mut rt = demo();
    let req = rt.state.inbox.req();
    deliver(&mut rt, Ev::Inbox { req, data: Ok(Box::default()), cached: false });
    let req = rt.state.lists["mine"].req;
    let cards = rt.state.lists["mine"].cards.clone();
    list_answer(&mut rt, "mine", req, cards);
    // An hour on, Jira reads it changed 44 s ago, with a comment made then.
    testing::set_clock(testing::clock() + 3_600_000);
    let now = testing::clock();
    let mut d = detail(&rt, TOP);
    d.card.updated_ms = now - 44_000;
    let mut comment = d.comments[0].clone();
    comment.created_ms = now - 44_000;
    d.comments = vec![comment.clone()];
    deliver(&mut rt, from_jira(d));
    advance(&mut rt, 1.0);
    let said = |rt: &Runtime<App>, what: &str| rt.elements().iter().filter_map(|e| e.text.clone()).find(|t| t.contains(what));
    let when = |rt: &Runtime<App>| rt.elements().iter().filter(|e| e.path.contains(&format!("comment-{}", comment.id))).filter_map(|e| e.text.clone()).find(|t| t == "agora" || t.ends_with(" min"));
    assert!(said(&rt, "· atualizado").is_some_and(|t| t.ends_with("atualizado agora")), "{:?}", said(&rt, "· atualizado"));
    assert_eq!(when(&rt).as_deref(), Some("agora"));
    let frames = left_alone(&mut rt, 30.0);
    assert!(frames < 10, "a window left alone, not drawing all along: {frames} frames");
    assert!(said(&rt, "· atualizado").is_some_and(|t| t.ends_with("atualizado há 1 min")), "{:?}", said(&rt, "· atualizado"));
    assert_eq!(when(&rt).as_deref(), Some("1 min"));
}

#[test]
fn a_time_shown_woken_for_a_little_early_is_woken_for_again() {
    let mut rt = demo();
    let req = rt.state.inbox.req();
    deliver(&mut rt, Ev::Inbox { req, data: Ok(Box::default()), cached: false });
    let req = rt.state.lists["mine"].req;
    let cards = rt.state.lists["mine"].cards.clone();
    list_answer(&mut rt, "mine", req, cards);
    advance(&mut rt, 1.0);
    assert_eq!(text_of(&rt, "list-status").as_deref(), Some("atualizado agora"));
    // Left alone till the wake for the next time shown: its frame comes a millisecond before
    // the wall clock's second turns.
    let due = rt.state.labels_due.expect("a time shown");
    let woken = rt.state.now + (due * 1000 - testing::clock()) as f64 / 1000.0;
    let before = woken - rt.state.now - 0.01;
    left_alone(&mut rt, before);
    testing::set_clock(due * 1000 - 1);
    rt.frame(woken - rt.state.now);
    assert_eq!(rt.state.labels_due, Some(due));
    let now = rt.state.now;
    assert!(rt.wake_deadline().is_some_and(|at| at <= now + 0.1), "woken for again: {:?} at {now}", rt.wake_deadline());
    testing::set_clock(due * 1000);
    left_alone(&mut rt, 0.1);
    assert_ne!(text_of(&rt, "list-status").as_deref(), Some("atualizado agora"));
}

#[test]
fn development_and_prs_read_again_after_failing_say_they_are_read() {
    let mut rt = runtime_with_size(crate::shell::scene_demo, (1320.0, 1440.0));
    let issue = "10042".to_owned();
    let mut d = detail(&rt, TOP);
    d.card.id.clone_from(&issue);
    deliver(&mut rt, from_jira(d));
    deliver(&mut rt, Ev::DevelopmentSummary { issue: issue.clone(), summary: Err("erro jira".into()) });
    deliver(&mut rt, Ev::Development { issue: issue.clone(), found: Err("sem gh".into()) });
    rt.state.engine.send(crate::engine::Cmd::KeepDevelopment { issue: None });
    let _ = rt.state.engine.drain();
    advance(&mut rt, 1.0);
    advance(&mut rt, 300.0);
    assert!(rt.state.development[&issue].jira_reading);
    assert!(rt.state.development_reading(&issue));
    advance(&mut rt, 1.0);
    let dev = drawn(&rt, "detail-development");
    let prs = drawn(&rt, "detail-prs");
    assert!(drawn(&rt, "development-skeleton").is_some() || dev.is_some_and(|o| o < 0.9), "development at {dev:?}");
    assert!(prs.is_some_and(|o| o < 0.9), "prs at {prs:?}");
}

#[test]
fn the_card_s_sections_stay_put_when_one_shows_up_above_them() {
    use jbb_core::jira::DevelopmentSummary;
    let mut rt = runtime_with_size(crate::shell::scene_demo, (1320.0, 1440.0));
    let issue = "10042".to_owned();
    let mut d = detail(&rt, TOP);
    d.card.id.clone_from(&issue);
    deliver(&mut rt, from_jira(d));
    deliver(&mut rt, Ev::DevelopmentSummary { issue: issue.clone(), summary: Ok(DevelopmentSummary { commits: 8, ..Default::default() }) });
    deliver(&mut rt, Ev::Development { issue, found: Ok(Some(jbb_core::github::Found::default())) });
    // The fields, read on a timer, come in above Desenvolvimento and the pull requests: these
    // keep fading in as they were, never drawn again from nothing.
    let mut last = (0.0, 0.0);
    for _ in 0..20 {
        rt.frame(0.05);
        let now = (drawn(&rt, "detail-development").unwrap_or(0.0), drawn(&rt, "detail-prs").unwrap_or(0.0));
        assert!(now.0 >= last.0 && now.1 >= last.1, "faded in again: {last:?} then {now:?}");
        last = now;
    }
    assert!(drawn(&rt, "fields-reading").is_some(), "the fields came in above");
}

/// The reading over, the sweep goes in the frame the cards start back to full tone, the list's
/// and the board's: never left running, fading, over cards already whole.
#[test]
fn the_sweep_goes_with_the_reading_not_after_the_cards() {
    for scene in [crate::shell::scene_demo as fn(&mut App), crate::shell::scene_board] {
        let mut rt = runtime(scene);
        let id = rt.state.current.clone();
        let board = rt.state.on_board();
        let (sweep, cards) = if board { ("board-sweep-run", "board-scroll") } else { ("list-sweep-run", "list-rows") };
        let req = rt.state.lists[&id].req;
        let read = rt.state.lists[&id].cards.clone();
        list_answer(&mut rt, &id, req, read.clone());
        advance(&mut rt, 1.0);
        rt.state.fetch_list(&id);
        redraw(&mut rt);
        advance(&mut rt, 1.0);
        assert!(rt.find(sweep).is_some(), "read again (board: {board})");
        let req = rt.state.lists[&id].req;
        list_answer(&mut rt, &id, req, read);
        let tone = drawn(&rt, cards).expect("the cards");
        assert!(tone < 1.0, "the cards on their way back to full tone, at {tone} (board: {board})");
        let left = rt.elements().iter().find(|e| e.key.as_deref() == Some(sweep)).map(|e| e.opacity);
        assert_eq!(left, None, "the sweep gone with the reading (board: {board})");
    }
}
