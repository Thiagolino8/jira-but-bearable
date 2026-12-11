//! The board: the open list's cards in columns (the Jira board's, by status or by category),
//! optionally in swimlanes; a card carried to another column moves there in Jira.

use jbb_core::model::Card;
use rune::{Cx, El, ScrollSpec, Transition, col, el, icon, memo, row, text};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Loader, Menu, MenuItem, ScrollBar, SegmentedControl};

use super::{list, pending};
use crate::filters::{Dim, Key};
use crate::kanban::{Col, Columns, Lane, Lanes, Layout};
use crate::state::{App, BOARD_PAD, BoardCatalog, CardSync, Menu as Open, Shown, ShownColumns, Sync, Target};
use crate::theme::{self, Look};

pub const COL_W: f32 = 280.0;
const FOLDED_W: f32 = 48.0;
const GAP: f32 = 12.0;
/// People shown as quick filters over the board, at most.
const FACES: usize = 8;
/// A face's avatar, across, and the room around it for the ring of a face picked.
const FACE: f32 = 26.0;
const FACE_PAD: f32 = 2.0;

pub fn pane(s: &App, l: &Look, cx: &Cx<App>, layer: &mut Vec<El>) -> El {
    let k = &l.k;
    let lay = s.board_layout();
    // While a card is carried: where the board and each column are (as last laid out).
    if s.dragging.is_some() {
        s.board_rect.set(cx.window_layout("board-scroll"));
        *s.col_spans.borrow_mut() = lay.cols.iter().filter_map(|c| cx.window_layout(&format!("kcol-{}", c.id)).map(|[x, _, w, _]| (c.id.clone(), x, x + w))).collect();
    }
    // Every waiting sign below reads this one value: they never tell different stories.
    let shown = s.shown();
    // Nothing read yet, or the Jira board's columns on their way: the skeleton of a board stands
    // in (not columns by status, swapped for the board's once they arrive). What's shown read
    // again stays, faded.
    let body = if shown.skeleton() {
        skeleton(s, &shown, &lay, l)
    } else if lay.cols.is_empty() || shown.failed() || (s.cards().is_empty() && lay.board.is_none()) {
        empty(s, l)
    } else {
        board(s, &shown, &lay, l).opacity(if shown.faded() { pending::STALE } else { 1.0 }).transition(Transition::opacity())
    };
    // The card carried, over everything (the columns' viewports would clip it in place), held
    // where the pointer took it, whatever scrolls under it.
    if let Some(g) = s.dragging.as_ref().filter(|g| g.lifted)
        && let Some(c) = s.cards().iter().find(|c| c.key == g.key)
        && let Some([x, y, w, _]) = cx.window_layout(&format!("bcard-{}", g.key))
    {
        let [gx, gy] = s.drag_grab.get().unwrap_or([g.at[0] - g.dx - x, g.at[1] - g.dy - y]);
        s.drag_grab.set(Some([gx, gy]));
        layer.push(
            face(&s.display_card(c), true, s.card_sync(&c.key), s.kanban.compact, false, l)
                .key("board-carried")
                .absolute(g.at[0] - gx, g.at[1] - gy)
                .w(w)
                .scale(1.03)
                .shadow(14.0, 32.0, rune::oklcha(0.0, 0.0, 0.0, if l.dark { 0.5 } else { 0.22 }))
                .cursor(rune::Cursor::Grabbing)
                .a11y_hidden(),
        );
    }
    pending::leaves_at_once(col().key("board-pane"))
        .grow(1.0)
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(k.c.bg_base)
        .child(header(s, &shown, &lay, l, layer))
        .child(pending::sweep(l, "board-sweep", shown.refreshing(), "Atualizando o quadro"))
        .child(pending::of_list("board-body", &s.current, s.opening(), body))
}

/// The switch between the list and the board, above both.
pub fn switch(s: &App, l: &Look) -> El {
    let on = s.on_board();
    SegmentedControl::new(&["Lista", "Quadro"], Some(usize::from(on)))
        .icon(0, &theme::LIST)
        .icon(1, &theme::BOARD)
        .help(0, "Ver como lista (V)")
        .help(1, "Ver como quadro (V)")
        .label("Visualização")
        .fit()
        .on_pick(move |s: &mut App, i, tx| {
            if (i == 1) != s.on_board() {
                s.toggle_board(tx);
            }
        })
        .build(&l.k)
        .key("view-switch")
}

