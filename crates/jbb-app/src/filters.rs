//! Narrowing the open list by type, status, assignee, priority and project. Each list keeps its
//! own choice, remembered per account across runs in an owner-only file (see [`load`], [`save`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::path::{Path, PathBuf};

use jbb_core::config;
use jbb_core::model::Card;
use serde::{Deserialize, Serialize};

/// What a list can be narrowed by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Dim {
    Kind,
    Status,
    Assignee,
    Priority,
    Project,
}

impl Dim {
    pub const ALL: [Dim; 5] = [Dim::Status, Dim::Kind, Dim::Assignee, Dim::Priority, Dim::Project];

    pub fn label(self) -> &'static str {
        match self {
            Dim::Kind => "Tipo",
            Dim::Status => "Status",
            Dim::Assignee => "Responsável",
            Dim::Priority => "Prioridade",
            Dim::Project => "Projeto",
        }
    }

    /// The card's value for this dimension: Jira's id, which survives renames, or the name for
    /// a card cached before ids were kept. "None" (no assignee, no priority) is the empty id.
    fn key(self, c: &Card) -> Key<&str> {
        fn id_or_name<'a>(id: &'a str, name: &'a str) -> Key<&'a str> {
            if id.is_empty() { Key::Name(name) } else { Key::Id(id) }
        }
        match self {
            Dim::Kind => id_or_name(&c.kind.id, &c.kind.name),
            Dim::Status => id_or_name(&c.status.id, &c.status.name),
            Dim::Assignee => Key::Id(c.assignee.as_ref().map_or("", |u| u.account_id.as_str())),
            Dim::Priority => c.priority.as_deref().map_or(Key::Id(""), |p| id_or_name(&c.priority_id, p)),
            Dim::Project => id_or_name(&c.project_id, &c.project_key),
        }
    }

    /// What the first version stored for the card (the name, the project key), still accepted.
    fn name(self, c: &Card) -> Option<&str> {
        match self {
            Dim::Kind => Some(&c.kind.name),
            Dim::Status => Some(&c.status.name),
            Dim::Assignee => None,
            Dim::Priority => c.priority.as_deref(),
            Dim::Project => Some(&c.project_key),
        }
    }

    /// How the card's value reads in the menu and on a chip.
    pub fn display(self, c: &Card) -> String {
        match self {
            Dim::Kind => c.kind.name.clone(),
            Dim::Status => c.status.name.clone(),
            Dim::Assignee => c.assignee.as_ref().map_or_else(|| empty_label(self), |u| u.name.clone()),
            Dim::Priority => c.priority.clone().unwrap_or_else(|| empty_label(self)),
            Dim::Project if !c.project_name.is_empty() => format!("{} · {}", c.project_key, c.project_name),
            Dim::Project => c.project_key.clone(),
        }
    }
}

/// A value of a dimension: Jira's id, or (older cards and filters) the name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Key<T = String> {
    Id(T),
    Name(T),
}

impl Key<&str> {
    fn owned(self) -> Key {
        match self {
            Key::Id(s) => Key::Id(s.to_owned()),
            Key::Name(s) => Key::Name(s.to_owned()),
        }
    }
}

impl Key {
    fn raw(&self) -> &str {
        match self {
            Key::Id(s) | Key::Name(s) => s,
        }
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Key::Id(s) => write!(f, "id-{s}"),
            Key::Name(s) => write!(f, "nome-{s}"),
        }
    }
}

/// One dimension's choice: ids, kept apart from names the first version stored (or picked on a
/// card cached without its id), so an id never matches a name that happens to look like it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chosen {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    ids: BTreeMap<String, Picked>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    names: BTreeSet<String>,
}

/// A chosen id: how it read when chosen (shown while no card of the list has it), and the name
/// its cards went by, which a card cached without the id is matched on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picked {
    label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

impl Chosen {
    fn is_empty(&self) -> bool {
        self.ids.is_empty() && self.names.is_empty()
    }

    fn matches(&self, d: Dim, c: &Card) -> bool {
        let by_name = d.name(c).is_some_and(|n| self.names.contains(n));
        match d.key(c) {
            Key::Id(id) => self.ids.contains_key(id) || by_name,
            // A card cached without its id: by name, or by the name a chosen id's cards went by.
            Key::Name(n) => by_name || self.ids.values().any(|p| p.name.as_deref() == Some(n)),
        }
    }
}

/// The values chosen per dimension. A card shows when, for every dimension with a choice, its
/// value is one of the chosen; an empty choice never stays in the map.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "BTreeMap<Dim, Stored>")]
pub struct Filters(BTreeMap<Dim, Chosen>);

/// One dimension's choice on disk: as now, or the bare set of names the first version wrote.
#[derive(Deserialize)]
#[serde(untagged)]
enum Stored {
    Bare(BTreeSet<String>),
    Now(Chosen),
}

