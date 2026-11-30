//! The theme screen: a theme for the light mode and one for the dark (from different themes if
//! one likes), whether the mode follows the system or its inverse, and themes made here.

use jbb_core::themes::{CLASSIC, Entry, Palette};
use rune::{Color, El, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, ScrollBar, Switch, TextInput};

use crate::state::{App, Draft, Role};
use crate::theme::{self, Look};

const TILE_W: f32 = 148.0;

/// The colors a tile shows.
struct Swatch {
    canvas: Color,
    sidebar: Color,
    text: Color,
    muted: Color,
    accent: Color,
}

impl Swatch {
    fn of(p: &Palette) -> Self {
        let text = theme::color(&p.text);
        let canvas = theme::color(&p.canvas);
        Self {
            canvas,
            sidebar: p.sidebar.as_deref().map_or(canvas, theme::color),
            text,
            muted: p.muted.as_deref().map_or(text.alpha(0.55), theme::color),
            accent: theme::color(&p.accent),
        }
    }

    /// The classic is drawn from OpenCode's kit, not its palette: its tile shows the look itself.
    fn entry(e: &Entry, dark: bool) -> Option<Self> {
        if e.id == CLASSIC {
            let l = theme::classic(dark);
            let c = &l.k.c;
            return Some(Self { canvas: c.bg_base, sidebar: c.bg_deep, text: c.text_base, muted: c.text_muted, accent: c.text_accent });
        }
        e.theme.variant(dark).map(Self::of)
    }
}

/// A small window: the lists' column, a title, a line and the accent.
fn preview(sw: &Swatch, k: &rune_kit::Kit) -> El {
    let bar = |w: f32, h: f32, c: Color| el().w(w).h(h).radius(h / 2.0).fill(c);
    row()
        .w_full()
        .h(64.0)
        .radius(k.radius.md)
        .clip_rounded(k.radius.md)
        .fill(sw.canvas)
        .child(col().w(34.0).h_full().padding(7.0).gap(5.0).fill(sw.sidebar).child(bar(18.0, 4.0, sw.muted)).child(bar(14.0, 4.0, sw.muted)).child(bar(16.0, 4.0, sw.muted)))
        .child(col().grow(1.0).h_full().padding(9.0).gap(6.0).child(bar(62.0, 6.0, sw.text)).child(bar(44.0, 4.0, sw.muted)).child(el().grow(1.0)).child(row().gap(5.0).center_y().child(bar(26.0, 8.0, sw.accent)).child(bar(18.0, 4.0, sw.muted))))
        .a11y_hidden()
}

fn tile(s: &App, l: &Look, e: &Entry, dark: bool) -> Option<El> {
    let k = &l.k;
    let sw = Swatch::entry(e, dark)?;
    // The theme the mode shows: the classic when the one picked is gone.
    let selected = s.themes.resolve(dark).id == e.id;
    let side = if dark { "dark" } else { "light" };
    let id = e.id.clone();
    let frame = el()
        .w_full()
        .padding(3.0)
        .radius(k.radius.md + 3.0)
        .border(2.0, if selected { l.accent } else { k.c.border_weak.alpha(0.0) })
        .child(el().w_full().radius(k.radius.md).border(1.0, k.c.border_weak).child(preview(&sw, k)));
    let name = row()
        .w_full()
        .h(22.0)
        .gap(4.0)
        .center_y()
        .children(selected.then(|| icon(&theme::MARKED, 13.0).color(l.accent).a11y_hidden()))
        .child(text(e.theme.name.clone()).font(if selected { k.ty.small_medium } else { k.ty.small }).color(if selected { k.c.text_strong } else { k.c.text_muted }).truncate().shrink().min_w(0.0).grow(1.0));
    Some(
        col()
            .key(format!("theme-{side}-{}", e.id))
            .w(TILE_W)
            .gap(4.0)
            .role("radio")
            .label(e.theme.name.clone())
            .checked(selected)
            .focusable(true)
            .focus_selected(selected)
            .focus_ring(2.0, 1.0, k.c.border_focus)
            .cursor(rune::Cursor::Pointer)
            .on_press(move |s: &mut App| s.pick_theme(dark, &id))
            .child(frame)
            .child(name),
    )
}

