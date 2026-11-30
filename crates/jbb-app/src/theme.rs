//! The look: OpenCode's kit (Inter, IBM Plex Mono, its shadows and metrics) under a warmer
//! palette of our own, plus the marks that carry meaning at a glance: status rings, type glyphs,
//! priority bars and initials avatars.

use jbb_core::model::{Category, Kind};
use rune::{Color, El, Icon, TextStyle, el, icon, oklch, row, text};
use rune_kit::Kit;

pub struct Look {
    pub k: Kit,
    pub dark: bool,
    pub accent: Color,
    pub todo: Color,
    pub doing: Color,
    pub done: Color,
    /// The reading pane's background: a touch warmer than the list's.
    pub paper: Color,
}

/// The two looks are built once per thread and live for the program: views borrow them every
/// frame instead of cloning a kit.
pub fn look(dark: bool) -> &'static Look {
    thread_local! {
        static LOOKS: [&'static Look; 2] = [Box::leak(Box::new(build(false))), Box::leak(Box::new(build(true)))];
    }
    LOOKS.with(|l| l[usize::from(dark)])
}

fn build(dark: bool) -> Look {
    let mut k = rune_theme_opencode::kit(dark).clone();
    let accent = if dark { oklch(0.74, 0.15, 52.0) } else { oklch(0.62, 0.17, 45.0) };
    // Warm the neutrals a little: Jira's blue-grey is the thing we're getting away from.
    let warm = |c: Color, t: f32| c.mix(if dark { oklch(0.30, 0.02, 70.0) } else { oklch(0.96, 0.02, 80.0) }, t);
    k.c.bg_base = warm(k.c.bg_base, 0.18);
    k.c.page = warm(k.c.page, 0.18);
    k.c.layer_01 = warm(k.c.layer_01, 0.12);
    k.c.text_accent = accent;
    k.c.icon_accent = accent;
    let paper = if dark { warm(k.c.bg_base, 0.10) } else { oklch(0.992, 0.004, 85.0) };
    Look {
        dark,
        accent,
        todo: if dark { oklch(0.62, 0.01, 260.0) } else { oklch(0.60, 0.01, 260.0) },
        doing: if dark { oklch(0.72, 0.13, 245.0) } else { oklch(0.56, 0.16, 250.0) },
        done: if dark { oklch(0.72, 0.14, 150.0) } else { oklch(0.56, 0.14, 150.0) },
        paper,
        k,
    }
}

impl Look {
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
