//! jbb: Jira, but bearable. A desktop client for the people doing the work.
//!
//! `jbb` opens the window; `jbb PAG-123` opens that card (in the running window when there is
//! one). Debug builds also take `--snap out.png --scene demo` for headless renders.

#![forbid(unsafe_code)]
// A window app on Windows: no console opens beside it (debug builds keep one for their output).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod demo;
mod engine;
mod filters;
mod kanban;
mod state;
mod theme;
mod ui;

use jbb_core::inbox::TriageState;
use jbb_core::model::looks_like_key;
use jbb_core::ipc;
use rune::{AppSpec, Key, KeyEvent, Tx, Waker};

use crate::engine::{Engine, Ev};
use crate::state::{Action, App, Menu};

/// Wayland `app_id` and X11 `WM_CLASS`; also the name of the `.desktop` entry.
const APP_ID: &str = "jira-but-bearable";

fn key_arg() -> Option<String> {
    std::env::args().skip(1).map(|a| a.trim().to_uppercase()).find(|a| looks_like_key(a))
}

fn init() -> App {
    // The credentials are read on a worker; `Ev::Loaded` brings them.
    let mut app = App::new(Engine::start());
    app.pending_open = key_arg();
    app.engine.send(engine::Cmd::LoadBoardPrefs);
    app
}

fn setup(s: &mut App, waker: Waker) {
    s.engine.set_waker(waker);
    let engine = s.engine.clone();
    // Lets `jbb KEY` and the MCP server open cards here. Fails only when another window listens.
    // Probing for that window can take a moment, so it never runs on the UI thread.
    let _ = std::thread::Builder::new().name("jbb-ipc-start".into()).spawn(move || {
        let _ = ipc::listen(move |m| engine.emit(Ev::External(m)));
    });
}

/// Whether the window may close: `None` while a sign-out or a filters write is still going,
/// `Some(false)` when a write failed (shown here, and the close called off: closing again leaves
/// without it), `Some(true)` once everything is done.
fn may_close(s: &mut App) -> Option<bool> {
    // A reading the last frame showed goes to the disk queue first, so the wait covers it.
    s.mark_drawn_read();
    if s.signing_out > 0 {
        return None;
    }
    // A warning of losses not on screen yet (it shows with the next frame): this close was asked
    // before the person could read it, so it's called off.
    if s.toast.as_ref().is_some_and(|t| t.keep && !t.said) {
        s.closing = false;
        return Some(false);
    }
    let lost = s.engine.disk_settled()?;
    // Everything lost since the last such warning (whatever other warnings said or still wait to
    // say), in one shown at once: a second close leaves knowing it all.
    let (filters, visits) = (lost.filters - s.lost_told.filters, lost.visits - s.lost_told.visits);
    let mut what = Vec::new();
    if filters > 0 {
        what.push("guardar os filtros".to_owned());
    }
    if visits > 0 {
        what.push(format!("registrar {} em “Abertos aqui”", if visits == 1 { "1 card aberto".to_owned() } else { format!("{visits} cards abertos") }));
    }
    if lost.board > s.lost_told.board {
        what.push("guardar as preferências do quadro".to_owned());
    }
    let marks = lost.marks - s.lost_told.marks;
    if marks > 0 {
        what.push(format!("guardar {} da caixa de entrada", if marks == 1 { "1 leitura ou triagem".to_owned() } else { format!("{marks} leituras ou triagens") }));
    }
    s.lost_told = lost;
    if what.is_empty() {
        return Some(true);
    }
    s.closing = false;
    s.warn_lost(&format!("Não deu para {}. Feche de novo para sair assim.", what.join(" nem ")), true);
    Some(false)
}

fn poll(s: &mut App, now: f64, tx: &mut Tx) -> bool {
    s.now = now;
    let open = s.menu.is_some();
    let mut changed = s.absorb(tx);
    changed |= s.mark_drawn_read();
    changed |= s.inbox_tick(tx);
    if let Some(at) = s.prs_tick() {
        tx.wake_at(at); // the open card's pull requests, looked at again
    }
    s.capture_tick();
    s.recheck_status_menu();
    // Said with any toast announced in this frame (Rune keeps one announcement per frame).
    let notice = s.take_unconfirmed_notice();
    // Keys typed for a menu an event just closed (still on their way, or typed before the
    // frame without it shows) act as nothing, whatever wakes or polls come in between.
    if open && s.menu.is_none() {
        s.keys_dropped_until = now + KEYS_DROPPED_FOR;
    }
    if s.closing {
        match may_close(s) {
            None => {}
            Some(true) => tx.close_window(),
            Some(false) => changed = true,
        }
    }
    s.palette_tick(now, tx);
    s.boards_tick(now, tx);
    // Its time counts from the frame that shows it, however late that comes.
    if s.toast.as_ref().is_none_or(|t| !t.live(now)) && s.toast_done() {
        changed = true;
    }
    let mut toast = None;
    if let Some(t) = s.toast.as_mut() {
        if !t.said {
            t.said = true;
            t.until = now + t.lasts();
            toast = Some(state::Spoken { text: t.text.clone(), error: t.error, keep: t.keep });
        }
        tx.wake_at(t.until);
    }
    if let Some((text, assertive)) = s.say(now, toast, notice) {
        tx.announce(text, if assertive { rune::LiveRegion::Assertive } else { rune::LiveRegion::Polite });
    } else if let Some(c) = s.capture.as_mut().filter(|c| c.open && !c.said) {
        // The form's problem, once nothing else is said this frame (the last one said wins); one
        // that came with the form closed is said when it opens again.
        c.said = true;
        if let Some(e) = c.problem.clone() {
            tx.announce(e, rune::LiveRegion::Assertive);
        }
    }
    changed
}

/// How long, in seconds, keys after an event closed a menu are taken as typed for that menu:
/// under the time anyone takes to see it close and react.
const KEYS_DROPPED_FOR: f64 = 0.25;

/// Where letters are text, not shortcuts (the sign-in form returns before any shortcut).
const TEXT_FIELDS: [&str; 2] = ["palette-input", "composer"];

fn on_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    // Before the sign-in form's own return: a sign-in an event brought up gets no key typed
    // for the menu it closed.
    if s.drops_keys(tx.clock()) {
        return true;
    }
    if s.signin.is_some() {
        return false;
    }
    if ev.is_command('k') || ev.is_command('p') {
        s.open_palette("");
        return true;
    }
    if ev.is_command('n') && s.palette.is_none() && s.menu.is_none() {
        s.help = false;
        s.open_capture();
        return true;
    }
    if rune_kit::shell::is_sidebar_toggle(ev) {
        s.sidebar.toggle();
        return true;
    }
    // Which transition takes a dropped card into its column: by number, or Escape to leave it.
    if s.board_choice.is_some() {
        match &ev.key {
            Key::Escape => s.board_unchoose(),
            Key::Text(d) if d.len() == 1 && d.as_bytes()[0].is_ascii_digit() && d != "0" => {
                if !tx.key_repeat()
                    && let Some(key) = s.board_choice.as_ref().map(|c| c.key.clone())
                {
                    s.board_pick(&key, usize::from(d.as_bytes()[0] - b'1'));
                }
            }
            _ => return false,
        }
        return true;
    }
    if ev.key == Key::Escape {
        // A select of the form open: just it closes.
        if let Some(c) = s.capture.as_mut().filter(|c| c.open) {
            if c.menu.take().is_none() {
                s.close_capture();
            }
            return true;
        }
        if s.palette.take().is_some() || s.menu.take().is_some() || std::mem::take(&mut s.help) {
            return true;
        }
        if s.on_board() && s.board_escape(tx) {
            tx.animated();
            return true;
        }
        tx.blur();
        return false;
    }
    // Ctrl Enter sends the form from any of its controls, the selects included (the editors
    // take it first); never an unsure one again (`submit_capture(false)`).
    if ev.key == Key::Enter && (ev.mods.ctrl || ev.mods.cmd) && s.capture.as_ref().is_some_and(|c| c.open && c.menu.is_none()) {
        if !tx.key_repeat() {
            s.submit_capture(false);
        }
        return true;
    }
    // Single-key shortcuts only while nothing is being typed into and no overlay is up. A button
    // keeping focus (the funnel after its menu closes) doesn't count.
    let typing = tx.focused().is_some_and(|k| TEXT_FIELDS.contains(&k));
    if typing || s.menu.is_some() || s.palette.is_some() || s.help || s.capture_open() || ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return false;
    }
    // "Pode esperar" opens and closes with Tab until something has focus (Shift Tab moves it).
    if ev.key == Key::Tab && !ev.mods.shift && tx.focused().is_none() && s.rows.iter().any(|r| matches!(r, state::Row::Band(jbb_core::inbox::Band::Later, _))) {
        s.toggle_later();
        return true;
    }
    // The board under the open card's panel (a narrow window) takes no keys till it shows.
    if s.on_board() && !s.board_covered.get() && on_board_key(s, ev, tx) {
        return true;
    }
    let text = match &ev.key {
        Key::Down => "j",
        Key::Up => "k",
        Key::Text(t) => t.as_str(),
        _ => return false,
    };
    match text {
        // The list's order, not the board's: not under a board (even one the panel covers).
        "j" if !s.on_board() => s.step(1, tx),
        "k" if !s.on_board() => s.step(-1, tx),
        "]" => s.step_view(1, tx),
        "[" => s.step_view(-1, tx),
        "/" => s.open_palette(""),
        ":" => s.open_palette(":"),
        "c" if s.selected.is_some() => s.composer.focused = true,
        "s" => s.open_menu(Menu::Status),
        "a" if s.selected.is_some() => s.menu = Some(Menu::Assignee),
        "f" => s.menu = Some(Menu::Filter),
        "v" => s.toggle_board(tx),
        // A write: only a fresh press (a key held as a menu closed repeats into here).
        "i" if !tx.key_repeat() => s.take_it(),
        // The inbox's triage: writes too.
        "e" if s.can_triage() && !tx.key_repeat() => s.triage(TriageState::Seen, None, tx),
        "z" if s.can_triage() => s.open_snooze(),
        "m" if s.can_triage() && !tx.key_repeat() => s.triage(TriageState::Muted, None, tx),
        "u" if s.in_inbox() && !tx.key_repeat() => s.undo_triage(tx),
        "b" => s.copy_branch(tx),
        "y" => s.copy_key(false, tx),
        "Y" => s.copy_key(true, tx),
        "o" => s.open_in_browser(tx),
        "r" => s.act(Action::Refresh, tx),
        "?" => s.act(Action::Help, tx),
        "t" => s.act(Action::ToggleTheme, tx),
        d if d.len() == 1 && d.as_bytes()[0].is_ascii_digit() && d != "0" => {
            let i = usize::from(d.as_bytes()[0] - b'1');
            if let Some(id) = s.views.get(i).map(|v| v.id.clone()) {
                s.open_view(&id, tx);
            }
        }
        _ => return false,
    }
    true
}

/// The board's own keys: arrows (or h j k l) go across and along the columns, Shift with them
/// (or H and L) carries the selected card to the next column; the card's menus open its panel.
fn on_board_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let fresh = !tx.key_repeat();
    let text = match &ev.key {
        Key::Left if ev.mods.shift => "H",
        Key::Right if ev.mods.shift => "L",
        Key::Left => "h",
        Key::Right => "l",
        Key::Down => "j",
        Key::Up => "k",
        Key::Enter if tx.focused().is_none() => " ",
        Key::Text(t) => t.as_str(),
        _ => return false,
    };
    match text {
        "h" => s.board_step(-1, 0, tx),
        "l" => s.board_step(1, 0, tx),
        "j" => s.board_step(0, 1, tx),
        "k" => s.board_step(0, -1, tx),
        // A write: only a fresh press.
        "H" if fresh => s.board_shift(-1, tx),
        "L" if fresh => s.board_shift(1, tx),
        "H" | "L" => {}
        " " => match s.selected.clone() {
            Some(key) => {
                tx.animated();
                s.open_board_detail(&key, tx);
            }
            None => s.board_step(0, 0, tx),
        },
        "x" => {
            tx.animated();
            s.fold_current(tx);
        }
        "g" => s.cycle_columns(),
        "w" => s.cycle_lanes(),
        "d" => s.toggle_compact(),
        "s" => s.board_menu(Menu::Status),
        "a" if s.selected.is_some() => s.board_menu(Menu::Assignee),
        "c" if s.selected.is_some() => {
            s.board_detail = true;
            s.composer.focused = true;
        }
        _ => return false,
    }
    true
}

fn scene_demo(s: &mut App) {
    s.engine = Engine::idle();
    s.filters_ready = true; // nothing saved to wait for
    demo::load(s);
}

fn scene_inbox(s: &mut App) {
    scene_demo(s);
    demo::load_inbox(s);
    s.current = state::INBOX.into();
    s.rebuild_rows();
}

fn scene_light(s: &mut App) {
    scene_demo(s);
    s.dark = Some(false);
}

fn scene_palette(s: &mut App) {
    scene_demo(s);
    s.open_palette("pix");
    let cards = s.lists.get("mine").map(|l| l.cards.iter().filter(|c| c.summary.to_lowercase().contains("pix")).cloned().collect()).unwrap_or_default();
    if let Some(p) = s.palette.as_mut() {
        p.local = cards;
        p.remote_pending = false;
    }
}

fn scene_menu(s: &mut App) {
    scene_demo(s);
    s.open_status_menu(); // as a person opens it; the answers below stand in for Jira's
    let to = |id: &str, name: &str, cat| jbb_core::model::Transition { id: id.into(), name: name.into(), to: jbb_core::model::Status { id: name.into(), name: name.into(), category: cat } };
    use jbb_core::model::Category::*;
    s.transitions.insert("PAG-1214".into(), vec![to("11", "A fazer", ToDo), to("21", "Em revisão", InProgress), to("31", "Concluído", Done)]);
    let col = |name: &str| jbb_core::board::Column { name: name.into(), statuses: vec![name.into()], max: None };
    let board = jbb_core::board::Board { id: 1, name: "Pagamentos".into(), columns: vec![col("A fazer"), col("Em desenvolvimento"), col("Em revisão"), col("Homologação"), col("Concluído")], ..Default::default() };
    s.boards.insert("PAG-1214".into(), vec![board]);
}

fn scene_filter(s: &mut App) {
    scene_demo(s);
    for name in ["Em desenvolvimento", "Em revisão"] {
        if let Some(c) = filters::choices(s.cards(), filters::Dim::Status, &s.filter().cloned().unwrap_or_default()).into_iter().find(|c| c.label == name) {
            let at = s.filter_at();
            s.toggle_filter(&at, filters::Dim::Status, &c);
        }
    }
    s.menu = Some(Menu::Filter);
}

