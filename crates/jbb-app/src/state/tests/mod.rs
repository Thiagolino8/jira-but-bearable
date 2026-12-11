//! The window as it runs: the demo's made-up team (see `demo`) on a fixed wall clock, engine
//! events handled by `poll` and keys by `on_key`, each in a frame of its own.

mod board;
mod bulk;
mod capture;
mod context;
mod delete;
mod edit;
mod fields;
mod flag;
mod identity;
mod inbox;
mod nav;
mod palette;
mod pending;
mod pr;
mod readings;
mod search;
mod status_menu;
mod themes;
mod toasts;
mod waits;

use jbb_core::board::Board;
use jbb_core::model::{Card, Category, Detail, Status, Transition, User};
use rune::{Env, Key, KeyEvent, Mods, Runtime, Tx};

use super::App;
use crate::engine::{Change, Engine, Ev, Made, Need};
use crate::shell::{on_key, poll, scene_demo, scene_inbox};
use crate::{testing, ui};

pub use crate::demo::TOP;

/// One frame at 60 Hz: what handling an event or a key takes.
pub const TICK: f64 = 1.0 / 60.0;

/// The window built by `scene`, its first frame drawn, its wall clock at [`testing::NOW`].
pub fn runtime(scene: fn(&mut App)) -> Runtime<App> {
    runtime_with_size(scene, (1320.0, 840.0))
}

fn runtime_with_size(scene: fn(&mut App), size: (f32, f32)) -> Runtime<App> {
    testing::set_clock(testing::NOW);
    let mut app = App::new(Engine::idle());
    app.clock = testing::clock;
    scene(&mut app);
    let text = rune::text::TextSystem::new(rune_theme_opencode::FONTS, rune_theme_opencode::FAMILIES);
    let mut rt = Runtime::with_text(app, ui::view, size, Env { system_dark: true, scale: 1.0 }, text);
    rt.poll = Some(poll);
    rt.on_key = Some(on_key);
    rt.frame(0.0);
    rt
}

/// The demo on "Meus cards", [`TOP`] open.
pub fn demo() -> Runtime<App> {
    runtime(scene_demo)
}

#[test]
fn theme_shortcut_and_palette_follow_or_invert_the_system() {
    let mut rt = demo();
    let assert_theme = |rt: &mut Runtime<App>, dark| {
        // Inspect the rendered color after the theme transition.
        advance(rt, 1.0);
        let shell = rt.elements().into_iter().find(|el| el.key.as_deref() == Some("shell")).expect("app background");
        assert_eq!(shell.fill, crate::theme::classic(dark).k.c.bg_base);
    };

    assert_theme(&mut rt, true);
    rt.set_system_dark(false);
    advance(&mut rt, TICK);
    assert_theme(&mut rt, false);

    typed(&mut rt, "t");
    assert_theme(&mut rt, true);
    rt.set_system_dark(true);
    advance(&mut rt, TICK);
    assert_theme(&mut rt, false);

    typed(&mut rt, "t");
    assert_theme(&mut rt, true);

    palette(&mut rt, "tema");
    let seq = rt.state.search_seq;
    deliver(&mut rt, Ev::Local { seq, cards: Vec::new() });
    press(&mut rt, Key::Down, Mods::default());
    press(&mut rt, Key::Enter, Mods::default());
    assert_theme(&mut rt, false);

    palette(&mut rt, "tema");
    let seq = rt.state.search_seq;
    deliver(&mut rt, Ev::Local { seq, cards: Vec::new() });
    press(&mut rt, Key::Enter, Mods::default());
    assert_theme(&mut rt, true);
}

/// The demo on its inbox, [`TOP`] open.
pub fn inbox() -> Runtime<App> {
    runtime(scene_inbox)
}

/// `ev` from the engine, handled in the next frame.
pub fn deliver(rt: &mut Runtime<App>, ev: Ev) {
    rt.state.engine.emit(ev);
    rt.frame(TICK);
}

