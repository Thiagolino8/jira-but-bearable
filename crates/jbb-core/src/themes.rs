//! Themes: the built-in ones (the app's own look and T3 Code's palettes, adapted) and the ones the
//! person makes, each with a light version, a dark one or both. Which theme the light and the dark
//! mode use is chosen apart, so a light from one theme and a dark from another go together; the
//! mode itself follows the system, or its inverse.
//!
//! Themes made here live in `<config dir>/jira-but-bearable/themes/<id>.toml`; the choice in
//! `<config dir>/jira-but-bearable/theme.json`. The app and the MCP server read and write both.
//!
//! ```toml
//! name = "Meu tema"
//!
//! [light]
//! canvas = "#fafafa"   # behind the lists and the board
//! text = "#1f1f1f"
//! accent = "#2563eb"   # links, marks, focus
//! sidebar = "#f0f0f0"  # optional: the lists' column (else derived)
//! paper = "#ffffff"    # optional: the open card's pane (else `canvas`)
//! muted = "#6b6b6b"    # optional: secondary text (else derived)
//! border = "#e0e0e0"   # optional: dividers (else derived)
//!
//! [dark]
//! canvas = "#111111"
//! text = "#f2f2f2"
//! accent = "#60a5fa"
//! ```

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config;

/// The app's own look (OpenCode's kit, warmed): the default for both modes.
pub const CLASSIC: &str = "jbb";

/// The least contrast between a version's text, secondary text and accent (links, labels, counts
/// are written in it) and each of its backgrounds (WCAG's for body text).
pub const MIN_CONTRAST: f32 = 4.5;

/// How much accent the fields paint under selected text (Rune's `Kit::selection`).
pub const SELECTION: f32 = 0.3;

const MAX_NAME: usize = 40;
const MAX_ID: usize = 40;

/// One version (light or dark) of a theme, in `#rrggbb` (or `#rgb`) colors.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Palette {
    pub canvas: String,
    pub text: String,
    pub accent: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub sidebar: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub paper: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub muted: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub border: Option<String>,
}

/// For an optional field (with `#[serde(default)]`): left out is `None`, given is its value, and
/// `null` is refused (no field here is nullable).
pub fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub light: Option<Palette>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub dark: Option<Palette>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub theme: Theme,
    pub built_in: bool,
}

/// Which theme each mode uses, and whether the mode is the system's inverse.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choice {
    pub light: String,
    pub dark: String,
    pub invert: bool,
}

impl Choice {
    /// The theme mode `dark` uses.
    pub fn side(&self, dark: bool) -> &str {
        if dark { &self.dark } else { &self.light }
    }

    pub fn side_mut(&mut self, dark: bool) -> &mut String {
        if dark { &mut self.dark } else { &mut self.light }
    }
}

impl Default for Choice {
    fn default() -> Self {
        Self { light: CLASSIC.into(), dark: CLASSIC.into(), invert: false }
    }
}

/// Every theme there is, and the choice among them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Catalog {
    pub entries: Vec<Entry>,
    pub choice: Choice,
    /// Files that couldn't be read, each with why: skipped, never fatal.
    pub problems: Vec<String>,
}

impl Default for Catalog {
    fn default() -> Self {
        Self { entries: built_in(), choice: Choice::default(), problems: Vec::new() }
    }
}

/// `#rgb` or `#rrggbb` to its three bytes.
pub fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let h = s.trim().strip_prefix('#')?;
    if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    match h.len() {
        3 => {
            let d = |i: usize| u8::from_str_radix(&h[i..=i], 16).ok().map(|v| v * 17);
            Some([d(0)?, d(1)?, d(2)?])
        }
        6 => Some([byte(0)?, byte(2)?, byte(4)?]),
        _ => None,
    }
}

