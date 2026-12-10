//! Moving around: j/k and clicks, list digits, filters per list, the open card's pull requests,
//! and when single-key shortcuts are off.

use super::*;
use crate::filters;
use crate::state::{ALL_WORK, MY_WORK};

#[test]
fn j_and_k_walk_the_list_in_its_grouped_order() {
    let mut rt = demo();
    assert_eq!(rt.state.selected.as_deref(), Some(TOP));
    typed(&mut rt, "j");
    assert_eq!(rt.state.selected.as_deref(), Some("PAG-1209"));
    typed(&mut rt, "jj");
    // Past the last "Em andamento" card into "A fazer", skipping the group heading.
    assert_eq!(rt.state.selected.as_deref(), Some("PAG-1226"));
    typed(&mut rt, "k");
    assert_eq!(rt.state.selected.as_deref(), Some("PAG-1201"));
}

#[test]
fn clicking_a_row_opens_it() {
    let mut rt = demo();
    let (x, y) = rt.find("row-PAG-1230").expect("row is built");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(TICK);
    assert_eq!(rt.state.selected.as_deref(), Some("PAG-1230"));
}

#[test]
fn status_group_folds_only_its_list_and_keeps_its_board_cards() {
    let mut rt = demo();
    let before = rt.state.visible_keys();
    let (x, y) = rt.find("group-ToDo").expect("status heading");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(TICK);

    assert!(!rt.state.visible_keys().iter().any(|k| k == "PAG-1230"));
    assert!(rt.state.rows.contains(&crate::state::Row::Group(Category::ToDo, 3)));
    assert_eq!(rt.state.visible_keys().len(), before.len() - 3);
    no_boards(&mut rt);
    typed(&mut rt, "v");
    let board_cards = rt.state.board_layout().lanes.iter().map(|l| l.count()).sum::<usize>();
    assert_eq!(board_cards, before.len());
    typed(&mut rt, "v");
    go_to(&mut rt, "sprint");
    assert!(rt.state.group_open(Category::ToDo));
    go_to(&mut rt, "mine");
    assert!(!rt.state.group_open(Category::ToDo));

    let (x, y) = rt.find("group-ToDo").expect("collapsed status heading");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(TICK);
    assert_eq!(rt.state.visible_keys(), before);
}

#[test]
fn sidebar_section_header_is_a_tab_stop_and_reopens_its_rows() {
    let mut rt = demo();
    for _ in 0..10 {
        if rt.presented_focus_key() == Some("sec-mine-header") {
            break;
        }
        press(&mut rt, Key::Tab, Mods::default());
    }
    assert_eq!(rt.presented_focus_key(), Some("sec-mine-header"));
    typed(&mut rt, " ");
    advance(&mut rt, 1.0);
    assert!(rt.find("nav-mine").is_none());
    assert_eq!(rt.state.current, "mine");
    typed(&mut rt, " ");
    advance(&mut rt, 1.0);
    assert!(rt.find("nav-mine").is_some());
}

#[test]
fn digit_zero_opens_no_view() {
    let mut rt = demo();
    typed(&mut rt, "0");
    assert_eq!(rt.state.current, "mine");
    go_to(&mut rt, "sprint"); // a digit of a view opens it
}

#[test]
fn my_work_switches_who_is_included_in_the_list_and_board() {
    let mut rt = demo();
    let own = "PAG-1209";
    let other = "PAG-1219";
    let unassigned = "PAG-1232";
    let visible = |rt: &Runtime<App>, key| rt.state.visible_keys().iter().any(|k| k == key);
    assert_eq!(rt.state.current, MY_WORK);
    assert!(!visible(&rt, other) && !visible(&rt, unassigned));
    assert!(rt.state.list().unwrap().jql.contains("assignee = currentUser()"));
    assert!(!rt.state.lists.contains_key(ALL_WORK));
    typed(&mut rt, "j");
    assert_eq!(rt.state.selected.as_deref(), Some(own));

    pick_scope(&mut rt, 1);
    assert_eq!(rt.state.current, ALL_WORK);
    assert_eq!(rt.state.current_section(), MY_WORK);
    assert_eq!(rt.state.selected.as_deref(), Some(own));
    let list = rt.state.list().unwrap();
    assert_eq!(list.jql, "project in (\"PAG\") AND statusCategory != Done ORDER BY updated DESC");
    let req = list.req;
    let cards = rt.state.lists["sprint"].cards.iter().filter(|c| [TOP, own, other, unassigned].contains(&c.key.as_str())).cloned().collect();
    list_answer(&mut rt, ALL_WORK, req, cards);
    assert!(visible(&rt, TOP) && visible(&rt, other) && visible(&rt, unassigned));
    assert_eq!(rt.state.selected.as_deref(), Some(own));

    no_boards(&mut rt);
    typed(&mut rt, "v");
    assert!(rt.state.on_board());
    assert!(rt.find(&format!("bcard-{other}")).is_some());
    assert!(rt.find(&format!("bcard-{unassigned}")).is_some());
    pick_scope(&mut rt, 0);
    assert_eq!(rt.state.current, MY_WORK);
    assert!(rt.state.on_board());
    assert!(!visible(&rt, other) && !visible(&rt, unassigned));

    pick_scope(&mut rt, 1);
    let req = rt.state.list().unwrap().req;
    let mine = &rt.state.lists[MY_WORK];
    let reply = Ev::List { id: MY_WORK.into(), jql: mine.jql.clone(), req: mine.req, cards: Ok(mine.cards.clone()), projects: Some((1, vec!["PAG".into(), "OPS".into()])) };
    deliver(&mut rt, reply);
    let list = rt.state.list().unwrap();
    assert!(list.req > req);
    assert_eq!(list.jql, "project in (\"PAG\", \"OPS\") AND statusCategory != Done ORDER BY updated DESC");
    typed(&mut rt, "]");
    assert_eq!(rt.state.current, "sprint");
    assert!(rt.find("work-scope").is_none());
    typed(&mut rt, "[");
    assert_eq!(rt.state.current, MY_WORK);
}

