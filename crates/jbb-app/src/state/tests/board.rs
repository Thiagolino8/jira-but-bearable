use super::*;
use std::collections::HashSet;
use crate::filters::Dim;
use crate::{engine, kanban, shell::scene_board, state::Menu};

fn board() -> Runtime<App> {
    runtime(scene_board)
}

/// The column of the board titled `title`, by id.
fn board_col(rt: &Runtime<App>, title: &str) -> String {
    rt.state.board_layout().cols.iter().find(|c| c.title == title).map(|c| c.id.clone()).unwrap_or_else(|| panic!("column {title}"))
}

fn status_of(rt: &Runtime<App>, key: &str) -> String {
    status_name(rt, key).unwrap_or_default()
}

/// Jira's answer to the transitions the board asked for `key`: one into each of `to`.
fn moves(rt: &mut Runtime<App>, key: &str, to: &[(&str, jbb_core::model::Category)]) {
    let req = rt.state.status_req(key).expect("transitions asked");
    let list = to.iter().map(|(n, c)| jbb_core::model::Transition { id: format!("t-{n}"), name: (*n).into(), to: jbb_core::model::Status { id: (*n).into(), name: (*n).into(), category: *c } }).collect();
    rt.state.engine.emit(Ev::Transitions { key: key.into(), req, list: Ok(list) });
    rt.frame(0.2);
}

#[test]
fn v_shows_the_list_as_a_board_and_back() {
    let mut rt = demo();
    assert!(!rt.state.on_board());
    typed(&mut rt, "v");
    assert!(rt.state.on_board());
    assert!(rt.find("board-pane").is_some());
    typed(&mut rt, "v");
    assert!(!rt.state.on_board());
    assert!(rt.find("list-pane").is_some());
}

#[test]
fn the_board_picker_loads_a_board_outside_the_list_project() {
    let mut rt = board();
    let mut outside = rt.state.list_board().cloned().expect("the list's board");
    outside.id = 42;
    outside.name = "Outro projeto".into();

    let (x, y) = rt.find("board-picker").expect("the board selector in the header");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(TICK);
    assert!(rt.state.engine.waits(|c| matches!(c, engine::Cmd::BoardCatalog)));
    rt.state.engine.emit(Ev::BoardCatalog(Ok(vec![jbb_core::board::BoardSummary { id: outside.id, name: outside.name.clone(), kind: String::new() }])));
    rt.frame(TICK);

    let (x, y) = rt.find("board-pick-42").expect("the board from the site catalog");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(TICK);
    assert!(rt.state.engine.waits(|c| matches!(c, engine::Cmd::BoardConfig { board: 42 })));
    assert!(rt.state.list_board().is_none(), "no project board is substituted while loading");
    redraw(&mut rt);
    assert_loading_columns(&rt);

    let epoch = rt.state.engine.boards_epoch();
    rt.state.engine.emit(Ev::BoardConfig { id: outside.id, board: Ok(Some(outside)), epoch, read_at: std::time::Instant::now() });
    rt.frame(TICK);
    assert_eq!(rt.state.board_layout().board, Some((42, "Outro projeto".into())));
    redraw(&mut rt);
    assert!(rt.find("board-skeleton").is_none());
    assert_ne!(text_of(&rt, "board-notice").as_deref(), Some("Carregando colunas…"));

    rt.state.open_menu(Menu::BoardColumns);
    rt.invalidate();
    rt.frame(TICK);
    assert!(rt.find("board-cols-Board").is_some());
    assert!(rt.find("board-pick-42").is_none(), "the columns menu only contains column settings");
}

fn redraw(rt: &mut Runtime<App>) {
    rt.invalidate();
    rt.frame(TICK);
}

/// The text of the element keyed `key`, when drawn.
fn text_of(rt: &Runtime<App>, key: &str) -> Option<String> {
    rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key) && !e.exiting).and_then(|e| e.text)
}

/// The board waits on its Jira board's columns: drawn as loading, with no columns by status
/// meanwhile, and the list's cards counted.
fn assert_loading_columns(rt: &Runtime<App>) {
    assert!(rt.state.board_columns_pending());
    assert!(rt.state.board_layout().cols.is_empty(), "no columns by status meanwhile");
    assert!(rt.find("board-skeleton").is_some(), "the board drawn as loading");
    assert!(rt.find("board-sweep-run").is_none(), "the skeleton says it already");
    assert_eq!(text_of(rt, "board-notice").as_deref(), Some("Carregando colunas…"));
    assert_eq!(text_of(rt, "board-count"), Some(rt.state.cards().len().to_string()));
}

/// The board laid out by status, as it falls back to without its Jira board's columns.
fn assert_by_status(rt: &Runtime<App>) {
    assert!(!rt.state.board_columns_pending());
    let lay = rt.state.board_layout();
    assert!(lay.board.is_none() && !lay.cols.is_empty() && lay.cols.iter().all(|c| !c.id.starts_with('b')), "{:?}", lay.cols);
    assert!(rt.find("board-skeleton").is_none());
}

#[test]
fn a_picked_board_that_fails_shows_by_status_while_read_again() {
    let mut rt = board();
    rt.state.pick_board(42);
    redraw(&mut rt);
    assert_loading_columns(&rt);

    let epoch = rt.state.engine.boards_epoch();
    deliver(&mut rt, Ev::BoardConfig { id: 42, board: Err("Jira fora do ar".into()), epoch, read_at: std::time::Instant::now() });
    redraw(&mut rt);
    assert_by_status(&rt);
    assert_eq!(text_of(&rt, "board-notice").as_deref(), Some("Colunas indisponíveis"));

    // Read again after a while: what's shown stays, and says the same.
    advance(&mut rt, 61.0);
    assert_eq!(rt.state.boards_asked.get(&crate::state::board::BoardSource::Picked(42)), Some(&None), "read again");
    redraw(&mut rt);
    assert_by_status(&rt);
    // Said in the notice, not by fading the board every minute while Jira is out.
    assert_eq!(rt.state.shown().notice(), Some(("Colunas indisponíveis · tentando de novo", true)));
    assert!(rt.find("board-notice").is_some());
    assert_signs_agree(&mut rt);
    assert!(rt.find("board-sweep-run").is_none());
}

#[test]
fn a_picked_board_found_gone_shows_by_status_while_read_again() {
    let mut rt = board();
    rt.state.pick_board(42);
    let epoch = rt.state.engine.boards_epoch();
    deliver(&mut rt, Ev::BoardConfig { id: 42, board: Ok(None), epoch, read_at: std::time::Instant::now() });
    redraw(&mut rt);
    assert_by_status(&rt);
    assert_eq!(text_of(&rt, "board-notice").as_deref(), Some("Colunas indisponíveis"));

    advance(&mut rt, 61.0);
    assert_eq!(rt.state.boards_asked.get(&crate::state::board::BoardSource::Picked(42)), Some(&None), "read again");
    redraw(&mut rt);
    assert_by_status(&rt);
    // Said in the notice, not by fading the board every minute while Jira is out.
    assert_eq!(rt.state.shown().notice(), Some(("Colunas indisponíveis · tentando de novo", true)));
    assert!(rt.find("board-notice").is_some());
    assert_signs_agree(&mut rt);
    assert!(rt.find("board-sweep-run").is_none());
}

#[test]
fn a_project_with_no_board_shows_by_status_while_read_again() {
    let mut rt = board();
    rt.state.project_boards.remove("PAG");
    rt.state.board_copies.clear();
    no_boards(&mut rt);
    redraw(&mut rt);
    assert_by_status(&rt);

    // Read again by the clock: still by status, unremarked.
    advance(&mut rt, 301.0);
    assert_eq!(rt.state.boards_asked.get(&crate::state::board::BoardSource::Project("PAG".into())), Some(&None), "read again");
    redraw(&mut rt);
    assert_by_status(&rt);
    assert_eq!(text_of(&rt, "board-notice"), None);
}

#[test]
fn the_project_s_boards_on_their_way_show_the_board_loading() {
    let mut rt = board();
    let (boards, _) = rt.state.project_boards.remove("PAG").expect("the project's boards");
    rt.state.board_copies.clear();
    let source = crate::state::board::BoardSource::Project("PAG".into());
    assert_eq!(rt.state.boards_asked.get(&source), Some(&None), "asked for when the list came");
    redraw(&mut rt);
    assert_loading_columns(&rt);

    let epoch = rt.state.engine.boards_epoch();
    let answer = |boards| Ev::ProjectBoards { project: "PAG".into(), boards, statuses: Vec::new(), epoch, read_at: std::time::Instant::now(), complete: true };
    deliver(&mut rt, answer(Err("Jira fora do ar".into())));
    redraw(&mut rt);
    assert_by_status(&rt);
    assert_eq!(text_of(&rt, "board-notice"), None, "a project may have no board: by status, unremarked");

    advance(&mut rt, 61.0);
    assert_eq!(rt.state.boards_asked.get(&source), Some(&None), "read again");
    redraw(&mut rt);
    assert_by_status(&rt);

    deliver(&mut rt, answer(Ok(boards)));
    assert_eq!(rt.state.board_layout().board, Some((7, "Pagamentos".into())));
}

#[test]
fn a_pick_made_before_project_discovery_uses_the_project_once_known() {
    let mut rt = board();
    let (mut project_boards, _) = rt.state.project_boards.remove("PAG").expect("the project's boards");
    let picked = project_boards.pop().expect("a board of the project");
    assert!(picked.filter_id.is_none());
    let key = rt.state.selected.as_deref().expect("a selected card");
    let index = rt.state.cards().iter().position(|c| c.key == key).expect("the card in the list");
    let epoch = rt.state.engine.boards_epoch();

    rt.state.pick_board(picked.id);
    assert!(rt.state.view_prefs().picked_project.is_none());
    rt.state.engine.emit(Ev::BoardConfig { id: picked.id, board: Ok(Some(picked.clone())), epoch, read_at: std::time::Instant::now() });
    rt.frame(TICK);
    let layout = rt.state.board_layout();
    assert_eq!(layout.find(index).map(|(col, _)| layout.cols[col].id.as_str()), Some("off"));

    rt.state.engine.emit(Ev::ProjectBoards { project: "PAG".into(), boards: Ok(vec![picked]), statuses: Vec::new(), epoch, read_at: std::time::Instant::now(), complete: true });
    rt.frame(TICK);
    let layout = rt.state.board_layout();
    assert!(layout.find(index).is_some_and(|(col, _)| layout.cols[col].id != "off"));
}

