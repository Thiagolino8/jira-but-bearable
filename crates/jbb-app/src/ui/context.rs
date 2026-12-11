//! The menus a right-click (or the Menu key, Shift F10) opens over what it landed on: the same
//! actions as the keys and buttons, where the pointer already is.

use jbb_core::inbox::TriageState;
use rune::{Cx, El, Tx};
use rune_kit::{Menu, MenuItem};

use crate::state::{ASSIGNEE, App, DESCRIPTION, Menu as Open, Place, TITLE, Target, ViewKind};
use crate::theme::Look;

/// An item that closes the menu, then does `f` (which may open another menu in its place).
fn act(key: &str, label: impl Into<String>, f: impl Fn(&mut App, &mut Tx) + 'static) -> MenuItem {
    MenuItem::new(label).key(format!("ctx-{key}")).on_select_tx(move |s: &mut App, tx: &mut Tx| {
        s.menu = None;
        f(s, tx);
    })
}

/// [`act`] on the open card: only while it's still the issue the menu was opened for (Jira may
/// have given its key to another since).
fn card_act(hold: &(String, String), key: &str, label: impl Into<String>, f: impl Fn(&mut App, &mut Tx) + 'static) -> MenuItem {
    let (k, id) = hold.clone();
    act(key, label, move |s, tx| {
        if s.context_holds(&k, &id) {
            f(s, tx);
        }
    })
}

/// Copies `text` and says so.
fn copy(s: &mut App, text: String, said: &str, tx: &mut Tx) {
    tx.copy(text);
    s.toast(said.to_owned(), false);
}

pub fn menu(s: &App, l: &Look, cx: &Cx<App>, layer: &mut Vec<El>) {
    let Some(Open::Context(target, at)) = &s.menu else { return };
    let (x, y) = match at {
        Some(p) => (p.x, p.y),
        // From the keys: under the open card, where it shows (its row, else its header).
        None => {
            let card = s.selected.as_deref().map(|k| if s.on_board() { format!("bcard-{k}") } else { format!("row-{k}") });
            card.iter().map(String::as_str).chain(["crumbs"]).find_map(|e| cx.window_layout(e)).map_or((0.0, 0.0), |[x, y, _, h]| (x, y + h))
        }
    };
    let menu = Menu::new("context").at(x, y).open(true).on_close(|s: &mut App| s.menu = None).min_width(240.0);
    let menu = match target {
        Target::Card { key, id } if s.bulk_on() && s.marked_as(key, id) => marked(s, key, menu),
        // Still the issue clicked: a key passed on to another since acts on nothing.
        Target::Card { key, id } if s.context_holds(key, id) => card(s, key, id, menu),
        Target::Card { key, .. } => menu.item(MenuItem::new(format!("{key} mudou no Jira. Abra o menu de novo.")).key("ctx-changed").disabled(true)),
        Target::View(id) => view(s, id, menu),
        Target::Column(id) => column(s, id, menu),
        Target::Related { key, id } => related(key, id, menu),
        Target::Pr(url) => pr(url, menu),
        Target::File(url) => link(url, "Abrir anexo", menu),
        Target::Comment(id) => {
            // Read since, or still as sent from here.
            let card = s.selected.as_deref().and_then(|k| s.card(k).or_else(|| s.details.get(k).map(|d| &d.card)));
            let read = s.selected.as_deref().and_then(|k| s.details.get(k)).and_then(|d| d.comments.iter().find(|c| c.id == *id)).map(|c| c.body.clone());
            let body = read.or_else(|| card.and_then(|c| s.posted_on(c).find(|p| p.id() == id)).map(|p| p.body.clone()));
            comment(s, id, body, menu)
        }
        Target::Sent(body) => comment(s, "", Some(body.clone()), menu),
    };
    let _ = menu.label("Ações").build(&l.k, layer);
}

