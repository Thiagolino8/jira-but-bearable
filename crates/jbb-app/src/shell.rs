//! The window's shell around [`App`]: what each frame polls, what keys do before the views
//! see them, when the window may close, and the scenes of headless renders.

use jbb_core::inbox::{Band, TriageState};
use rune::{Key, KeyEvent, Mods, Tx};

use crate::demo;
use crate::engine::{Engine, Lost};
use crate::{filters, kanban};
use crate::state::{self, Action, App, Menu, ShortcutHold};

/// What a close that finds `lost` (every write lost since the start) warns of, past what `told`
/// (the last such warning) already said; none when nothing new was lost.
pub fn lost_warning(lost: Lost, told: Lost) -> Option<String> {
    let (filters, visits, marks) = (lost.filters - told.filters, lost.visits - told.visits, lost.marks - told.marks);
    let mut what = Vec::new();
    if filters > 0 {
        what.push("guardar os filtros".to_owned());
    }
    if visits > 0 {
        what.push(format!("registrar {} em “Abertos aqui”", if visits == 1 { "1 card aberto".to_owned() } else { format!("{visits} cards abertos") }));
    }
    if lost.board > told.board {
        what.push("guardar as preferências do quadro".to_owned());
    }
    if lost.themes > told.themes {
        what.push("guardar o tema".to_owned());
    }
    if marks > 0 {
        what.push(format!("guardar {} da caixa de entrada", if marks == 1 { "1 leitura ou triagem".to_owned() } else { format!("{marks} leituras ou triagens") }));
    }
    (!what.is_empty()).then(|| format!("Não deu para {}. Feche de novo para sair assim.", what.join(" nem ")))
}

/// Whether the window may close: `None` while a sign-out or a filters write is still going,
/// `Some(false)` when a write failed (shown here, and the close called off: closing again leaves
/// without it), `Some(true)` once everything is done.
pub fn may_close(s: &mut App) -> Option<bool> {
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
    let warning = lost_warning(lost, s.lost_told);
    s.lost_told = lost;
    let Some(text) = warning else { return Some(true) };
    s.closing = false;
    s.warn_lost(&text, true);
    Some(false)
}

