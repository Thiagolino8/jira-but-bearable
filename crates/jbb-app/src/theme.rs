//! The look: OpenCode's kit (Inter, IBM Plex Mono, its shadows and metrics) under the chosen
//! theme's palette (our own warmer one by default, see `jbb_core::themes`), plus the marks that
//! carry meaning at a glance: status rings, type glyphs, priority bars and initials avatars.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use jbb_core::model::{Category, Kind};
use jbb_core::themes::{self, Palette};
use rune::{Color, El, Icon, TextStyle, el, icon, oklch, row, text};
use rune_kit::{Kit, PaletteFocus, PaletteSeed};

pub struct Look {
    pub k: Kit,
    pub dark: bool,
    pub accent: Color,
    pub todo: Color,
    pub doing: Color,
    pub done: Color,
    /// The reading pane's background: a touch warmer than the list's.
    pub paper: Color,
    /// How much of the accent its tints take (see [`Look::tint`]): less than all when text
    /// wouldn't read on them.
    pub tint: f32,
    /// Links and the quieter headings in prose (descriptions, comments): the accent and the
    /// secondary text, darker (lighter) when they wouldn't read selected, over the fields' highlight.
    pub link: Color,
    pub prose_muted: Color,
    /// Tells looks apart (a different theme with the same `dark`), for `memo` versions.
    pub stamp: u64,
}

/// The most accent a tint under text takes (labels, marked rows).
pub const MAX_TINT: f32 = 0.12;

thread_local! {
    static STAMPS: Cell<u64> = const { Cell::new(0) };
    static CLASSIC: [Rc<Look>; 2] = [Rc::new(classic_look(false)), Rc::new(classic_look(true))];
    static PAINTED: RefCell<[Option<Painted>; 2]> = const { RefCell::new([None, None]) };
}

/// The last painted look of a mode, with the theme and palette it was painted from.
struct Painted {
    id: String,
    palette: Palette,
    look: Rc<Look>,
}

fn stamp() -> u64 {
    STAMPS.with(|s| {
        s.set(s.get() + 1);
        s.get()
    })
}

/// The look of theme `id`'s version `dark`, built once and shared: views borrow it each frame
/// instead of cloning a kit. Each mode keeps its last look; another theme, or the same with other
/// colors, replaces it (the old one goes once nothing holds it).
pub fn look(id: &str, palette: &Palette, dark: bool) -> Rc<Look> {
    if id == themes::CLASSIC {
        return classic(dark);
    }
    PAINTED.with(|p| {
        let slot = &mut p.borrow_mut()[usize::from(dark)];
        if let Some(p) = slot.as_ref().filter(|p| p.id == id && p.palette == *palette) {
            return Rc::clone(&p.look);
        }
        let look = Rc::new(painted(palette, dark));
        *slot = Some(Painted { id: id.to_owned(), palette: palette.clone(), look: Rc::clone(&look) });
        look
    })
}

/// The app's own look.
pub fn classic(dark: bool) -> Rc<Look> {
    CLASSIC.with(|l| Rc::clone(&l[usize::from(dark)]))
}

/// A theme's color, already checked when the theme was read (black if not).
pub fn color(hex: &str) -> Color {
    rune::color::hex(hex.trim()).unwrap_or(Color::BLACK)
}

/// OpenCode's kit, with colors derived from the palette's background, text and accent (as Rune
/// derives a kit from three), and the roles the palette sets itself.
fn painted(p: &Palette, dark: bool) -> Look {
    let (bg, fg, accent) = (color(&p.canvas), color(&p.text), color(&p.accent));
    let mut k = rune_theme_opencode::kit(dark).clone();
    let derived = Kit::from_palette_focus(PaletteSeed { bg, fg, accent }, PaletteFocus::Accent);
    k.c = derived.c;
    k.blend_over = derived.blend_over;
    // The kit's rings follow the palette's border as they're painted.
    k.ring = derived.ring;
    if let Some(c) = &p.sidebar {
        k.c.bg_deep = color(c);
    }
    let paper = p.paper.as_deref().map_or(bg, color);
    if let Some(c) = p.muted.as_deref().map(color) {
        k.c.text_muted = c;
        k.c.text_weak = c;
        k.c.icon_muted = c;
        k.c.std_icon = c;
    }
    if let Some(c) = &p.border {
        k.c.border_weak = color(c);
    }
    legible(k, bg, paper, accent, dark)
}

