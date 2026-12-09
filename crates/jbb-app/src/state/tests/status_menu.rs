//! The status menu ("s"): its transitions and board columns, what happens to it when the card
//! changes under it, and keys typed for it after it closed.

use jbb_core::board::Column;

use super::*;
use crate::state::Menu;

/// The status menu of the selected card, open with no transitions and the columns of boards
/// `ids` (B<id>: its status, then "Concluído") shown. The card's key.
/// `statuses`: those the card's project's workflows use (empty: not known).
fn menu_with_boards(rt: &mut Runtime<App>, ids: &[u64], statuses: Vec<Status>) -> String {
    typed(rt, "s");
    let key = rt.state.selected.clone().expect("a card selected");
    let (req, status) = (rt.state.status_req(&key).expect("asked"), shown(rt, &key).status.id);
    let col = |name: &str| Column { name: name.into(), statuses: vec![name.into()], max: None };
    let boards = ids.iter().map(|&id| Board { id, name: format!("B{id}"), columns: vec![col(&status), col("Concluído")], ..Default::default() }).collect();
    let epoch = rt.state.engine.boards_epoch();
    rt.state.engine.emit(Ev::Columns { key: key.clone(), req, status, boards, statuses, epoch });
    deliver(rt, Ev::Transitions { key: key.clone(), req, list: Ok(Vec::new()) });
    rt.state.frame_drawn(); // headless: no window draws, so as one would
    assert!(rt.state.boards.contains_key(&key) && rt.state.transitions.contains_key(&key));
    key
}

#[test]
fn a_column_of_a_board_found_changed_refuses_when_chosen() {
    let mut rt = demo();
    let key = menu_with_boards(&mut rt, &[1, 2], Vec::new());
    rt.state.engine.forget_board_now(1);
    deliver(&mut rt, Ev::Transitions { key: key.clone(), req: 0, list: Ok(Vec::new()) });
    assert_eq!(rt.state.menu, Some(Menu::Status), "nothing in the open menu moves under the keyboard");
    let board = |rt: &Runtime<App>, id: u64| rt.state.boards[&key].iter().find(|b| b.id == id).cloned().unwrap_or_else(|| panic!("board {id}"));
    let b1 = board(&rt, 1);
    rt.state.advance(&key, b1, "Concluído".into());
    assert!(!rt.state.advancing.contains(&key));
    assert_eq!(notice(&rt), said("O board B1 mudou no Jira. Abra o menu de status de novo para ver as colunas atuais.", true));
    // Another board's columns still stand.
    let key = menu_with_boards(&mut rt, &[2], Vec::new());
    let b2 = board(&rt, 2);
    rt.state.advance(&key, b2, "Concluído".into());
    assert!(rt.state.advancing.contains(&key));
}

#[test]
fn a_column_of_no_status_the_project_uses_is_not_offered() {
    let mut rt = demo();
    menu_with_boards(&mut rt, &[1], Vec::new());
    rt.frame(0.1);
    assert!(rt.find("advance-1-1").is_some(), "offered while the project's statuses aren't known");
    // "Concluído" deleted from Jira: only the card's own status is in its workflows.
    let mut rt = demo();
    let key = rt.state.selected.clone().expect("a card selected");
    let status = shown(&rt, &key).status;
    menu_with_boards(&mut rt, &[1], vec![status]);
    rt.frame(0.1);
    assert!(rt.find("advance-1-1").is_none());
}

#[test]
fn a_status_menu_with_nothing_to_choose_asks_again_on_a_new_status() {
    // "Nenhuma transição disponível" and no column to reach.
    let mut rt = demo();
    let key = menu_with_boards(&mut rt, &[], Vec::new());
    let req = rt.state.status_req(&key);
    moved_elsewhere(&mut rt, &key);
    assert_eq!(rt.state.menu, Some(Menu::Status));
    assert_ne!(rt.state.status_req(&key), req, "asked again");
}