pub fn poll(s: &mut App, now: f64, tx: &mut Tx) -> bool {
    s.now = now;
    let reading = s.reading_shown();
    let open = s.menu.is_some();
    let mut changed = poll_shortcut_hints(s, now, tx);
    // Engine events can still request an instant commit in this poll.
    changed |= s.absorb(tx);
    use crate::updater::Status;
    let update_changed = s.updater.poll(now, tx);
    changed |= update_changed;
    if let Status::Pending(version) = &s.updater.status
        && s.updater.first_frame.get()
    {
        // A autorização de um download de outra sessão só começa com a janela visível.
        if s.update_has_work() {
            s.updater.status = Status::Ready(version.clone());
        } else {
            s.updater.install();
        }
        changed = true;
    } else if update_changed {
        match &s.updater.status {
            Status::Installed => s.restart_for_update(tx),
            Status::InstallFailed(error) => s.toast(error.clone(), true),
            _ => {}
        }
    }
    changed |= s.mark_drawn_read();
    changed |= s.opened_drawn();
    changed |= s.inbox_tick(tx);
    if let Some(at) = s.development_tick() {
        tx.wake_at(at); // refresh the open card's development data
    }
    s.capture_tick(tx);
    s.edit_tick(tx);
    s.recheck_status_menu();
    // Said with any toast announced in this frame (Rune keeps one announcement per frame).
    let notice = s.take_unconfirmed_notice();
    // Keys typed for a menu an event just closed (still on their way, or typed before the
    // frame without it shows) act as nothing, whatever wakes or polls come in between.
    if open && s.menu.is_none() {
        s.keys_dropped_until = now + KEYS_DROPPED_FOR;
    }
    if s.restarting && s.update_has_work() {
        s.restarting = false;
        s.closing = false;
        s.toast("O reinício foi adiado porque há edições ou envios pendentes.".into(), true);
        changed = true;
    }
    if s.closing {
        match may_close(s) {
            None => {}
            Some(true) => {
                if s.restarting {
                    crate::updater::commit_restart();
                }
                tx.close_window();
            }
            Some(false) => {
                s.restarting = false;
                changed = true;
            }
        }
    }
    s.palette_tick(now, tx);
    s.boards_tick(now, tx);
    changed |= labels_tick(s, now, tx);
    // A reading a tick started: its data shows faded from now.
    changed |= s.reading_shown() != reading;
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
    } else if let Some(f) = s.fields_form.as_mut().filter(|f| !f.sent && !f.said) {
        // The fields form's problem, as the capture's below.
        f.said = true;
        if let Some(e) = f.problem.clone() {
            tx.announce(e, rune::LiveRegion::Assertive);
        }
    } else if let Some(d) = s.themes_screen.as_mut().and_then(|t| t.draft.as_mut()).filter(|d| !d.said) {
        // Why the theme wasn't saved, as the forms' problems.
        d.said = true;
        if let Some(e) = d.problem.clone() {
            tx.announce(e, rune::LiveRegion::Assertive);
        }
    } else if let Some(e) = s.editing.as_mut().filter(|e| !e.sent && (!e.said || e.heard.is_some())) {
        // Why the editor's change didn't go, or that Escape again drops it; else the choice a
        // search put under the keys.
        if !e.said {
            e.said = true;
            if let Some(why) = e.problem.clone() {
                tx.announce(why, rune::LiveRegion::Assertive);
            }
        } else if let Some(heard) = e.heard.take() {
            tx.announce(heard, rune::LiveRegion::Polite);
        }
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

/// Redraws once a time the window shows says something else ("atualizado agora" turning "há 1
/// min"), and wakes the window for the next one: nothing else would, a window left alone.
/// Asked for once per change of that moment (wakes stay asked for till they're due), and again
/// once that wake came: the frame it brought may come a little before the wall clock's second
/// turns.
fn labels_tick(s: &mut App, now: f64, tx: &mut Tx) -> bool {
    let wall_ms = (s.clock)();
    let wall = wall_ms.div_euclid(1000);
    let changed = s.labels_due.is_some_and(|due| wall >= due);
    let due = crate::ui::labels_change_at(s, wall);
    let woken = s.labels_wake.is_some_and(|at| now >= at);
    if due != s.labels_due || changed || woken {
        s.labels_wake = due.map(|due| {
            let at = now + ((due * 1000 - wall_ms) as f64 / 1000.0).max(0.001);
            tx.wake_at(at);
            at
        });
        s.labels_due = due;
    }
    changed
}

/// How long, in seconds, keys after an event closed a menu are taken as typed for that menu:
/// under the time anyone takes to see it close and react.
pub const KEYS_DROPPED_FOR: f64 = 0.25;

/// Where letters are text, not shortcuts (the sign-in form returns before any shortcut).
const TEXT_FIELDS: [&str; 3] = ["palette-input", "composer", crate::ui::EDIT_INPUT];

const SHORTCUT_HOLD_SECONDS: f64 = 1.0;

pub fn on_modifiers(s: &mut App, mods: Mods, tx: &mut Tx) {
    let held = mods.ctrl || mods.cmd;
    // Rune also sets cmd for Ctrl on Linux/Windows and logo for Command on macOS.
    let alone = !mods.alt && !mods.shift && (!mods.logo || (mods.cmd && !mods.ctrl));
    s.shortcut_hold = match s.shortcut_hold {
        _ if !held => ShortcutHold::Idle,
        _ if !alone => ShortcutHold::Cancelled,
        ShortcutHold::Idle => {
            tx.wake_at(tx.clock());
            ShortcutHold::Starting
        }
        active => active,
    };
    if s.shortcuts_visible && !matches!(s.shortcut_hold, ShortcutHold::Pressed(_)) {
        s.shortcuts_visible = false;
        // A modifier release can arrive outside the animated input queue.
        tx.animated();
    } else {
        tx.live_only();
    }
}

fn poll_shortcut_hints(s: &mut App, now: f64, tx: &mut Tx) -> bool {
    if matches!(s.shortcut_hold, ShortcutHold::Starting) {
        // A modifier observed between frames can still carry the previous poll's clock.
        let due = now + SHORTCUT_HOLD_SECONDS;
        s.shortcut_hold = ShortcutHold::Pressed(due);
        tx.wake_at(due);
    }
    let visible = matches!(s.shortcut_hold, ShortcutHold::Pressed(due) if now >= due);
    if s.shortcuts_visible == visible {
        return false;
    }
    if visible && tx.input_waiting() {
        // Process a queued release or chord before revealing the hints.
        tx.wake_at(now);
        return false;
    }
    s.shortcuts_visible = visible;
    // This gesture can finish on a timer frame without queued input.
    tx.animated();
    true
}

pub fn observe_shortcut_chord(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let held = tx.mods();
    // A queued chord can arrive after its modifier was released.
    if (ev.mods.ctrl || ev.mods.cmd)
        && (!matches!(s.shortcut_hold, ShortcutHold::Idle) || held.ctrl || held.cmd)
    {
        cancel_shortcut_hold(s, tx);
    }
    false
}

pub fn cancel_shortcut_hold(s: &mut App, tx: &mut Tx) {
    s.shortcut_hold = ShortcutHold::Cancelled;
    if s.shortcuts_visible {
        tx.request_poll();
    }
}

pub fn on_key_preview(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    observe_shortcut_chord(s, ev, tx);
    s.drops_keys(tx.clock())
}

pub fn on_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    observe_shortcut_chord(s, ev, tx);
    // Before the sign-in form's own return: a sign-in an event brought up gets no key typed
    // for the menu it closed.
    if s.drops_keys(tx.clock()) {
        return true;
    }
    if s.signin.is_some() {
        return false;
    }
    // The composer focused takes its own Escape: one that comes here finds it out of focus (not
    // on screen yet, after `c` on a card still read), and drops the focus it was waiting for.
    if ev.key == Key::Escape {
        s.composer.focused = false;
    }
    if ev.is_command('k') || ev.is_command('p') {
        s.open_palette("");
        return true;
    }
    if ev.is_command('n') && s.palette.is_none() && s.menu.is_none() && !s.fields_open() && s.deleting.is_none() {
        s.help = false;
        s.open_capture();
        return true;
    }
    if rune_kit::shell::is_sidebar_toggle(ev) {
        s.sidebar.toggle();
        return true;
    }
    if s.palette.is_some() {
        if ev.key == Key::Escape {
            s.palette = None;
            return true;
        }
        return false;
    }
    // A deletion being confirmed: Escape keeps the card; the dialog's buttons take the rest, no
    // shortcut acts behind it (nor the fields form a move brought meanwhile, drawn under it).
    if s.deleting.is_some() {
        if ev.key == Key::Escape {
            if !tx.key_repeat() {
                s.cancel_delete();
            }
            return true;
        }
        return false;
    }
    // The fields form is over every other dialog but that one: keys go to it (its editors take
    // the rest). Escape closes an open select of it first; Ctrl Enter sends it from any of its
    // controls.
    if let Some(f) = s.fields_form.as_mut().filter(|f| !f.sent && s.menu.is_none()) {
        match ev.key {
            // Held down, a key repeats: one press closes one thing, not every form waiting.
            Key::Escape if tx.key_repeat() => {}
            Key::Escape => {
                if f.menu.take().is_none() {
                    s.close_fields();
                }
            }
            Key::Enter if ev.mods.ctrl || ev.mods.cmd => {
                // As the button: blocked, Jira's reason stays shown.
                if f.menu.is_none() && !tx.key_repeat() && f.blocker().is_none() && f.shown().next().is_some() {
                    s.submit_fields();
                }
            }
            _ => return false,
        }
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
        if s.menu.take().is_some() || std::mem::take(&mut s.help) {
            return true;
        }
        // The pull request dialog is over the card: it closes first.
        if s.pr.is_some() {
            if !tx.key_repeat() {
                s.close_pr();
            }
            return true;
        }
        // An editor whose field lost the focus closes too (long text that changed asks first).
        // Held, it doesn't count again: dropping takes two presses. One out of sight (another
        // card's, or in the board's panel closed) is left as typed.
        if s.editor_shown() {
            if !tx.key_repeat() {
                s.escape_edit(tx);
            }
            return true;
        }
        // A theme being made closes first, then the screen.
        if let Some(t) = s.themes_screen.as_ref() {
            if t.draft.is_some() {
                s.cancel_draft();
            } else {
                s.themes_screen = None;
            }
            return true;
        }
        if !s.on_board() && s.clear_marks() {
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
    // On the theme screen (not its editor), `t` flips the mode, as its switch says.
    if !typing && s.themes_screen.as_ref().is_some_and(|t| t.draft.is_none()) && !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt) && matches!(&ev.key, Key::Text(t) if t == "t") {
        s.set_invert(!s.themes.choice.invert);
        return true;
    }
    if typing || s.menu.is_some() || s.help || s.themes_screen.is_some() || s.pr.is_some() || s.capture_open() || ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return false;
    }
    // With focus somewhere, Rune takes the key to that element's own menu.
    if tx.focused().is_none() && (ev.key == Key::ContextMenu || (ev.key == Key::Function(10) && ev.mods.shift)) {
        s.open_card_context(tx);
        return true;
    }
    // "Pode esperar" opens and closes with Tab until something has focus (Shift Tab moves it).
    if ev.key == Key::Tab && !ev.mods.shift && tx.focused().is_none() && s.rows.iter().any(|r| matches!(r, state::Row::Band(Band::Later, _))) {
        s.toggle_band(Band::Later);
        return true;
    }
    // The board under the open card's panel (a narrow window) takes no keys till it shows.
    if s.on_board() && !s.board_covered.get() && on_board_key(s, ev, tx) {
        return true;
    }
    // F2 renames, as files are.
    if ev.key == Key::Function(2) && s.selected.is_some() {
        s.edit(state::TITLE, state::Place::Head, tx);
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
        // With cards marked, the card's actions act on them all (see `state::bulk`).
        "x" if !s.on_board() => s.mark_and_step(tx),
        "X" if !s.on_board() => s.mark_all(),
        "s" if s.bulk_on() => s.open_bulk_menu(Menu::BulkStatus),
        "a" if s.bulk_on() => s.open_bulk_menu(Menu::BulkAssignee),
        "i" if s.bulk_on() => {
            if !tx.key_repeat() {
                s.bulk_take();
            }
        }
        "!" if s.bulk_on() => {
            if !tx.key_repeat() {
                s.bulk_toggle_flag();
            }
        }
        "y" if s.bulk_on() => s.bulk_copy(false, tx),
        "Y" if s.bulk_on() => s.bulk_copy(true, tx),
        "o" if s.bulk_on() => s.bulk_open(tx),
        "s" => s.open_menu(Menu::Status),
        "a" if s.selected.is_some() => s.edit(state::ASSIGNEE, state::Place::Head, tx),
        "E" if s.selected.is_some() => s.edit(state::DESCRIPTION, state::Place::Head, tx),
        "f" => s.menu = Some(Menu::Filter),
        "v" => s.toggle_board(tx),
        // A write: only a fresh press (a key held as a menu closed repeats into here).
        "i" if !tx.key_repeat() => s.take_it(),
        "!" if !tx.key_repeat() => s.toggle_flag(),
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
        "t" => {
            let action = if s.themes.choice.invert { Action::UseSystemTheme } else { Action::InvertSystemTheme };
            s.act(action, tx);
        }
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
        "a" if s.selected.is_some() => s.edit(state::ASSIGNEE, state::Place::Head, tx),
        "E" if s.selected.is_some() => s.edit(state::DESCRIPTION, state::Place::Head, tx),
        "c" if s.selected.is_some() => {
            s.board_detail = true;
            s.composer.focused = true;
        }
        _ => return false,
    }
    true
}

