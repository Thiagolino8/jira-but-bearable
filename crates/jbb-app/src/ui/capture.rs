//! The quick capture form (Ctrl N): project, type, and the fields Jira asks for.

use jbb_core::capture::{self, Field, Input};
use rune::{El, KeyEvent, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog, ScrollBar, Select, SelectAppearance, Loader, TextArea, TextInput};

use crate::state::{App, Capture};
use crate::theme::Look;

const NOBODY: &str = "Ninguém";
const ME: &str = "Eu";
const DEFAULT: &str = "Padrão do Jira";
const NONE: &str = "—";
const SUMMARY: &str = "summary";

fn draft(s: &mut App) -> &mut Capture {
    s.capture.as_mut().expect("capturing")
}

/// Ctrl Enter sends from any field; Enter too from a one-line one. A held key sends once.
fn keys(one_line: bool) -> impl Fn(&mut App, &KeyEvent, &mut Tx) -> bool + 'static {
    move |s: &mut App, ev: &KeyEvent, tx: &mut Tx| {
        if ev.key == rune::Key::Enter && (one_line || ev.mods.ctrl || ev.mods.cmd) {
            if !tx.key_repeat() {
                s.submit_capture(false);
            }
            return true;
        }
        false
    }
}

/// `room`: the window's height, about: the fields scroll past what fits.
pub fn view(s: &App, l: &Look, room: f32, layer: &mut Vec<El>) {
    let Some(c) = s.capture.as_ref().filter(|c| c.open) else { return };
    let k = &l.k;
    // The selects' menus go above the dialog (they open over it).
    let mut menus = Vec::new();
    let mut body = col().key("capture-fields").w_full().px(20.0).pb(4.0).gap(12.0);
    let project = TextInput::new(&c.project)
        .label("Projeto")
        .placeholder("ABC")
        .width(None)
        // A sending that may have created the card is looked for in its project.
        .disabled(c.sending || c.unsure())
        .on_edit(|s: &mut App| &mut draft(s).project)
        .on_change(|s: &mut App, tx: &mut Tx| s.capture_edited(tx))
        .on_key(keys(true))
        .build(k)
        .key("capture-project");
    body = body.child(labeled(l, "Projeto", project));

    // The summary shows from the start, where the focus goes: typing at once never lands in the
    // project while the type's fields load.
    let mut kind = None;
    let mut rest = Vec::new();
    match c.kinds() {
        None if jbb_core::jira::project_key(&c.project_key()).is_ok() => rest.push(waiting(l, "Lendo os tipos do projeto…")),
        None => {}
        Some(Err(e)) => rest.push(problem(l, e)),
        Some(Ok((project_id, kinds))) => {
            let names: Vec<&str> = kinds.iter().map(|k| k.name.as_str()).collect();
            let current = kinds.iter().find(|k| k.id == c.kind).map(|k| k.name.as_str());
            let select = Select::new("capture-kind", &names)
                .label("Tipo")
                .appearance(SelectAppearance::Field)
                .fill()
                .current(current)
                .open(c.menu.as_deref() == Some("kind"))
                .disabled(c.sending)
                .on_toggle(|s: &mut App| toggle(s, "kind"))
                .on_close(|s: &mut App| draft(s).menu = None)
                .on_choose(|s: &mut App, name: &str, _: &mut Tx| s.choose_kind(name))
                .build(k, &mut menus)
                .required(true);
            kind = Some(labeled(l, "Tipo", select));
            match c.fields() {
                None if kinds.is_empty() => rest.push(problem(l, "Nenhum tipo de card pode ser criado neste projeto.")),
                None => rest.push(waiting(l, "Lendo os campos do tipo…")),
                Some(Err(e)) => rest.push(problem(l, e)),
                Some(Ok(fields)) => match capture::blocker(fields) {
                    Some(f) => {
                        let url = s.cfg.as_ref().map(|cfg| format!("{}/secure/CreateIssue!default.jspa?pid={project_id}&issuetype={}", cfg.base_url(), c.kind));
                        rest.push(blocked(l, &f.name, url));
                    }
                    None => rest.extend(fields.iter().filter(|f| f.id != SUMMARY).map(|f| field(c, f, l, &mut menus))),
                },
            }
        }
    }
    let summary = c.fields().and_then(|f| f.as_ref().ok()).and_then(|f| f.iter().find(|f| f.id == SUMMARY)).cloned();
    let summary = summary.unwrap_or_else(|| Field { id: SUMMARY.into(), name: "Resumo".into(), input: Input::Text, required: true, default: false });
    body = body.children(kind).child(field(c, &summary, l, &mut menus)).children(rest);

    // Above the buttons, out of the scrolling: in sight whatever the form's length (the screen
    // reader hears it from `poll`).
    let mut notes = col().key("capture-notes").w_full().px(20.0).gap(6.0);
    if let Some(e) = &c.problem {
        notes = notes.pt(10.0).child(problem(l, e));
    }
    if c.unsure() {
        notes = notes.pt(10.0).child(text("Enviar de novo pode criar um card repetido.").font(k.ty.small).color(k.c.text_muted).wrap());
    }
    let ready = !c.sending && c.fields().is_some_and(|f| f.as_ref().is_ok_and(|f| capture::blocker(f).is_none()));
    let footer = if c.unsure() {
        let check = Button::new("Conferir de novo")
            .control_size(ControlSize::Regular)
            .disabled(c.sending)
            .on_press(|s: &mut App| s.confirm_capture())
            .build(k)
            .key("capture-confirm");
        let again = Button::new("Enviar de novo")
            .variant(ButtonVariant::Submit)
            .control_size(ControlSize::Regular)
            .disabled(!ready)
            .on_press(|s: &mut App| s.submit_capture(true))
            .build(k)
            .key("capture-again");
        row().gap(8.0).child(check).child(again)
    } else {
        let send = Button::new(if c.sending { "Criando…" } else { "Criar" })
            .variant(ButtonVariant::Submit)
            .control_size(ControlSize::Regular)
            .disabled(!ready)
            .shortcut("mod+enter")
            .on_press(|s: &mut App| s.submit_capture(false));
        let send = if s.shortcuts_held && c.menu.is_none() { send.show_shortcut() } else { send };
        let send = send.build(k).key("capture-send");
        row().child(send)
    };
    // Dropping a draft that may have created a card is asked twice.
    let discard = if c.discarding {
        let keep = Button::new("Manter").control_size(ControlSize::Regular).on_press(|s: &mut App| draft(s).discarding = false).build(k).key("capture-keep");
        let drop = Button::new("Descartar").variant(ButtonVariant::Danger).control_size(ControlSize::Regular).on_press(|s: &mut App| s.discard_capture()).build(k).key("capture-drop");
        row().gap(8.0).center_y().child(text("Descartar o rascunho?").font(k.ty.small).color(k.c.text_base)).child(keep).child(drop)
    } else {
        let ask = Button::new("Descartar rascunho")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Regular)
            .disabled(c.sending)
            .on_press(|s: &mut App| draft(s).discarding = true)
            .build(k)
            .key("capture-discard");
        row().child(ask)
    };
    let footer = row()
        .w_full()
        .px(20.0)
        .pt(12.0)
        .pb(18.0)
        .gap(8.0)
        .center_y()
        .child(discard)
        .child(rune::el().grow(1.0))
        .child(if c.sending { Loader::new().build(k) } else { rune::el() })
        .children((!c.discarding).then_some(footer));
    // The notes' room comes out of the fields' (two lines for a problem, one for the warning).
    let noted = if c.problem.is_some() { 52.0 } else { 0.0 } + if c.unsure() { 30.0 } else { 0.0 };
    let fields = col().key("capture-scroll").w_full().max_h((room - 200.0 - noted).max(160.0)).scroll(rune::ScrollSpec { stick_bottom: false }).child(body).scroll_bar(k);

    Dialog::new("capture", "Novo card")
        .description(if c.unsure() { "Não deu para confirmar se o card foi criado; enviar de novo?" } else { "Esc fecha e guarda o rascunho." })
        .open(true)
        .fit()
        .width(520.0)
        .on_close(|s: &mut App| s.close_capture())
        .child(col().key("capture-body").w_full().child(fields).child(notes).child(footer))
        .build(k, layer);
    layer.append(&mut menus);
}

