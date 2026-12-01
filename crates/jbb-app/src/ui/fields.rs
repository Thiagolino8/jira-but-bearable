//! The fields Jira asks for before a card takes a transition: filled here, the move goes again.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog, ScrollBar};

use super::capture::{Shown, Slots, input, problem};
use crate::state::{App, FieldsForm, on_move};
use crate::theme::Look;

fn form(s: &mut App) -> &mut FieldsForm {
    s.fields_form.as_mut().expect("filling fields")
}

const SLOTS: Slots = Slots {
    prefix: "fields",
    texts: |s| &mut form(s).texts,
    picks: |s| &mut form(s).picks,
    menu: |s| &mut form(s).menu,
    submit: App::submit_fields,
    default: "Manter atual",
};

/// `room`: the window's height, about: the fields scroll past what fits.
pub fn view(s: &App, l: &Look, room: f32, layer: &mut Vec<El>) {
    let Some(f) = s.fields_form.as_ref().filter(|f| !f.sent) else { return };
    let k = &l.k;
    // The selects' menus go above the dialog (they open over it).
    let mut menus = Vec::new();
    let shown = Shown { texts: &f.texts, picks: &f.picks, menu: f.menu.as_deref(), disabled: false };
    let only_jira = |said: String| col().w_full().px(20.0).child(text(said).font(k.ty.ui).color(k.c.text_base).wrap());
    let blocked = f.blocker().is_some() || f.shown().next().is_none();
    let body = match f.blocker() {
        Some(b) => only_jira(format!("{} só pode ser preenchido no Jira; mova o card por lá.", b.name)),
        None if blocked => only_jira("Nenhum campo desta mudança pode ser preenchido aqui; mova o card pelo Jira.".to_owned()),
        None => col().key("fields-list").w_full().px(20.0).pb(4.0).gap(12.0).children(f.shown().map(|field| input(&shown, SLOTS, &on_move(field), l, &mut menus))),
    };
    let fields = col().key("fields-scroll").w_full().max_h((room - 220.0).max(160.0)).scroll(rune::ScrollSpec { stick_bottom: false }).child(body).scroll_bar(k);
    // Above the buttons, out of the scrolling (the screen reader hears it from `poll`).
    let notes = f.problem.as_ref().map(|e| col().key("fields-notes").w_full().px(20.0).pt(10.0).child(problem(l, e)));
    let cancel = Button::new("Cancelar").variant(ButtonVariant::Ghost).control_size(ControlSize::Regular).on_press(|s: &mut App| s.close_fields()).build(k).key("fields-cancel");
    let send = Button::new("Mover")
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Regular)
        .disabled(blocked)
        .shortcut("mod+enter")
        .on_press(|s: &mut App| s.submit_fields());
    let send = if s.shortcuts_visible && f.menu.is_none() { send.show_shortcut() } else { send };
    // Always a way out: a value the app can't offer (another person, a field only Jira fills).
    let url = s.cfg.as_ref().map(|cfg| format!("{}/browse/{}", cfg.base_url(), f.key));
    let footer = row().w_full().px(20.0).pt(12.0).pb(18.0).gap(8.0).center_y().children(url.map(|url| in_jira(l, url))).child(rune::el().grow(1.0)).child(cancel).child(send.build(k).key("fields-send"));
    let walk = f.walk.as_ref().map(|w| format!(" Depois, o card segue até {}.", w.column)).unwrap_or_default();
    let saved = if f.saved.is_empty() { String::new() } else { format!(" Já gravado no card: {}.", f.saved.join(", ")) };
    let waiting = match s.fields_waiting.len() {
        0 => String::new(),
        1 => " Depois, mais 1 card.".to_owned(),
        n => format!(" Depois, mais {n} cards."),
    };
    // Its own key per card: a press begun on one form never lands on the next one's controls.
    Dialog::new(format!("fields-{}", f.key), format!("Mover {} para {}", f.key, f.transition.to.name))
        .description(format!("Campos desta mudança no Jira; o motivo da recusa aparece abaixo. Esc cancela.{walk}{saved}{waiting}"))
        .close_label("Fechar")
        .open(true)
        .fit()
        .width(480.0)
        .on_close(|s: &mut App| s.close_fields())
        .child(col().key("fields-body").w_full().on_key_preview(crate::shell::observe_shortcut_chord).child(fields).children(notes).child(footer))
        .build(k, layer);
    layer.append(&mut menus);
}

/// The card in Jira, where any field can be filled.
fn in_jira(l: &Look, url: String) -> El {
    let k = &l.k;
    row()
        .key("fields-in-jira")
        .gap(4.0)
        .cursor(rune::Cursor::Pointer)
        .focusable(true)
        .focus_ring(2.0, 1.0, k.c.border_focus)
        .press_on_return()
        .role("link")
        .label("Abrir no Jira")
        .on_press_tx(move |_: &mut App, tx: &mut Tx| {
            let _ = tx.open_url(&url);
        })
        .child(text("Abrir no Jira").font(k.ty.small_medium).color(l.accent))
        .child(text("↗").font(k.ty.small).color(l.accent))
}
