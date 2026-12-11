//! The reading pane: one card, typeset for reading, with the few things you do to it in reach.

use std::rc::Rc;

use jbb_core::board::Board;
use jbb_core::jira::{DevelopmentItem, DevelopmentKind};
use jbb_core::model::{Card, Category, Detail, Kind, User, is_issue_id};
use jbb_core::time;
use rune::{El, ScrollSpec, Transition, Tx, col, el, icon, memo, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Loader, Markdown, MarkdownStyle, Menu, MenuItem, Placement, ScrollBar, TextArea};

use jbb_core::inbox::{Snooze, TriageState};

use super::{edit, pending};
use crate::state::{ASSIGNEE, App, DESCRIPTION, Development, Menu as Open, Place, Posted, Sync, TITLE, Target};
use crate::theme::{self, Look};

const MEASURE: f32 = 720.0;

pub fn pane(s: &App, l: &Rc<Look>, layer: &mut Vec<El>) -> El {
    let k = &l.k;
    let content = match s.selected.as_deref() {
        None => placeholder(l, "Escolha um card", &format!("Use j e k para andar pela lista, ou {} K para buscar qualquer coisa.", super::COMMAND)),
        // A detail of another issue than the card now under the key (the key passed on) isn't
        // this card's: its header only, until its own detail comes.
        Some(key) => match (s.details.get(key).filter(|d| s.card(key).is_none_or(|c| c.same_issue(&d.card))), s.card(key)) {
            (Some(d), _) => reading(s, d, l, layer),
            (None, Some(c)) => {
                // The card is known but its detail isn't here yet: show what we have, at once, and
                // the shape of the rest where it will be.
                let busy = s.detail_loading.contains(key);
                col().w_full().child(head(s, c, None, l, layer)).children(edit::loose(s, c, l)).child(if let Some(e) = s.detail_error.get(key) {
                    text(e.clone()).font(k.ty.small).color(k.c.danger.fg).wrap().pt(18.0)
                } else if busy {
                    pending::reading(l)
                } else {
                    el()
                })
            }
            (None, None) => match s.detail_error.get(key) {
                Some(e) => placeholder(l, &format!("Não deu para abrir {key}"), e),
                // Nothing of it here yet: its key, and the shape of the card it opens to.
                None => col().key(format!("opening-{key}")).w_full().child(pending::head(l, key)).child(pending::reading(l)),
            },
        },
    };
    let content = pending::of_card(s.selected.as_deref().unwrap_or_default(), s.card_opening(), content);
    col()
        .key("detail-scroll")
        .grow(1.0)
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(l.paper)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(col().key("detail-body").w_full().px(40.0).pt(28.0).pb(64.0).items_center().child(col().w_full().max_w(MEASURE).child(content)))
        .scroll_bar(k)
}

/// In the inbox: why the card is there, and the triage (seen, snoozed, muted).
fn triage_bar(s: &App, c: &Card, l: &Look, layer: &mut Vec<El>) -> Option<El> {
    let k = &l.k;
    let (scored, facts, _) = s.inbox_scored(c)?;
    let mut why: Vec<String> = scored.reasons.iter().map(|r| r.text.clone()).collect();
    if facts.comments_partial {
        why.push("comentários lidos em parte".into());
    }
    let why = if why.is_empty() { "Nada urgente".to_owned() } else { why.join(" · ") };
    let button = |label: &str, shortcut: &str| {
        let button = Button::new(label).variant(ButtonVariant::Outline).control_size(ControlSize::Small).shortcut(shortcut);
        if super::show_shortcuts(s) { button.show_shortcut() } else { button }
    };
    let seen = button("Visto", "E").on_press_tx(|s: &mut App, tx: &mut Tx| s.triage(TriageState::Seen, None, tx)).build(k).key("triage-seen");
    let mute = button("Silenciar", "M").on_press_tx(|s: &mut App, tx: &mut Tx| s.triage(TriageState::Muted, None, tx)).build(k).key("triage-mute");
    let snooze_trigger = button("Adiar", "Z").expanded(s.menu == Some(Open::Snooze)).on_press(|s: &mut App| s.open_snooze()).build(k).key("triage-snooze");
    let mut menu = Menu::new("snooze-menu").trigger(snooze_trigger).open(s.menu == Some(Open::Snooze)).on_close(|s: &mut App| s.menu = None).label("Adiar até");
    for (label, choice) in [("Amanhã às 9h", Snooze::Tomorrow), ("Segunda às 9h", Snooze::Monday), ("Até ter novidade", Snooze::News)] {
        menu = menu.item(MenuItem::new(label).key(format!("snooze-{choice:?}")).on_select_tx(move |s: &mut App, tx: &mut Tx| s.triage(TriageState::Snoozed, Some(choice), tx)));
    }
    let snooze = menu.build(k, layer);
    Some(
        col()
            .key("triage")
            .w_full()
            .gap(8.0)
            .padding(12.0)
            .radius(k.radius.md)
            .fill(l.tint(0.07))
            .child(text(why).key("triage-why").font(k.ty.small_medium).color(k.c.text_base).wrap())
            .child(row().gap(6.0).center_y().flex_wrap().child(seen).child(snooze).child(mute)),
    )
}

fn placeholder(l: &Look, title: &str, body: &str) -> El {
    let k = &l.k;
    col()
        .key("detail-empty")
        .w_full()
        .pt(120.0)
        .gap(8.0)
        .items_center()
        .child(text(title.to_owned()).font(k.ty.body_medium).color(k.c.text_muted))
        .child(text(body.to_owned()).font(k.ty.small).color(k.c.text_faint).wrap().max_w(360.0))
}

/// A property chip: the card's, and anything shown beside it or like it.
pub(super) fn chip(l: &Look, key: &str) -> El {
    row().key(key.to_owned()).h(26.0).px(8.0).gap(6.0).center_y().radius(l.k.radius.md).border(1.0, l.k.c.border_weak).fill(l.k.c.layer_01)
}

/// A label: a pill in the accent, the card's and anything else's (a pull request's, say).
pub(super) fn label_pill(l: &Look, key: &str, words: String) -> El {
    row().key(key.to_owned()).h(26.0).px(9.0).center_y().radius(13.0).fill(l.tint(0.12)).child(text(words).font(l.k.ty.small_medium).color(l.accent))
}

/// An action drawn as a [`chip`], for one that sits among chips or chip-like controls. Disabled,
/// it takes no focus or press.
pub(super) fn chip_action(l: &Look, key: &str, enabled: bool) -> El {
    let k = &l.k;
    let chip = chip(l, key).role("button");
    if !enabled {
        return chip.disabled(true);
    }
    chip.focusable(true).press_on_return().focus_ring(2.0, 1.0, k.c.border_focus).cursor(rune::Cursor::Pointer).hover_fill(k.c.hover)
}

/// A property chip whose change of ours is still on its way: drawn in the accent, and with
/// help that says so.
fn syncing_chip(l: &Look, chip: El, sync: Option<Sync>) -> El {
    match sync {
        Some(Sync::Saving) => chip.border(1.0, l.accent.alpha(0.55)).fill(l.tint(0.06)).help("Salvando no Jira…").busy(true),
        Some(Sync::Confirming) => chip.help("O Jira aceitou; confirmando onde o card está…").busy(true),
        None => chip,
    }
}

/// A menu chip's chevron, or a loader in its place while its change settles.
fn chevron(l: &Look, sync: Option<Sync>) -> El {
    match sync {
        Some(st) => pending::syncing(l, st, 12.0),
        None => icon(&theme::CHEVRON_DOWN, 12.0).color(l.k.c.icon_faint),
    }
}

/// A loader at the head of a menu item that waits.
fn menu_loader(l: &Look, key: &str) -> El {
    Loader::new().size(13.0).build(&l.k).key(key.to_owned()).a11y_hidden()
}