/// WCAG relative luminance.
fn luminance([r, g, b]: [u8; 3]) -> f32 {
    let lin = |c: u8| {
        let c = f32::from(c) / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

/// WCAG contrast ratio between two colors.
pub fn contrast(a: [u8; 3], b: [u8; 3]) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

impl Palette {
    fn colors(&self) -> impl Iterator<Item = (&'static str, &str)> {
        [("canvas", Some(&self.canvas)), ("text", Some(&self.text)), ("accent", Some(&self.accent)), ("sidebar", self.sidebar.as_ref()), ("paper", self.paper.as_ref()), ("muted", self.muted.as_ref()), ("border", self.border.as_ref())]
            .into_iter()
            .filter_map(|(role, c)| c.map(|c| (role, c.as_str())))
    }

    /// Every color readable; the text dark on light for a light version, light on dark for a dark
    /// one; the text, the secondary text and the accent readable on every background (the lists,
    /// the column beside them, the open card's pane). Colors left out are derived readable (see the
    /// app's `theme`).
    pub fn check(&self, dark: bool) -> Result<(), String> {
        let side = if dark { "escuro" } else { "claro" };
        for (role, c) in self.colors() {
            parse_hex(c).ok_or_else(|| format!("Modo {side}: `{role}` = “{c}” não é uma cor #rrggbb."))?;
        }
        let hex = |c: &str| parse_hex(c).unwrap_or_default();
        let (bg, fg) = (hex(&self.canvas), hex(&self.text));
        if (luminance(bg) < luminance(fg)) != dark {
            let want = if dark { "mais escuro" } else { "mais claro" };
            return Err(format!("Modo {side}: o fundo (`canvas`) precisa ser {want} que o texto."));
        }
        let backs = [("canvas", Some(&self.canvas)), ("sidebar", self.sidebar.as_ref()), ("paper", self.paper.as_ref())];
        let fronts = [("text", Some(&self.text)), ("muted", self.muted.as_ref()), ("accent", Some(&self.accent))];
        for (front, f) in fronts {
            let Some(f) = f else { continue };
            for (back, b) in backs {
                let Some(b) = b else { continue };
                // Every background on the same side of the text (light under dark text, dark
                // under light), so darkening (lightening) a tone reads better on all of them.
                if (luminance(hex(b)) < luminance(hex(f))) != dark {
                    let want = if dark { "mais escuro" } else { "mais claro" };
                    return Err(format!("Modo {side}: `{back}` precisa ser {want} que `{front}`."));
                }
                let ratio = contrast(hex(f), hex(b));
                if ratio < MIN_CONTRAST {
                    return Err(format!("Modo {side}: `{front}` quase não se lê sobre `{back}` (contraste {ratio:.1}:1; o mínimo é {MIN_CONTRAST}:1)."));
                }
            }
        }
        // Selected text in a field keeps its color, over the accent at `SELECTION`.
        for (back, b) in backs {
            let Some(b) = b else { continue };
            let (a, b) = (hex(&self.accent), hex(b));
            let selected = [0, 1, 2].map(|i| (f32::from(b[i]) + (f32::from(a[i]) - f32::from(b[i])) * SELECTION).round() as u8);
            let ratio = contrast(fg, selected);
            if ratio < MIN_CONTRAST {
                return Err(format!("Modo {side}: `text` selecionado quase não se lê sobre `{back}`, com o `accent` a 30% por baixo (contraste {ratio:.1}:1; o mínimo é {MIN_CONTRAST}:1)."));
            }
        }
        Ok(())
    }
}

impl Theme {
    pub fn variant(&self, dark: bool) -> Option<&Palette> {
        if dark { self.dark.as_ref() } else { self.light.as_ref() }
    }

    pub fn check(&self) -> Result<(), String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("O tema precisa de um nome.".into());
        }
        if name.chars().count() > MAX_NAME {
            return Err(format!("Nome longo demais (até {MAX_NAME} caracteres)."));
        }
        if self.light.is_none() && self.dark.is_none() {
            return Err("O tema precisa de um modo claro, um escuro ou os dois.".into());
        }
        for dark in [false, true] {
            if let Some(p) = self.variant(dark) {
                p.check(dark)?;
            }
        }
        Ok(())
    }
}

/// An id made here: lowercase letters, digits and dashes, not a built-in's.
pub fn check_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > MAX_ID || !id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') || id.starts_with('-') {
        return Err(format!("“{id}” não serve de id de tema: use letras minúsculas, números e hífens (até {MAX_ID})."));
    }
    if BUILT_IN.iter().any(|b| b.id == id) {
        return Err(format!("“{id}” é um tema embutido; escolha outro id."));
    }
    Ok(())
}