/// Picks Meus cards (0) or Todos (1) with a click, as a person does.
fn pick_scope(rt: &mut Runtime<App>, segment: usize) {
    let (x, y) = rt.find(&format!("work-scope/segment{segment}")).expect("work scope control");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(TICK);
}

/// The elements on screen (leaving ones included) whose key is `key`.
fn mounted(rt: &Runtime<App>, key: &str) -> usize {
    rt.elements().iter().filter(|e| e.key.as_deref() == Some(key)).count()
}

#[test]
fn another_list_opened_takes_the_last_one_s_cards_away_at_once() {
    let mut rt = demo();
    let own = "PAG-1209"; // in Meus cards, not (yet) in Todos
    let row = format!("row-{own}");
    assert_eq!(mounted(&rt, &row), 1);
    // Todos never read: its skeleton, not Meus cards' rows faded under its title.
    pick_scope(&mut rt, 1);
    assert_eq!(rt.state.current, ALL_WORK);
    assert!(rt.state.shown().skeleton());
    assert_eq!(mounted(&rt, &row), 0, "gone in the frame it was left");
    // Back: Todos' skeleton goes at once too.
    pick_scope(&mut rt, 0);
    assert!(rt.elements().iter().all(|e| !e.key.as_deref().is_some_and(|k| k.starts_with("sk-row-"))), "no skeleton left over Meus cards");
    assert_eq!(mounted(&rt, &row), 1);

    // On the board too, and by the sidebar's digits.
    no_boards(&mut rt);
    typed(&mut rt, "v");
    let card = format!("bcard-{own}");
    advance(&mut rt, 1.0);
    assert_eq!(mounted(&rt, &card), 1);
    pick_scope(&mut rt, 1);
    assert_eq!(mounted(&rt, &card), 0, "gone in the frame it was left");
    pick_scope(&mut rt, 0);
    advance(&mut rt, 1.0);
    assert_eq!(mounted(&rt, &card), 1);
    let digit = rt.state.views.iter().position(|v| v.id == "watching").unwrap() + 1;
    typed(&mut rt, &digit.to_string());
    assert_eq!(rt.state.current, "watching");
    assert_eq!(mounted(&rt, &card), 0);
}

#[test]
fn a_rescope_reads_todos_again_once_opened_not_when_only_kept_from_the_cache() {
    let mut rt = demo();
    let rescoped = |rt: &mut Runtime<App>, rev: i64| {
        let mine = &rt.state.lists[MY_WORK];
        let projects = if rev % 2 == 1 { vec!["OPS".into(), "PAG".into()] } else { vec!["PAG".into()] };
        let reply = Ev::List { id: MY_WORK.into(), jql: mine.jql.clone(), req: mine.req, cards: Ok(mine.cards.clone()), projects: Some((rev, projects)) };
        deliver(rt, reply);
    };
    // Kept from the cache at launch, never asked for: read when opened, not now.
    let todos = rt.state.lists["sprint"].cards.clone();
    deliver(&mut rt, Ev::Booted { me: None, lists: vec![(ALL_WORK.to_owned(), todos.clone(), crate::testing::NOW)], filters: Vec::new(), projects: (0, vec!["PAG".into()]), capture_project: None, boards: Default::default() });
    assert_eq!(rt.state.current, MY_WORK);
    assert_eq!(rt.state.lists[ALL_WORK].req, 0);
    rescoped(&mut rt, 1);
    assert_eq!(rt.state.lists[ALL_WORK].req, 0, "not read in the background");
    // Opened and left: read again in the background, ready when back.
    pick_scope(&mut rt, 1);
    let req = rt.state.lists[ALL_WORK].req;
    assert!(req > 0);
    list_answer(&mut rt, ALL_WORK, req, todos);
    pick_scope(&mut rt, 0);
    rescoped(&mut rt, 2);
    assert!(rt.state.lists[ALL_WORK].req > req, "read again with the new scope");
}

