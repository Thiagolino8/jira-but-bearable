//! The list pane: the open list's cards, grouped by status where that helps, built only where
//! the viewport is.

use std::borrow::Cow;
use std::rc::Rc;

use jbb_core::inbox::{Band, Signal};
use jbb_core::model::Card;
use jbb_core::time;
use rune::{El, GrowthSpec, ScrollSpec, Transition, Tx, col, el, icon, memo, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Menu, MenuItem, ScrollBar};

use super::pending;
use crate::filters::{self, Dim};
use crate::state::{App, CardSync, Menu as Open, Note, Row, Shown, Target, cards};
use crate::theme::{self, Look};

pub const WIDTH: f32 = 392.0;
const CARD_H: f32 = 62.0;
/// A card of "Agora": its reasons on a line of their own.
const NOW_H: f32 = 88.0;
const GROUP_H: f32 = 32.0;

pub fn pane(s: &App, l: &Rc<Look>, layer: &mut Vec<El>) -> El {
    let k = &l.k;
    let view = s.view(&s.current);
    let total = s.cards().len();
    let count = if s.filter().is_some() {
        let shown = if s.grouped() || s.in_inbox() {
            s.rows.iter().filter_map(|r| match r {
                Row::Group(_, n) | Row::Band(_, n) => Some(n),
                _ => None,
            }).sum::<usize>()
        } else {
            s.rows.len()
        };
        format!("{shown} de {total}")
    } else {
        total.to_string()
    };
    // Every waiting sign below reads this one value: nothing to show yet (the skeleton stands
    // in), or cards shown while they're read again (faded, under a sweep).
    let shown = s.shown();
    let status = status_note(&shown, l, "list-status", s.wall_secs());
    let shortcuts = super::show_shortcuts(s).then(|| {
        let mut shortcuts: Vec<(&[&str], &str)> = vec![
            (&["J / ↓"], "Próximo card"),
            (&["K / ↑"], "Card anterior"),
            (&["F"], "Filtrar"),
            (&["R"], "Recarregar"),
        ];
        shortcuts.push((&["X"], "Marcar"));
        if s.in_inbox() {
            shortcuts.push((&["U"], "Desfazer triagem"));
            if s.rows.iter().any(|r| matches!(r, Row::Band(Band::Later, _))) {
                shortcuts.push((&["Tab"], "Pode esperar"));
            }
        } else {
            shortcuts.push((&["V"], "Ver quadro"));
        }
        super::hints(l, &shortcuts).key("list-shortcuts").pt(6.0)
    });
    let header = col()
        .key("list-header")
        .w_full()
        .px(16.0)
        .pt(14.0)
        .pb(10.0)
        .gap(2.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(text(view.map_or(String::new(), |v| v.title.clone())).font(k.ty.body_medium).color(k.c.text_strong).truncate().shrink())
                // Not read yet: how many isn't known, not zero (as on the board).
                .child(if shown.count_known() { text(count).font(l.mono(11.0)).color(k.c.text_faint) } else { pending::bone(l, 9.0, 0).w(18.0) }.key("list-count"))
                .child(el().grow(1.0))
                .child(status)
                .child(filter_menu(s, l, layer))
                .children((!s.in_inbox()).then(|| super::board::switch(s, l))),
        )
        .children(super::work_scope(s, l))
        .child(match bulk_bar(s, l, layer) {
            Some(bar) => bar,
            None => text(view.map_or(String::new(), |v| v.hint.clone())).font(k.ty.small).color(k.c.text_faint).truncate(),
        })
        .children(shortcuts)
        .children(active_filters(s, l));

    let body = if s.rows.is_empty() && shown.skeleton() {
        pending::list(l, s.grouped() || s.in_inbox(), CARD_H, GROUP_H).grow(1.0).min_h(0.0).clip_fade(0.0, 0.0, 0.0, 64.0)
    } else if s.rows.is_empty() {
        empty(s, l)
    } else {
        col()
            .key("list-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec { stick_bottom: false })
            .child(
                col()
                    .key("list-rows")
                    .w_full()
                    .opacity(if shown.faded() { pending::STALE } else { 1.0 })
                    .transition(Transition::opacity())
                    .pb(24.0)
                    .growth(GrowthSpec::default())
                    .virtual_rows(s.rows.len(), CARD_H, row_key, {
                        let l = Rc::clone(l);
                        move |s: &App, i| build_row(s, i, &l)
                    })
                    .virtual_rows_version(s.rows_version),
            )
            .scroll_bar(k)
    };
    pending::leaves_at_once(col().key("list-pane"))
        .w(WIDTH)
        .h_full()
        .min_h(0.0)
        .fill(k.c.bg_base)
        .border_sides([0.0, 1.0, 0.0, 0.0], k.c.border_weak)
        .child(header)
        .child(pending::sweep(l, "list-sweep", shown.refreshing(), "Atualizando a lista"))
        .child(pending::of_list("list-body", &s.current, s.opening(), body))
}

/// The funnel next to the list's title: a menu of every value the list's cards have, by
/// dimension, each a checkbox.
pub(super) fn filter_menu(s: &App, l: &Look, layer: &mut Vec<El>) -> El {
    let k = &l.k;
    let f = s.filter();
    let active = f.is_some_and(|f| !f.is_empty());
    let trigger = IconButton::new(&theme::FUNNEL)
        .variant(if active { IconButtonVariant::Ghost } else { IconButtonVariant::GhostMuted })
        .control_size(ControlSize::Small)
        .help("Filtrar lista (F)")
        .on_press(|s: &mut App| s.open_menu(Open::Filter))
        .build(k)
        .key("filter-button");
    // The dot that says filters are on: inside the button (the menu's trigger keeps its role).
    let trigger = if active { trigger.child(el().absolute(18.0, 3.0).w(6.0).h(6.0).radius(3.0).fill(l.accent).a11y_hidden()) } else { trigger };
    let open = s.menu == Some(Open::Filter);
    let mut menu = Menu::new("filter-menu").trigger(trigger).open(open).on_close(|s: &mut App| s.menu = None).label("Filtrar lista").min_width(240.0);
    if !open {
        return menu.build(k, layer);
    }
    let at = s.filter_at();
    let mut any = false;
    for d in Dim::ALL {
        let choices = s.filter_choices(d);
        // A dimension every card shares narrows nothing, unless it's already chosen.
        if choices.len() < 2 && !f.is_some_and(|f| f.narrows(d)) {
            continue;
        }
        any = true;
        menu = menu.group_label(d.label());
        for c in choices {
            let at = at.clone();
            let c = c.clone();
            menu = menu.item(
                MenuItem::new(c.label.clone())
                    .key(format!("filter-{d:?}-{}", c.key))
                    .a11y_label(format!("{}: {}, {} {}", d.label(), c.label, c.count, if c.count == 1 { "card" } else { "cards" }))
                    .checked(c.checked)
                    .badge(c.count.to_string())
                    .on_select(move |s: &mut App| s.toggle_filter(&at, d, &c)),
            );
        }
    }
    if !any {
        menu = menu.item(MenuItem::new("Nada para filtrar nesta lista").disabled(true));
    }
    if active {
        menu = menu.separator().item(MenuItem::new("Limpar filtros").key("filter-clear").on_select(move |s: &mut App| {
            s.edit_filter(&at, filters::Edit::ClearAll);
            s.menu = None;
        }));
    }
    menu.build(k, layer)
}

/// In the hint's place while cards are marked: how many, and what can be done to all of them.
fn bulk_bar(s: &App, l: &Look, layer: &mut Vec<El>) -> Option<El> {
    if !s.bulk_on() {
        return None;
    }
    let k = &l.k;
    let n = s.marked_keys().len();
    let reveal = super::show_shortcuts(s);
    let button = |label: &str, shortcut: &str, open: Option<bool>| {
        let b = Button::new(label).variant(ButtonVariant::Outline).control_size(ControlSize::Small).shortcut(shortcut);
        let b = match open {
            Some(open) => b.expanded(open),
            None => b,
        };
        if reveal { b.show_shortcut() } else { b }
    };

    let status_open = s.menu == Some(Open::BulkStatus);
    let trigger = button("Status", "S", Some(status_open)).on_press(|s: &mut App| s.open_bulk_menu(Open::BulkStatus)).build(k).key("bulk-status");
    let mut status = Menu::new("bulk-status-menu").trigger(trigger).open(status_open).on_close(|s: &mut App| s.menu = None).label(format!("Mover {} para", cards(n))).min_width(320.0);
    if status_open {
        let t = s.bulk_targets();
        // Nothing chosen before every card's answer is in: the counts would still change.
        let waiting = t.loading > 0;
        for (to, count) in &t.options {
            let to = to.clone();
            let item = MenuItem::new(to.name.clone())
                .key(format!("bulk-to-{}", to.id))
                .lead(theme::status_mark(l, to.category, 13.0))
                .badge(format!("{count}/{n}"))
                .a11y_label(format!("{}: {count} de {n} cards podem ir", to.name))
                .disabled(waiting);
            status = status.item(item.on_select(move |s: &mut App| s.bulk_transition(&to)));
        }
        if t.loading > 0 {
            status = status.item(MenuItem::new(format!("Carregando transições de {}…", cards(t.loading))).key("bulk-loading").disabled(true));
        } else if t.options.is_empty() {
            status = status.item(MenuItem::new("Nenhuma transição disponível").key("bulk-none").disabled(true));
        }
        if t.unknown > 0 {
            status = status.item(MenuItem::new(format!("{} sem opções agora. Reabra para tentar de novo.", cards(t.unknown))).key("bulk-unknown").disabled(true));
        }
    }
    let status = status.build(k, layer);

    let assignee_open = s.menu == Some(Open::BulkAssignee);
    let trigger = button("Responsável", "A", Some(assignee_open)).on_press(|s: &mut App| s.open_bulk_menu(Open::BulkAssignee)).build(k).key("bulk-assignee");
    let mut assignee = Menu::new("bulk-assignee-menu").trigger(trigger).open(assignee_open).on_close(|s: &mut App| s.menu = None).label(format!("Responsável de {}", cards(n)));
    if s.me.is_some() {
        assignee = assignee.item(MenuItem::new("Pegar para mim").key("bulk-take").shortcut("I").on_select(|s: &mut App| s.bulk_take()));
    }
    assignee = assignee.item(MenuItem::new("Remover responsável").key("bulk-unassign").on_select(|s: &mut App| s.bulk_assign(None)));
    let assignee = assignee.build(k, layer);

    let icon_button = |glyph, help: &str| IconButton::new(glyph).variant(IconButtonVariant::GhostMuted).control_size(ControlSize::Small).help(help);
    let copy = icon_button(&theme::COPY, "Copiar chaves (Y) · links (Shift Y)").on_press_tx(|s: &mut App, tx: &mut Tx| s.bulk_copy(false, tx)).build(k).key("bulk-copy");
    let flag = icon_button(&theme::FLAG, if s.bulk_all_flagged() { "Remover impedimento (!)" } else { "Adicionar impedimento (!)" }).on_press(|s: &mut App| s.bulk_toggle_flag()).build(k).key("bulk-flag");
    let web = icon_button(&theme::EXTERNAL, "Abrir todos no Jira (O)").on_press_tx(|s: &mut App, tx: &mut Tx| s.bulk_open(tx)).build(k).key("bulk-open");
    let clear = icon_button(&theme::CLOSE, "Desmarcar todos (Esc)").on_press(|s: &mut App| {
        s.clear_marks();
    });
    let clear = clear.build(k).key("bulk-clear");
    Some(
        row()
            .key("bulk-bar")
            .w_full()
            .pt(4.0)
            .gap(6.0)
            .center_y()
            .role("toolbar")
            .label(format!("Ações para {} {}", cards(n), if n == 1 { "marcado" } else { "marcados" }))
            .child(text(format!("{n} {}", if n == 1 { "marcado" } else { "marcados" })).key("bulk-count").font(k.ty.small_medium).color(l.accent))
            .child(status)
            .child(assignee)
            .child(el().grow(1.0))
            .child(flag)
            .child(copy)
            .child(web)
            .child(clear),
    )
}

/// One chip per filtered dimension under the title; its × drops that dimension.
pub(super) fn active_filters(s: &App, l: &Look) -> Option<El> {
    let k = &l.k;
    let f = s.filter()?;
    let at = s.filter_at();
    let chips = f.dims().map(|d| {
        let at = at.clone();
        row()
            .key(format!("filter-chip-{d:?}"))
            .h(24.0)
            .pl(8.0)
            .pr(4.0)
            .gap(4.0)
            .center_y()
            .radius(k.radius.md)
            .border(1.0, k.c.border_weak)
            .fill(k.c.layer_01)
            .max_w(WIDTH - 32.0)
            .child(text(filters::summary(d, s.filter_choices(d))).font(k.ty.small).color(k.c.text_base).truncate().shrink().min_w(0.0))
            .child(
                IconButton::new(&theme::CLOSE)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Mini)
                    .label(format!("Remover filtro de {}", d.label()))
                    .on_press(move |s: &mut App| {
                        s.edit_filter(&at, filters::Edit::Clear(d));
                    })
                    .build(k)
                    .key(format!("filter-chip-x-{d:?}")),
            )
    });
    Some(row().key("filter-chips").w_full().pt(6.0).gap(6.0).flex_wrap().children(chips))
}