/// An id for a theme named `name`: its letters, unaccented, in lowercase, dashes between words;
/// never a built-in's.
pub fn id_for(name: &str) -> String {
    let fold = |c: char| match c {
        'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ç' => 'c',
        'ñ' => 'n',
        c => c,
    };
    let mut id = String::new();
    for c in name.chars().flat_map(char::to_lowercase).map(fold) {
        if c.is_ascii_alphanumeric() {
            id.push(c);
        } else if !id.is_empty() && !id.ends_with('-') {
            id.push('-');
        }
    }
    let mut id: String = id.trim_end_matches('-').chars().take(MAX_ID - 5).collect();
    id.truncate(id.trim_end_matches('-').len());
    if id.is_empty() {
        id = "tema".into();
    }
    if BUILT_IN.iter().any(|b| b.id == id) {
        id = format!("meu-{id}");
    }
    id
}

struct BuiltIn {
    id: &'static str,
    name: &'static str,
    light: [&'static str; 7],
    dark: [&'static str; 7],
}

/// canvas, text, accent, sidebar, paper, muted, border. From T3 Code's palettes, a few adapted:
/// accents that read as text on their background, borders that show. Then four after editor
/// themes, kept to their colors but with secondary text (their comments) and accents that read,
/// and a version for the mode each lacks or keeps apart.
const BUILT_IN: [BuiltIn; 11] = [
    // The app's own look: drawn from OpenCode's kit (see the app's `theme`), these approximate it.
    BuiltIn {
        id: CLASSIC,
        name: "Clássico",
        light: ["#f8f6f2", "#1f1c19", "#ad4e14", "#f1eee9", "#fdfcfa", "#6f6a64", "#e6e1da"],
        dark: ["#1f1d1a", "#ede9e4", "#f38c48", "#171513", "#24211e", "#a59f97", "#3a3632"],
    },
    BuiltIn {
        id: "t3-code",
        name: "T3 Code",
        light: ["#fcfcfc", "#27272a", "#1b4ed8", "#fafafa", "#ffffff", "#71717b", "#e4e4e7"],
        dark: ["#0a0a0a", "#f5f5f5", "#5b8cff", "#000000", "#111111", "#8a8a8a", "#222222"],
    },
    BuiltIn {
        id: "t3-chat",
        name: "T3 Chat",
        light: ["#fdf7fd", "#501854", "#bc246f", "#f2e1f4", "#faf3fb", "#94477f", "#eee1ed"],
        dark: ["#1f1a24", "#f9f8fb", "#f471aa", "#171018", "#29232d", "#c9adc0", "#3a3240"],
    },
    BuiltIn {
        id: "grove",
        name: "Grove",
        light: ["#f3f7f4", "#241523", "#1c774d", "#e2ede7", "#f8fbf9", "#6e666d", "#cbd5d1"],
        dark: ["#1b2821", "#fffaff", "#69d69a", "#21362b", "#1f2d25", "#989b9b", "#415f4f"],
    },
    BuiltIn {
        id: "ocean",
        name: "Ocean",
        light: ["#f5f7f8", "#241523", "#266ca7", "#e4ecf2", "#fafbfc", "#6e666f", "#cdd4dc"],
        dark: ["#17212b", "#fffaff", "#70b9ee", "#1e2d3b", "#1b2631", "#93949c", "#405567"],
    },
    BuiltIn {
        id: "ember",
        name: "Ember",
        light: ["#f9f7f5", "#241523", "#a6512a", "#f3eae5", "#fcfbfa", "#70666e", "#ddd2ce"],
        dark: ["#291e1a", "#fffaff", "#f09a64", "#39281f", "#2e221d", "#9a9293", "#664c3f"],
    },
    BuiltIn {
        id: "iris",
        name: "Iris",
        light: ["#f8f7f9", "#241523", "#7253b9", "#edeaf4", "#fcfbfd", "#706670", "#d6d1de"],
        dark: ["#1d1929", "#fffaff", "#9d7df2", "#272139", "#221d30", "#8e8a95", "#4d4366"],
    },
    // Dracula's purple on its blue-grey; light after its Alucard.
    BuiltIn {
        id: "dracula",
        name: "Dracula",
        light: ["#fbf8ef", "#22212c", "#6c45c9", "#f2eee1", "#fffdf7", "#615c78", "#e3dfd0"],
        dark: ["#282a36", "#f8f8f2", "#bd93f9", "#21222c", "#2d2f3d", "#a2a8c8", "#44475a"],
    },
    // Monokai Pro's yellow on its warm charcoal; light after its pink on paper.
    BuiltIn {
        id: "monokai",
        name: "Monokai",
        light: ["#faf4ee", "#2c232e", "#ad2f58", "#f1e8df", "#fffbf7", "#645b61", "#e3d8ce"],
        dark: ["#2d2a2e", "#fcfcfa", "#ffd866", "#221f22", "#333034", "#a8a2a8", "#403e41"],
    },
    // Tokyo Night's blue on its night; light after its Day, with darker text.
    BuiltIn {
        id: "tokyo-night",
        name: "Tokyo Night",
        light: ["#e9eaf0", "#2f3554", "#2851a6", "#dfe0e8", "#f3f4f8", "#50567a", "#cdd0dc"],
        dark: ["#1a1b26", "#c8d0f0", "#7aa2f7", "#16161e", "#1f2131", "#9099c0", "#2f334d"],
    },
    // Ayu: Mirage's yellow on slate for dark, its orange (deepened to read) for light.
    BuiltIn {
        id: "ayu",
        name: "Ayu",
        light: ["#fafafa", "#4a4f55", "#9c4a05", "#f1f2f3", "#ffffff", "#5e636a", "#e1e3e6"],
        dark: ["#1f2430", "#dedbd2", "#ffcc66", "#1a1e28", "#242936", "#9ca1aa", "#343b4c"],
    },
];

pub fn built_in() -> Vec<Entry> {
    let palette = |[canvas, text, accent, sidebar, paper, muted, border]: [&str; 7]| Palette {
        canvas: canvas.into(),
        text: text.into(),
        accent: accent.into(),
        sidebar: Some(sidebar.into()),
        paper: Some(paper.into()),
        muted: Some(muted.into()),
        border: Some(border.into()),
    };
    BUILT_IN.iter().map(|b| Entry { id: b.id.into(), theme: Theme { name: b.name.into(), light: Some(palette(b.light)), dark: Some(palette(b.dark)) }, built_in: true }).collect()
}

impl Catalog {
    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// The theme mode `dark` uses: the chosen one, or the classic when it's gone or has no
    /// such version.
    pub fn resolve(&self, dark: bool) -> &Entry {
        self.get(self.choice.side(dark)).filter(|e| e.theme.variant(dark).is_some()).or_else(|| self.get(CLASSIC)).unwrap_or(&self.entries[0])
    }
}

/// A change to the saved themes, made on what's saved when it runs (not on what a window last
/// read), under a lock the app and the MCP server share.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// The theme of the light and of the dark mode, and whether the mode inverts the system's:
    /// only the parts given change.
    Use { light: Option<String>, dark: Option<String>, invert: Option<bool> },
    /// Theme `id` saved, replacing one of that id; with no id, a new one under an id from its name
    /// that no theme has. `use_it`: the modes it has take it, once it's saved. `was`: the theme
    /// as the change started from it, saved over only if it's still that (not changed nor removed
    /// meanwhile elsewhere).
    Put { id: Option<String>, theme: Box<Theme>, use_it: bool, was: Option<Box<Theme>> },
    /// Theme `id` (made here) removed; a mode that used it goes back to the classic. `was`: the
    /// theme as the one removing it saw it, removed only if it's still that.
    Delete { id: String, was: Option<Box<Theme>> },
}

/// Where the themes are: folders checked to be ours, with no link on the way (see
/// [`config::private_dir`]), so nothing outside them is read, changed or removed.
struct Place {
    themes: PathBuf,
    choice: PathBuf,
    lock: PathBuf,
}

impl Place {
    fn at(base: &Path) -> io::Result<Self> {
        let base = config::private_dir(base)?;
        Ok(Self { themes: config::private_dir(&base.join("themes"))?, choice: base.join("theme.json"), lock: base.join(".themes.lock") })
    }

