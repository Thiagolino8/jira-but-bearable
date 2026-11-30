//! Themes: which one the light and the dark mode use, whether the mode follows the system or its
//! inverse, and the themes made here (see `jbb_core::themes`). The choice shows at once; a
//! worker writes it.

use jbb_core::themes::{self, Catalog, Change, Entry, Palette, Theme};
use rune::TextEdit;

use super::App;
use crate::engine::Cmd;
use crate::theme::{self, Look};

/// The theme screen (see `ui::themes`).
#[derive(Default)]
pub struct ThemesScreen {
    /// A theme being made or changed.
    pub draft: Option<Draft>,
}

/// A theme in the making: its name and, for each mode it has, the colors one picks by hand (the
/// rest come from the theme it started from).
pub struct Draft {
    /// The theme changed (made here), as it was; none for a new one not saved yet.
    pub editing: Option<Entry>,
    /// A new theme: once saved, the modes it has take it.
    pub new: bool,
    pub name: TextEdit,
    pub light: DraftSide,
    pub dark: DraftSide,
    pub problem: Option<String>,
    /// The problem was announced (see `shell::poll`).
    pub said: bool,
    /// Sent to be saved as change `seq`, as this theme: open (and not editable) till it is, or
    /// to show why it wasn't.
    pub saving: Option<(u64, Theme)>,
}

pub struct DraftSide {
    pub on: bool,
    pub canvas: TextEdit,
    pub sidebar: TextEdit,
    pub text: TextEdit,
    pub accent: TextEdit,
    /// The colors not edited here (paper, muted, border), as the theme it started from had them:
    /// kept while its backgrounds and text are, else derived (readable) from the new ones.
    base: Palette,
}

/// The fields of a [`DraftSide`], to edit them by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Canvas,
    Sidebar,
    Text,
    Accent,
}

impl Role {
    pub const ALL: [Role; 4] = [Role::Canvas, Role::Sidebar, Role::Text, Role::Accent];

    pub fn label(self) -> &'static str {
        match self {
            Role::Canvas => "Fundo",
            Role::Sidebar => "Barra lateral",
            Role::Text => "Texto",
            Role::Accent => "Destaque",
        }
    }
}

impl DraftSide {
    fn new(p: &Palette, on: bool) -> Self {
        Self {
            on,
            canvas: TextEdit::new(p.canvas.as_str()),
            sidebar: TextEdit::new(p.sidebar.as_deref().unwrap_or("")),
            text: TextEdit::new(p.text.as_str()),
            accent: TextEdit::new(p.accent.as_str()),
            base: p.clone(),
        }
    }

    pub fn field(&self, r: Role) -> &TextEdit {
        match r {
            Role::Canvas => &self.canvas,
            Role::Sidebar => &self.sidebar,
            Role::Text => &self.text,
            Role::Accent => &self.accent,
        }
    }

    pub fn field_mut(&mut self, r: Role) -> &mut TextEdit {
        match r {
            Role::Canvas => &mut self.canvas,
            Role::Sidebar => &mut self.sidebar,
            Role::Text => &mut self.text,
            Role::Accent => &mut self.accent,
        }
    }

    /// The palette as typed (an empty sidebar: derived from the background).
    pub fn palette(&self) -> Palette {
        let typed = |e: &TextEdit| e.text.trim().to_owned();
        let (canvas, text, sidebar) = (typed(&self.canvas), typed(&self.text), typed(&self.sidebar));
        let sidebar = (!sidebar.is_empty()).then_some(sidebar);
        let kept = (canvas == self.base.canvas && text == self.base.text && sidebar == self.base.sidebar).then_some(&self.base);
        Palette {
            canvas,
            text,
            accent: typed(&self.accent),
            sidebar,
            paper: kept.and_then(|b| b.paper.clone()),
            muted: kept.and_then(|b| b.muted.clone()),
            border: kept.and_then(|b| b.border.clone()),
        }
    }
}