fn head(s: &App, c: &Card, d: Option<&Detail>, l: &Look, layer: &mut Vec<El>) -> El {
    let k = &l.k;
    // Breadcrumb: project / parent / key, each a way out.
    let mut crumbs = row().w_full().gap(6.0).center_y().child(text(c.project_name.clone()).font(k.ty.small).color(k.c.text_faint).truncate().max_w(200.0));
    if let Some(p) = &c.parent {
        let (pk, pid) = (p.key.clone(), p.id.clone());
        crumbs = crumbs.child(text("/").font(k.ty.small).color(k.c.text_faint)).child(
            row()
                .key("crumb-parent")
                .gap(5.0)
                .center_y()
                .shrink()
                .min_w(0.0)
                .cursor(rune::Cursor::Pointer)
                .role("link")
                .on_press_tx(move |s: &mut App, tx| s.open_issue(&pk, &pid, tx))
                .child(text(p.key.clone()).font(l.mono(11.0)).color(k.c.text_muted))
                .child(text(p.summary.clone()).font(k.ty.small).color(k.c.text_muted).truncate().shrink().min_w(0.0)),
        );
    }
    let copy = IconButton::new(&theme::COPY).variant(IconButtonVariant::GhostMuted).control_size(ControlSize::Small).help("Copiar chave (Y)").on_press_tx(|s: &mut App, tx: &mut Tx| s.copy_key(false, tx)).build(k).key("copy-key");
    let link = IconButton::new(&theme::LINK).variant(IconButtonVariant::GhostMuted).control_size(ControlSize::Small).help("Copiar link (Shift Y)").on_press_tx(|s: &mut App, tx: &mut Tx| s.copy_key(true, tx)).build(k).key("copy-link");
    let rename = IconButton::new(&theme::PEN)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .help("Editar título (F2)")
        .on_press_tx(|s: &mut App, tx: &mut Tx| s.edit(TITLE, Place::Head, tx))
        .build(k)
        .key("edit-title");
    let web = IconButton::new(&theme::EXTERNAL).variant(IconButtonVariant::GhostMuted).control_size(ControlSize::Small).help("Abrir no Jira (O)").on_press_tx(|s: &mut App, tx: &mut Tx| s.open_in_browser(tx)).build(k).key("open-web");
    // An action among the properties: drawn as one of their chips, a loader in its icon's place
    // while the thread opens.
    let t3 = s.cfg.is_some().then(|| {
        let chip = chip_action(l, "open-t3", !s.t3_launching);
        if s.t3_launching {
            return chip.busy(true).child(menu_loader(l, "open-t3-loader")).child(text("Abrindo no T3 Code…").font(k.ty.small_medium).color(k.c.text_muted));
        }
        let (key, id) = (c.key.clone(), c.id.clone());
        chip.on_press(move |s: &mut App| s.open_in_t3(&key, &id))
            .child(icon(&theme::TERMINAL, 13.0).color(k.c.icon_faint))
            .child(text("Abrir no T3 Code").font(k.ty.small_medium).color(k.c.text_base))
    });
    // Shown from what's here while Jira (or GitHub) is read again for what's changed since: said
    // as long as any of it shows faded.
    let rereading = (d.is_some() && s.detail_refreshing(c)).then(|| pending::note(l, "detail-rereading", "atualizando"));
    let target = Target::Card { key: c.key.clone(), id: c.id.clone() };
    crumbs = crumbs
        .key("crumbs")
        .child(text("/").font(k.ty.small).color(k.c.text_faint))
        .child(text(c.key.clone()).font(l.mono(11.0)).color(k.c.text_muted))
        .child(el().grow(1.0))
        .children(rereading)
        .child(rename)
        .child(copy)
        .child(link)
        .child(web)
        .on_secondary_press(move |s: &mut App, at, tx| s.open_context(target.clone(), Some(at), tx));

    let mut title_font = k.ty.body_medium;
    title_font.size = 22.0;
    title_font.weight = 620.0;
    title_font.line_height = 29.0;
    title_font.tracking = -0.3;
    let title = edit::title(s, &c.key, l).unwrap_or_else(|| {
        let title = text(c.summary.clone()).key("title").font(title_font).color(k.c.text_strong).wrap().selectable(true).selection_color(k.selection());
        match s.pending_field(&c.key, TITLE) {
            Some((_, Some(st))) => pending::pulsing(title, st),
            _ => title,
        }
    });

    // Properties: the two you change are menus; the rest are facts. A change of ours still
    // settling shows on its own chip: a loader in the chevron's place, the accent while it's on
    // its way, faint once Jira took it and the card is being read again.
    let sync = s.card_sync(&c.key);
    let status = s.display_status(c);
    let status_trigger = syncing_chip(l, chip(l, "status-chip"), sync.status)
        .focusable(true)
        .focus_ring(2.0, 1.0, k.c.border_focus)
        .cursor(rune::Cursor::Pointer)
        .hover_fill(k.c.hover)
        .role("button")
        .label(match sync.status {
            Some(st) => format!("Status: {}, {}. Mudar (S)", status.name, pending::sync_word(st)),
            None => format!("Status: {}. Mudar (S)", status.name),
        })
        .on_press(|s: &mut App| s.open_menu(Open::Status))
        .child(theme::status_mark(l, status.category, 13.0))
        .child(text(status.name.clone()).font(k.ty.small_medium).color(k.c.text_base))
        .child(chevron(l, sync.status));
    let status_open = s.menu == Some(Open::Status);
    let mut status_menu = Menu::new("status-menu").trigger(status_trigger).open(status_open).on_close(|s: &mut App| s.menu = None).label("Mover para");
    if status_open {
        status_menu = status_items(status_menu, s, c, false, l);
    }
    let status = status_menu.build(k, layer);

    let who = match &c.assignee {
        Some(u) => row().gap(6.0).center_y().child(theme::avatar(l, &u.account_id, &u.name, 18.0)).child(text(u.name.clone()).font(k.ty.small_medium).color(k.c.text_base).truncate().max_w(160.0)),
        None => row().gap(6.0).center_y().child(theme::nobody(l, 16.0)).child(text("Sem responsável").font(k.ty.small).color(k.c.text_muted)),
    };
    let who = match sync.assignee {
        Some(st) => pending::pulsing(who, st),
        None => who,
    };
    let assignee_trigger = syncing_chip(l, chip(l, "assignee-chip"), sync.assignee)
        .focusable(true)
        .press_on_return()
        .focus_ring(2.0, 1.0, k.c.border_focus)
        .cursor(rune::Cursor::Pointer)
        .hover_fill(k.c.hover)
        .role("button")
        .label(match sync.assignee {
            Some(st) => format!("Responsável, {}. Mudar", pending::sync_word(st)),
            None => "Responsável. Mudar".to_owned(),
        })
        .on_press_tx(|s: &mut App, tx: &mut Tx| s.edit(ASSIGNEE, Place::Head, tx))
        .child(who)
        .child(chevron(l, sync.assignee));
    // The person picker opens under it (the menu too, from the board's `a`).
    let assignee_trigger = edit::popover(s, &c.key, ASSIGNEE, Place::Head, assignee_trigger, l, layer);
    let mine = s.me.as_ref().zip(c.assignee.as_ref()).is_some_and(|(me, a)| me.account_id == a.account_id);
    let mut assignee_menu = Menu::new("assignee-menu").trigger(assignee_trigger).open(s.menu == Some(Open::Assignee)).on_close(|s: &mut App| s.menu = None);
    if !mine {
        assignee_menu = assignee_menu.item(MenuItem::new("Pegar para mim").shortcut("I").on_select(|s: &mut App| s.take_it()));
    }
    if c.assignee.is_some() {
        assignee_menu = assignee_menu.item(MenuItem::new("Remover responsável").on_select(|s: &mut App| s.assign(None)));
    }
    let assignee = assignee_menu.build(k, layer);

    let fact = |key: &str, label: &str, value: String| {
        chip(l, key).child(text(label.to_owned()).font(k.ty.small).color(k.c.text_faint)).child(text(value).font(k.ty.small_medium).color(k.c.text_base).truncate().max_w(220.0))
    };
    // A chip of a field the person may change: pressed, its editor opens under it.
    let fields = s.editables_of(&c.key);
    let editable = |id: &str| fields.and_then(|f| f.get(id)).is_some_and(jbb_core::edit::Editable::editable);
    // An editor open under a chip keeps it, emptied or no longer editable meanwhile.
    let open_here = |id: &str| s.editor(&c.key, id).is_some_and(|e| e.place == Place::Head);
    let mut layer_edits = Vec::new();
    let mut editing_chip = |id: &str, label: String, chip: El| -> El {
        let id = id.to_owned();
        if !editable(&id) && !open_here(&id) {
            return chip;
        }
        let chip = chip
            .focusable(true)
            .press_on_return()
            .focus_ring(2.0, 1.0, k.c.border_focus)
            .cursor(rune::Cursor::Pointer)
            .hover_fill(k.c.hover)
            .role("button")
            .label(format!("{label}. Editar"))
            .on_press_tx({
                let id = id.clone();
                move |s: &mut App, tx: &mut Tx| s.edit(&id, Place::Head, tx)
            });
        edit::popover(s, &c.key, &id, Place::Head, chip, l, &mut layer_edits)
    };
    let mut props = row().key("props").w_full().gap(6.0).flex_wrap().child(status).child(assignee);
    if c.is_flagged() {
        // Pressed, the flag comes off (`!` too).
        let flag = chip(l, "flag-chip")
            .border(1.0, theme::flagged_edge(l))
            .fill(theme::flagged_fill(l, k.c.layer_01))
            .focusable(true)
            .press_on_return()
            .focus_ring(2.0, 1.0, k.c.border_focus)
            .cursor(rune::Cursor::Pointer)
            .hover_fill(k.c.hover)
            .role("button")
            .help("Remover impedimento (!)")
            .label("Com impedimento no Jira. Remover (!)")
            .on_press(|s: &mut App| s.toggle_flag());
        props = props.child(flag.child(theme::flag_mark(l, 13.0)).child(text("Impedimento").font(k.ty.small_medium).color(k.c.text_base)));
    }
    props = props.child(chip(l, "kind-chip").child(theme::kind_mark(l, c.kind.kind(), 13.0)).child(text(c.kind.name.clone()).font(k.ty.small_medium).color(k.c.text_base)));
    if let Some(p) = &c.priority {
        let mut ch = chip(l, "priority-chip");
        if let Some(m) = theme::priority_mark(l, p) {
            ch = ch.child(m);
        }
        props = props.child(editing_chip("priority", format!("Prioridade: {p}"), ch.child(text(p.clone()).font(k.ty.small_medium).color(k.c.text_base))));
    } else if editable("priority") || open_here("priority") {
        props = props.child(editing_chip("priority", "Sem prioridade".into(), chip(l, "priority-chip").child(text("Sem prioridade").font(k.ty.small).color(k.c.text_muted))));
    }
    if let Some(d) = d {
        // A change on its way shows in place of what was read.
        let pending = |id: &str| s.pending_field(&c.key, id).map(|(text, _)| text.to_owned());
        // The sprint as a field the person may change: the open one it's in. Its editor, open
        // under the chip, keeps it even if a reading no longer offers sprints.
        let is_sprint = |input: &jbb_core::capture::Input| matches!(input, jbb_core::capture::Input::Sprint(_));
        let sprint_field = fields.and_then(|f| f.list.as_ref()?.as_ref().ok()?.iter().find(|x| is_sprint(&x.field.input)));
        let sprint_id = sprint_field.map(|x| x.field.id.clone()).or_else(|| s.editing.as_ref().filter(|e| e.place == Place::Head && is_sprint(&e.field.input) && s.editor(&c.key, &e.field.id).is_some()).map(|e| e.field.id.clone()));
        let sprint = match sprint_id.as_deref().and_then(pending) {
            Some(text) => (!text.is_empty()).then_some(text),
            None => sprint_field.map_or_else(|| d.sprint.clone(), |x| Some(x.text()).filter(|t| !t.is_empty())),
        };
        // Its editor's popover only while it can be edited (or is open).
        let sprint_id = sprint_id.filter(|id| editable(id) || open_here(id));
        if let Some(sp) = sprint.or_else(|| sprint_id.as_deref().filter(|id| open_here(id)).map(|_| "—".to_owned())) {
            let chip = fact("sprint-chip", "Sprint", sp.clone());
            props = props.child(match &sprint_id {
                Some(id) => editing_chip(id, format!("Sprint: {sp}"), chip),
                None => chip,
            });
        }
        let points_id = fields.and_then(|f| f.points.clone());
        let points = match points_id.as_deref().and_then(pending) {
            Some(text) => (!text.is_empty()).then_some(text),
            None => d.points.map(format_points),
        };
        let points = points.or_else(|| points_id.as_deref().filter(|id| open_here(id)).map(|_| "—".to_owned()));
        if let Some(p) = points {
            let chip = fact("points-chip", "Pontos", p.clone());
            props = props.child(match &points_id {
                Some(id) => editing_chip(id, format!("Pontos: {p}"), chip),
                None => chip,
            });
        }
        let due = match pending("duedate") {
            Some(text) => (!text.is_empty()).then_some(text),
            None => d.due.as_deref().map(|due| due_label(due, s.wall_secs())),
        };
        if let Some(due) = due.or_else(|| open_here("duedate").then(|| "—".to_owned())) {
            props = props.child(editing_chip("duedate", format!("Prazo: {due}"), fact("due-chip", "Prazo", due)));
        }
    }
    if !c.labels.is_empty() || open_here("labels") {
        let labels = c.labels.iter().enumerate().map(|(i, label)| label_pill(l, &format!("label-{i}"), label.clone()));
        let labels = row().key("labels").gap(6.0).flex_wrap().radius(13.0).children(labels);
        props = props.child(editing_chip("labels", format!("Rótulos: {}", c.labels.join(", ")), labels));
    }
    layer.append(&mut layer_edits);
    let reporter = c.reporter.as_ref().map_or_else(String::new, |u| format!("Criado por {} {} · ", u.name, crate::ui::list::ago(c.created(), s.wall_secs())));
    let stamp = text(format!("{reporter}atualizado {}", crate::ui::list::ago(c.updated(), s.wall_secs()))).font(k.ty.small).color(k.c.text_faint);
    let triage = triage_bar(s, c, l, layer);
    let shortcuts = super::show_shortcuts(s).then(|| {
        let mut shortcuts: Vec<(&[&str], &str)> = vec![
            (&["Y"], "Copiar chave"),
            (&["Shift", "Y"], "Copiar link"),
            (&["B"], "Copiar branch"),
            (&["O"], "Abrir no Jira"),
            (&["S"], "Mudar status"),
            (&["A"], "Mudar responsável"),
            (&["F2"], "Editar título"),
            (&["Shift", "E"], "Editar descrição"),
        ];
        if s.me.is_some() && !mine {
            shortcuts.push((&["I"], "Pegar para mim"));
        }
        shortcuts.push((&["!"], if c.is_flagged() { "Remover impedimento" } else { "Adicionar impedimento" }));
        if d.is_some() {
            shortcuts.push((&["C"], "Comentar"));
        }
        super::hints(l, &shortcuts).key("card-shortcuts")
    });
    col().key("head").w_full().gap(12.0).child(crumbs).child(title).children(shortcuts).children(triage).child(props.children(t3)).child(stamp)
}