/// `k`'s look, made legible. Text reads on every surface it's painted on: `bg` (the lists),
/// `k.c.bg_deep` (the column beside them), `paper` (the open card's pane), the surfaces derived
/// from `bg` (raised and selected rows, neutral buttons, popups) and the accent's tints (marked
/// rows, labels), each also hovered and pressed; and selected in a field, over the accent at
/// `SELECTION`. A theme's colors are checked on its backgrounds, all on one side of the text. So a
/// text tone short of a surface moves away from the backgrounds (to black or white) till it reads,
/// with a margin; the accent as far as the selection lets it; a derived surface the tones still
/// don't read on moves toward the canvas; and the hover, the press and the tints get as faint as
/// they must. What reads already stays as it is.
fn legible(mut k: Kit, bg: Color, paper: Color, accent: Color, dark: bool) -> Look {
    let away = if dark { Color::WHITE } else { Color::BLACK };
    let seen = |s: Color| over(s, s.a, bg);
    let tinted = |accent: Color, base: Color, s: f32| over(accent, MAX_TINT * s, base);
    let selected = |accent: Color, base: Color| over(accent, themes::SELECTION, base);
    let backs = |k: &mut Kit| -> Vec<Color> { [bg, k.c.bg_deep, paper].into_iter().chain(surfaces(k).into_iter().map(|s| seen(*s))).collect() };
    let before = backs(&mut k);
    let touch = [k.c.hover, k.c.pressed];
    let hard: Vec<Color> = before.iter().flat_map(|b| [*b, tinted(accent, *b, 1.0)]).flat_map(|b| states(b, &touch)).collect();
    let toward = |c: Color, to: Color| (0..=20).map(move |i| c.mix(to, i as f32 / 20.0));
    let reads_on = |c: Color, min: f32, backs: &[Color]| backs.iter().all(|b| contrast(c, *b) >= min);
    for (tone, min) in fronts(&mut k).into_iter().zip(MINS) {
        *tone = toward(*tone, away).find(|c| reads_on(*c, min + 0.1, &hard)).unwrap_or(away);
    }
    // A field's selected text: its text, or red in a field with an error.
    let reads_selected = |inks: &[Color], accent: Color, b: Color| inks.iter().all(|i| contrast(*i, selected(accent, b)) >= themes::MIN_CONTRAST);
    let base = [bg, k.c.bg_deep, paper];
    let text = [k.c.text_base, k.c.text_strong];
    let accent = toward(accent, away).find(|a| reads_on(*a, themes::MIN_CONTRAST + 0.1, &hard) && base.iter().all(|b| reads_selected(&text, *a, *b))).unwrap_or(accent);
    (k.c.text_accent, k.c.icon_accent) = (accent, accent);
    let red: Vec<Color> = hard.iter().copied().chain(base.map(|b| selected(accent, b))).collect();
    k.c.danger.fg = toward(k.c.danger.fg, away).find(|c| reads_on(*c, themes::MIN_CONTRAST + 0.1, &red)).unwrap_or(away);
    let inks = [k.c.text_base, k.c.text_strong, k.c.danger.fg];
    let selection_reads = |accent: Color, b: Color| reads_selected(&inks, accent, b);
    let tones: Vec<(Color, f32)> = fronts(&mut k).into_iter().map(|c| *c).zip(MINS).chain([(accent, themes::MIN_CONTRAST)]).collect();
    let reads = |b: Color| tones.iter().all(|(f, min)| contrast(*f, b) >= *min);
    for surface in surfaces(&mut k) {
        let from = *surface;
        *surface = toward(from, bg).find(|c| reads(seen(*c)) && selection_reads(accent, seen(*c))).unwrap_or(bg);
    }
    let after = backs(&mut k);
    for overlay in [&mut k.c.hover, &mut k.c.pressed] {
        let from = *overlay;
        *overlay = (0..=10).rev().map(|i| from.alpha(from.a * i as f32 / 10.0)).find(|o| after.iter().all(|b| reads(over(*o, o.a, *b)))).unwrap_or(Color::TRANSPARENT);
    }
    let touch = [k.c.hover, k.c.pressed];
    let tint = (0..=10).rev().map(|i| i as f32 / 10.0).find(|s| after.iter().all(|b| states(tinted(accent, *b, *s), &touch).all(reads))).unwrap_or(0.0);
    // The inverse surfaces (submit and contrast buttons, tooltips) and their ink, the same way.
    let near = if dark { Color::BLACK } else { Color::WHITE };
    let c = &mut k.c;
    let (lit, sheen) = ([c.submit_hover, c.contrast_hover, c.contrast_pressed], c.submit_highlight);
    for (fill, ink) in [(&mut c.bg_icon_button_contrast, &mut c.submit_fg), (&mut c.bg_contrast, &mut c.text_contrast), (&mut c.bg_inverse, &mut c.text_inverse), (&mut c.surface_float, &mut c.text_invert_strong)] {
        (*fill, *ink) = inverse(*fill, *ink, &lit, sheen, near, away);
    }
    (c.submit_icon, c.icon_contrast, c.icon_inverse, c.std_icon_invert) = (c.submit_fg, c.text_contrast, c.text_inverse, c.text_inverse);
    // The status colors, written as text too (a row's status), read where the tones do.
    let shown: Vec<Color> = after.iter().flat_map(|b| [*b, tinted(accent, *b, tint)]).flat_map(|b| states(b, &touch)).collect();
    // Prose selected keeps its colors over the fields' highlight, which its text reads on (as
    // checked); its links and quieter headings move as the tones did till they read on it too.
    let highlight = k.selection();
    let lit: Vec<Color> = after.iter().flat_map(|b| [*b, over(highlight, highlight.a, *b)]).collect();
    let in_prose = |c: Color| toward(c, away).find(|c| reads_on(*c, themes::MIN_CONTRAST, &lit)).unwrap_or(away);
    let (link, prose_muted) = (in_prose(accent), in_prose(k.c.text_muted));
    let mut look = Look { accent, paper, tint, link, prose_muted, stamp: stamp(), ..marks(k, dark) };
    for mark in [&mut look.todo, &mut look.doing, &mut look.done] {
        *mark = toward(*mark, away).find(|c| reads_on(*c, themes::MIN_CONTRAST, &shown)).unwrap_or(away);
    }
    look
}