#[test]
fn keys_walk_the_board_by_column_and_card() {
    let mut rt = board();
    let cols: Vec<String> = rt.state.board_layout().cols.iter().map(|c| c.title.clone()).collect();
    assert_eq!(cols, ["A fazer", "Em desenvolvimento", "Em revisão", "Concluído"], "the Jira board's columns, in order");
    let start = rt.state.selected.clone().expect("a card selected");
    assert_eq!(status_of(&rt, &start), "Em desenvolvimento");
    typed(&mut rt, "h");
    let left = rt.state.selected.clone().unwrap_or_default();
    assert_eq!(status_of(&rt, &left), "A fazer");
    press(&mut rt, Key::Right, Mods::default());
    assert_eq!(status_of(&rt, rt.state.selected.as_deref().unwrap_or_default()), "Em desenvolvimento");
    typed(&mut rt, "j");
    let below = rt.state.selected.clone().unwrap_or_default();
    assert_eq!(status_of(&rt, &below), "Em desenvolvimento");
    assert_ne!(below, start);
    typed(&mut rt, "k");
    assert_eq!(rt.state.selected.as_deref(), Some(start.as_str()));
    press(&mut rt, Key::Enter, Mods::default());
    assert!(rt.state.board_detail, "Enter opens the card beside the board");
    press(&mut rt, Key::Escape, Mods::default());
    assert!(!rt.state.board_detail);
    // Folded, a column is passed over.
    typed(&mut rt, "h");
    typed(&mut rt, "x");
    let todo = board_col(&rt, "A fazer");
    assert!(rt.state.view_prefs().collapsed.contains(&todo), "folded in this list only");
    assert_eq!(status_of(&rt, rt.state.selected.as_deref().unwrap_or_default()), "Em desenvolvimento");
    typed(&mut rt, "h");
    assert_eq!(status_of(&rt, rt.state.selected.as_deref().unwrap_or_default()), "Em desenvolvimento");
}

#[test]
fn shift_l_carries_the_card_to_the_next_column() {
    use jbb_core::model::Category::*;
    let mut rt = board();
    let key = rt.state.selected.clone().unwrap_or_default();
    typed(&mut rt, "L");
    let review = board_col(&rt, "Em revisão");
    assert_eq!(rt.state.moving.get(&key).map(|m| m.col.id.clone()), Some(review.clone()), "shown there at once");
    let l = rt.state.board_layout();
    let i = rt.state.cards().iter().position(|c| c.key == key).unwrap_or_default();
    assert_eq!(l.find(i).map(|(c, _)| l.cols[c].id.clone()), Some(review));
    moves(&mut rt, &key, &[("A fazer", ToDo), ("Em revisão", InProgress)]);
    assert!(rt.state.moving.is_empty());
    assert_eq!(status_of(&rt, &key), "Em revisão");
    // Already moving: a second carry waits for the first.
    typed(&mut rt, "L");
    assert!(rt.state.toast.as_ref().is_some_and(|t| t.text.contains("salvando")));
}

#[test]
fn a_card_already_under_way_moved_on_stays_nobody_s() {
    use jbb_core::model::Category::*;
    let mut rt = board();
    let key = "PAG-1224";
    let dev = jbb_core::model::Status { id: "Em desenvolvimento".into(), name: "Em desenvolvimento".into(), category: InProgress };
    for c in rt.state.lists.values_mut().flat_map(|l| l.cards.iter_mut()).filter(|c| c.key == key) {
        c.status = dev.clone();
    }
    assert!(rt.state.card(key).is_some_and(|c| c.assignee.is_none() && c.status == dev));
    rt.state.selected = Some(key.into());
    typed(&mut rt, "L");
    moves(&mut rt, key, &[("Em revisão", InProgress)]);
    assert_eq!(status_of(&rt, key), "Em revisão");
    rt.state.engine.emit(Ev::Changed { key: key.into(), change: Change::Card, what: String::new(), result: Ok(()) });
    rt.frame(0.3);
    assert!(!rt.state.engine.waits(|c| matches!(c, engine::Cmd::TakeIfFree { .. })), "not a start");
}

#[test]
fn a_board_s_filter_is_asked_again_for_cards_changed_and_old_answers_drop() {
    let mut rt = board();
    if let Some((bs, _)) = rt.state.project_boards.get_mut("PAG") {
        bs[0].filter_id = Some(10);
    }
    // Ids as Jira has them (the demo's cards have none).
    for c in rt.state.lists.values_mut().flat_map(|l| l.cards.iter_mut()) {
        c.id = c.key.trim_start_matches("PAG-").to_owned();
    }
    rt.state.set_columns(kanban::Columns::Board);
    rt.frame(0.1);
    let key = "PAG-1224";
    let id = rt.state.card(key).map(|c| c.id.clone()).unwrap_or_default();
    let asked = |rt: &Runtime<App>| rt.state.engine.waits(|c| matches!(c, engine::Cmd::BoardMembers { ids, .. } if ids.iter().any(|(i, _)| *i == id)));
    assert!(asked(&rt));
    let off = |rt: &Runtime<App>| rt.state.board_layout().cols.iter().any(|c| c.title == "Fora do board");
    let predicate = rt.state.list_board().and_then(|b| b.predicate()).unwrap_or_default();
    let left_out = |seq| Ev::BoardMembers { predicate: predicate.clone(), seq, picked: std::collections::HashSet::new(), settled: std::collections::HashSet::from([id.clone()]) };
    // The board read again before the answer came: the answer was to the filter as it was.
    let boards = rt.state.project_boards.get("PAG").map(|(b, _)| b.clone()).unwrap_or_default();
    let epoch = rt.state.engine.boards_epoch();
    rt.state.engine.emit(Ev::ProjectBoards { project: "PAG".into(), boards: Ok(boards), statuses: Vec::new(), epoch, read_at: std::time::Instant::now(), complete: true });
    rt.frame(0.1);
    rt.state.engine.emit(left_out(1));
    rt.frame(0.1);
    assert!(!off(&rt), "an answer to the old reading says nothing");
    rt.state.engine.emit(left_out(2));
    rt.frame(0.1);
    assert!(off(&rt));
    // The refresh updates the board and the other lists in a batch. Its old membership
    // answer and the cached choices in its assignee shortcuts both expire.
    let old_choices = rt.state.filter_choices(Dim::Assignee).to_vec();
    assert!(old_choices.iter().any(|c| c.label == "Bia Santos"));
    rt.state.refresh();
    let list = rt.state.list().unwrap();
    let (jql, req) = (list.jql.clone(), list.req);
    let mut cards = list.cards.clone();
    assert!(cards.len() >= super::super::INDEX_BATCH_MIN);
    for c in &mut cards {
        rt.state.known.insert(c.key.clone(), c.clone());
        c.updated_ms += 1_000;
        c.assignee = None;
    }
    deliver(&mut rt, Ev::List { id: "sprint".into(), jql, req, cards: Ok(cards), projects: None });
    assert!(rt.state.lists["mine"].cards.iter().all(|c| c.assignee.is_none()));
    assert!(rt.state.filter_choices(Dim::Assignee).iter().all(|c| c.label != "Bia Santos"));
    // Asked again, its last answer still on screen meanwhile (it doesn't jump columns), faded.
    assert!(asked(&rt));
    assert!(off(&rt));
    let i = rt.state.cards().iter().position(|c| c.id == id).expect("the card in the list");
    assert!(rt.state.board_layout().unsure.contains(&i));
    // An answer about it as it was, late: not taken for it as it is.
    rt.state.engine.emit(left_out(2));
    rt.frame(0.1);
    assert!(rt.state.board_layout().unsure.contains(&i));
    // A question that failed: no longer being checked, so not faded as on its way.
    let seq = rt.state.members_seq;
    let empty = std::collections::HashSet::new;
    rt.state.engine.emit(Ev::BoardMembers { predicate: predicate.clone(), seq, picked: empty(), settled: empty() });
    rt.frame(0.1);
    assert!(!rt.state.board_layout().unsure.contains(&i));
    assert!(off(&rt), "its last answer still stands");
    // The answer about it as it is decides.
    let it = std::collections::HashSet::from([id.clone()]);
    rt.state.engine.emit(Ev::BoardMembers { predicate: predicate.clone(), seq, picked: it.clone(), settled: it });
    rt.frame(0.1);
    assert!(!off(&rt));
    assert!(!rt.state.board_layout().unsure.contains(&i));
}

#[test]
fn boot_keeps_the_newest_cached_copy_across_the_board_and_favorites() {
    let mut rt = board();
    let mut older = rt.state.cards().to_vec();
    for c in &mut older {
        c.id = c.key.trim_start_matches("PAG-").to_owned();
    }
    let mut newer = older.clone();
    for c in &mut newer {
        c.updated_ms += 1_000;
        c.assignee = None;
    }
    assert!(newer.len() >= super::super::INDEX_BATCH_MIN);
    rt.state.lists.clear();
    rt.state.known.clear();
    deliver(&mut rt, Ev::Booted {
        me: None,
        lists: vec![("sprint".into(), older, testing::NOW - 1_000), ("mine".into(), newer.clone(), testing::NOW)],
        filters: Vec::new(),
        projects: (0, vec!["PAG".into()]),
        capture_project: None,
        boards: Default::default(),
    });
    assert_eq!(rt.state.cards(), newer);
    assert_eq!(rt.state.lists["mine"].cards, newer);
    assert!(rt.state.filter_choices(Dim::Assignee).iter().all(|c| c.label != "Bia Santos"));
}