fn status_items(mut status_menu: Menu, s: &App, c: &Card, failed: bool, l: &Look) -> Menu {
    let req = s.status_req(&c.key);
    let mut choices = false; // anything drawn to choose (see `App::drawn_offer`)
    match s.transitions.get(&c.key) {
        Some(ts) if ts.is_empty() => status_menu = status_menu.item(MenuItem::new("Nenhuma transição disponível").disabled(true)),
        Some(ts) => {
            choices = true;
            for t in ts {
                let (tr, tr_key) = (t.clone(), c.key.clone());
                let label = if t.name == t.to.name { t.name.clone() } else { format!("{} → {}", t.name, t.to.name) };
                status_menu = status_menu.item(MenuItem::new(label).key(format!("transition-{}", t.id)).lead(theme::status_mark(l, t.to.category, 13.0)).on_select(move |s: &mut App| s.transition_from_menu(&tr_key, req, &tr)));
            }
        }
        None if s.advancing.contains(&c.key) => status_menu = status_menu.item(MenuItem::new("Aguardando o avanço terminar…").lead(menu_loader(l, "status-wait-walk")).disabled(true)),
        None if s.unconfirmed(&c.key) => status_menu = status_menu.item(MenuItem::new("Não deu para confirmar onde o card está. Feche e tecle R para tentar de novo.").disabled(true)),
        None if s.status_waits(&c.key) => status_menu = status_menu.item(MenuItem::new("Aguardando o Jira confirmar onde o card está…").lead(menu_loader(l, "status-wait-jira")).disabled(true)),
        None if failed => status_menu = status_menu.item(MenuItem::new("Não deu para carregar as transições").disabled(true)),
        None => status_menu = status_menu.item(MenuItem::new("Carregando transições…").lead(menu_loader(l, "status-wait-read")).disabled(true)),
    }
    // Later columns of each board that shows the card: reached through as many transitions as
    // it takes. Columns with no status of the card's project (deleted from Jira, say) can't be
    // reached and aren't offered.
    let boards = s.boards.get(&c.key).map(Vec::as_slice).unwrap_or_default();
    let live = s.boards_live.get(&c.key).map(Vec::as_slice).unwrap_or_default();
    for (b, name) in boards.iter().zip(board_labels(boards)) {
        let later = b.later_columns(&c.status.id, live);
        if later.is_empty() {
            continue;
        }
        choices = true;
        status_menu = status_menu.separator().group_label(format!("Avançar até · {name}"));
        for (i, col) in later {
            let (key, board, column) = (c.key.clone(), b.clone(), col.name.clone());
            status_menu = status_menu.item(
                MenuItem::new(col.name.clone())
                    .key(format!("advance-{}-{i}", b.id))
                    .a11y_label(format!("Avançar {} até {} no board {name}, passo a passo", c.key, col.name))
                    .on_select(move |s: &mut App| {
                        if s.offer_holds(&key, req) {
                            s.advance(&key, board.clone(), column.clone());
                        }
                    }),
            );
        }
    }
    if choices {
        s.drawing_offer.set(req);
    }
    status_menu
}