/// The text tones set on the kit's surfaces, with the contrast each needs ([`MINS`]).
fn fronts(k: &mut Kit) -> [&mut Color; 7] {
    let c = &mut k.c;
    [&mut c.text_base, &mut c.text_strong, &mut c.text_muted, &mut c.text_weak, &mut c.std_text, &mut c.danger.fg, &mut c.text_faint]
}

/// The contrast each of [`fronts`] needs: faint text (hints, placeholders) less, as Rune gives it.
const MINS: [f32; 7] = [themes::MIN_CONTRAST, themes::MIN_CONTRAST, themes::MIN_CONTRAST, themes::MIN_CONTRAST, themes::MIN_CONTRAST, themes::MIN_CONTRAST, 3.0];

/// `b` at rest and under each of `overlays` (hovered, pressed).
pub(crate) fn states(b: Color, overlays: &[Color]) -> impl Iterator<Item = Color> + '_ {
    std::iter::once(b).chain(overlays.iter().map(move |o| over(*o, o.a, b)))
}

/// An inverse surface and its ink, made to read at rest, under `overlays` and under `sheen` (the
/// buttons' top light): the ink moves toward `near` (the canvas's end) first, then the fill toward
/// `away`.
fn inverse(fill: Color, ink: Color, overlays: &[Color], sheen: Color, near: Color, away: Color) -> (Color, Color) {
    let reads = |fill: Color, ink: Color| states(fill, overlays).flat_map(|s| [s, over(sheen, sheen.a, s)]).all(|b| contrast(ink, b) >= themes::MIN_CONTRAST);
    let steps = |c: Color, to: Color| (0..=20).map(move |i| c.mix(to, i as f32 / 20.0));
    steps(fill, away).flat_map(|f| steps(ink, near).map(move |i| (f, i))).find(|(f, i)| reads(*f, *i)).unwrap_or((away, near))
}