#[test]
fn boot_places_the_cards_as_the_board_s_filter_last_answered() {
    let mut rt = board();
    // A card of another project the board's filter took in, as the cache remembers.
    let (key, id) = ("PAG-1201", "1201");
    for c in rt.state.lists.values_mut().flat_map(|l| l.cards.iter_mut()) {
        c.id = c.key.trim_start_matches("PAG-").to_owned();
        if c.key == key {
            c.project_key = "QA".into();
        }
    }
    if let Some((bs, _)) = rt.state.project_boards.get_mut("PAG") {
        bs[0].filter_id = Some(10);
    }
    rt.state.set_columns(kanban::Columns::Board);
    let predicate = rt.state.list_board().and_then(|b| b.predicate()).expect("the board's filter");
    let board = rt.state.list_board().map(|b| (b.id, b.name.clone()));
    let cards = rt.state.cards().to_vec();
    let version = cards.iter().find(|c| c.key == key).map(|c| c.updated_ms).expect("the card");
    let current = rt.state.current.clone();
    // A new start: nothing read from Jira yet, only the cache.
    let (boards, _) = rt.state.project_boards.remove("PAG").expect("the project's boards");
    rt.state.board_copies.clear();
    rt.state.boards_asked.clear();
    rt.state.lists.clear();
    rt.state.known.clear();
    rt.state.board_members.clear();
    let kept = engine::KeptBoards {
        projects: std::collections::HashMap::from([("PAG".to_owned(), (testing::NOW, boards.into_iter().map(|b| (testing::NOW, b)).collect()))]),
        members: std::collections::HashMap::from([(predicate.clone(), (testing::NOW, std::collections::HashMap::from([(id.to_owned(), (true, version - 1_000, testing::NOW))])))]),
        ..Default::default()
    };
    deliver(&mut rt, Ev::Booted { me: None, lists: vec![(current, cards, testing::NOW)], filters: Vec::new(), projects: (0, vec!["PAG".into()]), capture_project: None, boards: Box::new(kept) });
    let lay = rt.state.board_layout();
    assert_eq!(lay.board, board, "the board's own columns at once");
    assert!(!lay.cols.iter().any(|c| c.title == "Fora do board"), "on the board as last answered, not out as one of another project");
    assert!(rt.state.engine.waits(|c| matches!(c, engine::Cmd::ProjectBoards { project } if project == "PAG")), "its boards read again");
    assert!(rt.state.engine.waits(|c| matches!(c, engine::Cmd::BoardMembers { predicate: p, ids, .. } if *p == predicate && ids.iter().any(|(i, _)| i == id))), "asked again");
    // Nothing moves by columns Jira hasn't confirmed: they may lead elsewhere now.
    let other = rt.state.cards().iter().find(|c| c.key != key && c.status.category != jbb_core::model::Category::Done).map(|c| c.key.clone()).expect("another card");
    reselect(&mut rt, &other);
    typed(&mut rt, "L");
    assert!(!rt.state.moving.contains_key(&other));
    assert_eq!(notice(&rt), said("Confirmando as colunas do board Pagamentos com o Jira. Tente de novo em instantes", true));
    let boards = rt.state.project_boards.get("PAG").map(|(b, _)| b.clone()).unwrap_or_default();
    let epoch = rt.state.engine.boards_epoch();
    deliver(&mut rt, Ev::ProjectBoards { project: "PAG".into(), boards: Ok(boards), statuses: Vec::new(), epoch, read_at: std::time::Instant::now(), complete: true });
    typed(&mut rt, "L");
    assert!(rt.state.moving.contains_key(&other), "confirmed: moves");
}

#[test]
fn a_reading_in_part_keeps_the_boards_in_their_order() {
    let mut rt = board();
    let col = |name: &str| jbb_core::board::Column { name: name.into(), statuses: vec![name.into()], max: None };
    let a = jbb_core::board::Board { id: 1, name: "A".into(), columns: vec![col("A fazer")], ..Default::default() };
    let b = jbb_core::board::Board { id: 2, name: "B".into(), columns: vec![col("A fazer")], ..Default::default() };
    let epoch = rt.state.engine.boards_epoch();
    let read = |boards, complete| Ev::ProjectBoards { project: "PAG".into(), boards: Ok(boards), statuses: Vec::new(), epoch, read_at: std::time::Instant::now(), complete };
    deliver(&mut rt, read(vec![a.clone(), b.clone()], true));
    let b2 = jbb_core::board::Board { name: "B novo".into(), ..b };
    deliver(&mut rt, read(vec![b2.clone()], false));
    assert_eq!(rt.state.project_boards["PAG"].0, [a.clone(), b2.clone()], "B read again in its place, A left as it was");
    // As kept by the cache: a reading in part confirms only the boards it brought.
    let source = |id| (super::super::board::BoardSource::Project("PAG".into()), id);
    rt.state.boards_cached.extend([source(1), source(2)]);
    deliver(&mut rt, read(vec![b2.clone()], false));
    assert!(rt.state.boards_cached.contains(&source(1)) && !rt.state.boards_cached.contains(&source(2)));
    deliver(&mut rt, read(vec![b2], true));
    assert!(rt.state.boards_cached.is_empty(), "read whole: A is gone");
}

#[test]
fn boot_shows_the_newest_kept_copy_of_a_picked_board() {
    let mut rt = board();
    let (board, _) = rt.state.project_boards.remove("PAG").expect("the project's boards");
    let id = board[0].id;
    let named = |name: &str| jbb_core::board::Board { name: name.into(), ..board[0].clone() };
    let view = rt.state.kanban.views.entry(rt.state.current.clone()).or_default();
    view.picked = Some(id);
    view.picked_project = Some("PAG".into());
    rt.state.board_copies.clear();
    let boot = |rt: &mut Runtime<App>, picked| {
        let kept = engine::KeptBoards {
            projects: std::collections::HashMap::from([("PAG".to_owned(), (testing::NOW - 1_000, vec![(testing::NOW - 1_000, named("Novo"))]))]),
            picked: std::collections::HashMap::from([(id, picked)]),
            ..Default::default()
        };
        rt.state.boards_kept(kept);
    };
    // Picked earlier, read with its project later: the later copy shows.
    boot(&mut rt, (testing::NOW - 60_000, Some(named("Velho"))));
    assert_eq!(rt.state.list_board().map(|b| b.name.as_str()), Some("Novo"));
    // Found gone after that: not shown as it was.
    rt.state.project_boards.clear();
    rt.state.board_copies.clear();
    boot(&mut rt, (testing::NOW, None));
    assert!(rt.state.list_board().is_none());
}

#[test]
fn a_reading_in_part_dates_only_the_boards_it_brought() {
    let mut rt = board();
    let (boards, _) = rt.state.project_boards.remove("PAG").expect("the project's boards");
    let id = boards[0].id;
    let named = |name: &str| jbb_core::board::Board { name: name.into(), ..boards[0].clone() };
    let other = jbb_core::board::Board { id: id + 1, name: "Outro".into(), ..boards[0].clone() };
    let view = rt.state.kanban.views.entry(rt.state.current.clone()).or_default();
    view.picked = Some(id);
    view.picked_project = Some("PAG".into());
    rt.state.board_copies.clear();
    let mut kept = engine::KeptBoards::default();
    kept.keep_project("PAG", 10, &[named("Das 10h"), other.clone()], true);
    kept.keep_picked(id, 11, Some(named("Das 11h")));
    // A reading in part, later, without the board: its copy is still the one of 10h.
    kept.keep_project("PAG", 12, std::slice::from_ref(&other), false);
    assert_eq!(kept.projects["PAG"].1.iter().map(|(at, b)| (*at, b.id)).collect::<Vec<_>>(), [(10, id), (12, id + 1)]);
    // An older reading, whole, landing late: nothing over the newer.
    kept.keep_project("PAG", 9, &[named("Das 9h")], true);
    kept.keep_picked(id, 8, None);
    assert_eq!(kept.projects["PAG"].1.len(), 2);
    // A whole reading started before the one in part that brought a new board, written after it:
    // the new board stays.
    let new = jbb_core::board::Board { id: id + 2, name: "Novo".into(), ..boards[0].clone() };
    kept.keep_project("PAG", 14, std::slice::from_ref(&new), false);
    kept.keep_project("PAG", 13, &[named("Das 13h")], true);
    assert_eq!(kept.projects["PAG"].1.iter().map(|(at, b)| (*at, b.id)).collect::<Vec<_>>(), [(13, id), (14, id + 2)]);
    kept.keep_picked(id, 13, Some(named("Das 11h")));
    rt.state.boards_kept(kept);
    assert_eq!(rt.state.list_board().map(|b| b.name.as_str()), Some("Das 11h"));
}

/// The project's boards read whole, as Jira has them now: confirmed this session.
fn boards_confirmed(rt: &mut Runtime<App>) {
    let boards = rt.state.project_boards.get("PAG").map(|(b, _)| b.clone()).unwrap_or_default();
    let epoch = rt.state.engine.boards_epoch();
    deliver(rt, Ev::ProjectBoards { project: "PAG".into(), boards: Ok(boards), statuses: Vec::new(), epoch, read_at: std::time::Instant::now(), complete: true });
}

/// What the board shows of its reading, as drawn: the skeleton, the sweep, something faded as
/// read again (the columns whole, or a card placed by a guess), and the header's words on it.
fn signs(rt: &mut Runtime<App>) -> (bool, bool, bool, String) {
    redraw(rt);
    rt.frame(1.0);
    let words = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("board-status") && !e.exiting).and_then(|e| e.text.filter(|t| !t.is_empty()).or(e.label)).unwrap_or_default();
    let whole = rt.presented("board-scroll").is_some_and(|(_, o)| o < 0.9);
    let guess = rt.state.cards().iter().any(|c| rt.presented(&format!("bcard-{}", c.key)).is_some_and(|(_, o)| (o - crate::ui::pending::STALE).abs() < 0.01));
    (rt.find("board-skeleton").is_some(), rt.find("board-sweep-run").is_some(), whole || guess, words)
}

/// The waiting signs, as drawn, tell one story: the sweep, what's faded as read again and the
/// header's "atualizando" come together, or not at all; the skeleton goes with neither.
fn assert_signs_agree(rt: &mut Runtime<App>) {
    let (skeleton, sweep, faded, words) = signs(rt);
    assert_eq!(sweep, faded, "the sweep goes with the fade (\"{words}\")");
    assert_eq!(sweep, words == "atualizando", "the header says what the sweep does (\"{words}\")");
    let nav = rt.find(&format!("nav-loading-{}", rt.state.current_section())).is_some();
    assert_eq!(nav, sweep || words == "carregando", "the list's row in the sidebar waits as its pane says (\"{words}\")");
    assert!(!(skeleton && sweep), "the skeleton says it already");
}

