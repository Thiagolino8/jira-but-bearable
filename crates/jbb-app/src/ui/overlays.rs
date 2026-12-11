//! What floats above the panes: the palette (find anything), the shortcut sheet, the deletion
//! dialog and the toast.

use rune::{El, Key, KeyEvent, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Keybind, Loader, ScrollBar, TextInput};

use super::pending;

use super::{COMMAND, hint};
use crate::state::{Action, App, PaletteItem};
use crate::theme::{self, Look};

const PALETTE_W: f32 = 640.0;
const ITEM_H: f32 = 40.0;

pub fn palette(s: &App, l: &Look, layer: &mut Vec<El>) {
    let Some(p) = s.palette.as_ref() else { return };
    let k = &l.k;
    let items = s.palette_items(true);
    let selectable = items.iter().filter(|item| !matches!(item, PaletteItem::Previous(_))).count();
    let sel = p.sel.min(selectable.saturating_sub(1));

    let input = TextInput::new(&p.input)
        .label("Buscar")
        .placeholder("Busque por texto ou chave (ABC-123). Comece com : para JQL.")
        .width(None)
        .plain()
        .on_edit(|s: &mut App| &mut s.palette.as_mut().expect("palette open").input)
        .on_change(|s: &mut App, tx: &mut Tx| s.palette_changed(tx.clock()))
        .on_submit(|s: &mut App, tx: &mut Tx| {
            let i = s.palette.as_ref().map_or(0, |p| p.sel);
            s.palette_submit(i, tx);
        })
        .on_key(|s: &mut App, ev: &KeyEvent, tx: &mut Tx| {
            let items = s.palette_items(false);
            let n = items.len();
            let Some(p) = s.palette.as_mut() else { return false };
            // From the item lit: the last, when the list shrank under the one chosen.
            p.sel = p.sel.min(n.saturating_sub(1));
            match &ev.key {
                Key::Down => p.sel = (p.sel + 1).min(n.saturating_sub(1)),
                Key::Up => p.sel = p.sel.saturating_sub(1),
                Key::Escape => s.palette = None,
                _ if ev.is_command('n') => p.sel = (p.sel + 1).min(n.saturating_sub(1)),
                _ if ev.is_command('p') => p.sel = p.sel.saturating_sub(1),
                _ => return false,
            }
            if let Some(p) = &s.palette
                && let Some(item) = items.get(p.sel)
            {
                tx.scroll_into_view(item_key(item, p.sel));
            }
            true
        })
        .build(k)
        .key("palette-input");

    // The cache's answer on its way (a short query asks Jira nothing) counts as searching too.
    let busy = p.local_seq != p.seq || p.remote_pending || selectable < items.len();
    let field = row()
        .key("palette-field")
        .w_full()
        .h(52.0)
        .px(16.0)
        .gap(10.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_weak)
        .child(icon(&theme::SEARCH, 16.0).color(k.c.icon_muted))
        .child(el().grow(1.0).shrink().min_w(0.0).child(input))
        .child(el().w(16.0).center().children(busy.then(|| Loader::new().size(16.0).build(k).key("palette-busy").label("Buscando cards"))));

    let mut list = col().key("palette-items").w_full().py(6.0);
    let mut last: Option<&'static str> = None;
    let mut index = 0;
    let mut has_cards = false;
    for item in &items {
        let group = match item {
            PaletteItem::Open(_) | PaletteItem::Jql(_) => "Ir",
            PaletteItem::Card(_) if p.input.text.trim().is_empty() => "Abertos recentemente",
            PaletteItem::Card(_) | PaletteItem::Previous(_) => {
                has_cards = true;
                "Cards"
            }
            PaletteItem::View(_) => "Listas",
            PaletteItem::Action(_) => "Ações",
        };
        if last != Some(group) {
            last = Some(group);
            list = list.child(row().key(format!("pal-h-{group}")).w_full().h(28.0).px(16.0).pt(6.0).center_y().child(text(group).font(k.ty.small_medium).color(k.c.text_faint)).role("heading"));
        }
        list = list.child(item_row(s, item, index, index == sel, l));
        if !matches!(item, PaletteItem::Previous(_)) {
            index += 1;
        }
    }
    if busy {
        if !has_cards {
            list = list.child(pending::palette_rows(l, ITEM_H));
        }
    } else if items.is_empty() {
        let q = p.input.text.trim();
        let msg = match &p.remote_error {
            Some(e) => e.clone(),
            None if q.chars().count() < 3 => "Continue digitando…".into(),
            None => format!("Nada encontrado para “{q}”."),
        };
        list = list.child(row().key("pal-empty").w_full().h(64.0).px(16.0).center_y().child(text(msg).font(k.ty.ui).color(k.c.text_muted)));
    } else if let Some(e) = &p.remote_error {
        list = list.child(row().key("pal-remote-error").w_full().h(30.0).px(16.0).center_y().child(text(format!("Busca no Jira falhou: {e}")).font(k.ty.small).color(k.c.danger.fg).truncate()));
    }

    let foot = row()
        .key("palette-foot")
        .w_full()
        .h(34.0)
        .px(14.0)
        .gap(14.0)
        .center_y()
        .fill(k.c.layer_02.alpha(0.5))
        .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_weak)
        .child(hint(l, &["↑", "↓"], "Navegar"))
        .children(s.shortcuts_visible.then(|| hint(l, &[COMMAND, "P / N"], "Navegar").key("palette-shortcuts")))
        .child(hint(l, &["Enter"], "Abrir"))
        .child(hint(l, &["Esc"], "Fechar"))
        .child(el().grow(1.0))
        .child(text(": para JQL").font(k.ty.small).color(k.c.text_faint));

    let panel = k
        .elevate(
            col()
                .key("palette")
                .role("dialog")
                .label("Buscar")
                .w_full()
                .max_w(PALETTE_W)
                .max_h(520.0)
                .shrink()
                .min_h(0.0)
                .radius(k.radius.xl)
                .fill(k.c.layer_01)
                .border(1.0, k.c.border_weak)
                .child(field)
                .child(col().key("palette-scroll").w_full().shrink().min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(list).scroll_bar(k))
                .child(foot)
                .token_motion(k.motion.overlay),
            &k.elevation.overlay,
        )
        .modal(true, |s: &mut App| s.palette = None)
        // Opened from outside (a `search` request) as an event closed a menu: keys already on
        // their way were meant for that menu (see `App::drops_keys`).
        .on_key_preview(crate::shell::on_key_preview);
    layer.push(el().key("palette-scrim").absolute(0.0, 0.0).w_full().h_full().fill(k.c.scrim).token_motion(k.motion.overlay).a11y_hidden());
    layer.push(col().key("palette-layer").absolute(0.0, 0.0).w_full().h_full().px(16.0).pt(88.0).pb(16.0).items_center().child(panel));
}