/// Field `id`'s text in the draft.
fn text_of(id: String) -> impl for<'a> Fn(&'a mut App) -> &'a mut rune::TextEdit + 'static {
    move |s| draft(s).texts.entry(id.clone()).or_insert_with(|| rune::TextEdit::new(""))
}

fn toggle(s: &mut App, menu: &str) {
    let c = draft(s);
    c.menu = if c.menu.as_deref() == Some(menu) { None } else { Some(menu.to_owned()) };
}

fn field(c: &Capture, f: &Field, l: &Look, layer: &mut Vec<El>) -> El {
    let k = &l.k;
    let name = if f.needed() { format!("{} *", f.name) } else { f.name.clone() };
    // The editor's own name says it's required: Rune's text fields take no required state.
    let spoken = if f.needed() { format!("{}, obrigatório", f.name) } else { f.name.clone() };
    let key = format!("capture-{}", f.id);
    let edit = text_of(f.id.clone());
    let id = f.id.clone();
    let empty = rune::TextEdit::new("");
    let typed = c.texts.get(&f.id).unwrap_or(&empty);
    let input = match &f.input {
        Input::Text | Input::Date => TextInput::new(typed)
            .label(spoken.clone())
            .placeholder(if f.input == Input::Date { "AAAA-MM-DD" } else { "" })
            .width(None)
            .disabled(c.sending)
            .on_edit(edit)
            .on_key(keys(true))
            .build(k)
            .key(key)
            .required(f.needed()),
        Input::LongText => TextArea::new(typed)
            .label(spoken.clone())
            .placeholder("Markdown funciona.")
            .width(None)
            .auto_grow(3, 10)
            .disabled(c.sending)
            .on_edit(edit)
            // Return in a paragraph would submit (nothing): a new line, as everywhere in it.
            .on_submit(move |s: &mut App, _: &mut Tx| draft(s).texts.entry(id.clone()).or_insert_with(|| rune::TextEdit::new("")).insert("\n"))
            .on_key(keys(false))
            .build(k)
            .key(key)
            .required(f.needed()),
        Input::Parent => {
            let found = match c.parent() {
                None if c.parent_key().is_some() => Some(text("Procurando…").font(k.ty.small).color(k.c.text_faint)),
                None => None,
                Some(Ok(p)) => Some(text(format!("{} · {}", p.key, p.summary)).font(k.ty.small).color(k.c.text_muted).wrap()),
                Some(Err(e)) => Some(text(e.clone()).font(k.ty.small).color(k.c.danger.fg).wrap()),
            };
            let input = TextInput::new(typed)
                .label(spoken.clone())
                .placeholder("ABC-123")
                .width(None)
                .disabled(c.sending)
                .on_edit(edit)
                .on_change(|s: &mut App, tx: &mut Tx| s.capture_edited(tx))
                .on_key(keys(true))
                .build(k)
                .key(key)
                .required(f.needed());
            col().w_full().gap(4.0).child(input).children(found)
        }
        Input::Choice(options) => {
            let names: Vec<&str> = (!f.needed()).then_some(NONE).into_iter().chain(options.iter().map(|(_, n)| n.as_str())).collect();
            let current = c.picks.get(&f.id).and_then(|v| options.iter().find(|(id, _)| id == v)).map(|(_, n)| n.as_str());
            let (id, options) = (f.id.clone(), options.clone());
            select(c, f, &names, current, k, layer, move |s: &mut App, chosen: &str| {
                let v = options.iter().find(|(_, n)| n == chosen).map(|(id, _)| id.clone()).unwrap_or_default();
                draft(s).picks.insert(id.clone(), v);
            })
        }
        // Jira's default when it has one; nobody only when Jira takes nobody (see `capture::body`).
        Input::User => {
            let names: Vec<&str> = [(f.default, DEFAULT), (true, ME), (!f.required, NOBODY)].into_iter().filter_map(|(on, n)| on.then_some(n)).collect();
            let current = match c.picks.get(&f.id).map(String::as_str).unwrap_or_default() {
                capture::ME => Some(ME),
                capture::NOBODY => Some(NOBODY),
                _ if f.default => Some(DEFAULT),
                _ if !f.required => Some(NOBODY),
                _ => None,
            };
            let id = f.id.clone();
            select(c, f, &names, current, k, layer, move |s: &mut App, chosen: &str| {
                let v = match chosen {
                    ME => capture::ME,
                    NOBODY => capture::NOBODY,
                    _ => "",
                };
                draft(s).picks.insert(id.clone(), v.to_owned());
            })
        }
        // Only a required one shows, and it blocks the form (see `capture::blocker`).
        Input::Unsupported => rune::el(),
    };
    labeled(l, &name, input)
}