pub fn scene_demo(s: &mut App) {
    s.engine = Engine::idle();
    s.themes = jbb_core::themes::Catalog::default(); // the built-in look, whatever is saved here
    s.filters_ready = true; // nothing saved to wait for
    demo::load(s);
}

/// An epic open, each child with the column it's in.
pub fn scene_epic(s: &mut App) {
    scene_demo(s);
    demo::load_epic(s);
}

/// The epic's child in review, its column pressed: where it can go.
pub fn scene_epic_menu(s: &mut App) {
    scene_epic(s);
    let key = "PAG-1209";
    s.open_child_move(key, &format!("id-{key}"));
    let to = |id: &str, name: &str, cat| jbb_core::model::Transition { id: id.into(), name: name.into(), to: jbb_core::model::Status { id: name.into(), name: name.into(), category: cat } };
    use jbb_core::model::Category::*;
    s.transitions.insert(key.into(), vec![to("11", "Em desenvolvimento", InProgress), to("31", "Concluído", Done)]);
    let boards = s.project_boards.get("PAG").map(|(b, _)| b.clone()).unwrap_or_default();
    s.boards.insert(key.into(), boards);
}

pub fn scene_inbox(s: &mut App) {
    scene_demo(s);
    demo::load_inbox(s);
    s.current = state::INBOX.into();
    s.rebuild_rows();
}