/// Jira answers the board's ask for the demo project's boards: it has none, so the board shows
/// by status (till then, the columns are on their way).
pub fn no_boards(rt: &mut Runtime<App>) {
    let epoch = rt.state.engine.boards_epoch();
    deliver(rt, Ev::ProjectBoards { project: "PAG".into(), boards: Ok(Vec::new()), statuses: Vec::new(), epoch, read_at: std::time::Instant::now(), complete: true });
}

/// The opacity `key` is drawn at (its ancestors' included), if on screen.
pub fn drawn(rt: &Runtime<App>, key: &str) -> Option<f32> {
    rt.elements().iter().find(|e| e.key.as_deref() == Some(key) && !e.exiting).map(|e| e.opacity)
}

/// Lets `secs` go by with the window left alone, as a parked window lives: a frame only when it
/// asked to be woken (a timer, a looping animation), the wall clock moving with the window's.
/// The number of frames drawn.
pub fn left_alone(rt: &mut Runtime<App>, secs: f64) -> usize {
    let (start, wall) = (rt.state.now, testing::clock());
    let end = start + secs;
    let mut frames = 0;
    while let Some(due) = rt.wake_deadline().filter(|due| *due <= end) {
        let at = due.max(rt.state.now);
        testing::set_clock(wall + ((at - start) * 1000.0).round() as i64);
        rt.frame(at - rt.state.now);
        frames += 1;
        assert!(frames < 10_000, "never left alone");
    }
    testing::set_clock(wall + (secs * 1000.0).round() as i64);
    frames
}

/// Lets `secs` go by on the window's clock, in one frame.
pub fn advance(rt: &mut Runtime<App>, secs: f64) {
    rt.frame(secs);
}

pub fn press(rt: &mut Runtime<App>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    rt.frame(TICK);
}

pub fn typed(rt: &mut Runtime<App>, s: &str) {
    for c in s.chars() {
        press(rt, Key::Text(c.to_string()), Mods::default());
    }
}

/// Ctrl (Cmd on macOS) held.
pub fn ctrl() -> Mods {
    Mods { cmd: true, ctrl: true, ..Mods::default() }
}

/// Ctrl K, then `text` typed into the palette.
pub fn palette(rt: &mut Runtime<App>, text: &str) {
    press(rt, Key::Command('k'), ctrl());
    typed(rt, text);
}

/// Opens `key` as a person does: typed into the palette, Enter.
pub fn open_by_palette(rt: &mut Runtime<App>, key: &str) {
    palette(rt, key);
    press(rt, Key::Enter, Mods::default());
}

/// Opens list `view` by its digit.
pub fn go_to(rt: &mut Runtime<App>, view: &str) {
    let n = rt.state.views.iter().position(|v| v.id == view).unwrap_or_else(|| panic!("no view {view}")) + 1;
    typed(rt, &n.to_string());
    assert_eq!(rt.state.current, view);
}

/// Selects `key` anew, as a click on it does, whatever was selected.
pub fn reselect(rt: &mut Runtime<App>, key: &str) {
    rt.state.selected = None;
    rt.state.select(key, false, &mut Tx::default());
}

/// Jira's answer to a status or assignee change of `key` (`Err`: refused, with why).
pub fn changed(key: &str, result: Result<(), &str>) -> Ev {
    Ev::Changed { key: key.into(), change: Change::Card, what: String::new(), result: result.map_err(Into::into) }
}

/// A reading of `d` asked for under `key` (an old key, say).
pub fn answer(key: &str, d: Detail, cached: bool, need: Need) -> Ev {
    Ev::Detail { key: key.into(), detail: Ok(Box::new(d)), cached, need, read: None }
}

/// Jira's reading of `d`, asked for to show it.
pub fn from_jira(d: Detail) -> Ev {
    let key = d.card.key.clone();
    answer(&key, d, false, Need::Show)
}

/// The cache's copy of `d`.
pub fn from_cache(d: Detail) -> Ev {
    let key = d.card.key.clone();
    answer(&key, d, true, Need::Show)
}

/// Jira's reading of `d` after change `id` of ours (0: no change, a comment).
pub fn refetch(d: Detail, id: u64) -> Ev {
    let key = d.card.key.clone();
    answer(&key, d, false, Need::Refetch(id))
}