fn header(s: &App, shown: &Shown, lay: &Layout, l: &Look, layer: &mut Vec<El>) -> El {
    let k = &l.k;
    let view = s.view(&s.current);
    let total = s.cards().len();
    let on_board: usize = lay.cols.iter().map(|c| c.count).sum();
    // Not read yet: how many isn't known, not zero. No columns yet to count the cards in: the
    // list's.
    let count = if !shown.count_known() {
        pending::bone(l, 9.0, 0).w(18.0)
    } else {
        let columns_waiting = shown.columns == Some(ShownColumns::Waiting);
        text(if on_board == total || columns_waiting { total.to_string() } else { format!("{on_board} de {total}") }).font(l.mono(11.0)).color(k.c.text_faint)
    }
    .key("board-count");
    let status = list::status_note(shown, l, "board-status", s.wall_secs());
    let top = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(text(view.map_or(String::new(), |v| v.title.clone())).font(k.ty.body_medium).color(k.c.text_strong).truncate().shrink().min_w(60.0))
        .child(count)
        .child(board_picker(s, lay, l, layer))
        .child(el().grow(1.0))
        .child(switch(s, l));
    // People and hidden count give way (faded at the edge) so the tools stay in reach.
    let mut who = row().gap(10.0).center_y().shrink().min_w(0.0).clip_fade(0.0, 0.0, 16.0, 0.0).child(faces(s, l));
    if lay.hidden > 0 {
        let n = lay.hidden;
        who = who.child(
            row()
                .key("board-hidden")
                .gap(4.0)
                .center_y()
                .cursor(rune::Cursor::Pointer)
                .role("button")
                .label(if n == 1 { "1 concluído antigo escondido. Mostrar".to_owned() } else { format!("{n} concluídos antigos escondidos. Mostrar") })
                .on_press(|s: &mut App| s.toggle_hide_old_done())
                .child(text(format!("{n} {} há mais de {} dias", if n == 1 { "concluído" } else { "concluídos" }, crate::kanban::OLD_DONE_DAYS)).font(k.ty.small).color(k.c.text_faint))
                .child(text("Mostrar").font(k.ty.small_medium).color(l.accent)),
        );
    }
    // Without the board's columns: on their way, or the board picked out of reach (shown by
    // status, read again now and then). A project with no board shows by status, unremarked.
    let board_notice = shown.notice().map(|(words, reading)| {
        if reading { pending::note(l, "board-notice", words) } else { text(words).font(k.ty.small).color(k.c.text_muted).truncate().shrink().min_w(0.0).key("board-notice") }
    });
    // As tall as the faces, with them or not yet: the columns don't move down when they come.
    let under = row()
        .w_full()
        .min_h(FACE + 2.0 * FACE_PAD)
        .gap(10.0)
        .center_y()
        .children(super::work_scope(s, l))
        .child(who)
        .child(el().grow(1.0))
        .child(status)
        .children(board_notice)
        .child(columns_menu(s, lay, l, layer))
        .child(lanes_menu(s, l, layer))
        .child(auto_menu(s, l, layer))
        .child(list::filter_menu(s, l, layer));
    let shortcuts = super::show_shortcuts(s).then(|| {
        let mut shortcuts: Vec<(&[&str], &str)> = vec![
            (&["H / ←", "L / →"], "Mudar de coluna"),
            (&["K / ↑", "J / ↓"], "Selecionar card"),
            (&["V"], "Ver lista"),
            (&["F"], "Filtrar"),
            (&["R"], "Recarregar"),
            (&["G"], "Alternar colunas"),
            (&["W"], "Alternar raias"),
            (&["D"], "Cards compactos"),
        ];
        if s.selected.is_some() {
            shortcuts.extend_from_slice(&[
                (&["Shift", "H / ←", "L / →"], "Mover card"),
                (&["X"], "Dobrar coluna"),
                (&["Enter / Espaço"], "Abrir card"),
            ]);
            if !s.board_detail {
                shortcuts.extend_from_slice(&[(&["S"], "Mudar status"), (&["A"], "Mudar responsável"), (&["C"], "Comentar")]);
            }
        }
        super::hints(l, &shortcuts).key("board-shortcuts")
    });
    col().key("board-header").w_full().px(20.0).pt(14.0).pb(12.0).gap(10.0).child(top).child(under).children(shortcuts).children(list::active_filters(s, l))
}