#[test]
fn a_list_kept_for_another_query_opens_faded_not_as_a_skeleton() {
    let mut rt = demo();
    let mine = rt.state.lists[MY_WORK].cards.clone();
    let todos: Vec<_> = rt.state.lists["sprint"].cards.clone();
    let boot = |rt: &mut Runtime<App>, at: Option<i64>| {
        rt.state.lists.clear();
        rt.state.known.clear();
        let mut lists = vec![(MY_WORK.to_owned(), mine.clone(), crate::testing::NOW)];
        lists.extend(at.map(|at| (ALL_WORK.to_owned(), todos.clone(), at)));
        deliver(rt, Ev::Booted { me: None, lists, filters: Vec::new(), projects: (0, vec!["PAG".into()]), capture_project: None, boards: Default::default() });
        pick_scope(rt, 0);
        pick_scope(rt, 1);
        assert_eq!(rt.state.current, ALL_WORK);
        rt.state.shown().cards
    };
    use crate::state::ShownCards as Cards;
    // Its own answer kept: shown as read, read again.
    assert!(matches!(boot(&mut rt, Some(crate::testing::NOW)), Cards::Read { reading: true, failed: false, .. }));
    assert!(rt.state.shown().refreshing());
    // Only another query's answer (rescoped, or kept by an older version): faded till Jira's.
    assert_eq!(boot(&mut rt, Some(0)), Cards::Previous);
    assert!(rt.state.shown().refreshing() && !rt.state.shown().skeleton());
    assert_eq!(rt.state.cards(), todos);
    let req = rt.state.list().unwrap().req;
    let answer: Vec<_> = todos.iter().take(2).cloned().collect();
    list_answer(&mut rt, ALL_WORK, req, answer.clone());
    assert_eq!(rt.state.cards(), answer, "its own answer takes the place");
    assert!(!rt.state.shown().refreshing());
    // Nothing kept: the skeleton.
    assert_eq!(boot(&mut rt, None), Cards::Waiting { reading: true });
}

#[test]
fn shortcuts_stay_off_with_modifiers_or_while_typing() {
    let mut rt = inbox();
    let triaged = |rt: &Runtime<App>| !rt.state.visible_keys().iter().any(|k| k == TOP);
    press(&mut rt, Key::Text("e".into()), Mods { alt: true, ..Mods::default() });
    assert!(!triaged(&rt), "Alt E");
    typed(&mut rt, "c"); // into the comment's editor
    assert!(rt.state.composer.focused);
    typed(&mut rt, "e");
    assert!(!triaged(&rt), "typed into the comment");
    press(&mut rt, Key::Escape, Mods::default()); // out of it
    typed(&mut rt, "e");
    assert!(triaged(&rt), "E alone triages");
}

fn hold_modifiers(rt: &mut Runtime<App>, mods: Mods) {
    rt.physical_input(rune::PhysicalInput::Modifiers(mods));
    rt.update(|s, tx| crate::shell::on_modifiers(s, mods, tx));
    rt.frame(TICK);
}

#[test]
fn holding_ctrl_or_cmd_for_one_second_reveals_shortcuts_until_release() {
    let mut rt = demo();
    rt.update(|s, _| s.lists.get_mut("sprint").expect("demo sprint list").loading = true);
    rt.frame(TICK);
    let hints = ["global-shortcuts", "list-shortcuts", "list-shortcut-mine", "list-shortcut-sprint", "card-shortcuts"];
    for key in hints {
        assert!(rt.find(key).is_none(), "{key} starts hidden");
    }
    for mods in [ctrl(), Mods { cmd: true, logo: true, ..Mods::default() }] {
        hold_modifiers(&mut rt, mods);
        advance(&mut rt, 0.98);
        for key in hints {
            assert!(rt.find(key).is_none(), "{key} stays hidden before one second");
        }
        advance(&mut rt, 0.03);
        for key in hints {
            assert!(rt.find(key).is_some(), "{key} shows while the modifier is held");
        }
        assert!(rt.find("nav-loading-sprint").is_some(), "the loading indicator stays visible alongside the shortcut");
        assert_eq!(rt.state.selected.as_deref(), Some(TOP));
        advance(&mut rt, 0.30);
        hold_modifiers(&mut rt, Mods::default());
        for key in hints {
            assert!(rt.find(key).is_none(), "{key} hides after release");
        }
        assert!(rt.find("nav-loading-sprint").is_some());
        assert!(rt.presented("global-shortcuts").is_some(), "the hint fades out");
        advance(&mut rt, 0.30);
        assert!(rt.presented("global-shortcuts").is_none());
    }
}

#[test]
fn a_short_modifier_hold_does_not_count_toward_the_next_hold() {
    let mut rt = demo();
    hold_modifiers(&mut rt, ctrl());
    advance(&mut rt, 0.3);
    hold_modifiers(&mut rt, Mods::default());
    hold_modifiers(&mut rt, ctrl());
    advance(&mut rt, 0.75);
    assert!(rt.find("global-shortcuts").is_none(), "the first hold's deadline has passed");
    advance(&mut rt, 0.27);
    assert!(rt.find("global-shortcuts").is_some());
}

#[test]
fn a_modifier_chord_cancels_the_hold_until_release() {
    let mut rt = demo();
    hold_modifiers(&mut rt, ctrl());
    for mods in [Mods { shift: true, ..ctrl() }, ctrl()] {
        hold_modifiers(&mut rt, mods);
        advance(&mut rt, 1.1);
        assert!(rt.find("global-shortcuts").is_none());
    }
    hold_modifiers(&mut rt, Mods::default());
    hold_modifiers(&mut rt, ctrl());
    advance(&mut rt, 1.01);
    assert!(rt.find("global-shortcuts").is_some());
}

#[test]
fn a_modified_click_marks_the_row_and_cancels_shortcut_hints() {
    let mut rt = demo();
    hold_modifiers(&mut rt, ctrl());
    advance(&mut rt, 0.5);
    let (x, y) = rt.find("row-PAG-1230").expect("row is built");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(TICK);
    assert!(rt.state.is_marked("PAG-1230"));
    advance(&mut rt, 1.1);
    assert!(rt.find("global-shortcuts").is_none());

    hold_modifiers(&mut rt, Mods::default());
    hold_modifiers(&mut rt, ctrl());
    advance(&mut rt, 1.01);
    assert!(rt.find("global-shortcuts").is_some());
}