#[test]
fn every_reading_shows_one_story() {
    let fresh = |w: &str| w.starts_with("atualizado");
    // Read, nothing on its way.
    let mut rt = board();
    boards_confirmed(&mut rt);
    let id = rt.state.current.clone();
    let (sk, sw, fd, w) = signs(&mut rt);
    assert!(!sk && !sw && !fd && fresh(&w), "read: {w}");
    // Read again: what's shown stays, faded, under the sweep.
    rt.state.fetch_list(&id);
    assert_eq!(signs(&mut rt), (false, true, true, "atualizando".into()));
    // Its reading failed: what's shown stays, said so, not faded.
    let l = rt.state.lists.get_mut(&id).expect("the list");
    l.loading = false;
    l.error = Some("Jira fora do ar".into());
    assert_eq!(signs(&mut rt), (false, false, false, "Falhou ao atualizar".into()));

    // Another query's cards while the new one is read.
    let mut rt = board();
    boards_confirmed(&mut rt);
    rt.state.lists.get_mut(&id).expect("the list").fetched_ms = 0;
    rt.state.fetch_list(&id);
    assert!(rt.state.showing_previous_query());
    assert_eq!(signs(&mut rt), (false, true, true, "atualizando".into()));

    // The first reading: the skeleton, loading, nothing faded.
    let mut rt = board();
    boards_confirmed(&mut rt);
    let l = rt.state.lists.get_mut(&id).expect("the list");
    l.cards.clear();
    l.fetched_ms = 0;
    rt.state.rebuild_rows();
    rt.state.fetch_list(&id);
    assert_eq!(signs(&mut rt), (true, false, false, "carregando".into()));

    // The board's columns on their way: the skeleton, loading, the list idle or read again.
    let mut rt = board();
    rt.state.pick_board(42);
    assert_eq!(signs(&mut rt), (true, false, false, "carregando".into()));
    rt.state.fetch_list(&id);
    assert_eq!(signs(&mut rt), (true, false, false, "carregando".into()), "not \"atualizado\" with the list on its way");
}

#[test]
fn a_board_confirmed_read_again_by_the_clock_stays_as_it_is() {
    let mut rt = board();
    boards_confirmed(&mut rt);
    assert!(!rt.state.shown().columns_reading());
    let later = rt.state.now + 3_600.0;
    crate::shell::poll(&mut rt.state, later, &mut Tx::default());
    assert_eq!(rt.state.boards_asked.get(&crate::state::board::BoardSource::Project("PAG".into())), Some(&None), "read again");
    // Columns this session confirmed rarely change: read again quietly.
    assert!(!rt.state.shown().refreshing());
    assert_signs_agree(&mut rt);
    assert!(rt.state.board_layout().unsure.is_empty(), "no card shown as a guess");
}

#[test]
fn a_board_found_changed_in_jira_redraws_faded_while_read_again() {
    let mut rt = board();
    boards_confirmed(&mut rt);
    // An advance found the board changed in Jira: what's shown is known to be old.
    rt.state.engine.forget_board_now(7);
    let later = rt.state.now + 1.0;
    assert!(crate::shell::poll(&mut rt.state, later, &mut Tx::default()), "redrawn to show it faded");
    assert!(rt.state.engine.waits(|c| matches!(c, engine::Cmd::ProjectBoards { project } if project == "PAG")), "read again at once");
    assert!(rt.state.shown().refreshing());
    assert_signs_agree(&mut rt);
    // Read: confirmed again, nothing faded.
    boards_confirmed(&mut rt);
    assert!(!rt.state.shown().refreshing());
    assert_signs_agree(&mut rt);
}

#[test]
fn a_board_kept_by_the_cache_fades_till_confirmed() {
    let mut rt = board();
    let (boards, _) = rt.state.project_boards.remove("PAG").expect("the project's boards");
    rt.state.board_copies.clear();
    let mut kept = engine::KeptBoards::default();
    kept.keep_project("PAG", 10, &boards, true);
    rt.state.boards_kept(kept);
    rt.state.ask_boards();
    assert!(rt.state.list_board().is_some(), "shown as the cache kept it");
    assert!(rt.state.shown().refreshing(), "its columns may lead elsewhere now");
    assert_signs_agree(&mut rt);
    let epoch = rt.state.engine.boards_epoch();
    deliver(&mut rt, Ev::ProjectBoards { project: "PAG".into(), boards: Ok(boards), statuses: Vec::new(), epoch, read_at: std::time::Instant::now(), complete: true });
    assert!(!rt.state.shown().refreshing());
    assert_signs_agree(&mut rt);
}

/// The recordings: Meu trabalho on a board picked, its filter's answers known, switched to
/// another list whose cards are mostly of another project. Once the list is read, the board
/// doesn't stay faded whole while that project's boards are read, and each card the filter
/// answered this session stays at full tone: only the guesses fade, under the sweep, the header
/// saying "atualizando", all of it till the filter answers.
#[test]
fn a_list_read_on_a_picked_board_stays_clear_while_another_project_s_boards_are_read() {
    let mut rt = board();
    if let Some((bs, _)) = rt.state.project_boards.get_mut("PAG") {
        bs[0].filter_id = Some(10);
    }
    for c in rt.state.lists.values_mut().flat_map(|l| l.cards.iter_mut()) {
        c.id = c.key.trim_start_matches("PAG-").to_owned();
    }
    let b7 = rt.state.project_boards.get("PAG").map(|(b, _)| b[0].clone()).expect("board 7");
    rt.state.pick_board(7);
    rt.frame(0.1);
    let epoch = rt.state.engine.boards_epoch();
    deliver(&mut rt, Ev::BoardConfig { id: 7, board: Ok(Some(b7.clone())), epoch, read_at: std::time::Instant::now() });
    deliver(&mut rt, Ev::ProjectBoards { project: "PAG".into(), boards: Ok(vec![b7.clone()]), statuses: Vec::new(), epoch, read_at: std::time::Instant::now(), complete: true });
    let predicate = b7.predicate().expect("the board's filter");
    let all: HashSet<String> = rt.state.cards().iter().map(|c| c.id.clone()).collect();
    let seq = rt.state.members_seq;
    deliver(&mut rt, Ev::BoardMembers { predicate, seq, picked: all.clone(), settled: all.clone() });
    assert_signs_agree(&mut rt);

    // The list read again with cards mostly of another project: its boards are read now.
    let id = rt.state.current.clone();
    let mut cards = rt.state.lists[&id].cards.clone();
    let n = cards.len();
    for (i, c) in cards.iter_mut().enumerate() {
        if i * 3 < n * 2 {
            c.project_key = "OUT".into();
            c.id = format!("9{}", c.id);
        }
    }
    let answered: Vec<String> = cards.iter().filter(|c| all.contains(&c.id)).map(|c| c.key.clone()).collect();
    let guessed: Vec<String> = cards.iter().filter(|c| !all.contains(&c.id)).map(|c| c.key.clone()).collect();
    assert!(!answered.is_empty() && !guessed.is_empty());
    rt.state.fetch_list(&id);
    let req = rt.state.lists[&id].req;
    list_answer(&mut rt, &id, req, cards);
    assert!(rt.state.list().is_some_and(|l| !l.loading));
    assert_eq!(rt.state.boards_asked.get(&crate::state::board::BoardSource::Project("OUT".into())), Some(&None), "the other project's boards on their way");
    assert!(!rt.state.shown().faded(), "the columns aren't in doubt: {:?}", rt.state.shown());
    assert!(rt.state.shown().refreshing(), "the guesses are");
    assert_signs_agree(&mut rt);
    assert_eq!(rt.state.shown().note(), crate::state::Note::Refreshing, "\"atualizando\" while a card shown may still move");
    assert!(rt.presented("board-scroll").is_some_and(|(_, o)| o > 0.99), "not faded whole");
    let tone = |rt: &Runtime<App>, k: &str| rt.presented(&format!("bcard-{k}")).map(|(_, o)| o);
    for k in &answered {
        assert_eq!(tone(&rt, k), Some(1.0), "{k}: answered this session, where it shows");
    }
    for k in &guessed {
        assert!(tone(&rt, k).is_some_and(|o| o < 0.9), "{k}: placed by a guess while its filter is asked");
    }

    // The filter answers: every sign goes together.
    let predicate = b7.predicate().expect("the board's filter");
    let ids: HashSet<String> = rt.state.cards().iter().map(|c| c.id.clone()).collect();
    let seq = rt.state.members_seq;
    deliver(&mut rt, Ev::BoardMembers { predicate, seq, picked: ids.clone(), settled: ids });
    assert!(!rt.state.shown().refreshing());
    assert_signs_agree(&mut rt);
    assert!(matches!(rt.state.shown().note(), crate::state::Note::Fresh(_)), "\"atualizado\", as the list is");
    for k in answered.iter().chain(&guessed) {
        assert_eq!(tone(&rt, k), Some(1.0), "{k}: answered");
    }
}

/// A guess the board doesn't draw (a card done long ago, one in a folded column) fades
/// nothing: no sweep, no "atualizando" either.
#[test]
fn a_guess_the_board_does_not_draw_shows_no_sweep() {
    let mut rt = board();
    if let Some((bs, _)) = rt.state.project_boards.get_mut("PAG") {
        bs[0].filter_id = Some(10);
    }
    // One card done long ago: left off the board as old.
    let old_key = rt.state.cards().iter().find(|c| c.status.category == jbb_core::model::Category::Done).map(|c| c.key.clone()).expect("a card done");
    let long_ago = crate::testing::NOW - 30 * 86_400 * 1000;
    for c in rt.state.lists.values_mut().flat_map(|l| l.cards.iter_mut()) {
        c.id = c.key.trim_start_matches("PAG-").to_owned();
        if c.key == old_key {
            c.updated_ms = long_ago;
        }
    }
    rt.state.rebuild_rows();
    let b7 = rt.state.project_boards.get("PAG").map(|(b, _)| b[0].clone()).expect("board 7");
    rt.state.pick_board(7);
    rt.frame(0.1);
    let epoch = rt.state.engine.boards_epoch();
    deliver(&mut rt, Ev::BoardConfig { id: 7, board: Ok(Some(b7.clone())), epoch, read_at: std::time::Instant::now() });
    deliver(&mut rt, Ev::ProjectBoards { project: "PAG".into(), boards: Ok(vec![b7.clone()]), statuses: Vec::new(), epoch, read_at: std::time::Instant::now(), complete: true });
    let predicate = b7.predicate().expect("the board's filter");
    let old_id = rt.state.card(&old_key).map(|c| c.id.clone()).expect("the old card");
    // The filter answers about every card but the old one: asked again after a while.
    let drawn: HashSet<String> = rt.state.cards().iter().map(|c| c.id.clone()).filter(|id| *id != old_id).collect();
    let seq = rt.state.members_seq;
    deliver(&mut rt, Ev::BoardMembers { predicate: predicate.clone(), seq, picked: drawn.clone(), settled: drawn });
    advance(&mut rt, 61.0);
    assert!(rt.state.card(&old_key).is_some_and(|c| rt.state.member_pending(c)), "asked about again");
    let lay = rt.state.board_layout();
    assert!(lay.hidden > 0 && !lay.unsure.is_empty(), "a guess, left off as old");
    assert!(!rt.state.shown().refreshing(), "nothing drawn in doubt: {:?}", rt.state.shown());
    assert_signs_agree(&mut rt);
    let id = rt.state.current.clone();

    // A card drawn, asked about again: faded, under the sweep; its column folded, neither.
    let lay = rt.state.board_layout();
    let key = lay.column(0).first().map(|&i| rt.state.cards()[i].key.clone()).expect("a card drawn in the first column");
    let mut cards = rt.state.lists[&id].cards.clone();
    cards.iter_mut().filter(|c| c.key == key).for_each(|c| c.updated_ms += 1_000);
    rt.state.fetch_list(&id);
    let req = rt.state.lists[&id].req;
    list_answer(&mut rt, &id, req, cards);
    assert!(rt.state.shown().refreshing());
    assert_signs_agree(&mut rt);
    let i = rt.state.cards().iter().position(|c| c.key == key).expect("the card");
    let lay = rt.state.board_layout();
    let (c, _) = lay.find(i).expect("drawn");
    rt.state.toggle_fold(&lay.cols[c].id);
    assert!(!rt.state.shown().refreshing(), "folded: nothing drawn in doubt");
    assert_signs_agree(&mut rt);
}