fn item_key(item: &PaletteItem, i: usize) -> String {
    match item {
        PaletteItem::Card(c) | PaletteItem::Previous(c) => format!("pal-card-{}", c.key),
        _ => format!("pal-{i}"),
    }
}

fn item_row(s: &App, item: &PaletteItem, i: usize, selected: bool, l: &Look) -> El {
    let k = &l.k;
    let base = row()
        .key(item_key(item, i))
        .w_full()
        .h(ITEM_H)
        .px(16.0)
        .gap(10.0)
        .center_y()
        .role("option");
    let base = if let PaletteItem::Previous(c) = item {
        base.opacity(super::pending::STALE).disabled(true).preserve_focus_on_press(true).label(format!("Resultado anterior: {} {}", c.key, c.summary))
    } else {
        // The cache's results, selectable, faded while Jira is still asked for the query's.
        let reading = matches!(item, PaletteItem::Card(_)) && s.palette.as_ref().is_some_and(|p| p.remote_pending);
        base.opacity(if reading { super::pending::STALE } else { 1.0 })
            .transition(rune::Transition::opacity())
            .fill(if selected { k.c.hover } else { k.c.hover.alpha(0.0) })
            .hover_fill(k.c.hover)
            .cursor(rune::Cursor::Pointer)
            .checked(selected)
            .on_hover(move |s: &mut App| {
                if let Some(p) = s.palette.as_mut() {
                    p.sel = i;
                }
            })
            .on_press_tx({
                let item = item.clone();
                move |s: &mut App, tx| s.palette_open(item.clone(), tx)
            })
    };
    let lead = |e: El| el().w(18.0).center().child(e);
    match item {
        PaletteItem::Open(key) => base
            .child(lead(icon(&theme::EXTERNAL, 15.0).color(l.accent)))
            .child(text("Abrir").font(k.ty.ui).color(k.c.text_muted))
            .child(text(key.clone()).font(l.mono(12.5)).color(k.c.text_strong)),
        PaletteItem::Jql(jql) => base
            .child(lead(icon(&theme::FUNNEL, 15.0).color(l.accent)))
            .child(text("Rodar JQL").font(k.ty.ui).color(k.c.text_muted))
            .child(text(jql.clone()).font(l.mono(12.0)).color(k.c.text_strong).truncate().shrink().min_w(0.0)),
        PaletteItem::Card(c) | PaletteItem::Previous(c) => {
            let status = s.display_status(c);
            base.child(lead(theme::status_mark(l, status.category, 14.0)))
                .child(text(c.key.clone()).font(l.mono(11.5)).color(k.c.text_muted).w(84.0).truncate())
                .child(text(c.summary.clone()).font(k.ty.ui).color(k.c.text_base).truncate().shrink().min_w(0.0).grow(1.0))
                .child(text(status.name.clone()).font(k.ty.small).color(l.category(status.category)).truncate().max_w(120.0))
                .children(c.assignee.as_ref().map(|u| theme::avatar(l, &u.account_id, &u.name, 18.0)))
        }
        PaletteItem::View(id) => {
            let v = s.view(id);
            base.child(lead(icon(&theme::INBOX, 15.0).color(k.c.icon_muted)))
                .child(text(v.map_or(id.clone(), |v| v.title.clone())).font(k.ty.ui).color(k.c.text_base))
                .child(text(v.map_or(String::new(), |v| v.hint.clone())).font(k.ty.small).color(k.c.text_faint).truncate().shrink().min_w(0.0))
        }
        PaletteItem::Action(a) => {
            let glyph = match a {
                Action::Refresh => &theme::REFRESH,
                Action::UseSystemTheme | Action::InvertSystemTheme => &theme::MOON,
                Action::Themes => &theme::PALETTE,
                Action::Help => &theme::KEYBOARD,
                Action::SignOut => &theme::LOGOUT,
            };
            let mut r = base.child(lead(icon(glyph, 15.0).color(k.c.icon_muted))).child(text(a.label()).font(k.ty.ui).color(k.c.text_base)).child(el().grow(1.0));
            if !a.shortcut().is_empty() {
                r = r.child(Keybind::new(&[a.shortcut()]).build(k));
            }
            r
        }
    }
}

