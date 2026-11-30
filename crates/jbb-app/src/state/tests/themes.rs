//! The theme screen: a theme per mode, made here or picked, shown at once.

use jbb_core::themes::{CLASSIC, Catalog, Entry};

use super::*;
use crate::state::Role;

fn click(rt: &mut Runtime<App>, element: &str) {
    let (x, y) = rt.find(element).unwrap_or_else(|| panic!("{element} should be visible"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(TICK);
}

fn background(rt: &mut Runtime<App>) -> rune::Color {
    advance(rt, 1.0);
    rt.elements().into_iter().find(|el| el.key.as_deref() == Some("shell")).expect("app background").fill
}

fn ocean(dark: bool) -> rune::Color {
    let c = Catalog::default();
    let p = c.get("ocean").unwrap().theme.variant(dark).unwrap().clone();
    crate::theme::look("ocean", &p, dark).k.c.bg_base
}

#[test]
fn each_mode_takes_the_theme_picked_for_it() {
    let mut rt = demo(); // the system is dark
    click(&mut rt, "open-themes");
    assert!(rt.state.themes_screen.is_some());

    click(&mut rt, "theme-dark-ocean");
    assert_eq!(rt.state.themes.choice.dark, "ocean");
    assert_eq!(background(&mut rt), ocean(true));

    // The light mode keeps its own theme until one is picked for it.
    rt.set_system_dark(false);
    advance(&mut rt, TICK);
    assert_eq!(background(&mut rt), crate::theme::classic(false).k.c.bg_base);
    click(&mut rt, "theme-light-ocean");
    assert_eq!(background(&mut rt), ocean(false));

    // Inverting shows the other mode's theme.
    click(&mut rt, "themes-invert");
    assert!(rt.state.themes.choice.invert);
    assert_eq!(background(&mut rt), ocean(true));

    press(&mut rt, Key::Escape, Mods::default());
    assert!(rt.state.themes_screen.is_none());
}

#[test]
fn a_theme_made_here_is_checked_used_and_can_be_removed() {
    let mut rt = demo();
    rt.state.open_themes();
    rt.state.new_theme();
    let d = rt.state.draft_mut();
    d.name = rune::TextEdit::new("Noite Azul");
    d.light.on = false;
    *d.dark.field_mut(Role::Accent) = rune::TextEdit::new("azul");
    rt.state.save_draft();
    let problem = rt.state.themes_screen.as_ref().and_then(|s| s.draft.as_ref()).and_then(|d| d.problem.clone());
    assert!(problem.is_some_and(|p| p.contains("`accent`")), "a color that isn't one is refused");

    *rt.state.draft_mut().dark.field_mut(Role::Accent) = rune::TextEdit::new("#60a5fa");
    let theme = rt.state.draft_mut().theme();
    rt.state.save_draft();
    // Open till the worker says it's saved; a failure shows in it.
    let seq = rt.state.themes_seq;
    deliver(&mut rt, Ev::ThemesNotSaved { seq, why: "disco cheio".into(), saved: None });
    deliver(&mut rt, Ev::Themes { seq, catalog: Catalog::default() });
    assert!(rt.state.draft_mut().problem.as_deref().is_some_and(|p| p.contains("disco cheio")));
    assert!(rt.state.toast.is_none(), "told in the form, not a toast");

    // Written, but not put to use: saved again under the id it got, not made twice.
    rt.state.save_draft();
    let seq = rt.state.themes_seq;
    deliver(&mut rt, Ev::ThemesNotSaved { seq, why: "theme.json".into(), saved: Some("noite-azul".into()) });
    let d = rt.state.draft_mut();
    assert_eq!(d.editing.as_ref().map(|e| e.id.as_str()), Some("noite-azul"));
    assert!(d.new && d.saving.is_none(), "still a new theme: the modes it has take it");

    rt.state.save_draft();
    assert!(rt.state.themes_screen.as_ref().is_some_and(|s| s.draft.is_some()));
    // Its id is the worker's to give: nothing here names it until the themes come back.
    assert_eq!(rt.state.themes.entries.len(), Catalog::default().entries.len());
    let mut saved = Catalog::default();
    saved.entries.push(Entry { id: "noite-azul".into(), theme, built_in: false });
    saved.choice.dark = "noite-azul".into();
    let seq = rt.state.themes_seq;
    deliver(&mut rt, Ev::Themes { seq, catalog: saved });
    assert!(rt.state.themes_screen.as_ref().is_some_and(|s| s.draft.is_none()));
    assert_eq!(background(&mut rt), crate::theme::look("noite-azul", rt.state.themes.get("noite-azul").unwrap().theme.dark.as_ref().unwrap(), true).k.c.bg_base);

    rt.state.delete_theme("noite-azul");
    rt.invalidate();
    assert!(rt.state.themes.get("noite-azul").is_none());
    assert_eq!(rt.state.themes.choice.dark, CLASSIC);
    assert_eq!(background(&mut rt), crate::theme::classic(true).k.c.bg_base);
}

#[test]
fn escape_closes_the_theme_being_made_before_the_screen() {
    let mut rt = demo();
    rt.state.open_themes();
    rt.state.new_theme();
    rt.invalidate();
    advance(&mut rt, 1.0);
    click(&mut rt, "draft-name"); // typing in it: the dialog takes Escape first
    press(&mut rt, Key::Escape, Mods::default());
    assert!(rt.state.themes_screen.as_ref().is_some_and(|s| s.draft.is_none()));
    press(&mut rt, Key::Escape, Mods::default());
    assert!(rt.state.themes_screen.is_none());
}

#[test]
fn a_theme_being_saved_cant_be_changed_till_it_is() {
    let mut rt = demo();
    rt.state.open_themes();
    rt.state.new_theme();
    rt.state.draft_mut().name = rune::TextEdit::new("Noite");
    rt.invalidate();
    advance(&mut rt, 1.0);
    rt.state.save_draft();
    rt.invalidate();
    advance(&mut rt, 1.0);
    click(&mut rt, "draft-name");
    typed(&mut rt, "x");
    assert_eq!(rt.state.draft_mut().name.text, "Noite");
}

#[test]
fn t_flips_the_mode_on_the_theme_screen_but_is_typed_in_its_editor() {
    let mut rt = demo();
    click(&mut rt, "open-themes");
    typed(&mut rt, "t");
    assert!(rt.state.themes.choice.invert);
    rt.state.new_theme();
    rt.invalidate();
    advance(&mut rt, 1.0);
    click(&mut rt, "draft-name");
    typed(&mut rt, "t");
    assert!(rt.state.themes.choice.invert, "typed, not a shortcut");
    assert_eq!(rt.state.draft_mut().name.text, "t");
}

#[test]
fn the_mode_marks_the_theme_it_shows() {
    let mut rt = demo();
    rt.state.themes.choice.dark = "sumiu".into(); // deleted elsewhere
    rt.state.open_themes();
    rt.invalidate();
    advance(&mut rt, 1.0);
    let picked = |key: &str| rt.elements().into_iter().find(|el| el.key.as_deref() == Some(key)).is_some_and(|el| el.item_selected);
    assert!(picked(&format!("theme-dark-{CLASSIC}")), "the classic, as the window shows");
    assert!(!picked("theme-dark-ocean"));
}

#[test]
fn a_reading_asked_before_a_change_here_doesnt_undo_it() {
    let mut rt = demo();
    rt.state.open_themes(); // asks for a reading
    rt.state.pick_theme(true, "grove");
    deliver(&mut rt, Ev::Themes { seq: 0, catalog: Catalog::default() });
    assert_eq!(rt.state.themes.choice.dark, "grove");

    // One asked after it (the MCP server saved a theme) is taken.
    deliver(&mut rt, Ev::External(jbb_core::ipc::Message::Themes));
    let mut saved = Catalog::default();
    saved.choice.dark = "iris".into();
    let seq = rt.state.themes_seq;
    deliver(&mut rt, Ev::Themes { seq, catalog: saved });
    assert_eq!(rt.state.themes.choice.dark, "iris");
}

#[test]
fn text_reads_on_every_surface_it_is_painted_on() {
    use crate::theme::{MAX_TINT, over, states, surfaces};
    use jbb_core::themes::{MIN_CONTRAST, Palette, SELECTION};
    let ratio = |a: rune::Color, b: rune::Color| (a.luminance().max(b.luminance()) + 0.05) / (a.luminance().min(b.luminance()) + 0.05);
    let palette = |canvas: &str, text: &str, accent: &str| Palette { canvas: canvas.into(), text: text.into(), accent: accent.into(), sidebar: None, paper: None, muted: None, border: None };
    let cases = [
        ("derivado", false, Palette { sidebar: Some("#e4e4e4".into()), paper: Some("#cccccc".into()), ..palette("#ffffff", "#111111", "#000000") }),
        // Text barely readable on the canvas (and selected): the kit's selected row and the tints
        // are darker.
        ("cinza", false, Palette { muted: Some("#767676".into()), ..palette("#ffffff", "#595959", "#767676") }),
        // Text at black (or near) already, on a canvas at the least contrast: the kit's surfaces
        // and the tints move instead. The status colors, grey and blue, vanish on its grey.
        ("limite", false, palette("#a8a8a8", "#000000", "#000000")),
        ("quase", false, Palette { muted: Some("#404040".into()), ..palette("#b0b0b0", "#161616", "#161616") }),
        // An accent the surfaces push toward the text would darken (lighten) the selection past
        // the text: it moves only as far as the selection still reads.
        ("seleção", false, palette("#a8a8a8", "#121212", "#3c3c3c")),
        // A link barely read on the canvas doesn't read selected: prose takes a darker one.
        ("link", false, palette("#a6a6a6", "#121212", "#3c3c3c")),
        ("seleção-escura", true, palette("#3c3c3c", "#d8d8d8", "#a8a8a8")),
        ("limite-escuro", true, palette("#000000", "#909090", "#767676")),
        ("quase-escuro", true, Palette { muted: Some("#8a8a8a".into()), ..palette("#1c1c1c", "#a8a8a8", "#8a8a8a") }),
    ];
    let painted = cases.into_iter().map(|(id, dark, p)| {
        assert_eq!(p.check(dark), Ok(()), "{id}");
        (id, crate::theme::look(id, &p, dark))
    });
    // Every theme that comes with the app, in both modes.
    let built_in: Vec<_> = jbb_core::themes::built_in()
        .into_iter()
        .flat_map(|e| [false, true].map(|dark| (e.id.clone(), dark, e.theme.variant(dark).cloned())))
        .filter_map(|(id, dark, p)| p.map(|p| (format!("{id}-{dark}"), crate::theme::look(&id, &p, dark))))
        .collect();
    // The app's own look too, made as it is, not from a palette.
    let classic = [("clássico".to_owned(), crate::theme::classic(false)), ("clássico-escuro".to_owned(), crate::theme::classic(true))];
    for (id, l) in classic.into_iter().chain(painted.map(|(id, l)| (id.to_owned(), l))).chain(built_in) {
        let c = &l.k.c;
        let mut kit = l.k.clone();
        // Faint text (hints, placeholders) at the lesser contrast Rune gives it; a row's status and
        // prose's links and quieter headings in their colors.
        let tones = [c.text_base, c.text_strong, c.text_muted, c.text_weak, c.text_accent, c.std_text, c.danger.fg, l.accent, l.todo, l.doing, l.done, l.link, l.prose_muted].map(|t| (t, MIN_CONTRAST)).into_iter().chain([(c.text_faint, 3.0)]);
        let backs: Vec<rune::Color> = [c.bg_base, c.bg_deep, l.paper].into_iter().chain(surfaces(&mut kit).into_iter().map(|s| over(*s, s.a, c.bg_base))).collect();
        // Each, hovered and pressed, and with the tints as painted (`Look::tint`) under those.
        let touch = [c.hover, c.pressed];
        let painted: Vec<rune::Color> = backs.iter().flat_map(|b| [*b, over(l.accent, MAX_TINT * l.tint, *b)]).flat_map(|b| states(b, &touch)).collect();
        for back in &painted {
            for (tone, min) in tones.clone() {
                assert!(ratio(tone, *back) >= min, "{id}: {tone:?} on {back:?}");
            }
        }
        // Text selected in a field, over the accent as Rune paints it (`Kit::selection`).
        assert_eq!(l.k.selection(), c.text_accent.alpha(SELECTION), "{id}");
        for back in &backs {
            for ink in [c.text_base, c.text_strong, c.danger.fg] {
                assert!(ratio(ink, over(c.text_accent, SELECTION, *back)) >= MIN_CONTRAST, "{id}: {ink:?} selected on {back:?}");
            }
        }
        // Prose selected (descriptions, comments: `ui::detail::markdown`), over the same highlight,
        // which shows.
        for back in &backs {
            let selected = over(c.text_accent, SELECTION, *back);
            assert!(ratio(selected, *back) >= 1.25, "{id}: the selection shows on {back:?}");
            for tone in [l.link, l.prose_muted] {
                assert!(ratio(tone, selected) >= MIN_CONTRAST, "{id}: {tone:?} selected in prose on {back:?}");
            }
        }
        // The submit and contrast buttons, at rest, hovered, pressed and under their top light.
        let lit = |b: rune::Color| [b, over(c.submit_highlight, c.submit_highlight.a, b)];
        for (fill, ink, touch) in [(c.bg_icon_button_contrast, c.submit_fg, [c.submit_hover, c.contrast_pressed]), (c.bg_contrast, c.text_contrast, [c.contrast_hover, c.contrast_pressed])] {
            for back in states(fill, &touch).flat_map(lit) {
                assert!(ratio(ink, back) >= MIN_CONTRAST, "{id}: {ink:?} on {back:?}");
            }
        }
        assert!(ratio(c.text_invert_strong, c.surface_float) >= MIN_CONTRAST, "{id}: tooltip");
    }
}