#[test]
fn a_status_menu_asks_again_when_its_transitions_came_with_the_new_status() {
    let mut rt = demo();
    typed(&mut rt, "s");
    let key = rt.state.selected.clone().expect("a card selected");
    let req = rt.state.status_req(&key).expect("asked");
    let to = Status { id: "done".into(), name: "Concluído".into(), category: Category::Done };
    // In the frame of the news of the new status: never on screen.
    rt.state.engine.emit(Ev::Transitions { key: key.clone(), req, list: Ok(vec![Transition { id: "31".into(), name: "Concluir".into(), to }]) });
    moved_elsewhere(&mut rt, &key);
    assert_eq!(rt.state.menu, Some(Menu::Status));
    assert_ne!(rt.state.status_req(&key), Some(req), "asked again");
}

#[test]
fn a_status_menu_with_columns_on_screen_closes_on_a_new_status() {
    let mut rt = demo();
    let key = menu_with_boards(&mut rt, &[1], Vec::new());
    moved_elsewhere(&mut rt, &key);
    assert_eq!(rt.state.menu, None, "closed rather than changed under the keyboard");
    assert_eq!(notice(&rt), said(&format!("{key} mudou de status. Abra o menu de novo para ver as opções atuais."), true));
}

#[test]
fn a_status_menu_opened_during_a_walk_waits_for_its_end() {
    let mut rt = demo();
    let key = rt.state.selected.clone().expect("a card selected");
    rt.state.advance(&key, board(1), "Concluído".into());
    typed(&mut rt, "s");
    assert_eq!(rt.state.menu, Some(Menu::Status));
    assert!(!rt.state.transitions.contains_key(&key) && !rt.state.boards.contains_key(&key), "nothing read mid-walk");
    // The walk saw the card at a status on its way, then failed: shown, but maybe not Jira's.
    let on_the_way = Status { id: "on-the-way".into(), name: "Em revisão".into(), category: Category::InProgress };
    rt.state.engine.emit(Ev::Walked { key: key.clone(), status: Some(on_the_way), issue: String::new() });
    deliver(&mut rt, changed(&key, Err("O board mudou")));
    assert_eq!(rt.state.menu, Some(Menu::Status), "still waiting, for the refetch to ask");
    let walk = rt.state.walk_unsettled.get(&key).copied().expect("the status the walk saw asked for");
    assert_ne!(walk, 0, "a number no comment's refetch has");
    let req = rt.state.status_req(&key);
    deliver(&mut rt, refetch_failed(&key, walk));
    assert!(rt.state.walk_unsettled.contains_key(&key), "a failed refetch tells nothing either");
    let mut d = detail(&rt, &key);
    // A comment's refetch, sent before the walk ended, may come first: it doesn't count.
    d.card.updated_ms += 10_000;
    deliver(&mut rt, refetch(d.clone(), 0));
    assert!(rt.state.walk_unsettled.contains_key(&key));
    d.card.updated_ms += 10_000;
    deliver(&mut rt, refetch(d, walk));
    assert_eq!(rt.state.menu, Some(Menu::Status));
    assert!(!rt.state.walk_unsettled.contains_key(&key));
    assert_ne!(rt.state.status_req(&key), req, "asked, once Jira said where the card is");
}

#[test]
fn a_status_menu_waits_while_a_status_of_ours_is_shown_on_top() {
    let mut rt = demo();
    let key = rt.state.selected.clone().expect("a card selected");
    let change = moved_confirmed(&mut rt, "Em revisão");
    // A walk that failed before reading anything, its own refetch first.
    rt.state.advance(&key, board(1), "Concluído".into());
    typed(&mut rt, "s");
    deliver(&mut rt, changed(&key, Err("O board mudou")));
    let walk = rt.state.walk_unsettled.get(&key).copied().expect("the walk's refetch");
    assert_ne!(walk, change);
    let mut d = detail(&rt, &key);
    d.card.updated_ms += 10_000;
    deliver(&mut rt, refetch(d.clone(), walk));
    assert!(!rt.state.walk_unsettled.contains_key(&key));
    assert!(rt.state.status_waits(&key), "our status still shown on top of Jira's");
    // A comment's refetch failing says nothing about it: the one that settles may still come.
    deliver(&mut rt, refetch_failed(&key, 0));
    assert!(rt.state.status_waits(&key) && !rt.state.unconfirmed(&key));
    // Its own refetch fails: the menu says so, and how to try again.
    deliver(&mut rt, refetch_failed(&key, change));
    assert!(rt.state.status_waits(&key) && rt.state.unconfirmed(&key));
    rt.state.refresh(); // R: asked again
    assert!(!rt.state.unconfirmed(&key));
    let req = rt.state.status_req(&key);
    d.card.updated_ms += 10_000;
    deliver(&mut rt, refetch(d, change));
    assert!(!rt.state.status_waits(&key));
    assert_eq!(rt.state.menu, Some(Menu::Status));
    assert_ne!(rt.state.status_req(&key), req, "asked, once Jira's status shows");
}

