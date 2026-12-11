//! The window: sign-in, or the three panes (lists, cards, the open card) with the palette, help
//! and toasts above them.

mod board;
mod capture;
mod fields;
mod context;
mod detail;
mod edit;
mod list;
mod overlays;
pub(crate) mod pending;
mod pr;
mod signin;
mod themes;
mod update;

use rune::{Cx, El, col, row, text};
use rune_kit::shell::{PaneMotion, Sidebar, SidebarHeader, SidebarRow, SidebarToggle, SplitView, TOOLBAR_HEIGHT, Toolbar};
use rune_kit::{ControlSize, Keybind, SegmentedControl};

use crate::state::{ALL_WORK, App, MY_WORK, Target, ViewKind};
use crate::theme::{self, Look};

/// The open card's panel beside the board, at its narrowest and widest.
const BOARD_DETAIL_W: (f32, f32) = (320.0, 560.0);
/// The least the board keeps beside that panel: its header's title, switch and tools.
const BOARD_MIN_W: f32 = 400.0;

pub const EDIT_INPUT: &str = edit::INPUT;

const COMMAND: &str = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl" };

/// The first Unix second after `now` at which a time the window shows says something else
/// ("atualizado agora" turning "há 1 min"): the header's note, the list's rows, the open card's
/// stamp, comments, due date and development, the open pull request. `poll` wakes the window
/// then, as nothing else would redraw it.
pub fn labels_change_at(s: &App, now: i64) -> Option<i64> {
    use jbb_core::time::relative_changes_at as changes;

    let mut at: Vec<Option<i64>> = Vec::new();
    if let crate::state::Note::Fresh(ms) = s.shown().note() {
        at.push(changes(ms.div_euclid(1000), now));
    }
    let cards = s.cards();
    for row in &s.rows {
        if let crate::state::Row::Card(i) = row
            && let Some(c) = cards.get(*i)
        {
            at.push(changes(s.display_card(c).updated(), now));
        }
    }
    if let Some(key) = s.selected.as_deref() {
        let d = s.details.get(key);
        if let Some(c) = s.card(key).or(d.map(|d| &d.card)) {
            at.extend([changes(c.created(), now), changes(c.updated(), now)]);
            let development = s.development.get(crate::state::Development::lookup_key(c));
            if let Some(Some(Ok(summary))) = development.map(|p| &p.jira) {
                at.push(summary.last_commit.and_then(|t| changes(t, now)));
            }
            let items = development.into_iter().flat_map(|p| p.items.values()).filter_map(|r| r.answer.as_ref()?.as_ref().ok());
            at.extend(items.flat_map(|x| &x.items).map(|item| item.updated.and_then(|t| changes(t, now))));
        }
        if let Some(d) = d {
            at.extend(d.comments.iter().map(|cm| changes(cm.created(), now)));
            at.push(d.due.as_deref().and_then(|due| detail::due_changes_at(due, now)));
        }
    }
    if let Some(Some(Ok(v))) = s.pr.as_ref().map(|p| &p.view) {
        at.extend([v.created_at, v.updated_at, v.merged_at].into_iter().map(|t| t.and_then(|t| changes(t, now))));
    }
    at.into_iter().flatten().min()
}

fn show_shortcuts(s: &App) -> bool {
    s.shortcuts_visible && !s.composer.focused && s.menu.is_none() && s.palette.is_none() && !s.help && s.themes_screen.is_none() && s.pr.is_none() && !s.capture_open() && !s.fields_open() && s.board_choice.is_none()
}

fn hint(l: &Look, keys: &[&str], label: &str) -> El {
    row().gap(5.0).center_y().shrink().min_w(0.0)
        .child(Keybind::new(keys).build(&l.k))
        .child(text(label.to_owned()).font(l.k.ty.small).color(l.k.c.text_muted).wrap().shrink().min_w(0.0))
}

fn hints(l: &Look, shortcuts: &[(&[&str], &str)]) -> El {
    row().w_full().gap(8.0).center_y().flex_wrap()
        .children(shortcuts.iter().map(|&(keys, label)| hint(l, keys, label).key(label)))
}