    /// The saved choice; none saved yet is the default.
    fn choice(&self) -> Result<Choice, String> {
        match config::read_private(&self.choice) {
            Ok(raw) => serde_json::from_str(&raw).map_err(|e| format!("{}: {e}", self.choice.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Choice::default()),
            Err(e) => Err(format!("{}: {e}", self.choice.display())),
        }
    }

    fn load(&self) -> Catalog {
        let mut c = Catalog::default();
        match self.choice() {
            Ok(choice) => c.choice = choice,
            Err(e) => c.problems.push(e),
        }
        let files = match std::fs::read_dir(&self.themes) {
            Ok(d) => d.flatten().map(|f| f.path()).collect(),
            Err(e) => {
                c.problems.push(format!("{}: {e}", self.themes.display()));
                Vec::new()
            }
        };
        let mut made: Vec<Entry> = Vec::new();
        for path in files {
            let Some(id) = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".toml")) else { continue };
            if check_id(id).is_err() {
                continue; // not a theme of ours (a temporary file, a built-in's id)
            }
            let read = config::read_private(&path).map_err(|e| e.to_string()).and_then(|raw| toml::from_str::<Theme>(&raw).map_err(|e| e.to_string())).and_then(|t| t.check().map(|()| t));
            match read {
                Ok(theme) => made.push(Entry { id: id.to_owned(), theme, built_in: false }),
                Err(e) => c.problems.push(format!("{}: {e}", path.display())),
            }
        }
        made.sort_by(|a, b| a.theme.name.to_lowercase().cmp(&b.theme.name.to_lowercase()).then_with(|| a.id.cmp(&b.id)));
        c.entries.extend(made);
        c
    }