/// The open card's pull request read here, on each of its tabs.
pub fn scene_pr(s: &mut App) {
    scene_demo(s);
    demo::pr(s, state::PrTab::Overview);
}

pub fn scene_pr_checks(s: &mut App) {
    scene_demo(s);
    demo::pr(s, state::PrTab::Checks);
}

pub fn scene_pr_files(s: &mut App) {
    scene_demo(s);
    demo::pr(s, state::PrTab::Files);
}

pub fn scene_light(s: &mut App) {
    scene_demo(s);
    s.force_light = true;
}

pub fn scene_palette(s: &mut App) {
    scene_demo(s);
    s.open_palette("pix");
    let cards = s.lists.get("mine").map(|l| l.cards.iter().filter(|c| c.summary.to_lowercase().contains("pix")).cloned().collect()).unwrap_or_default();
    if let Some(p) = s.palette.as_mut() {
        p.local = cards;
        p.remote_pending = false;
    }
}

/// Three cards marked, the bulk status menu open with what each can reach.
pub fn scene_bulk(s: &mut App) {
    scene_demo(s);
    // Known by their ids, as Jira's readings have them.
    for c in s.lists.values_mut().flat_map(|l| l.cards.iter_mut()) {
        c.id = format!("id-{}", c.key);
    }
    if let Some(mut d) = s.details.get(demo::TOP).cloned() {
        d.card.id = format!("id-{}", d.card.key);
        s.keep_detail(d, None, state::Source::Jira);
    }
    let keys: Vec<String> = s.visible_keys().into_iter().take(3).collect();
    for k in &keys {
        s.toggle_mark(k);
    }
    s.open_bulk_menu(Menu::BulkStatus); // as a person opens it; the answers below stand in for Jira's
    let to = |id: &str, name: &str, cat| jbb_core::model::Transition { id: id.into(), name: name.into(), to: jbb_core::model::Status { id: name.into(), name: name.into(), category: cat } };
    use jbb_core::model::Category::*;
    for (i, k) in keys.iter().enumerate() {
        let mut ts = vec![to("21", "Em revisão", InProgress), to("31", "Concluído", Done)];
        if i == 0 {
            ts.push(to("11", "A fazer", ToDo));
        }
        s.transitions.insert(k.clone(), ts);
    }
}