impl From<BTreeMap<Dim, Stored>> for Filters {
    fn from(m: BTreeMap<Dim, Stored>) -> Self {
        let chosen = m.into_iter().map(|(d, s)| match s {
            Stored::Now(c) => (d, c),
            // The first version stored the assignee's account id, and "" for none.
            Stored::Bare(v) if matches!(d, Dim::Assignee) => {
                let ids = v.into_iter().map(|v| (v.clone(), Picked { label: if v.is_empty() { empty_label(d) } else { v }, name: None })).collect();
                (d, Chosen { ids, names: BTreeSet::new() })
            }
            Stored::Bare(v) if matches!(d, Dim::Priority) && v.contains("") => {
                let mut names = v;
                names.remove("");
                (d, Chosen { ids: BTreeMap::from([(String::new(), Picked { label: empty_label(d), name: None })]), names })
            }
            Stored::Bare(names) => (d, Chosen { ids: BTreeMap::new(), names }),
        });
        Self(chosen.filter(|(_, c)| !c.is_empty()).collect())
    }
}

impl Filters {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether anything is chosen on `d`.
    pub fn narrows(&self, d: Dim) -> bool {
        self.0.contains_key(&d)
    }

    /// The edit of checking or unchecking `c`, spelled out as the exact ids and names it drops or
    /// adds here, so the file (which another window may have changed) gets just that.
    pub fn toggle_edit(&self, d: Dim, c: &Choice) -> Edit {
        let mut drop = Chosen::default();
        let mut add = Chosen::default();
        let set = self.0.get(&d);
        let picked = |id: &str| set.and_then(|s| s.ids.get(id)).cloned().unwrap_or_default();
        match (&c.key, c.checked) {
            (Key::Id(id), true) => {
                drop.ids.insert(id.clone(), picked(id));
            }
            // A name option stands for the name only: a card it lists that goes by a chosen id's
            // old name is listed under that id instead (see `choices`).
            (Key::Name(n), true) => {
                drop.names.insert(n.clone());
            }
            (Key::Id(id), false) => {
                add.ids.insert(id.clone(), Picked { label: c.label.clone(), name: c.name.clone() });
            }
            (Key::Name(n), false) => {
                add.names.insert(n.clone());
            }
        }
        // Only what this window has chosen: the file may hold the same name or id chosen in
        // another window, which this click never touched.
        let has = set.cloned().unwrap_or_default();
        drop.ids.retain(|id, _| has.ids.contains_key(id));
        drop.names.retain(|n| has.names.contains(n));
        Edit::Change { dim: d, drop, add }
    }

    /// Applies one change.
    pub fn apply(&mut self, e: &Edit) {
        match e {
            Edit::Change { dim, drop, add } => {
                let set = self.0.entry(*dim).or_default();
                set.ids.retain(|id, _| !drop.ids.contains_key(id));
                set.names.retain(|n| !drop.names.contains(n));
                set.ids.extend(add.ids.iter().map(|(id, p)| (id.clone(), p.clone())));
                set.names.extend(add.names.iter().cloned());
            }
            Edit::Clear(d) => {
                self.0.remove(d);
            }
            Edit::ClearAll => self.0.clear(),
        }
        self.0.retain(|_, set| !set.is_empty());
    }

    pub fn matches(&self, c: &Card) -> bool {
        self.0.iter().all(|(d, set)| set.matches(*d, c))
    }

    /// Dimensions with a choice, in menu order.
    pub fn dims(&self) -> impl Iterator<Item = Dim> + '_ {
        Dim::ALL.into_iter().filter(|d| self.0.contains_key(d))
    }
}

/// Every list's filters for one account, keyed by view id: what's saved between runs.
pub type Saved = HashMap<String, Filters>;

/// One change to a list's filters. Applied to what the window shows and, under the account's
/// lock, to what the file has then: another window's change to the same list stays unless this one
/// undoes that very choice.
#[derive(Clone, Debug)]
pub enum Edit {
    /// Drops these ids and names (the `Picked` of a dropped id is ignored), then adds those.
    Change { dim: Dim, drop: Chosen, add: Chosen },
    /// Drops every choice on a dimension.
    Clear(Dim),
    ClearAll,
}

/// One choice in the menu: the value, how it reads, how many cards of the list have it, whether
/// it's checked (under any form), and the older name its cards go by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub key: Key,
    pub label: String,
    pub count: usize,
    pub checked: bool,
    name: Option<String>,
    /// The project of the first card with it: tells apart two statuses or types of one name.
    project: String,
}