pub fn view(s: &App, cx: &mut Cx<App>) -> El {
    s.drawing_offer.set(None); // set again below if the status menu offers a choice
    // Owned for the frame: the list's rows and the composer's button keep it past it.
    let look = s.look(s.dark_now(cx.system_dark()));
    let l = &*look;
    let k = &l.k;
    // The app draws the titlebar (`main`): the window's buttons over it take the theme's ink.
    cx.caption_color(k.c.text_base);
    // Without the toolbar, a band of its height at the top moves the window.
    let framed = |content: El| col().key("framed").w_full().h_full().fill(k.c.bg_base)
        .child(row().key("drag-band").w_full().h(TOOLBAR_HEIGHT).window_drag().center_y()
            .child(rune::el().grow(1.0)).children(update::button(s, l))
            .child(rune::el().w(cx.chrome_insets().trailing + 12.0)))
        .child(content.grow(1.0));
    if let Some(form) = &s.signin {
        // Toasts too: a filters write of the account just left can still fail, and say so.
        let mut layer = Vec::new();
        overlays::toast(s, l, &mut layer);
        return rune_kit::root(framed(signin::view(form, l, s.shortcuts_visible)).on_key_preview(crate::shell::on_key_preview), layer);
    }
    if s.cfg.is_none() {
        // The saved credentials are still being read (a few milliseconds): an empty canvas.
        return rune_kit::root(framed(col().key("starting").w_full()), Vec::new());
    }
    let mut layer: Vec<El> = Vec::new();
    let reveal = show_shortcuts(s);
    let main = if s.on_board() {
        // The open card beside the board, in a panel of its own that slides in.
        // Under half the room, and never all of it, so the board stays in sight.
        let room = cx.layout_size("panes").map_or(1088.0, |[w, _]| w);
        let width = (room * 0.45).clamp(BOARD_DETAIL_W.0.min(room * 0.6), BOARD_DETAIL_W.1);
        // Too little room left for the board beside it: the panel takes the board's place until
        // closed (the keyboard too: see `main::on_key`).
        let open = s.board_detail && s.selected.is_some();
        let covered = open && room - width < BOARD_MIN_W;
        s.board_covered.set(covered);
        let side = open.then(|| {
            let panel = if covered { col().w_full() } else { col().w(width) };
            panel
                .key("board-detail")
                .h_full()
                .min_h(0.0)
                .fill(l.paper)
                .border_sides([0.0, 0.0, 0.0, 1.0], k.c.border_weak)
                .transition(rune::Transition::offset(48.0, 0.0).combined(rune::Transition::opacity()))
                .child(
                    row().key("board-detail-bar").w_full().h(40.0).px(10.0).gap(6.0).center_y().fill(l.paper).child(rune::el().grow(1.0)).children(reveal.then(|| Keybind::new(&["Esc"]).build(k))).child(
                        rune_kit::IconButton::new(&theme::CLOSE)
                            .variant(rune_kit::IconButtonVariant::GhostMuted)
                            .control_size(ControlSize::Small)
                            .help("Fechar (Esc)")
                            .on_press_tx(|s: &mut App, tx| s.close_board_detail(tx))
                            .build(k)
                            .key("board-detail-close"),
                    ),
                )
                .child(detail::pane(s, &look, &mut layer))
        });
        let board = (!covered).then(|| board::pane(s, l, cx, &mut layer));
        row().key("panes").w_full().grow(1.0).min_h(0.0).children(board).children(side)
    } else {
        row().key("panes").w_full().grow(1.0).min_h(0.0).child(list::pane(s, &look, &mut layer)).child(detail::pane(s, &look, &mut layer))
    };
    let global = reveal.then(|| {
        hints(l, &[
            (&[COMMAND, "N"], "Novo card"),
            (&[COMMAND, "Shift", "B"], if s.sidebar.is_open() { "Ocultar listas" } else { "Mostrar listas" }),
            (&["/"], "Buscar"),
            (&[":"], "Buscar por JQL"),
            (&["T"], "Alternar tema"),
            (&["?"], "Ver todos os atalhos"),
        ])
        .key("global-shortcuts")
        .px(12.0)
        .py(6.0)
        .fill(k.c.layer_01)
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_weak)
    });
    let main = col().key("main").w_full().h_full().min_w(0.0).min_h(0.0).children(global).child(main);
    let search = row()
        .key("open-search")
        .h(28.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.md)
        .border(1.0, k.c.border_weak)
        .fill(k.c.layer_01)
        .hover_fill(k.c.hover)
        .cursor(rune::Cursor::Pointer)
        .role("button")
        .label("Buscar cards")
        .on_press(|s: &mut App| s.open_palette(""))
        .child(rune::icon(&theme::SEARCH, 14.0).color(k.c.icon_muted))
        .child(text("Buscar cards, listas, ações").font(k.ty.small).color(k.c.text_faint))
        .child(Keybind::new(&[COMMAND, "K"]).build(k));
    // The window's own buttons (minimize, maximize, close) over the toolbar's band: kept clear of.
    let insets = cx.chrome_insets();
    let mut toolbar = Toolbar::new().trailing(search);
    if let Some(update) = update::button(s, l) {
        toolbar = toolbar.trailing(update);
    }
    let toolbar = toolbar.trailing(rune::el().key("window-controls").w(insets.trailing));
    let body = SplitView::new(main)
        .sidebar(&s.sidebar, |s: &mut App| &mut s.sidebar, sidebar(s, l))
        .toolbar(toolbar)
        .titlebar_inset(cx.titlebar_inset().max(insets.leading))
        .flat_main(true)
        .sidebar_padding(10.0, 8.0)
        .sidebar_toggle(SidebarToggle::new().size(ControlSize::Regular).in_header().labels("Mostrar listas", "Ocultar listas"))
        .pane_motion(PaneMotion::new().spring(rune::Spring::new(0.28, 0.0)))
        .reduced_motion(cx.is_reduced_motion())
        .build(k);
    overlays::help(s, l, &mut layer);
    themes::view(s, l, cx.system_dark(), &mut layer);
    board::choice(s, l, &mut layer);
    // The form's fields scroll within what the window has room for (as last laid out).
    let room = cx.layout_size("panes").map_or(840.0, |[_, h]| h);
    pr::view(s, l, room, &mut layer);
    capture::view(s, l, room, &mut layer);
    fields::view(s, l, room, &mut layer);
    overlays::delete(s, l, &mut layer);
    context::menu(s, l, cx, &mut layer);
    overlays::palette(s, l, &mut layer);
    overlays::toast(s, l, &mut layer);
    // Keys already on their way when an event closed a menu act as nothing, before Rune's own
    // handling (Space on the trigger focus went back to, Tab) gets them.
    rune_kit::root(body.fill(k.c.bg_base).on_key_preview(crate::shell::on_key_preview), layer)
}