pub fn scene_menu(s: &mut App) {
    scene_demo(s);
    s.open_status_menu(); // as a person opens it; the answers below stand in for Jira's
    let to = |id: &str, name: &str, cat| jbb_core::model::Transition { id: id.into(), name: name.into(), to: jbb_core::model::Status { id: name.into(), name: name.into(), category: cat } };
    use jbb_core::model::Category::*;
    s.transitions.insert(demo::TOP.into(), vec![to("11", "A fazer", ToDo), to("21", "Em revisão", InProgress), to("31", "Concluído", Done)]);
    let col = |name: &str| jbb_core::board::Column { name: name.into(), statuses: vec![name.into()], max: None };
    let board = jbb_core::board::Board { id: 1, name: "Pagamentos".into(), columns: vec![col("A fazer"), col("Em desenvolvimento"), col("Em revisão"), col("Homologação"), col("Concluído")], ..Default::default() };
    s.boards.insert(demo::TOP.into(), vec![board]);
}

/// The open card's move to "Concluído", refused by Jira for want of fields: their form.
pub fn scene_fields(s: &mut App) {
    use jbb_core::capture::{Field, Input};
    scene_demo(s);
    let done = jbb_core::model::Status { id: "3".into(), name: "Concluído".into(), category: jbb_core::model::Category::Done };
    let transition = jbb_core::model::Transition { id: "31".into(), name: "Concluir".into(), to: done };
    let field = |id: &str, name: &str, input, screen| crate::engine::Needed { field: Field { id: id.into(), name: name.into(), input, required: true, default: false }, screen };
    let fields = vec![
        field("customfield_10016", "Story Points", Input::Number, true),
        field("resolution", "Resolução", Input::Choice(vec![("1".into(), "Feito".into()), ("2".into(), "Não será feito".into())]), true),
        field("customfield_10050", "Link do PR", Input::Text, false),
    ];
    let was = s.card(demo::TOP).map(|c| crate::engine::Was { issue: c.id.clone(), status: c.status.id.clone() }).unwrap_or_default();
    s.on_fields(demo::TOP.into(), was, transition, fields, &[], Vec::new());
    if let Some(f) = s.fields_form.as_mut() {
        f.problem = Some("O Jira respondeu 400. customfield_10016: Story Points é obrigatório.".into());
    }
}