#[test]
fn a_card_re_checked_after_its_board_is_read_again_stays_at_full_tone() {
    let mut rt = board();
    if let Some((bs, _)) = rt.state.project_boards.get_mut("PAG") {
        bs[0].filter_id = Some(10);
    }
    for c in rt.state.lists.values_mut().flat_map(|l| l.cards.iter_mut()) {
        c.id = c.key.trim_start_matches("PAG-").to_owned();
    }
    let b7 = rt.state.project_boards.get("PAG").map(|(b, _)| b[0].clone()).expect("board 7");
    rt.state.pick_board(7);
    rt.frame(0.1);
    let epoch = rt.state.engine.boards_epoch();
    deliver(&mut rt, Ev::BoardConfig { id: 7, board: Ok(Some(b7.clone())), epoch, read_at: std::time::Instant::now() });
    let predicate = b7.predicate().expect("the board's filter");
    let all: HashSet<String> = rt.state.cards().iter().map(|c| c.id.clone()).collect();
    let seq = rt.state.members_seq;
    deliver(&mut rt, Ev::BoardMembers { predicate: predicate.clone(), seq, picked: all.clone(), settled: all });
    assert!(rt.state.board_layout().unsure.is_empty());
    // Read again by the clock, unchanged: its filter is asked about every card again.
    advance(&mut rt, 301.0);
    deliver(&mut rt, Ev::BoardConfig { id: 7, board: Ok(Some(b7)), epoch, read_at: std::time::Instant::now() });
    assert!(rt.state.members_asked.get(&predicate).is_some_and(|a| !a.is_empty()), "asked again");
    assert!(rt.state.board_layout().unsure.is_empty(), "each where its answer of this session put it, unremarked");
    assert_signs_agree(&mut rt);
}

#[test]
fn a_card_started_with_nobody_on_it_becomes_mine() {
    use jbb_core::model::Category::*;
    let mut rt = board();
    let key = "PAG-1224";
    assert!(rt.state.card(key).is_some_and(|c| c.assignee.is_none()));
    rt.state.selected = Some(key.into());
    typed(&mut rt, "L");
    moves(&mut rt, key, &[("Em desenvolvimento", InProgress)]);
    assert_eq!(status_of(&rt, key), "Em desenvolvimento");
    rt.state.engine.emit(Ev::Changed { key: key.into(), change: Change::Card, what: String::new(), result: Ok(()) });
    rt.frame(0.3);
    // Asked of Jira as it is then: its workflow may have given it someone on the way.
    let me = rt.state.me.as_ref().map(|u| u.account_id.clone());
    assert!(rt.state.engine.waits(|c| matches!(c, engine::Cmd::TakeIfFree { key: k, me: m, .. } if k == key && Some(&m.account_id) == me.as_ref())));
    // Meanwhile no other change of it starts; the answer ends that.
    let before = rt.state.pending_change(key);
    rt.state.assign_of(key, None);
    assert_eq!(rt.state.pending_change(key), before, "refused while it's being taken");
    // Jira found someone on it by then: nothing assigned, and the card free again.
    rt.state.engine.emit(Ev::Taken { key: key.into(), issue: String::new(), result: Ok(false) });
    rt.frame(0.3);
    rt.state.assign_of(key, None);
    assert_ne!(rt.state.pending_change(key), before);
}

#[test]
fn a_card_moved_says_so_while_its_transitions_are_read() {
    use crate::state::Sync;
    use jbb_core::model::Category::*;
    let mut rt = board();
    let key = "PAG-1224";
    rt.state.selected = Some(key.into());
    assert_eq!(rt.state.card_sync(key).status, None);
    typed(&mut rt, "L");
    assert_eq!(rt.state.card_sync(key).status, Some(Sync::Saving), "on its way: its transitions first");
    moves(&mut rt, key, &[("Em desenvolvimento", InProgress)]);
    assert_eq!(rt.state.card_sync(key).status, Some(Sync::Saving), "then the transition");
}

#[test]
fn a_board_move_writes_only_to_the_card_it_was_made_on() {
    use jbb_core::model::Category::*;
    let mut rt = board();
    let key = rt.state.selected.clone().unwrap_or_default();
    let card = rt.state.card(&key).cloned().expect("the card");
    typed(&mut rt, "L");
    moves(&mut rt, &key, &[("Em revisão", InProgress)]);
    // Jira is asked to check the issue and the status it left first.
    assert!(rt.state.engine.waits(|c| matches!(c, engine::Cmd::Transition { key: k, was: Some(w), .. } if *k == key && w.issue == card.id && w.status == card.status.id)));
}

#[test]
fn with_no_transition_straight_there_the_card_walks_the_board() {
    use jbb_core::model::Category::*;
    let mut rt = board();
    rt.state.selected = Some("PAG-1224".into());
    // From "A fazer", two columns on: past "Em desenvolvimento".
    let l = rt.state.board_layout();
    let to = l.cols.iter().position(|c| c.title == "Em revisão").unwrap_or_default();
    let mut tx = Tx::default();
    rt.state.move_to("PAG-1224", &l, to, &mut tx);
    moves(&mut rt, "PAG-1224", &[("Em desenvolvimento", InProgress)]);
    assert!(rt.state.advancing.contains("PAG-1224"), "walks through the columns between");
    // Turned off: the move is refused instead.
    let mut rt = board();
    rt.state.toggle_walk();
    let l = rt.state.board_layout();
    let mut tx = Tx::default();
    rt.state.move_to("PAG-1224", &l, to, &mut tx);
    moves(&mut rt, "PAG-1224", &[("Em desenvolvimento", InProgress)]);
    assert!(!rt.state.advancing.contains("PAG-1224"));
    assert!(rt.state.moving.is_empty());
    assert!(rt.state.toast.as_ref().is_some_and(|t| t.error && t.text.contains("Nenhuma transição")));
}

#[test]
fn dropping_a_card_on_another_column_moves_it() {
    let mut rt = board();
    let l = rt.state.board_layout();
    let first = l.cols.iter().position(|c| c.title == "A fazer").and_then(|c| l.column(c).first().copied()).expect("a card to do");
    let key = rt.state.cards()[first].key.clone();
    let key = key.as_str();
    let found = rt.find(&format!("bcard-{key}"));
    let (x, y) = found.unwrap_or_else(|| panic!("card {key} on the board; pane: {:?}", rt.find("board-pane")));
    let review = board_col(&rt, "Em revisão");
    let (cx, cy) = rt.find(&format!("kcol-{review}")).expect("column on the board");
    rt.pointer_down(x, y);
    rt.frame(0.2);
    rt.pointer_move(x + 20.0, y + 4.0);
    rt.frame(0.25);
    assert!(rt.state.dragging.as_ref().is_some_and(|g| g.lifted), "past the lift: a drag");
    rt.pointer_move(cx, cy);
    rt.frame(0.3);
    assert_eq!(rt.state.dragging.as_ref().and_then(|g| g.over.clone()), Some(review.clone()));
    rt.pointer_up(cx, cy);
    rt.frame(0.35);
    assert!(rt.state.dragging.is_none());
    assert_eq!(rt.state.moving.get(key).map(|m| m.col.id.clone()), Some(review));
    assert_eq!(rt.state.selected.as_deref(), Some(key));
}

fn transition(id: &str, to: &str, cat: jbb_core::model::Category) -> jbb_core::model::Transition {
    jbb_core::model::Transition { id: id.into(), name: format!("Via {id}"), to: jbb_core::model::Status { id: to.into(), name: to.into(), category: cat } }
}

#[test]
fn two_ways_into_a_column_are_the_persons_to_choose() {
    use jbb_core::model::Category::*;
    let mut rt = board();
    let key = rt.state.selected.clone().unwrap_or_default();
    typed(&mut rt, "L");
    let req = rt.state.status_req(&key).unwrap_or_default();
    rt.state.engine.emit(Ev::Transitions { key: key.clone(), req, list: Ok(vec![transition("a", "Em revisão", InProgress), transition("b", "Em revisão", InProgress), transition("c", "A fazer", ToDo)]) });
    rt.frame(0.2);
    let options: Vec<String> = rt.state.board_choice.as_ref().map(|c| c.options.iter().map(|t| t.id.clone()).collect()).unwrap_or_default();
    assert_eq!(options, ["a", "b"], "only the ways into the column");
    assert_eq!(status_of(&rt, &key), "Em desenvolvimento", "nothing taken yet");
    palette(&mut rt, "1");
    assert_eq!(rt.state.palette.as_ref().map(|p| p.input.text.as_str()), Some("1"));
    assert!(rt.state.board_choice.is_some(), "searching doesn't pick a transition");
    assert_eq!(status_of(&rt, &key), "Em desenvolvimento");
    press(&mut rt, Key::Escape, Mods::default());
    assert!(rt.state.palette.is_none() && rt.state.board_choice.is_some());
    typed(&mut rt, "2");
    assert!(rt.state.board_choice.is_none() && rt.state.moving.is_empty());
    assert_eq!(status_of(&rt, &key), "Em revisão");
    // Escape leaves the card where it was.
    let mut rt = board();
    let key = rt.state.selected.clone().unwrap_or_default();
    typed(&mut rt, "L");
    let req = rt.state.status_req(&key).unwrap_or_default();
    rt.state.engine.emit(Ev::Transitions { key: key.clone(), req, list: Ok(vec![transition("a", "Em revisão", InProgress), transition("b", "Em revisão", InProgress)]) });
    rt.frame(0.2);
    press(&mut rt, Key::Escape, Mods::default());
    assert!(rt.state.board_choice.is_none() && rt.state.moving.is_empty());
    assert_eq!(status_of(&rt, &key), "Em desenvolvimento");
}