/// How each board reads in the status menu, never twice the same: a board whose name reads like
/// another's gets its number up front, where a cut-off label still shows it (numbers are unique and
/// have no space, so labels with one are too).
fn board_labels(boards: &[Board]) -> Vec<String> {
    let mut labels: Vec<String> = boards.iter().map(|b| b.name.clone()).collect();
    let mut numbered = vec![false; boards.len()];
    loop {
        let clash: Vec<usize> = (0..labels.len())
            .filter(|&i| !numbered[i] && labels.iter().enumerate().any(|(j, o)| j != i && o.to_lowercase() == labels[i].to_lowercase()))
            .collect();
        if clash.is_empty() {
            return labels;
        }
        for i in clash {
            labels[i] = format!("#{} {}", boards[i].id, boards[i].name);
            numbered[i] = true;
        }
    }
}

fn format_points(p: f64) -> String {
    if p.fract() == 0.0 { format!("{p:.0}") } else { format!("{p:.1}") }
}

/// "hoje", "amanhã", "em 3 dias", "2 d (atrasado)", "12 mar 2027": when `due` is, at `now`.
pub fn due_label(due: &str, now: i64) -> String {
    let Some(at) = time::parse(due) else { return due.to_owned() };
    let days = (at - now).div_euclid(86_400) + 1;
    match days {
        0 => "hoje".into(),
        1 => "amanhã".into(),
        d if d < 0 => format!("{} (atrasado)", time::relative(at, now)),
        d if d < 7 => format!("em {d} dias"),
        _ => time::absolute(at, 0).split(',').next().unwrap_or(due).to_owned(),
    }
}

/// When [`due_label`] next says something else, from `now`: the next turn of a day before the
/// due date, and while it's overdue, the next change of how long ago it was.
pub fn due_changes_at(due: &str, now: i64) -> Option<i64> {
    let at = time::parse(due)?;
    let day = now + (at - now).rem_euclid(86_400) + 1;
    let overdue = (at - now).div_euclid(86_400) + 1 < 0;
    Some(if overdue { time::relative_changes_at(at, now).map_or(day, |r| r.min(day)) } else { day })
}

fn section(l: &Look, key: &str, title: &str, count: Option<usize>) -> El {
    let k = &l.k;
    let mut r = row().key(key.to_owned()).w_full().pt(30.0).pb(10.0).gap(8.0).center_y().child(text(title.to_owned()).font(k.ty.small_medium).color(k.c.text_muted)).role("heading");
    if let Some(n) = count {
        r = r.child(text(n.to_string()).font(l.mono(11.0)).color(k.c.text_faint));
    }
    r.child(el().grow(1.0).h(1.0).fill(k.c.border_weak))
}

/// Markdown is parsed and laid out once per (text, theme); scrolling and re-renders reuse it.
pub(super) fn markdown(id: &str, src: &str, l: &Look) -> El {
    memo(format!("md-{id}"), (src, l.stamp), || {
        Markdown::new(src.to_owned())
            .style(MarkdownStyle::from_kit(&l.k).prose_width(MEASURE).link(l.link).muted(l.prose_muted))
            .selectable(true)
            .wrap_anywhere(true)
            .on_link_tx(|s: &mut App, url: &str, tx: &mut Tx| match issue_in(url) {
                Some(key) => s.open_key(key, tx),
                None => {
                    let _ = tx.open_url(url);
                }
            })
            .build(&l.k)
    })
}

/// `https://site.atlassian.net/browse/ABC-12` (and `?focusedCommentId=…`) opens here, not in a browser.
fn issue_in(url: &str) -> Option<&str> {
    let rest = url.split_once("/browse/")?.1;
    let key = rest.split(['?', '#', '/']).next()?;
    jbb_core::model::looks_like_key(key).then_some(key)
}

/// One line for a related card: status, relation (for links), key, title and assignee.
fn mini((key, id): (&str, &str), summary: &str, (category, status): (Category, Option<&str>), relation: Option<&str>, assignee: Option<&User>, l: &Look) -> El {
    let k = &l.k;
    let (open, open_id) = (key.to_owned(), id.to_owned());
    let menu = Target::Related { key: key.to_owned(), id: id.to_owned() };
    let mut said = relation.map_or(String::new(), |r| format!("{r} "));
    said.push_str(&format!("{key}: {summary}"));
    for part in [status, assignee.map(|u| u.name.as_str())].into_iter().flatten() {
        said.push_str(&format!(", {part}"));
    }
    let mut r = row()
        .key(format!("mini-{}-{key}", relation.unwrap_or("child")))
        .w_full()
        .h(34.0)
        .px(8.0)
        .gap(9.0)
        .center_y()
        .radius(k.radius.md)
        .hover_fill(k.c.hover)
        .cursor(rune::Cursor::Pointer)
        .focusable(true)
        .focus_ring(2.0, 1.0, k.c.border_focus)
        .press_on_return()
        .role("link")
        .label(said)
        .on_press_tx(move |s: &mut App, tx| s.open_issue(&open, &open_id, tx))
        .on_secondary_press(move |s: &mut App, at, tx| s.open_context(menu.clone(), Some(at), tx))
        .child(theme::status_mark(l, category, 13.0));
    if let Some(rel) = relation {
        r = r.child(text(rel.to_owned()).font(k.ty.small).color(k.c.text_faint).max_w(140.0).truncate());
    }
    r.child(text(key.to_owned()).font(l.mono(11.0)).color(k.c.text_muted))
        .child(text(summary.to_owned()).font(k.ty.ui).color(if category == Category::Done { k.c.text_muted } else { k.c.text_base }).truncate().shrink().min_w(0.0).grow(1.0))
        .children(assignee.map(|u| theme::avatar(l, &u.account_id, &u.name, 18.0)))
}