#[test]
fn editing_shortcuts_and_altgr_do_not_reveal_navigation_hints() {
    let mut rt = demo();
    let altgr = Mods { ctrl: true, alt: true, ..Mods::default() };
    hold_modifiers(&mut rt, altgr);
    advance(&mut rt, 1.1);
    assert!(rt.find("global-shortcuts").is_none());
    hold_modifiers(&mut rt, Mods::default());

    typed(&mut rt, "c");
    assert!(rt.state.composer.focused);
    let send_hint = |rt: &Runtime<App>| rt.elements().iter().any(|e| e.key.as_deref() == Some("shortcut") && e.path.contains("send-comment"));
    hold_modifiers(&mut rt, ctrl());
    press(&mut rt, Key::Command('a'), ctrl());
    advance(&mut rt, 1.1);
    assert!(!send_hint(&rt), "an editor chord cancels the pending hint");
    hold_modifiers(&mut rt, Mods::default());
    hold_modifiers(&mut rt, ctrl());
    advance(&mut rt, 1.01);
    assert!(rt.find("global-shortcuts").is_none());
    assert!(rt.find("card-shortcuts").is_none());
    assert!(send_hint(&rt));

    press(&mut rt, Key::Escape, ctrl());
    assert!(!rt.state.composer.focused);
    assert!(rt.find("global-shortcuts").is_none(), "a chord also hides visible hints");
}

#[test]
fn a_filter_control_acts_only_on_the_list_it_was_shown_for() {
    let mut rt = demo();
    let at = rt.state.filter_at();
    let c = filters::choices(rt.state.cards(), filters::Dim::Status, &Default::default()).remove(0);
    rt.state.toggle_filter(&at, filters::Dim::Status, &c);
    assert!(rt.state.filter().is_some());
    // Another list opened before the press was handled: nothing changes there.
    go_to(&mut rt, "sprint");
    rt.state.edit_filter(&at, filters::Edit::ClearAll);
    rt.state.toggle_filter(&at, filters::Dim::Status, &c);
    assert!(rt.state.filter().is_none());
}

#[test]
fn the_open_cards_development_data_is_asked_for_again_only_after_five_minutes() {
    let mut rt = demo();
    typed(&mut rt, "j");
    let key = rt.state.selected.clone().expect("a card selected");
    let asked = rt.state.development.get(&key).map(|p| p.asked).expect("asked for once shown");
    deliver(&mut rt, Ev::Development { issue: key.clone(), found: Err("sem gh".into()) });
    assert_eq!(rt.state.development[&key].github, Some(Err("sem gh".into())));
    // The poll's ticks, minutes later (frames that long would animate every step between).
    rt.state.now = asked + 299.0;
    assert_eq!(rt.state.development_tick(), Some(asked + 300.0), "the window wakes when they expire");
    assert_eq!(rt.state.development[&key].asked, asked, "kept for five minutes");
    rt.state.now = asked + 300.0;
    assert_eq!(rt.state.development_tick(), Some(asked + 600.0));
    assert_eq!(rt.state.development[&key].asked, asked + 300.0, "asked again");
    assert!(rt.state.development[&key].github.is_some(), "the last answer stays shown meanwhile");
    deliver(&mut rt, Ev::DevelopmentSkipped { issue: key });
    assert_eq!(rt.state.development_tick(), Some(rt.state.now + 300.0), "a search dropped unrun is asked again at once");
}

#[test]
fn jira_development_is_shown_without_a_configured_github_repository() {
    use jbb_core::jira::{DevelopmentItem, DevelopmentItems, DevelopmentKind, DevelopmentSummary};

    let mut rt = runtime_with_size(scene_demo, (1320.0, 1440.0));
    let issue = "10042".to_owned();
    let mut d = detail(&rt, TOP);
    d.card.id.clone_from(&issue);
    deliver(&mut rt, from_jira(d));
    let kind = DevelopmentKind::PullRequest;
    let summary = |provider: &str| Ev::DevelopmentSummary { issue: issue.clone(), summary: Ok(DevelopmentSummary {
        branches: 1,
        commits: 8,
        pull_requests: 1,
        pull_request_state: Some("OPEN".into()),
        builds: 3,
        successful_builds: 3,
        providers: [(kind, vec![provider.into()])].into(),
        ..Default::default()
    }) };
    deliver(&mut rt, summary("source"));
    deliver(&mut rt, Ev::Development { issue: issue.clone(), found: Ok(None) });

    let elements = rt.elements();
    for label in ["Desenvolvimento", "1 ramificação", "8 commits", "1 pull request", "Aberto", "3 compilações", "3 com sucesso"] {
        assert!(elements.iter().any(|e| e.text.as_deref() == Some(label)), "{label}");
    }
    assert!(rt.find("sec-prs").is_none());
    assert!(elements.iter().any(|e| e.role == "link" && e.label.as_deref() == Some("Abrir card no Jira")));
    assert!(rt.state.development[&issue].items.is_empty(), "details wait until clicked");

    let click = |rt: &mut Runtime<App>, key| {
        let (x, y) = rt.find(key).expect("development element");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(TICK);
    };
    click(&mut rt, "development-PullRequest");
    assert!(rt.find("development-loading").is_some());
    let first = rt.state.development[&issue].items[&kind].req;
    typed(&mut rt, "j");
    assert_ne!(rt.state.selected.as_deref(), Some(TOP));
    deliver(&mut rt, summary("new-source"));
    let req = rt.state.development[&issue].items[&kind].req;
    assert_ne!(first, req);
    deliver(&mut rt, Ev::DevelopmentItems { issue: issue.clone(), kind, req: first, result: Err("pedido antigo".into()) });
    reselect(&mut rt, TOP);
    advance(&mut rt, TICK);
    assert!(rt.find("development-loading").is_some());

    let url = "https://example.com/payments/pull/42";
    deliver(&mut rt, Ev::DevelopmentItems { issue: issue.clone(), kind, req, result: Ok(DevelopmentItems {
        items: vec![DevelopmentItem {
            title: "Corrige o saldo".into(),
            url: Some(url.into()),
            reference: Some("42".into()),
            author: Some("Ana".into()),
            ..Default::default()
        }],
        partial: true,
    }) });
    let elements = rt.elements();
    assert!(elements.iter().any(|e| e.text.as_deref() == Some("#42 · Ana")));
    assert!(elements.iter().any(|e| e.text.as_deref() == Some("O Jira retornou uma lista parcial.")));
    assert!(elements.iter().any(|e| e.role == "link" && e.focusable && e.label.as_deref() == Some("Corrige o saldo")));
    click(&mut rt, "development-PullRequest-0-link");
    assert_eq!(rt.take_url_requests(), [url]);
    click(&mut rt, "development-PullRequest");
    assert!(rt.find("development-PullRequest-0-link").is_none());
    click(&mut rt, "development-PullRequest");
    assert_eq!(rt.state.development[&issue].items[&kind].req, req, "reopening reuses the result");
}