fn row_key(s: &App, i: usize) -> Cow<'_, str> {
    match s.rows.get(i) {
        Some(Row::Group(cat, _)) => Cow::Owned(format!("group-{cat:?}")),
        Some(Row::Band(b, _)) => Cow::Owned(format!("band-{b:?}")),
        Some(Row::InboxMore { .. }) => Cow::Borrowed("inbox-more-row"),
        Some(Row::Note(_)) => Cow::Owned(format!("note-{i}")),
        Some(Row::Card(c)) => Cow::Owned(format!("row-{}", s.cards().get(*c).map_or("", |c| c.key.as_str()))),
        None => Cow::Borrowed("row-none"),
    }
}

fn build_row(s: &App, i: usize, l: &Look) -> El {
    match s.rows.get(i) {
        Some(Row::Group(cat, n)) => {
            let cat = *cat;
            let view = s.current.clone();
            group(l, cat.label(), *n, s.group_open(cat), Some(theme::status_mark(l, cat, 12.0).a11y_hidden()))
                .on_press(move |s: &mut App| s.toggle_group(&view, cat))
        }
        Some(Row::Band(band, n)) => {
            let band = *band;
            let header = group(l, band.title(), *n, s.inbox.band_open(band), None)
                .on_press(move |s: &mut App| s.toggle_band(band));
            if band == Band::Later {
                header.description("Tab abre ou recolhe esta seção quando nenhum controle está em foco")
            } else {
                header
            }
        }
        Some(Row::InboxMore { count, first }) => {
            let Some(card) = s.cards().get(*first) else { return el() };
            let key = format!("row-{}", card.key);
            let verb = if *count == 1 { "pede" } else { "pedem" };
            row().w_full().px(8.0).child(
                Button::new(format!("Ver mais {} que {verb} atenção", cards(*count)))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .icon(&theme::CHEVRON_DOWN)
                    .on_press_tx(move |s: &mut App, tx| {
                        if !s.inbox.band_open(Band::Next) {
                            s.toggle_band(Band::Next);
                        }
                        tx.scroll_center_in("list-scroll", key.clone());
                    })
                    .build(&l.k)
                    .key("inbox-more"),
            )
        }
        Some(Row::Note(t)) => note(l, t),
        Some(Row::Card(c)) => {
            let Some(card) = s.cards().get(*c) else { return el() };
            let selected = s.selected.as_deref() == Some(card.key.as_str());
            let marked = s.is_marked(&card.key);
            let me = s.me.as_ref().map(|u| u.account_id.as_str());
            let (why, tall) = reasons(s, card);
            let sync = s.card_sync(&card.key);
            let displayed = s.display_card(card);
            let card = displayed.as_ref();
            // Outside the memo: it changes with the clock, the card unchanged (see `ui::labels_change_at`).
            let age = time::relative(card.updated(), s.wall_secs());
            memo(&card.key, (card, selected, marked, l.stamp, me, &why, tall, sync, &age), || card_row(card, selected, marked, me, &why, tall, sync, &age, l))
        }
        None => el(),
    }
}