fn work_scope(s: &App, l: &Look) -> Option<El> {
    (s.current_section() == MY_WORK).then(|| {
        SegmentedControl::new(&["Meus cards", "Todos"], Some(usize::from(s.current == ALL_WORK)))
            .help(0, "Ver os cards atribuídos a mim")
            .help(1, "Incluir todos os responsáveis e os cards sem responsável")
            .label("Responsáveis em Meu trabalho")
            .fit()
            .on_pick(|s: &mut App, i, tx| {
                let id = if i == 1 { ALL_WORK } else { MY_WORK };
                if s.current_section() == MY_WORK && s.current != id {
                    s.open_view(id, tx);
                }
            })
            .build(&l.k)
            .key("work-scope")
    })
}

fn sidebar(s: &App, l: &Look) -> El {
    let k = &l.k;
    let reveal = show_shortcuts(s);
    let shown = |id: &str| (s.current_section() == id).then_some(s.current.as_str());
    // The open list's row waits as its pane says it does ("carregando", "atualizando").
    let open_waiting = matches!(s.shown().note(), crate::state::Note::Loading | crate::state::Note::Refreshing);
    let entry = |index: usize, id: &str, icon: &'static rune::Icon, title: &str, count: Option<usize>| {
        let id_owned = id.to_owned();
        let mut r = SidebarRow::new(title.to_owned()).icon(icon).height(30.0).selected(shown(id).is_some()).on_select(move |s: &mut App, tx| s.open_view(&id_owned, tx));
        if let Some(n) = count.filter(|n| *n > 0) {
            r = r.detail(n.to_string());
        }
        let loading = s.lists.get(shown(id).unwrap_or(id)).is_some_and(|x| x.loading) || (shown(id).is_some() && open_waiting);
        let shortcut = reveal && index < 9;
        if loading || shortcut {
            let trailing = row().gap(6.0).center_y()
                .children(loading.then(|| rune_kit::Loader::new().size(12.0).build(k).key(format!("nav-loading-{id}")).a11y_hidden()))
                .children(shortcut.then(|| Keybind::new(&[(index + 1).to_string()]).build(k).key(format!("list-shortcut-{id}"))));
            // The list's reading shows the frame it starts, beside its row as on the list.
            r = r.trailing(if loading { pending::sign_at_once(trailing) } else { trailing });
        }
        let target = id.to_owned();
        r.build(k).key(format!("nav-{id}")).on_secondary_press(move |s: &mut App, at, tx| s.open_context(Target::View(target.clone()), Some(at), tx))
    };
    let count = |id: &str| s.lists.get(shown(id).unwrap_or(id)).map(|l| l.cards.len());
    let icon_for = |id: &str| -> &'static rune::Icon {
        match id {
            "inbox" => &theme::INBOX,
            "mine" => &theme::USER,
            "sprint" => &theme::SPRINT,
            "up-for-grabs" => &theme::HAND,
            "recent" => &theme::CLOCK,
            "watching" => &theme::EYE,
            "reported" => &theme::PEN,
            "done" => &theme::CHECKS,
            "seen" => &theme::CLOCK,
            _ => &theme::FUNNEL,
        }
    };
    let builtin: Vec<El> = s
        .views
        .iter()
        .enumerate()
        .filter(|(_, v)| matches!(v.kind, ViewKind::Inbox | ViewKind::Builtin | ViewKind::Seen))
        .map(|(index, v)| {
            // The inbox counts what asks for attention ("Agora" and "Em seguida").
            let n = match v.id.as_str() {
                "inbox" => Some(s.inbox.bands.now.len() + s.inbox.bands.next.len()),
                "mine" | "up-for-grabs" => count(&v.id),
                _ => None,
            };
            entry(index, &v.id, icon_for(&v.id), &v.title, n)
        })
        .collect();
    let filters: Vec<El> = s.views.iter().enumerate().filter(|(_, v)| v.kind == ViewKind::Filter).map(|(i, v)| entry(i, &v.id, &theme::FUNNEL, &v.title, None)).collect();
    let searches: Vec<El> = s.views.iter().enumerate().filter(|(_, v)| v.kind == ViewKind::Search).map(|(i, v)| entry(i, &v.id, &theme::SEARCH, &v.title, count(&v.id))).collect();
    let me = s.me.as_ref().map(|u| {
        row()
            .key("me")
            .w_full()
            .h(40.0)
            .px(8.0)
            .gap(8.0)
            .center_y()
            .child(theme::avatar(l, &u.account_id, &u.name, 22.0))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .child(text(u.name.clone()).font(k.ty.small_medium).color(k.c.text_base).truncate())
                    .child(text(s.cfg.as_ref().map(|c| c.base_url().trim_start_matches("https://").to_owned()).unwrap_or_default()).font(k.ty.small).color(k.c.text_faint).truncate()),
            )
            .child(
                rune_kit::IconButton::new(&theme::PALETTE)
                    .variant(rune_kit::IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .help("Temas")
                    .on_press(|s: &mut App| s.open_themes())
                    .build(k)
                    .key("open-themes"),
            )
    });
    let section = |key: &'static str, title: &str, count: Option<usize>, rows: Vec<El>| {
        let collapsed = s.collapsed_sidebar_sections.contains(key);
        let mut header = SidebarHeader::new(title).collapsed(collapsed).on_toggle(move |s: &mut App, _| {
            if !s.collapsed_sidebar_sections.remove(key) {
                s.collapsed_sidebar_sections.insert(key);
            }
        });
        if let Some(n) = count {
            header = header.count(n);
        }
        let header = header.build(k).key(format!("{key}-header")).focusable(true).focus_ring(2.0, 1.0, k.c.border_focus);
        let header = match count {
            Some(n) => header.description(format!("{n} {}", if n == 1 { "filtro" } else { "filtros" })),
            None => header,
        };
        col().key(key).role("group").label(title.to_owned()).w_full().gap(2.0).motion(k.motion.disclosure)
            // Keep arrow-key selection within the view rows while giving this button a Tab stop.
            .child(row().key("section-heading").w_full().focus_group().child(header))
            .children(if collapsed { Vec::new() } else { rows })
    };
    let mut sb = Sidebar::new().label("Listas").inset(0.0).row_gap(1.0).header_padding(4.0, 8.0).child(section("sec-mine", "Para mim", None, builtin));
    if reveal {
        sb = sb.header(hints(l, &[(&["["], "Anterior"), (&["]"], "Próxima")]).key("sidebar-shortcuts"));
    }
    if !filters.is_empty() {
        sb = sb.child(section("sec-filters", "Filtros favoritos", Some(filters.len()), filters));
    }
    if !searches.is_empty() {
        sb = sb.child(section("sec-search", "Busca", None, searches));
    }
    if let Some(me) = me {
        sb = sb.footer(me);
    }
    sb.build(k)
}