#[test]
fn a_menu_trigger_does_nothing_while_keys_for_a_closed_menu_arrive() {
    let mut rt = demo();
    let key = menu_with_boards(&mut rt, &[1], Vec::new());
    deliver(&mut rt, changed(&key, Ok(())));
    assert_eq!(rt.state.menu, None);
    rt.state.open_menu(Menu::Filter);
    assert_eq!(rt.state.menu, None);
    advance(&mut rt, 0.3);
    rt.state.open_menu(Menu::Filter);
    assert_eq!(rt.state.menu, Some(Menu::Filter));
}

#[test]
fn a_status_menu_reopened_during_a_change_closes_and_drops_the_keys_on_their_way() {
    let mut rt = demo();
    let key = menu_with_boards(&mut rt, &[1], Vec::new());
    rt.state.engine.emit(changed(&key, Ok(())));
    typed(&mut rt, "a");
    assert_eq!(rt.state.menu, None, "closed rather than emptied under the keyboard, and the \"a\" typed into it opened nothing");
    typed(&mut rt, "s");
    assert_eq!(rt.state.menu, None, "nor one typed before the closed menu could be seen");
    advance(&mut rt, 0.3);
    typed(&mut rt, "s");
    assert_eq!(rt.state.menu, Some(Menu::Status), "keys typed after count again");
}

#[test]
fn escape_closes_what_is_open_first() {
    let mut rt = demo();
    typed(&mut rt, "s");
    assert_eq!(rt.state.menu, Some(Menu::Status));
    press(&mut rt, Key::Escape, Mods::default());
    assert_eq!(rt.state.menu, None);
    typed(&mut rt, "?");
    assert!(rt.state.help);
    press(&mut rt, Key::Escape, Mods::default());
    assert!(!rt.state.help);
}