fn child_actions(s: &App, c: &Card, id: &str, l: &Look, layer: &mut Vec<El>) -> El {
    let k = &l.k;
    let label = format!("Ações de {}", c.key);
    let (key, issue) = (c.key.clone(), id.to_owned());
    let trigger = IconButton::new(&theme::MORE)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .help(label.clone())
        .on_press(move |s: &mut App| s.open_child_actions(&key, &issue))
        .build(k);
    let mut menu = Menu::new(format!("child-actions-{}", c.key)).trigger(trigger).label(label).placement(Placement::BottomEnd);
    let Some(Open::ChildActions { key, id: issue, status_failed, moving: false }) = &s.menu else { return menu.build(k, layer) };
    if key != &c.key || issue != id {
        return menu.build(k, layer);
    }
    menu = menu.open(true).on_close(|s: &mut App| s.menu = None);
    for (label, glyph, link) in [("Copiar chave", &theme::COPY, false), ("Copiar link", &theme::LINK, true)] {
        let (key, issue) = (key.clone(), issue.clone());
        menu = menu.item(MenuItem::new(label).lead(icon(glyph, 14.0)).on_select_tx(move |s: &mut App, tx| {
            if s.child_actions_hold(&key, &issue) {
                s.menu = None;
                s.copy_key_of(&key, link, tx);
            }
        }));
    }
    let (web_key, web_issue) = (key.clone(), issue.clone());
    menu = menu.item(MenuItem::new("Abrir no Jira").lead(icon(&theme::EXTERNAL, 14.0)).on_select_tx(move |s: &mut App, tx| {
        if s.child_actions_hold(&web_key, &web_issue) {
            s.menu = None;
            s.open_in_browser_for(&web_key, tx);
        }
    }));
    if !id.is_empty() && s.card(key).is_some_and(|card| card.id == id) {
        let can_take = s.me.as_ref().is_some_and(|me| c.assignee.as_ref().is_none_or(|a| a.account_id != me.account_id));
        if can_take || c.assignee.is_some() {
            menu = menu.separator();
        }
        if can_take {
            let (key, issue) = (key.clone(), issue.clone());
            menu = menu.item(MenuItem::new("Pegar para mim").key("take").on_select(move |s: &mut App| {
                if let Some(me) = s.me.clone() {
                    s.assign_child(&key, &issue, Some(me));
                }
            }));
        }
        if c.assignee.is_some() {
            let (key, issue) = (key.clone(), issue.clone());
            menu = menu.item(MenuItem::new("Remover responsável").key("unassign").on_select(move |s: &mut App| s.assign_child(&key, &issue, None)));
        }
        menu = status_items(menu.separator().group_label("Mover para"), s, c, *status_failed, l);
    } else {
        menu = menu.separator().item(MenuItem::new("Abra o card para acessar as opções de edição").disabled(true));
    }
    menu.build(k, layer)
}

/// The column child `c` of the open epic shows, pressed for where it can go from there. Plain
/// text when the window has no card of it to move (see [`child_actions`]).
fn child_column(s: &App, c: &Card, id: &str, l: &Look, layer: &mut Vec<El>) -> El {
    let k = &l.k;
    let column = s.column_label(&c.project_key, s.display_status(c));
    let name = text(column.clone()).font(k.ty.small_medium).color(k.c.text_base).truncate().shrink().min_w(0.0);
    let movable = !id.is_empty() && s.card(&c.key).is_some_and(|card| card.id == id);
    if !movable {
        return row()
            .key(format!("child-column-{}", c.key))
            .h(26.0)
            .px(8.0)
            .center_y()
            .max_w(180.0)
            .role("text")
            .label(format!("Coluna de {}: {column}", c.key))
            .child(name.color(k.c.text_muted));
    }
    let sync = s.card_sync(&c.key).status;
    let (key, issue) = (c.key.clone(), id.to_owned());
    let label = match sync {
        Some(st) => format!("Coluna de {}: {column}, {}. Mudar coluna", c.key, pending::sync_word(st)),
        None => format!("Coluna de {}: {column}. Mudar coluna", c.key),
    };
    let trigger = syncing_chip(l, chip(l, &format!("child-column-{}", c.key)), sync)
        .max_w(180.0)
        .focusable(true)
        .press_on_return()
        .focus_ring(2.0, 1.0, k.c.border_focus)
        .cursor(rune::Cursor::Pointer)
        .hover_fill(k.c.hover)
        .role("button")
        .label(label)
        .on_press(move |s: &mut App| s.open_child_move(&key, &issue))
        .child(name)
        .child(chevron(l, sync));
    let mut menu = Menu::new(format!("child-move-{}", c.key)).trigger(trigger).label(format!("Mover {} para", c.key)).placement(Placement::BottomEnd).min_width(240.0);
    if let Some(Open::ChildActions { key, id: issue, status_failed, moving: true }) = &s.menu
        && *key == c.key
        && issue == id
    {
        menu = status_items(menu.open(true).on_close(|s: &mut App| s.menu = None).group_label("Mover para"), s, c, *status_failed, l);
    }
    menu.build(k, layer)
}