fn group(l: &Look, title: &str, n: usize, open: bool, mark: Option<El>) -> El {
    let k = &l.k;
    row()
        .w_full()
        .h(GROUP_H)
        .px(16.0)
        .pt(8.0)
        .gap(7.0)
        .center_y()
        .focusable(true)
        .focus_ring(2.0, 1.0, k.c.border_focus)
        .cursor(rune::Cursor::Pointer)
        .hover_fill(k.c.hover)
        .role("button")
        .expanded(open)
        .label(format!("{title}, {n} {}", if n == 1 { "card" } else { "cards" }))
        .child(icon(if open { &theme::CHEVRON_DOWN } else { &theme::CHEVRON_RIGHT }, 12.0).color(k.c.icon_faint).a11y_hidden())
        .children(mark)
        .child(text(title.to_owned()).font(k.ty.small_medium).color(k.c.text_muted).a11y_hidden())
        .child(text(n.to_string()).font(l.mono(11.0)).color(k.c.text_faint).a11y_hidden())
}

fn note(l: &Look, t: &str) -> El {
    let k = &l.k;
    row().w_full().px(16.0).py(6.0).child(text(t.to_owned()).font(k.ty.small).color(k.c.text_faint).wrap())
}

/// The inbox's reasons for a card, as chips: two in "Agora" (on a line of their own), one in
/// "Em seguida"; in "Aguardando resposta", who it waits for; and whether its comments weren't
/// all read.
fn reasons(s: &App, c: &Card) -> (Vec<String>, bool) {
    let Some((scored, facts, band)) = s.inbox_scored(c) else { return (Vec::new(), false) };
    let n = match band {
        Some(Band::Now) => 2,
        Some(Band::Next) => 1,
        Some(Band::Waiting) => return (scored.reasons.iter().filter(|r| r.signal == Signal::Waiting).map(|r| r.text.clone()).collect(), false),
        _ => 0,
    };
    // "leitura parcial" takes one of the band's places: it's what the comment reason can't say.
    let partial = facts.comments_partial && n > 0;
    let mut why: Vec<String> = scored.reasons.iter().take(n - usize::from(partial)).map(|r| r.text.clone()).collect();
    if partial {
        why.push("leitura parcial".into());
    }
    (why, band == Some(Band::Now))
}