/// The refetch of `key` after change `id` failed.
pub fn refetch_failed(key: &str, id: u64) -> Ev {
    Ev::Detail { key: key.into(), detail: Err("rede".into()), cached: false, need: Need::Refetch(id), read: None }
}

/// Jira's answer to request `req` of list `id`, for the query the list runs now, handled.
pub fn list_answer(rt: &mut Runtime<App>, id: &str, req: u64, cards: Vec<Card>) {
    let jql = rt.state.view(id).map(|v| v.jql.clone()).unwrap_or_default();
    deliver(rt, Ev::List { id: id.into(), jql, req, cards: Ok(cards), projects: None });
}

/// "Meus cards" as last asked, with `key` as `f` shapes it.
pub fn mine_with(rt: &Runtime<App>, key: &str, f: impl Fn(&mut Card)) -> Vec<Card> {
    let mut cards = rt.state.lists["mine"].cards.clone();
    cards.iter_mut().filter(|c| c.key == key).for_each(f);
    cards
}

/// The detail the window has of `key`.
pub fn detail(rt: &Runtime<App>, key: &str) -> Detail {
    rt.state.details.get(key).cloned().unwrap_or_else(|| panic!("no detail of {key}"))
}

/// Jira's reading of `key` at another status (same name, another id).
fn moved_elsewhere(rt: &mut Runtime<App>, key: &str) {
    let mut d = detail(rt, key);
    d.card.status.id = "elsewhere".into();
    d.card.updated_ms += 1;
    deliver(rt, from_jira(d));
}

/// The card shown as `key`, as the window has it.
pub fn shown(rt: &Runtime<App>, key: &str) -> Card {
    rt.state.card(key).cloned().unwrap_or_else(|| panic!("no card {key}"))
}

pub fn assignee(rt: &Runtime<App>, key: &str) -> Option<User> {
    rt.state.card(key).and_then(|c| c.assignee.clone())
}

pub fn status_name(rt: &Runtime<App>, key: &str) -> Option<String> {
    rt.state.card(key).map(|c| c.status.name.clone())
}

/// Every copy of `key` in the lists.
pub fn card_in_lists(rt: &Runtime<App>, key: &str) -> Vec<Card> {
    rt.state.lists.values().flat_map(|l| l.cards.iter()).filter(|c| c.key == key).cloned().collect()
}

/// The keys of "Abertos aqui", latest opening first.
pub fn seen_keys(rt: &Runtime<App>) -> Vec<String> {
    rt.state.seen.iter().map(|c| c.key.clone()).collect()
}

/// [`TOP`] unassigned by the person and Jira's yes to it: the number of that change, pending
/// until its refetch.
pub fn unassigned_confirmed(rt: &mut Runtime<App>) -> u64 {
    rt.state.assign(None);
    deliver(rt, changed(TOP, Ok(())));
    rt.state.pending_change(TOP).expect("pending")
}

/// The selected card moved to status `name` (id `t-<name>`) by the person, and Jira's yes to it.
pub fn moved_confirmed(rt: &mut Runtime<App>, name: &str) -> u64 {
    let to = Status { id: format!("t-{name}"), name: name.into(), category: Category::InProgress };
    rt.state.transition(&Transition { id: "31".into(), name: format!("Para {name}"), to });
    let key = rt.state.selected.clone().expect("a card selected");
    deliver(rt, changed(&key, Ok(())));
    rt.state.pending_change(&key).expect("pending")
}

/// A board of no columns, numbered `id`.
pub fn board(id: u64) -> Board {
    Board { id, name: "Pagamentos".into(), columns: Vec::new(), ..Default::default() }
}

/// What the toast on screen says, if any.
pub fn toast(rt: &Runtime<App>) -> Option<String> {
    rt.state.toast.as_ref().map(|t| t.text.clone())
}

/// The toast on screen, and whether it tells of a failure.
pub fn notice(rt: &Runtime<App>) -> Option<(String, bool)> {
    rt.state.toast.as_ref().map(|t| (t.text.clone(), t.error))
}

/// A toast of `text`, a failure if `error`, as [`notice`] reads it.
pub fn said(text: &str, error: bool) -> Option<(String, bool)> {
    Some((text.into(), error))
}
