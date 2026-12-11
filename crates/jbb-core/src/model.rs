//! What the app and the MCP server keep of a Jira issue. Parsed once from the REST JSON, cached
//! as JSON in SQLite, and read by both without touching Jira again.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct User {
    pub account_id: String,
    pub name: String,
}

/// Jira's three status buckets. Every workflow status maps to one of them.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    InProgress,
    ToDo,
    Done,
}

impl Category {
    pub fn from_key(key: &str) -> Self {
        match key {
            "indeterminate" => Self::InProgress,
            "done" => Self::Done,
            _ => Self::ToDo,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::InProgress => "Em andamento",
            Self::ToDo => "A fazer",
            Self::Done => "Concluído",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct Status {
    /// The workflow status id: what board columns map. Empty in cards cached before it was kept.
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub category: Category,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct IssueType {
    /// Stable across renames. Empty in cards cached before it was kept.
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub subtask: bool,
    /// 1 for epics, 0 for stories/tasks/bugs, -1 for subtasks.
    pub level: i32,
}

/// The kind of card, guessed from its type's name and hierarchy level so custom type names
/// ("História", "Débito técnico") still get a sensible mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Epic,
    Story,
    Bug,
    Task,
    Subtask,
}

impl IssueType {
    /// Whether the type's name reads as a bug ("Bug", "Defeito", "Incidente", "Erro"), subtask or
    /// not.
    pub fn reads_as_bug(&self) -> bool {
        let n = self.name.to_lowercase();
        n.contains("bug") || n.contains("defe") || n.contains("incid") || n.contains("erro")
    }

    pub fn kind(&self) -> Kind {
        let n = self.name.to_lowercase();
        if self.level >= 1 || n.contains("epic") || n.contains("épico") {
            Kind::Epic
        } else if self.subtask || self.level < 0 {
            Kind::Subtask
        } else if self.reads_as_bug() {
            Kind::Bug
        } else if n.contains("stor") || n.contains("hist") {
            Kind::Story
        } else {
            Kind::Task
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct ParentRef {
    /// The parent's issue id.
    #[serde(default)]
    pub id: String,
    pub key: String,
    pub summary: String,
}

/// One row of a list: what a list, a search hit or the palette needs, and no more.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct Card {
    pub key: String,
    /// Jira's number for the issue (empty: cached before it was kept).
    #[serde(default)]
    pub id: String,
    pub summary: String,
    pub status: Status,
    pub kind: IssueType,
    pub priority: Option<String>,
    /// The priority's id, stable across renames. Empty when there's none, or in cards cached
    /// before it was kept.
    #[serde(default)]
    pub priority_id: String,
    pub assignee: Option<User>,
    pub reporter: Option<User>,
    pub project_key: String,
    /// Stable even when the project's key changes. Empty in cards cached before it was kept.
    #[serde(default)]
    pub project_id: String,
    pub project_name: String,
    pub parent: Option<ParentRef>,
    pub labels: Vec<String>,
    /// Flagged in Jira as an impediment (see [`Card::is_flagged`]). `None`: this reading didn't
    /// ask (the site has no such field, it wasn't known yet, or the card was cached before it
    /// was kept); it says nothing, so it never clears a stored `Some` of the same version.
    #[serde(default)]
    pub flagged: Option<bool>,
    /// When the card was created, in Unix milliseconds.
    pub created_ms: i64,
    /// Last change in Unix milliseconds: the version of the card. The cache never lets a lower
    /// one replace a higher one.
    pub updated_ms: i64,
}

impl Card {
    /// Whether `other` is a copy of the same issue: the same id, or the same key when either
    /// lacks the id.
    pub fn same_issue(&self, other: &Card) -> bool {
        if self.id.is_empty() || other.id.is_empty() { self.key == other.key } else { self.id == other.id }
    }

    /// Whether Jira has it flagged as an impediment, as far as this copy knows.
    pub fn is_flagged(&self) -> bool {
        self.flagged == Some(true)
    }

    /// Takes the ids (type, status, priority, project) this copy lacks from `other`, a copy of
    /// the same version, where the names agree; and the impediment flag, when this reading
    /// didn't ask for it. Whether any was missing.
    pub fn fill_ids(&mut self, other: &Card) -> bool {
        let fill = |to: &mut String, from: &str, same: bool| {
            let gap = same && to.is_empty() && !from.is_empty();
            if gap {
                from.clone_into(to);
            }
            gap
        };
        if self.key != other.key {
            return false;
        }
        // The issue's own id never changes: taken from any version.
        let mut changed = fill(&mut self.id, &other.id, true);
        if self.updated_ms != other.updated_ms {
            return changed;
        }
        changed |= fill(&mut self.kind.id, &other.kind.id, self.kind.name == other.kind.name);
        changed |= fill(&mut self.status.id, &other.status.id, self.status.name == other.status.name);
        changed |= fill(&mut self.priority_id, &other.priority_id, self.priority == other.priority);
        changed |= fill(&mut self.project_id, &other.project_id, self.project_key == other.project_key);
        if self.flagged.is_none() && other.flagged.is_some() {
            self.flagged = other.flagged;
            changed = true;
        }
        changed
    }

    /// Last change in Unix seconds, for display.
    pub fn updated(&self) -> i64 {
        self.updated_ms.div_euclid(1000)
    }

    /// Creation in Unix seconds, for display.
    pub fn created(&self) -> i64 {
        self.created_ms.div_euclid(1000)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Comment {
    pub id: String,
    pub author: Option<User>,
    /// Unix milliseconds.
    pub created_ms: i64,
    pub edited: bool,
    /// The body as Markdown, converted from Atlassian Document Format.
    pub body: String,
    /// The account ids the body mentions, each once, in the order they appear.
    #[serde(default)]
    pub mentions: Vec<String>,
    /// The name each of `mentions` shows, in the same order (empty when the body has none).
    #[serde(default)]
    pub mention_names: Vec<String>,
}

impl Comment {
    /// Creation in Unix seconds, for display.
    pub fn created(&self) -> i64 {
        self.created_ms.div_euclid(1000)
    }
}

/// Which end of a link an issue sits on. Jira names each end of a link type: "blocks" is the
/// outward one, "is blocked by" the inward one.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Inward,
    Outward,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Link {
    /// The issue link's own id.
    pub id: String,
    /// The link type's id, stable across renames.
    pub type_id: String,
    /// The end the other issue sits on: `Outward` when this issue "blocks" it.
    pub other_side: Side,
    /// How this issue relates to the other one ("bloqueia", "is blocked by"), as Jira names it.
    pub relation: String,
    /// The other issue's id.
    pub issue_id: String,
    pub key: String,
    pub summary: String,
    pub status: Option<Status>,
    pub kind: Option<IssueType>,
    pub priority: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Attachment {
    pub name: String,
    pub size: u64,
    pub url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Detail {
    pub card: Card,
    /// The description as Markdown.
    pub description: String,
    pub comments: Vec<Comment>,
    /// How many comments Jira says the card has: more than `comments.len()` when it stopped
    /// handing them over midway.
    #[serde(default)]
    pub comments_total: usize,
    /// Fetching every comment was tried and didn't close (they changed while it paged through
    /// them, a page failed, it stopped early), whatever the counts say. A reading that skipped
    /// the extra pages on purpose leaves it unset: `comments_total` shows what it skipped.
    #[serde(default)]
    pub comments_partial: bool,
    /// Subtasks, and for epics and stories the issues whose parent this is.
    pub children: Vec<Card>,
    /// How many of `children`, first, were read with every field (a search); the rest are the
    /// partial copies the issue embeds.
    #[serde(default)]
    pub full_children: usize,
    /// The last search for the children failed: `children` holds what the issue embeds, and what
    /// other readings' searches found (see [`Detail::join_children`]), and may miss some.
    #[serde(default)]
    pub children_partial: bool,
    /// When the last search for `children` started, worked or not (this machine's clock, ms; 0:
    /// unknown): orders searches, whatever the version of the body they came with.
    #[serde(default)]
    pub children_read_ms: i64,
    /// (key, id) of the subtasks the issue embeds, in `children` or not (a search that worked
    /// leaves out one moved meanwhile): ids for cards cached without one. Not stored.
    #[serde(skip)]
    pub embedded_ids: Vec<(String, String)>,
    pub links: Vec<Link>,
    pub attachments: Vec<Attachment>,
    pub components: Vec<String>,
    pub fix_versions: Vec<String>,
    pub sprint: Option<String>,
    pub points: Option<f64>,
    pub due: Option<String>,
    pub resolution: Option<String>,
    /// When this reading was taken, in Unix milliseconds.
    pub fetched_ms: i64,
}

impl Detail {
    /// Joins in the children another reading of this issue found, by when their searches started
    /// (the bodies apart): a later search that worked is the list; a later one that failed, or an
    /// earlier one while these stand in for a failed one, only adds those it has, after these.
    /// On the same start (two windows in one ms, or a reading met again) neither is later: these
    /// stay, joined with the other's if either failed.
    pub fn join_children(&mut self, other: &Detail) {
        let (mine, theirs) = (self.children_read_ms, other.children_read_ms);
        if theirs > mine && !other.children_partial {
            self.children_from(other);
            return;
        }
        if (theirs >= mine && other.children_partial) || self.children_partial {
            let added: Vec<Card> = other.children.iter().filter(|c| !self.children.iter().any(|x| x.same_issue(c))).cloned().collect();
            self.children.extend(added);
            self.dedup_children();
            self.children_partial = true;
        }
        self.children_read_ms = self.children_read_ms.max(other.children_read_ms);
    }

    /// The children of `other`, as it has them.
    pub fn children_from(&mut self, other: &Detail) {
        self.children.clone_from(&other.children);
        self.full_children = other.full_children;
        self.children_partial = other.children_partial;
        self.children_read_ms = other.children_read_ms;
    }

    /// Each child once, where it first came (a detail cached before searches dropped repeats
    /// may have one twice); `full_children` counts the ones left of its part.
    pub fn dedup_children(&mut self) {
        let mut keys = std::collections::HashSet::new();
        let mut full = 0;
        let mut i = 0;
        self.children.retain(|c| {
            // By issue: one that moved may come under both keys.
            let keep = keys.insert(if c.id.is_empty() { c.key.clone() } else { format!("#{}", c.id) });
            if keep && i < self.full_children {
                full += 1;
            }
            i += 1;
            keep
        });
        self.full_children = full;
    }

    /// Some comments may be missing from `comments`.
    pub fn missing_comments(&self) -> bool {
        self.comments_partial || self.comments.len() < self.comments_total
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Transition {
    pub id: String,
    pub name: String,
    pub to: Status,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Filter {
    pub id: String,
    pub name: String,
    pub jql: String,
}

/// Whether `s` reads as an issue id (Jira's number for it).
pub fn is_issue_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 19 && s.chars().all(|c| c.is_ascii_digit())
}

/// Whether `s` reads as an issue key (`PROD-123`), case-insensitively.
pub fn looks_like_key(s: &str) -> bool {
    let s = s.trim();
    let Some((project, number)) = s.split_once('-') else { return false };
    !project.is_empty()
        && project.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && project.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !number.is_empty()
        && number.chars().all(|c| c.is_ascii_digit())
}