#[test]
fn epic_actions_update_the_child_without_changing_the_selection() {
    const KEY: &str = "PAG-1218";
    let mut rt = runtime(|s| {
        scene_demo(s);
        let d = s.details.get_mut(TOP).unwrap();
        d.card.kind.level = 1;
        d.description.clear();
        let child = d.children.iter_mut().find(|c| c.key == KEY).unwrap();
        child.id = "1218".into();
        s.known.insert(KEY.into(), child.clone());
        s.known.insert(TOP.into(), d.card.clone());
    });
    let click = |rt: &mut Runtime<App>, element: &str| {
        let (x, y) = rt.find(element).unwrap_or_else(|| panic!("{element} should be visible"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(TICK);
    };
    let trigger = format!("child-actions-{KEY}-trigger");
    click(&mut rt, &trigger);
    click(&mut rt, &format!("child-actions-{KEY}-item0"));
    assert_eq!(rt.state.menu, None);
    assert_eq!(notice(&rt), said(&format!("{KEY} copiado"), false));
    click(&mut rt, &trigger);
    let req = rt.state.status_req(KEY).expect("asked for the child's transitions");
    let epic_status = shown(&rt, TOP).status;
    let to = Status { id: "done".into(), name: "Concluído".into(), category: Category::Done };
    deliver(&mut rt, Ev::Transitions { key: KEY.into(), req, list: Ok(vec![Transition { id: "31".into(), name: "Concluir".into(), to: to.clone() }]) });
    click(&mut rt, "transition-31");
    assert_eq!(shown(&rt, KEY).status, to);
    assert_eq!(shown(&rt, TOP).status, epic_status);
    assert_eq!(rt.state.selected.as_deref(), Some(TOP));

    deliver(&mut rt, changed(KEY, Err("Transição recusada")));
    assert_eq!(shown(&rt, KEY).status.category, Category::ToDo);
    click(&mut rt, &trigger);
    click(&mut rt, "take");
    assert_eq!(shown(&rt, KEY).assignee, rt.state.me);
    assert_eq!(rt.state.selected.as_deref(), Some(TOP));
}

/// The epic of the demo open (see `scene_epic`): its children in the columns of board "Pagamentos".
fn epic() -> Runtime<App> {
    runtime(crate::shell::scene_epic)
}

/// What the column of epic child `key` says to a screen reader, and whether it can be pressed.
fn child_column(rt: &Runtime<App>, key: &str) -> Option<(String, bool)> {
    let at = format!("child-column-{key}");
    rt.elements().into_iter().find(|e| !e.exiting && e.key.as_deref() == Some(at.as_str())).map(|e| (e.label.unwrap_or_default(), e.focusable))
}

fn click(rt: &mut Runtime<App>, element: &str) {
    let (x, y) = rt.find(element).unwrap_or_else(|| panic!("{element} should be visible"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(TICK);
}

const CHILD: &str = "PAG-1209";
const EPIC: &str = "PAG-1180";

#[test]
fn an_epic_shows_the_column_of_each_child() {
    let rt = epic();
    assert_eq!(child_column(&rt, CHILD), Some((format!("Coluna de {CHILD}: Code review. Mudar coluna"), true)));
    assert_eq!(child_column(&rt, "PAG-1187").map(|c| c.0), Some("Coluna de PAG-1187: Pronto. Mudar coluna".into()));
    // A story's subtasks have no column to change from it.
    let rt = demo();
    assert_eq!(child_column(&rt, "PAG-1217"), None);
    assert!(rt.find("child-move-PAG-1217-trigger").is_none());
}

#[test]
fn an_epic_child_column_follows_how_the_board_shows_columns() {
    let mut rt = epic();
    rt.update(|s, _| s.set_columns(crate::kanban::Columns::Status));
    rt.frame(TICK);
    assert_eq!(child_column(&rt, CHILD).map(|c| c.0), Some(format!("Coluna de {CHILD}: Em revisão. Mudar coluna")));
    rt.update(|s, _| s.set_columns(crate::kanban::Columns::Category));
    rt.frame(TICK);
    assert_eq!(child_column(&rt, CHILD).map(|c| c.0), Some(format!("Coluna de {CHILD}: Em andamento. Mudar coluna")));
}

#[test]
fn an_epic_child_moves_from_its_column() {
    let mut rt = epic();
    click(&mut rt, &format!("child-move-{CHILD}-trigger"));
    assert!(matches!(&rt.state.menu, Some(Menu::ChildActions { key, moving: true, .. }) if key == CHILD));
    let req = rt.state.status_req(CHILD).expect("asked for the child's transitions");
    let to = Status { id: "Concluído".into(), name: "Concluído".into(), category: Category::Done };
    deliver(&mut rt, Ev::Transitions { key: CHILD.into(), req, list: Ok(vec![Transition { id: "31".into(), name: "Concluir".into(), to: to.clone() }]) });
    assert!(rt.find("transition-31").is_some(), "the column's menu offers where it can go");
    assert!(rt.find(&format!("child-actions-{CHILD}-item0")).is_none(), "and only that: the whole menu stays closed");
    click(&mut rt, "transition-31");
    assert_eq!(shown(&rt, CHILD).status, to);
    assert_eq!(rt.state.selected.as_deref(), Some(EPIC));
    let (label, _) = child_column(&rt, CHILD).expect("the child's column");
    assert!(label.starts_with(&format!("Coluna de {CHILD}: Pronto")), "the new column before Jira confirms it: {label}");
}

#[test]
fn an_epic_child_switches_between_its_menus() {
    let mut rt = epic();
    let id = format!("id-{CHILD}");
    click(&mut rt, &format!("child-move-{CHILD}-trigger"));
    let req = rt.state.status_req(CHILD);
    rt.update(|s, _| s.open_child_actions(CHILD, &id));
    rt.frame(TICK);
    assert!(matches!(&rt.state.menu, Some(Menu::ChildActions { key, moving: false, .. }) if key == CHILD));
    assert_eq!(rt.state.status_req(CHILD), req, "what it asked still stands");
    assert!(rt.find(&format!("child-actions-{CHILD}-item0")).is_some(), "the whole menu");
    rt.update(|s, _| s.open_child_move(CHILD, &id));
    rt.frame(TICK);
    assert!(matches!(&rt.state.menu, Some(Menu::ChildActions { moving: true, .. })));
    assert!(rt.find(&format!("child-actions-{CHILD}-item0")).is_none(), "one menu at a time");
    // By the pointer: the whole menu open, the column pressed.
    rt.update(|s, _| s.menu = None);
    rt.frame(TICK);
    click(&mut rt, &format!("child-actions-{CHILD}-trigger"));
    assert!(matches!(&rt.state.menu, Some(Menu::ChildActions { moving: false, .. })));
    click(&mut rt, &format!("child-move-{CHILD}-trigger"));
    assert!(rt.find(&format!("child-actions-{CHILD}-item0")).is_none(), "the whole menu closed");
}

#[test]
fn an_epic_child_with_no_card_to_move_shows_its_column_only() {
    let mut rt = runtime(|s| {
        crate::shell::scene_epic(s);
        // The window's card under the key is another issue than the epic's child.
        let d = s.details.get_mut(EPIC).expect("the epic");
        d.children.iter_mut().find(|c| c.key == CHILD).expect("the child").id = "another".into();
    });
    rt.frame(TICK);
    assert_eq!(child_column(&rt, CHILD), Some((format!("Coluna de {CHILD}: Code review"), false)));
    assert!(rt.find(&format!("child-move-{CHILD}-trigger")).is_none());
}

#[test]
fn an_epic_reads_the_boards_of_its_children() {
    use crate::state::board::BoardSource;
    let source = BoardSource::Project("PAG".into());
    let mut rt = runtime(|s| {
        crate::shell::scene_epic(s);
        s.project_boards.clear();
    });
    assert!(!rt.state.on_board());
    assert!(rt.state.engine.waits(|c| matches!(c, crate::engine::Cmd::ProjectBoards { project } if project == "PAG")));
    assert_eq!(rt.state.boards_asked.get(&source), Some(&None), "reading");
    assert_eq!(child_column(&rt, CHILD).map(|c| c.0), Some(format!("Coluna de {CHILD}: Em revisão. Mudar coluna")), "the status till the board comes");
    // Failed: read again after a while.
    let epoch = rt.state.engine.boards_epoch();
    deliver(&mut rt, Ev::ProjectBoards { project: "PAG".into(), boards: Err("fora do ar".into()), statuses: Vec::new(), epoch, read_at: std::time::Instant::now(), complete: false });
    let again = rt.state.boards_asked.get(&source).copied().flatten().expect("a retry set");
    assert!(again > rt.state.now);
    let wait = again - rt.state.now + TICK;
    advance(&mut rt, wait);
    assert_eq!(rt.state.boards_asked.get(&source), Some(&None), "read again");
    let col = |name: &str, status: &str| Column { name: name.into(), statuses: vec![status.into()], max: None };
    let board = Board { id: 7, name: "Pagamentos".into(), columns: vec![col("Backlog", "A fazer"), col("Code review", "Em revisão")], ..Default::default() };
    let epoch = rt.state.engine.boards_epoch();
    deliver(&mut rt, Ev::ProjectBoards { project: "PAG".into(), boards: Ok(vec![board]), statuses: Vec::new(), epoch, read_at: std::time::Instant::now(), complete: true });
    assert_eq!(child_column(&rt, CHILD).map(|c| c.0), Some(format!("Coluna de {CHILD}: Code review. Mudar coluna")));
    // Fresh: nothing asked till it's due.
    assert!(matches!(rt.state.boards_asked.get(&source), Some(Some(_))));
    advance(&mut rt, 1.0);
    assert!(matches!(rt.state.boards_asked.get(&source), Some(Some(_))));

    // Not an epic: no board read for its children.
    let mut rt = demo();
    rt.frame(TICK);
    assert!(rt.state.boards_asked.is_empty());
}