/// "agora", "há 5 min", "ontem", "em 12 mar": `time::relative` read as a past moment, at `now`.
pub fn ago(at: i64, now: i64) -> String {
    let r = time::relative(at, now);
    if r == "agora" || r == "ontem" {
        r
    } else if r.ends_with(" min") || r.ends_with(" h") || r.ends_with(" d") {
        format!("há {r}")
    } else {
        format!("em {r}")
    }
}

fn reason_chip(l: &Look, t: &str) -> El {
    let k = &l.k;
    row().h(20.0).px(7.0).center_y().radius(k.radius.md).fill(l.tint(0.12)).child(text(t.to_owned()).font(k.ty.small_medium).color(l.accent).truncate().max_w(220.0))
}

/// `me`: the signed-in account, whose avatar would only repeat on every row of "Meu trabalho".
/// `why`: the inbox's reasons; `tall`: on a line of their own (else the first stands in for the
/// parent). `sync`: changes of ours still settling, each shown on the field it changes.
/// `marked`: in the cards a bulk action takes (see `state::bulk`). `age`: how long since it
/// changed ("5 min").
#[allow(clippy::too_many_arguments)]
pub fn card_row(c: &Card, selected: bool, marked: bool, me: Option<&str>, why: &[String], tall: bool, sync: CardSync, age: &str, l: &Look) -> El {
    let k = &l.k;
    let key = c.key.clone();
    let target = Target::Card { key: c.key.clone(), id: c.id.clone() };
    let summary = text(c.summary.clone()).font(k.ty.ui_medium).color(if c.status.category == jbb_core::Category::Done { k.c.text_muted } else { k.c.text_base }).truncate().shrink().min_w(0.0);
    let mut meta = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(theme::kind_mark(l, c.kind.kind(), 12.0))
        .child(text(c.key.clone()).font(l.mono(11.0)).color(k.c.text_muted))
        .child(text(c.status.name.clone()).font(k.ty.small).color(l.category(c.status.category)).truncate().max_w(140.0));
    if let (false, Some(w)) = (tall, why.first()) {
        meta = meta.child(reason_chip(l, w));
    } else if let Some(p) = &c.parent {
        meta = meta.child(text("·").font(k.ty.small).color(k.c.text_faint)).child(text(p.summary.clone()).font(k.ty.small).color(k.c.text_faint).truncate().shrink().min_w(0.0));
    }
    let who = match &c.assignee {
        // Changing to me: shown all the same, so the change has somewhere to show.
        Some(u) if me == Some(u.account_id.as_str()) && sync.assignee.is_none() => None,
        Some(u) => Some(theme::avatar(l, &u.account_id, &u.name, 20.0)),
        None => Some(theme::nobody(l, 18.0)),
    };
    let who = who.map(|w| match sync.assignee {
        Some(st) => pending::pulsing(w, st),
        None => w,
    });
    // Beside the avatar, a loader that stays when Reduce Motion stills the breathing.
    let assigning = sync.assignee.map(|st| pending::syncing(l, st, 12.0).key("card-assigning"));
    let trailing = col()
        .gap(5.0)
        .items_end()
        .child(text(age.to_owned()).font(k.ty.small).color(k.c.text_faint))
        .child(row().gap(6.0).center_y().children(c.is_flagged().then(|| theme::flag_mark(l, 12.0).key("card-flag"))).children(c.priority.as_deref().and_then(|p| theme::priority_mark(l, p))).children(assigning).children(who));
    let h = if tall { NOW_H } else { CARD_H };
    let bar = el().absolute(0.0, 10.0).w(2.5).h(h - 20.0).radius(1.25).fill(if selected { l.accent } else { l.accent.alpha(0.0) });
    let fill = match (selected, marked) {
        (true, _) => k.c.layer_02,
        (false, true) => l.tint(0.08),
        (false, false) => k.c.layer_02.alpha(0.0),
    };
    row()
        .key(format!("card-{}", c.key))
        .w_full()
        .h(h)
        .pl(14.0)
        .pr(14.0)
        .gap(10.0)
        .center_y()
        .fill(fill)
        .hover_fill(k.c.hover)
        .cursor(rune::Cursor::Pointer)
        .role("option")
        .checked(selected)
        .label({
            let mut said = format!("{} {}", c.key, c.summary);
            if c.is_flagged() {
                said.push_str(", com impedimento");
            }
            if marked {
                said.push_str(", marcado");
            }
            if let Some(sync) = pending::sync_said(sync) {
                said.push_str(&format!(", {sync}"));
            }
            if !why.is_empty() {
                said.push_str(&format!(". {}", why.join(", ")));
            }
            said
        })
        .busy(sync != CardSync::default())
        .on_press_tx(move |s: &mut App, tx| s.click_row(&key, tx))
        .on_secondary_press(move |s: &mut App, at, tx| s.open_context(target.clone(), Some(at), tx))
        .child(bar)
        .child(el().pt(13.0).self_start().child(match sync.status {
            // The ring turns while the new status is on its way.
            Some(st) => pending::syncing(l, st, 15.0),
            // Marked: the check takes the status's place (its name stays below the title).
            None if marked => icon(&theme::MARKED, 15.0).color(l.accent),
            None => theme::status_mark(l, c.status.category, 15.0),
        }))
        .child(col().grow(1.0).shrink().min_w(0.0).gap(5.0).child(summary).child(meta).children(tall.then(|| row().gap(6.0).children(why.iter().map(|w| reason_chip(l, w))))))
        .child(trailing)
}

