//! The editors of a card's fields, where they show (see `state::edit`): the title and the
//! description in place, any other field in a popover by what was pressed, and the card's
//! fields listed under its description.

use jbb_core::capture::Input;
use jbb_core::edit::Editable;
use jbb_core::model::Card;
use rune::{El, KeyEvent, Tx, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Loader, Placement, Popover, ScrollBar, TextArea, TextInput};

use super::pending;
use crate::state::{ASSIGNEE, App, DESCRIPTION, Editing, Place, TITLE, typed};
use crate::theme::{self, Look};

/// The key of the editor's text field: typing in it is never a shortcut (see `shell`).
pub const INPUT: &str = "edit-input";

/// The most a field's row shows of long text.
const ROW_TEXT: usize = 240;

fn editing(s: &mut App) -> &mut Editing {
    s.editing.as_mut().expect("editing")
}

/// Keys of the editor's text field: Enter saves (Ctrl Enter in long text and in a picker of
/// many, where Enter turns the choice under the keys on or off), Escape closes, the arrows move
/// along a picker, the choice kept in sight.
fn keys(input: &Input) -> impl Fn(&mut App, &KeyEvent, &mut Tx) -> bool + 'static {
    let (long, picker) = (*input == Input::LongText, !typed(input));
    // The choice under the keys kept in sight, and said, as focus on it would be.
    let step = |s: &mut App, by: isize, tx: &mut Tx| {
        s.edit_step(by);
        let Some(e) = &s.editing else { return };
        tx.scroll_into_view(format!("edit-choice-{}", e.at));
        if let Some(c) = e.choices(s.me.as_ref()).into_iter().nth(e.at) {
            tx.announce(if c.chosen { format!("{}, escolhido", c.label) } else { c.label }, rune::LiveRegion::Polite);
        }
    };
    move |s: &mut App, ev: &KeyEvent, tx: &mut Tx| {
        let ctrl = ev.mods.ctrl || ev.mods.cmd;
        match ev.key {
            rune::Key::Escape => {
                if !tx.key_repeat() {
                    s.escape_edit(tx);
                }
                true
            }
            rune::Key::Down if picker => {
                step(s, 1, tx);
                true
            }
            rune::Key::Up if picker => {
                step(s, -1, tx);
                true
            }
            rune::Key::Enter if long && !ctrl => false,
            rune::Key::Enter => {
                if !tx.key_repeat() {
                    if picker && !ctrl { s.edit_choose_at() } else { s.save_edit() }
                }
                true
            }
            _ => false,
        }
    }
}

/// The editor's text: a line, or Markdown over lines.
fn input(e: &Editing, l: &Look, placeholder: &str) -> El {
    let k = &l.k;
    let label = if typed(&e.field.input) { e.field.name.clone() } else { format!("Buscar em {}", e.field.name) };
    if e.field.input == Input::LongText {
        let rows = if e.field.id == DESCRIPTION { (8, 30) } else { (4, 14) };
        return TextArea::new(&e.text)
            .label(label)
            .placeholder("Markdown funciona.")
            .width(None)
            .auto_grow(rows.0, rows.1)
            .on_edit(|s: &mut App| &mut editing(s).text)
            .on_change(|s: &mut App, tx: &mut Tx| s.edit_typed(tx))
            // Return makes a new line, as everywhere in long text.
            .on_submit(|s: &mut App, tx: &mut Tx| {
                editing(s).text.insert("\n");
                s.edit_typed(tx);
            })
            .on_key(keys(&e.field.input))
            .build(k)
            .key(INPUT);
    }
    TextInput::new(&e.text)
        .label(label)
        .placeholder(placeholder.to_owned())
        .width(None)
        .on_edit(|s: &mut App| &mut editing(s).text)
        .on_change(|s: &mut App, tx: &mut Tx| s.edit_typed(tx))
        .on_key(keys(&e.field.input))
        .build(k)
        .key(INPUT)
}

fn placeholder(input: &Input) -> &'static str {
    match input {
        Input::Date => "AAAA-MM-DD",
        Input::DateTime => "AAAA-MM-DD HH:MM",
        Input::Parent => "ABC-123",
        Input::Number => "0",
        Input::Labels => "rótulos separados por espaço",
        Input::User | Input::Users => "Nome ou e-mail",
        _ => "Filtrar",
    }
}