/// The surfaces Rune derives for the kit that text is set on: not the inverse ones, such as
/// `surface_float` under tooltips, which take inverse text, nor `layer_04`, a switch's track.
pub(crate) fn surfaces(k: &mut Kit) -> [&mut Color; 11] {
    let c = &mut k.c;
    [
        &mut c.page,
        &mut c.layer_01,
        &mut c.layer_02,
        &mut c.layer_03,
        &mut c.bg_button_neutral,
        &mut c.surface_base,
        &mut c.surface_weak,
        &mut c.surface_hover,
        &mut c.surface_raised,
        &mut c.surface_raised_base,
        &mut c.surface_raised_hover,
    ]
}

/// `top` at opacity `a` over `base`, blended as the screen does (in sRGB).
pub(crate) fn over(top: Color, a: f32, base: Color) -> Color {
    use rune::color::{srgb_decode, srgb_encode};
    let ch = |t: f32, b: f32| srgb_decode(srgb_encode(b) + (srgb_encode(t) - srgb_encode(b)) * a);
    Color { r: ch(top.r, base.r), g: ch(top.g, base.g), b: ch(top.b, base.b), a: 1.0 }
}

/// WCAG contrast ratio between two opaque colors.
fn contrast(a: Color, b: Color) -> f32 {
    let (a, b) = (a.luminance(), b.luminance());
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// The status colors, apart from the palette: they mean the same in every theme.
fn marks(k: Kit, dark: bool) -> Look {
    Look {
        dark,
        accent: k.c.text_accent,
        todo: if dark { oklch(0.62, 0.01, 260.0) } else { oklch(0.60, 0.01, 260.0) },
        doing: if dark { oklch(0.72, 0.13, 245.0) } else { oklch(0.56, 0.16, 250.0) },
        done: if dark { oklch(0.72, 0.14, 150.0) } else { oklch(0.56, 0.14, 150.0) },
        paper: k.c.bg_base,
        tint: 1.0,
        link: k.c.text_accent,
        prose_muted: k.c.text_muted,
        stamp: 0,
        k,
    }
}

fn classic_look(dark: bool) -> Look {
    let mut k = rune_theme_opencode::kit(dark).clone();
    let accent = if dark { oklch(0.74, 0.15, 52.0) } else { oklch(0.62, 0.17, 45.0) };
    // Warm the neutrals a little: Jira's blue-grey is the thing we're getting away from.
    let warm = |c: Color, t: f32| c.mix(if dark { oklch(0.30, 0.02, 70.0) } else { oklch(0.96, 0.02, 80.0) }, t);
    k.c.bg_base = warm(k.c.bg_base, 0.18);
    k.c.page = warm(k.c.page, 0.18);
    k.c.layer_01 = warm(k.c.layer_01, 0.12);
    let paper = if dark { warm(k.c.bg_base, 0.10) } else { oklch(0.992, 0.004, 85.0) };
    let bg = k.c.bg_base;
    legible(k, bg, paper, accent, dark)
}

impl Look {
    /// The accent at opacity `a` (up to [`MAX_TINT`]), behind text: fainter when the theme needs
    /// it for the text to read.
    pub fn tint(&self, a: f32) -> Color {
        self.accent.alpha(a * self.tint)
    }

    pub fn category(&self, c: Category) -> Color {
        match c {
            Category::ToDo => self.todo,
            Category::InProgress => self.doing,
            Category::Done => self.done,
        }
    }

    pub fn kind(&self, k: Kind) -> Color {
        let (l, c) = if self.dark { (0.70, 0.13) } else { (0.58, 0.15) };
        match k {
            Kind::Epic => oklch(l, c, 300.0),
            Kind::Story => oklch(l, c * 0.9, 160.0),
            Kind::Bug => oklch(l - 0.02, c + 0.04, 25.0),
            Kind::Task => oklch(l, c * 0.9, 240.0),
            Kind::Subtask => self.k.c.icon_muted,
        }
    }

    pub fn mono(&self, size: f32) -> TextStyle {
        TextStyle { size, ..self.k.ty.mono }
    }
}

/// The status mark: an empty ring, a half-filled ring, a filled check.
pub fn status_mark(l: &Look, c: Category, size: f32) -> El {
    let ink = l.category(c);
    let i = match c {
        Category::ToDo => &STATUS_TODO,
        Category::InProgress => &STATUS_DOING,
        Category::Done => &STATUS_DONE,
    };
    icon(i, size).color(ink).a11y_hidden()
}

pub fn kind_mark(l: &Look, k: Kind, size: f32) -> El {
    let i = match k {
        Kind::Epic => &KIND_EPIC,
        Kind::Story => &KIND_STORY,
        Kind::Bug => &KIND_BUG,
        Kind::Task => &KIND_TASK,
        Kind::Subtask => &KIND_SUBTASK,
    };
    icon(i, size).color(l.kind(k)).a11y_hidden()
}

/// Three bars, filled by how urgent Jira says it is. `None` for priorities that mean "normal".
pub fn priority_level(name: &str) -> Option<u8> {
    let n = name.to_lowercase();
    if n.contains("highest") || n.contains("blocker") || n.contains("crít") || n.contains("crit") || n.contains("urgent") || n.contains("bloq") {
        Some(4)
    } else if n.contains("high") || n.contains("alta") || n.contains("major") {
        Some(3)
    } else if n.contains("low") || n.contains("trivial") || n.contains("mínima") || n.contains("baixa") || n.contains("minor") {
        Some(1)
    } else {
        None
    }
}

pub fn priority_mark(l: &Look, name: &str) -> Option<El> {
    let level = priority_level(name)?;
    if level == 4 {
        return Some(icon(&PRIORITY_URGENT, 12.0).color(oklch(if l.dark { 0.70 } else { 0.60 }, 0.19, 30.0)).a11y_hidden());
    }
    let on = l.k.c.icon_base;
    let off = l.k.c.icon_base.alpha(0.22);
    let bar = |i: u8, h: f32| el().w(2.5).h(h).radius(1.0).fill(if i < level { on } else { off });
    Some(row().h(12.0).gap(1.5).items_end().child(bar(0, 5.0)).child(bar(1, 8.0)).child(bar(2, 11.0)).a11y_hidden())
}

fn hue_of(id: &str) -> f32 {
    let h = id.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619));
    (h % 360) as f32
}