#[test]
fn a_card_left_and_back_still_shows_its_development_data_being_looked_up() {
    let mut rt = demo();
    typed(&mut rt, "j");
    let key = rt.state.selected.clone().expect("a card selected");
    assert!(rt.state.development_reading(&key));
    // Another card shown meanwhile, and back before the answer: still on its way.
    assert!(rt.state.engine.run_development(), "a worker runs it");
    typed(&mut rt, "j");
    reselect(&mut rt, &key);
    advance(&mut rt, TICK);
    assert!(rt.state.development_reading(&key), "still on its way");
    deliver(&mut rt, Ev::Development { issue: key.clone(), found: Err("sem gh".into()) });
    assert!(!rt.state.development_reading(&key));
}

#[test]
fn b_copies_the_open_card_s_branch_whatever_github_said() {
    let mut rt = demo();
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    typed(&mut rt, "j");
    let key = rt.state.selected.clone().expect("a card selected");
    // Its pull requests: a failed search, then one dropped unrun.
    deliver(&mut rt, Ev::Development { issue: key.clone(), found: Err("sem gh".into()) });
    deliver(&mut rt, Ev::DevelopmentSkipped { issue: key.clone() });
    typed(&mut rt, "b");
    let c = shown(&rt, &key);
    let branch = jbb_core::github::branch(&c.key, &c.summary);
    assert_eq!(clipboard.text().map(|t| t.to_string()), Some(branch.clone()));
    assert_eq!(notice(&rt), said(&format!("Branch {branch} copiada"), false));
}

#[test]
fn filter_choices_update_after_an_edit_and_a_list_refresh() {
    use crate::filters::Dim;

    let mut rt = demo();
    let at = rt.state.filter_at();
    let status = rt.state.filter_choices(Dim::Status)[0].clone();
    let initial_assignees = rt.state.filter_choices(Dim::Assignee).to_vec();
    rt.state.toggle_filter(&at, Dim::Status, &status);
    assert!(rt.state.filter_choices(Dim::Status)[0].checked);
    assert_eq!(rt.state.filter_choices(Dim::Assignee), initial_assignees);
    assert_eq!(rt.state.rows.iter().filter(|row| matches!(row, crate::state::Row::Card(_))).count(), status.count);

    rt.state.refresh();
    let list = rt.state.list().unwrap();
    let (jql, req) = (list.jql.clone(), list.req);
    let mut cards = list.cards.clone();
    cards[0].updated_ms += 1_000;
    cards[0].assignee = None;
    rt.state.engine.emit(Ev::List { id: "mine".into(), jql, req, cards: Ok(cards), projects: None });
    rt.frame(0.1);

    assert_ne!(rt.state.filter_choices(Dim::Assignee), initial_assignees);
    assert!(rt.state.filter_choices(Dim::Status)[0].checked);
    assert_eq!(rt.state.rows.iter().filter(|row| matches!(row, crate::state::Row::Card(_))).count(), status.count);
}