/// The open card's context menu, as a right-click on its row opens it.
pub fn scene_context(s: &mut App) {
    scene_demo(s);
    let target = state::Target::Card { key: demo::TOP.into(), id: String::new() };
    s.open_context(target, Some(rune::PointerPress { x: 260.0, y: 190.0 }), &mut Tx::default());
}

pub fn scene_filter(s: &mut App) {
    scene_demo(s);
    for name in ["Em desenvolvimento", "Em revisão"] {
        if let Some(c) = filters::choices(s.cards(), filters::Dim::Status, &s.filter().cloned().unwrap_or_default()).into_iter().find(|c| c.label == name) {
            let at = s.filter_at();
            s.toggle_filter(&at, filters::Dim::Status, &c);
        }
    }
    s.menu = Some(Menu::Filter);
}

pub fn scene_capture(s: &mut App) {
    scene_demo(s);
    s.open_capture();
    demo::capture(s);
}

pub fn scene_help(s: &mut App) {
    scene_demo(s);
    s.help = true;
}

pub fn scene_board(s: &mut App) {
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

pub fn scene_board_lanes(s: &mut App) {
    scene_board(s);
    s.kanban.views.entry(s.current.clone()).or_default().lanes = kanban::Lanes::Assignee;
    s.board_detail = true;
}

/// The theme screen, Ocean in the dark mode.
pub fn scene_themes(s: &mut App) {
    scene_demo(s);
    s.themes.choice.dark = "ocean".into();
    s.open_themes();
}

/// A theme being made, from the ones in use.
pub fn scene_theme_draft(s: &mut App) {
    scene_themes(s);
    s.new_theme();
}

pub fn scene_signin(s: &mut App) {
    s.engine = Engine::idle();
    s.cfg = None;
    s.me = None;
    s.signin = Some(state::SignIn::new(None));
}

pub fn scene_update(s: &mut App) {
    scene_demo(s);
    s.updater.status = crate::updater::Status::Ready("0.10.0".into());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lost(filters: usize, visits: usize, marks: usize) -> Lost {
        Lost { filters, visits, marks, ..Lost::default() }
    }

    #[test]
    fn losses_are_named_and_counted() {
        let none = Lost::default();
        for (lost, said) in [
            (lost(1, 0, 0), "Não deu para guardar os filtros. Feche de novo para sair assim."),
            (lost(0, 1, 0), "Não deu para registrar 1 card aberto em “Abertos aqui”. Feche de novo para sair assim."),
            (lost(0, 2, 0), "Não deu para registrar 2 cards abertos em “Abertos aqui”. Feche de novo para sair assim."),
            (Lost { board: 1, ..none }, "Não deu para guardar as preferências do quadro. Feche de novo para sair assim."),
            (Lost { themes: 1, ..none }, "Não deu para guardar o tema. Feche de novo para sair assim."),
            (lost(0, 0, 1), "Não deu para guardar 1 leitura ou triagem da caixa de entrada. Feche de novo para sair assim."),
            (lost(0, 0, 3), "Não deu para guardar 3 leituras ou triagens da caixa de entrada. Feche de novo para sair assim."),
            (lost(2, 1, 1), "Não deu para guardar os filtros nem registrar 1 card aberto em “Abertos aqui” nem guardar 1 leitura ou triagem da caixa de entrada. Feche de novo para sair assim."),
        ] {
            assert_eq!(lost_warning(lost, none).as_deref(), Some(said), "{lost:?}");
        }
        assert_eq!(lost_warning(none, none), None, "nothing lost: nothing to say");
    }

    #[test]
    fn a_second_close_warns_only_of_new_losses() {
        let told = lost(1, 2, 0);
        assert_eq!(lost_warning(told, told), None, "all of it said already");
        assert_eq!(lost_warning(lost(1, 3, 0), told).as_deref(), Some("Não deu para registrar 1 card aberto em “Abertos aqui”. Feche de novo para sair assim."));
        assert_eq!(lost_warning(lost(2, 2, 4), told).as_deref(), Some("Não deu para guardar os filtros nem guardar 4 leituras ou triagens da caixa de entrada. Feche de novo para sair assim."));
    }
}