/// Why it can't go, or what Jira said.
fn problem(e: &Editing, l: &Look) -> Option<El> {
    e.problem.as_ref().map(|p| text(p.clone()).key("edit-problem").font(l.k.ty.small).color(if e.discarding { l.k.c.text_muted } else { l.k.c.danger.fg }).wrap())
}

/// Save and cancel, and the keys that do them.
fn buttons(s: &App, e: &Editing, l: &Look) -> El {
    let k = &l.k;
    let save_keys = match () {
        _ if e.many() => format!("Enter marca · {} Enter salva", super::COMMAND),
        _ if e.field.input == Input::LongText => format!("{} Enter salva", super::COMMAND),
        _ => "Enter salva".to_owned(),
    };
    let save = Button::new("Salvar").variant(ButtonVariant::Submit).control_size(ControlSize::Small).on_press(|s: &mut App| s.save_edit()).build(k).key("edit-save");
    let cancel = Button::new("Cancelar").variant(ButtonVariant::Ghost).control_size(ControlSize::Small).on_press_tx(|s: &mut App, tx: &mut Tx| s.cancel_edit(tx)).build(k).key("edit-cancel");
    let hint = (s.shortcuts_visible || e.field.input == Input::LongText).then(|| text(format!("{save_keys} · Esc cancela")).font(k.ty.small).color(k.c.text_faint));
    row().w_full().gap(8.0).center_y().children(hint).child(el().grow(1.0)).child(cancel).child(save)
}