fn reading(s: &App, d: &Detail, l: &Rc<Look>, layer: &mut Vec<El>) -> El {
    let k = &l.k;
    // The header shows the newest version of the card; the body is as of `d.card`.
    let c = s.card(&d.card.key).unwrap_or(&d.card);
    let mut page = col().key(format!("reading-{}", c.key)).w_full().child(head(s, c, Some(d), l, layer));
    // What the reading has (description, children, links, files, comments) fades while Jira is
    // read again for it; the header (the newest card) and the composer stay as they are.
    let stale = |e: El| e.opacity(if s.rereading(&d.card.key) { pending::STALE } else { 1.0 }).transition(Transition::opacity());

    // Being edited, or a change of ours on its way: that, not the reading.
    let description = match (edit::description(s, &c.key, l), s.pending_field(&c.key, DESCRIPTION)) {
        (Some(editor), _) => editor,
        (None, Some((text_now, sync))) => {
            let shown = if text_now.trim().is_empty() { text("Sem descrição.").font(k.ty.ui).color(k.c.text_faint) } else { markdown(&format!("desc-saving-{}", c.key), text_now, l) };
            match sync {
                Some(st) => pending::pulsing(shown, st),
                None => shown,
            }
        }
        (None, None) => stale(if d.description.trim().is_empty() {
            text("Sem descrição.").font(k.ty.ui).color(k.c.text_faint)
        } else {
            markdown(&format!("desc-{}", c.key), &d.description, l)
        }),
    };
    let editing_description = s.editor(&c.key, DESCRIPTION).is_some();
    let edit_description = (!editing_description).then(|| {
        Button::new("Editar")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .shortcut("shift+e")
            .on_press_tx(|s: &mut App, tx: &mut Tx| s.edit(DESCRIPTION, Place::Head, tx))
            .build(k)
            .key("edit-description")
    });
    page = page.child(
        col()
            .key("description")
            .w_full()
            .pt(18.0)
            .gap(4.0)
            .child(row().w_full().center_y().child(text("Descrição").font(k.ty.small_medium).color(k.c.text_muted)).child(el().grow(1.0)).children(edit_description))
            .child(description),
    );
    if let Some(fields) = edit::fields(s, c, l, layer) {
        // Read again with the last reading shown: said by the heading, not by fading the fields,
        // which already hold what a change of ours just saved.
        let rereading = s.editables_of(&c.key).is_some_and(|r| r.reading() && r.list.as_ref().is_some_and(Result::is_ok));
        let heading = section(l, "sec-fields", "Campos", None).children(rereading.then(|| pending::note(l, "fields-rereading", "atualizando")));
        page = page.child(heading).child(fields);
    }

    if !d.children.is_empty() || d.children_partial {
        // Each child as the window shows it now (a newer reading, a change of ours), if the window's
        // card under its key is still that child.
        let children: Vec<&Card> = d.children.iter().map(|x| s.card(&x.key).filter(|c| c.same_issue(x)).unwrap_or(x)).collect();
        let done = children.iter().filter(|x| s.display_status(x).category == Category::Done).count();
        let total = children.len();
        let mut body = col().w_full().gap(8.0);
        if total > 0 {
            body = body.child(
                el().w_full().h(3.0).radius(1.5).fill(k.c.border_weak).role("progressbar").label(format!("{done} de {total} filhos concluídos")).range_value(done as f64, 0.0, total as f64).child(el().w_frac(done as f32 / total as f32).h(3.0).radius(1.5).fill(l.done)),
            );
        }
        if d.children_partial {
            body = body.child(text("Não deu para ler os filhos agora; a lista pode estar incompleta.").font(k.ty.small).color(k.c.text_faint).wrap());
        }
        let epic = c.kind.kind() == Kind::Epic;
        let rows = children.into_iter().zip(&d.children).map(|(x, original)| {
            let status = s.display_status(x);
            let link = mini((&x.key, &x.id), &x.summary, (status.category, Some(&status.name)), None, x.assignee.as_ref(), l);
            if epic {
                let (key, issue) = (x.key.clone(), original.id.clone());
                let link = link.on_secondary_press(move |s: &mut App, _, _| s.open_child_actions(&key, &issue));
                row()
                    .key(format!("epic-child-{}", x.key))
                    .w_full()
                    .center_y()
                    .gap(4.0)
                    .child(link.grow(1.0).shrink().min_w(0.0))
                    .child(child_column(s, x, &original.id, l, layer))
                    .child(child_actions(s, x, &original.id, l, layer))
            } else {
                link
            }
        });
        page = page.child(section(l, "sec-children", "Filhos", Some(total))).child(stale(body.key("detail-children").child(col().w_full().children(rows))));
    }
    if !d.links.is_empty() {
        page = page.child(section(l, "sec-links", "Vínculos", Some(d.links.len())));
        let rows = d.links.iter().map(|lk| {
            // A link without a status (no permission to see it) shows as not started.
            let category = lk.status.as_ref().map_or(Category::ToDo, |st| st.category);
            mini((&lk.key, &lk.issue_id), &lk.summary, (category, lk.status.as_ref().map(|st| st.name.as_str())), Some(&lk.relation), None, l)
        });
        page = page.child(stale(col().key("detail-links").w_full().children(rows)));
    }
    page = page.children(development(s, c, l)).children(prs(s, c, l));
    if !d.attachments.is_empty() {
        page = page.child(section(l, "sec-files", "Anexos", Some(d.attachments.len())));
        let files = d.attachments.iter().enumerate().map(|(i, a)| {
            let url = a.url.clone();
            row()
                .key(format!("file-{i}"))
                .on_secondary_press(move |s: &mut App, at, tx| s.open_context(Target::File(url.clone()), Some(at), tx))
                .focusable(true)
                .focus_ring(2.0, 1.0, k.c.border_focus)
                .role("group")
                .label(format!("Anexo {}, {}", a.name, size_label(a.size)))
                .h(28.0)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .child(icon(&theme::PAPERCLIP, 13.0).color(k.c.icon_muted))
                .child(text(a.name.clone()).font(k.ty.small).color(k.c.text_base).truncate().shrink().min_w(0.0))
                .child(text(size_label(a.size)).font(l.mono(11.0)).color(k.c.text_faint))
        });
        page = page.child(stale(col().key("detail-files").w_full().children(files)));
    }

    // Those sent and shown below count too.
    page = page.child(section(l, "sec-comments", "Comentários", Some(d.comments.len() + s.posted_on(c).count())));
    for cm in &d.comments {
        let who = cm.author.as_ref();
        let name = who.map_or("Alguém".to_owned(), |u| u.name.clone());
        let av = who.map_or_else(|| theme::nobody(l, 26.0), |u| theme::avatar(l, &u.account_id, &u.name, 26.0));
        let id = cm.id.clone();
        let when = text(format!("{}{}", time::relative(cm.created(), s.wall_secs()), if cm.edited { " · editado" } else { "" })).font(k.ty.small).color(k.c.text_faint);
        page = page.child(stale(
            row()
                .key(format!("comment-{}", cm.id))
                .w_full()
                .pt(14.0)
                .gap(12.0)
                .child(el().self_start().child(av))
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(4.0)
                        .child(comment_head(l, name, when, Target::Comment(id)))
                        .child(markdown(&format!("comment-{}", cm.id), &cm.body, l)),
                ),
        ));
    }
    if d.missing_comments() {
        let note = match d.comments_total.checked_sub(d.comments.len()).filter(|&n| n > 0) {
            Some(missing) => format!("O Jira não entregou {missing} de {} comentários. Abra no navegador para ver todos.", d.comments_total),
            None => "Não deu para confirmar que todos os comentários foram carregados. Abra no navegador para ver todos.".to_owned(),
        };
        page = page.child(text(note).key("comments-missing").font(k.ty.small).color(k.c.text_faint).pt(14.0));
    }
    // Comments Jira took, until the card read again brings them in their place above.
    for (i, p) in s.posted_on(c).enumerate() {
        page = page.child(posted(s, &c.key, i, p, l));
    }
    page.child(composer(s, l))
}

fn development(s: &App, c: &Card, l: &Look) -> Option<El> {
    let p = s.development.get(Development::lookup_key(c))?;
    let k = &l.k;
    let faint = |t: String| text(t).font(k.ty.small).color(k.c.text_faint).wrap();
    let body = match &p.jira {
        None if is_issue_id(&c.id) => pending::development(l),
        None => return None,
        Some(Err(e)) => faint(e.clone()),
        Some(Ok(d)) => {
            let activity = |kind, count, singular, plural, detail: Option<String>| {
                (count > 0).then(|| {
                    let label = if count == 1 { singular } else { plural };
                    let label = format!("{count} {label}");
                    let expanded = p.expanded == Some(kind);
                    let issue = Development::lookup_key(c).to_owned();
                    let heading = row()
                        .key(format!("development-{kind:?}"))
                        .w_full()
                        .min_h(30.0)
                        .px(8.0)
                        .gap(8.0)
                        .center_y()
                        .flex_wrap()
                        .radius(k.radius.md)
                        .hover_fill(k.c.hover)
                        .cursor(rune::Cursor::Pointer)
                        .focusable(true)
                        .focus_ring(2.0, 1.0, k.c.border_focus)
                        .press_on_return()
                        .role("button")
                        .expanded(expanded)
                        .label(detail.as_ref().map_or_else(|| label.clone(), |d| format!("{label}, {d}")))
                        .on_press(move |s: &mut App| s.toggle_development_items(&issue, kind))
                        .child(icon(if expanded { &theme::CHEVRON_DOWN } else { &theme::CHEVRON_RIGHT }, 12.0).color(k.c.icon_faint).a11y_hidden())
                        .child(text(label).font(k.ty.ui).color(k.c.text_base))
                        .children(detail.map(faint));
                    let items = expanded.then(|| match p.items.get(&kind).map(|r| (&r.answer, r.reading)) {
                        None => faint("O Jira não indicou uma integração para listar esses itens.".into()),
                        Some((None, _)) => pending::note(l, "development-loading", "Carregando itens"),
                        Some((Some(Err(e)), _)) => faint(e.clone()),
                        // The last list, faded while it's read again, like the summary above.
                        Some((Some(Ok(d)), reading)) => col()
                            .key(format!("development-{kind:?}-items"))
                            .opacity(if reading { pending::STALE } else { 1.0 })
                            .transition(Transition::opacity())
                            .w_full()
                            .gap(3.0)
                            .children((kind == DevelopmentKind::Build && !d.items.is_empty())
                                .then(|| faint("Execuções vinculadas".into())))
                            .children(d.items.iter().enumerate().map(|(i, item)| development_item(kind, i, item, s.wall_secs(), l)))
                            .children(d.items.is_empty().then(|| faint("O Jira não retornou itens para esta categoria.".into())))
                            .children(d.partial.then(|| faint("O Jira retornou uma lista parcial.".into()))),
                    });
                    col().w_full().child(heading).children(items.map(|body| body.w_full().pl(20.0).pb(8.0)))
                })
            };
            let pr_state = d.pull_request_state.as_deref().map(development_state);
            let successful = d.successful_builds;
            let failed = d.failed_builds;
            let builds = [
                (successful > 0).then(|| format!("{successful} com sucesso")),
                (failed > 0).then(|| format!("{failed} {}", if failed == 1 { "falhou" } else { "falharam" })),
            ].into_iter().flatten().collect::<Vec<_>>().join(" · ");
            let rows = [
                activity(DevelopmentKind::Branch, d.branches, "ramificação", "ramificações", None),
                activity(DevelopmentKind::Commit, d.commits, "commit", "commits", d.last_commit.map(|at| time::relative(at, s.wall_secs()))),
                activity(DevelopmentKind::PullRequest, d.pull_requests, "pull request", "pull requests", pr_state.map(str::to_owned)),
                activity(DevelopmentKind::Build, d.builds, "compilação", "compilações", (!builds.is_empty()).then_some(builds)),
            ];
            if rows.iter().all(Option::is_none) && !d.partial {
                faint("Sem atividade de desenvolvimento vinculada no Jira.".into())
            } else {
                col()
                    .w_full()
                    .gap(2.0)
                    .children(rows.into_iter().flatten())
                    .children(d.partial.then(|| faint("O Jira retornou um resumo parcial.".into())))
            }
        }
    };
    let browser = s.cfg.as_ref().map(|cfg| {
        let url = cfg.browse_url(&c.key);
        development_link("development-jira", "Abrir card no Jira", l)
            .mt(4.0)
            .child(icon(&theme::EXTERNAL, 12.0).color(l.accent).a11y_hidden())
            .on_press_tx(move |_: &mut App, tx| {
                let _ = tx.open_url(&url);
            })
    });
    // The last answer (a summary, or why there's none), while it's read again: faded, like the
    // pull requests below.
    let stale = s.development_summary_stale(c);
    let body = body.key("detail-development").opacity(if stale { pending::STALE } else { 1.0 }).transition(Transition::opacity());
    // Keyed: a section showing up above (the fields, read later) doesn't draw it again from nothing.
    Some(col().key("development-section").w_full().child(section(l, "sec-development", "Desenvolvimento", None)).child(body).children(browser))
}