/// The values `d` takes in `cards`, most common first, plus any chosen value no card has now (so
/// it can still be unchecked). Labels that would read the same get told apart.
pub fn choices<'a>(cards: impl IntoIterator<Item = &'a Card>, d: Dim, f: &Filters) -> Vec<Choice> {
    let chosen = f.0.get(&d);
    let mut by: BTreeMap<Key<&str>, Choice> = BTreeMap::new();
    let mut add = |key, label: Option<&str>, c: &Card| {
        let choice = by.entry(key).or_insert_with(|| {
            // What the option edits: its own id or name, never a match through another.
            let checked = chosen.is_some_and(|s| match key {
                Key::Id(id) => s.ids.contains_key(id),
                Key::Name(n) => s.names.contains(n),
            });
            Choice {
                key: key.owned(),
                label: label.map_or_else(|| d.display(c), str::to_owned),
                count: 0,
                checked,
                name: d.name(c).map(str::to_owned),
                project: c.project_key.clone(),
            }
        });
        choice.count += 1;
    };
    // Each card under every chosen option that lets it through (its id; its name, chosen as such
    // by the first version; for a card cached without ids, each chosen id whose cards went by its
    // name: which one it has, it can't tell), else under its own value. Those last ones come after
    // the cards that do have the id, which name the option as Jira has it now.
    let mut by_old_name = Vec::new();
    for c in cards {
        let own = d.key(c);
        let mut added = false;
        if let Some(s) = chosen {
            match own {
                Key::Id(id) => {
                    if s.ids.contains_key(id) {
                        add(Key::Id(id), None, c);
                        added = true;
                    }
                }
                Key::Name(n) => {
                    for (id, p) in s.ids.iter().filter(|(_, p)| p.name.as_deref() == Some(n)) {
                        by_old_name.push((Key::Id(id.as_str()), p.label.as_str(), c));
                        added = true;
                    }
                }
            }
            if let Some(n) = d.name(c).filter(|&n| s.names.contains(n)) {
                add(Key::Name(n), None, c);
                added = true;
            }
        }
        if !added {
            add(own, None, c);
        }
    }
    for (key, label, c) in by_old_name {
        add(key, Some(label), c);
    }
    let mut orphans = Vec::new();
    if let Some(s) = chosen {
        for (id, p) in &s.ids {
            if !by.contains_key(&Key::Id(id.as_str())) {
                orphans.push(Choice { key: Key::Id(id.clone()), label: p.label.clone(), count: 0, checked: true, name: p.name.clone(), project: String::new() });
            }
        }
        for n in &s.names {
            let shown = by.contains_key(&Key::Name(n.as_str())) || by.values().any(|c| c.name.as_ref() == Some(n));
            if !shown {
                orphans.push(Choice { key: Key::Name(n.clone()), label: n.clone(), count: 0, checked: true, name: None, project: String::new() });
            }
        }
    }
    let mut out: Vec<Choice> = by.into_values().chain(orphans).collect();
    disambiguate(d, &mut out);
    out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase())));
    out
}

/// Labels that read the same get a tag, longer each round until none do: their project (two
/// statuses or types of one name, as team-managed projects have), else the end of the id (two
/// people of one name), else the whole id.
fn disambiguate(d: Dim, out: &mut [Choice]) {
    let base: Vec<String> = out.iter().map(|c| c.label.clone()).collect();
    let tail = |v: &str, n: usize| v.chars().rev().take(n).collect::<Vec<_>>().into_iter().rev().collect::<String>();
    for round in 0..3 {
        let mut seen: HashMap<String, usize> = HashMap::new();
        for c in out.iter() {
            *seen.entry(c.label.to_lowercase()).or_default() += 1;
        }
        let mut clash = false;
        for (c, b) in out.iter_mut().zip(&base) {
            if seen[&c.label.to_lowercase()] < 2 {
                continue;
            }
            clash = true;
            let raw = c.key.raw();
            let tag = match round {
                0 if d != Dim::Assignee && !c.project.is_empty() => c.project.clone(),
                0 => format!("…{}", tail(raw, 6)),
                1 => format!("…{}", tail(raw, 12)),
                _ => raw.to_owned(),
            };
            // Up front, where a label cut short still shows it.
            c.label = format!("{tag} · {b}");
        }
        if !clash {
            return;
        }
    }
    // Still the same somewhere (a tag that reads like another's label): number the repeats,
    // in key order, so each reads apart and keeps its number while the list stays the same.
    let mut order: Vec<usize> = (0..out.len()).collect();
    order.sort_by(|&a, &b| out[a].key.cmp(&out[b].key));
    let mut taken: BTreeSet<String> = BTreeSet::new();
    for i in order {
        let label = out[i].label.clone();
        let mut n = 1;
        while !taken.insert(out[i].label.to_lowercase()) {
            n += 1;
            out[i].label = format!("({n}) {label}");
        }
    }
}

fn empty_label(d: Dim) -> String {
    match d {
        Dim::Assignee => "Sem responsável".to_owned(),
        Dim::Priority => "Sem prioridade".to_owned(),
        _ => "(vazio)".to_owned(),
    }
}

/// "Status: Em andamento, A fazer" for a chip, naming values as the list's cards do.
pub fn summary(d: Dim, choices: &[Choice]) -> String {
    let names: Vec<&str> = choices.iter().filter(|c| c.checked).map(|c| c.label.as_str()).collect();
    format!("{}: {}", d.label(), names.join(", "))
}

// ---------------------------------------------------------------------------------------------
// On disk: `<config>/filters/<account slug>.json`, owner-only.

/// The filters folder below config folder `base`, created owner-only (with `base`) if needed.
fn folder(base: &Path) -> io::Result<PathBuf> {
    config::private_dir(base)?;
    let dir = base.join("filters");
    config::private_dir(&dir)?;
    Ok(dir)
}

/// The account's saved filters. A file not there yet reads as none (or as what the first version
/// kept in Rune's `prefs.json`); any other failure is an error, and the file stays as it is.
pub fn load(slug: &str) -> io::Result<Saved> {
    load_in(&config::dir()?, slug)
}