pub fn initials(name: &str) -> String {
    let mut parts = name.split_whitespace().filter(|p| p.chars().next().is_some_and(char::is_alphabetic));
    let first = parts.next().and_then(|p| p.chars().next());
    let last = parts.next_back().and_then(|p| p.chars().next());
    [first, last].into_iter().flatten().flat_map(char::to_uppercase).collect()
}

pub fn avatar(l: &Look, id: &str, name: &str, size: f32) -> El {
    let hue = hue_of(id);
    let (bg, fg) = if l.dark { (oklch(0.42, 0.07, hue), oklch(0.92, 0.04, hue)) } else { (oklch(0.88, 0.06, hue), oklch(0.38, 0.09, hue)) };
    let mut font = l.k.ty.small_medium;
    font.size = (size * 0.42).round();
    row()
        .size(size, size)
        .radius(size / 2.0)
        .center()
        .fill(bg)
        .child(text(initials(name)).font(font).color(fg))
        .label(name.to_owned())
}

/// The impediment flag (see [`jbb_core::Card::flagged`]), in the danger color. Says nothing to
/// a screen reader: the card's label says it.
pub fn flag_mark(l: &Look, size: f32) -> El {
    icon(&FLAG, size).color(l.k.c.danger.icon).a11y_hidden()
}

/// The amber of a flagged card's edge (see [`flagged_fill`]).
pub fn flagged_edge(l: &Look) -> Color {
    if l.dark { oklch(0.72, 0.13, 80.0).alpha(0.7) } else { oklch(0.80, 0.14, 88.0) }
}

/// A flagged card's ground: `paper` turned amber, as Jira paints it, pale enough (dark enough
/// in a dark theme) that the text over it reads as on `paper`.
pub fn flagged_fill(l: &Look, paper: Color) -> Color {
    if l.dark { paper.mix(oklch(0.72, 0.13, 80.0), 0.12) } else { paper.mix(oklch(0.96, 0.08, 95.0), 0.8) }
}