#[test]
fn a_list_opened_from_the_cache_shows_its_reading_from_the_first_frame() {
    let mut rt = demo();
    let todos: Vec<_> = rt.state.lists["sprint"].cards.clone();
    let mine = rt.state.lists[MY_WORK].cards.clone();
    rt.state.lists.clear();
    rt.state.known.clear();
    let lists = vec![(MY_WORK.to_owned(), mine, crate::testing::NOW), (ALL_WORK.to_owned(), todos.clone(), crate::testing::NOW)];
    deliver(&mut rt, Ev::Booted { me: None, lists, filters: Vec::new(), projects: (0, vec!["PAG".into()]), capture_project: None, boards: Default::default() });
    let faded = |o: Option<f32>| o.is_some_and(|o| (o - crate::ui::pending::STALE).abs() < 0.01);
    for board in [false, true] {
        if board {
            no_boards(&mut rt);
            typed(&mut rt, "v");
        }
        pick_scope(&mut rt, 0);
        let req = rt.state.lists[MY_WORK].req;
        let mine = rt.state.lists[MY_WORK].cards.clone();
        list_answer(&mut rt, MY_WORK, req, mine);
        advance(&mut rt, 1.0);
        // One frame after the click: the cached cards already faded, the sweep and the sidebar's
        // loader whole. Nothing shows at full tone, nor fades in, before saying it's read again.
        let indicator = |rt: &Runtime<App>| rt.elements().iter().find(|e| e.path.ends_with("work-scope/indicator")).map(|e| e.rect[0]).expect("the scope's indicator");
        let from = indicator(&rt);
        pick_scope(&mut rt, 1);
        assert!(rt.state.shown().refreshing());
        let (card, sweep) = if board { (format!("bcard-{}", todos[0].key), "board-sweep-run") } else { (format!("row-{}", todos[0].key), "list-sweep-run") };
        assert!(faded(drawn(&rt, &card)), "{card} at {:?}, board: {board}", drawn(&rt, &card));
        assert_eq!(drawn(&rt, sweep), Some(1.0), "board: {board}");
        assert_eq!(drawn(&rt, &format!("nav-loading-{MY_WORK}")), Some(1.0), "board: {board}");
        // Only what the list shows: the rest of the window moves as usual (the scope's indicator
        // slides to Todos), and so does the list once on screen.
        let at = indicator(&rt);
        advance(&mut rt, TICK);
        assert!(!rt.state.opening);
        advance(&mut rt, 1.0);
        let to = indicator(&rt);
        assert!(from < at && at < to, "the indicator on its way: {from} → {at} → {to}");
    }
}

#[test]
fn a_list_read_again_in_place_says_so_at_once() {
    let mut rt = demo();
    let req = rt.state.lists[MY_WORK].req;
    let mine = rt.state.lists[MY_WORK].cards.clone();
    list_answer(&mut rt, MY_WORK, req, mine);
    advance(&mut rt, 1.0);
    assert_eq!(drawn(&rt, "list-sweep-run"), None);
    typed(&mut rt, "r");
    assert!(rt.state.shown().refreshing());
    assert_eq!(drawn(&rt, "list-sweep-run"), Some(1.0));
    assert_eq!(drawn(&rt, &format!("nav-loading-{MY_WORK}")), Some(1.0));
    let words = rt.elements().iter().find(|e| e.path.contains("/list-status/") && e.text.as_deref() == Some("atualizando")).map(|e| e.opacity);
    assert_eq!(words, Some(1.0), "the header's note, whole");
    // Whole, and the sweep going across.
    let phase = |rt: &Runtime<App>, key: &str| rt.elements().iter().find(|e| e.key.as_deref() == Some(key)).and_then(|e| e.loop_phase);
    let before = phase(&rt, "list-sweep-run");
    advance(&mut rt, 0.2);
    assert_ne!(phase(&rt, "list-sweep-run"), before);
}

#[test]
fn the_development_summary_read_again_shows_faded_till_it_comes() {
    use jbb_core::jira::DevelopmentSummary;

    let mut rt = runtime_with_size(scene_demo, (1320.0, 1440.0));
    let issue = "10042".to_owned();
    let mut d = detail(&rt, TOP);
    d.card.id.clone_from(&issue);
    deliver(&mut rt, from_jira(d));
    let summary = || Ev::DevelopmentSummary { issue: issue.clone(), summary: Ok(DevelopmentSummary { commits: 8, ..Default::default() }) };
    deliver(&mut rt, summary());
    deliver(&mut rt, Ev::Development { issue: issue.clone(), found: Ok(None) });
    // Settled: the card's fields, asked for as it rests, say so in the frame they're asked for.
    advance(&mut rt, 1.0);
    advance(&mut rt, 1.0);
    assert_eq!(drawn(&rt, "detail-development"), Some(1.0));
    // The first lookup taken off the idle engine's queue, as if it had run: or asking again
    // would drop it, and its card's data be asked for at every frame.
    rt.state.engine.send(crate::engine::Cmd::KeepDevelopment { issue: None });
    assert!(matches!(&rt.state.engine.drain()[..], [Ev::DevelopmentSkipped { .. }]));
    // Five minutes on, asked again: the last summary stays, faded, till Jira answers.
    advance(&mut rt, 300.0);
    assert!(rt.state.development_reading(&issue));
    advance(&mut rt, 1.0);
    assert_eq!(drawn(&rt, "detail-development"), Some(crate::ui::pending::STALE));
    // Jira's answer comes first; GitHub's, still on its way, doesn't keep it faded.
    deliver(&mut rt, summary());
    advance(&mut rt, 1.0);
    assert!(rt.state.development_reading(&issue));
    assert_eq!(drawn(&rt, "detail-development"), Some(1.0));
}