fn section(s: &App, l: &Look, dark: bool, now: bool) -> El {
    let k = &l.k;
    let title = if dark { "Modo escuro" } else { "Modo claro" };
    let tiles: Vec<El> = s.themes.entries.iter().filter_map(|e| tile(s, l, e, dark)).collect();
    col()
        .key(if dark { "themes-dark" } else { "themes-light" })
        .w_full()
        .gap(8.0)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(text(title).font(k.ty.ui_medium).color(k.c.text_strong).role("heading"))
                .children(now.then(|| text("em uso agora").font(k.ty.small).color(k.c.text_muted))),
        )
        .child(row().key("tiles").role("radiogroup").label(title).focus_group().w_full().gap(10.0).flex_wrap().children(tiles))
}

/// The themes made here, to change or remove (the built-in ones stay as they are).
fn made(s: &App, l: &Look) -> Option<El> {
    let k = &l.k;
    let rows: Vec<El> = s
        .themes
        .entries
        .iter()
        .filter(|e| !e.built_in)
        .map(|e| {
            let (edit, delete) = (e.id.clone(), e.id.clone());
            row()
                .key(format!("made-{}", e.id))
                .w_full()
                .h(30.0)
                .gap(6.0)
                .center_y()
                .child(text(e.theme.name.clone()).font(k.ty.small).color(k.c.text_base).truncate().shrink().min_w(0.0).grow(1.0))
                .child(
                    IconButton::new(&theme::PEN)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .help(format!("Editar {}", e.theme.name))
                        .on_press(move |s: &mut App| s.edit_theme(&edit))
                        .build(k)
                        .key(format!("theme-edit-{}", e.id)),
                )
                .child(
                    IconButton::new(&theme::CLOSE)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .help(format!("Excluir {}", e.theme.name))
                        .on_press(move |s: &mut App| s.delete_theme(&delete))
                        .build(k)
                        .key(format!("theme-delete-{}", e.id)),
                )
        })
        .collect();
    (!rows.is_empty()).then(|| col().key("themes-made").w_full().gap(4.0).child(text("Seus temas").font(k.ty.ui_medium).color(k.c.text_strong).role("heading")).children(rows))
}

pub fn view(s: &App, l: &Look, system_dark: bool, layer: &mut Vec<El>) {
    let Some(screen) = s.themes_screen.as_ref() else { return };
    let k = &l.k;
    // The list's foot stays in view below it, however long the list grows.
    let (body, foot) = match &screen.draft {
        Some(d) => (draft(d, l), None),
        None => {
            let dark = s.dark_now(system_dark);
            let system = if system_dark { "escuro" } else { "claro" };
            let invert = Switch::new(s.themes.choice.invert)
                .label("Inverter o modo do sistema")
                .description(format!("O sistema está no modo {system}; o app usa o modo {}. Atalho: T.", if dark { "escuro" } else { "claro" }))
                .on_toggle(|s: &mut App| s.set_invert(!s.themes.choice.invert))
                .build(k)
                .key("themes-invert");
            let problems = s.themes.problems.iter().enumerate().map(|(i, p)| text(format!("Ignorado: {p}")).key(format!("themes-problem-{i}")).font(k.ty.small).color(k.c.danger.fg).wrap());
            let foot = row()
                .key("themes-foot")
                .w_full()
                .px(20.0)
                .py(16.0)
                .gap(12.0)
                .center_y()
                .child(text("Agentes também criam temas pelo MCP (jbb_theme_save).").font(k.ty.small).color(k.c.text_faint).wrap().shrink().min_w(0.0).grow(1.0))
                .child(Button::new("Novo tema").variant(ButtonVariant::Neutral).on_press(|s: &mut App| s.new_theme()).build(k).key("themes-new"));
            let body = col().key("themes-body").w_full().gap(20.0).child(invert).child(section(s, l, false, !dark)).child(section(s, l, true, dark)).children(made(s, l)).children(problems);
            (body, Some(foot))
        }
    };
    let title = match screen.draft.as_ref().map(|d| d.new) {
        Some(false) => "Editar tema",
        Some(true) => "Novo tema",
        None => "Temas",
    };
    rune_kit::Dialog::new("themes", title)
        .description("Um tema para o modo claro e um para o escuro: podem ser de temas diferentes.")
        .open(true)
        .fit()
        .width(720.0)
        .close_label("Fechar")
        // Escape from the editor (its fields take it first) goes back to the list, as elsewhere.
        .on_close(|s: &mut App| {
            if s.themes_screen.as_ref().is_some_and(|t| t.draft.is_some()) {
                s.cancel_draft();
            } else {
                s.close_themes();
            }
        })
        .child(col().key("themes-scroll").w_full().shrink().min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(col().w_full().px(20.0).pb(20.0).child(body)).scroll_bar(k))
        .child(foot.unwrap_or_else(el))
        .build(k, layer);
}