fn board_picker(s: &App, lay: &Layout, l: &Look, layer: &mut Vec<El>) -> El {
    let k = &l.k;
    let picked = s.view_prefs().picked;
    let open = s.menu == Some(Open::BoardPicker);
    let boards = s.board_catalog.boards();
    let name = match picked {
        Some(id) => boards.iter().find(|b| b.id == id).map(|b| b.name.clone()).or_else(|| s.list_board().map(|b| b.name.clone())).unwrap_or_else(|| format!("Board #{id}")),
        None => lay.board.as_ref().map_or_else(|| "Board do Jira".to_owned(), |(_, name)| name.clone()),
    };
    let trigger = row()
        .key("board-picker")
        .h(28.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .shrink()
        .min_w(0.0)
        .radius(k.radius.md)
        .fill(k.c.layer_02)
        .cursor(rune::Cursor::Pointer)
        .role("button")
        .label(format!("Selecionar board do Jira · {name}"))
        .on_press(|s: &mut App| s.open_menu(Open::BoardPicker))
        .child(icon(&theme::BOARD, 14.0).color(k.c.icon_muted))
        .child(text(name).font(k.ty.small_medium).color(k.c.text_muted).truncate().shrink().min_w(0.0).max_w(180.0))
        .child(icon(&theme::CHEVRON_DOWN, 12.0).color(k.c.icon_muted));
    let mut menu = Menu::new("board-picker-menu")
        .trigger(trigger)
        .open(open)
        .on_close(|s: &mut App| s.menu = None)
        .label("Board do Jira")
        .min_width(260.0);
    if open {
        menu = menu.item(MenuItem::new("Automático").key("board-pick-auto").checked(picked.is_none()).on_select(|s: &mut App| {
            s.pick_automatic_board();
            s.menu = None;
        }));
        menu = menu.separator();
        // The boards last read stay to pick from while they're read again (or failed to be).
        match &s.board_catalog {
            BoardCatalog::Idle | BoardCatalog::Loading(_) => {
                let words = if boards.is_empty() { "Carregando boards…" } else { "Atualizando boards…" };
                menu = menu.item(MenuItem::new(words).key("board-pick-loading").lead(Loader::new().size(12.0).build(k).a11y_hidden()).disabled(true));
            }
            BoardCatalog::Failed { error, .. } => {
                menu = menu.item(MenuItem::new("Tentar carregar os boards de novo").description(error.clone()).on_select(|s: &mut App| s.ask_board_catalog()));
            }
            BoardCatalog::Ready { .. } if boards.is_empty() => menu = menu.item(MenuItem::new("Nenhum board disponível").disabled(true)),
            BoardCatalog::Ready { .. } => {}
        }
        for b in boards {
            let id = b.id;
            menu = menu.item(MenuItem::new(b.name.clone()).key(format!("board-pick-{id}")).badge(format!("#{id}")).checked(picked == Some(id)).on_select(move |s: &mut App| {
                s.pick_board(id);
                s.menu = None;
            }));
        }
    }
    menu.build(k, layer)
}

/// The people with cards on the board, as avatars: a press shows only theirs (with another,
/// theirs too).
fn faces(s: &App, l: &Look) -> El {
    let k = &l.k;
    let at = s.filter_at();
    let choices = s.filter_choices(Dim::Assignee);
    let any = choices.iter().any(|c| c.checked);
    let n = choices.len();
    let faces = choices.iter().take(FACES).cloned().map(|c| {
        let at = at.clone();
        let face = match &c.key {
            Key::Id(id) if !id.is_empty() => theme::avatar(l, id, &c.label, FACE),
            _ => row().size(FACE, FACE).center().child(theme::nobody(l, 22.0)),
        };
        let label = format!("{}: {} {}", c.label, c.count, if c.count == 1 { "card" } else { "cards" });
        row()
            .key(format!("face-{}", c.label))
            .padding(FACE_PAD)
            .radius(15.0)
            .border(2.0, if c.checked { l.accent } else { l.accent.alpha(0.0) })
            .opacity(if any && !c.checked { 0.45 } else { 1.0 })
            .cursor(rune::Cursor::Pointer)
            .role("checkbox")
            .checked(c.checked)
            .label(label.clone())
            .help(label)
            .on_press(move |s: &mut App| s.toggle_filter(&at, Dim::Assignee, &c))
            .child(face)
    });
    let more = (n > FACES).then(|| text(format!("+{}", n - FACES)).font(l.mono(11.0)).color(k.c.text_faint));
    row().key("board-faces").gap(2.0).center_y().children(faces).children(more)
}

fn columns_menu(s: &App, lay: &Layout, l: &Look, layer: &mut Vec<El>) -> El {
    let k = &l.k;
    let trigger = IconButton::new(&theme::COLUMNS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .help("Colunas (G)")
        .on_press(|s: &mut App| s.open_menu(Open::BoardColumns))
        .build(k)
        .key("board-columns");
    let current = s.view_prefs().columns;
    let mut menu = Menu::new("board-columns-menu")
        .trigger(trigger)
        .open(s.menu == Some(Open::BoardColumns))
        .on_close(|s: &mut App| s.menu = None)
        .label("Colunas do quadro")
        .min_width(260.0)
        .group_label("Colunas por");
    for c in Columns::ALL {
        menu = menu.item(MenuItem::new(c.label()).key(format!("board-cols-{c:?}")).checked(c == current).on_select(move |s: &mut App| {
            s.set_columns(c);
            s.menu = None;
        }));
    }
    let folded: Vec<&Col> = lay.cols.iter().filter(|c| s.folded(c)).collect();
    menu = menu.separator().item(MenuItem::new("Dobrar a coluna do card").key("board-fold").shortcut("X").disabled(s.selected.is_none()).on_select_tx(|s: &mut App, tx| {
        s.menu = None;
        s.fold_current(tx);
    }));
    for c in folded {
        let id = c.id.clone();
        menu = menu.item(MenuItem::new(format!("Abrir “{}”", c.title)).key(format!("board-unfold-{}", c.id)).badge(c.count.to_string()).on_select(move |s: &mut App| s.toggle_fold(&id)));
    }
    menu.build(k, layer)
}

fn lanes_menu(s: &App, l: &Look, layer: &mut Vec<El>) -> El {
    let k = &l.k;
    let current = s.view_prefs().lanes;
    let trigger = IconButton::new(&theme::LANES)
        .variant(if current == Lanes::None { IconButtonVariant::GhostMuted } else { IconButtonVariant::Ghost })
        .control_size(ControlSize::Small)
        .help("Raias (W)")
        .on_press(|s: &mut App| s.open_menu(Open::BoardLanes))
        .build(k)
        .key("board-lanes");
    let mut menu = Menu::new("board-lanes-menu").trigger(trigger).open(s.menu == Some(Open::BoardLanes)).on_close(|s: &mut App| s.menu = None).label("Raias do quadro").min_width(220.0).group_label("Raias por");
    for x in Lanes::ALL {
        menu = menu.item(MenuItem::new(x.label()).key(format!("board-lanes-{x:?}")).checked(x == current).on_select(move |s: &mut App| {
            s.set_lanes(x);
            s.menu = None;
        }));
    }
    menu.build(k, layer)
}

fn auto_menu(s: &App, l: &Look, layer: &mut Vec<El>) -> El {
    let k = &l.k;
    let p = &s.kanban;
    let trigger = IconButton::new(&theme::BOLT)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .help("Automações e exibição")
        .on_press(|s: &mut App| s.open_menu(Open::BoardAuto))
        .build(k)
        .key("board-auto");
    Menu::new("board-auto-menu")
        .trigger(trigger)
        .open(s.menu == Some(Open::BoardAuto))
        .on_close(|s: &mut App| s.menu = None)
        .label("Automações do quadro")
        .min_width(320.0)
        .group_label("Ao mover um card")
        .item(
            MenuItem::new("Assumir ao começar")
                .key("auto-take")
                .description("Levar um card sem responsável para “em andamento” o atribui a você")
                .checked(p.take_on_start)
                .on_select(|s: &mut App| s.toggle_take_on_start()),
        )
        .item(
            MenuItem::new("Avançar por etapas")
                .key("auto-walk")
                .description("Sem transição direta, passa pelas colunas do board no caminho")
                .checked(p.walk)
                .on_select(|s: &mut App| s.toggle_walk()),
        )
        .separator()
        .group_label("Exibição")
        .item(
            MenuItem::new("Esconder concluídos antigos")
                .key("auto-old-done")
                .description(format!("Concluídos parados há mais de {} dias saem do quadro", crate::kanban::OLD_DONE_DAYS))
                .checked(p.hide_old_done)
                .on_select(|s: &mut App| s.toggle_hide_old_done()),
        )
        .item(MenuItem::new("Cards compactos").key("auto-compact").shortcut("D").checked(p.compact).on_select(|s: &mut App| s.toggle_compact()))
        .build(k, layer)
}

// ---------------------------------------------------------------------------------------------
// The columns

fn board(s: &App, shown: &Shown, lay: &Layout, l: &Look) -> El {
    let k = &l.k;
    let lanes = s.view_prefs().lanes != Lanes::None;
    if !lanes {
        // Each column scrolls on its own, the row of them sideways.
        let cols = lay.cols.iter().enumerate().map(|(c, x)| {
            let cards = lay.lanes.first().map_or(&[][..], |ln| ln.cells[c].as_slice());
            column(s, lay, x, false, l, |w| if s.folded(x) { w } else { w.child(cell(s, shown, lay, x, cards, l).key(format!("kbody-{}", x.id)).grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).scroll_bar(k)) }).h_full()
        });
        return row()
            .key("board-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll_x()
            .child(row().key("board-cols").h_full().px(BOARD_PAD).pb(16.0).gap(GAP).children(cols));
    }
    // With lanes: the heads, then a band of cells per lane, all scrolling together.
    let heads = lay.cols.iter().map(|x| column(s, lay, x, false, l, |w| w));
    let bands = lay.lanes.iter().map(|ln| lane(s, shown, lay, ln, l));
    col()
        .key("board-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll_xy()
        .child(col().key("board-rows").px(BOARD_PAD).pb(24.0).gap(10.0).child(row().key("board-heads").gap(GAP).children(heads)).children(bands))
        .scroll_bar(k)
}

/// The board before its first cards: its own columns, as they'll be, holding the shape of
/// cards; columns made up while not even they are known.
fn skeleton(s: &App, shown: &Shown, lay: &Layout, l: &Look) -> El {
    if !shown.columns_known() {
        return pending::board(l, COL_W, GAP, BOARD_PAD).clip_fade(0.0, 0.0, 48.0, 64.0);
    }
    let k = &l.k;
    let cards = |c: usize, x: &Col| (!s.folded(x)).then(|| pending::board_cards(l, c, true));
    let body = if s.view_prefs().lanes == Lanes::None {
        let cols = lay.cols.iter().enumerate().map(|(c, x)| column(s, lay, x, true, l, |w| w.children(cards(c, x))).h_full());
        row().key("board-scroll").w_full().grow(1.0).min_h(0.0).scroll_x().child(row().h_full().px(BOARD_PAD).pb(16.0).gap(GAP).children(cols))
    } else {
        // The heads, then one lane of cells, its title not known yet.
        let heads = lay.cols.iter().map(|x| column(s, lay, x, true, l, |w| w));
        let title = row().h(30.0).gap(8.0).center_y().child(pending::dot(l, 20.0, 0)).child(pending::bone(l, 9.0, 0).w(110.0));
        let cells = lay.cols.iter().enumerate().map(|(c, x)| col().w(if s.folded(x) { FOLDED_W } else { COL_W }).radius(k.radius.lg).fill(k.c.layer_01).min_h(56.0).children(cards(c, x)));
        let band = col().gap(4.0).child(title).child(row().gap(GAP).children(cells));
        col().key("board-scroll").w_full().grow(1.0).min_h(0.0).scroll_xy().child(col().px(BOARD_PAD).pb(24.0).gap(10.0).child(row().gap(GAP).children(heads)).child(band))
    };
    pending::board_region().child(body.clip_fade(0.0, 0.0, 0.0, 64.0))
}

/// Column `c`'s frame and head; `body` adds what goes under the head. `reading`: its cards on
/// their way, their count not known yet.
fn column(s: &App, lay: &Layout, c: &Col, reading: bool, l: &Look, body: impl FnOnce(El) -> El) -> El {
    let k = &l.k;
    let folded = s.folded(c);
    let over = s.dragging.as_ref().filter(|g| g.lifted && g.over.as_deref() == Some(&c.id) && g.from != c.id).is_some();
    let reach = s.drag_reaches(lay, c);
    let carrying = s.dragging.as_ref().is_some_and(|g| g.lifted);
    let walks = s.dragging.as_ref().is_some_and(|g| s.walks_to(lay, &g.from, c));
    let (fill, line) = match (over, reach) {
        (true, Some(false)) if !walks => (k.c.danger.fg.alpha(0.08), k.c.danger.fg.alpha(0.6)),
        (true, _) => (l.tint(0.10), l.accent.alpha(0.7)),
        (false, Some(true)) => (k.c.layer_01, l.accent.alpha(0.35)),
        _ => (k.c.layer_01, k.c.border_weak.alpha(0.0)),
    };
    let id = c.id.clone();
    let menu_id = c.id.clone();
    let mark = theme::status_mark(l, c.category, 13.0);
    // Jira's limit counts the whole board; the count here is only this list's cards. Folded, the
    // column is too narrow for words: the help says them.
    let limit = c.max.map(|m| text(if folded { format!("{}/{m}", c.count) } else { format!("{} · máx {m}", c.count) }).font(l.mono(11.0)).color(k.c.text_faint).help(format!("Limite do board no Jira: {m} cards nesta coluna (a contagem é desta lista)")));
    let count = if reading { pending::bone(l, 9.0, 0).w(12.0) } else { text(c.count.to_string()).font(l.mono(11.0)).color(k.c.text_faint) };
    let limit = limit.filter(|_| !reading);
    let fold = IconButton::new(if folded { &theme::CHEVRON_RIGHT } else { &theme::CHEVRON_LEFT })
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Mini)
        .label(if folded { format!("Abrir a coluna {}", c.title) } else { format!("Dobrar a coluna {}", c.title) })
        .on_press_tx(move |s: &mut App, tx| s.fold_column(&id, tx))
        .build(k)
        .key(format!("kfold-{}", c.id));
    let head = if folded {
        col().w_full().pt(10.0).gap(10.0).items_center().child(fold).child(mark).child(limit.unwrap_or(count))
    } else {
        row()
            .w_full()
            .h(40.0)
            .pl(12.0)
            .pr(6.0)
            .gap(8.0)
            .center_y()
            .child(mark)
            .child(text(c.title.to_uppercase()).font(k.ty.small_medium).color(k.c.text_muted).truncate().shrink().min_w(0.0))
            .child(limit.unwrap_or(count))
            .child(el().grow(1.0))
            .child(fold)
    };
    let frame = col()
        .key(format!("kcol-{}", c.id))
        .w(if folded { FOLDED_W } else { COL_W })
        .min_h(0.0)
        .radius(k.radius.lg)
        .fill(fill)
        .border(1.5, line)
        .opacity(if carrying && reach == Some(false) && !over && !walks { 0.6 } else { 1.0 })
        .role("group")
        .label(if reading { c.title.clone() } else { format!("{}, {} {}", c.title, c.count, if c.count == 1 { "card" } else { "cards" }) })
        .help(if folded { c.title.clone() } else { String::new() })
        .animate_layout()
        .child(head.key(format!("khead-{}", c.id)).on_secondary_press(move |s: &mut App, at, tx| s.open_context(Target::Column(menu_id.clone()), Some(at), tx)));
    body(frame)
}

/// A lane: its title, then its cells under the columns.
fn lane(s: &App, shown: &Shown, lay: &Layout, ln: &Lane, l: &Look) -> El {
    let k = &l.k;
    let who = ln.who.as_ref().map(|u| theme::avatar(l, &u.account_id, &u.name, 20.0));
    let head = row()
        .key(format!("klane-{}", ln.id))
        .h(30.0)
        .gap(8.0)
        .center_y()
        .children(who)
        .child(text(ln.title.clone()).font(k.ty.small_medium).color(k.c.text_base))
        .child(text(ln.count().to_string()).font(l.mono(11.0)).color(k.c.text_faint))
        .role("heading");
    let cells = lay.cols.iter().zip(&ln.cells).map(|(c, cards)| {
        let w = if s.folded(c) { FOLDED_W } else { COL_W };
        let inner = if s.folded(c) {
            col().w(w).items_center().pt(6.0).children((!cards.is_empty()).then(|| text(cards.len().to_string()).font(l.mono(11.0)).color(k.c.text_faint)))
        } else {
            cell(s, shown, lay, c, cards, l).w(w)
        };
        inner.key(format!("kcell-{}-{}", ln.id, c.id)).radius(k.radius.lg).fill(k.c.layer_01).min_h(56.0)
    });
    col().key(format!("kband-{}", ln.id)).gap(4.0).child(head).child(row().gap(GAP).children(cells))
}

/// The cards of column `c` in one lane, with where a card carried over it would land.
fn cell(s: &App, shown: &Shown, lay: &Layout, c: &Col, cards: &[usize], l: &Look) -> El {
    let k = &l.k;
    let g = s.dragging.as_ref().filter(|g| g.lifted && g.over.as_deref() == Some(&c.id) && g.from != c.id);
    let drop = g.map(|g| {
        let (t, color) = match s.drag_reaches(lay, c) {
            Some(true) => ("Soltar para mover".to_owned(), l.accent),
            Some(false) if s.walks_to(lay, &g.from, c) => ("Sem transição direta: avança por etapas".to_owned(), l.accent),
            Some(false) => ("Sem transição para esta coluna".to_owned(), k.c.danger.fg),
            None => ("Lendo transições…".to_owned(), k.c.text_faint),
        };
        let reading = s.drag_reaches(lay, c).is_none();
        row()
            .key(format!("kdrop-{}", c.id))
            .w_full()
            .h(44.0)
            .center()
            .radius(k.radius.md)
            .border(1.5, color.alpha(0.6))
            .fill(color.alpha(0.06))
            .transition(Transition::scale(0.96).combined(Transition::opacity()))
            .gap(8.0)
            .children(reading.then(|| Loader::new().size(12.0).build(k).a11y_hidden()))
            .child(text(t).font(k.ty.small_medium).color(color))
    });
    let all = s.cards();
    // Cards placed by a guess, the filter asked, fade, unless the whole board already does.
    let faded = shown.faded();
    let items = cards.iter().filter_map(|&i| Some((all.get(i)?, !faded && lay.unsure.contains(&i)))).map(|(card, unsure)| card_el(s, card, &c.id, unsure, l));
    let empty = (cards.is_empty() && drop.is_none()).then(|| row().w_full().h(36.0).center().child(text("—").font(k.ty.small).color(k.c.text_faint)));
    col().w_full().px(8.0).pb(8.0).pt(2.0).gap(8.0).children(drop).children(items).children(empty)
}

fn card_el(s: &App, c: &Card, col_id: &str, unsure: bool, l: &Look) -> El {
    let selected = s.selected.as_deref() == Some(c.key.as_str());
    let sync = s.card_sync(&c.key);
    let compact = s.kanban.compact;
    match s.dragging.as_ref().filter(|g| g.key == c.key) {
        // Where it was picked up from, faded: the card itself goes with the pointer (see `pane`).
        Some(g) if g.lifted => card(s, c, col_id, selected, sync, false, l).opacity(0.35).cursor(rune::Cursor::Grabbing),
        _ => memo(format!("bcard-{}", c.key), (c, s.display_status(c), col_id, selected, sync, compact, unsure, &s.current, l.stamp), || card(s, c, col_id, selected, sync, unsure, l)),
    }
}

/// How a card on the board looks. `sync`: its changes still settling, each on its own field:
/// a loader before the priority while its move is on its way, another by the avatar (which
/// breathes) while its assignee is. `unsure`: faded while the board's filter is asked again
/// whether it shows the card (see `Layout::unsure`).
fn face(c: &Card, selected: bool, sync: CardSync, compact: bool, unsure: bool, l: &Look) -> El {
    let k = &l.k;
    let done = c.status.category == jbb_core::Category::Done;
    let who = match &c.assignee {
        Some(u) => theme::avatar(l, &u.account_id, &u.name, 20.0),
        None => theme::nobody(l, 18.0),
    };
    let who = match sync.assignee {
        Some(st) => pending::pulsing(who, st),
        None => who,
    };
    let moving = sync.status.map(|st| pending::syncing(l, st, 13.0).key("bcard-moving"));
    let assigning = sync.assignee.map(|st| pending::syncing(l, st, 12.0).key("bcard-assigning"));
    let flag = c.is_flagged().then(|| theme::flag_mark(l, 13.0).key("bcard-flag"));
    let tail = row().gap(6.0).center_y().children(moving).children(flag).children(c.priority.as_deref().and_then(|p| theme::priority_mark(l, p))).children(assigning).child(who);
    let key_text = text(c.key.clone()).font(l.mono(11.0)).color(if done { k.c.text_faint } else { k.c.text_muted });
    let summary = text(c.summary.clone()).font(k.ty.ui).color(if done { k.c.text_muted } else { k.c.text_base });
    let body = if compact {
        col().w_full().child(row().w_full().gap(7.0).center_y().child(theme::kind_mark(l, c.kind.kind(), 12.0)).child(key_text).child(summary.truncate().shrink().min_w(0.0).grow(1.0)).child(tail))
    } else {
        let parent = c.parent.as_ref().map(|p| {
            row().max_w(COL_W - 40.0).h(20.0).px(6.0).center_y().radius(k.radius.sm).fill(l.tint(0.10)).child(text(p.summary.clone()).font(k.ty.small).color(l.accent).truncate())
        });
        col()
            .w_full()
            .gap(8.0)
            .child(summary.wrap().max_lines(3))
            .children(parent)
            .child(row().w_full().gap(6.0).center_y().child(theme::kind_mark(l, c.kind.kind(), 12.0)).child(key_text).child(el().grow(1.0)).child(tail))
    };
    col()
        .w_full()
        .padding(if compact { 8.0 } else { 12.0 })
        .radius(k.radius.md)
        // Flagged: warmed, with a warning edge, as Jira paints it.
        .fill(if c.is_flagged() { theme::flagged_fill(l, l.paper) } else { l.paper })
        .border(
            1.0,
            if selected {
                l.accent
            } else if sync.status == Some(Sync::Saving) {
                l.accent.alpha(0.45)
            } else if c.is_flagged() {
                theme::flagged_edge(l)
            } else {
                k.c.border_weak
            },
        )
        .shadow(1.0, 2.0, rune::oklcha(0.0, 0.0, 0.0, if l.dark { 0.25 } else { 0.06 }))
        .opacity(if unsure { pending::STALE } else if sync.status == Some(Sync::Saving) { 0.75 } else { 1.0 })
        .busy(unsure || sync != CardSync::default())
        .child(body)
}

/// A card on the board.
fn card(s: &App, c: &Card, col_id: &str, selected: bool, sync: CardSync, unsure: bool, l: &Look) -> El {
    let k = &l.k;
    let key = c.key.clone();
    let drag_key = c.key.clone();
    let target = Target::Card { key: c.key.clone(), id: c.id.clone() };
    let held = (c.id.clone(), c.status.id.clone());
    let from = col_id.to_owned();
    let displayed = s.display_card(c);
    face(&displayed, selected, sync, s.kanban.compact, unsure, l)
        .key(format!("bcard-{}", c.key))
        // Flies between columns of one list; another list's copy, drawn whole, would fly in
        // above the faded board it opens to (so `card_el`'s memo knows the list too).
        .matched(format!("bcard-{}-{}", s.current, c.key))
        .hover_fill(k.c.hover)
        .cursor(rune::Cursor::Grab)
        .focusable(true)
        .press_on_return()
        .focus_ring(2.0, 1.0, k.c.border_focus)
        .role("option")
        .checked(selected)
        .label({
            let mut said = format!("{} {}, {}", c.key, c.summary, displayed.status.name);
            if displayed.is_flagged() {
                said.push_str(", com impedimento");
            }
            if let Some(sync) = pending::sync_said(sync) {
                said.push_str(&format!(", {sync}"));
            }
            said
        })
        .transition(Transition::offset(0.0, 8.0).combined(Transition::opacity()))
        .on_press_tx(move |s: &mut App, tx| s.open_board_detail(&key, tx))
        .on_drag(move |s: &mut App, d, tx| s.board_drag(&drag_key, &held, &from, d, tx))
        .on_secondary_press(move |s: &mut App, at, tx| s.open_context(target.clone(), Some(at), tx))
}

fn empty(s: &App, l: &Look) -> El {
    let k = &l.k;
    let (title, body) = match s.list() {
        Some(x) if x.error.is_some() => ("Não deu para carregar", x.error.clone().unwrap_or_default()),
        // Read before: what it said stays while it's read again.
        Some(x) if (!x.loading || x.fetched_ms > 0) && s.filter().is_some() && !s.cards().is_empty() => ("Nenhum card com estes filtros", "Mude os filtros (F) ou limpe-os para ver o quadro todo.".to_owned()),
        Some(x) if !x.loading || x.fetched_ms > 0 => ("Nada por aqui", "Quando aparecer algo nesta lista, ele surge no quadro.".to_owned()),
        _ => ("Carregando…", String::new()),
    };
    col()
        .key("board-empty")
        .w_full()
        .grow(1.0)
        .padding(28.0)
        .gap(6.0)
        .child(icon(&theme::BOARD, 20.0).color(k.c.icon_faint))
        .child(text(title).font(k.ty.ui_medium).color(k.c.text_muted))
        .child(text(body).font(k.ty.small).color(k.c.text_faint).wrap())
}

/// Several transitions lead the card into the column it was dropped on: one per row, by number.
pub fn choice(s: &App, l: &Look, layer: &mut Vec<El>) {
    let Some(ch) = &s.board_choice else { return };
    let k = &l.k;
    // Keyed by card: a choice that replaces another under the pointer never takes its press.
    let rows = ch.options.iter().enumerate().map(|(i, t)| {
        let key = ch.key.clone();
        let r = row()
            .key(format!("choice-{}-{i}", ch.key))
            .w_full()
            .h(36.0)
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(k.radius.md)
            .hover_fill(k.c.hover)
            .cursor(rune::Cursor::Pointer)
            .focusable(true)
            .focus_ring(2.0, 1.0, k.c.border_focus)
            .role("option")
            .label(format!("{}, para {}", t.name, t.to.name))
            .on_press(move |s: &mut App| s.board_pick(&key, i))
            .child(text(if i < 9 { (i + 1).to_string() } else { String::new() }).font(l.mono(11.0)).color(k.c.text_faint).w(10.0))
            .child(theme::status_mark(l, t.to.category, 13.0))
            .child(text(t.name.clone()).font(k.ty.ui).color(k.c.text_base).grow(1.0).truncate())
            .child(text(t.to.name.clone()).font(k.ty.small).color(l.category(t.to.category)));
        // Focus starts on the first: arrows go along, Enter picks.
        if i == 0 { r.autofocus() } else { r }
    });
    rune_kit::Dialog::new(format!("board-choice-{}", ch.key), format!("Levar {} para {}", ch.key, ch.column))
        .description("Mais de uma transição chega nesta coluna. Escolha uma (número, ou setas e Enter), ou Esc para deixar onde está.")
        .open(true)
        .fit()
        .width(420.0)
        .on_close(|s: &mut App| s.board_unchoose())
        .child(
            col()
                .key(format!("choice-rows-{}", ch.key))
                .w_full()
                .shrink()
                .min_h(0.0)
                .px(14.0)
                .pb(14.0)
                .gap(2.0)
                .role("listbox")
                .focus_group()
                .label("Transições")
                .children(rows)
                .scroll(ScrollSpec { stick_bottom: false })
                .scroll_bar(k),
        )
        .build(k, layer);
}