/// The open card's header says "atualizando" as long as a part of it shows faded, read again:
/// its development summary, its pull requests. Never one gone and the other still on.
#[test]
fn the_card_s_header_waits_as_long_as_a_part_of_it_shows_faded() {
    use jbb_core::jira::DevelopmentSummary;

    let mut rt = runtime_with_size(scene_demo, (1320.0, 1440.0));
    let issue = "10042".to_owned();
    let mut d = detail(&rt, TOP);
    d.card.id.clone_from(&issue);
    deliver(&mut rt, from_jira(d));
    let summary = || Ev::DevelopmentSummary { issue: issue.clone(), summary: Ok(DevelopmentSummary { commits: 8, ..Default::default() }) };
    let found = || Ev::Development { issue: issue.clone(), found: Ok(Some(jbb_core::github::Found::default())) };
    deliver(&mut rt, summary());
    deliver(&mut rt, found());
    advance(&mut rt, 1.0);
    rt.state.engine.send(crate::engine::Cmd::KeepDevelopment { issue: None });
    assert!(matches!(&rt.state.engine.drain()[..], [Ev::DevelopmentSkipped { .. }]));
    let note = |rt: &Runtime<App>| drawn(rt, "detail-rereading").is_some();
    assert!(!note(&rt), "nothing read again");
    assert_eq!(drawn(&rt, "detail-prs"), Some(1.0));

    // Asked again: both faded, the header saying so.
    advance(&mut rt, 300.0);
    advance(&mut rt, 1.0);
    assert!(!rt.state.rereading(TOP), "the card itself not read again: the note is the sections'");
    assert_eq!(drawn(&rt, "detail-development"), Some(crate::ui::pending::STALE));
    assert_eq!(drawn(&rt, "detail-prs"), Some(crate::ui::pending::STALE));
    assert!(note(&rt));
    // Jira's summary comes: the pull requests still faded, still said.
    deliver(&mut rt, summary());
    advance(&mut rt, 1.0);
    assert_eq!(drawn(&rt, "detail-development"), Some(1.0));
    assert_eq!(drawn(&rt, "detail-prs"), Some(crate::ui::pending::STALE));
    assert!(note(&rt), "a part still faded");
    // GitHub's answer: nothing faded, nothing said.
    deliver(&mut rt, found());
    advance(&mut rt, 1.0);
    assert_eq!(drawn(&rt, "detail-prs"), Some(1.0));
    assert!(!note(&rt));
}

/// A saved filter as Jira has it, under the id the demo's tests give it.
fn saved_filter(jql: &str) -> jbb_core::model::Filter {
    jbb_core::model::Filter { id: "10001".into(), name: "Meu filtro".into(), jql: jql.into() }
}

const FILTER_KEPT: &str = "project = PAG ORDER BY rank";
const FILTER_EDITED: &str = "project = PAG AND status = Done ORDER BY rank";

/// Whether Jira is asked for list `id` with `jql`.
fn list_asked(rt: &Runtime<App>, id: &str, jql: &str) -> bool {
    rt.state.engine.waits(|c| matches!(c, crate::engine::Cmd::List { id: i, jql: j, .. } if i == id && j == jql))
}

#[test]
fn a_filter_edited_in_jira_while_its_list_is_read_is_read_with_its_new_query() {
    let mut rt = demo();
    // The filters as the cache kept them; the filter opened, read with its query as kept.
    deliver(&mut rt, Ev::Filters(vec![saved_filter(FILTER_KEPT)]));
    let id = crate::state::filter_view(&saved_filter(FILTER_KEPT));
    rt.update(|s, tx| s.open_view(&id, tx));
    advance(&mut rt, TICK);
    let req = rt.state.lists[&id].req;
    // Jira's filters come, this one edited on the web meanwhile; then the old query's answer.
    deliver(&mut rt, Ev::Filters(vec![saved_filter(FILTER_EDITED)]));
    let cards = rt.state.lists[MY_WORK].cards.clone();
    deliver(&mut rt, Ev::List { id: id.clone(), jql: FILTER_KEPT.into(), req, cards: Ok(cards), projects: None });
    let l = &rt.state.lists[&id];
    assert!(l.loading && l.jql == FILTER_EDITED && list_asked(&rt, &id, FILTER_EDITED), "left waiting for an answer that never comes: loading {}, query {:?}", l.loading, l.jql);
}

#[test]
fn a_filter_edited_in_jira_after_its_list_was_read_shows_the_old_cards_as_read_again() {
    let mut rt = demo();
    deliver(&mut rt, Ev::Filters(vec![saved_filter(FILTER_KEPT)]));
    let id = crate::state::filter_view(&saved_filter(FILTER_KEPT));
    rt.update(|s, tx| s.open_view(&id, tx));
    advance(&mut rt, TICK);
    let cards = rt.state.lists[MY_WORK].cards.clone();
    let req = rt.state.lists[&id].req;
    let row = format!("row-{}", cards[0].key);
    list_answer(&mut rt, &id, req, cards);
    assert!(!rt.state.lists[&id].loading);
    advance(&mut rt, 1.0);
    assert_eq!(drawn(&rt, &row), Some(1.0));
    // Jira's filters come with this one edited: its old query's cards are not its answer.
    deliver(&mut rt, Ev::Filters(vec![saved_filter(FILTER_EDITED)]));
    assert!(list_asked(&rt, &id, FILTER_EDITED), "the edited query asked for");
    assert_eq!(rt.state.shown().cards, crate::state::ShownCards::Previous);
    assert!(rt.state.shown().refreshing());
    let at = drawn(&rt, &row).expect("the old query's card");
    assert!((at - crate::ui::pending::STALE).abs() < 0.01, "the old query's card at {at}, the frame its new one is asked for");
}