fn scene_capture(s: &mut App) {
    scene_demo(s);
    s.open_capture();
    demo::capture(s);
}

fn scene_help(s: &mut App) {
    scene_demo(s);
    s.help = true;
}

fn scene_board(s: &mut App) {
    scene_demo(s);
    s.current = "sprint".into();
    s.kanban.views.entry(s.current.clone()).or_default().board = true;
    let col = |name: &str, max| jbb_core::board::Column { name: name.into(), statuses: vec![name.into()], max };
    let board = jbb_core::board::Board { id: 7, name: "Pagamentos".into(), columns: vec![col("A fazer", None), col("Em desenvolvimento", Some(3)), col("Em revisão", Some(2)), col("Concluído", None)], ..Default::default() };
    s.project_boards.insert("PAG".into(), (vec![board], 0));
    s.rebuild_rows();
    if let Some(key) = s.cards().iter().find(|c| c.status.category == jbb_core::model::Category::InProgress).map(|c| c.key.clone()) {
        s.selected = Some(key);
    }
}

fn scene_board_lanes(s: &mut App) {
    scene_board(s);
    s.kanban.views.entry(s.current.clone()).or_default().lanes = kanban::Lanes::Assignee;
    s.board_detail = true;
}

fn scene_signin(s: &mut App) {
    s.engine = Engine::idle();
    s.cfg = None;
    s.me = None;
    s.signin = Some(state::SignIn::new(None));
}