    fn save_choice(&self, choice: &Choice) -> Result<(), String> {
        let body = serde_json::to_vec_pretty(choice).map_err(|e| e.to_string())?;
        config::write_private(&self.choice, &body).map_err(|e| e.to_string())
    }

    /// The id of the theme saved, for a [`Change::Put`].
    fn change(&self, change: &Change) -> Result<Option<String>, Failed> {
        let _lock = config::lock_private(&self.lock).map_err(|e| e.to_string())?;
        // A choice that can't be read now isn't written over.
        let mut choice = self.choice()?;
        let before = choice.clone();
        let mut missing = None;
        let mut saved = None;
        // What was written already when the choice fails to be.
        let mut done = None;
        match change {
            Change::Use { light, dark, invert } => {
                let now = self.load();
                for (dark, id) in [(false, light), (true, dark)] {
                    let Some(id) = id else { continue };
                    let e = now.get(id).ok_or_else(|| format!("Não há tema “{id}”."))?;
                    if e.theme.variant(dark).is_none() {
                        return Err(format!("O tema “{}” não tem modo {}.", e.theme.name, if dark { "escuro" } else { "claro" }).into());
                    }
                    id.clone_into(choice.side_mut(dark));
                }
                if let Some(invert) = invert {
                    choice.invert = *invert;
                }
            }
            Change::Put { id, theme, use_it, was } => {
                theme.check()?;
                if let (Some(id), Some(was)) = (id, was)
                    && self.load().get(id).filter(|e| !e.built_in).is_none_or(|e| e.theme != **was)
                {
                    return Err(format!("“{}” mudou ou foi excluído fora daqui enquanto você o editava. Cancele e abra de novo para ver como ficou.", was.name).into());
                }
                let id = match id {
                    Some(id) => {
                        check_id(id)?;
                        id.clone()
                    }
                    None => {
                        let base = id_for(&theme.name);
                        let taken = |i: &str| self.themes.join(format!("{i}.toml")).symlink_metadata().is_ok();
                        (1..).map(|n| if n == 1 { base.clone() } else { format!("{base}-{n}") }).find(|i| !taken(i)).expect("some number is free")
                    }
                };
                let theme = Theme { name: theme.name.trim().to_owned(), ..(**theme).clone() };
                let body = toml::to_string_pretty(&theme).map_err(|e| e.to_string())?;
                config::write_private(&self.themes.join(format!("{id}.toml")), body.as_bytes()).map_err(|e| e.to_string())?;
                done = Some(format!("O tema “{id}” foi salvo, mas não passou a ser usado"));
                if *use_it {
                    for dark in [false, true] {
                        if theme.variant(dark).is_some() {
                            id.clone_into(choice.side_mut(dark));
                        }
                    }
                }
                saved = Some(id);
            }
            Change::Delete { id, was } => {
                check_id(id)?;
                // The file as it is now (one changed into something unreadable too): only gone
                // or the same is removed.
                if let Some(was) = was {
                    match config::read_private(&self.themes.join(format!("{id}.toml"))) {
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                        Err(e) => return Err(e.to_string().into()),
                        Ok(raw) if toml::from_str::<Theme>(&raw).ok().as_ref() == Some(&**was) => {}
                        Ok(_) => return Err(format!("“{}” mudou fora daqui; não foi excluído. Veja como ficou e exclua de novo se quiser.", was.name).into()),
                    }
                }
                match std::fs::remove_file(self.themes.join(format!("{id}.toml"))) {
                    Ok(()) => done = Some(format!("O tema “{id}” foi excluído, mas a escolha salva ainda aponta para ele (a janela usa o Clássico no lugar)")),
                    // Gone already: a mode still pointing at it is moved back all the same.
                    Err(e) if e.kind() == io::ErrorKind::NotFound => missing = Some(format!("Não há tema “{id}”.")),
                    Err(e) => return Err(e.to_string().into()),
                }
                for dark in [false, true] {
                    if choice.side(dark) == id {
                        *choice.side_mut(dark) = CLASSIC.into();
                    }
                }
            }
        }
        if choice != before {
            self.save_choice(&choice).map_err(|e| Failed { why: done.map_or_else(|| e.clone(), |d| format!("{d}: {e}")), saved: saved.clone() })?;
        }
        missing.map_or(Ok(saved), |m| Err(m.into()))
    }
}