/// The header's word on the reading of what's shown (see [`Shown::note`]), keyed `key`, at `now`.
pub fn status_note(shown: &Shown, l: &Look, key: &str, now: i64) -> El {
    let k = &l.k;
    match shown.note() {
        Note::Loading => pending::note(l, key, "carregando"),
        Note::Refreshing => pending::note(l, key, "atualizando"),
        Note::Failed => text("Falhou ao atualizar").font(k.ty.small).color(k.c.danger.fg).key(key.to_owned()),
        Note::Fresh(ms) => text(format!("atualizado {}", ago(ms.div_euclid(1000), now))).font(k.ty.small).color(k.c.text_faint).key(key.to_owned()),
        // As tall as the words it stands for: the header doesn't jump when they come.
        Note::Nothing => text("").font(k.ty.small).key(key.to_owned()),
    }
}

fn empty(s: &App, l: &Look) -> El {
    let k = &l.k;
    let list = s.list();
    let (title, body) = match list {
        // Cards kept from before the failure, all filtered out: the filters are what hides them.
        Some(x) if x.error.is_some() && s.cards().is_empty() => ("Não deu para carregar", x.error.clone().unwrap_or_default()),
        Some(x) if x.loading && x.fetched_ms == 0 => ("Carregando…", String::new()),
        None => ("Carregando…", String::new()),
        _ if s.filter().is_some() && !s.cards().is_empty() => ("Nenhum card com estes filtros", "Mude os filtros (F) ou limpe-os para ver a lista toda.".to_owned()),
        _ if s.in_inbox() => ("Nada pede sua atenção agora", "Cards com correção, comentário novo, prazo perto ou parados há tempo demais aparecem aqui.".to_owned()),
        _ => ("Nada por aqui", "Quando aparecer algo nesta lista, ele surge aqui.".to_owned()),
    };
    col()
        .key("list-empty")
        .w_full()
        .grow(1.0)
        .padding(28.0)
        .gap(6.0)
        .child(text(title).font(k.ty.ui_medium).color(k.c.text_muted))
        .child(text(body).font(k.ty.small).color(k.c.text_faint).wrap())
}