#[test]
fn choices_for_two_cards_come_one_after_the_other() {
    use jbb_core::model::Category::*;
    let mut rt = board();
    let first = rt.state.selected.clone().unwrap_or_default();
    typed(&mut rt, "L");
    let second = "PAG-1201".to_owned();
    assert_ne!(first, second);
    assert_eq!(status_of(&rt, &second), "Em desenvolvimento");
    rt.state.selected = Some(second.clone());
    typed(&mut rt, "L");
    let two = || vec![transition("a", "Em revisão", InProgress), transition("b", "Em revisão", InProgress)];
    for key in [&first, &second] {
        let req = rt.state.status_req(key).unwrap_or_default();
        rt.state.engine.emit(Ev::Transitions { key: key.clone(), req, list: Ok(two()) });
    }
    rt.frame(0.2);
    assert_eq!(rt.state.board_choice.as_ref().map(|c| c.key.clone()), Some(first.clone()));
    // A number past the options picks nothing, and the choice stays.
    typed(&mut rt, "9");
    assert_eq!(rt.state.board_choice.as_ref().map(|c| c.key.clone()), Some(first.clone()));
    typed(&mut rt, "1");
    assert_eq!(status_of(&rt, &first), "Em revisão");
    assert_eq!(rt.state.board_choice.as_ref().map(|c| c.key.clone()), Some(second.clone()), "the other card's turn");
    press(&mut rt, Key::Escape, Mods::default());
    assert!(rt.state.board_choice.is_none() && rt.state.moving.is_empty());
    assert_eq!(status_of(&rt, &second), "Em desenvolvimento");
}

#[test]
fn a_choice_goes_once_its_board_is_found_changed() {
    use jbb_core::model::Category::*;
    let mut rt = board();
    let key = rt.state.selected.clone().unwrap_or_default();
    typed(&mut rt, "L");
    let req = rt.state.status_req(&key).unwrap_or_default();
    rt.state.engine.emit(Ev::Transitions { key: key.clone(), req, list: Ok(vec![transition("a", "Em revisão", InProgress), transition("b", "Em revisão", InProgress)]) });
    rt.frame(0.2);
    assert!(rt.state.board_choice.is_some());
    // Another card's advance found the board changed in Jira.
    rt.state.engine.forget_board_now(7);
    rt.state.engine.emit(Ev::Progress { text: String::new() });
    rt.frame(0.2);
    assert!(rt.state.board_choice.is_none() && rt.state.moving.is_empty(), "its columns may lead elsewhere now");
    assert_eq!(status_of(&rt, &key), "Em desenvolvimento");
    // Said, and its columns read again at once.
    assert!(rt.state.toast.as_ref().is_some_and(|t| t.text.contains("mudou no Jira")));
    assert!(rt.state.engine.waits(|c| matches!(c, engine::Cmd::ProjectBoards { project } if project == "PAG")));
}

#[test]
fn a_shared_board_read_remapped_by_another_project_calls_a_move_off_only_if_newer() {
    use std::time::{Duration, Instant};
    let mut rt = board();
    let mut boards = rt.state.project_boards.get("PAG").map(|(b, _)| b.clone()).unwrap_or_default();
    let epoch = rt.state.engine.boards_epoch();
    let shown = Instant::now();
    rt.state.engine.emit(Ev::ProjectBoards { project: "PAG".into(), boards: Ok(boards.clone()), statuses: Vec::new(), epoch, read_at: shown, complete: true });
    rt.frame(0.1);
    let key = rt.state.selected.clone().unwrap_or_default();
    typed(&mut rt, "L");
    assert!(rt.state.moving.contains_key(&key));
    // Another project of the board's, with its own copy: remapped.
    boards[0].columns[2].statuses.push("Em teste".into());
    let other = |read_at| Ev::ProjectBoards { project: "OUT".into(), boards: Ok(boards.clone()), statuses: Vec::new(), epoch, read_at, complete: true };
    rt.state.engine.emit(other(shown.checked_sub(Duration::from_secs(60)).unwrap_or(shown)));
    rt.frame(0.1);
    assert!(rt.state.moving.contains_key(&key), "read before the copy the move was made on");
    rt.state.engine.emit(other(Instant::now() + Duration::from_millis(1)));
    rt.frame(0.1);
    assert!(!rt.state.moving.contains_key(&key), "read since: the columns may lead elsewhere");
    // And the board shows, and moves by, that newer copy from then on.
    let review = board_col(&rt, "Em revisão");
    assert!(rt.state.board_layout().cols.iter().any(|c| c.id == review && c.statuses.iter().any(|s| s == "Em teste")));
    assert_eq!(rt.state.list_board().map(|b| b.columns[2].statuses.len()), Some(2));
    // A later reading of that project in part, without the board: what it knew stands.
    rt.state.engine.emit(Ev::ProjectBoards { project: "OUT".into(), boards: Ok(Vec::new()), statuses: Vec::new(), epoch, read_at: Instant::now() + Duration::from_millis(2), complete: false });
    rt.frame(0.1);
    assert_eq!(rt.state.list_board().map(|b| b.columns[2].statuses.len()), Some(2), "not back to the older copy");
    // A third project read it as OUT did; then OUT, read whole, no longer has it: the third's
    // copy stands, not PAG's older one.
    rt.state.engine.emit(Ev::ProjectBoards { project: "QA".into(), boards: Ok(boards.clone()), statuses: Vec::new(), epoch, read_at: Instant::now() + Duration::from_millis(3), complete: true });
    rt.state.engine.emit(Ev::ProjectBoards { project: "OUT".into(), boards: Ok(Vec::new()), statuses: Vec::new(), epoch, read_at: Instant::now() + Duration::from_millis(4), complete: true });
    rt.frame(0.1);
    assert_eq!(rt.state.list_board().map(|b| b.columns[2].statuses.len()), Some(2));
}

#[test]
fn a_board_shown_by_another_copy_with_another_filter_knows_nothing_of_the_old_one() {
    use std::time::{Duration, Instant};
    let mut rt = board();
    for c in rt.state.lists.values_mut().flat_map(|l| l.cards.iter_mut()) {
        c.id = c.key.trim_start_matches("PAG-").to_owned();
    }
    rt.state.set_columns(kanban::Columns::Board);
    let epoch = rt.state.engine.boards_epoch();
    let boards = rt.state.project_boards.get("PAG").map(|(b, _)| b.clone()).unwrap_or_default();
    let with_filter = |f| {
        let mut b = boards.clone();
        b[0].filter_id = Some(f);
        b
    };
    let now = Instant::now();
    let read = |rt: &mut Runtime<App>, project: &str, boards, ms| {
        rt.state.engine.emit(Ev::ProjectBoards { project: project.into(), boards: Ok(boards), statuses: Vec::new(), epoch, read_at: now + Duration::from_millis(ms), complete: true });
        rt.frame(0.1);
        rt.state.list_board().and_then(|b| b.predicate()).unwrap_or_default()
    };
    let key = "PAG-1224";
    let id = rt.state.card(key).map(|c| c.id.clone()).unwrap_or_default();
    // The latest ask about the card by filter `by` waiting.
    let last_ask = |rt: &Runtime<App>, by: &str| {
        let last = std::cell::Cell::new(None);
        rt.state.engine.waits(|c| {
            if let engine::Cmd::BoardMembers { predicate, ids, seq, .. } = c
                && predicate == by
                && ids.iter().any(|(i, _)| *i == id)
            {
                last.set(last.get().max(Some(*seq)));
            }
            false
        });
        last.get()
    };
    let answer = |rt: &mut Runtime<App>, by: &str, member: bool| {
        let seq = last_ask(rt, by).unwrap_or_default();
        let settled = std::collections::HashSet::from([id.clone()]);
        let picked = if member { settled.clone() } else { std::collections::HashSet::new() };
        rt.state.engine.emit(Ev::BoardMembers { predicate: by.into(), seq, picked, settled });
        rt.frame(0.1);
    };
    let left_out = |rt: &mut Runtime<App>, by: &str| answer(rt, by, false);
    let off = |rt: &Runtime<App>| rt.state.board_layout().cols.iter().any(|c| c.title == "Fora do board");
    // QA's copy, by filter 30, leaves the card out.
    let thirty = read(&mut rt, "QA", with_filter(30), 1);
    assert!(thirty.contains("30"));
    let first = last_ask(&rt, &thirty);
    assert!(first.is_some());
    left_out(&mut rt, &thirty);
    assert!(off(&rt), "filter 30 leaves it out");
    // OUT's copy, read later, by filter 20: shown, and asked about.
    let twenty = read(&mut rt, "OUT", with_filter(20), 2);
    assert!(twenty.contains("20"));
    assert!(!off(&rt), "filter 30's answer says nothing of filter 20");
    left_out(&mut rt, &twenty);
    assert!(off(&rt), "filter 20 leaves it out");
    // OUT, read whole, no longer has the board: QA's copy shows again. Filter 30 may have
    // been edited in Jira meanwhile: asked anew, its last answer standing till then.
    assert_eq!(read(&mut rt, "OUT", Vec::new(), 3), thirty);
    assert!(off(&rt), "out until filter 30 says otherwise");
    let second = last_ask(&rt, &thirty);
    assert!(second > first, "a new ask, not the one already waiting");
    left_out(&mut rt, &thirty);
    assert!(off(&rt));
    // The same through a copy with no filter at all.
    let mut none = boards.clone();
    none[0].filter_id = None;
    assert_eq!(read(&mut rt, "OUT", none, 4), "");
    assert_eq!(read(&mut rt, "OUT", Vec::new(), 5), thirty);
    assert!(off(&rt));
    assert!(last_ask(&rt, &thirty) > second);
    // Filter 30 takes it now.
    answer(&mut rt, &thirty, true);
    assert!(!off(&rt));
}

