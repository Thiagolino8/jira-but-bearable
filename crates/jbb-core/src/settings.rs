//! Per-account preferences: `<config dir>/jira-but-bearable/<slug>/settings.toml`, optional and
//! owner-only. Everything has a default except the links that make a card a correction, which
//! the app asks for the first time it needs them (a link's direction can't be guessed).
//!
//! ```toml
//! [corrections]
//! types = ["Bug", "10004"]                            # names or ids; unset: bug-like types
//! links = [{ type_id = "10003", parent_side = "inward" }]
//!
//! [boards]
//! PAG = 42                                            # the main board of a project
//!
//! [inbox]
//! comment = 25                                        # any signal's weight; see `inbox::Weights`
//! review_columns = ["Code Review"]
//! work_hours = "09:00-18:00"                          # local; "aguardando resposta" counts by them
//! work_days = "seg-sex"                               # or a list: "seg,qua,sex"
//!
//! [api]
//! per_minute = 60                                     # requests to Jira, app and service together
//!
//! [repos.PAG]
//! github = "org/pagamentos"                           # where the card's PRs are looked for
//! ```

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Deserialize;

use crate::inbox::Weights;
use crate::model::{IssueType, Side};
use crate::{Config, config};

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub corrections: Corrections,
    /// The main board of each project, by project key: where a card on several boards counts.
    pub boards: BTreeMap<String, u64>,
    /// What each inbox signal is worth, and where its bands start.
    pub inbox: Weights,
    pub api: Api,
    /// Each project's repositories, by project key.
    pub repos: BTreeMap<String, Repo>,
    /// Project ID or absolute path where a thread started from Jira begins. Unset: T3 Code's
    /// "No project".
    pub t3_project: Option<String>,
}

/// A project's repositories.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Repo {
    /// On GitHub, `org/name`: the card's PRs are looked for there.
    pub github: Option<String>,
    /// The t3code target its cards are sent to (a `[t3.<name>]`).
    pub t3: Option<String>,
}

/// The account's requests to Jira: the inbox's readings and the automations share them.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Api {
    pub per_minute: u32,
}

impl Default for Api {
    fn default() -> Self {
        Self { per_minute: 60 }
    }
}

/// What makes a card a correction of another: a correction type **and** a bond to the parent,
/// either a configured link or, for a subtask, its parent (see [`crate::corrections`]).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Corrections {
    /// Issue type names or ids. Unset: the types whose names read as bugs ("Bug", "Defeito",
    /// "Incidente"), subtasks included.
    pub types: Option<Vec<String>>,
    /// The link types that bind a correction to its parent, and on which end the parent sits.
    pub links: Vec<LinkRule>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkRule {
    pub type_id: String,
    pub parent_side: Side,
}

impl Corrections {
    /// Whether an issue of type `kind` can be a correction.
    pub fn is_type(&self, kind: &IssueType) -> bool {
        match &self.types {
            Some(types) => types.iter().any(|t| (!kind.id.is_empty() && *t == kind.id) || t.eq_ignore_ascii_case(&kind.name)),
            None => kind.reads_as_bug(),
        }
    }
}

impl Settings {
    /// Where `cfg`'s account keeps its settings.
    pub fn path_for(cfg: &Config) -> Result<PathBuf, String> {
        let account = cfg.account_id().ok_or("a conta ainda não foi confirmada no Jira")?;
        Ok(config::dir().map_err(|e| e.to_string())?.join(cfg.cache_slug(account)).join("settings.toml"))
    }

    /// The account's settings: the defaults when there's no file; an error naming the line when
    /// the file doesn't parse, or when it isn't a private file of ours.
    pub fn load(cfg: &Config) -> Result<Self, String> {
        let path = Self::path_for(cfg)?;
        let account = cfg.account_id().ok_or("a conta ainda não foi confirmada no Jira")?;
        // Each folder on the way a real one of ours (not a link to another account's), opened
        // from the one before, then the file itself.
        let app = config::dir().map_err(|e| e.to_string())?;
        match config::read_private_below(&app, &[&cfg.cache_slug(account), "settings.toml"]) {
            Ok(raw) => Self::parse(&raw).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        toml::from_str(raw).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::test_support::issue_type as kind;

    #[test]
    fn parses_corrections_and_main_boards() {
        let s = Settings::parse(
            r#"
            [corrections]
            types = ["Defeito", "10004"]
            links = [{ type_id = "10003", parent_side = "inward" }]

            [boards]
            PAG = 42

            [repos.PAG]
            github = "org/pagamentos"
            "#,
        )
        .unwrap();
        assert_eq!(s.corrections.links, [LinkRule { type_id: "10003".into(), parent_side: Side::Inward }]);
        assert_eq!(s.boards.get("PAG"), Some(&42));
        assert!(s.corrections.is_type(&kind("1", "defeito")));
        assert!(s.corrections.is_type(&kind("10004", "Outro nome")));
        assert!(!s.corrections.is_type(&kind("1", "Bug")), "a list set is the whole list");
        assert_eq!(s.repos["PAG"].github.as_deref(), Some("org/pagamentos"));
    }

    #[test]
    fn defaults_to_bug_like_types_and_no_links() {
        let s = Settings::parse("").unwrap();
        assert!(s.corrections.links.is_empty());
        assert!(s.corrections.is_type(&kind("1", "Bug")) && s.corrections.is_type(&kind("2", "Defeito")));
        assert!(!s.corrections.is_type(&kind("3", "Tarefa")));
    }

    #[test]
    fn reads_working_hours_and_days() {
        use crate::inbox::WorkHours;
        let s = Settings::parse("[inbox]\nwork_hours = \"08:30-17:00\"\nwork_days = \"seg,qua,sex-dom\"").unwrap();
        assert_eq!(s.inbox.work_hours, WorkHours { start_min: 510, end_min: 1020 });
        assert_eq!(s.inbox.work_days.0, [true, false, true, false, true, true, true]);
        assert_eq!(Settings::default().inbox.work_days.0, [true, true, true, true, true, false, false]);
    }

    #[test]
    fn invalid_settings_report_the_location_and_bad_input() {
        for (name, input, line, value) in [
            ("reversed work hours", "[inbox]\nwork_hours = \"18:00-09:00\"", "line 2", "18:00-09:00"),
            ("unknown weekday", "[inbox]\nwork_days = \"seg-xyz\"", "line 2", "seg-xyz"),
            ("unknown link side", "[corrections]\nlinks = [{ type_id = \"1\", parent_side = \"up\" }]", "line 2", "\"up\""),
            ("unknown section", "[correction]\n", "line 1", "[correction]"),
        ] {
            let error = Settings::parse(input).expect_err(name);
            assert!(error.contains(line), "{name}: {error}");
            assert!(error.contains(value), "{name}: {error}");
        }
    }
}