const SHORTCUTS: &[(&[&str], &str)] = &[
    (&[COMMAND, "K"], "Buscar cards, listas e ações"),
    (&[COMMAND, "P"], "Abrir a busca"),
    (&["/"], "Buscar"),
    (&[":"], "Buscar por JQL"),
    (&["j"], "Próximo card"),
    (&["k"], "Card anterior"),
    (&["1–9"], "Ir para a lista"),
    (&["["], "Lista anterior"),
    (&["]"], "Próxima lista"),
    (&["f"], "Filtrar lista"),
    (&["s"], "Mudar status"),
    (&["i"], "Pegar para mim"),
    (&["!"], "Adicionar ou remover impedimento"),
    (&["c"], "Comentar"),
    (&[COMMAND, "N"], "Novo card"),
    (&[COMMAND, "Enter"], "Enviar comentário ou criar card"),
    (&["y"], "Copiar chave"),
    (&["shift", "y"], "Copiar link"),
    (&["b"], "Copiar a branch sugerida"),
    (&["o"], "Abrir no Jira"),
    (&["a"], "Mudar responsável (buscar pessoa)"),
    (&["F2"], "Editar título"),
    (&["shift", "e"], "Editar descrição"),
    (&["x"], "Marcar o card e ir ao próximo"),
    (&["shift", "x"], "Marcar ou desmarcar todos"),
    (&[COMMAND, "clique"], "Marcar o card"),
    (&["shift", "clique"], "Marcar até o card"),
    (&["esc"], "Desmarcar todos"),
    (&["e"], "Caixa: marcar como visto"),
    (&["z"], "Caixa: adiar"),
    (&["m"], "Caixa: silenciar"),
    (&["u"], "Caixa: desfazer a triagem"),
    (&["tab"], "Caixa: mostrar “Pode esperar”"),
    (&["r"], "Recarregar lista"),
    (&["t"], "Alternar entre o tema do sistema e o inverso"),
    (&[COMMAND, "Shift", "B"], "Mostrar/ocultar listas"),
    (&["?"], "Esta folha"),
];

const BOARD_SHORTCUTS: &[(&[&str], &str)] = &[
    (&["v"], "Lista ou quadro"),
    (&["h", "l"], "Coluna ao lado"),
    (&["j", "k"], "Card abaixo ou acima"),
    (&["shift", "h"], "Levar o card para a esquerda"),
    (&["shift", "l"], "Levar o card para a direita"),
    (&["enter"], "Abrir o card ao lado"),
    (&["esc"], "Fechar o card"),
    (&["x"], "Dobrar a coluna"),
    (&["g"], "Colunas: board, status, categoria"),
    (&["w"], "Raias: pessoa, pai, prioridade, tipo"),
    (&["d"], "Cards compactos"),
];