#[test]
fn a_move_deciding_leaves_the_others_asked_again_when_the_board_is_read_again() {
    let mut rt = board();
    for c in rt.state.lists.values_mut().flat_map(|l| l.cards.iter_mut()) {
        c.id = c.key.trim_start_matches("PAG-").to_owned();
    }
    if let Some((bs, _)) = rt.state.project_boards.get_mut("PAG") {
        bs[0].filter_id = Some(10);
    }
    rt.state.set_columns(kanban::Columns::Board);
    rt.frame(0.1);
    let ten = rt.state.list_board().and_then(|b| b.predicate()).unwrap_or_default();
    let (a, b) = ("PAG-1224".to_owned(), "1201".to_owned());
    // The latest ask by filter 10 about card id `of`.
    let last_ask = |rt: &Runtime<App>, of: &str| {
        let mut last = None;
        rt.state.engine.waits(|c| {
            if let engine::Cmd::BoardMembers { predicate, ids, seq, .. } = c
                && *predicate == ten
                && ids.iter().any(|(i, _)| i == of)
            {
                last = last.max(Some(*seq));
            }
            false
        });
        last
    };
    // All in the filter but B, as answered.
    let first = last_ask(&rt, &b);
    let ids: std::collections::HashSet<String> = rt.state.cards().iter().map(|c| c.id.clone()).collect();
    let picked = ids.iter().filter(|i| **i != b).cloned().collect();
    rt.state.engine.emit(Ev::BoardMembers { predicate: ten.clone(), seq: first.unwrap_or_default(), picked, settled: ids });
    rt.frame(0.1);
    let off = |rt: &Runtime<App>| rt.state.board_layout().cols.iter().any(|c| c.title == "Fora do board");
    assert!(off(&rt));
    // A moving, undecided; the board read again (its filter may pick others now).
    rt.state.selected = Some(a.clone());
    typed(&mut rt, "L");
    assert!(rt.state.moving.contains_key(&a));
    let boards = rt.state.project_boards.get("PAG").map(|(b, _)| b.clone()).unwrap_or_default();
    let epoch = rt.state.engine.boards_epoch();
    rt.state.engine.emit(Ev::ProjectBoards { project: "PAG".into(), boards: Ok(boards), statuses: Vec::new(), epoch, read_at: std::time::Instant::now(), complete: true });
    rt.frame(0.1);
    assert!(last_ask(&rt, &b) > first, "B, not moving, asked anew");
    // Till answered, B stays out, and goes nowhere.
    assert!(off(&rt));
    let key_b = format!("PAG-{b}");
    rt.state.selected = Some(key_b.clone());
    typed(&mut rt, "L");
    assert!(!rt.state.moving.contains_key(&key_b));
}

#[test]
fn a_card_of_another_project_taken_in_is_judged_anew_when_the_board_is_read_again() {
    let mut rt = board();
    let (key, id) = ("PAG-1201".to_owned(), "1201".to_owned());
    for c in rt.state.lists.values_mut().flat_map(|l| l.cards.iter_mut()) {
        c.id = c.key.trim_start_matches("PAG-").to_owned();
        if c.key == key {
            c.project_key = "QA".into();
        }
    }
    if let Some((bs, _)) = rt.state.project_boards.get_mut("PAG") {
        bs[0].filter_id = Some(10);
    }
    rt.state.set_columns(kanban::Columns::Board);
    rt.frame(0.1);
    let ten = rt.state.list_board().and_then(|b| b.predicate()).unwrap_or_default();
    let last_ask = |rt: &Runtime<App>| {
        let mut last = None;
        rt.state.engine.waits(|c| {
            if let engine::Cmd::BoardMembers { predicate, ids, seq, .. } = c
                && *predicate == ten
                && ids.iter().any(|(i, _)| *i == id)
            {
                last = last.max(Some(*seq));
            }
            false
        });
        last
    };
    let taken_in = |rt: &mut Runtime<App>| {
        let seq = last_ask(rt).unwrap_or_default();
        let all = std::collections::HashSet::from([id.clone()]);
        rt.state.engine.emit(Ev::BoardMembers { predicate: ten.clone(), seq, picked: all.clone(), settled: all });
        rt.frame(0.1);
    };
    let off = |rt: &Runtime<App>| rt.state.board_layout().cols.iter().any(|c| c.title == "Fora do board");
    assert!(off(&rt), "of another project, until the filter says");
    let first = last_ask(&rt);
    taken_in(&mut rt);
    assert!(!off(&rt), "the filter takes it");
    // Moved on, two ways in: the choice open.
    let was = status_of(&rt, &key);
    rt.state.selected = Some(key.clone());
    typed(&mut rt, "L");
    let req = rt.state.status_req(&key).unwrap_or_default();
    let Some(to) = rt.state.moving.get(&key).map(|m| m.col.clone()) else { panic!("no move") };
    let way = |id: &str| transition(id, &to.statuses[0], to.category);
    rt.state.engine.emit(Ev::Transitions { key: key.clone(), req, list: Ok(vec![way("a"), way("b")]) });
    rt.frame(0.1);
    assert!(rt.state.board_choice.is_some());
    // The board read again (its filter may leave it out now): unknown again till answered, so
    // going nowhere, the choice made or not. On screen, it stays where the filter last put it.
    let boards = rt.state.project_boards.get("PAG").map(|(b, _)| b.clone()).unwrap_or_default();
    let epoch = rt.state.engine.boards_epoch();
    rt.state.engine.emit(Ev::ProjectBoards { project: "PAG".into(), boards: Ok(boards), statuses: Vec::new(), epoch, read_at: std::time::Instant::now(), complete: true });
    rt.frame(0.1);
    assert!(last_ask(&rt) > first, "asked anew");
    assert!(!off(&rt));
    assert!(rt.state.card(&key).is_some_and(|c| rt.state.member_pending(c)), "being checked, not known to be off");
    typed(&mut rt, "1");
    assert!(!rt.state.engine.waits(|c| matches!(c, engine::Cmd::Transition { key: k, .. } if *k == key)));
    assert_eq!(status_of(&rt, &key), was);
    rt.state.selected = Some(key.clone());
    typed(&mut rt, "H");
    assert!(!rt.state.moving.contains_key(&key));
    taken_in(&mut rt);
    assert!(!off(&rt));
}

#[test]
fn a_move_is_judged_by_the_list_it_was_made_on() {
    let mut rt = board();
    let key = "PAG-1224".to_owned();
    for c in rt.state.lists.values_mut().flat_map(|l| l.cards.iter_mut()) {
        c.id = c.key.trim_start_matches("PAG-").to_owned();
    }
    if let Some((bs, _)) = rt.state.project_boards.get_mut("PAG") {
        bs[0].filter_id = Some(10);
    }
    rt.state.set_columns(kanban::Columns::Board);
    rt.frame(0.1);
    // Moved before the filter answered: of the list's project, so not left out.
    rt.state.selected = Some(key.clone());
    typed(&mut rt, "L");
    let req = rt.state.status_req(&key).unwrap_or_default();
    let Some(to) = rt.state.moving.get(&key).map(|m| m.col.clone()) else { panic!("no move") };
    // The list open now mostly of another project (another list opened, say).
    for c in rt.state.lists.values_mut().flat_map(|l| l.cards.iter_mut()).filter(|c| c.key != key) {
        c.project_key = "QA".into();
    }
    rt.state.rebuild_rows();
    rt.frame(0.1);
    // Its way in arrives: taken, as the list it was made on had it.
    rt.state.engine.emit(Ev::Transitions { key: key.clone(), req, list: Ok(vec![transition("a", &to.statuses[0], to.category)]) });
    rt.frame(0.1);
    assert!(rt.state.engine.waits(|c| matches!(c, engine::Cmd::Transition { key: k, .. } if *k == key)));
}

#[test]
fn a_move_on_a_board_left_still_hears_its_filter_leave_the_card_out() {
    let mut rt = board();
    // Ids as Jira has them (the demo's cards have none).
    for c in rt.state.lists.values_mut().flat_map(|l| l.cards.iter_mut()) {
        c.id = c.key.trim_start_matches("PAG-").to_owned();
    }
    // Two boards of the project, by filters 10 and 11; the first shown.
    if let Some((bs, _)) = rt.state.project_boards.get_mut("PAG") {
        bs[0].filter_id = Some(10);
        let mut other = bs[0].clone();
        other.id = 8;
        other.filter_id = Some(11);
        bs.push(other);
    }
    rt.state.set_columns(kanban::Columns::Board);
    rt.frame(0.1);
    let ten = rt.state.list_board().and_then(|b| b.predicate()).unwrap_or_default();
    let key = "PAG-1224".to_owned();
    rt.state.selected = Some(key.clone());
    let id = rt.state.card(&key).map(|c| c.id.clone()).unwrap_or_default();
    let was = status_of(&rt, &key);
    let mut seq = None;
    rt.state.engine.waits(|c| {
        if let engine::Cmd::BoardMembers { predicate, ids, seq: s, .. } = c
            && *predicate == ten
            && ids.iter().any(|(i, _)| *i == id)
        {
            seq = seq.max(Some(*s));
        }
        false
    });
    // Dropped on the next column before the filter answered; then the other board picked.
    typed(&mut rt, "L");
    let Some(to) = rt.state.moving.get(&key).map(|m| m.col.clone()) else { panic!("no move") };
    rt.state.pick_board(8);
    rt.frame(0.1);
    assert!(rt.state.list_board().is_some_and(|b| b.id == 8));
    assert!(seq.is_some());
    assert!(rt.state.moving.contains_key(&key), "the move stands, its filter unanswered");
    // Filter 10 leaves it out: the move, made on its board, is off before any transition.
    rt.state.engine.emit(Ev::BoardMembers { predicate: ten, seq: seq.unwrap_or_default(), picked: std::collections::HashSet::new(), settled: std::collections::HashSet::from([id]) });
    rt.frame(0.1);
    let req = rt.state.status_req(&key).unwrap_or_default();
    // A way straight into the column: taken, were the move still standing.
    rt.state.engine.emit(Ev::Transitions { key: key.clone(), req, list: Ok(vec![transition("a", &to.statuses[0], to.category)]) });
    rt.frame(0.1);
    assert!(!rt.state.moving.contains_key(&key));
    assert!(!rt.state.engine.waits(|c| matches!(c, engine::Cmd::Transition { key: k, .. } if *k == key)));
    assert_eq!(status_of(&rt, &key), was);
}

#[test]
fn the_board_taken_on_its_own_is_judged_as_it_is_now() {
    let mut rt = board();
    if let Some((bs, _)) = rt.state.project_boards.get_mut("PAG") {
        let mut eight = jbb_core::board::Board { id: 8, name: "Outro".into(), ..bs[0].clone() };
        eight.columns.truncate(2);
        bs.push(eight);
    }
    assert_eq!(rt.state.list_board().map(|b| b.id), Some(7), "shows the most");
    // Read with another project since: 7 now maps only its last column.
    let mut seven = rt.state.list_board().cloned().unwrap_or_default();
    for c in seven.columns.iter_mut().take(3) {
        c.statuses.clear();
    }
    let epoch = rt.state.engine.boards_epoch();
    rt.state.engine.emit(Ev::ProjectBoards { project: "OUT".into(), boards: Ok(vec![seven]), statuses: Vec::new(), epoch, read_at: std::time::Instant::now(), complete: true });
    rt.frame(0.1);
    assert_eq!(rt.state.list_board().map(|b| b.id), Some(8));
}