/// The choices of a picker, the one under the keys lit; a multiple choice marks those on.
fn picker(s: &App, e: &Editing, l: &Look) -> El {
    let k = &l.k;
    let choices = e.choices(s.me.as_ref());
    let mut rows = col().key("edit-choices").w_full().gap(1.0).role("listbox").label(e.field.name.clone());
    for (i, c) in choices.iter().enumerate() {
        let value = c.value.clone();
        let mark = if c.chosen { icon(&theme::CHECKS, 13.0).color(l.accent) } else { el().w(13.0).h(13.0) };
        rows = rows.child(
            row()
                .key(format!("edit-choice-{i}"))
                .w_full()
                .h(28.0)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(k.radius.sm)
                .fill(if i == e.at { k.c.hover } else { rune::Color::TRANSPARENT })
                .hover_fill(k.c.hover)
                .cursor(rune::Cursor::Pointer)
                .role("option")
                .label(if c.chosen { format!("{}, escolhido", c.label) } else { c.label.clone() })
                .on_press(move |s: &mut App| s.edit_choose(&value))
                .child(mark)
                .child(text(c.label.clone()).font(k.ty.small).color(k.c.text_base).truncate().shrink().min_w(0.0)),
        );
    }
    if e.people_searching() {
        rows = rows.child(row().key("edit-searching").h(28.0).px(8.0).gap(8.0).center_y().child(Loader::new().size(13.0).build(k).a11y_hidden()).child(text("Buscando pessoas…").font(k.ty.small).color(k.c.text_muted)));
    } else if let Some(Err(why)) = &e.people {
        rows = rows.child(text(format!("Não deu para buscar pessoas: {why}")).key("edit-people-failed").font(k.ty.small).color(k.c.danger.fg).wrap());
    } else if choices.is_empty() {
        rows = rows.child(text(if e.searches() && e.text.text.trim().is_empty() { "Digite um nome para buscar." } else { "Nada encontrado." }).key("edit-none").font(k.ty.small).color(k.c.text_faint).px(8.0));
    }
    let list = col().key("edit-choices-scroll").w_full().max_h(240.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(rows).scroll_bar(k);
    let mut body = col().w_full().gap(8.0).child(input(e, l, placeholder(&e.field.input))).child(list).children(problem(e, l));
    if e.many() {
        body = body.child(buttons(s, e, l));
    }
    body
}

/// The editor of `e`'s field, by what it takes.
fn body(s: &App, e: &Editing, l: &Look) -> El {
    if !typed(&e.field.input) {
        return picker(s, e, l);
    }
    col().key("edit-body").w_full().gap(8.0).child(input(e, l, placeholder(&e.field.input))).children(problem(e, l)).child(buttons(s, e, l))
}

/// `trigger`, with the editor of field `id` of card `key` in a popover under it while that's
/// open at `place`.
pub fn popover(s: &App, key: &str, id: &str, place: Place, trigger: El, l: &Look, layer: &mut Vec<El>) -> El {
    let Some(e) = s.editor(key, id).filter(|e| e.place == place) else { return trigger };
    Popover::new(format!("edit-{}-{id}", if place == Place::Head { "head" } else { "fields" }))
        .trigger(trigger)
        .open(true)
        .placement(Placement::BottomStart)
        .label(format!("Editar {}", e.field.name))
        .on_close_tx(|s: &mut App, tx: &mut Tx| s.dismiss_edit(tx))
        .child(body(s, e, l))
        .build(&l.k, layer)
}

/// The title being edited, in its place.
pub fn title(s: &App, key: &str, l: &Look) -> Option<El> {
    let e = s.editor(key, TITLE)?;
    let k = &l.k;
    let field = TextInput::new(&e.text)
        .label("Título")
        .large()
        .width(None)
        .on_edit(|s: &mut App| &mut editing(s).text)
        .on_change(|s: &mut App, tx: &mut Tx| s.edit_typed(tx))
        .on_key(keys(&Input::Text))
        .build(k)
        .key(INPUT);
    Some(col().key("title-edit").w_full().gap(6.0).child(field).children(problem(e, l)).child(buttons(s, e, l)))
}

/// An editor of card `c` whose place shows only with its detail (the description, the fields,
/// some chips), while the detail isn't here (another issue took its key, say): what it holds,
/// to copy or cancel.
pub fn loose(s: &App, c: &Card, l: &Look) -> Option<El> {
    let e = s.editing.as_ref().filter(|e| s.editor(&c.key, &e.field.id).is_some())?;
    let in_head = e.place == Place::Head && [TITLE, ASSIGNEE, "priority", "labels"].contains(&e.field.id.as_str());
    if in_head {
        return None;
    }
    let k = &l.k;
    let name = text(e.field.name.clone()).font(k.ty.small_medium).color(k.c.text_muted);
    // The editor itself, a picker's choices too; one of a single choice saves on choosing, but
    // can be cancelled here.
    let cancel = (!typed(&e.field.input) && !e.many()).then(|| buttons(s, e, l));
    Some(col().key("loose-edit").w_full().gap(8.0).pt(18.0).child(name).child(body(s, e, l)).children(cancel))
}

/// The description being edited, in its place.
pub fn description(s: &App, key: &str, l: &Look) -> Option<El> {
    let e = s.editor(key, DESCRIPTION)?;
    Some(col().key("description-edit").w_full().gap(8.0).child(input(e, l, "")).children(problem(e, l)).child(buttons(s, e, l)))
}

/// The card's fields the person may change, each with what it holds (or a change of ours on
/// its way); pressed, its editor opens. Those empty show on asking.
pub fn fields(s: &App, c: &Card, l: &Look, layer: &mut Vec<El>) -> Option<El> {
    let k = &l.k;
    let read = s.editables_of(&c.key);
    let note = |key: &str, t: String, color| text(t).key(key.to_owned()).font(k.ty.small).color(color).wrap();
    let list = read.and_then(|r| r.list.as_ref()?.as_ref().ok()).map_or(&[][..], Vec::as_slice);
    // An editor of these fields whose field isn't listed (left the form, or the form is being
    // read again under a new key) keeps a row, for what was written.
    let orphan = s.editing.as_ref().filter(|e| e.place == Place::Fields && s.editor(&c.key, &e.field.id).is_some() && !list.iter().any(|x| x.field.id == e.field.id));
    let orphan = orphan.map(|e| field_row(s, c, &Editable { field: e.field.clone(), value: e.then.clone(), lossy: None }, l, layer));
    // Read again after failing: the new reading, not the old failure, is what's said.
    let status = match read.and_then(|r| r.list.as_ref()) {
        None | Some(Err(_)) if read.is_some_and(|r| r.reading()) => Some(row().key("fields-reading").gap(8.0).center_y().child(Loader::new().size(13.0).build(k).a11y_hidden()).child(note("fields-reading-text", "Lendo os campos…".into(), k.c.text_muted))),
        None => None,
        Some(Err(e)) => Some(note("fields-failed", format!("Não deu para ler os campos: {e}"), k.c.text_faint)),
        Some(Ok(_)) => None,
    };
    if !read.is_some_and(|r| r.list.as_ref().is_some_and(Result::is_ok)) {
        return match (status, orphan) {
            (None, None) => None,
            (status, orphan) => Some(col().key("fields").w_full().gap(4.0).children(status).children(orphan)),
        };
    }
    let shown = |x: &Editable| x.field.id != TITLE && x.field.id != DESCRIPTION;
    let busy = |x: &Editable| s.editor(&c.key, &x.field.id).is_some() || s.pending_field(&c.key, &x.field.id).is_some();
    let empty = list.iter().filter(|x| shown(x) && x.text().is_empty() && !busy(x)).count();
    let mut rows = col().key("fields").w_full().gap(1.0);
    for x in list.iter().filter(|x| shown(x) && (s.empty_fields || !x.text().is_empty() || busy(x))) {
        rows = rows.child(field_row(s, c, x, l, layer));
    }
    rows = rows.children(orphan);
    if read.is_some_and(|r| r.missed) {
        rows = rows.child(note("fields-sprints-missed", "Não deu para ler as sprints agora; tento de novo em meio minuto, ou já com R.".into(), k.c.text_faint));
    }
    if empty > 0 {
        let label = if s.empty_fields { "Ocultar campos vazios".to_owned() } else { if empty == 1 { "Mostrar 1 campo vazio".to_owned() } else { format!("Mostrar {empty} campos vazios") } };
        rows = rows.child(
            Button::new(label)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut App| s.empty_fields = !s.empty_fields)
                .build(k)
                .key("fields-empty"),
        );
    }
    Some(rows)
}