impl Draft {
    pub fn side(&self, dark: bool) -> &DraftSide {
        if dark { &self.dark } else { &self.light }
    }

    pub fn side_mut(&mut self, dark: bool) -> &mut DraftSide {
        if dark { &mut self.dark } else { &mut self.light }
    }

    pub fn theme(&self) -> Theme {
        let side = |s: &DraftSide| s.on.then(|| s.palette());
        Theme { name: self.name.text.trim().to_owned(), light: side(&self.light), dark: side(&self.dark) }
    }
}

impl App {
    /// Whether the window is dark, the system being `system_dark`.
    pub fn dark_now(&self, system_dark: bool) -> bool {
        !self.force_light && (system_dark != self.themes.choice.invert)
    }

    /// The look of the theme mode `dark` uses.
    pub fn look(&self, dark: bool) -> std::rc::Rc<Look> {
        let e = self.themes.resolve(dark);
        match e.theme.variant(dark) {
            Some(p) => theme::look(&e.id, p, dark),
            None => theme::classic(dark),
        }
    }

    /// Follows the system (`false`) or its inverse.
    pub fn set_invert(&mut self, invert: bool) {
        if self.themes.choice.invert != invert {
            self.themes.choice.invert = invert;
            self.write_themes(Change::Use { light: None, dark: None, invert: Some(invert) });
        }
    }

    /// Theme `id` for mode `dark`.
    pub fn pick_theme(&mut self, dark: bool, id: &str) {
        let side = self.themes.choice.side_mut(dark);
        if side != id {
            id.clone_into(side);
            let id = Some(id.to_owned());
            self.write_themes(if dark { Change::Use { light: None, dark: id, invert: None } } else { Change::Use { light: id, dark: None, invert: None } });
        }
    }

    /// Shown here already; the worker makes it on disk and sends back what's saved then (see
    /// `themes_arrived`).
    fn write_themes(&mut self, change: Change) -> u64 {
        self.themes_seq += 1;
        self.engine.send(Cmd::WriteThemes { seq: self.themes_seq, change });
        self.themes_seq
    }

    pub fn open_themes(&mut self) {
        self.menu = None;
        self.help = false;
        self.themes_screen = Some(ThemesScreen::default());
        // Made elsewhere meanwhile (a file, the MCP server with the app closed): read again.
        self.reload_themes();
    }

    pub fn close_themes(&mut self) {
        self.themes_screen = None;
    }

    pub fn reload_themes(&mut self) {
        self.engine.send(Cmd::LoadThemes { seq: self.themes_seq });
    }

    /// The themes as read (see `reload_themes`) or as saved after a change: unless another change
    /// was made here since (what it sends back stands).
    pub(super) fn themes_arrived(&mut self, seq: u64, catalog: Catalog) {
        if seq == self.themes_seq {
            self.themes = catalog;
        }
        // The theme being made is saved (a failure was told first, and cleared `saving`).
        if let Some(t) = self.themes_screen.as_mut().filter(|t| t.draft.as_ref().is_some_and(|d| d.saving.as_ref().is_some_and(|(s, _)| *s == seq))) {
            t.draft = None;
        }
    }

    /// Change `seq` failed: the theme being saved shows why and stays open; anything else, a
    /// toast (the themes as saved come right after: the window shows what stands). A new theme
    /// written before the failure (`saved`) is saved again under its id, not made twice.
    pub(super) fn themes_not_saved(&mut self, seq: u64, why: String, saved: Option<String>) {
        match self.themes_screen.as_mut().and_then(|t| t.draft.as_mut()).filter(|d| d.saving.as_ref().is_some_and(|(s, _)| *s == seq)) {
            Some(d) => {
                if let (Some(id), Some((_, theme))) = (saved, d.saving.take()) {
                    d.editing = Some(Entry { id, theme, built_in: false });
                }
                d.saving = None;
                d.problem = Some(format!("Não deu para salvar: {why}"));
                d.said = false;
            }
            None => self.toast(format!("Não deu para mudar o tema ({why}). A janela mostra o que ficou salvo."), true),
        }
    }