fn main() {
    // A second `jbb KEY` hands the key to the window that's already open and leaves.
    if let Some(key) = key_arg()
        && ipc::send(&ipc::Message::Open(key)).is_ok()
    {
        return;
    }
    // The desktop matches the window to `jira-but-bearable.desktop` by this id: without it, GNOME
    // on Wayland can't track the window for Alt+Tab and activation.
    rune::set_app_id(APP_ID);
    let spec = AppSpec::<App> {
        min_size: Some((760.0, 480.0)),
        scenes: &[
            ("demo", scene_demo),
            ("inbox", scene_inbox),
            ("light", scene_light),
            ("palette", scene_palette),
            ("menu", scene_menu),
            ("help", scene_help),
            ("capture", scene_capture),
            ("filter", scene_filter),
            ("board", scene_board),
            ("board-lanes", scene_board_lanes),
            ("signin", scene_signin),
        ],
        fonts: rune_theme_opencode::FONTS,
        families: rune_theme_opencode::FAMILIES,
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        ..AppSpec::new("Jira, mas suportável", (1320.0, 840.0), init, ui::view)
    };
    // Closing waits for filters still being written, so the last change isn't lost (see `poll`).
    // The toolbar is the titlebar: the window's buttons sit in its band, not in a bar above it.
    rune::App::new(spec)
        .titlebar(rune::Titlebar::new(rune_kit::shell::TOOLBAR_HEIGHT))
        .on_frame_drawn(|rt| rt.state.frame_drawn())
        .on_close_request(|s: &mut App, tx| {
            s.now = tx.clock(); // no poll may have run for a while: a warning gets its full time
            match may_close(s) {
                Some(true) => rune::CloseResponse::Close,
                Some(false) => rune::CloseResponse::Defer,
                // Still going: `poll` closes, or shows the failure, once it's done.
                None => {
                    s.closing = true;
                    s.toast("Terminando de guardar antes de fechar…".into(), false);
                    rune::CloseResponse::Defer
                }
            }
        })
        .run();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Change, Need};
    use rune::{Env, Mods, Runtime};

    fn demo() -> Runtime<App> {
        let mut app = App::new(Engine::idle());
        scene_demo(&mut app);
        let mut rt = Runtime::new(app, ui::view, (1320.0, 840.0), Env { system_dark: true, scale: 1.0 });
        rt.poll = Some(poll);
        rt.on_key = Some(on_key);
        rt.frame(0.0);
        rt
    }

    fn inbox() -> Runtime<App> {
        let mut rt = demo();
        scene_inbox(&mut rt.state);
        rt.frame(0.0);
        rt
    }

    /// The band of the inbox's card `key` (the demo's ids are the keys' numbers).
    fn band(rt: &Runtime<App>, key: &str) -> Option<jbb_core::inbox::Band> {
        rt.state.inbox.bands.band_of(key.trim_start_matches("PAG-"))
    }

    #[test]
    fn a_triaged_card_leaves_the_inbox_and_comes_back_with_undo() {
        use jbb_core::inbox::Band;
        let mut rt = inbox();
        assert_eq!(rt.state.selected.as_deref(), Some("PAG-1214"));
        assert_eq!(band(&rt, "PAG-1214"), Some(Band::Now));
        typed(&mut rt, "e");
        assert_eq!(band(&rt, "PAG-1214"), None);
        assert!(!rt.state.visible_keys().contains(&"PAG-1214".to_owned()));
        assert_eq!(rt.state.selected.as_deref(), Some("PAG-1226"), "the next row takes the selection");
        typed(&mut rt, "m");
        assert_eq!(band(&rt, "PAG-1226"), None);
        typed(&mut rt, "u");
        assert_eq!(band(&rt, "PAG-1226"), Some(Band::Next));
        assert_eq!(rt.state.selected.as_deref(), Some("PAG-1226"));
        typed(&mut rt, "u");
        assert_eq!(band(&rt, "PAG-1214"), Some(Band::Now));
        typed(&mut rt, "z");
        assert_eq!(rt.state.menu, Some(Menu::Snooze));
    }

    #[test]
    fn a_card_that_moved_to_another_key_is_still_triaged() {
        let mut rt = inbox();
        // As Jira's detail has it, with its id.
        let shown = rt.state.lists[state::INBOX].cards.iter().find(|c| c.key == "PAG-1214").cloned().expect("card");
        rt.state.details.get_mut("PAG-1214").expect("detail").card = shown;
        let mut d = rt.state.details["PAG-1214"].clone();
        d.card.key = "OPS-7".into();
        d.card.updated_ms += 1;
        rt.state.keep_detail(d, None, state::Source::Jira);
        rt.frame(0.1);
        assert!(rt.state.visible_keys().contains(&"OPS-7".to_owned()));
        assert!(!rt.state.visible_keys().contains(&"PAG-1214".to_owned()));
        assert_eq!(rt.state.selected.as_deref(), Some("OPS-7"), "the selection follows the issue");
        assert!(rt.state.can_triage());
        typed(&mut rt, "e");
        assert_eq!(band(&rt, "PAG-1214"), None);
        assert!(!rt.state.visible_keys().iter().any(|k| k == "OPS-7" || k == "PAG-1214"));
        // A newer version under the new key, hidden as it is: found by its id, it comes back.
        let mut d = rt.state.details["OPS-7"].clone();
        d.card.updated_ms += 1;
        rt.state.keep_detail(d, None, state::Source::Jira);
        rt.frame(0.2);
        assert!(band(&rt, "PAG-1214").is_some(), "changed since it was seen");
        assert!(rt.state.visible_keys().contains(&"OPS-7".to_owned()));
    }

    #[test]
    fn a_card_changed_in_the_window_is_scored_again() {
        let mut rt = inbox();
        let why = |rt: &Runtime<App>| rt.state.inbox.scored["1214"].0.reasons[0].text.clone();
        assert!(why(&rt).contains("Highest"));
        let mut d = rt.state.details["PAG-1214"].clone();
        d.card = rt.state.lists[state::INBOX].cards.iter().find(|c| c.key == "PAG-1214").cloned().expect("card");
        d.card.priority = Some("Low".into());
        d.card.updated_ms += 1;
        rt.state.keep_detail(d, None, state::Source::Jira);
        rt.frame(0.1);
        assert!(!why(&rt).contains("Highest"), "scored as the window shows it");
    }

    #[test]
    fn a_card_done_here_is_gone_after_another_list() {
        use jbb_core::model::{Category, Status};
        let mut rt = inbox();
        let mut d = rt.state.details["PAG-1214"].clone();
        d.card = rt.state.lists[state::INBOX].cards.iter().find(|c| c.key == "PAG-1214").cloned().expect("card");
        d.card.status = Status { id: "done".into(), name: "Concluído".into(), category: Category::Done };
        d.card.updated_ms += 1;
        rt.state.keep_detail(d, None, state::Source::Jira);
        rt.frame(0.1);
        assert!(band(&rt, "PAG-1214").is_some(), "selected: it stays");
        typed(&mut rt, "2");
        typed(&mut rt, "1");
        assert!(rt.state.in_inbox());
        assert_eq!(band(&rt, "PAG-1214"), None);
    }

    #[test]
    fn a_card_done_here_leaves_the_inbox_at_the_next_move() {
        use jbb_core::model::{Category, Status};
        let mut rt = inbox();
        assert_eq!(rt.state.selected.as_deref(), Some("PAG-1214"));
        let mut d = rt.state.details["PAG-1214"].clone();
        d.card = rt.state.lists[state::INBOX].cards.iter().find(|c| c.key == "PAG-1214").cloned().expect("card");
        d.card.status = Status { id: "done".into(), name: "Concluído".into(), category: Category::Done };
        d.card.updated_ms += 1;
        rt.state.keep_detail(d, None, state::Source::Jira);
        rt.frame(0.1);
        assert!(band(&rt, "PAG-1214").is_some(), "selected: it stays");
        typed(&mut rt, "k");
        assert_eq!(rt.state.selected.as_deref(), Some("PAG-1209"));
        assert_eq!(band(&rt, "PAG-1214"), None);
    }

    #[test]
    fn a_card_back_in_its_column_before_a_reading_has_no_time_there() {
        use jbb_core::inbox::Signal;
        let mut rt = inbox();
        let column = |rt: &Runtime<App>| rt.state.inbox.scored["1209"].0.has(Signal::Column);
        assert!(column(&rt));
        let mut d = rt.state.details["PAG-1214"].clone();
        d.card = rt.state.lists[state::INBOX].cards.iter().find(|c| c.key == "PAG-1209").cloned().expect("card");
        let back = d.card.status.clone();
        d.card.status.id = "elsewhere".into();
        d.card.updated_ms += 1;
        rt.state.keep_detail(d.clone(), None, state::Source::Jira);
        rt.frame(0.1);
        assert!(!column(&rt), "out of the column");
        d.card.status = back;
        d.card.updated_ms += 1;
        rt.state.keep_detail(d, None, state::Source::Jira);
        rt.frame(0.2);
        assert!(!column(&rt), "back in it: its time there starts over, unknown until a reading");
    }

    #[test]
    fn triage_keys_do_nothing_outside_the_inbox() {
        let mut rt = demo();
        scene_inbox(&mut rt.state);
        rt.state.current = "mine".into();
        rt.state.rebuild_rows();
        typed(&mut rt, "e");
        assert!(band(&rt, "PAG-1214").is_some());
    }

    #[test]
    fn the_open_cards_prs_are_asked_for_again_only_after_five_minutes() {
        let mut rt = demo();
        typed(&mut rt, "j");
        let key = rt.state.selected.clone().expect("a card selected");
        let asked = rt.state.prs.get(&key).map(|p| p.asked).expect("asked for once shown");
        rt.state.engine.emit(Ev::Prs { key: key.clone(), found: Err("sem gh".into()) });
        rt.frame(0.1);
        assert_eq!(rt.state.prs[&key].found, Some(Err("sem gh".into())));
        rt.state.now = asked + 299.0;
        assert_eq!(rt.state.prs_tick(), Some(asked + 300.0), "the window wakes when they expire");
        assert_eq!(rt.state.prs[&key].asked, asked, "kept for five minutes");
        rt.state.now = asked + 300.0;
        rt.state.prs_tick();
        assert_eq!(rt.state.prs[&key].asked, asked + 300.0);
        assert!(rt.state.prs[&key].found.is_some(), "the last answer stays shown meanwhile");
        rt.state.engine.emit(Ev::PrsSkipped { key: key.clone() });
        rt.frame(0.1);
        assert_eq!(rt.state.prs_tick(), Some(rt.state.now + 300.0), "a search dropped unrun is asked again at once");
        typed(&mut rt, "b");
        let toast = rt.state.toast.as_ref().map(|t| t.text.clone()).unwrap_or_default();
        assert!(toast.starts_with(&format!("Branch {key}-")), "{toast}");
    }

    #[test]
    fn a_capture_keeps_its_draft_and_never_sends_an_unsure_one_again_by_itself() {
        use jbb_core::capture::{Field, Input, Kind, Sent};
        let mut rt = demo();
        typed(&mut rt, "j");
        let ctrl = Mods { cmd: true, ctrl: true, ..Mods::default() };
        press(&mut rt, Key::Command('n'), ctrl);
        assert!(rt.state.capture_open());
        let id = rt.state.capture.as_ref().map(|c| c.id.clone()).expect("a draft");
        let c = rt.state.capture.as_ref().expect("a draft");
        assert_eq!(c.project_key(), "PAG", "the selected card's project, none captured yet");
        assert!(c.texts["summary"].focused && !c.project.focused, "typing goes to the summary while the fields load");
        assert!(matches!(&c.kinds, Some((p, None)) if p == "PAG"), "its types asked for");
        let kind = |id: &str, name: &str, subtask| Kind { id: id.into(), name: name.into(), subtask };
        rt.state.engine.emit(Ev::CaptureKinds { project: "PAG".into(), kinds: Ok(("100".into(), vec![kind("3", "Subtarefa", true), kind("1", "Tarefa", false)])) });
        rt.frame(0.1);
        let c = rt.state.capture.as_ref().expect("a draft");
        assert_eq!(c.kind, "1", "the first type that isn't a subtask");
        assert!(matches!(&c.fields, Some((at, None)) if *at == ("PAG".to_owned(), "1".to_owned())), "its fields asked for");
        let fields = vec![
            Field { id: "summary".into(), name: "Resumo".into(), input: Input::Text, required: true, default: false },
            Field { id: "assignee".into(), name: "Responsável".into(), input: Input::User, required: false, default: false },
        ];
        rt.state.engine.emit(Ev::CaptureFields { project: "PAG".into(), kind: "1".into(), fields: Ok(fields) });
        rt.frame(0.1);

        // From the select past the summary, Ctrl Enter sends the form too.
        press(&mut rt, Key::Tab, Mods::default());
        rt.frame(0.1);
        assert!(!rt.state.capture.as_ref().expect("a draft").texts["summary"].focused, "focus left the summary");
        press(&mut rt, Key::Enter, Mods { ctrl: true, ..Mods::default() });
        let c = rt.state.capture.as_ref().expect("a draft");
        assert!(!c.sending);
        assert_eq!(c.problem.as_deref(), Some("Preencha Resumo."));
        assert!(c.said, "the problem said to the screen reader in the key's frame");

        // Closed, the draft stays: Ctrl N brings it back.
        press(&mut rt, Key::Escape, Mods::default());
        assert!(!rt.state.capture_open());
        press(&mut rt, Key::Command('n'), ctrl);
        let c = rt.state.capture.as_mut().expect("a draft");
        assert_eq!(c.id, id);
        c.texts.get_mut("summary").expect("summary").text = "Pix duplica estornos".into();
        rt.state.submit_capture(false);
        let c = rt.state.capture.as_ref().expect("a draft");
        assert!(c.sending && c.sent.as_ref().is_some_and(|(p, _)| p == "PAG"));

        // Its answer comes with the form closed: said once it opens again.
        press(&mut rt, Key::Escape, Mods::default());
        rt.state.engine.emit(Ev::Captured { draft: id.clone(), project: "PAG".into(), sent: Sent::Unsure("Não deu para confirmar se o card foi criado.".into()) });
        rt.frame(0.1);
        let c = rt.state.capture.as_ref().expect("the draft stays");
        assert!(c.unsure() && !c.sending && !c.open && !c.said);
        press(&mut rt, Key::Command('n'), ctrl);
        assert!(rt.state.capture.as_ref().is_some_and(|c| c.open && c.said), "said with the form back");
        rt.state.submit_capture(false);
        assert!(!rt.state.capture.as_ref().is_some_and(|c| c.sending), "not sent again without asking");
        let first = rt.state.capture.as_ref().and_then(|c| c.unsure.clone()).expect("unsure");
        // What fails after an unsure sending leaves it unsure: no plain sending, the search from it.
        rt.state.capture.as_mut().and_then(|c| c.texts.get_mut("summary")).expect("summary").text.clear();
        rt.state.submit_capture(true);
        assert!(rt.state.capture.as_ref().is_some_and(|c| c.unsure() && !c.sending && c.problem.as_deref() == Some("Preencha Resumo.")));
        rt.state.capture.as_mut().and_then(|c| c.texts.get_mut("summary")).expect("summary").text = "Pix duplica estornos".into();
        // Never to another project: the search looks only in the unsure one's.
        rt.state.capture.as_mut().expect("a draft").project.text = "OUT".into();
        rt.state.submit_capture(true);
        assert!(rt.state.capture.as_ref().is_some_and(|c| !c.sending && c.problem.as_deref().is_some_and(|p| p.contains("PAG"))));
        rt.state.capture.as_mut().expect("a draft").project.text = "PAG".into();
        rt.state.submit_capture(true);
        assert!(rt.state.capture.as_ref().is_some_and(|c| c.sending), "sent again when asked to");
        rt.state.engine.emit(Ev::Captured { draft: id.clone(), project: "PAG".into(), sent: Sent::Refused("O Jira respondeu 400.".into()) });
        rt.frame(0.1);
        assert_eq!(rt.state.capture.as_ref().and_then(|c| c.unsure.clone()), Some(first.clone()), "still unsure of the first");
        rt.state.submit_capture(false);
        assert!(!rt.state.capture.as_ref().is_some_and(|c| c.sending));
        rt.state.engine.emit(Ev::Captured { draft: id.clone(), project: "PAG".into(), sent: Sent::Unsure("Sem conexão.".into()) });
        rt.frame(0.1);
        assert_eq!(rt.state.capture.as_ref().and_then(|c| c.unsure.clone()), Some(first), "searched from the earliest");
        rt.state.submit_capture(true);

        rt.state.engine.emit(Ev::Captured { draft: id, project: "PAG".into(), sent: Sent::Created("PAG-2000".into()) });
        rt.frame(0.1);
        assert!(rt.state.capture.is_none(), "done with the draft");
        assert_eq!(rt.state.capture_project.as_deref(), Some("PAG"));
        assert_eq!(rt.state.selected.as_deref(), Some("PAG-2000"), "the card created opens");
        assert_eq!(rt.state.toast.as_ref().map(|t| t.text.as_str()), Some("PAG-2000 criado"));
    }

    #[test]
    fn a_capture_refused_keeps_the_draft_with_jiras_message() {
        let mut rt = demo();
        rt.state.open_capture();
        let id = rt.state.capture.as_ref().map(|c| c.id.clone()).expect("a draft");
        rt.state.engine.emit(Ev::Captured { draft: id, project: "PAG".into(), sent: jbb_core::capture::Sent::Refused("O Jira respondeu 400. summary: obrigatório".into()) });
        rt.frame(0.1);
        let c = rt.state.capture.as_ref().expect("the draft stays");
        assert_eq!(c.problem.as_deref(), Some("O Jira respondeu 400. summary: obrigatório"));
        assert!(!c.unsure());
    }

    #[test]
    fn tab_opens_the_band_that_can_wait() {
        let mut rt = inbox();
        let later = |rt: &Runtime<App>| rt.state.visible_keys().contains(&"PAG-1230".to_owned());
        assert!(!later(&rt));
        press(&mut rt, Key::Tab, Mods::default());
        assert!(later(&rt));
        press(&mut rt, Key::Tab, Mods::default());
        assert!(!later(&rt));
    }

    #[test]
    fn a_card_shown_whole_is_read_and_moves_only_at_the_next_step() {
        use jbb_core::inbox::{Band, Signal};
        let mut rt = inbox();
        assert!(rt.state.inbox.scored["1209"].0.has(Signal::Comment));
        typed(&mut rt, "k");
        assert_eq!(rt.state.selected.as_deref(), Some("PAG-1209"));
        let mut d = rt.state.details["PAG-1214"].clone();
        d.card = rt.state.card("PAG-1209").cloned().expect("card");
        (d.comments, d.comments_total) = (Vec::new(), 0);
        rt.state.keep_detail(d, None, state::Source::Jira);
        rt.state.frame_drawn();
        rt.frame(0.2);
        assert!(!rt.state.inbox.scored["1209"].0.has(Signal::Comment), "read: no new comment");
        assert_eq!(band(&rt, "PAG-1209"), Some(Band::Now), "kept where it was while selected");
        typed(&mut rt, "j");
        assert_eq!(band(&rt, "PAG-1209"), Some(Band::Next));
    }

    #[test]
    fn an_older_reading_of_the_inbox_is_dropped() {
        let mut rt = inbox();
        rt.state.refresh();
        rt.state.engine.emit(Ev::Inbox { req: 0, data: Ok(Box::default()), cached: false });
        rt.frame(0.2);
        assert!(band(&rt, "PAG-1214").is_some(), "an answer to an earlier request");
        rt.state.engine.emit(Ev::Inbox { req: 0, data: Ok(Box::default()), cached: true });
        rt.frame(0.3);
        assert!(band(&rt, "PAG-1214").is_some(), "the cache after Jira");
    }

    fn press(rt: &mut Runtime<App>, key: Key, mods: Mods) {
        rt.key(KeyEvent { key, mods });
        rt.frame(1.0 / 60.0);
    }

    fn typed(rt: &mut Runtime<App>, s: &str) {
        for c in s.chars() {
            press(rt, Key::Text(c.to_string()), Mods::default());
        }
    }

    #[test]
    fn a_refused_change_puts_the_card_back() {
        let mut rt = demo();
        let before = rt.state.card("PAG-1214").and_then(|c| c.assignee.clone());
        assert!(before.is_some());
        rt.state.assign(None);
        assert_eq!(rt.state.card("PAG-1214").and_then(|c| c.assignee.clone()), None, "shown at once");
        // A second change waits for the first.
        rt.state.take_it();
        assert_eq!(rt.state.card("PAG-1214").and_then(|c| c.assignee.clone()), None);
        let change = Change::Card;
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change, what: String::new(), result: Err("sem permissão".into()) });
        rt.frame(0.1);
        assert_eq!(rt.state.card("PAG-1214").and_then(|c| c.assignee.clone()), before);
        assert!(rt.state.cards().iter().filter(|c| c.key == "PAG-1214").all(|c| c.assignee == before), "lists too");
    }

    fn card_in_lists(rt: &Runtime<App>, key: &str) -> Vec<jbb_core::Card> {
        rt.state.lists.values().flat_map(|l| l.cards.iter()).filter(|c| c.key == key).cloned().collect()
    }

    #[test]
    fn an_older_detail_never_moves_the_lists_back() {
        let mut rt = demo();
        let mut old = rt.state.details["PAG-1214"].clone();
        old.card.updated_ms -= 60_000;
        old.card.summary = "Título antigo".into();
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(old)), cached: true, need: Need::Show, read: None });
        rt.frame(0.1);
        assert!(card_in_lists(&rt, "PAG-1214").iter().all(|c| c.summary != "Título antigo"));
        assert_ne!(rt.state.details["PAG-1214"].card.summary, "Título antigo");
    }

    #[test]
    fn an_accepted_change_stays_until_the_fresh_card_arrives() {
        let mut rt = demo();
        rt.state.assign(None);
        let change = Change::Card;
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change, what: String::new(), result: Ok(()) });
        rt.frame(0.1);
        // The cache answers first, with the card as it was before the change.
        let stale = rt.state.details["PAG-1214"].clone();
        let mut before = stale.clone();
        before.card.assignee = rt.state.me.clone();
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(before)), cached: true, need: Need::Show, read: None });
        rt.frame(0.2);
        assert_eq!(rt.state.card("PAG-1214").and_then(|c| c.assignee.clone()), None);
        // Then Jira, with the change in it.
        let mut fresh = stale;
        fresh.card.updated_ms += 1_000;
        fresh.card.assignee = None;
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(fresh)), cached: false, need: Need::Show, read: None });
        rt.frame(0.3);
        assert_eq!(rt.state.card("PAG-1214").and_then(|c| c.assignee.clone()), None);
        rt.state.take_it(); // nothing pending any more
        assert!(rt.state.card("PAG-1214").and_then(|c| c.assignee.clone()).is_some());
    }

    #[test]
    fn rejected_credentials_go_back_to_sign_in_on_the_default_list() {
        let mut rt = demo();
        rt.state.current = "filter-9".into();
        rt.state.engine.emit(Ev::Rejected { cfg: rt.state.cfg.clone(), error: "outra conta".into() });
        rt.frame(0.1);
        assert!(rt.state.cfg.is_none() && rt.state.lists.is_empty());
        assert_eq!(rt.state.signin.as_ref().and_then(|f| f.error.as_deref()), Some("outra conta"));
        assert_eq!(rt.state.current, state::INBOX);
    }

    #[test]
    fn a_capture_draft_outlives_a_stale_token_for_the_same_account_only() {
        let reject_with_draft = |sending: bool| {
            let mut rt = demo();
            rt.state.open_capture();
            let c = rt.state.capture.as_mut().expect("a draft");
            c.texts.get_mut("summary").expect("summary").text = "Pix duplica estornos".into();
            c.sending = sending;
            c.sent = sending.then(|| ("PAG".to_owned(), 1));
            let cfg = rt.state.cfg.clone().expect("signed in");
            let me = rt.state.me.clone().expect("someone");
            rt.state.engine.emit(Ev::Rejected { cfg: Some(cfg.clone()), error: "token expirado".into() });
            rt.frame(0.1);
            assert!(rt.state.capture.is_none(), "not shown under the sign-in");
            (rt, cfg, me)
        };
        let (mut rt, cfg, me) = reject_with_draft(true);
        rt.state.engine.emit(Ev::SignedIn(Ok((cfg, me))));
        rt.frame(0.1);
        let c = rt.state.capture.as_ref().expect("back for the same account");
        assert_eq!(c.texts["summary"].text, "Pix duplica estornos");
        assert!(!c.sending && c.unsure.as_ref().is_some_and(|(p, _)| p == "PAG"), "a sending never answered may have created it");

        // No profile yet (an empty cache): the account the refused credentials were confirmed for.
        let mut rt = demo();
        let me = rt.state.me.take().expect("someone");
        rt.state.cfg = rt.state.cfg.take().map(|c| c.with_account(me.account_id.clone()));
        rt.state.open_capture();
        let cfg = rt.state.cfg.clone().expect("signed in");
        rt.state.engine.emit(Ev::Rejected { cfg: Some(cfg.clone()), error: "token expirado".into() });
        rt.frame(0.1);
        rt.state.engine.emit(Ev::SignedIn(Ok((cfg, me))));
        rt.frame(0.1);
        assert!(rt.state.capture.is_some(), "back for the account its credentials were confirmed for");

        let (mut rt, cfg, mut me) = reject_with_draft(false);
        me.account_id = "outra".into();
        rt.state.engine.emit(Ev::SignedIn(Ok((cfg, me))));
        rt.frame(0.1);
        assert!(rt.state.capture.is_none(), "another account never sees it");
    }

    #[test]
    fn each_card_keeps_its_own_draft() {
        let mut rt = demo();
        rt.state.composer = rune::TextEdit::new("rascunho do 1214");
        typed(&mut rt, "j");
        assert_eq!(rt.state.selected.as_deref(), Some("PAG-1209"));
        assert_eq!(rt.state.composer.text, "");
        typed(&mut rt, "k");
        assert_eq!(rt.state.composer.text, "rascunho do 1214");
    }

    #[test]
    fn j_and_k_walk_the_list_in_its_grouped_order() {
        let mut rt = demo();
        assert_eq!(rt.state.selected.as_deref(), Some("PAG-1214"));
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
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.selected.as_deref(), Some("PAG-1230"));
    }

    #[test]
    fn the_newest_version_wins_whatever_order_answers_arrive_in() {
        let mut rt = demo();
        let v1 = rt.state.details["PAG-1214"].clone();
        let at = |d: &jbb_core::Detail, ms: i64, status: &str| {
            let mut d = d.clone();
            d.card.updated_ms += ms;
            d.card.status.name = status.into();
            d
        };
        // A list brings v3; then a detail of v2 arrives late.
        let req = rt.state.lists["mine"].req;
        let mut cards = rt.state.lists["mine"].cards.clone();
        cards.iter_mut().filter(|c| c.key == "PAG-1214").for_each(|c| *c = at(&v1, 3_000, "v3").card);
        let jql = rt.state.view("mine").map(|v| v.jql.clone()).unwrap_or_default();
        rt.state.engine.emit(Ev::List { id: "mine".into(), jql, req, cards: Ok(cards), projects: None });
        rt.frame(0.1);
        // The open panel's header and every other list follow the list that brought v3 at once.
        assert_eq!(rt.state.card("PAG-1214").map(|c| c.status.name.as_str()), Some("v3"));
        assert!(card_in_lists(&rt, "PAG-1214").iter().all(|c| c.status.name == "v3"));
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(at(&v1, 2_000, "v2"))), cached: false, need: Need::Show, read: None });
        rt.frame(0.2);
        assert_eq!(rt.state.card("PAG-1214").map(|c| c.status.name.as_str()), Some("v3"));
        assert_eq!(rt.state.details["PAG-1214"].card.updated_ms, v1.card.updated_ms + 2_000, "the newer body is kept");
        assert!(card_in_lists(&rt, "PAG-1214").iter().all(|c| c.status.name == "v3"));
    }

    #[test]
    fn the_latest_scope_applies_even_from_a_stale_answer() {
        let mut rt = demo();
        let req = rt.state.lists["mine"].req;
        let jql = rt.state.view("mine").map(|v| v.jql.clone()).unwrap_or_default();
        let answer = |req, rev, p: &str| Ev::List { id: "mine".into(), jql: jql.clone(), req, cards: Ok(vec![]), projects: Some((rev, vec![p.to_owned()])) };
        // A refresh superseded by another still rescoped the cache: the window follows.
        rt.state.engine.emit(answer(req.wrapping_sub(1), 5, "NOVO"));
        rt.state.engine.emit(answer(req, 4, "VELHO"));
        rt.frame(0.1);
        assert_eq!(rt.state.projects, ["NOVO"]);
        assert!(rt.state.view("sprint").is_some_and(|v| v.jql.contains("NOVO")));
        // The old project's sprint is gone, even if the new one never answers.
        assert!(rt.state.lists["sprint"].cards.is_empty() && rt.state.lists["sprint"].loading);
    }

    #[test]
    fn a_failed_refetch_keeps_the_change_until_it_answers() {
        let mut rt = demo();
        rt.state.assign(None);
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.1);
        let change = rt.state.pending_change("PAG-1214").expect("pending");
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Err("rede".into()), cached: false, need: Need::Refetch(change), read: None });
        rt.frame(0.2);
        // A copy of the version before the change can't undo it.
        let mut stale = rt.state.details["PAG-1214"].clone();
        stale.card.assignee = rt.state.me.clone();
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(stale.clone())), cached: true, need: Need::Show, read: None });
        rt.frame(0.3);
        assert_eq!(rt.state.card("PAG-1214").and_then(|c| c.assignee.clone()), None);
        // Nor a newer one that may have left before the move.
        stale.card.updated_ms += 1_000;
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(stale.clone())), cached: false, need: Need::Show, read: None });
        rt.frame(0.4);
        assert_eq!(rt.state.card("PAG-1214").and_then(|c| c.assignee.clone()), None);
        // It holds nothing back, and the next refresh asks again: that answer is Jira's word.
        assert!(rt.state.pending_change("PAG-1214").is_some());
        rt.state.refresh();
        stale.card.updated_ms += 1_000;
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(stale)), cached: false, need: Need::Refetch(change), read: None });
        rt.frame(0.5);
        assert!(rt.state.card("PAG-1214").and_then(|c| c.assignee.clone()).is_some());
        assert_eq!(rt.state.pending_change("PAG-1214"), None);
    }

    #[test]
    fn a_failed_walk_leaves_an_earlier_change_alone() {
        let mut rt = demo();
        rt.state.assign(None);
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.1);
        let change = rt.state.pending_change("PAG-1214").expect("pending");
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Err("rede".into()), cached: false, need: Need::Refetch(change), read: None });
        rt.frame(0.2);
        rt.state.advance("PAG-1214", jbb_core::board::Board { id: 1, name: "Pagamentos".into(), columns: Vec::new(), ..Default::default() }, "Concluído".into());
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Err("sem caminho".into()) });
        rt.frame(0.3);
        assert_eq!(rt.state.card("PAG-1214").and_then(|c| c.assignee.clone()), None);
        assert_eq!(rt.state.pending_change("PAG-1214"), Some(change));
    }

    #[test]
    fn a_refused_change_falls_back_to_the_confirmed_one_under_it() {
        let mut rt = demo();
        rt.state.assign(None);
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.1);
        let change = rt.state.pending_change("PAG-1214").expect("pending");
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Err("rede".into()), cached: false, need: Need::Refetch(change), read: None });
        rt.frame(0.2);
        rt.state.take_it();
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Err("recusado".into()) });
        rt.frame(0.3);
        assert_eq!(rt.state.card("PAG-1214").and_then(|c| c.assignee.clone()), None);
        assert_eq!(rt.state.pending_change("PAG-1214"), Some(change));
    }

    #[test]
    fn the_refetch_of_a_change_under_another_settles_it() {
        let mut rt = demo();
        rt.state.assign(None);
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.1);
        let first = rt.state.pending_change("PAG-1214").expect("pending");
        rt.state.take_it(); // on top of the first, its refetch not back yet
        // The first one's refetch: Jira already has it, and a status someone else set since.
        let mut fresh = rt.state.details["PAG-1214"].clone();
        fresh.card.updated_ms += 1_000;
        fresh.card.assignee = None;
        fresh.card.status.name = "Homologação".into();
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(fresh)), cached: false, need: Need::Refetch(first), read: None });
        rt.frame(0.2);
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Err("recusado".into()) });
        rt.frame(0.3);
        let c = rt.state.card("PAG-1214").expect("card");
        assert_eq!((c.status.name.as_str(), c.assignee.is_none()), ("Homologação", true));
        assert_eq!(rt.state.pending_change("PAG-1214"), None);
    }

    #[test]
    fn only_the_field_changed_stays_on_top_of_a_newer_reading() {
        let mut rt = demo();
        rt.state.assign(None);
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.1);
        // A newer reading that left before the move: someone else's status, the old assignee.
        let mut other = rt.state.details["PAG-1214"].clone();
        other.card.updated_ms += 1_000;
        other.card.assignee = rt.state.me.clone();
        other.card.status.name = "Homologação".into();
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(other)), cached: false, need: Need::Show, read: None });
        rt.frame(0.2);
        let c = rt.state.card("PAG-1214").expect("card");
        assert_eq!((c.status.name.as_str(), c.assignee.is_none()), ("Homologação", true));
        assert!(card_in_lists(&rt, "PAG-1214").iter().all(|c| c.status.name == "Homologação" && c.assignee.is_none()));
    }

    #[test]
    fn a_reading_with_our_changes_in_settles_none_of_them() {
        let mut rt = demo();
        let to = jbb_core::model::Status { id: "t-Homologação".into(), name: "Homologação".into(), category: jbb_core::model::Category::InProgress };
        rt.state.transition(&jbb_core::model::Transition { id: "31".into(), name: "Homologar".into(), to });
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.1);
        rt.state.assign(None);
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.2);
        // A reading from before both (old status) happens to show nobody assigned.
        let mut old = rt.state.details["PAG-1214"].clone();
        old.card.updated_ms += 1_000;
        old.card.assignee = None;
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(old)), cached: false, need: Need::Show, read: None });
        rt.frame(0.3);
        let c = rt.state.card("PAG-1214").expect("card");
        assert_eq!((c.status.name.as_str(), c.assignee.is_none()), ("Homologação", true));
        assert!(rt.state.pending_change("PAG-1214").is_some(), "only a refetch settles them");
    }

    #[test]
    fn the_refetch_of_the_top_change_settles_those_under_it() {
        let mut rt = demo();
        let to = jbb_core::model::Status { id: "t-Homologação".into(), name: "Homologação".into(), category: jbb_core::model::Category::InProgress };
        rt.state.transition(&jbb_core::model::Transition { id: "31".into(), name: "Homologar".into(), to });
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.1);
        rt.state.assign(None);
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.2);
        let assign = rt.state.pending_change("PAG-1214").expect("pending");
        // A reading with the assignment in comes first: it may have left before it, settles nothing.
        let mut early = rt.state.details["PAG-1214"].clone();
        early.card.updated_ms += 1_000;
        early.card.assignee = None;
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(early.clone())), cached: false, need: Need::Show, read: None });
        rt.frame(0.3);
        // Then that refetch: read after both changes, it's Jira's word on the move too.
        early.card.updated_ms += 1_000;
        early.card.status.name = "Concluído".into();
        early.card.status.id = "t-Concluído".into();
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(early)), cached: false, need: Need::Refetch(assign), read: None });
        rt.frame(0.4);
        assert_eq!(rt.state.card("PAG-1214").map(|c| c.status.name.clone()).as_deref(), Some("Concluído"));
        assert_eq!(rt.state.pending_change("PAG-1214"), None);
    }

    #[test]
    fn a_filter_control_acts_only_on_the_list_it_was_shown_for() {
        let mut rt = demo();
        rt.state.filters_ready = true;
        let at = rt.state.filter_at();
        let c = filters::choices(rt.state.cards(), filters::Dim::Status, &Default::default()).remove(0);
        rt.state.toggle_filter(&at, filters::Dim::Status, &c);
        assert!(rt.state.filter().is_some());
        // Another list opened before the press was handled: nothing changes there.
        let n = rt.state.views.iter().position(|v| v.id != rt.state.current && v.id != "search").expect("view") + 1;
        typed(&mut rt, &n.to_string());
        rt.state.edit_filter(&at, filters::Edit::ClearAll);
        rt.state.toggle_filter(&at, filters::Dim::Status, &c);
        assert!(rt.state.filter().is_none());
    }

    #[test]
    fn failures_keep_their_order_around_the_filters_warning() {
        let mut rt = demo();
        let text = |rt: &Runtime<App>| rt.state.toast.as_ref().map(|t| t.text.clone());
        rt.state.toast("parou".into(), true);
        rt.state.warn_lost("filtros", false);
        rt.state.toast("outro".into(), true);
        rt.state.toast("notícia".into(), false);
        assert_eq!(text(&rt).as_deref(), Some("filtros"));
        rt.frame(0.1); // shows it: its time starts
        rt.frame(7.0);
        assert_eq!(text(&rt).as_deref(), Some("parou"));
        rt.frame(7.0);
        assert_eq!(text(&rt).as_deref(), Some("outro"));
    }

    #[test]
    fn a_card_changed_here_is_read_as_it_is_by_the_next_searches() {
        let mut rt = demo();
        for l in rt.state.lists.values_mut() {
            l.cards.iter_mut().filter(|c| c.key == "PAG-1214").for_each(|c| c.id = "10042".into());
        }
        if let Some(k) = rt.state.known_mut("PAG-1214") {
            k.id = "10042".into();
        }
        assert!(rt.state.reconcile().is_empty());
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.1);
        assert_eq!(rt.state.reconcile(), vec![10042]);
        // A card cached before ids were kept: its refetch brings the id, and the list asks again.
        let other = rt.state.lists[&rt.state.current].cards.iter().find(|c| c.key != "PAG-1214").cloned().expect("another card");
        rt.state.engine.emit(Ev::Changed { key: other.key.clone(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.2);
        assert_eq!(rt.state.reconcile(), vec![10042]);
        let mut d = rt.state.details["PAG-1214"].clone();
        d.card = other.clone();
        d.card.id = "10043".into();
        d.card.updated_ms += 1_000;
        let before = rt.state.lists[&rt.state.current].req;
        rt.state.engine.emit(Ev::Detail { key: other.key.clone(), detail: Ok(Box::new(d.clone())), cached: false, need: Need::Refetch(0), read: None });
        rt.frame(0.3);
        assert_eq!(rt.state.reconcile(), vec![10042, 10043]);
        assert!(rt.state.lists[&rt.state.current].req > before, "the open list asked again");
        // A walk reads the id of a card cached without one: in the first request already.
        let third = rt.state.lists[&rt.state.current].cards.iter().find(|c| c.key != "PAG-1214" && c.key != other.key).cloned().expect("a third card");
        rt.state.engine.emit(Ev::Walked { key: third.key.clone(), status: None, issue: "10044".into() });
        rt.state.engine.emit(Ev::Changed { key: third.key.clone(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.4);
        assert_eq!(rt.state.lists[&rt.state.current].reconciled, vec![10042, 10043, 10044]);
        // An id known in the same batch as another change: the list asked once, with it.
        rt.state.engine.emit(Ev::Changed { key: other.key.clone(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.5);
        let before = rt.state.lists[&rt.state.current].req;
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.6);
        assert_eq!(rt.state.lists[&rt.state.current].req, before + 1);
    }

    #[test]
    fn an_embedded_child_gives_its_id_to_the_searches() {
        let mut rt = demo();
        let mut d = rt.state.details["PAG-1214"].clone();
        let child = d.children[0].key.clone();
        rt.state.engine.emit(Ev::Changed { key: child.clone(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.1);
        assert!(rt.state.reconcile().is_empty());
        // Its parent's reading: the search for children failed, only the embedded copy has it.
        d.children[0].updated_ms = 0;
        d.children[0].id = "10077".into();
        d.full_children = 0;
        d.children_partial = true;
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(d)), cached: false, need: Need::Show, read: None });
        rt.frame(0.2);
        assert_eq!(rt.state.reconcile(), vec![10077]);
        // One the search left out (moved meanwhile) still gives the id its parent embedded.
        let gone = rt.state.details["PAG-1214"].children[1].key.clone();
        rt.state.engine.emit(Ev::Changed { key: gone.clone(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.3);
        let mut whole = rt.state.details["PAG-1214"].clone();
        whole.children.retain(|c| c.key != gone);
        whole.children_partial = false;
        whole.embedded_ids = vec![(gone, "10078".into())];
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(whole)), cached: false, need: Need::Show, read: None });
        rt.frame(0.4);
        assert_eq!(rt.state.reconcile(), vec![10077, 10078]);
    }

    #[test]
    fn an_older_reading_still_gives_the_card_its_id() {
        let mut rt = demo();
        let mut older = rt.state.card("PAG-1214").cloned().expect("card");
        older.updated_ms -= 1_000;
        older.id = "10042".into();
        let jql = rt.state.view("mine").map(|v| v.jql.clone()).unwrap_or_default();
        let req = rt.state.lists["mine"].req;
        let mut cards = rt.state.lists["mine"].cards.clone();
        cards.iter_mut().filter(|c| c.key == "PAG-1214").for_each(|c| *c = older.clone());
        rt.state.engine.emit(Ev::List { id: "mine".into(), jql, req, cards: Ok(cards), projects: None });
        rt.frame(0.1);
        let shown = rt.state.card("PAG-1214").expect("card");
        assert_eq!((shown.id.as_str(), shown.updated_ms), ("10042", older.updated_ms + 1_000));
    }

    #[test]
    fn a_search_refreshes_its_own_query_and_says_when_it_fails() {
        let mut rt = demo();
        press(&mut rt, Key::Command('k'), Mods { cmd: true, ctrl: true, ..Mods::default() });
        typed(&mut rt, ":status = Revisão");
        press(&mut rt, Key::Enter, Mods::default());
        assert_eq!(rt.state.current, "search");
        rt.frame(0.2);
        let cards = rt.state.lists["mine"].cards.clone();
        rt.state.engine.emit(Ev::Jql { seq: rt.state.jql_seq(), cards: Ok(cards.clone()) });
        rt.frame(0.3);
        press(&mut rt, Key::Down, Mods::default());
        rt.frame(0.4);
        let chosen = rt.state.selected.clone();
        assert!(chosen.is_some());
        // A refresh (as after advancing a card) asks the same query again, as a new search.
        let before = rt.state.jql_seq();
        rt.state.refresh();
        assert_eq!(rt.state.jql_seq(), before + 1);
        assert!(rt.state.lists["search"].loading);
        rt.state.engine.emit(Ev::Jql { seq: rt.state.jql_seq(), cards: Ok(cards) });
        rt.frame(0.5);
        assert_eq!(rt.state.selected, chosen, "the card stays selected");
        // A failure while the filter menu hides the list: said, in turn with the warnings.
        rt.state.refresh();
        rt.state.engine.emit(Ev::Jql { seq: rt.state.jql_seq(), cards: Err("rede".into()) });
        rt.frame(0.6);
        assert!(rt.state.toast.as_ref().is_some_and(|t| t.text.contains("Não deu para buscar") && t.error));
        // A card changed while another list is open: back to the search, it asks again.
        let pos = |rt: &Runtime<App>, id: &str| rt.state.views.iter().position(|v| v.id == id).expect("view") + 1;
        let mine = pos(&rt, "mine");
        typed(&mut rt, &mine.to_string());
        assert_eq!(rt.state.current, "mine");
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.7);
        let before = rt.state.jql_seq();
        // The search is the last list: one back from the first.
        typed(&mut rt, "1[");
        assert_eq!(rt.state.current, "search");
        assert_eq!(rt.state.jql_seq(), before + 1);
        // A new query asks once, even with the search marked stale.
        typed(&mut rt, &mine.to_string());
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.8);
        let before = rt.state.jql_seq();
        press(&mut rt, Key::Command('k'), Mods { cmd: true, ctrl: true, ..Mods::default() });
        typed(&mut rt, ":status = Feito");
        press(&mut rt, Key::Enter, Mods::default());
        assert_eq!(rt.state.jql_seq(), before + 1);
    }

    #[test]
    fn a_walk_lets_go_of_an_earlier_status_change_and_keeps_the_rest() {
        let mut rt = demo();
        let mut read = rt.state.card("PAG-1214").expect("card").status.clone();
        read.name = "Lido no Jira".into();
        let was = read.name.clone();
        let to = jbb_core::model::Status { id: "t-Homologação".into(), name: "Homologação".into(), category: jbb_core::model::Category::InProgress };
        rt.state.transition(&jbb_core::model::Transition { id: "31".into(), name: "Homologar".into(), to });
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.1);
        rt.state.assign(None);
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.2);
        let assign = rt.state.pending_change("PAG-1214").expect("pending");
        rt.state.advance("PAG-1214", jbb_core::board::Board { id: 1, name: "Pagamentos".into(), columns: Vec::new(), ..Default::default() }, "Concluído".into());
        rt.state.engine.emit(Ev::Walked { key: "PAG-1214".into(), status: Some(read), issue: String::new() });
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Err("parou".into()) });
        rt.frame(0.3);
        let c = rt.state.card("PAG-1214").expect("card");
        assert_eq!((c.status.name.clone(), c.assignee.is_none()), (was, true));
        // Both on top, as one chain, until the walk's refetch.
        assert!(rt.state.pending_change("PAG-1214").is_some_and(|id| id > assign));
    }

    #[test]
    fn a_walk_that_read_nothing_leaves_our_changes_alone() {
        let mut rt = demo();
        let to = jbb_core::model::Status { id: "t-Homologação".into(), name: "Homologação".into(), category: jbb_core::model::Category::InProgress };
        rt.state.transition(&jbb_core::model::Transition { id: "31".into(), name: "Homologar".into(), to });
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.1);
        let change = rt.state.pending_change("PAG-1214").expect("pending");
        rt.state.advance("PAG-1214", jbb_core::board::Board { id: 1, name: "Pagamentos".into(), columns: Vec::new(), ..Default::default() }, "Concluído".into());
        rt.state.engine.emit(Ev::Walked { key: "PAG-1214".into(), status: None, issue: String::new() });
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Err("board".into()) });
        rt.frame(0.2);
        assert_eq!(rt.state.card("PAG-1214").map(|c| c.status.name.clone()).as_deref(), Some("Homologação"));
        assert_eq!(rt.state.pending_change("PAG-1214"), Some(change));
    }

    #[test]
    fn two_lost_writes_warnings_each_get_their_time() {
        let mut rt = demo();
        rt.state.warn_lost("filtros de A", false);
        rt.state.warn_lost("filtros de B", false);
        assert_eq!(rt.state.toast.as_ref().map(|t| (t.text.as_str(), t.keep)), Some(("filtros de A", true)));
        rt.frame(0.1); // shows it: its time starts
        rt.frame(7.0);
        assert_eq!(rt.state.toast.as_ref().map(|t| (t.text.as_str(), t.keep)), Some(("filtros de B", true)));
    }

    #[test]
    fn a_walk_shows_the_status_it_read_even_with_nothing_of_ours_pending() {
        let mut rt = demo();
        let mut read = rt.state.card("PAG-1214").expect("card").status.clone();
        read.id = "t-Concluído".into();
        read.name = "Concluído".into();
        rt.state.advance("PAG-1214", jbb_core::board::Board { id: 1, name: "Pagamentos".into(), columns: Vec::new(), ..Default::default() }, "Concluído".into());
        rt.state.engine.emit(Ev::Walked { key: "PAG-1214".into(), status: Some(read), issue: String::new() });
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: "ok".into(), result: Ok(()) });
        rt.frame(0.1);
        assert_eq!(rt.state.card("PAG-1214").map(|c| c.status.name.clone()).as_deref(), Some("Concluído"));
        assert!(card_in_lists(&rt, "PAG-1214").iter().all(|c| c.status.name == "Concluído"));
    }

    #[test]
    fn a_late_list_of_openings_keeps_the_ones_opened_since_on_top() {
        let mut rt = demo();
        let cards: Vec<_> = rt.state.lists["mine"].cards.iter().take(2).cloned().collect();
        // Opened in this session (again: the cache has it further down).
        rt.state.opened_here(vec![cards[1].clone()]);
        let first = cards[1].key.clone();
        // The cache's list: an opening of the earlier session, then the older ones.
        let mut extra = cards[0].clone();
        extra.key = "PAG-9999".into();
        let late = vec![extra.clone(), cards[0].clone(), cards[1].clone()];
        rt.state.engine.emit(Ev::Seen(late));
        rt.frame(0.1);
        let keys: Vec<&str> = rt.state.seen.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, vec![first.as_str(), "PAG-9999", cards[0].key.as_str()]);
        // A later reading (the boot found a card the cache lacked): the part from disk is
        // replaced, in its order; the opening of this session stays on top.
        rt.state.engine.emit(Ev::Seen(vec![cards[0].clone(), extra]));
        rt.frame(0.2);
        let keys: Vec<&str> = rt.state.seen.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, vec![first.as_str(), cards[0].key.as_str(), "PAG-9999"]);
    }

    #[test]
    fn a_card_opened_by_its_old_key_follows_it_to_the_new_one() {
        let mut rt = demo();
        let mut moved = rt.state.details["PAG-1214"].clone();
        moved.card.key = "OPS-77".into();
        moved.card.id = "777".into();
        rt.state.opening_unknown("PAG-77");
        rt.state.engine.emit(Ev::Detail { key: "PAG-77".into(), detail: Ok(Box::new(moved)), cached: false, need: Need::Show, read: None });
        rt.frame(0.1);
        assert_eq!(rt.state.selected.as_deref(), Some("OPS-77"));
        assert_eq!(rt.state.seen.first().map(|c| c.key.as_str()), Some("OPS-77"));
        // The same issue read again under its new key, and under its old one: one entry.
        let mut old = rt.state.seen[0].clone();
        old.key = "PAG-77".into();
        rt.state.engine.emit(Ev::Seen(vec![rt.state.seen[0].clone(), old]));
        rt.frame(0.2);
        assert_eq!(rt.state.seen.iter().filter(|c| c.id == "777").count(), 1);
    }

    #[test]
    fn another_issue_taking_a_key_opened_here_replaces_nothing_there() {
        let mut rt = demo();
        let mut a = rt.state.details["PAG-1214"].card.clone();
        a.id = "101".into();
        rt.state.opened_here(vec![a.clone()]);
        // Another issue got the key since, read later.
        let mut b = rt.state.details["PAG-1214"].clone();
        b.card.id = "202".into();
        b.card.summary = "Outro issue".into();
        b.card.updated_ms += 60_000;
        rt.state.engine.emit(Ev::Detail { key: a.key.clone(), detail: Ok(Box::new(b)), cached: false, need: Need::Show, read: None });
        rt.frame(0.1);
        // The disk's list, with the opened issue's copy under the key.
        rt.state.engine.emit(Ev::Seen(vec![a]));
        rt.frame(0.2);
        assert_eq!(rt.state.seen.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["101"]);
        assert!(rt.state.lists.get("seen").is_none_or(|l| l.cards.iter().all(|c| c.id != "202")));
    }

    #[test]
    fn a_click_on_a_row_whose_key_passed_on_opens_the_row_s_issue() {
        let mut rt = demo();
        let mut a = rt.state.details["PAG-1214"].card.clone();
        a.id = "101".into();
        rt.state.opened_here(vec![a.clone()]);
        rt.state.lists.entry("seen".into()).or_default().cards = vec![a.clone()];
        rt.state.current = "seen".into();
        // Another issue got the key since, read later.
        let mut b = rt.state.details["PAG-1214"].clone();
        b.card.id = "202".into();
        b.card.updated_ms += 60_000;
        rt.state.engine.emit(Ev::Detail { key: a.key.clone(), detail: Ok(Box::new(b)), cached: false, need: Need::Show, read: None });
        rt.frame(0.1);
        rt.state.selected = None;
        rt.state.select(&a.key, false, &mut Tx::default());
        assert_ne!(rt.state.selected.as_deref(), Some(a.key.as_str()), "the other issue under the key is never selected");
        assert_eq!(rt.state.seen.first().map(|c| c.id.as_str()), Some("101"));
        // Jira answers for it (asked by its id) under its new key: the selection follows it.
        let mut moved = rt.state.details["PAG-1214"].clone();
        moved.card = a.clone();
        moved.card.key = "OPS-9".into();
        moved.card.updated_ms += 120_000;
        rt.state.engine.emit(Ev::Detail { key: a.key.clone(), detail: Ok(Box::new(moved)), cached: false, need: Need::Show, read: None });
        rt.frame(0.2);
        assert_eq!(rt.state.selected.as_deref(), Some("OPS-9"));
        assert_eq!(rt.state.seen.iter().map(|c| (c.id.as_str(), c.key.as_str())).collect::<Vec<_>>(), [("101", "OPS-9")]);
    }

    #[test]
    fn a_late_reading_from_before_a_move_never_brings_the_old_key_back() {
        let mut rt = demo();
        let mut a = rt.state.details["PAG-1214"].card.clone();
        a.id = "301".into();
        rt.state.opened_here(vec![a.clone()]);
        let mut moved = rt.state.details["PAG-1214"].clone();
        moved.card = a.clone();
        moved.card.key = "OPS-5".into();
        moved.card.updated_ms += 60_000;
        rt.state.engine.emit(Ev::Detail { key: "OPS-5".into(), detail: Ok(Box::new(moved.clone())), cached: false, need: Need::Show, read: None });
        rt.frame(0.1);
        let shown = |rt: &Runtime<App>| rt.state.seen.iter().map(|c| (c.id.clone(), c.key.clone())).collect::<Vec<_>>();
        assert_eq!(shown(&rt), [("301".to_owned(), "OPS-5".to_owned())]);
        // The disk's list, read before the move, arrives late; then the same version again.
        rt.state.engine.emit(Ev::Seen(vec![a]));
        rt.frame(0.2);
        assert_eq!(shown(&rt), [("301".to_owned(), "OPS-5".to_owned())]);
        rt.state.engine.emit(Ev::Seen(vec![moved.card]));
        rt.frame(0.3);
        assert_eq!(shown(&rt), [("301".to_owned(), "OPS-5".to_owned())]);
    }

    #[test]
    fn an_unsent_comment_follows_its_card_to_a_new_key() {
        let mut rt = demo();
        let mut a = rt.state.details["PAG-1214"].card.clone();
        a.id = "301".into();
        rt.state.opened_here(vec![a.clone()]);
        rt.state.drafts.insert(a.key.clone(), "rascunho".into());
        let mut moved = rt.state.details["PAG-1214"].clone();
        moved.card = a;
        moved.card.key = "OPS-5".into();
        moved.card.updated_ms += 60_000;
        rt.state.engine.emit(Ev::Detail { key: "OPS-5".into(), detail: Ok(Box::new(moved)), cached: false, need: Need::Show, read: None });
        rt.frame(0.1);
        rt.state.select("OPS-5", false, &mut Tx::default());
        assert_eq!(rt.state.composer.text, "rascunho");
    }

    #[test]
    fn a_card_opened_by_its_new_key_before_the_window_knew_it_moved_takes_its_draft_and_place() {
        let mut rt = demo();
        let mut read = rt.state.details["PAG-1214"].clone();
        read.card.id = "301".into();
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(read.clone())), cached: false, need: Need::Show, read: None });
        rt.frame(0.05);
        let other = rt.state.details["PAG-1214"].card.clone();
        let mut b = other.clone();
        b.key = "PAG-1209".into();
        b.id = "209".into();
        // Opened in order: the card (with a comment left unsent), another, then the card again by
        // its new key, typed before the window knew it moved.
        rt.state.opened_here(vec![b, other]);
        rt.state.drafts.insert("PAG-1214".into(), "rascunho".into());
        rt.state.selected = None;
        rt.state.select("OPS-5", false, &mut Tx::default());
        rt.state.composer = rune::TextEdit::new("novo");
        let mut moved = read;
        moved.card.key = "OPS-5".into();
        moved.card.updated_ms += 60_000;
        rt.state.engine.emit(Ev::Detail { key: "OPS-5".into(), detail: Ok(Box::new(moved)), cached: false, need: Need::Show, read: None });
        rt.frame(0.1);
        assert_eq!(rt.state.composer.text, "rascunho\n\nnovo");
        assert_eq!(rt.state.seen.iter().map(|c| c.key.as_str()).collect::<Vec<_>>(), ["OPS-5", "PAG-1209"]);
    }

    #[test]
    fn an_unsent_comment_is_kept_by_issue_whatever_its_key_or_the_history() {
        let mut rt = demo();
        let mut read = rt.state.details["PAG-1214"].clone();
        read.card.id = "301".into();
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(read.clone())), cached: false, need: Need::Show, read: None });
        rt.frame(0.05);
        rt.state.selected = None;
        rt.state.select("PAG-1214", false, &mut Tx::default());
        rt.state.composer = rune::TextEdit::new("rascunho");
        rt.state.select("PAG-1209", false, &mut Tx::default());
        // Out of "Abertos aqui" by now, then moved.
        rt.state.opened_here(Vec::new());
        let mut moved = read;
        moved.card.key = "OPS-5".into();
        moved.card.updated_ms += 60_000;
        rt.state.engine.emit(Ev::Detail { key: "OPS-5".into(), detail: Ok(Box::new(moved)), cached: false, need: Need::Prefetch, read: None });
        rt.frame(0.1);
        rt.state.select("OPS-5", false, &mut Tx::default());
        assert_eq!(rt.state.composer.text, "rascunho");
    }

    #[test]
    fn a_comment_kept_by_id_reaches_a_card_opened_by_a_key_the_window_did_not_know() {
        let mut rt = demo();
        let mut read = rt.state.details["PAG-1214"].clone();
        read.card.id = "301".into();
        rt.state.drafts.insert("#301".into(), "rascunho".into());
        rt.state.selected = None;
        rt.state.select("OPS-5", false, &mut Tx::default());
        rt.state.composer = rune::TextEdit::new("novo");
        read.card.key = "OPS-5".into();
        read.card.updated_ms += 60_000;
        rt.state.engine.emit(Ev::Detail { key: "OPS-5".into(), detail: Ok(Box::new(read)), cached: false, need: Need::Show, read: None });
        rt.frame(0.1);
        assert_eq!(rt.state.composer.text, "rascunho\n\nnovo");
    }

    #[test]
    fn a_comment_kept_by_id_reaches_a_card_opened_by_an_alias_the_window_did_not_know() {
        let mut rt = demo();
        let mut read = rt.state.details["PAG-1214"].clone();
        read.card.id = "301".into();
        read.card.key = "OPS-5".into();
        rt.state.drafts.insert("#301".into(), "rascunho".into());
        rt.state.selected = None;
        rt.state.select("OLD-9", false, &mut Tx::default());
        rt.state.composer = rune::TextEdit::new("novo");
        rt.state.engine.emit(Ev::Detail { key: "OLD-9".into(), detail: Ok(Box::new(read)), cached: false, need: Need::Show, read: None });
        rt.frame(0.1);
        assert_eq!(rt.state.selected.as_deref(), Some("OPS-5"));
        assert_eq!(rt.state.composer.text, "rascunho\n\nnovo");
        rt.state.select("PAG-1209", false, &mut Tx::default());
        assert_eq!(rt.state.drafts.get("#301").map(String::as_str), Some("rascunho\n\nnovo"));
    }

    #[test]
    fn a_comment_kept_by_id_joins_when_a_list_first_tells_the_selected_card_s_id() {
        let mut rt = demo();
        let mut card = rt.state.details["PAG-1214"].card.clone();
        card.id = "301".into();
        card.key = "OPS-5".into();
        rt.state.drafts.insert("#301".into(), "rascunho".into());
        rt.state.selected = None;
        // Left with nothing typed before any reading told which issue it is: the kept one stays.
        rt.state.select("OPS-5", false, &mut Tx::default());
        rt.state.select("PAG-1209", false, &mut Tx::default());
        assert_eq!(rt.state.drafts.get("#301").map(String::as_str), Some("rascunho"));
        rt.state.select("OPS-5", false, &mut Tx::default());
        rt.state.composer = rune::TextEdit::new("novo");
        rt.state.engine.emit(Ev::Seen(vec![card]));
        rt.frame(0.1);
        assert_eq!(rt.state.composer.text, "rascunho\n\nnovo");
        rt.state.select("PAG-1209", false, &mut Tx::default());
        assert_eq!(rt.state.drafts.get("#301").map(String::as_str), Some("rascunho\n\nnovo"));
    }

    #[test]
    fn a_card_opened_from_the_panel_goes_by_the_id_the_panel_knows() {
        let mut rt = demo();
        rt.state.drafts.insert("#909".into(), "rascunho".into());
        rt.state.open_issue("OPS-9", "909", &mut Tx::default());
        assert_eq!(rt.state.selected.as_deref(), Some("OPS-9"));
        assert_eq!(rt.state.composer.text, "rascunho");
    }

    #[test]
    fn a_card_opened_before_the_window_had_it_is_kept_as_opened_once_a_list_tells_it() {
        let mut rt = demo();
        let mut card = rt.state.details["PAG-1214"].card.clone();
        card.id = "301".into();
        card.key = "OPS-5".into();
        rt.state.opening_unknown("OPS-5");
        let req = rt.state.lists["mine"].req;
        let mut cards = rt.state.lists["mine"].cards.clone();
        cards.push(card);
        let jql = rt.state.view("mine").map(|v| v.jql.clone()).unwrap_or_default();
        rt.state.engine.emit(Ev::List { id: "mine".into(), jql, req, cards: Ok(cards), projects: None });
        rt.frame(0.1);
        // Its detail never comes (a timeout) and another card is opened: the first one stays.
        rt.state.select("PAG-1209", false, &mut Tx::default());
        let ids: Vec<&str> = rt.state.seen.iter().map(|c| c.key.as_str()).take(2).collect();
        assert_eq!(ids, ["PAG-1209", "OPS-5"]);
    }

    #[test]
    fn a_comment_sent_under_an_old_key_is_one_send_for_the_issue_and_clears_only_itself() {
        let mut rt = demo();
        let mut read = rt.state.details["PAG-1214"].clone();
        read.card.id = "301".into();
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(read.clone())), cached: false, need: Need::Show, read: None });
        rt.frame(0.05);
        rt.state.selected = None;
        rt.state.select("PAG-1214", false, &mut Tx::default());
        rt.state.composer = rune::TextEdit::new("olá");
        rt.state.send_comment(&mut Tx::default());
        // Jira answers the old key under the new one: the selection follows, the send stays.
        read.card.key = "OPS-5".into();
        read.card.updated_ms += 60_000;
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(read)), cached: false, need: Need::Show, read: None });
        rt.frame(0.1);
        assert_eq!(rt.state.selected.as_deref(), Some("OPS-5"));
        assert!(rt.state.is_sending("OPS-5"));
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Comment, what: String::new(), result: Ok(()) });
        rt.frame(0.2);
        assert!(!rt.state.is_sending("OPS-5"));
        assert_eq!(rt.state.composer.text, "");
    }

    #[test]
    fn an_unsent_comment_survives_reopening_its_card_by_the_old_key() {
        let mut rt = demo();
        // Jira's reading, with its id, everywhere.
        let mut read = rt.state.details["PAG-1214"].clone();
        read.card.id = "301".into();
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(read)), cached: false, need: Need::Show, read: None });
        rt.frame(0.05);
        let a = rt.state.details["PAG-1214"].card.clone();
        assert_eq!(a.id, "301");
        rt.state.opened_here(vec![a.clone()]);
        rt.state.selected = None;
        rt.state.drafts.insert(a.key.clone(), "rascunho".into());
        let mut moved = rt.state.details["PAG-1214"].clone();
        moved.card.key = "OPS-5".into();
        moved.card.updated_ms += 60_000;
        rt.state.engine.emit(Ev::Detail { key: "OPS-5".into(), detail: Ok(Box::new(moved.clone())), cached: false, need: Need::Show, read: None });
        rt.frame(0.1);
        // Opened again by the old key (an alias in Jira): Jira answers under the new one.
        rt.state.select("PAG-1214", false, &mut Tx::default());
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(moved)), cached: false, need: Need::Show, read: None });
        rt.frame(0.2);
        assert_eq!(rt.state.selected.as_deref(), Some("OPS-5"));
        assert_eq!(rt.state.composer.text, "rascunho");
        rt.state.select("PAG-1209", false, &mut Tx::default());
        assert_eq!(rt.state.drafts.get("#301").map(String::as_str), Some("rascunho"));
    }

    #[test]
    fn a_warning_left_waiting_shows_with_nothing_on_screen() {
        let mut rt = demo();
        rt.state.warn_lost("filtros de A", false);
        rt.state.warn_lost("filtros de B", false);
        rt.state.toast = None; // as a switch of account with the first one's time just up
        rt.frame(0.1);
        assert_eq!(rt.state.toast.as_ref().map(|t| t.text.as_str()), Some("filtros de B"));
    }

    #[test]
    fn a_reading_never_renames_our_status_before_its_refetch() {
        let mut rt = demo();
        let to = jbb_core::model::Status { id: "t-Homologação".into(), name: "Homologação".into(), category: jbb_core::model::Category::InProgress };
        rt.state.transition(&jbb_core::model::Transition { id: "31".into(), name: "Homologar".into(), to });
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.1);
        let mut old = rt.state.details["PAG-1214"].clone();
        old.card.status.id = "t-Homologação".into();
        old.card.status.name = "Nome antigo".into();
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(old)), cached: true, need: Need::Show, read: None });
        rt.frame(0.2);
        assert_eq!(rt.state.card("PAG-1214").map(|c| c.status.name.clone()).as_deref(), Some("Homologação"));
    }

    #[test]
    fn a_card_opened_before_it_arrived_goes_under_the_ones_opened_since() {
        let mut rt = demo();
        let open = |rt: &mut Runtime<App>, key: &str| {
            press(rt, Key::Command('k'), Mods { cmd: true, ctrl: true, ..Mods::default() });
            typed(rt, key);
            press(rt, Key::Enter, Mods::default());
        };
        open(&mut rt, "pag-9999");
        open(&mut rt, "pag-1214");
        let mut d = rt.state.details["PAG-1214"].clone();
        d.card.key = "PAG-9999".into();
        rt.state.engine.emit(Ev::Detail { key: "PAG-9999".into(), detail: Ok(Box::new(d)), cached: false, need: Need::Show, read: None });
        rt.frame(0.1);
        let keys: Vec<&str> = rt.state.seen.iter().take(2).map(|c| c.key.as_str()).collect();
        assert_eq!(keys, vec!["PAG-1214", "PAG-9999"]);
    }

    #[test]
    fn a_warning_gets_its_time_from_when_it_shows() {
        let mut rt = demo();
        rt.state.warn_lost("perdeu", true);
        // The frame that shows it comes long after (a busy main thread).
        rt.frame(30.0);
        assert!(rt.state.toast.as_ref().is_some_and(|t| t.said && t.text == "perdeu"));
        rt.frame(5.0);
        assert!(rt.state.toast.is_some());
    }

    #[test]
    fn a_card_known_opened_shows_in_the_open_list_of_openings() {
        let mut rt = demo();
        rt.state.seen = Vec::new();
        let n = rt.state.views.iter().position(|v| v.id == "seen").expect("view") + 1;
        typed(&mut rt, &n.to_string());
        assert_eq!(rt.state.current, "seen");
        press(&mut rt, Key::Command('k'), Mods { cmd: true, ctrl: true, ..Mods::default() });
        typed(&mut rt, "pag-1214");
        press(&mut rt, Key::Enter, Mods::default());
        assert!(rt.state.lists["seen"].cards.iter().any(|c| c.key == "PAG-1214"));
    }

    #[test]
    fn j_walks_the_list_of_openings_without_reordering_it() {
        let mut rt = demo();
        rt.state.opened_here(rt.state.lists["mine"].cards.iter().take(3).cloned().collect());
        let n = rt.state.views.iter().position(|v| v.id == "seen").expect("view") + 1;
        typed(&mut rt, &n.to_string());
        let keys: Vec<String> = rt.state.seen.iter().map(|c| c.key.clone()).collect();
        let mut walked = Vec::new();
        assert_eq!(rt.state.selected.as_deref(), Some(keys[0].as_str()));
        for _ in 0..2 {
            typed(&mut rt, "j");
            walked.push(rt.state.selected.clone().unwrap_or_default());
        }
        assert_eq!(walked, keys[1..]);
    }

    #[test]
    fn a_warning_not_shown_yet_calls_off_a_close_waiting_for_the_disk() {
        let mut rt = demo();
        rt.state.warn_lost("perdeu", true);
        rt.state.closing = true;
        assert_eq!(may_close(&mut rt.state), Some(false));
        assert!(!rt.state.closing);
    }

    #[test]
    fn the_list_of_openings_on_screen_keeps_its_order_when_the_cache_answers() {
        let mut rt = demo();
        rt.state.opened_here(rt.state.lists["mine"].cards.iter().take(3).cloned().collect());
        let n = rt.state.views.iter().position(|v| v.id == "seen").expect("view") + 1;
        typed(&mut rt, &n.to_string());
        typed(&mut rt, "j");
        let shown: Vec<String> = rt.state.lists["seen"].cards.iter().map(|c| c.key.clone()).collect();
        rt.state.engine.emit(Ev::Seen(Vec::new()));
        rt.frame(0.1);
        let after: Vec<String> = rt.state.lists["seen"].cards.iter().map(|c| c.key.clone()).collect();
        assert_eq!(after, shown);
        // What left `seen` (past 30) leaves the list on screen too.
        rt.state.seen.pop();
        rt.state.engine.emit(Ev::Seen(Vec::new()));
        rt.frame(0.2);
        assert_eq!(rt.state.lists["seen"].cards.len(), 2);
    }

    #[test]
    fn a_list_answer_already_superseded_still_brings_newer_cards() {
        let mut rt = demo();
        let req = rt.state.lists["mine"].req;
        let mut cards = rt.state.lists["mine"].cards.clone();
        for c in cards.iter_mut().filter(|c| c.key == "PAG-1214") {
            c.updated_ms += 1_000;
            c.status.name = "Renomeado".into();
        }
        let jql = rt.state.view("mine").map(|v| v.jql.clone()).unwrap_or_default();
        rt.state.engine.emit(Ev::List { id: "mine".into(), jql, req: req.wrapping_sub(1), cards: Ok(cards), projects: None });
        rt.frame(0.1);
        assert_eq!(rt.state.card("PAG-1214").map(|c| c.status.name.as_str()), Some("Renomeado"));
        assert!(card_in_lists(&rt, "PAG-1214").iter().all(|c| c.status.name == "Renomeado"));
    }

    #[test]
    fn the_palette_shows_a_newer_card_the_cache_found() {
        let mut rt = demo();
        press(&mut rt, Key::Command('k'), Mods { cmd: true, ctrl: true, ..Mods::default() });
        typed(&mut rt, "pi");
        let seq = rt.state.palette.as_ref().map_or(0, |p| p.seq);
        let mut newer = rt.state.card("PAG-1214").expect("card").clone();
        newer.updated_ms += 1_000;
        newer.summary = "Pix com título novo".into();
        rt.state.engine.emit(Ev::Local { seq, cards: vec![newer] });
        rt.frame(0.1);
        let shown = rt.state.palette_items().into_iter().find_map(|i| match i {
            state::PaletteItem::Card(c) if c.key == "PAG-1214" => Some(c.summary),
            _ => None,
        });
        assert_eq!(shown.as_deref(), Some("Pix com título novo"));
        assert_eq!(rt.state.card("PAG-1214").map(|c| c.summary.as_str()), Some("Pix com título novo"));
    }

    #[test]
    fn the_cache_never_wins_a_tie_but_a_newer_child_from_it_counts() {
        let mut rt = demo();
        // A list from Jira read the status renamed; the cache's detail of the same version, not yet.
        let mut read = rt.state.details["PAG-1214"].clone();
        let mut renamed = read.card.clone();
        renamed.status.name = "Nome novo".into();
        let jql = rt.state.view("mine").map(|v| v.jql.clone()).unwrap_or_default();
        let req = rt.state.lists["mine"].req;
        let mut cards = rt.state.lists["mine"].cards.clone();
        cards.iter_mut().filter(|c| c.key == "PAG-1214").for_each(|c| *c = renamed.clone());
        rt.state.engine.emit(Ev::List { id: "mine".into(), jql, req, cards: Ok(cards), projects: None });
        rt.frame(0.1);
        // Meanwhile another window finished a child: the cache has it newer.
        let child = read.children[1].key.clone();
        read.children[1].updated_ms += 1_000;
        read.children[1].status.name = "Concluído".into();
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(read)), cached: true, need: Need::Show, read: None });
        rt.frame(0.2);
        assert_eq!(rt.state.card("PAG-1214").map(|c| c.status.name.as_str()), Some("Nome novo"));
        assert_eq!(rt.state.card(&child).map(|c| c.status.name.as_str()), Some("Concluído"));
    }

    #[test]
    fn the_cache_gives_ids_to_the_known_version_and_its_whole_children_count() {
        let mut rt = demo();
        let mut d = rt.state.details["PAG-1214"].clone();
        // The window knows the card as cached before ids were kept.
        if let Some(k) = rt.state.known_mut("PAG-1214") {
            k.status.id.clear();
        }
        assert!(rt.state.card("PAG-1214").is_some_and(|c| c.status.id.is_empty()));
        // The cache has it with ids now (another window), and a child outside the search's part.
        d.full_children = 0;
        let child = d.children[2].key.clone();
        d.children[2].updated_ms += 1_000;
        d.children[2].status.name = "Concluído".into();
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(d.clone())), cached: true, need: Need::Show, read: None });
        rt.frame(0.2);
        assert_eq!(rt.state.card("PAG-1214").map(|c| c.status.id.clone()), Some(d.card.status.id.clone()));
        assert_eq!(rt.state.card(&child).map(|c| c.status.name.as_str()), Some("Concluído"));
    }

    #[test]
    fn a_child_read_from_jira_counts_even_off_the_list_the_cache_kept() {
        let mut rt = demo();
        let mut d = rt.state.details["PAG-1214"].clone();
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
        let read = Box::new(crate::engine::Read { jira: vec![moved.clone(), stale], cache: vec![done.clone()], card: Some(parent.clone()) });
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(d)), cached: false, need: Need::Show, read: Some(read) });
        rt.frame(0.1);
        assert_eq!(rt.state.card(&moved.key).map(|c| c.status.name.as_str()), Some("Concluído"));
        assert_eq!(rt.state.card(&done.key).map(|c| c.status.name.as_str()), Some("Concluído"));
        assert_eq!(rt.state.card("PAG-1214").map(|c| c.status.name.as_str()), Some("Concluído"));
        let have = &rt.state.details["PAG-1214"];
        assert_eq!(have.children.iter().map(|c| c.key.clone()).collect::<Vec<_>>(), order);
    }

    #[test]
    fn a_later_search_for_children_counts_even_with_an_older_body() {
        let mut rt = demo();
        let d = rt.state.details["PAG-1214"].clone();
        // The refetch after a move: newer body, children search failed (a removed child stays).
        let mut partial = d.clone();
        partial.card.updated_ms += 1_000;
        partial.description = "corpo mais novo".into();
        partial.children_partial = true;
        partial.children_read_ms = 10;
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(partial)), cached: false, need: Need::Show, read: None });
        rt.frame(0.1);
        assert!(rt.state.details["PAG-1214"].children_partial);
        // A reading of the older body whose search started before that failed one: no order.
        let mut whole = d.clone();
        let gone = whole.children.remove(0).key;
        whole.full_children = whole.children.len();
        whole.children_partial = false;
        whole.children_read_ms = 5;
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(whole.clone())), cached: false, need: Need::Show, read: None });
        rt.frame(0.15);
        assert!(rt.state.details["PAG-1214"].children_partial);
        // A refetch of the newer body, same version, whose search failed after both (the child
        // left meanwhile; it embeds the rest): the last search, whatever the body's version.
        let mut same = rt.state.details["PAG-1214"].clone();
        same.children.retain(|c| c.key != gone);
        same.children_read_ms = 30;
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(same)), cached: false, need: Need::Show, read: None });
        rt.frame(0.17);
        // So one that worked but started before it only adds (the warning stays)...
        whole.children_read_ms = 20;
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(whole.clone())), cached: false, need: Need::Show, read: None });
        rt.frame(0.18);
        assert!(rt.state.details["PAG-1214"].children_partial);
        // ...and one that started after it is the list, under the newer body.
        whole.children_read_ms = 40;
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(whole)), cached: false, need: Need::Show, read: None });
        rt.frame(0.2);
        let have = &rt.state.details["PAG-1214"];
        assert_eq!(have.description, "corpo mais novo");
        assert!(!have.children_partial && have.children.iter().all(|c| c.key != gone));
    }

    #[test]
    fn the_cache_never_takes_the_body_of_the_same_version_nor_a_failed_search_the_children() {
        let mut rt = demo();
        let d = rt.state.details["PAG-1214"].clone();
        let mut cached = d.clone();
        cached.children.truncate(1);
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(cached)), cached: true, need: Need::Show, read: None });
        rt.frame(0.1);
        assert_eq!(rt.state.details["PAG-1214"].children.len(), d.children.len());
        let mut failed = d.clone();
        failed.card.updated_ms += 1_000;
        let mut new = d.children[0].clone();
        new.key = "PAG-1299".into();
        new.updated_ms = 0; // as embedded in the issue
        failed.children = vec![new];
        failed.full_children = 0;
        failed.children_partial = true;
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(failed)), cached: false, need: Need::Show, read: None });
        rt.frame(0.2);
        assert_eq!(rt.state.details["PAG-1214"].children.len(), d.children.len() + 1);
        // Another window read them all, same version: the cache's children join, the body stays.
        // First a stand-in from the cache too (another failed search): its children join.
        let mut other = rt.state.details["PAG-1214"].clone();
        other.children = vec![{
            let mut c = d.children[0].clone();
            c.key = "PAG-1301".into();
            c
        }];
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(other)), cached: true, need: Need::Show, read: None });
        rt.frame(0.25);
        assert!(rt.state.details["PAG-1214"].children.iter().any(|c| c.key == "PAG-1301") && rt.state.details["PAG-1214"].children_partial);
        // Then the cache's reading with a search that worked: it may be older than ours (no order
        // between them), so it only adds what it knows; the warning stays until Jira's next.
        let mut whole = rt.state.details["PAG-1214"].clone();
        whole.children.retain(|c| c.key != "PAG-1299" && c.key != "PAG-1301");
        whole.children_partial = false;
        whole.children.push({
            let mut c = d.children[0].clone();
            c.key = "PAG-1300".into();
            c
        });
        whole.description = "corpo do cache".into();
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(whole)), cached: true, need: Need::Show, read: None });
        rt.frame(0.3);
        let have = &rt.state.details["PAG-1214"];
        assert!(have.children.iter().any(|c| c.key == "PAG-1300") && have.children_partial);
        assert!(have.children.iter().any(|c| c.key == "PAG-1299") && have.children.iter().any(|c| c.key == "PAG-1301"));
        // Ours keep their order; what the cache adds goes after them.
        assert_eq!(have.children.last().map(|c| c.key.as_str()), Some("PAG-1300"));
        // A newer version from the cache: its body, but the children here still stand.
        let before: Vec<String> = have.children.iter().map(|c| c.key.clone()).collect();
        let mut newer = rt.state.details["PAG-1214"].clone();
        newer.card.updated_ms += 1_000;
        newer.description = "corpo mais novo".into();
        newer.children_partial = false;
        newer.children.truncate(1);
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(newer)), cached: true, need: Need::Show, read: None });
        rt.frame(0.35);
        let have = &rt.state.details["PAG-1214"];
        assert_eq!(have.description, "corpo mais novo");
        assert_eq!(have.children.iter().map(|c| c.key.clone()).collect::<Vec<_>>(), before);
        assert!(have.children_partial);
        // An older one from the cache (read before the newer was): the body stays, its children
        // the list lacks join it, each once.
        let mut older = rt.state.details["PAG-1214"].clone();
        older.card.updated_ms -= 5_000;
        let extra = {
            let mut c = d.children[0].clone();
            c.key = "PAG-1302".into();
            c
        };
        older.children = vec![extra.clone(), extra, d.children[0].clone()];
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(older)), cached: true, need: Need::Show, read: None });
        rt.frame(0.4);
        let have = &rt.state.details["PAG-1214"];
        assert_eq!(have.description, "corpo mais novo");
        assert_eq!(have.children.iter().filter(|c| c.key == "PAG-1302").count(), 1);
        assert_eq!(have.children.len(), before.len() + 1);
        assert_ne!(have.description, "corpo do cache");
    }

    #[test]
    fn closing_waits_for_the_warning_of_losses_to_show() {
        let mut rt = demo();
        rt.state.warn_lost("perdeu", true);
        assert_eq!(may_close(&mut rt.state), Some(false));
        rt.frame(0.1);
        assert!(rt.state.toast.as_ref().is_some_and(|t| t.said));
        assert_eq!(may_close(&mut rt.state), Some(true));
    }

    #[test]
    fn a_newer_card_without_our_change_never_settles_it() {
        let mut rt = demo();
        rt.state.assign(None);
        rt.state.engine.emit(Ev::Changed { key: "PAG-1214".into(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.1);
        // A list that left before the change brings someone else's later edit, still assigned.
        let mut other = rt.state.details["PAG-1214"].clone();
        other.card.updated_ms += 1_000;
        other.card.assignee = rt.state.me.clone();
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(other.clone())), cached: false, need: Need::Show, read: None });
        rt.frame(0.2);
        assert_eq!(rt.state.card("PAG-1214").and_then(|c| c.assignee.clone()), None, "ours stays on top");
        // A refetch sent for another change (a comment) settles nothing.
        other.card.updated_ms += 1_000;
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(other.clone())), cached: false, need: Need::Refetch(0), read: None });
        rt.frame(0.25);
        assert_eq!(rt.state.card("PAG-1214").and_then(|c| c.assignee.clone()), None);
        // This change's own refetch is the truth, whatever it says.
        other.card.updated_ms += 1_000;
        let change = rt.state.pending_change("PAG-1214").expect("still pending");
        rt.state.engine.emit(Ev::Detail { key: "PAG-1214".into(), detail: Ok(Box::new(other)), cached: false, need: Need::Refetch(change), read: None });
        rt.frame(0.3);
        assert!(rt.state.card("PAG-1214").and_then(|c| c.assignee.clone()).is_some());
        assert!(card_in_lists(&rt, "PAG-1214").iter().all(|c| c.assignee.is_some()));
    }

    #[test]
    fn the_palette_never_shows_results_of_an_earlier_query() {
        let mut rt = demo();
        press(&mut rt, Key::Command('k'), Mods { cmd: true, ctrl: true, ..Mods::default() });
        typed(&mut rt, "pix");
        let seq = rt.state.palette.as_ref().map_or(0, |p| p.seq);
        let pix = rt.state.lists["mine"].cards[..2].to_vec();
        rt.state.engine.emit(Ev::Local { seq, cards: pix });
        rt.frame(0.1);
        let cards = |rt: &Runtime<App>| rt.state.palette_items().iter().filter(|i| matches!(i, state::PaletteItem::Card(_))).count();
        assert_eq!(cards(&rt), 2);
        typed(&mut rt, "z");
        assert_eq!(cards(&rt), 0, "\"pixz\" hasn't been answered yet");
    }

    #[test]
    fn the_palette_opens_a_typed_key() {
        let mut rt = demo();
        press(&mut rt, Key::Command('k'), Mods { cmd: true, ctrl: true, ..Mods::default() });
        assert!(rt.state.palette.is_some());
        typed(&mut rt, "pag-1198");
        press(&mut rt, Key::Enter, Mods::default());
        assert!(rt.state.palette.is_none());
        assert_eq!(rt.state.selected.as_deref(), Some("PAG-1198"));
    }

    /// The status menu of the selected card, open with transitions and board `ids`' columns shown.
    fn menu_with_boards(rt: &mut Runtime<App>, ids: &[u64]) -> String {
        typed(rt, "s");
        let key = rt.state.selected.clone().unwrap_or_default();
        let (req, status) = (rt.state.status_req(&key).unwrap_or_default(), rt.state.card(&key).map(|c| c.status.id.clone()).unwrap_or_default());
        let col = |name: &str| jbb_core::board::Column { name: name.into(), statuses: vec![name.into()], max: None };
        let boards = ids.iter().map(|&id| jbb_core::board::Board { id, name: format!("B{id}"), columns: vec![col(&status), col("Concluído")], ..Default::default() }).collect();
        let epoch = rt.state.engine.boards_epoch();
        rt.state.engine.emit(Ev::Columns { key: key.clone(), req, status, boards, epoch });
        rt.state.engine.emit(Ev::Transitions { key: key.clone(), req, list: Ok(Vec::new()) });
        rt.frame(0.1);
        rt.state.frame_drawn(); // headless: no window draws, so as one would
        assert!(rt.state.boards.contains_key(&key) && rt.state.transitions.contains_key(&key));
        key
    }

    #[test]
    fn a_column_of_a_board_found_changed_refuses_when_chosen() {
        let mut rt = demo();
        let key = menu_with_boards(&mut rt, &[1, 2]);
        rt.state.engine.forget_board_now(1);
        rt.state.engine.emit(Ev::Transitions { key: key.clone(), req: 0, list: Ok(Vec::new()) });
        rt.frame(0.1);
        assert_eq!(rt.state.menu, Some(Menu::Status), "nothing in the open menu moves under the keyboard");
        let board = |rt: &Runtime<App>, id: u64| rt.state.boards[&key].iter().find(|b| b.id == id).cloned().unwrap_or_else(|| panic!("board {id}"));
        let b1 = board(&rt, 1);
        rt.state.advance(&key, b1, "Concluído".into());
        assert!(!rt.state.advancing.contains(&key));
        assert!(rt.state.toast.as_ref().is_some_and(|t| t.error && t.text.contains("B1 mudou no Jira")));
        // Another board's columns still stand.
        let key = menu_with_boards(&mut rt, &[2]);
        let b2 = board(&rt, 2);
        rt.state.advance(&key, b2, "Concluído".into());
        assert!(rt.state.advancing.contains(&key));
    }

    #[test]
    fn a_status_menu_closes_on_a_new_status_only_with_options_on_screen() {
        let moved = |rt: &mut Runtime<App>, key: &str| {
            rt.state.show_status(key, "elsewhere");
            rt.frame(0.1);
        };
        // "Nenhuma transição disponível" and no column to reach: nothing to choose, asked again.
        let mut rt = demo();
        let key = menu_with_boards(&mut rt, &[]);
        let req = rt.state.status_req(&key);
        moved(&mut rt, &key);
        assert_eq!(rt.state.menu, Some(Menu::Status));
        assert_ne!(rt.state.status_req(&key), req, "asked again");
        // Transitions taken with the news of the new status weren't on screen yet: asked again.
        let mut rt = demo();
        typed(&mut rt, "s");
        let key = rt.state.selected.clone().unwrap_or_default();
        let req = rt.state.status_req(&key).unwrap_or_default();
        let to = jbb_core::model::Status { id: "done".into(), name: "Concluído".into(), category: jbb_core::model::Category::Done };
        rt.state.engine.emit(Ev::Transitions { key: key.clone(), req, list: Ok(vec![jbb_core::model::Transition { id: "31".into(), name: "Concluir".into(), to }]) });
        moved(&mut rt, &key);
        assert_eq!(rt.state.menu, Some(Menu::Status));
        assert_ne!(rt.state.status_req(&key), Some(req), "asked again");
        // Columns on screen: closed, with a notice, rather than changed under the keyboard.
        let mut rt = demo();
        let key = menu_with_boards(&mut rt, &[1]);
        moved(&mut rt, &key);
        assert_eq!(rt.state.menu, None);
        assert!(rt.state.toast.as_ref().is_some_and(|t| t.error && t.text.contains("mudou de status")));
    }

    #[test]
    fn a_status_menu_opened_during_a_walk_waits_for_its_end() {
        let mut rt = demo();
        let key = rt.state.selected.clone().unwrap_or_default();
        rt.state.advancing.insert(key.clone());
        typed(&mut rt, "s");
        rt.frame(0.1);
        assert_eq!(rt.state.menu, Some(Menu::Status));
        assert!(!rt.state.transitions.contains_key(&key) && !rt.state.boards.contains_key(&key), "nothing read mid-walk");
        // The walk saw the card at a status on its way, then failed: shown, but maybe not Jira's.
        let on_the_way = jbb_core::model::Status { id: "on-the-way".into(), name: "Em revisão".into(), category: jbb_core::model::Category::InProgress };
        rt.state.engine.emit(Ev::Walked { key: key.clone(), status: Some(on_the_way), issue: String::new() });
        rt.state.engine.emit(Ev::Changed { key: key.clone(), change: Change::Card, what: String::new(), result: Err("O board mudou".into()) });
        rt.frame(0.1);
        assert_eq!(rt.state.menu, Some(Menu::Status), "still waiting, for the refetch to ask");
        let walk = rt.state.walk_unsettled.get(&key).copied().unwrap_or_else(|| panic!("nothing asked for the status the walk saw"));
        assert_ne!(walk, 0, "a number no comment's refetch has");
        let req = rt.state.status_req(&key);
        rt.state.engine.emit(Ev::Detail { key: key.clone(), detail: Err("rede".into()), cached: false, need: Need::Refetch(walk), read: None });
        rt.frame(0.1);
        assert!(rt.state.walk_unsettled.contains_key(&key), "a failed refetch tells nothing either");
        let mut d = rt.state.details.get(&key).cloned().unwrap_or_else(|| panic!("the demo's detail of {key}"));
        // A comment's refetch, sent before the walk ended, may come first: it doesn't count.
        d.card.updated_ms += 10_000;
        rt.state.engine.emit(Ev::Detail { key: key.clone(), detail: Ok(Box::new(d.clone())), cached: false, need: Need::Refetch(0), read: None });
        rt.frame(0.1);
        assert!(rt.state.walk_unsettled.contains_key(&key));
        d.card.updated_ms += 10_000;
        rt.state.engine.emit(Ev::Detail { key: key.clone(), detail: Ok(Box::new(d)), cached: false, need: Need::Refetch(walk), read: None });
        rt.frame(0.1);
        assert_eq!(rt.state.menu, Some(Menu::Status));
        assert!(!rt.state.walk_unsettled.contains_key(&key));
        assert_ne!(rt.state.status_req(&key), req, "asked, once Jira said where the card is");
    }

    #[test]
    fn a_status_menu_waits_while_a_status_of_ours_is_shown_on_top() {
        let mut rt = demo();
        let key = rt.state.selected.clone().unwrap_or_default();
        let to = jbb_core::model::Status { id: "review".into(), name: "Em revisão".into(), category: jbb_core::model::Category::InProgress };
        rt.state.transition(&jbb_core::model::Transition { id: "21".into(), name: "Revisar".into(), to });
        rt.state.engine.emit(Ev::Changed { key: key.clone(), change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.1);
        let change = rt.state.pending_change(&key).unwrap_or_else(|| panic!("confirmed, not yet read back"));
        // A walk that failed before reading anything, its own refetch first.
        rt.state.advancing.insert(key.clone());
        typed(&mut rt, "s");
        rt.state.engine.emit(Ev::Changed { key: key.clone(), change: Change::Card, what: String::new(), result: Err("O board mudou".into()) });
        rt.frame(0.1);
        let walk = rt.state.walk_unsettled.get(&key).copied().unwrap_or_else(|| panic!("the walk's refetch"));
        assert_ne!(walk, change);
        let mut d = rt.state.details.get(&key).cloned().unwrap_or_else(|| panic!("the demo's detail of {key}"));
        d.card.updated_ms += 10_000;
        rt.state.engine.emit(Ev::Detail { key: key.clone(), detail: Ok(Box::new(d.clone())), cached: false, need: Need::Refetch(walk), read: None });
        rt.frame(0.1);
        assert!(!rt.state.walk_unsettled.contains_key(&key));
        assert!(rt.state.status_waits(&key), "our status still shown on top of Jira's");
        // A comment's refetch failing says nothing about it: the one that settles may still come.
        rt.state.engine.emit(Ev::Detail { key: key.clone(), detail: Err("rede".into()), cached: false, need: Need::Refetch(0), read: None });
        rt.frame(0.1);
        assert!(rt.state.status_waits(&key) && !rt.state.unconfirmed(&key));
        // Its own refetch fails: the menu says so, and how to try again.
        rt.state.engine.emit(Ev::Detail { key: key.clone(), detail: Err("rede".into()), cached: false, need: Need::Refetch(change), read: None });
        rt.frame(0.1);
        assert!(rt.state.status_waits(&key) && rt.state.unconfirmed(&key));
        rt.state.refresh(); // R: asked again
        assert!(!rt.state.unconfirmed(&key));
        let req = rt.state.status_req(&key);
        d.card.updated_ms += 10_000;
        rt.state.engine.emit(Ev::Detail { key: key.clone(), detail: Ok(Box::new(d)), cached: false, need: Need::Refetch(change), read: None });
        rt.frame(0.1);
        assert!(!rt.state.status_waits(&key));
        assert_eq!(rt.state.menu, Some(Menu::Status));
        assert_ne!(rt.state.status_req(&key), req, "asked, once Jira's status shows");
    }

    #[test]
    fn what_two_polls_of_one_frame_say_is_said_together() {
        let mut rt = demo();
        let s = &mut rt.state;
        let toast = |text: &str, error: bool| Some(state::Spoken { text: text.into(), error, keep: false });
        assert_eq!(s.say(1.0, None, None), None);
        assert_eq!(s.say(1.0, toast("A lista falhou.", false), None), Some(("A lista falhou.".into(), false)));
        // Another poll of that frame says more: both.
        assert_eq!(s.say(1.0, toast("Salvo.", true), None), Some(("A lista falhou. Salvo.".into(), true)));
        assert_eq!(s.say(1.0, None, None), None, "nothing new: it stands");
        // The next frame starts over.
        assert_eq!(s.say(1.5, toast("Pronto.", false), None), Some(("Pronto.".into(), false)));
        // A retry notice no longer true isn't said.
        assert_eq!(s.say(2.0, None, Some("PAG-1214".into())), None);
        // Signed out after a poll of the frame said a card's news: replaced, by nothing.
        let now = s.now;
        assert!(s.say(now, toast("PAG-1214 avançou até Concluído.", false), None).is_some());
        s.act(state::Action::SignOut, &mut Tx::default());
        assert_eq!(s.say(now, None, None), Some((String::new(), false)));
        assert_eq!(s.say(now, None, None), None, "replaced once");
        // Or in a later frame, a poll with nothing to say coming first.
        assert!(s.say(10.0, toast("PAG-1214 avançou até Concluído.", false), None).is_some());
        assert_eq!(s.say(11.0, None, None), None);
        s.act(state::Action::SignOut, &mut Tx::default());
        assert_eq!(s.say(11.0, None, None), Some((String::new(), false)));
        // A warning that outlives the account stays said.
        let kept = Some(state::Spoken { text: "Não deu para guardar os filtros.".into(), error: true, keep: true });
        assert!(s.say(12.0, kept, None).is_some());
        s.act(state::Action::SignOut, &mut Tx::default());
        assert_eq!(s.say(13.0, None, None), None, "nothing of the account in it");
    }

    #[test]
    fn a_menu_trigger_does_nothing_while_keys_for_a_closed_menu_arrive() {
        let mut rt = demo();
        menu_with_boards(&mut rt, &[1]);
        let key = rt.state.selected.clone().unwrap_or_default();
        rt.state.engine.emit(Ev::Changed { key, change: Change::Card, what: String::new(), result: Ok(()) });
        rt.frame(0.05);
        assert_eq!(rt.state.menu, None);
        rt.state.open_menu(Menu::Filter);
        assert_eq!(rt.state.menu, None);
        rt.frame(0.3);
        rt.state.open_menu(Menu::Filter);
        assert_eq!(rt.state.menu, Some(Menu::Filter));
    }

    #[test]
    fn a_status_menu_reopened_during_a_change_closes_and_drops_the_keys_on_their_way() {
        let mut rt = demo();
        let key = menu_with_boards(&mut rt, &[1]);
        rt.state.engine.emit(Ev::Changed { key: key.clone(), change: Change::Card, what: String::new(), result: Ok(()) });
        typed(&mut rt, "a");
        assert_eq!(rt.state.menu, None, "closed rather than emptied under the keyboard, and the \"a\" typed into it opened nothing");
        typed(&mut rt, "s");
        assert_eq!(rt.state.menu, None, "nor one typed before the closed menu could be seen");
        rt.frame(0.3);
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

    fn board() -> Runtime<App> {
        let mut rt = demo();
        scene_board(&mut rt.state);
        rt.invalidate();
        rt.frame(0.1);
        rt
    }

    /// The column of the board titled `title`, by id.
    fn board_col(rt: &Runtime<App>, title: &str) -> String {
        rt.state.board_layout().cols.iter().find(|c| c.title == title).map(|c| c.id.clone()).unwrap_or_else(|| panic!("column {title}"))
    }

    fn status_of(rt: &Runtime<App>, key: &str) -> String {
        rt.state.card(key).map(|c| c.status.name.clone()).unwrap_or_default()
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
        let asked = |rt: &Runtime<App>| rt.state.engine.waits(|c| matches!(c, engine::Cmd::BoardMembers { ids, .. } if ids.contains(&id)));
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
        // The card changed since: not known anymore, and asked about again.
        for c in rt.state.lists.values_mut().flat_map(|l| l.cards.iter_mut()).filter(|c| c.key == key) {
            c.updated_ms += 1000;
        }
        rt.state.rebuild_rows();
        rt.frame(0.1);
        assert!(!off(&rt));
        assert!(asked(&rt));
        // An answer about it as it was, late: not taken for it as it is.
        rt.state.engine.emit(left_out(2));
        rt.frame(0.1);
        assert!(!off(&rt));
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
        rt.state.engine.emit(Ev::Taken { key: key.into(), result: Ok(false) });
        rt.frame(0.3);
        rt.state.assign_of(key, None);
        assert_ne!(rt.state.pending_change(key), before);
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
                    && ids.contains(&id)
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
                    && ids.iter().any(|i| i == of)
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
                    && ids.contains(&id)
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
        // The board read again (its filter may leave it out now): unknown again till answered,
        // so out, as one of another project, and going nowhere, the choice made or not.
        let boards = rt.state.project_boards.get("PAG").map(|(b, _)| b.clone()).unwrap_or_default();
        let epoch = rt.state.engine.boards_epoch();
        rt.state.engine.emit(Ev::ProjectBoards { project: "PAG".into(), boards: Ok(boards), statuses: Vec::new(), epoch, read_at: std::time::Instant::now(), complete: true });
        rt.frame(0.1);
        assert!(last_ask(&rt) > first, "asked anew");
        assert!(off(&rt));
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
                && ids.contains(&id)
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
        rt.state.show_status(&key, "elsewhere");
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
        let mut app = App::new(Engine::idle());
        scene_demo(&mut app);
        scene_board(&mut app);
        let mut rt = Runtime::new(app, ui::view, (640.0, 840.0), Env { system_dark: true, scale: 1.0 });
        rt.poll = Some(poll);
        rt.on_key = Some(on_key);
        rt.frame(0.0);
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
}