#[test]
fn another_board_found_changed_leaves_a_move_be() {
    use jbb_core::model::Category::*;
    let mut rt = board();
    if let Some((bs, _)) = rt.state.project_boards.get_mut("PAG") {
        let other = jbb_core::board::Board { id: 8, name: "Outro".into(), ..bs[0].clone() };
        bs.push(other);
    }
    assert_eq!(rt.state.list_board().map(|b| b.id), Some(7));
    let key = rt.state.selected.clone().unwrap_or_default();
    typed(&mut rt, "L");
    // The project's other board changed in Jira while this one's move waits on Jira.
    rt.state.engine.forget_board_now(8);
    rt.state.engine.emit(Ev::Progress { text: String::new() });
    rt.frame(0.2);
    assert!(rt.state.moving.contains_key(&key), "made on a board still as read");
    // Read again in part: the other board remapped, this one not read.
    let mut eight = rt.state.project_boards.get("PAG").and_then(|(bs, _)| bs.iter().find(|b| b.id == 8).cloned()).unwrap_or_default();
    eight.columns.pop();
    let epoch = rt.state.engine.boards_epoch();
    rt.state.engine.emit(Ev::ProjectBoards { project: "PAG".into(), boards: Ok(vec![eight]), statuses: Vec::new(), epoch, read_at: std::time::Instant::now(), complete: false });
    rt.frame(0.2);
    assert!(rt.state.moving.contains_key(&key), "missing from a reading in part says nothing");
    moves(&mut rt, &key, &[("Em revisão", InProgress)]);
    assert_eq!(status_of(&rt, &key), "Em revisão");
}

#[test]
fn a_move_is_called_off_when_its_card_changes_or_its_ask_fails() {
    use jbb_core::model::Category::*;
    let mut rt = board();
    let key = rt.state.selected.clone().unwrap_or_default();
    typed(&mut rt, "L");
    // A refresh brings the card in another status before Jira answers.
    moved_elsewhere(&mut rt, &key);
    moves(&mut rt, &key, &[("Em revisão", InProgress)]);
    assert!(rt.state.moving.is_empty());
    assert_ne!(status_of(&rt, &key), "Em revisão", "not moved from where it no longer is");
    // The transitions couldn't be read: the next try asks again.
    let mut rt = board();
    let key = rt.state.selected.clone().unwrap_or_default();
    typed(&mut rt, "L");
    let req = rt.state.status_req(&key).unwrap_or_default();
    rt.state.engine.emit(Ev::Transitions { key: key.clone(), req, list: Err("sem rede".into()) });
    rt.frame(0.2);
    assert!(rt.state.moving.is_empty());
    typed(&mut rt, "L");
    assert_ne!(rt.state.status_req(&key), Some(req), "asked again");
    moves(&mut rt, &key, &[("Em revisão", InProgress)]);
    assert_eq!(status_of(&rt, &key), "Em revisão");
}

#[test]
fn board_changes_made_before_the_saved_preferences_come_are_kept() {
    let mut rt = demo();
    rt.state.toggle_compact();
    let mut saved = kanban::Prefs::default();
    saved.views.entry("sprint".into()).or_default().board = true;
    saved.walk = false;
    rt.state.engine.emit(Ev::BoardPrefs(Ok(saved)));
    rt.frame(0.1);
    assert!(rt.state.kanban.compact, "the change made stands");
    assert!(!rt.state.kanban.walk && rt.state.kanban.views["sprint"].board, "over what was saved");
}

#[test]
fn keys_under_a_covered_board_leave_the_selection_be() {
    let mut rt = runtime_with_size(scene_board, (640.0, 840.0));
    press(&mut rt, Key::Enter, Mods::default());
    rt.frame(0.1);
    assert!(rt.state.board_covered.get(), "the panel takes the narrow window");
    let at = rt.state.selected.clone();
    assert!(at.is_some());
    typed(&mut rt, "j");
    typed(&mut rt, "k");
    assert_eq!(rt.state.selected, at, "neither the board's order nor the list's");
}

#[test]
fn a_board_picked_keeps_its_columns_with_the_list_empty() {
    let mut rt = board();
    let id = rt.state.list_board().map(|b| b.id).expect("a board");
    rt.state.pick_board(id);
    let cur = rt.state.current.clone();
    if let Some(l) = rt.state.lists.get_mut(&cur) {
        l.cards.clear();
    }
    rt.state.rebuild_rows();
    rt.invalidate();
    rt.frame(0.1);
    assert_eq!(rt.state.list_board().map(|b| b.id), Some(id), "found by its project, not the list's");
    assert!(!rt.state.board_layout().cols.is_empty());
    assert!(rt.find(&format!("kcol-{}", board_col(&rt, "A fazer"))).is_some(), "drawn, empty");
}

#[test]
fn a_card_let_go_off_the_columns_stays() {
    let mut rt = board();
    let key = rt.state.selected.clone().unwrap_or_default();
    let (x, y) = rt.find(&format!("bcard-{key}")).expect("card on the board");
    let review = board_col(&rt, "Em revisão");
    let (cx, _) = rt.find(&format!("kcol-{review}")).expect("column on the board");
    rt.pointer_down(x, y);
    rt.frame(0.2);
    rt.pointer_move(x + 20.0, y);
    rt.frame(0.25);
    // Over the column, but up in the header above the board.
    rt.pointer_move(cx, 60.0);
    rt.frame(0.3);
    rt.pointer_up(cx, 60.0);
    rt.frame(0.35);
    assert!(rt.state.dragging.is_none() && rt.state.moving.is_empty());
}

#[test]
fn closing_the_board_pane_with_an_edit_open_keeps_the_draft_from_escape() {
    let mut rt = board();
    press(&mut rt, Key::Enter, Mods::default());
    advance(&mut rt, 1.0);
    press(&mut rt, Key::Function(2), Mods::default());
    rt.state.editing.as_mut().unwrap().text = rune::TextEdit::new("Título editado");
    rt.frame(TICK);
    let (x, y) = rt.find("board-detail-close").expect("close button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(TICK);
    assert!(!rt.state.board_detail);
    // Kept as when another card is picked: Escape is for the board now, not for a draft unseen.
    press(&mut rt, Key::Escape, Mods::default());
    assert!(rt.state.editing.as_ref().is_some_and(|e| e.text.text.as_str() == "Título editado"), "the draft unseen dropped");
}

#[test]
fn a_folded_column_s_wip_limit_fits_in_it() {
    let mut rt = board();
    let col_id = "b7-Em desenvolvimento";
    rt.state.toggle_fold(col_id);
    rt.invalidate();
    advance(&mut rt, 1.0);
    let els = rt.elements();
    let key = format!("kcol-{col_id}");
    let col = els.iter().find(|e| e.key.as_deref() == Some(key.as_str()) && !e.exiting).expect("folded col");
    let limit = els.iter().find(|e| e.text.as_deref().is_some_and(|t| t.starts_with('3')) && e.path.contains(&key)).expect("wip limit text");
    assert!(limit.rect[2] <= col.rect[2] + 0.5, "{:?} {:.1} wide in {:.1}", limit.text, limit.rect[2], col.rect[2]);
    assert_eq!(limit.text.as_deref(), Some("3/3"), "the limit still said");
}

#[test]
fn one_old_done_card_hidden_is_said_in_the_singular() {
    let mut rt = board();
    let id = rt.state.current.clone();
    let mut cards = rt.state.lists[&id].cards.clone();
    for c in cards.iter_mut().filter(|c| c.status.category == Category::Done) {
        c.updated_ms = crate::testing::NOW;
    }
    cards.iter_mut().find(|c| c.status.category == Category::Done).expect("a done card").updated_ms = 0;
    let req = rt.state.lists[&id].req;
    list_answer(&mut rt, &id, req, cards);
    advance(&mut rt, 1.0);
    let label = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("board-hidden") && !e.exiting).and_then(|e| e.label);
    assert_eq!(label.as_deref(), Some("1 concluído antigo escondido. Mostrar"));
}

#[test]
fn j_after_folding_the_column_by_its_button_walks_the_cards_shown() {
    let mut rt = board();
    let sel = rt.state.selected.clone().expect("selected card");
    let lay = rt.state.board_layout();
    let i = rt.state.cards().iter().position(|c| c.key == sel).unwrap();
    let (col, _) = lay.find(i).unwrap();
    let col_id = lay.cols[col].id.clone();
    assert!(lay.column(col).len() >= 2);
    let (x, y) = rt.find(&format!("kfold-{col_id}")).expect("fold button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(TICK);
    assert!(rt.state.folded(&lay.cols[col]));
    typed(&mut rt, "j");
    let after = rt.state.selected.clone().unwrap();
    assert!(rt.find(&format!("bcard-{after}")).is_some(), "{after} picked inside a folded column");
}

#[test]
fn folding_the_selected_card_s_column_from_its_menu_moves_the_selection_to_one_shown() {
    let mut rt = board();
    let sel = rt.state.selected.clone().expect("selected card");
    let lay = rt.state.board_layout();
    let i = rt.state.cards().iter().position(|c| c.key == sel).unwrap();
    let (col, _) = lay.find(i).unwrap();
    let col_id = lay.cols[col].id.clone();
    rt.state.open_context(crate::state::Target::Column(col_id), None, &mut Tx::default());
    rt.invalidate();
    advance(&mut rt, 0.5);
    let (x, y) = rt.find("ctx-fold-column").expect("the column's menu item");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    advance(&mut rt, 0.5);
    assert!(rt.state.folded(&lay.cols[col]));
    let after = rt.state.selected.clone().unwrap();
    assert!(rt.find(&format!("bcard-{after}")).is_some(), "{after} left selected inside the folded column");
}

#[test]
fn j_from_a_card_left_in_a_folded_column_goes_to_one_shown() {
    let mut rt = board();
    let sel = rt.state.selected.clone().expect("selected card");
    let lay = rt.state.board_layout();
    let i = rt.state.cards().iter().position(|c| c.key == sel).unwrap();
    let (col, _) = lay.find(i).unwrap();
    // Folded with the selection in it (kept so from another session, say).
    rt.state.toggle_fold(&lay.cols[col].id);
    rt.invalidate();
    rt.frame(TICK);
    assert_eq!(rt.state.selected.as_deref(), Some(sel.as_str()));
    typed(&mut rt, "j");
    let after = rt.state.selected.clone().unwrap();
    assert!(rt.find(&format!("bcard-{after}")).is_some(), "{after} picked inside a folded column");
}