/// A dashed ring for "nobody".
pub fn nobody(l: &Look, size: f32) -> El {
    icon(&NOBODY, size).color(l.k.c.icon_faint).label("Sem responsável")
}

macro_rules! glyph {
    ($name:ident, $id:literal, $body:literal) => {
        pub static $name: Icon = Icon { name: $id, view: 16.0, body: $body };
    };
}

glyph!(STATUS_TODO, "jbb-status-todo", r#"<circle cx="8" cy="8" r="5.6" fill="none" stroke="currentColor" stroke-width="1.6"/>"#);
glyph!(
    STATUS_DOING,
    "jbb-status-doing",
    r#"<circle cx="8" cy="8" r="5.6" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M8 4.4A3.6 3.6 0 0 1 8 11.6Z" fill="currentColor"/>"#
);
glyph!(
    STATUS_DONE,
    "jbb-status-done",
    r#"<circle cx="8" cy="8" r="6.4" fill="currentColor"/><path d="M5.3 8.2L7.2 10L10.8 6.2" fill="none" stroke="white" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#
);
// A card marked in the list for an action on all marked at once.
glyph!(
    MARKED,
    "jbb-marked",
    r#"<rect x="2.2" y="2.2" width="11.6" height="11.6" rx="3.2" fill="currentColor"/><path d="M5.2 8.1L7.1 10L10.8 6.1" fill="none" stroke="white" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#
);
glyph!(KIND_EPIC, "jbb-kind-epic", r#"<path d="M9.2 1.8L3.6 9H7.6L6.8 14.2L12.4 7H8.4Z" fill="currentColor"/>"#);
glyph!(KIND_STORY, "jbb-kind-story", r#"<path d="M4.2 2.4H11.8V13.8L8 11.2L4.2 13.8Z" fill="currentColor"/>"#);
glyph!(KIND_BUG, "jbb-kind-bug", r#"<circle cx="8" cy="8" r="5.2" fill="currentColor"/><circle cx="8" cy="8" r="1.9" fill="white"/>"#);
glyph!(
    KIND_TASK,
    "jbb-kind-task",
    r#"<rect x="2.6" y="2.6" width="10.8" height="10.8" rx="2.6" fill="currentColor"/><path d="M5.4 8.2L7.2 9.9L10.6 6.3" fill="none" stroke="white" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#
);
glyph!(
    KIND_SUBTASK,
    "jbb-kind-subtask",
    r#"<rect x="3" y="3" width="10" height="10" rx="2.5" fill="none" stroke="currentColor" stroke-width="1.5"/><rect x="6" y="6" width="4" height="4" rx="1" fill="currentColor"/>"#
);
glyph!(
    PRIORITY_URGENT,
    "jbb-priority-urgent",
    r#"<rect x="2" y="2" width="12" height="12" rx="3" fill="currentColor"/><path d="M8 4.6V8.8" stroke="white" stroke-width="1.8" stroke-linecap="round"/><circle cx="8" cy="11.2" r="1.05" fill="white"/>"#
);
// A card flagged in Jira as an impediment.
glyph!(FLAG, "jbb-flag", r#"<path d="M4 14.2V2.4" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/><path d="M4.6 2.6H12.6L10.8 5.8L12.6 9H4.6Z" fill="currentColor"/>"#);
glyph!(NOBODY, "jbb-nobody", r#"<circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" stroke-width="1.3" stroke-dasharray="2.2 2"/>"#);
glyph!(
    SEARCH,
    "jbb-search",
    r#"<circle cx="7" cy="7" r="4.2" stroke="currentColor" stroke-width="1.4" fill="none"/><path d="M10.2 10.2L13.4 13.4" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#
);
glyph!(
    INBOX,
    "jbb-inbox",
    r#"<path d="M2.5 9.5L4.3 3.5H11.7L13.5 9.5V12.5H2.5Z" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" fill="none"/><path d="M2.5 9.5H5.6L6.4 11H9.6L10.4 9.5H13.5" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" fill="none"/>"#
);
glyph!(
    SPRINT,
    "jbb-sprint",
    r#"<path d="M13 8A5 5 0 1 1 10.5 3.7" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" fill="none"/><path d="M10.6 1.8V4H12.8" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#
);
glyph!(
    HAND,
    "jbb-hand",
    r#"<path d="M5 8.5V4.2A1 1 0 0 1 7 4.2V7.5M7 7V3.2A1 1 0 0 1 9 3.2V7M9 7V4A1 1 0 0 1 11 4V9.5C11 12 9.6 13.5 7.6 13.5C6 13.5 5.1 12.7 4.2 11.2L2.9 9A1 1 0 0 1 4.6 8L5 8.5" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#
);
glyph!(
    CLOCK,
    "jbb-clock",
    r#"<circle cx="8" cy="8" r="5.5" stroke="currentColor" stroke-width="1.3" fill="none"/><path d="M8 5V8.2L10 9.6" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" fill="none"/>"#
);
glyph!(
    EYE,
    "jbb-eye",
    r#"<path d="M1.8 8C3.2 5.2 5.4 3.8 8 3.8C10.6 3.8 12.8 5.2 14.2 8C12.8 10.8 10.6 12.2 8 12.2C5.4 12.2 3.2 10.8 1.8 8Z" stroke="currentColor" stroke-width="1.3" fill="none"/><circle cx="8" cy="8" r="1.9" fill="currentColor"/>"#
);
glyph!(
    PEN,
    "jbb-pen",
    r#"<path d="M3 13L3.6 10.4L10.6 3.4L12.6 5.4L5.6 12.4Z" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" fill="none"/>"#
);
glyph!(
    CHECKS,
    "jbb-checks",
    r#"<path d="M2.5 8.5L5 11L10 5.5M7.8 10.6L8.2 11L13.5 5.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#
);
glyph!(
    FUNNEL,
    "jbb-funnel",
    r#"<path d="M2.5 3.5H13.5L9.3 8.6V12.6L6.7 13.4V8.6Z" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" fill="none"/>"#
);
glyph!(CLOSE, "jbb-close", r#"<path d="M4.5 4.5L11.5 11.5M11.5 4.5L4.5 11.5" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" fill="none"/>"#);
glyph!(MORE, "jbb-more", r#"<g fill="currentColor"><circle cx="3.5" cy="8" r="1.2"/><circle cx="8" cy="8" r="1.2"/><circle cx="12.5" cy="8" r="1.2"/></g>"#);
glyph!(
    REFRESH,
    "jbb-refresh",
    r#"<path d="M12.8 6.2A5 5 0 1 0 13 9.4" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" fill="none"/><path d="M13.2 2.8V6.4H9.6" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#
);
glyph!(
    EXTERNAL,
    "jbb-external",
    r#"<path d="M9 3H13V7M13 3L7.5 8.5M11 9.5V12.5C11 12.8 10.8 13 10.5 13H3.5C3.2 13 3 12.8 3 12.5V5.5C3 5.2 3.2 5 3.5 5H6.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#
);
glyph!(
    TERMINAL,
    "jbb-terminal",
    r#"<rect x="2.2" y="3" width="11.6" height="10" rx="1.6" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M4.8 6.4L6.8 8L4.8 9.6M8.2 10H11" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#
);
glyph!(
    COPY,
    "jbb-copy",
    r#"<rect x="5.5" y="5.5" width="7.5" height="7.5" rx="1.6" stroke="currentColor" stroke-width="1.3" fill="none"/><path d="M10.5 3.6V3.5C10.5 3 10.1 2.8 9.6 2.8H4.2C3.4 2.8 2.8 3.4 2.8 4.2V9.6C2.8 10.1 3.1 10.5 3.6 10.5" stroke="currentColor" stroke-width="1.3" fill="none"/>"#
);
glyph!(
    LINK,
    "jbb-link",
    r#"<path d="M7 9L9 7M6 6.4L7.4 5A2.4 2.4 0 0 1 11 8.6L9.6 10M6.4 6L5 7.4A2.4 2.4 0 0 0 8.6 11L10 9.6" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" fill="none"/>"#
);
glyph!(
    PAPERCLIP,
    "jbb-paperclip",
    r#"<path d="M12.6 7.6L7.9 12.3A2.9 2.9 0 0 1 3.8 8.2L8.8 3.2A1.9 1.9 0 0 1 11.5 5.9L6.6 10.8A0.9 0.9 0 0 1 5.3 9.5L9.7 5.1" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" fill="none"/>"#
);
glyph!(
    CHEVRON_DOWN,
    "jbb-chevron-down",
    r#"<path d="M4.5 6.5L8 10L11.5 6.5" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#
);
glyph!(
    USER,
    "jbb-user",
    r#"<circle cx="8" cy="5.6" r="2.6" stroke="currentColor" stroke-width="1.3" fill="none"/><path d="M3.2 13.2C3.7 10.9 5.6 9.6 8 9.6C10.4 9.6 12.3 10.9 12.8 13.2" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" fill="none"/>"#
);
glyph!(
    CHEVRON_RIGHT,
    "jbb-chevron-right",
    r#"<path d="M6.5 4.5L10 8L6.5 11.5" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#
);
glyph!(
    KEYBOARD,
    "jbb-keyboard",
    r#"<rect x="1.8" y="4" width="12.4" height="8" rx="1.8" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M4.4 6.6H4.6M7 6.6H7.2M9.4 6.6H9.6M11.8 6.6H12M5.4 9.4H10.6" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>"#
);
glyph!(
    LOGOUT,
    "jbb-logout",
    r#"<path d="M6.5 13H3.5C3.2 13 3 12.8 3 12.5V3.5C3 3.2 3.2 3 3.5 3H6.5M10 5L13 8L10 11M13 8H6.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#
);
glyph!(
    MOON,
    "jbb-moon",
    r#"<path d="M13 9.6A5.4 5.4 0 1 1 6.4 3A4.4 4.4 0 0 0 13 9.6Z" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" fill="none"/>"#
);
glyph!(
    PALETTE,
    "jbb-palette",
    r#"<path d="M8 2.2C4.8 2.2 2.2 4.6 2.2 7.7C2.2 10.9 4.8 13.8 7.6 13.8C8.6 13.8 9.1 13.2 9.1 12.5C9.1 11.6 8.4 11.3 8.4 10.5C8.4 9.8 9 9.3 9.7 9.3H11.2C12.7 9.3 13.8 8.2 13.8 6.8C13.8 4.2 11.2 2.2 8 2.2Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/><circle cx="5.2" cy="7.6" r="0.95" fill="currentColor"/><circle cx="6.9" cy="5" r="0.95" fill="currentColor"/><circle cx="10.1" cy="5.2" r="0.95" fill="currentColor"/>"#
);
glyph!(
    BOARD,
    "jbb-board",
    r#"<rect x="2" y="2.5" width="3.4" height="11" rx="1" stroke="currentColor" stroke-width="1.2" fill="none"/><rect x="6.3" y="2.5" width="3.4" height="7.5" rx="1" stroke="currentColor" stroke-width="1.2" fill="none"/><rect x="10.6" y="2.5" width="3.4" height="9.2" rx="1" stroke="currentColor" stroke-width="1.2" fill="none"/>"#
);
glyph!(
    LIST,
    "jbb-list",
    r#"<path d="M5.5 4H13.5M5.5 8H13.5M5.5 12H13.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/><circle cx="2.8" cy="4" r="0.9" fill="currentColor"/><circle cx="2.8" cy="8" r="0.9" fill="currentColor"/><circle cx="2.8" cy="12" r="0.9" fill="currentColor"/>"#
);
glyph!(
    COLUMNS,
    "jbb-columns",
    r#"<rect x="2.2" y="2.8" width="11.6" height="10.4" rx="1.6" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M6.1 2.8V13.2M9.9 2.8V13.2" stroke="currentColor" stroke-width="1.2"/>"#
);
glyph!(
    LANES,
    "jbb-lanes",
    r#"<rect x="2.2" y="2.8" width="11.6" height="10.4" rx="1.6" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M2.2 6.3H13.8M2.2 9.7H13.8" stroke="currentColor" stroke-width="1.2"/>"#
);
glyph!(
    BOLT,
    "jbb-bolt",
    r#"<path d="M8.8 1.8L3.8 8.9H7.6L7 14.2L12.2 7.1H8.4Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/>"#
);
glyph!(
    CHEVRON_LEFT,
    "jbb-chevron-left",
    r#"<path d="M9.5 4.5L6 8L9.5 11.5" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#
);