fn development_state(state: &str) -> &str {
    match state {
        "OPEN" => "Aberto",
        "DRAFT" => "Rascunho",
        "MERGED" => "Mesclado",
        "DECLINED" | "CLOSED" => "Fechado",
        "successful" | "SUCCESSFUL" | "SUCCESS" => "Sucesso",
        "failed" | "FAILED" | "FAILURE" => "Falhou",
        "in_progress" | "IN_PROGRESS" => "Em execução",
        "pending" | "PENDING" => "Pendente",
        "cancelled" | "CANCELLED" | "canceled" | "CANCELED" => "Cancelada",
        "skipped" | "SKIPPED" => "Ignorada",
        _ => "Estado desconhecido",
    }
}

fn development_item(kind: DevelopmentKind, i: usize, item: &DevelopmentItem, now: i64, l: &Look) -> El {
    let k = &l.k;
    let reference = item.reference.as_deref().and_then(|r| match kind {
        DevelopmentKind::Branch => Some(format!("Último commit {r}")),
        DevelopmentKind::Commit => (item.title != r).then(|| r.to_owned()),
        DevelopmentKind::PullRequest | DevelopmentKind::Build => Some(format!("#{}", r.trim_start_matches('#'))),
    });
    let metadata = [
        item.state.as_deref().map(development_state).map(str::to_owned),
        reference,
        item.source.clone(),
        item.branches.as_ref().map(|(from, to)| format!("{from} → {to}")),
        item.author.clone(),
        item.updated.map(|at| time::relative(at, now)),
        item.approved.map(|(approved, total)| format!("{approved}/{total} aprovaram")),
        item.files.map(|n| format!("{n} {}", if n == 1 { "arquivo" } else { "arquivos" })),
    ].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let title = match &item.url {
        // A pull request on GitHub opens here; anything else, in the browser.
        Some(url) if kind == DevelopmentKind::PullRequest && jbb_core::github::pr_ref(url).is_some() => {
            let url = url.clone();
            development_link(&format!("development-{kind:?}-{i}-link"), &item.title, l)
                .label(format!("{}. Ver pull request", item.title))
                .on_secondary_press({
                    let url = url.clone();
                    move |s: &mut App, at, tx| s.open_context(Target::Pr(url.clone()), Some(at), tx)
                })
                .on_press_tx(move |s: &mut App, tx| s.open_pr(&url, tx))
        }
        Some(url) => {
            let url = url.clone();
            development_link(&format!("development-{kind:?}-{i}-link"), &item.title, l)
                .child(icon(&theme::EXTERNAL, 12.0).color(l.accent).a11y_hidden())
                .on_press_tx(move |_: &mut App, tx| {
                    let _ = tx.open_url(&url);
                })
        }
        None => text(item.title.clone()).font(k.ty.small_medium).color(k.c.text_base).wrap(),
    };
    col().key(format!("development-{kind:?}-{i}")).w_full().pb(4.0).child(title)
        .children((!metadata.is_empty()).then(|| text(metadata).font(k.ty.small).color(k.c.text_faint).wrap()))
}

/// A link-like row titled `title`: what a press does is the caller's.
fn development_link(key: &str, title: &str, l: &Look) -> El {
    let k = &l.k;
    row()
        .key(key.to_owned())
        .min_h(24.0)
        .gap(5.0)
        .center_y()
        .radius(k.radius.md)
        .hover_fill(k.c.hover)
        .focusable(true)
        .focus_ring(2.0, 1.0, k.c.border_focus)
        .press_on_return()
        .cursor(rune::Cursor::Pointer)
        .role("link")
        .label(title.to_owned())
        .child(text(title.to_owned()).font(k.ty.small_medium).color(l.accent).wrap().shrink().min_w(0.0))
}

/// Pull requests in the optional GitHub repository, including possible matches.
fn prs(s: &App, c: &Card, l: &Look) -> Option<El> {
    let k = &l.k;
    let lookup = Development::lookup_key(c);
    let p = s.development.get(lookup)?;
    let faint = |t: String| text(t).font(k.ty.small).color(k.c.text_faint).wrap();
    let mut body = col().w_full();
    let count = match p.github.as_ref()? {
        Err(e) => {
            body = body.child(faint(e.clone()));
            None
        }
        Ok(f) => {
            if f.linked.is_empty() {
                body = body.child(faint(format!("Nenhum PR ligado ao card. B copia a branch sugerida: {}", jbb_core::github::branch(&c.key, &c.summary))));
            }
            // The search reads titles and bodies; of branches, only the suggested one.
            body = body.child(faint(format!("Em outra branch, um PR só aparece com {} no título ou na descrição.", c.key)));
            body = body.children(f.linked.iter().map(|pr| pr_row(pr, l)));
            if !f.possible.is_empty() {
                let open = p.open_possible;
                let issue = lookup.to_owned();
                body = body.child(
                    row()
                        .key("prs-possible")
                        .h(30.0)
                        .px(8.0)
                        .gap(7.0)
                        .center_y()
                        .radius(k.radius.md)
                        .hover_fill(k.c.hover)
                        .cursor(rune::Cursor::Pointer)
                        .focusable(true)
                        .focus_ring(2.0, 1.0, k.c.border_focus)
                        .role("button")
                        .expanded(open)
                        .label(format!("Possíveis, {}. {}", f.possible.len(), if open { "Esconder" } else { "Mostrar" }))
                        .on_press(move |s: &mut App| {
                            if let Some(p) = s.development.get_mut(&issue) {
                                p.open_possible = !p.open_possible;
                            }
                        })
                        .child(icon(if open { &theme::CHEVRON_DOWN } else { &theme::CHEVRON_RIGHT }, 12.0).color(k.c.icon_faint))
                        .child(text("Possíveis").font(k.ty.small).color(k.c.text_muted))
                        .child(text(f.possible.len().to_string()).font(l.mono(11.0)).color(k.c.text_faint)),
                );
                if open {
                    body = body.children(f.possible.iter().map(|pr| pr_row(pr, l)));
                }
            }
            Some(f.linked.len())
        }
    };
    // The last answer (or why there's none), while they're looked up again: faded.
    let stale = s.pull_requests_stale(c);
    // Keyed, as Desenvolvimento above.
    Some(col().key("prs-section").w_full().child(section(l, "sec-prs", "Pull requests do GitHub", count)).child(body.key("detail-prs").opacity(if stale { pending::STALE } else { 1.0 }).transition(Transition::opacity())))
}