fn select(c: &Capture, f: &Field, names: &[&str], current: Option<&str>, k: &rune_kit::Kit, layer: &mut Vec<El>, pick: impl Fn(&mut App, &str) + Clone + 'static) -> El {
    let (open, close) = (f.id.clone(), f.id.clone());
    Select::new(format!("capture-{}", f.id), names)
        .label(f.name.clone())
        .appearance(SelectAppearance::Field)
        .fill()
        .current(current)
        .open(c.menu.as_deref() == Some(f.id.as_str()))
        .disabled(c.sending)
        .on_toggle(move |s: &mut App| toggle(s, &open))
        .on_close(move |s: &mut App| {
            let c = draft(s);
            if c.menu.as_deref() == Some(close.as_str()) {
                c.menu = None;
            }
        })
        .on_choose(move |s: &mut App, chosen: &str, _: &mut Tx| {
            draft(s).menu = None;
            pick(s, chosen);
        })
        .build(k, layer)
        .required(f.needed())
}

fn labeled(l: &Look, label: &str, field: El) -> El {
    col().w_full().gap(6.0).child(text(label.to_owned()).font(l.k.ty.small_medium).color(l.k.c.text_muted).a11y_hidden()).child(field)
}

fn waiting(l: &Look, what: &str) -> El {
    row().gap(8.0).center_y().child(Loader::new().build(&l.k)).child(text(what.to_owned()).font(l.k.ty.small).color(l.k.c.text_muted))
}

fn problem(l: &Look, e: &str) -> El {
    text(e.to_owned()).key("capture-problem").font(l.k.ty.small).color(l.k.c.danger.fg).wrap()
}

/// A field only Jira's form fills: the card is made there.
fn blocked(l: &Look, name: &str, url: Option<String>) -> El {
    let k = &l.k;
    let link = url.map(|url| {
        row()
            .key("capture-in-jira")
            .gap(4.0)
            .cursor(rune::Cursor::Pointer)
            .focusable(true)
            .focus_ring(2.0, 1.0, k.c.border_focus)
            .press_on_return()
            .role("link")
            .label("Criar no Jira")
            .on_press_tx(move |_: &mut App, tx: &mut Tx| {
                let _ = tx.open_url(&url);
            })
            .child(text("Criar no Jira").font(k.ty.small_medium).color(l.accent))
            .child(text("↗").font(k.ty.small).color(l.accent))
    });
    col().gap(6.0).child(text(format!("Este tipo pede {name}; crie no Jira.")).font(k.ty.ui).color(k.c.text_base).wrap()).children(link)
}