    /// A new theme, from the colors of the ones in use now.
    pub fn new_theme(&mut self) {
        let (light, dark) = (self.themes.resolve(false).clone(), self.themes.resolve(true).clone());
        let palette = |e: &Entry, dark: bool| e.theme.variant(dark).cloned().unwrap_or_else(|| themes::built_in()[0].theme.variant(dark).cloned().expect("the classic has both"));
        self.start_draft(None, true, String::new(), DraftSide::new(&palette(&light, false), true), DraftSide::new(&palette(&dark, true), true));
    }

    /// Changes theme `id` (made here).
    pub fn edit_theme(&mut self, id: &str) {
        let Some(e) = self.themes.get(id).filter(|e| !e.built_in).cloned() else { return };
        let classic = themes::built_in().swap_remove(0).theme;
        let side = |dark: bool| match e.theme.variant(dark) {
            Some(p) => DraftSide::new(p, true),
            None => DraftSide::new(classic.variant(dark).expect("the classic has both"), false),
        };
        let name = e.theme.name.clone();
        let (light, dark) = (side(false), side(true));
        self.start_draft(Some(e), false, name, light, dark);
    }

    fn start_draft(&mut self, editing: Option<Entry>, new: bool, name: String, light: DraftSide, dark: DraftSide) {
        let mut name = TextEdit::new(name);
        name.focused = true;
        let screen = self.themes_screen.get_or_insert_with(ThemesScreen::default);
        screen.draft = Some(Draft { editing, new, name, light, dark, problem: None, said: false, saving: None });
    }

    /// Drops the theme being made; not while it's being saved (it would be saved all the same).
    pub fn cancel_draft(&mut self) {
        if let Some(s) = self.themes_screen.as_mut().filter(|s| s.draft.as_ref().is_some_and(|d| d.saving.is_none())) {
            s.draft = None;
        }
    }

    pub fn draft_mut(&mut self) -> &mut Draft {
        self.themes_screen.as_mut().and_then(|s| s.draft.as_mut()).expect("a theme draft open")
    }

    /// Saves the draft: a new theme takes the modes it has; a changed one keeps where it's used,
    /// unless it changed elsewhere meanwhile. The draft stays open till the worker says it's saved
    /// (see `themes_arrived`); a new theme's id is the one the worker finds free.
    pub fn save_draft(&mut self) {
        let Some(d) = self.themes_screen.as_mut().and_then(|s| s.draft.as_mut()).filter(|d| d.saving.is_none()) else { return };
        let theme = d.theme();
        if let Err(e) = theme.check() {
            d.problem = Some(e);
            d.said = false;
            return;
        }
        let (id, was) = d.editing.as_ref().map(|e| (e.id.clone(), Box::new(e.theme.clone()))).unzip();
        let use_it = d.new;
        let seq = self.write_themes(Change::Put { id, theme: Box::new(theme.clone()), use_it, was });
        if let Some(d) = self.themes_screen.as_mut().and_then(|s| s.draft.as_mut()) {
            d.saving = Some((seq, theme));
        }
    }

    /// Removes theme `id` (made here) as shown, not if it changed elsewhere meanwhile: a mode that
    /// used it goes back to the classic.
    pub fn delete_theme(&mut self, id: &str) {
        let Some(was) = self.themes.get(id).filter(|e| !e.built_in).map(|e| Box::new(e.theme.clone())) else { return };
        self.themes.entries.retain(|e| e.id != id);
        for dark in [false, true] {
            if self.themes.choice.side(dark) == id {
                *self.themes.choice.side_mut(dark) = themes::CLASSIC.into();
            }
        }
        self.write_themes(Change::Delete { id: id.to_owned(), was: Some(was) });
    }
}