/// [`load`] from config folder `base`.
fn load_in(base: &Path, slug: &str) -> io::Result<Saved> {
    match config::read_private(&folder(base)?.join(format!("{slug}.json"))) {
        Ok(raw) => serde_json::from_str(&raw).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => first_version(base, slug),
        Err(e) => Err(e),
    }
}

/// What the first version saved under `list_filters.<slug>` in `prefs.json` (in config folder
/// `base`): none when there's no such file or key, an error when it can't be read or makes no
/// sense.
fn first_version(base: &Path, slug: &str) -> io::Result<Saved> {
    let raw = match config::read_private(&base.join("prefs.json")) {
        Ok(raw) => raw,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Saved::new()),
        Err(e) => return Err(e),
    };
    let bad = |e: serde_json::Error| io::Error::new(io::ErrorKind::InvalidData, format!("prefs.json: {e}"));
    let mut all: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&raw).map_err(bad)?;
    all.remove(&format!("list_filters.{slug}")).map_or_else(|| Ok(Saved::new()), |v| serde_json::from_value(v).map_err(bad))
}

/// Saves change `e` to the filters of list `view`, applied to what the file has now: another
/// window may have changed this list or others. Holds the account's lock throughout, so two
/// windows never lose each other's change, and fails rather than replace a file it can't read.
pub fn save(slug: &str, view: &str, e: &Edit) -> io::Result<()> {
    save_in(&config::dir()?, slug, view, e)
}