/// The built-in themes, the ones made here and the choice, as saved now.
pub fn load() -> Catalog {
    match config::dir().and_then(|b| Place::at(&b)) {
        Ok(p) => p.load(),
        Err(e) => Catalog { problems: vec![e.to_string()], ..Catalog::default() },
    }
}

/// A change that failed: why (saying what was written before, if anything), and the theme a
/// [`Change::Put`] saved before failing to put it to use: saving again under that id ends it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failed {
    pub why: String,
    pub saved: Option<String>,
}

impl From<String> for Failed {
    fn from(why: String) -> Self {
        Self { why, saved: None }
    }
}

/// Makes `change`, then reads everything again: the themes as saved after it, and the id a
/// [`Change::Put`] saved under. A failure may come after a part was written (it says so): read
/// again to see what stands.
pub fn change(change: &Change) -> Result<(Catalog, Option<String>), Failed> {
    let place = config::dir().and_then(|b| Place::at(&b)).map_err(|e| e.to_string())?;
    let id = place.change(change)?;
    Ok((place.load(), id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn palette(canvas: &str, text: &str) -> Palette {
        Palette { canvas: canvas.into(), text: text.into(), accent: text.into(), sidebar: None, paper: None, muted: None, border: None }
    }

    #[test]
    fn built_ins_are_readable_in_both_modes() {
        for e in built_in() {
            assert_eq!(e.theme.check(), Ok(()), "{}", e.id);
        }
    }

    #[test]
    fn hex_takes_short_and_long_forms_only() {
        assert_eq!(parse_hex("#fff"), Some([255, 255, 255]));
        assert_eq!(parse_hex(" #1B4ED8 "), Some([0x1b, 0x4e, 0xd8]));
        for bad in ["fff", "#ffff", "#gggggg", "#ffffffff", "#ééé", ""] {
            assert_eq!(parse_hex(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_version_must_read_as_its_mode() {
        let dark = Palette { paper: Some("#f0f0f0".into()), ..palette("#101010", "#f0f0f0") };
        assert!(dark.check(true).unwrap_err().contains("`paper`"), "the text vanishes on the pane");
        let dark = Palette { accent: "#151515".into(), ..palette("#101010", "#f0f0f0") };
        assert!(dark.check(true).unwrap_err().contains("`accent`"));
        let opposite = Palette { paper: Some("#000000".into()), ..palette("#ffffff", "#767676") };
        assert!(opposite.check(false).unwrap_err().contains("`paper` precisa ser mais claro"), "a black pane under grey text in a light version");
        let dark = Palette { accent: "#151515".into(), ..palette("#101010", "#f0f0f0") };
        assert!(dark.check(true).unwrap_err().contains("`accent`"));
        // Black text and accent on grey: each reads, but not selected (over the accent at 30%).
        let grey = palette("#757575", "#000000");
        assert!(contrast([0; 3], [0x75; 3]) >= MIN_CONTRAST);
        assert!(grey.check(false).unwrap_err().contains("selecionado"));
        let light = palette("#ffffff", "#111111");
        assert_eq!(light.check(false), Ok(()));
        assert!(light.check(true).unwrap_err().contains("mais escuro"));
        assert!(palette("#ffffff", "#dddddd").check(false).unwrap_err().contains("contraste"));
        assert!(Palette { muted: Some("azul".into()), ..light.clone() }.check(false).unwrap_err().contains("`muted`"));
        let none = Theme { name: "Vazio".into(), light: None, dark: None };
        assert!(none.check().is_err());
        assert!(Theme { name: " ".into(), light: Some(light), dark: None }.check().is_err());
    }

    #[test]
    fn ids_come_from_names_and_never_shadow_built_ins() {
        assert_eq!(id_for("Meu Tema Noturno"), "meu-tema-noturno");
        assert_eq!(id_for("Café com leite!"), "cafe-com-leite");
        assert_eq!(id_for("Ocean"), "meu-ocean");
        assert_eq!(id_for("✨"), "tema");
        assert!(check_id("ocean").is_err());
        assert!(check_id("../x").is_err());
        assert!(check_id("-x").is_err());
        assert_eq!(check_id("meu-ocean"), Ok(()));
    }

    fn put(id: Option<&str>, theme: &Theme, use_it: bool) -> Change {
        Change::Put { id: id.map(str::to_owned), theme: Box::new(theme.clone()), use_it, was: None }
    }

    #[test]
    fn saves_loads_and_deletes_themes_and_the_choice() {
        let dir = tempfile::tempdir().unwrap();
        let place = Place::at(&dir.path().join("jbb")).unwrap();
        let theme = Theme { name: " Noite ".into(), light: None, dark: Some(palette("#101010", "#f0f0f0")) };
        place.change(&put(Some("noite"), &theme, false)).unwrap();
        place.change(&Change::Use { light: Some("ocean".into()), dark: Some("noite".into()), invert: Some(true) }).unwrap();
        // Files that aren't themes of ours are skipped; a broken one is reported.
        std::fs::write(place.themes.join("notes.txt"), "x").unwrap();
        config::write_private(&place.themes.join("quebrado.toml"), b"name = 1").unwrap();

        let c = place.load();
        let made = c.get("noite").unwrap();
        assert!(!made.built_in);
        assert_eq!(made.theme.name, "Noite", "trimmed when saved");
        assert_eq!(c.choice, Choice { light: "ocean".into(), dark: "noite".into(), invert: true });
        assert_eq!(c.resolve(true).id, "noite");
        assert_eq!(c.resolve(false).id, "ocean");
        assert_eq!(c.problems.len(), 1, "{:?}", c.problems);
        assert!(c.problems[0].contains("quebrado.toml"));

        // Only the parts given change.
        place.change(&Change::Use { light: None, dark: None, invert: Some(false) }).unwrap();
        assert_eq!(place.load().choice, Choice { light: "ocean".into(), dark: "noite".into(), invert: false });
        assert!(place.change(&Change::Use { light: Some("noite".into()), dark: None, invert: None }).unwrap_err().why.contains("modo claro"));
        assert!(place.change(&Change::Use { light: None, dark: Some("sumiu".into()), invert: None }).is_err());

        let other = Theme { name: "Outra".into(), ..theme.clone() };
        assert!(place.change(&Change::Delete { id: "noite".into(), was: Some(Box::new(other)) }).unwrap_err().why.contains("mudou fora daqui"), "not the theme the window showed");
        let shown = Theme { name: "Noite".into(), ..theme.clone() };
        let file = place.themes.join("noite.toml");
        let kept = std::fs::read(&file).unwrap();
        config::write_private(&file, b"name = \"Noite\"\n[dark]\ncanvas = \"azul\"").unwrap();
        assert!(place.change(&Change::Delete { id: "noite".into(), was: Some(Box::new(shown.clone())) }).is_err(), "changed into something unreadable: kept");
        assert!(file.exists());
        config::write_private(&file, &kept).unwrap();
        place.change(&Change::Delete { id: "noite".into(), was: Some(Box::new(shown)) }).unwrap();
        let c = place.load();
        assert!(c.get("noite").is_none());
        assert_eq!(c.choice.dark, CLASSIC, "the mode that used it falls back");
        assert_eq!(c.choice.light, "ocean");
        assert!(place.change(&Change::Delete { id: "noite".into(), was: None }).is_err());
        assert!(place.change(&Change::Delete { id: "ocean".into(), was: None }).is_err(), "built-ins stay");
    }

    #[test]
    fn a_new_theme_never_takes_a_saved_ones_id_and_is_used_once_saved() {
        let dir = tempfile::tempdir().unwrap();
        let place = Place::at(&dir.path().join("jbb")).unwrap();
        let first = Theme { name: "Noite".into(), light: None, dark: Some(palette("#101010", "#f0f0f0")) };
        let second = Theme { name: "Noite".into(), light: Some(palette("#ffffff", "#111111")), dark: None };
        place.change(&put(None, &first, false)).unwrap();
        assert_eq!(place.change(&put(None, &second, true)).unwrap().as_deref(), Some("noite-2"));
        let c = place.load();
        assert_eq!(c.get("noite").unwrap().theme, first, "kept");
        assert_eq!(c.get("noite-2").unwrap().theme, second);
        assert_eq!((c.choice.light.as_str(), c.choice.dark.as_str()), ("noite-2", CLASSIC), "only the mode it has");

        // Changed from what it was elsewhere meanwhile: not saved over.
        let edited = Theme { name: "Noite clara".into(), ..second.clone() };
        let stale = Change::Put { id: Some("noite".into()), theme: Box::new(edited.clone()), use_it: false, was: Some(Box::new(second.clone())) };
        assert!(place.change(&stale).unwrap_err().why.contains("fora daqui"));
        assert_eq!(place.load().get("noite").unwrap().theme, first);
        let fresh = Change::Put { id: Some("noite-2".into()), theme: Box::new(edited.clone()), use_it: false, was: Some(Box::new(second.clone())) };
        place.change(&fresh).unwrap();
        assert_eq!(place.load().get("noite-2").unwrap().theme, edited);

        // A theme refused leaves the choice alone.
        let bad = Theme { name: "Ruim".into(), light: Some(palette("#ffffff", "#eeeeee")), dark: None };
        assert!(place.change(&put(None, &bad, true)).is_err());
        assert_eq!(place.load().choice.light, "noite-2");
        assert!(serde_json::from_str::<Palette>(r##"{"canvas":"#fff","text":"#000","accent":"#000","muted":null}"##).is_err(), "null isn't left out");

        // A mode left pointing at a theme gone is moved back when it's deleted again.
        std::fs::remove_file(place.themes.join("noite-2.toml")).unwrap();
        assert!(place.change(&Change::Delete { id: "noite-2".into(), was: None }).is_err());
        assert_eq!(place.load().choice.light, CLASSIC);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_on_the_way_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("x.toml"), "keep").unwrap();
        std::fs::create_dir(dir.path().join("jbb")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, dir.path().join("jbb/themes")).unwrap();
        assert!(Place::at(&dir.path().join("jbb")).is_err());
        assert!(elsewhere.join("x.toml").exists());
    }

    #[test]
    fn a_missing_theme_or_version_resolves_to_the_classic() {
        let mut c = Catalog::default();
        c.entries.push(Entry { id: "so-claro".into(), theme: Theme { name: "Só claro".into(), light: Some(palette("#ffffff", "#111111")), dark: None }, built_in: false });
        c.choice = Choice { light: "sumiu".into(), dark: "so-claro".into(), invert: false };
        assert_eq!(c.resolve(false).id, CLASSIC);
        assert_eq!(c.resolve(true).id, CLASSIC);
    }
}