fn field_row(s: &App, c: &Card, x: &Editable, l: &Look, layer: &mut Vec<El>) -> El {
    let k = &l.k;
    let id = x.field.id.clone();
    let pending = s.pending_field(&c.key, &id);
    let mut value = pending.map_or_else(|| x.text(), |(t, _)| t.to_owned());
    if value.chars().count() > ROW_TEXT {
        value = value.chars().take(ROW_TEXT).collect::<String>() + "…";
    }
    let (said, color) = if value.is_empty() { ("Nenhum".to_owned(), k.c.text_faint) } else { (value, k.c.text_base) };
    let mut shown = text(said.clone()).font(k.ty.small).color(color).wrap().shrink().min_w(0.0).grow(1.0);
    if let Some((_, Some(sync))) = pending {
        shown = pending::pulsing(shown, sync);
    }
    let why = match &x.lossy {
        Some(kind) => Some(format!("Só no Jira: tem {kind}")),
        None if !x.editable() => Some("Só no Jira".to_owned()),
        None => None,
    };
    let name = text(x.field.name.clone()).font(k.ty.small).color(k.c.text_muted).w(150.0).truncate();
    let mut r = row().key(format!("field-{id}")).w_full().min_h(30.0).px(8.0).py(5.0).gap(12.0).radius(k.radius.md).child(name).child(shown);
    match why {
        Some(why) => {
            r = r.role("group").label(format!("{}: {said}. {why}", x.field.name)).child(text(why).font(k.ty.small).color(k.c.text_faint).truncate().max_w(180.0));
        }
        None => {
            let open = id.clone();
            r = r
                .focusable(true)
                .focus_ring(2.0, 1.0, k.c.border_focus)
                .press_on_return()
                .cursor(rune::Cursor::Pointer)
                .hover_fill(k.c.hover)
                .role("button")
                .label(format!("{}: {said}. Editar", x.field.name))
                .on_press_tx(move |s: &mut App, tx: &mut Tx| s.edit(&open, Place::Fields, tx))
                .child(icon(&theme::PEN, 12.0).color(k.c.icon_faint));
        }
    }
    popover(s, &c.key, &id, Place::Fields, r, l, layer)
}