#[test]
fn a_favourite_filter_gone_from_jira_while_open_leaves_for_a_list_that_is() {
    let mut rt = demo();
    let filter = jbb_core::model::Filter { id: "10001".into(), name: "Meu filtro".into(), jql: "project = PAG".into() };
    let id = crate::state::filter_view(&filter);
    deliver(&mut rt, Ev::Filters(vec![filter]));
    rt.update(|s, tx| s.open_view(&id, tx));
    advance(&mut rt, TICK);
    let req = rt.state.lists[&id].req;
    assert!(rt.state.lists[&id].loading);
    // Unstarred (or deleted) in Jira while read: its answer counts for nothing now.
    deliver(&mut rt, Ev::Filters(Vec::new()));
    let cards = rt.state.lists["mine"].cards.clone();
    deliver(&mut rt, Ev::List { id: id.clone(), jql: "project = PAG".into(), req, cards: Ok(cards), projects: None });
    assert!(rt.state.view(&rt.state.current).is_some(), "showing {:?}, a list gone", rt.state.current);
    assert!(rt.state.lists.get(&id).is_none_or(|l| !l.loading), "read for ever");
    let before = rt.state.current.clone();
    typed(&mut rt, "]");
    assert_ne!(rt.state.current, before, "] walks the lists");
}

#[test]
fn a_list_filtered_to_nothing_says_so_still_when_read_again_fails() {
    use crate::filters::Dim;
    let mut rt = demo();
    go_to(&mut rt, "sprint");
    let at = rt.state.filter_at();
    let mut picked = false;
    'outer: for s in rt.state.filter_choices(Dim::Status).to_vec() {
        let mut f = crate::filters::Filters::default();
        f.apply(&f.toggle_edit(Dim::Status, &s));
        for a in rt.state.filter_choices(Dim::Assignee).to_vec() {
            let mut both = f.clone();
            both.apply(&both.toggle_edit(Dim::Assignee, &a));
            if rt.state.cards().iter().all(|c| !both.matches(c)) {
                rt.state.toggle_filter(&at, Dim::Status, &s);
                rt.state.toggle_filter(&at, Dim::Assignee, &a);
                picked = true;
                break 'outer;
            }
        }
    }
    assert!(picked);
    rt.invalidate();
    rt.frame(TICK);
    assert!(rt.state.rows.is_empty() && !rt.state.cards().is_empty());
    rt.state.refresh();
    let l = rt.state.list().unwrap();
    let (jql, req) = (l.jql.clone(), l.req);
    deliver(&mut rt, Ev::List { id: "sprint".into(), jql, req, cards: Err("sem rede".into()), projects: None });
    let said: Vec<String> = rt.elements().into_iter().filter(|e| e.path.contains("list-empty")).filter_map(|e| e.text).collect();
    assert!(said.iter().any(|t| t == "Nenhum card com estes filtros"), "{} cards kept, said {said:?}", rt.state.cards().len());
}

#[test]
fn pressing_c_on_a_card_not_read_yet_leaves_the_shortcuts_shown() {
    let mut rt = demo();
    let next = rt.state.visible_keys()[1].clone();
    assert!(!rt.state.details.contains_key(&next));
    typed(&mut rt, "j");
    assert!(rt.find("composer").is_none());
    typed(&mut rt, "c");
    press(&mut rt, Key::Escape, Mods::default());
    let mods = ctrl();
    rt.physical_input(rune::PhysicalInput::Modifiers(mods));
    rt.update(|s, tx| crate::shell::on_modifiers(s, mods, tx));
    advance(&mut rt, 1.05);
    assert!(rt.find("global-shortcuts").is_some(), "the shortcuts held back by a composer never shown");
}

#[test]
fn escape_unmarking_cards_after_c_on_a_card_not_read_yet_leaves_the_shortcuts_shown() {
    let shortcuts = |rt: &mut Runtime<App>| {
        let mods = ctrl();
        rt.physical_input(rune::PhysicalInput::Modifiers(mods));
        rt.update(|s, tx| crate::shell::on_modifiers(s, mods, tx));
        advance(rt, 1.05);
        let shown = rt.find("global-shortcuts").is_some();
        let none = Mods::default();
        rt.physical_input(rune::PhysicalInput::Modifiers(none));
        rt.update(|s, tx| crate::shell::on_modifiers(s, none, tx));
        advance(rt, 0.5);
        shown
    };
    let mut rt = demo();
    typed(&mut rt, "j");
    typed(&mut rt, "x");
    assert!(rt.state.bulk_on());
    typed(&mut rt, "c");
    press(&mut rt, Key::Escape, Mods::default());
    assert!(!rt.state.bulk_on());
    assert!(shortcuts(&mut rt), "held back after Escape unmarked the cards");
}

#[test]
fn escape_closing_the_board_s_panel_after_c_on_a_card_not_read_yet_drops_the_composer_s_focus() {
    // `c` opens the card's panel, Escape closes it.
    let mut rt = runtime(crate::shell::scene_board);
    let key = rt.state.selected.clone().expect("a card");
    rt.state.details.remove(&key);
    typed(&mut rt, "c");
    assert!(rt.state.board_detail && rt.find("composer").is_none());
    press(&mut rt, Key::Escape, Mods::default());
    assert!(!rt.state.board_detail);
    // (The board shows no hints of its own here: what holds them back is said instead.)
    assert!(!rt.state.composer.focused, "the composer still waits for the focus, holding the hints back");
}