/// [`save`] in config folder `base`.
fn save_in(base: &Path, slug: &str, view: &str, e: &Edit) -> io::Result<()> {
    let dir = folder(base)?;
    let _lock = config::lock_private(&dir.join(format!(".{slug}.lock")))?;
    let mut all = load_in(base, slug)?;
    let mut f = all.remove(view).unwrap_or_default();
    f.apply(e);
    if !f.is_empty() {
        all.insert(view.to_owned(), f);
    }
    let body = serde_json::to_vec_pretty(&all).map_err(io::Error::other)?;
    config::write_private(&dir.join(format!("{slug}.json")), &body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;
    use jbb_core::model::{Category, Status, User};

    fn card(key: &str, status: (&str, &str), who: Option<(&str, &str)>, priority: Option<(&str, &str)>) -> Card {
        Card {
            status: Status { id: status.0.into(), name: status.1.into(), category: Category::ToDo },
            priority: priority.map(|p| p.1.into()),
            priority_id: priority.map_or_else(String::new, |p| p.0.into()),
            assignee: who.map(|(id, name)| User { account_id: id.into(), name: name.into() }),
            ..testing::card(key)
        }
    }

    /// Checks `c` if it isn't, else unchecks it, as a click on it does.
    fn toggle(f: &mut Filters, d: Dim, c: &Choice) {
        let e = f.toggle_edit(d, c);
        f.apply(&e);
    }

    fn pick(cards: &[Card], d: Dim, f: &mut Filters, label: &str) {
        let c = choices(cards, d, f).into_iter().find(|c| c.label == label).expect("choice");
        toggle(f, d, &c);
    }

    fn parsed(json: &str) -> Filters {
        serde_json::from_str(json).unwrap_or_else(|e| panic!("{json}: {e}"))
    }

    #[test]
    fn or_within_a_dimension_and_across_them() {
        let a = card("PAG-1", ("1", "A fazer"), Some(("u1", "Caio Moreira")), Some(("2", "Alta")));
        let b = card("PAG-2", ("4", "Em revisão"), None, None);
        let c = card("PAG-3", ("1", "A fazer"), None, Some(("2", "Alta")));
        let all = [a.clone(), b.clone(), c.clone()];
        let mut f = Filters::default();
        assert!(f.matches(&a) && f.matches(&b));
        pick(&all, Dim::Status, &mut f, "A fazer");
        assert!(f.matches(&a) && !f.matches(&b));
        pick(&all, Dim::Status, &mut f, "Em revisão");
        assert!(f.matches(&a) && f.matches(&b) && f.matches(&c));
        pick(&all, Dim::Assignee, &mut f, "Sem responsável");
        assert!(!f.matches(&a) && f.matches(&b) && f.matches(&c));
        pick(&all, Dim::Priority, &mut f, "Alta");
        assert!(!f.matches(&b) && f.matches(&c));
    }

    #[test]
    fn a_renamed_status_still_matches_its_id() {
        let before = [card("PAG-1", ("1", "A fazer"), None, None), card("PAG-2", ("3", "Feito"), None, None)];
        let mut f = Filters::default();
        pick(&before, Dim::Status, &mut f, "A fazer");
        assert!(f.matches(&card("PAG-1", ("1", "Backlog"), None, None)));
        assert!(!f.matches(&card("PAG-3", ("9", "A fazer"), None, None)), "another status of the old name");
    }

    /// Filters as each version stored them still let through just the cards they did.
    #[test]
    fn stored_filters_match_as_they_were_saved() {
        let ana = Some(("u1", "Caio Moreira"));
        let in_review = r#"{"Status":{"ids":{"4":{"label":"Em revisão","name":"Em revisão"}}}}"#;
        let both = r#"{"Status":{"ids":{"4":{"label":"Em revisão","name":"Em revisão"}},"names":["Em revisão"]}}"#;
        let first = r#"{"Status":["A fazer"],"Assignee":["u1"],"Priority":[""]}"#;
        let table: [(&str, Card, bool, &str); 14] = [
            // The first version: bare names, the assignee's account id, "" for none.
            (r#"{"Status":["A fazer"]}"#, card("PAG-1", ("1", "A fazer"), None, None), true, "a name"),
            (r#"{"Status":["A fazer"]}"#, card("PAG-1", ("3", "Feito"), None, None), false, "another name"),
            (first, card("PAG-1", ("1", "A fazer"), ana, None), true, "every dimension"),
            (first, card("PAG-1", ("1", "Backlog"), ana, None), false, "a name, not an id"),
            (first, card("PAG-1", ("1", "A fazer"), ana, Some(("3", "Média"))), false, "\"\": no priority"),
            (r#"{"Assignee":[""]}"#, card("PAG-1", ("1", "A fazer"), None, None), true, "\"\": nobody assigned"),
            (r#"{"Assignee":[""]}"#, card("PAG-1", ("1", "A fazer"), ana, None), false, "someone assigned"),
            (r#"{"Priority":["","Alta"]}"#, card("PAG-1", ("1", "A fazer"), None, Some(("2", "Alta"))), true, "a priority by name"),
            (r#"{"Priority":["","Alta"]}"#, card("PAG-1", ("1", "A fazer"), None, Some(("3", "Baixa"))), false, "another priority"),
            // Now: ids, with the name their cards went by.
            (in_review, card("PAG-1", ("4", "QA"), None, None), true, "the id, renamed"),
            (in_review, card("PAG-9", ("", "Em revisão"), None, None), true, "cached without ids: the name the id went by"),
            (in_review, card("PAG-2", ("7", "Em revisão"), None, None), false, "another id of that name"),
            (both, card("PAG-2", ("7", "Em revisão"), None, None), true, "the name chosen as such"),
            ("{}", card("PAG-2", ("7", "Em revisão"), None, None), true, "nothing chosen"),
        ];
        for (json, c, matches, why) in table {
            assert_eq!(parsed(json).matches(&c), matches, "{why}: {json}");
        }
    }

    /// Unchecking an option of stored filters drops what it stands for, and only that.
    #[test]
    fn an_option_unchecks_just_what_it_stands_for() {
        let both = r#"{"Status":{"ids":{"4":{"label":"Em revisão","name":"Em revisão"}},"names":["Em revisão"]}}"#;
        // What's left: the option still checked, a card it lets through and one it doesn't.
        let table = [
            (r#"{"Status":["A fazer"]}"#, vec![card("PAG-1", ("1", "A fazer"), None, None)], Key::Name("A fazer".into()), None, "a name of the first version: none left"),
            (
                both,
                vec![card("PAG-1", ("4", "QA"), None, None), card("PAG-9", ("", "Em revisão"), None, None)],
                Key::Name("Em revisão".into()),
                Some((Key::Id("4".into()), card("PAG-1", ("4", "QA"), None, None), card("PAG-7", ("7", "Em revisão"), None, None))),
                "by name: the id of that old name stays",
            ),
            (
                both,
                Vec::new(),
                Key::Id("4".into()),
                Some((Key::Name("Em revisão".into()), card("PAG-9", ("7", "Em revisão"), None, None), card("PAG-1", ("4", "QA"), None, None))),
                "by an id no card has: the name stays",
            ),
        ];
        for (json, cards, key, left, why) in table {
            let mut f = parsed(json);
            let option = choices(&cards, Dim::Status, &f).into_iter().find(|o| o.key == key).unwrap_or_else(|| panic!("{why}: no option {key}"));
            assert!(option.checked, "{why}");
            toggle(&mut f, Dim::Status, &option);
            let after = choices(&cards, Dim::Status, &f);
            assert!(after.iter().all(|o| o.key != key || !o.checked), "{why}: unchecked");
            match left {
                None => assert!(f.is_empty(), "{why}"),
                Some((stays, through, out)) => {
                    assert!(after.iter().any(|o| o.key == stays && o.checked), "{why}: {stays} still checked");
                    assert!(f.matches(&through) && !f.matches(&out), "{why}: only what's left lets cards through");
                }
            }
        }
    }

    /// How a card is counted under stored filters: under each chosen option that lets it through.
    #[test]
    fn each_option_counts_the_cards_it_lets_through() {
        let ids_and_name = r#"{"Status":{"ids":{"4":{"label":"Em revisão","name":"Em revisão"},"94":{"label":"Em revisão","name":"Em revisão"}},"names":["Em revisão"]}}"#;
        let table = [
            // "Abertos aqui": one card cached under the old name, one read since, renamed.
            (
                r#"{"Status":["A fazer"]}"#,
                vec![card("PAG-1", ("1", "A fazer"), None, None), card("PAG-2", ("1", "Backlog"), None, None)],
                vec![(Key::Id("1".into()), 1, false), (Key::Name("A fazer".into()), 1, true)],
            ),
            // Cached without ids: it can't tell which of the ids of its name it has.
            (ids_and_name, vec![card("PAG-9", ("", "Em revisão"), None, None)], vec![(Key::Id("4".into()), 1, true), (Key::Id("94".into()), 1, true), (Key::Name("Em revisão".into()), 1, true)]),
        ];
        for (json, cards, want) in table {
            let mut got: Vec<(Key, usize, bool)> = choices(&cards, Dim::Status, &parsed(json)).into_iter().map(|c| (c.key, c.count, c.checked)).collect();
            got.sort();
            assert_eq!(got, want, "{json}");
        }
    }

    #[test]
    fn an_option_reads_as_the_cards_with_its_id_say_whatever_comes_first() {
        let f = parsed(r#"{"Status":{"ids":{"4":{"label":"Em revisão","name":"Em revisão"}}}}"#);
        let cards = [card("PAG-9", ("", "Em revisão"), None, None), card("PAG-1", ("4", "QA"), None, None)];
        let cs = choices(&cards, Dim::Status, &f);
        assert_eq!(cs.iter().map(|c| (c.label.as_str(), c.count)).collect::<Vec<_>>(), vec![("QA", 2)]);
    }

    #[test]
    fn unchecking_drops_only_what_this_window_chose() {
        let fresh = card("PAG-1", ("4", "Em revisão"), None, None);
        let mut shown = Filters::default();
        pick(std::slice::from_ref(&fresh), Dim::Status, &mut shown, "Em revisão");
        // Another window, with a card cached without ids, chose the same status by its name.
        let mut file = parsed(r#"{"Status":{"ids":{"4":{"label":"Em revisão","name":"Em revisão"}},"names":["Em revisão"]}}"#);
        assert!(file.matches(&card("PAG-2", ("4", "QA"), None, None)), "the id chosen here, renamed since");
        let c = choices(std::slice::from_ref(&fresh), Dim::Status, &shown).remove(0);
        let e = shown.toggle_edit(Dim::Status, &c);
        shown.apply(&e);
        file.apply(&e);
        assert!(shown.is_empty());
        assert!(!file.matches(&card("PAG-2", ("4", "QA"), None, None)), "the id this window chose goes from the file too");
        assert!(file.matches(&card("PAG-9", ("", "Em revisão"), None, None)), "the other window's name stays");
    }

    #[test]
    fn an_id_never_matches_a_name_that_looks_like_it() {
        // Status id 10000 is "A fazer"; another status is literally named "10000".
        let by_id = card("PAG-1", ("10000", "A fazer"), None, None);
        let by_name = card("PAG-2", ("20000", "10000"), None, None);
        let mut f = Filters::default();
        pick(&[by_id.clone(), by_name.clone()], Dim::Status, &mut f, "A fazer");
        assert!(f.matches(&by_id) && !f.matches(&by_name));
        let checked: Vec<String> = choices(&[by_id, by_name], Dim::Status, &f).into_iter().filter(|c| c.checked).map(|c| c.label).collect();
        assert_eq!(checked, ["A fazer"]);
    }

    #[test]
    fn a_card_cached_without_its_id_still_matches_the_chosen_one() {
        let fresh = card("PAG-1", ("1", "A fazer"), None, None);
        let mut f = Filters::default();
        pick(std::slice::from_ref(&fresh), Dim::Status, &mut f, "A fazer");
        assert!(f.matches(&card("PAG-2", ("", "A fazer"), None, None)));
        assert!(!f.matches(&card("PAG-3", ("", "Feito"), None, None)));
    }

    #[test]
    fn unchecking_the_last_value_drops_the_dimension() {
        let cards = [card("PAG-1", ("1", "A fazer"), None, None)];
        let mut f = Filters::default();
        pick(&cards, Dim::Kind, &mut f, "Tarefa");
        assert!(f.narrows(Dim::Kind));
        pick(&cards, Dim::Kind, &mut f, "Tarefa");
        assert_eq!(f, Filters::default());
    }

    #[test]
    fn choices_count_values_and_keep_chosen_ones_no_card_has() {
        let cards = [card("PAG-1", ("1", "A fazer"), Some(("u1", "Caio Moreira")), None), card("PAG-2", ("1", "A fazer"), None, None), card("PAG-3", ("3", "Feito"), None, None)];
        let gone = [card("PAG-9", ("7", "Bloqueado"), None, None)];
        let mut f = Filters::default();
        pick(&gone, Dim::Status, &mut f, "Bloqueado");
        let s = choices(&cards, Dim::Status, &f);
        assert_eq!(s.iter().map(|c| (c.label.as_str(), c.count, c.checked)).collect::<Vec<_>>(), [("A fazer", 2, false), ("Feito", 1, false), ("Bloqueado", 0, true)]);
        let who = choices(&cards, Dim::Assignee, &f);
        assert_eq!((&who[0].key, who[0].label.as_str(), who[0].count), (&Key::Id(String::new()), "Sem responsável", 2));
        assert_eq!(who[1].label, "Caio Moreira");
        pick(&cards, Dim::Status, &mut f, "A fazer");
        assert_eq!(summary(Dim::Status, &choices(&cards, Dim::Status, &f)), "Status: A fazer, Bloqueado");
    }

    #[test]
    fn people_and_statuses_of_one_name_are_told_apart() {
        let other = Card { project_key: "OPS".into(), ..card("OPS-1", ("91", "A fazer"), Some(("acc-222222", "Caio Moreira")), None) };
        let cards = [card("PAG-1", ("1", "A fazer"), Some(("acc-111111", "Caio Moreira")), None), other];
        let who: Vec<String> = choices(&cards, Dim::Assignee, &Filters::default()).into_iter().map(|c| c.label).collect();
        assert_eq!(who, ["…111111 · Caio Moreira", "…222222 · Caio Moreira"]);
        let status: Vec<String> = choices(&cards, Dim::Status, &Filters::default()).into_iter().map(|c| c.label).collect();
        assert_eq!(status, ["OPS · A fazer", "PAG · A fazer"]);
    }

    #[test]
    fn a_tag_grows_until_labels_of_one_name_differ() {
        // Same name and same end of id: the tag grows until they differ.
        let a = card("PAG-1", ("1", "A fazer"), Some(("x-aaaa-123456", "Caio Moreira")), None);
        let b = card("PAG-2", ("1", "A fazer"), Some(("x-bbbb-123456", "Caio Moreira")), None);
        let who: Vec<String> = choices(&[a, b], Dim::Assignee, &Filters::default()).into_iter().map(|c| c.label).collect();
        assert_eq!(who, ["…-aaaa-123456 · Caio Moreira", "…-bbbb-123456 · Caio Moreira"]);
        // A tag that reads like another's label still ends up apart.
        let x = card("PAG-1", ("1", "A fazer"), Some(("a-123456789012", "Caio")), None);
        let y = card("PAG-2", ("1", "A fazer"), Some(("b-123456789012", "Caio")), None);
        let z = card("PAG-3", ("1", "A fazer"), Some(("c", "a-123456789012 · Caio")), None);
        let labels: Vec<String> = choices(&[x, y, z], Dim::Assignee, &Filters::default()).into_iter().map(|c| c.label.to_lowercase()).collect();
        let unique: BTreeSet<&String> = labels.iter().collect();
        assert_eq!(unique.len(), labels.len(), "{labels:?}");
    }

    #[test]
    fn a_card_cached_without_ids_is_listed_under_the_id_its_name_points_to() {
        let a = card("PAG-1", ("4", "Em revisão"), None, None);
        let b = Card { project_key: "OPS".into(), ..card("OPS-1", ("94", "Em revisão"), None, None) };
        let old = card("PAG-9", ("", "Em revisão"), None, None);
        // Two chosen ids of that name: the old card can't tell which; each id has its own option.
        let mut f = Filters::default();
        pick(&[a.clone(), b.clone()], Dim::Status, &mut f, "PAG · Em revisão");
        pick(&[a.clone(), b], Dim::Status, &mut f, "OPS · Em revisão");
        assert!(f.matches(&old));
        let all = choices(std::slice::from_ref(&old), Dim::Status, &f);
        let mut options: Vec<(Key, usize, bool)> = all.iter().map(|c| (c.key.clone(), c.count, c.checked)).collect();
        options.sort();
        assert_eq!(options, [(Key::Id("4".into()), 1, true), (Key::Id("94".into()), 1, true)], "an option of each id, the card counted under each, none by name");
        for c in &all {
            toggle(&mut f, Dim::Status, c);
        }
        assert!(f.is_empty());
        // One: the old card is listed (and counted) under it, and unchecking it lets the card go.
        pick(std::slice::from_ref(&a), Dim::Status, &mut f, "Em revisão");
        let c = choices(std::slice::from_ref(&old), Dim::Status, &f).remove(0);
        assert_eq!((&c.key, c.count, c.checked), (&Key::Id("4".into()), 1, true));
        toggle(&mut f, Dim::Status, &c);
        assert!(f.is_empty());
    }

    #[test]
    fn edits_of_two_windows_both_stay() {
        let cards = [card("PAG-1", ("1", "A fazer"), None, Some(("2", "High")))];
        let status = choices(&cards, Dim::Status, &Filters::default()).remove(0);
        let prio = choices(&cards, Dim::Priority, &Filters::default()).remove(0);
        // Both windows opened on no filters; each saves its own change onto what the file has.
        let mut file = Filters::default();
        file.apply(&Filters::default().toggle_edit(Dim::Status, &status));
        file.apply(&Filters::default().toggle_edit(Dim::Priority, &prio));
        assert!(file.narrows(Dim::Status) && file.narrows(Dim::Priority));
        file.apply(&Edit::Clear(Dim::Status));
        assert!(!file.narrows(Dim::Status) && file.narrows(Dim::Priority));
    }

    #[test]
    fn a_project_picked_by_id_still_matches_a_card_cached_without_it() {
        let fresh = card("PAG-1", ("1", "A fazer"), None, None);
        let mut f = Filters::default();
        pick(std::slice::from_ref(&fresh), Dim::Project, &mut f, "PAG · Pagamentos");
        let old = Card { project_id: String::new(), ..card("PAG-2", ("1", "A fazer"), None, None) };
        assert!(f.matches(&old));
        assert!(!f.matches(&Card { project_id: "20020".into(), project_key: "OPS".into(), ..card("OPS-1", ("1", "A fazer"), None, None) }));
        let c = choices(&[old], Dim::Project, &f).remove(0);
        assert!(c.checked);
        toggle(&mut f, Dim::Project, &c);
        assert!(f.is_empty());
    }

    /// The current format never reads back as the first version's bare names (`Stored` is
    /// untagged): ids, names and the empty id of "no priority" come back as they were.
    #[test]
    fn saved_filters_round_trip_through_json() {
        let cards = [card("PAG-1", ("1", "A fazer"), Some(("u1", "Caio Moreira")), None), card("PAG-2", ("3", "Feito"), None, Some(("2", "Alta")))];
        let mut f = parsed(r#"{"Status":["Em revisão"]}"#);
        pick(&cards, Dim::Status, &mut f, "A fazer");
        pick(&cards, Dim::Assignee, &mut f, "Caio Moreira");
        pick(&cards, Dim::Priority, &mut f, "Sem prioridade");
        pick(&cards, Dim::Priority, &mut f, "Alta");
        let saved: Saved = HashMap::from([("mine".to_owned(), f), ("sprint".to_owned(), Filters::default())]);
        let json = serde_json::to_string(&saved).expect("serializes");
        let back: Saved = serde_json::from_str(&json).expect("parses");
        assert_eq!(back, saved);
        assert!(back["mine"].matches(&Card { assignee: cards[0].assignee.clone(), ..card("PAG-3", ("9", "Em revisão"), None, None) }), "the name, still a name");
    }

    // On disk.

    fn status_edit(id: &str, name: &str) -> Edit {
        let c = choices(&[card("PAG-1", (id, name), None, None)], Dim::Status, &Filters::default()).remove(0);
        Filters::default().toggle_edit(Dim::Status, &c)
    }

    fn in_status(id: &str, name: &str) -> Card {
        card("PAG-1", (id, name), None, None)
    }

    #[test]
    fn nothing_saved_reads_as_no_filters() {
        let dir = tempfile::tempdir().unwrap();
        let saved = load_in(dir.path(), "acc").expect("loads");
        assert!(saved.is_empty());
        assert!(dir.path().join("filters").is_dir(), "the folder is made for the next save");
    }

    #[test]
    fn save_keeps_other_lists_and_another_windows_change() {
        let dir = tempfile::tempdir().unwrap();
        save_in(dir.path(), "acc", "mine", &status_edit("1", "A fazer")).expect("saves");
        // Another window: a change of its own to the same list, and one to another list.
        save_in(dir.path(), "acc", "mine", &status_edit("4", "Em revisão")).expect("saves");
        save_in(dir.path(), "acc", "sprint", &status_edit("3", "Feito")).expect("saves");
        let saved = load_in(dir.path(), "acc").expect("loads");
        assert!(saved["mine"].matches(&in_status("1", "A fazer")) && saved["mine"].matches(&in_status("4", "Em revisão")));
        assert!(!saved["mine"].matches(&in_status("3", "Feito")));
        assert!(saved["sprint"].matches(&in_status("3", "Feito")) && !saved["sprint"].matches(&in_status("1", "A fazer")));
        assert!(load_in(dir.path(), "other").expect("loads").is_empty(), "another account's file");
        // Unchecked to nothing: the list leaves the file.
        save_in(dir.path(), "acc", "sprint", &Edit::ClearAll).expect("saves");
        assert_eq!(load_in(dir.path(), "acc").expect("loads").keys().collect::<Vec<_>>(), ["mine"]);
    }

    #[test]
    fn a_file_that_does_not_parse_fails_the_save_and_stays_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        save_in(dir.path(), "acc", "mine", &status_edit("1", "A fazer")).expect("saves");
        let file = dir.path().join("filters").join("acc.json");
        std::fs::write(&file, "{ não é json").expect("writes");
        assert_eq!(load_in(dir.path(), "acc").map_err(|e| e.kind()), Err(io::ErrorKind::InvalidData));
        assert_eq!(save_in(dir.path(), "acc", "mine", &status_edit("4", "Em revisão")).map_err(|e| e.kind()), Err(io::ErrorKind::InvalidData));
        assert_eq!(std::fs::read_to_string(&file).expect("reads"), "{ não é json");
    }

    #[test]
    fn the_first_versions_prefs_are_read_when_there_is_no_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("prefs.json"), r#"{"theme":"dark","list_filters.acc":{"mine":{"Status":["A fazer"]}}}"#).expect("writes");
        let saved = load_in(dir.path(), "acc").expect("loads");
        assert!(saved["mine"].matches(&in_status("9", "A fazer")) && !saved["mine"].matches(&in_status("1", "Feito")));
        assert!(load_in(dir.path(), "other").expect("loads").is_empty(), "no key for that account");
        // The first save carries them into the account's own file.
        save_in(dir.path(), "acc", "mine", &status_edit("3", "Feito")).expect("saves");
        std::fs::write(dir.path().join("prefs.json"), "{}").expect("writes");
        let saved = load_in(dir.path(), "acc").expect("loads");
        assert!(saved["mine"].matches(&in_status("9", "A fazer")) && saved["mine"].matches(&in_status("3", "Feito")));
        // Prefs that make no sense fail, not read as none.
        std::fs::write(dir.path().join("prefs.json"), "[").expect("writes");
        assert_eq!(load_in(dir.path(), "new").map_err(|e| e.kind()), Err(io::ErrorKind::InvalidData));
    }
}