fn draft(d: &Draft, l: &Look) -> El {
    let k = &l.k;
    let name = TextInput::new(&d.name)
        .label("Nome do tema")
        .placeholder("Meu tema")
        .width(None)
        .read_only(d.saving.is_some())
        .on_edit(|s: &mut App| &mut s.draft_mut().name)
        .on_change(|s: &mut App, _| s.draft_mut().problem = None)
        .on_submit(|s: &mut App, _| s.save_draft())
        .build(k)
        .key("draft-name");
    let actions = row()
        .key("draft-actions")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(el().grow(1.0))
        .child(Button::new("Cancelar").variant(ButtonVariant::Ghost).disabled(d.saving.is_some()).on_press(|s: &mut App| s.cancel_draft()).build(k).key("draft-cancel"))
        .child(Button::new(if d.saving.is_some() { "Salvando…" } else { "Salvar tema" }).variant(ButtonVariant::Submit).on_press(|s: &mut App| s.save_draft()).build(k).key("draft-save"));
    col()
        .key("draft")
        .w_full()
        .gap(16.0)
        .child(col().w_full().gap(6.0).child(text("Nome").font(k.ty.small_medium).color(k.c.text_muted).a11y_hidden()).child(name))
        .child(row().w_full().gap(24.0).flex_wrap().child(draft_side(d, l, false)).child(draft_side(d, l, true)))
        .children(d.problem.as_ref().map(|p| text(p.clone()).key("draft-problem").font(k.ty.small).color(k.c.danger.fg).wrap()))
        .child(text("Cores em #rrggbb. Sem barra lateral, ela segue o fundo.").font(k.ty.small).color(k.c.text_faint).wrap())
        .child(actions)
}

fn draft_side(d: &Draft, l: &Look, dark: bool) -> El {
    let k = &l.k;
    let s = d.side(dark);
    let side = if dark { "dark" } else { "light" };
    let saving = d.saving.is_some();
    let toggle = Switch::new(s.on)
        .disabled(saving)
        .label(if dark { "Modo escuro" } else { "Modo claro" })
        .on_toggle(move |s: &mut App| {
            let d = s.draft_mut();
            d.problem = None;
            let side = d.side_mut(dark);
            side.on = !side.on;
        })
        .build(k)
        .key(format!("draft-{side}-on"));
    let mut column = col().key(format!("draft-{side}")).w(320.0).gap(10.0).child(toggle);
    if !s.on {
        return column;
    }
    let palette = s.palette();
    let ok = |c: &str| jbb_core::themes::parse_hex(c).is_some();
    let rows = Role::ALL.into_iter().map(|r| {
        let typed = s.field(r).text.trim();
        let chip = if ok(typed) { el().fill(theme::color(typed)) } else { el().fill(k.c.layer_02) };
        let input = TextInput::new(s.field(r))
            .label(format!("{} ({})", r.label(), if dark { "modo escuro" } else { "modo claro" }))
            .placeholder(if r == Role::Sidebar { "como o fundo" } else { "#rrggbb" })
            .read_only(saving)
            .width(None)
            .on_edit(move |s: &mut App| s.draft_mut().side_mut(dark).field_mut(r))
            .on_change(|s: &mut App, _| s.draft_mut().problem = None)
            .on_submit(|s: &mut App, _| s.save_draft())
            .build(k)
            .key(format!("draft-{side}-{r:?}"));
        row()
            .key(format!("draft-{side}-row-{r:?}"))
            .w_full()
            .gap(10.0)
            .center_y()
            .child(text(r.label()).font(k.ty.small).color(k.c.text_muted).w(96.0).a11y_hidden())
            .child(chip.size(18.0, 18.0).radius(5.0).border(1.0, k.c.border_weak).a11y_hidden())
            .child(el().grow(1.0).shrink().min_w(0.0).child(input))
    });
    column = column.children(rows);
    let shows = ok(&palette.canvas) && ok(&palette.text) && ok(&palette.accent) && palette.sidebar.as_deref().is_none_or(ok);
    if shows {
        column = column.child(el().key(format!("draft-{side}-preview")).w_full().radius(k.radius.md).border(1.0, k.c.border_weak).child(preview(&Swatch::of(&palette), k)));
    }
    column
}