/// One PR: its state, number and title, its review and its checks; a press shows it here.
fn pr_row(pr: &jbb_core::github::Pr, l: &Look) -> El {
    use jbb_core::github::Checks;
    let k = &l.k;
    let state = pr.state_label();
    let state_color = match pr.state.as_str() {
        "MERGED" => l.done,
        "CLOSED" => k.c.text_faint,
        _ if pr.is_draft => k.c.text_muted,
        _ => l.accent,
    };
    let checks = match pr.checks() {
        Checks::None => None,
        Checks::Passing => Some(("CI ok", k.c.text_faint)),
        Checks::Pending => Some(("CI rodando", k.c.text_faint)),
        Checks::Failing => Some(("CI falhou", k.c.danger.fg)),
    };
    let mut said = format!("PR {} {}: {state}", pr.number, pr.title);
    for part in [pr.review_label(), checks.map(|(t, _)| t)].into_iter().flatten() {
        said.push_str(&format!(", {part}"));
    }
    let url = pr.url.clone();
    let menu_url = pr.url.clone();
    row()
        .key(format!("pr-{}", pr.number))
        .on_secondary_press(move |s: &mut App, at, tx| s.open_context(Target::Pr(menu_url.clone()), Some(at), tx))
        .w_full()
        .h(34.0)
        .px(8.0)
        .gap(9.0)
        .center_y()
        .radius(k.radius.md)
        .hover_fill(k.c.hover)
        .cursor(rune::Cursor::Pointer)
        .focusable(true)
        .focus_ring(2.0, 1.0, k.c.border_focus)
        .press_on_return()
        .role("link")
        .label(format!("{said}. Ver pull request"))
        .on_press_tx(move |s: &mut App, tx| s.open_pr(&url, tx))
        .child(text(state).font(k.ty.small_medium).color(state_color))
        .child(text(format!("#{}", pr.number)).font(l.mono(11.0)).color(k.c.text_muted))
        .child(text(pr.title.clone()).font(k.ty.ui).color(k.c.text_base).truncate().shrink().min_w(0.0).grow(1.0))
        .children(pr.review_label().map(|r| text(r).font(k.ty.small).color(k.c.text_faint)))
        .children(checks.map(|(t, color)| text(t).font(k.ty.small).color(color)))
}

fn size_label(b: u64) -> String {
    match b {
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1 << 20) as f64),
        b if b >= 1 << 10 => format!("{} KB", b >> 10),
        b => format!("{b} B"),
    }
}

/// A comment Jira took (the `i`th sent to `key`), as it'll show once the card is read again:
/// by me, just now, a little faint with a faint loader by its time while the card is.
fn posted(s: &App, key: &str, i: usize, p: &Posted, l: &Look) -> El {
    let checking = s.rereading(key);
    let k = &l.k;
    let (name, av) = match &s.me {
        Some(u) => (u.name.clone(), theme::avatar(l, &u.account_id, &u.name, 26.0)),
        None => ("Você".to_owned(), theme::nobody(l, 26.0)),
    };
    let when = row().gap(6.0).center_y().child(text("agora").font(k.ty.small).color(k.c.text_faint)).children(checking.then(|| pending::syncing(l, Sync::Confirming, 11.0)));
    row()
        .key(format!("posted-{key}-{i}"))
        .w_full()
        .pt(14.0)
        .gap(12.0)
        .opacity(if checking { 0.72 } else { 1.0 })
        .role("group")
        .label(if checking { format!("Comentário seu, enviado; {}", pending::sync_word(Sync::Confirming)) } else { "Comentário seu, enviado".to_owned() })
        .busy(checking)
        .transition(rune::Transition::offset(0.0, 6.0).combined(rune::Transition::opacity()))
        .child(el().self_start().child(av))
        .child(col().grow(1.0).shrink().min_w(0.0).gap(4.0).child(comment_head(l, name, when, if p.id().is_empty() { Target::Sent(p.body.clone()) } else { Target::Comment(p.id().to_owned()) })).child(markdown(&format!("posted-{key}-{i}"), &p.body, l)))
}

/// A comment's author and time: where its menu opens (its body keeps the menus of its
/// selection and links), focusable so the Menu key reaches it.
fn comment_head(l: &Look, name: String, when: El, target: Target) -> El {
    let k = &l.k;
    let said = format!("Comentário de {name}");
    row()
        .gap(8.0)
        .center_y()
        .focusable(true)
        .focus_ring(2.0, 1.0, k.c.border_focus)
        .role("group")
        .label(said)
        .on_secondary_press(move |s: &mut App, at, tx| s.open_context(target.clone(), Some(at), tx))
        .child(text(name).font(k.ty.small_medium).color(k.c.text_base))
        .child(when)
}

fn composer(s: &App, l: &Rc<Look>) -> El {
    let k = &l.k;
    let sending = s.selected.as_ref().is_some_and(|key| s.is_sending(key));
    let area = TextArea::new(&s.composer)
        .label("Novo comentário")
        .placeholder(format!("Escreva um comentário… Markdown funciona. {} Enter envia.", super::COMMAND))
        .width(None)
        .auto_grow(3, 14)
        .disabled(sending)
        .on_edit(|s: &mut App| &mut s.composer)
        .on_key(|s: &mut App, ev: &rune::KeyEvent, tx: &mut Tx| {
            if ev.key == rune::Key::Enter && (ev.mods.cmd || ev.mods.ctrl) {
                s.send_comment(tx);
                return true;
            }
            if ev.key == rune::Key::Escape {
                tx.blur();
                return true;
            }
            false
        })
        .build(k)
        .key("composer");
    let send = Button::new(if sending { "Enviando…" } else { "Comentar" });
    // While it goes, a loader before the word: the press was taken.
    let look = Rc::clone(l);
    let send = if sending { send.label_with(move |font, ink| row().gap(7.0).center_y().child(Loader::new().size(13.0).color(ink).build(&look.k).a11y_hidden()).child(text("Enviando…").font(font).color(ink))) } else { send };
    let send = send
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Regular)
        .disabled(sending || s.composer.text.trim().is_empty())
        .shortcut("mod+enter")
        .on_press_tx(|s: &mut App, tx: &mut Tx| s.send_comment(tx));
    let send = if s.shortcuts_visible && (s.composer.focused || super::show_shortcuts(s)) { send.show_shortcut() } else { send };
    let send = send.build(k).key("send-comment");
    col().key("composer-box").w_full().pt(20.0).gap(10.0).child(area).child(row().w_full().child(el().grow(1.0)).child(send))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boards_never_read_the_same() {
        let b = |id: u64, name: &str| Board { id, name: name.into(), columns: Vec::new(), ..Default::default() };
        let labels = board_labels(&[b(42, "Pagamentos"), b(7, "Pagamentos"), b(77, "Pagamentos #42"), b(3, "Outro")]);
        assert_eq!(labels, ["#42 Pagamentos", "#7 Pagamentos", "Pagamentos #42", "Outro"]);
        let labels = board_labels(&[b(42, "Pagamentos"), b(7, "Pagamentos"), b(77, "#42 Pagamentos")]);
        assert_eq!(labels, ["#42 Pagamentos", "#7 Pagamentos", "#77 #42 Pagamentos"]);
    }
}

#[cfg(test)]
mod due_tests {
    use super::*;

    #[test]
    fn a_due_date_s_label_changes_exactly_when_its_time_says() {
        let due = "2027-01-20";
        let at = time::parse(due).expect("a date");
        // Every 7 s from ten days before to ten days after, each second near the day's turn. The
        // labels only move on (never back to one said before): the same a second before `next`,
        // the same all along. At `next` it says something else, or `next` is the turn of a day
        // counted from the date (where a label far off may still say the same).
        let nows = (at - 10 * 86_400..at + 10 * 86_400).step_by(7).chain(at - 86_400 - 5..at - 86_400 + 5);
        let mut changed = 0;
        for now in nows {
            let said = due_label(due, now);
            let next = due_changes_at(due, now).expect("a date");
            assert!(next > now, "{now}: {next}");
            assert_eq!(due_label(due, next - 1), said, "{now}: same till {next}");
            let moved = due_label(due, next) != said;
            assert!(moved || (at - next).rem_euclid(86_400) == 86_399, "{now}: nothing turns at {next}");
            changed += usize::from(moved);
        }
        assert!(changed > 0);
    }
}
