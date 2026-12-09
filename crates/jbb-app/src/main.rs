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
mod shell;
mod state;
#[cfg(test)]
mod testing;
mod theme;
mod ui;
mod updater;

use jbb_core::model::looks_like_key;
use jbb_core::ipc;
use rune::{AppSpec, Waker};

use crate::engine::{Engine, Ev};
use crate::shell::{on_key, poll};
use crate::state::App;

/// Wayland `app_id` and X11 `WM_CLASS`; also the name of the `.desktop` entry.
const APP_ID: &str = "jira-but-bearable";

/// The first of `args` (the program's, past its name) that reads as a card's key, in capitals.
fn key_in(args: impl Iterator<Item = String>) -> Option<String> {
    args.map(|a| a.trim().to_uppercase()).find(|a| looks_like_key(a))
}

fn key_arg() -> Option<String> {
    key_in(std::env::args().skip(1))
}

fn init() -> App {
    // The credentials are read on a worker; `Ev::Loaded` brings them.
    let mut app = App::new(Engine::start());
    app.pending_open = key_arg();
    app.engine.send(engine::Cmd::LoadThemes { seq: 0 });
    app.engine.send(engine::Cmd::LoadBoardPrefs);
    app
}

fn setup(s: &mut App, waker: Waker) {
    if let Some(error) = updater::previous_error() {
        s.toast(error, true);
    }
    s.updater.start(waker.clone());
    s.engine.set_waker(waker);
    let engine = s.engine.clone();
    // Lets `jbb KEY` and the MCP server open cards here. Fails only when another window listens.
    // Probing for that window can take a moment, so it never runs on the UI thread.
    let _ = std::thread::Builder::new().name("jbb-ipc-start".into()).spawn(move || {
        let _ = ipc::listen(move |m| engine.emit(Ev::External(m)));
    });
}

fn main() {
    if updater::helper() {
        return;
    }
    // A second `jbb KEY` hands the key to the window that's already open and leaves.
    if let Some(key) = key_arg()
        && ipc::send(&ipc::Message::Open(key)).is_ok()
    {
        return;
    }
    if updater::startup() {
        return;
    }
    // The desktop matches the window to `jira-but-bearable.desktop` by this id: without it, GNOME
    // on Wayland can't track the window for Alt+Tab and activation.
    rune::set_app_id(APP_ID);
    let spec = AppSpec::<App> {
        min_size: Some((760.0, 480.0)),
        scenes: &[
            ("demo", shell::scene_demo),
            ("inbox", shell::scene_inbox),
            ("light", shell::scene_light),
            ("palette", shell::scene_palette),
            ("menu", shell::scene_menu),
            ("bulk", shell::scene_bulk),
            ("context", shell::scene_context),
            ("pr", shell::scene_pr),
            ("pr-checks", shell::scene_pr_checks),
            ("pr-files", shell::scene_pr_files),
            ("help", shell::scene_help),
            ("capture", shell::scene_capture),
            ("fields", shell::scene_fields),
            ("filter", shell::scene_filter),
            ("board", shell::scene_board),
            ("board-lanes", shell::scene_board_lanes),
            ("epic", shell::scene_epic),
            ("epic-menu", shell::scene_epic_menu),
            ("signin", shell::scene_signin),
            ("themes", shell::scene_themes),
            ("theme-draft", shell::scene_theme_draft),
            ("update", shell::scene_update),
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
    rune::fast_exit(updater::after_window);
    rune::App::new(spec)
        .titlebar(rune::Titlebar::new(rune_kit::shell::TOOLBAR_HEIGHT))
        .on_modifiers(shell::on_modifiers)
        .on_frame_drawn(|rt| {
            rt.state.frame_drawn();
            if !rt.state.updater.first_frame.replace(true) { rt.state.engine.wake(); }
        })
        .on_close_request(|s: &mut App, tx| {
            if matches!(s.updater.status, updater::Status::Installing) {
                s.toast("Aguarde o término da instalação para fechar.".into(), false);
                return rune::CloseResponse::Defer;
            }
            s.now = tx.clock(); // no poll may have run for a while: a warning gets its full time
            match shell::may_close(s) {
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

    #[test]
    fn the_first_argument_that_reads_as_a_key_opens() {
        let args = |a: &[&str]| key_in(a.iter().map(|s| (*s).to_owned()));
        assert_eq!(args(&["--snap", "out.png", " pag-12 "]).as_deref(), Some("PAG-12"));
        assert_eq!(args(&["pag-12", "OPS-3"]).as_deref(), Some("PAG-12"), "the first one");
        assert_eq!(args(&["--scene", "demo"]), None);
        assert_eq!(args(&[]), None);
    }
}