/// The selected card's actions: those of its keys, on the list or on the board.
fn card(s: &App, key: &str, id: &str, mut menu: Menu) -> Menu {
    let hold = (key.to_owned(), id.to_owned());
    let board = s.on_board();
    if board {
        let k = key.to_owned();
        menu = menu.item(card_act(&hold, "open", "Abrir", move |s, tx| s.open_board_detail(&k, tx)).shortcut("Enter")).separator();
    }
    let open = move |s: &mut App, m: Open| if board { s.board_menu(m) } else { s.open_menu(m) };
    menu = menu
        .item(card_act(&hold, "status", "Mudar status…", move |s, _| open(s, Open::Status)).shortcut("S"))
        .item(card_act(&hold, "assignee", "Mudar responsável…", |s, tx| s.edit(ASSIGNEE, Place::Head, tx)).shortcut("A"))
        .item(card_act(&hold, "edit-title", "Editar título", |s, tx| s.edit(TITLE, Place::Head, tx)).shortcut("F2"))
        .item(card_act(&hold, "edit-description", "Editar descrição", |s, tx| s.edit(DESCRIPTION, Place::Head, tx)).shortcut("Shift E"));
    let mine = s.card(key).and_then(|c| c.assignee.as_ref()).zip(s.me.as_ref()).is_some_and(|(a, me)| a.account_id == me.account_id);
    if s.me.is_some() && !mine {
        menu = menu.item(card_act(&hold, "take", "Pegar para mim", |s, _| s.take_it()).shortcut("I"));
    }
    let flagged = s.card(key).is_some_and(jbb_core::model::Card::is_flagged);
    menu = menu.item(card_act(&hold, "flag", if flagged { "Remover impedimento" } else { "Adicionar impedimento" }, |s, _| s.toggle_flag()).shortcut("!"));
    menu = menu.item(card_act(&hold, "comment", "Comentar", move |s, _| {
        s.board_detail |= board;
        s.composer.focused = true;
    }).shortcut("C"));
    if board {
        menu = menu
            .separator()
            .item(card_act(&hold, "left", "Levar para a coluna anterior", |s, tx| s.board_shift(-1, tx)).shortcut("Shift H"))
            .item(card_act(&hold, "right", "Levar para a próxima coluna", |s, tx| s.board_shift(1, tx)).shortcut("Shift L"))
            .item(card_act(&hold, "fold", "Dobrar a coluna", |s, tx| {
                tx.animated();
                s.fold_current(tx);
            }).shortcut("X"));
    }
    if s.can_triage() {
        menu = menu
            .separator()
            .item(card_act(&hold, "seen", "Marcar como visto", |s, tx| s.triage(TriageState::Seen, None, tx)).shortcut("E"))
            .item(card_act(&hold, "snooze", "Adiar…", |s, _| s.open_snooze()).shortcut("Z"))
            .item(card_act(&hold, "mute", "Silenciar", |s, tx| s.triage(TriageState::Muted, None, tx)).shortcut("M"));
    }
    // Only a row of the list is marked (a card opened from elsewhere has none).
    if !board && s.can_mark(key, id) {
        let (k, row) = (key.to_owned(), id.to_owned());
        let marked = s.is_marked(key);
        menu = menu.separator().item(card_act(&hold, "mark", if marked { "Desmarcar" } else { "Marcar" }, move |s, _| {
            if marked {
                s.unmark(&k);
            } else if !s.is_marked(&k) && s.can_mark(&k, &row) {
                // Still a row of the list (a refresh may have taken it out since).
                s.toggle_mark(&k);
            }
        }).shortcut("X"));
    }
    menu = menu.separator()
        .item(card_act(&hold, "copy-key", "Copiar chave", |s, tx| s.copy_key(false, tx)).shortcut("Y"))
        .item(card_act(&hold, "copy-link", "Copiar link", |s, tx| s.copy_key(true, tx)).shortcut("Shift Y"))
        .item(card_act(&hold, "copy-branch", "Copiar branch", |s, tx| s.copy_branch(tx)).shortcut("B"))
        .item(card_act(&hold, "web", "Abrir no Jira", |s, tx| s.open_in_browser(tx)).shortcut("O"));
    if s.cfg.is_some() {
        let (key, id) = hold.clone();
        menu = menu.item(act("t3", "Abrir no T3 Code", move |s, _| s.open_in_t3(&key, &id)).disabled(s.t3_launching));
    }
    let k = key.to_owned();
    menu.separator().item(card_act(&hold, "delete", "Excluir card…", move |s, _| s.ask_delete(&k)))
}

/// One of the marked cards: the actions that take them all, as the list's bar has them.
fn marked(s: &App, key: &str, mut menu: Menu) -> Menu {
    let n = s.marked_keys().len();
    menu = menu
        .group_label(if n == 1 { "1 marcado".to_owned() } else { format!("{n} marcados") })
        .item(act("bulk-status", "Mudar status…", |s, _| s.open_bulk_menu(Open::BulkStatus)).shortcut("S"))
        .item(act("bulk-assignee", "Mudar responsável…", |s, _| s.open_bulk_menu(Open::BulkAssignee)).shortcut("A"));
    if s.me.is_some() {
        menu = menu.item(act("bulk-take", "Pegar para mim", |s, _| s.bulk_take()).shortcut("I"));
    }
    menu = menu
        .item(act("bulk-flag", "Adicionar impedimento", |s, _| s.bulk_flag(true)))
        .item(act("bulk-unflag", "Remover impedimento", |s, _| s.bulk_flag(false)));
    let k = key.to_owned();
    menu.separator()
        .item(act("bulk-copy-keys", "Copiar chaves", |s, tx| s.bulk_copy(false, tx)).shortcut("Y"))
        .item(act("bulk-copy-links", "Copiar links", |s, tx| s.bulk_copy(true, tx)).shortcut("Shift Y"))
        .item(act("bulk-web", "Abrir todos no Jira", |s, tx| s.bulk_open(tx)).shortcut("O"))
        .separator()
        .item(act("unmark", format!("Desmarcar {key}"), move |s, _| s.unmark(&k)))
        .item(act("unmark-all", "Desmarcar todos", |s, _| {
            s.clear_marks();
        }).shortcut("Esc"))
}