pub fn help(s: &App, l: &Look, layer: &mut Vec<El>) {
    if !s.help {
        return;
    }
    let k = &l.k;
    let rows = |id: &str, list: &[(&[&str], &str)]| {
        let rows = list.iter().enumerate().map(|(i, (keys, label))| {
            row()
                .key(format!("sc-{id}-{i}"))
                .w_full()
                .h(30.0)
                .gap(12.0)
                .center_y()
                .child(text(*label).font(k.ty.ui).color(k.c.text_base).grow(1.0))
                .child(Keybind::new(keys).build(k))
        });
        col().key(format!("help-{id}")).w(340.0).children(rows)
    };
    let board = rows("board", BOARD_SHORTCUTS);
    let board = col().gap(6.0).child(text("Quadro").font(k.ty.small_medium).color(k.c.text_muted)).child(board);
    rune_kit::Dialog::new("help", "Atalhos")
        .description("Tudo funciona sem tirar a mão do teclado.")
        .open(true)
        .fit()
        .width(800.0)
        .on_close(|s: &mut App| s.help = false)
        // Side by side where there's room, one under the other (scrolling) where there isn't.
        .child(col().key("help-scroll").w_full().shrink().min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(row().key("help-rows").w_full().px(20.0).pb(18.0).gap(40.0).flex_wrap().child(rows("all", SHORTCUTS)).child(board)))
        .build(k, layer);
}

/// Confirms a card's deletion: what goes with it, and that it can't be undone.
pub fn delete(s: &App, l: &Look, layer: &mut Vec<El>) {
    let Some(d) = s.deleting.as_ref() else { return };
    let k = &l.k;
    let mut body = col().key("delete-body").w_full().px(20.0).pb(18.0).gap(12.0);
    let subtasks = s.delete_subtasks();
    if !subtasks.is_empty() {
        let what = if subtasks.len() == 1 { "a subtarefa" } else { "as subtarefas" };
        body = body.child(text(format!("O Jira só exclui o card sem subtarefas. Exclua antes {what} {}.", subtasks.join(", "))).font(k.ty.ui).color(k.c.text_base).wrap().w_full());
    }
    if let Some(p) = &d.problem {
        body = body.child(text(p.clone()).font(k.ty.ui).color(k.c.danger.fg).wrap().w_full().key("delete-problem"));
    }
    let cancel = Button::new("Cancelar").variant(ButtonVariant::Ghost).control_size(ControlSize::Regular).disabled(d.sent).on_press(|s: &mut App| s.cancel_delete()).build(k).key("delete-cancel");
    let go = Button::new(if d.sent { "Excluindo…" } else { "Excluir" })
        .variant(ButtonVariant::Danger)
        .control_size(ControlSize::Regular)
        .disabled(d.sent)
        .on_press(|s: &mut App| s.confirm_delete())
        .build(k)
        .key("delete-confirm");
    body = body.child(row().w_full().gap(8.0).child(el().grow(1.0)).child(cancel).child(go));
    rune_kit::Dialog::new("delete", format!("Excluir {}?", d.key))
        .description(format!("“{}” sai do Jira para todos. Não dá para desfazer.", d.summary))
        .open(true)
        .fit()
        .width(480.0)
        .close_label("Cancelar")
        .close_disabled(d.sent)
        .on_close(|s: &mut App| s.cancel_delete())
        .child(body)
        .build(k, layer);
}

pub fn toast(s: &App, l: &Look, layer: &mut Vec<El>) {
    let Some(t) = s.toast.as_ref() else { return };
    let k = &l.k;
    let mark = if t.error { el().size(6.0, 6.0).radius(3.0).fill(k.c.danger.icon) } else { el().size(6.0, 6.0).radius(3.0).fill(l.done) };
    let pill = k.elevate(
        row()
            .key("toast")
            .label(t.text.clone())
            .min_h(36.0)
            .max_w(520.0)
            .px(14.0)
            .py(9.0)
            .gap(10.0)
            .center_y()
            .radius(k.radius.lg)
            .fill(k.c.layer_02)
            .border(1.0, k.c.border_weak)
            .child(mark)
            .child(text(t.text.clone()).font(k.ty.small_medium).color(k.c.text_base).wrap().shrink().min_w(0.0))
            .transition(rune::Transition::offset(0.0, 8.0))
            .token_motion(k.motion.overlay),
        &k.elevation.overlay,
    );
    layer.push(col().key("toast-layer").absolute(0.0, 0.0).w_full().h_full().pb(22.0).justify_end().items_center().child(pill));
}