/// A list of the sidebar.
fn view(s: &App, id: &str, mut menu: Menu) -> Menu {
    let active = s.current_section() == id;
    let Some(v) = s.view(if active { &s.current } else { id }) else { return menu.item(MenuItem::new("Lista indisponível").key("ctx-gone").disabled(true)) };
    let kind = v.kind.clone();
    let open = v.id.clone();
    menu = menu.item(act("open-view", "Abrir", move |s, tx| s.open_view(&open, tx)));
    if kind != ViewKind::Inbox {
        let board = s.kanban.views.get(id).is_some_and(|p| p.board);
        let open = v.id.clone();
        menu = menu.item(act("view-as", if board { "Abrir como lista" } else { "Abrir como quadro" }, move |s, tx| {
            s.open_view(&open, tx);
            if s.current == open && s.on_board() == board {
                s.toggle_board(tx);
            }
        }));
    }
    // Opening the others reads them again; "Abertos aqui" is never read from Jira.
    if active && kind != ViewKind::Seen {
        menu = menu.item(act("reload", "Recarregar", |s, _| s.refresh()).shortcut("R"));
    }
    if !v.jql.is_empty() {
        let jql = v.jql.clone();
        menu = menu.separator().item(act("copy-jql", "Copiar JQL", move |s, tx| copy(s, jql.clone(), "JQL copiado", tx)));
    }
    menu
}

/// A column of the board.
fn column(s: &App, id: &str, menu: Menu) -> Menu {
    let collapsed = s.kanban.views.get(s.current_section()).map(|p| p.collapsed.clone()).unwrap_or_default();
    let fold = id.to_owned();
    let mut menu = menu.item(act("fold-column", if collapsed.contains(id) { "Abrir a coluna" } else { "Dobrar a coluna" }, move |s, tx| {
        tx.animated();
        s.fold_column(&fold, tx);
    }));
    if collapsed.iter().any(|c| c != id) {
        let folded: Vec<String> = collapsed.into_iter().collect();
        menu = menu.item(act("unfold-all", "Abrir todas as colunas dobradas", move |s, tx| {
            tx.animated();
            folded.iter().for_each(|c| s.toggle_fold(c));
        }));
    }
    menu
}

/// A card the open one names.
fn related(key: &str, id: &str, menu: Menu) -> Menu {
    let (open, issue) = (key.to_owned(), id.to_owned());
    let (copy_key, copy_link, web) = (key.to_owned(), key.to_owned(), key.to_owned());
    menu.item(act("open-related", format!("Abrir {key}"), move |s, tx| s.open_issue(&open, &issue, tx)))
        .separator()
        .item(act("copy-key", "Copiar chave", move |s, tx| s.copy_key_of(&copy_key, false, tx)))
        .item(act("copy-link", "Copiar link", move |s, tx| s.copy_key_of(&copy_link, true, tx)))
        .item(act("web", "Abrir no Jira", move |s, tx| s.open_in_browser_for(&web, tx)))
}

/// Something of the open card that lives at `url` (a pull request, an attachment).
fn link(url: &str, open: &str, menu: Menu) -> Menu {
    let (web, link) = (url.to_owned(), url.to_owned());
    menu.item(act("open-url", open, move |_, tx| {
        let _ = tx.open_url(&web);
    }))
        .item(act("copy-url", "Copiar link", move |s, tx| copy(s, link.clone(), "Link copiado", tx)))
}

/// A pull request of the open card: shown here when it's on GitHub, else in the browser.
fn pr(url: &str, menu: Menu) -> Menu {
    if jbb_core::github::pr_ref(url).is_none() {
        return link(url, "Abrir pull request", menu);
    }
    let shown = url.to_owned();
    link(url, "Abrir no GitHub", menu.item(act("show-pr", "Ver pull request", move |s, tx| s.open_pr(&shown, tx))))
}

/// A comment of the open card: its text and, with Jira's id for it, its link.
fn comment(s: &App, id: &str, body: Option<String>, mut menu: Menu) -> Menu {
    if let Some(body) = body {
        menu = menu.item(act("copy-comment", "Copiar texto", move |s, tx| copy(s, body.clone(), "Comentário copiado", tx)));
    }
    if let Some(url) = s.selected.as_deref().zip(s.cfg.as_ref()).filter(|_| !id.is_empty()).map(|(key, c)| format!("{}?focusedCommentId={id}", c.browse_url(key))) {
        menu = menu.item(act("copy-comment-link", "Copiar link do comentário", move |s, tx| copy(s, url.clone(), "Link copiado", tx)));
    }
    menu.item(act("reply", "Responder", |s, _| s.composer.focused = true).shortcut("C"))
}
