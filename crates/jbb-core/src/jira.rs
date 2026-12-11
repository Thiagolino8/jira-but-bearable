//! A blocking Jira Cloud REST client (API v3). Every call runs off the UI thread: the app's
//! workers and the MCP server own one each. `Client` is cheap to clone and shares connections.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Map, Value, json};

use crate::board::{Board, BoardSummary, Column};
use crate::inbox::{Gathered, StatusChange};
use crate::model::{Attachment, Card, Category, Comment, Detail, Filter, IssueType, Link, ParentRef, Side, Status, Transition, User, looks_like_key};
use crate::{Config, adf, capture, edit, time};

mod development;
pub use development::{DevelopmentItem, DevelopmentItems, DevelopmentKind, DevelopmentSummary};

#[derive(Debug, Clone)]
pub enum Error {
    /// Jira answered with an error status; the message is Jira's own when it sent one.
    Http(u16, String),
    /// Jira refused (400) for want of fields, by id: those it named (its `errors`, or labels its
    /// message quotes), or, `guessed`, it named none and these are the transition's screen. The
    /// message is all it said.
    Fields { fields: Vec<String>, message: String, guessed: bool },
    /// Jira asked to slow down (429, or 503 with `Retry-After`): nothing was done. `retry_after`
    /// is how long it asked to wait, in seconds, when it said.
    RateLimited { status: u16, retry_after: Option<u64> },
    Network(String),
    Parse(String),
    /// Refused before any request: a site the token mustn't go to, or a malformed key.
    Invalid(String),
    /// Whoever asked no longer wants the answer (see [`Client::until`]): no request was sent.
    Ended,
    /// The account's request budget for the minute ran out (see [`Client::metered`]): nothing
    /// was sent; it refills in `retry_after` seconds.
    Budget { retry_after: u64 },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Http(401, _) => write!(f, "O Jira recusou as credenciais (401). Confira o e-mail e gere um novo API token."),
            Self::Http(403, m) => write!(f, "Sem permissão para isso no Jira (403). {m}"),
            Self::Http(404, m) => write!(f, "Não encontrado no Jira (404). {m}"),
            Self::RateLimited { status, retry_after: Some(secs) } => write!(f, "O Jira pediu para ir mais devagar ({status}). Tente de novo em {secs} s."),
            Self::RateLimited { status, retry_after: None } => write!(f, "O Jira pediu para ir mais devagar ({status}). Tente de novo em instantes."),
            Self::Http(code, m) => write!(f, "O Jira respondeu {code}. {m}"),
            Self::Fields { message, .. } => write!(f, "O Jira respondeu 400. {message}"),
            Self::Network(m) => write!(f, "Sem conexão com o Jira: {m}"),
            Self::Parse(m) => write!(f, "Resposta inesperada do Jira: {m}"),
            Self::Invalid(m) => f.write_str(m),
            Self::Ended => f.write_str("Sessão encerrada."),
            Self::Budget { retry_after } => write!(f, "O limite de requisições ao Jira deste minuto acabou; continua em {retry_after} s."),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Custom field ids differ per site; [`Client::field_ids`] finds them once.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct FieldIds {
    pub sprint: Option<String>,
    pub points: Option<String>,
    /// The impediment flag (`Flagged`, a checkbox field): `None` when the site has none, or
    /// more than one field could be it.
    #[serde(default)]
    pub flagged: Option<String>,
}

/// The most children a detail lists.
const CHILDREN: usize = 200;

pub const CARD_FIELDS: &[&str] =
    &["summary", "status", "issuetype", "priority", "assignee", "reporter", "project", "parent", "labels", "created", "updated"];

/// The longest pause Jira's `Retry-After` is taken for: past it (a day), one that long.
pub const MAX_PAUSE: Duration = Duration::from_secs(86_400);

/// The pause Jira asked for (a minute, if it didn't say), within [`MAX_PAUSE`].
pub fn pause(retry_after: Option<u64>) -> Duration {
    Duration::from_secs(retry_after.unwrap_or(60).max(1)).min(MAX_PAUSE)
}

/// A search's pages as read: the items, whether they're all of them, and the error that stopped the
/// reading after some came (the budget ran out, or Jira asked for a pause).
#[derive(Debug)]
pub struct Pages<T> {
    pub items: Vec<T>,
    pub all: bool,
    pub stopped: Option<Error>,
}

impl<T> Pages<T> {
    /// The items and whether they're all, or the error that stopped the reading.
    fn whole(self) -> Result<(Vec<T>, bool)> {
        match self.stopped {
            Some(e) => Err(e),
            None => Ok((self.items, self.all)),
        }
    }
}

/// See [`Client::board_ids_page`].
#[derive(Clone, Debug)]
pub struct BoardIdsPage {
    pub ids: Vec<u64>,
    pub next: Option<u64>,
    pub trusted: bool,
}

struct BoardPage {
    boards: Vec<BoardSummary>,
    next: Option<u64>,
    trusted: bool,
}

/// See [`Client::members`].
#[derive(Debug, Default)]
pub struct Members {
    pub picked: std::collections::HashSet<String>,
    pub settled: std::collections::HashSet<String>,
    pub stopped: Option<Error>,
}

/// See [`Client::changelog_page`].
#[derive(Clone, Debug)]
pub struct ChangelogPage {
    pub changes: Vec<StatusChange>,
    pub entries: usize,
    pub last: bool,
    pub total: Option<usize>,
}

/// See [`Client::bulk_changelog_page`].
#[derive(Debug)]
pub struct BulkChangelogPage {
    /// Status changes by issue id, including entries for issues returned with no changes.
    pub changes: HashMap<String, Vec<StatusChange>>,
    /// Number of unfiltered history entries per issue on this page.
    pub entries: HashMap<String, usize>,
    pub next: Option<String>,
}

#[derive(Clone)]
pub struct Client {
    agent: ureq::Agent,
    base: String,
    auth: String,
    /// Whether whoever asked still wants answers (a session not ended): checked between the
    /// pages of a search.
    live: Option<std::sync::Arc<dyn Fn() -> bool + Send + Sync>>,
    /// Takes one request from a budget before each one (see [`Client::metered`]).
    meter: Option<std::sync::Arc<dyn Fn() -> Result<()> + Send + Sync>>,
    /// Until when (and for which status) Jira asked for a pause, shared by the clones: no request
    /// goes out before, whatever step asks.
    held: std::sync::Arc<std::sync::Mutex<Option<(std::time::Instant, u16)>>>,
    /// The site's impediment field (see [`FieldIds::flagged`]), shared by the clones: every
    /// reading of cards asks for it once known (see [`Client::set_flag_field`]).
    flag: std::sync::Arc<std::sync::RwLock<Option<String>>>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client").field("base", &self.base).finish_non_exhaustive()
    }
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

pub fn user(v: &Value) -> Option<User> {
    Some(User { account_id: v["accountId"].as_str()?.to_owned(), name: s(&v["displayName"]) })
}

fn status(v: &Value) -> Status {
    Status { id: s(&v["id"]), name: s(&v["name"]), category: Category::from_key(v["statusCategory"]["key"].as_str().unwrap_or("new")) }
}

fn names(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x["name"].as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

/// Why a card can't be flagged: the site's impediment field isn't known (none, more than one, or
/// the fields couldn't be read; see [`FieldIds::flagged`]).
pub const NO_FLAG_FIELD: &str = "Não achei o campo de impedimento (Flagged) neste Jira.";

/// Whether the impediment field `flag` (see [`FieldIds::flagged`]) of an issue's `fields` holds
/// Jira's own option (a site may add others to the field); `None` when it wasn't asked for.
fn is_flagged(f: &Value, flag: Option<&str>) -> Option<bool> {
    flag.map(|id| f[id].as_array().is_some_and(|a| a.iter().any(|o| o["value"].as_str().is_some_and(|v| v.eq_ignore_ascii_case("Impediment")))))
}

/// A card from an issue as `search/jql` or `issue/{key}` returns it, with the impediment field
/// `flag` when it was asked for (without it, [`Card::flagged`] says nothing).
pub fn card(v: &Value, flag: Option<&str>) -> Option<Card> {
    let f = &v["fields"];
    let parent = f["parent"]["key"].as_str().map(|key| ParentRef { id: s(&f["parent"]["id"]), key: key.to_owned(), summary: s(&f["parent"]["fields"]["summary"]) });
    Some(Card {
        key: v["key"].as_str()?.to_owned(),
        id: s(&v["id"]),
        summary: s(&f["summary"]),
        status: status(&f["status"]),
        kind: issue_type(&f["issuetype"]),
        priority: f["priority"]["name"].as_str().map(str::to_owned),
        priority_id: s(&f["priority"]["id"]),
        assignee: user(&f["assignee"]),
        reporter: user(&f["reporter"]),
        project_key: s(&f["project"]["key"]),
        project_id: s(&f["project"]["id"]),
        project_name: s(&f["project"]["name"]),
        parent,
        labels: f["labels"].as_array().map(|a| a.iter().filter_map(|l| l.as_str().map(str::to_owned)).collect()).unwrap_or_default(),
        flagged: is_flagged(f, flag),
        created_ms: f["created"].as_str().and_then(time::parse_ms).unwrap_or(0),
        updated_ms: f["updated"].as_str().and_then(time::parse_ms).unwrap_or(0),
    })
}

fn comment(c: &Value) -> Comment {
    let created_ms = c["created"].as_str().and_then(time::parse_ms).unwrap_or(0);
    let updated = c["updated"].as_str().and_then(time::parse_ms).unwrap_or(created_ms);
    let (mentions, mention_names) = adf::mentioned(&c["body"]).into_iter().unzip();
    Comment {
        id: s(&c["id"]),
        author: user(&c["author"]),
        created_ms,
        edited: updated > created_ms + 60_000,
        body: adf::to_markdown(&c["body"]),
        mentions,
        mention_names,
    }
}

fn comment_id(c: &Value) -> &str {
    c["id"].as_str().unwrap_or_default()
}

/// The first raw entry repeats the previous page's last one, even if it was a duplicate.
fn append_comments(page: &[Value], last: &mut Option<String>, seen: &mut HashSet<String>, out: &mut Vec<Comment>) -> Option<usize> {
    let page = if let Some(last) = last {
        let (overlap, rest) = page.split_first()?;
        if comment_id(overlap) != last {
            return None;
        }
        rest
    } else {
        page
    };
    if let Some(c) = page.last() {
        *last = Some(comment_id(c).to_owned());
    }
    out.extend(page.iter().filter(|c| seen.insert(comment_id(c).to_owned())).map(comment));
    Some(page.len())
}

/// An issue link as an issue's `issuelinks` holds it, seen from that issue.
fn link(l: &Value) -> Option<Link> {
    let (other, side, relation) = if l["outwardIssue"].is_object() {
        (&l["outwardIssue"], Side::Outward, &l["type"]["outward"])
    } else {
        (&l["inwardIssue"], Side::Inward, &l["type"]["inward"])
    };
    let f = &other["fields"];
    Some(Link {
        id: s(&l["id"]),
        type_id: s(&l["type"]["id"]),
        other_side: side,
        relation: s(relation),
        issue_id: s(&other["id"]),
        key: other["key"].as_str()?.to_owned(),
        summary: s(&f["summary"]),
        status: f["status"].is_object().then(|| status(&f["status"])),
        kind: f["issuetype"].is_object().then(|| issue_type(&f["issuetype"])),
        priority: f["priority"]["name"].as_str().map(str::to_owned),
    })
}

/// The status changes in a changelog history (`created`, `items`).
fn status_items(h: &Value) -> Vec<StatusChange> {
    let created = &h["created"];
    let at_ms = created.as_str().and_then(time::parse_ms).or_else(|| {
        // The bulk endpoint also returns Unix timestamps as numbers.
        created.as_i64().map(|t| if t.unsigned_abs() < 100_000_000_000 { t * 1000 } else { t })
    }).unwrap_or(0);
    h["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["fieldId"].as_str().unwrap_or_else(|| i["field"].as_str().unwrap_or_default()) == "status")
        .map(|i| StatusChange { at_ms, from: s(&i["from"]), to: s(&i["to"]) })
        .collect()
}

/// What the inbox reads of an issue a [`Client::gather`] search returned.
fn gathered(v: &Value, sprint: Option<&str>, flagged: Option<&str>) -> Option<Gathered> {
    let card = card(v, flagged)?;
    let f = &v["fields"];
    let log = &v["changelog"];
    let histories = log["histories"].as_array();
    // Whole only when Jira says how many there are and gave them all.
    let changes = match (histories, log["total"].as_u64()) {
        (Some(h), Some(total)) if total as usize == h.len() => {
            let mut c: Vec<StatusChange> = h.iter().flat_map(status_items).collect();
            c.sort_by_key(|c| c.at_ms);
            Some(c)
        }
        _ => None,
    };
    let sprint_end_ms = sprint.and_then(|id| f[id].as_array()).and_then(|a| a.iter().find(|x| x["state"] == "active")).and_then(|x| x["endDate"].as_str()).and_then(time::parse_ms);
    Some(Gathered {
        links: f["issuelinks"].as_array().into_iter().flatten().filter_map(link).collect(),
        subtasks: f["subtasks"].as_array().into_iter().flatten().filter_map(|c| crate::jira::card(c, None)).collect(),
        due_day: f["duedate"].as_str().and_then(time::parse_ms).map(|ms| ms.div_euclid(86_400_000)),
        flagged: card.is_flagged(),
        sprint_end_ms,
        changes,
        card,
    })
}

fn issue_type(t: &Value) -> IssueType {
    IssueType { id: s(&t["id"]), name: s(&t["name"]), subtask: t["subtask"].as_bool().unwrap_or(false), level: t["hierarchyLevel"].as_i64().unwrap_or(0) as i32 }
}

fn sprint_name(v: &Value) -> Option<String> {
    let sprints = v.as_array()?;
    let pick = sprints.iter().find(|x| x["state"] == "active").or_else(|| sprints.last())?;
    pick["name"].as_str().map(str::to_owned)
}

/// `key` if it's an issue key (`ABC-123`), so it can go into a URL path as is.
fn issue(key: &str) -> Result<&str> {
    if looks_like_key(key) { Ok(key) } else { Err(Error::Invalid(format!("“{key}” não é uma chave de card (ex.: ABC-123)."))) }
}

/// The labels `message` quotes as fields' ("…", “…”, '…', ‘…’ or «…», with the word "campo" or
/// "field" out of quotes before them in the same clause, from the last `.`, `;`, `!` or `?` out of
/// quotes; or listed right after one: `, ` `e` `and` `ou` `or`), trimmed. Each line (one of Jira's messages, see `finish`) on its own. A quote inside
/// another is part of it; an apostrophe (a `'` or `’` after a letter, or between letters) neither
/// opens nor closes one.
fn quoted_fields(message: &str) -> Vec<&str> {
    message.lines().flat_map(quoted_in_line).collect()
}

/// [`quoted_fields`] of one line.
fn quoted_in_line(line: &str) -> Vec<&str> {
    const PAIRS: [(char, char); 5] = [('"', '"'), ('“', '”'), ('\'', '\''), ('‘', '’'), ('«', '»')];
    let of_field = |plain: &str| plain.split(|c: char| !c.is_alphanumeric()).any(|w| matches!(w.to_lowercase().as_str(), "campo" | "campos" | "field" | "fields"));
    let after_letter = |k: usize| line[..k].chars().next_back().is_some_and(char::is_alphanumeric);
    let opens = |k: usize, c: char| PAIRS.iter().any(|(open, _)| *open == c) && !(c == '\'' && after_letter(k));
    let closes = |k: usize, c: char, close: char| {
        let before_letter = line[k + c.len_utf8()..].chars().next().is_some_and(char::is_alphanumeric);
        c == close && !(matches!(c, '\'' | '’') && after_letter(k) && before_letter)
    };
    // Commas and conjunctions only: a `:` or `=` after a label leads to its value, not a field.
    let listing = |plain: &str| plain.split(|c: char| c == ',' || c.is_whitespace()).all(|w| matches!(w.to_lowercase().as_str(), "" | "e" | "and" | "ou" | "or"));
    let mut out = Vec::new();
    // `field`: the clause, out of quotes, names a field since the last label taken; `taken`: the
    // quote before was one.
    let (mut at, mut field, mut taken) = (0, false, false);
    while let Some((i, c)) = line[at..].char_indices().map(move |(k, c)| (at + k, c)).find(|&(k, c)| opens(k, c)) {
        let plain = &line[at..i];
        let asked = match plain.rfind(['.', ';', '!', '?']) {
            Some(end) => {
                field = of_field(&plain[end + 1..]);
                field
            }
            None => {
                field = field || of_field(plain);
                field || (taken && listing(plain))
            }
        };
        let close = PAIRS.iter().find(|(open, _)| *open == c).map_or(c, |&(_, close)| close);
        let start = i + c.len_utf8();
        let Some(end) = line[start..].char_indices().map(|(k, c)| (start + k, c)).find(|&(k, c)| closes(k, c, close)).map(|(k, _)| k) else {
            at = start;
            continue;
        };
        if asked {
            out.push(line[start..end].trim());
            field = false;
        }
        taken = asked;
        at = end + close.len_utf8();
    }
    out
}

/// The fields of a `fields` object of `editmeta` or a transition's screen, keyed by id. An entry
/// that isn't an object is still there, unsupported: only Jira knows what it takes.
fn meta_fields(fields: &Value) -> Vec<capture::Field> {
    let with_id = |(id, f): (&String, &Value)| {
        let mut f = if f.is_object() { f.clone() } else { json!({}) };
        f["fieldId"] = json!(id);
        f
    };
    fields.as_object().into_iter().flatten().map(with_id).filter_map(|f| capture::field(&f)).collect()
}

/// [`issue`], or an issue's id: the issue itself, whatever key it has now.
fn issue_or_id(key: &str) -> Result<&str> {
    if crate::model::is_issue_id(key) { Ok(key) } else { issue(key) }
}

/// `key` if it's a project key (`ABC`, `ABC_2`).
pub fn project_key(key: &str) -> Result<&str> {
    let mut chars = key.chars();
    let ok = chars.next().is_some_and(|c| c.is_ascii_uppercase()) && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    if ok { Ok(key) } else { Err(Error::Invalid(format!("“{key}” não é uma chave de projeto (ex.: ABC)."))) }
}

/// Escapes a value for a JQL double-quoted string.
pub fn jql_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

impl Client {
    /// Fails, without sending anything, when the site isn't one the token may go to.
    pub fn new(cfg: &Config) -> Result<Self> {
        cfg.check_site().map_err(Error::Invalid)?;
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .timeout_connect(Some(Duration::from_secs(8)))
            .http_status_as_error(false)
            .user_agent("jira-but-bearable")
            .build()
            .into();
        let creds = base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", cfg.email.trim(), cfg.token.trim()));
        Ok(Self { agent, base: cfg.base_url(), auth: format!("Basic {creds}"), live: None, meter: None, held: Default::default(), flag: Default::default() })
    }

    /// Sends no request once `live` says no one wants the answers ([`Error::Ended`]).
    pub fn until(mut self, live: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        self.live = Some(std::sync::Arc::new(live));
        self
    }

    /// Asks `take` before each request: an error from it (say [`Error::Budget`]) is the
    /// request's, and nothing is sent.
    pub fn metered(mut self, take: impl Fn() -> Result<()> + Send + Sync + 'static) -> Self {
        self.meter = Some(std::sync::Arc::new(take));
        self
    }

    /// The impediment field to ask for with every card from now on (see [`FieldIds::flagged`]),
    /// for this client and its clones. [`Client::field_ids`] sets it too.
    pub fn set_flag_field(&self, id: Option<String>) {
        *self.flag.write().unwrap_or_else(|e| e.into_inner()) = id;
    }

    fn flag_field(&self) -> Option<String> {
        self.flag.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// [`CARD_FIELDS`], and the impediment field `flag` when there's one.
    fn card_fields(flag: Option<&str>) -> Vec<&str> {
        CARD_FIELDS.iter().copied().chain(flag).collect()
    }

    pub fn base_url(&self) -> &str {
        &self.base
    }

    fn finish(resp: std::result::Result<ureq::http::Response<ureq::Body>, ureq::Error>, now: impl FnOnce() -> i64) -> Result<Value> {
        let mut resp = resp.map_err(|e| Error::Network(e.to_string()))?;
        let code = resp.status().as_u16();
        // Seconds, or the date to come back at (RFC 9110 §10.2.3).
        let retry_after = resp.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| {
            let v = v.trim();
            // Digits past what u64 holds: as long as it gets (`Client` callers cap the pause).
            let secs = (!v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())).then(|| v.parse::<u64>().unwrap_or(u64::MAX));
            secs.or_else(|| time::parse_http_date(v).map(|at| at.saturating_sub(now()).max(0) as u64))
        });
        if code == 429 || (code == 503 && retry_after.is_some()) {
            return Err(Error::RateLimited { status: code, retry_after });
        }
        let body = resp.body_mut().with_config().limit(64 * 1024 * 1024).read_to_string();
        // An error's status stands even when its body can't be read: a refusal stays one.
        let body = match body {
            Err(_) if !(200..300).contains(&code) => return Err(Error::Http(code, String::new())),
            body => body.map_err(|e| Error::Network(e.to_string()))?,
        };
        if !(200..300).contains(&code) {
            let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let mut msgs: Vec<String> = v["errorMessages"].as_array().map(|a| a.iter().filter_map(|m| m.as_str().map(str::to_owned)).collect()).unwrap_or_default();
            let fields = v["errors"].as_object();
            if let Some(map) = fields {
                msgs.extend(map.iter().map(|(k, m)| format!("{k}: {}", m.as_str().unwrap_or_default())));
            }
            // One per line: each says its own thing (see `quoted_fields`).
            let message = msgs.join("\n");
            return Err(match fields.filter(|m| code == 400 && !m.is_empty()) {
                Some(map) => Error::Fields { fields: map.keys().cloned().collect(), message, guessed: false },
                None => Error::Http(code, message),
            });
        }
        if body.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&body).map_err(|e| Error::Parse(e.to_string()))
    }

    /// Before any request: none once whoever asked has gone (a session ended), nor while a pause
    /// Jira asked for runs ([`Error::RateLimited`] with the time left, nothing sent).
    fn live(&self) -> Result<()> {
        if self.live.as_ref().is_some_and(|live| !live()) {
            return Err(Error::Ended);
        }
        let held = *self.held.lock().unwrap_or_else(|e| e.into_inner());
        match held {
            Some((until, status)) if std::time::Instant::now() < until => {
                let left = until.saturating_duration_since(std::time::Instant::now());
                Err(Error::RateLimited { status, retry_after: Some(left.as_secs_f64().ceil().max(1.0) as u64) })
            }
            _ => self.meter.as_ref().map_or(Ok(()), |take| take()),
        }
    }

    /// Jira's answer, holding every later request when it asks for a pause.
    fn answer(&self, resp: std::result::Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<Value> {
        let r = Self::finish(resp, time::now);
        if let Err(Error::RateLimited { status, retry_after }) = &r {
            self.hold(*status, *retry_after, std::time::Instant::now());
        }
        r
    }

    fn hold(&self, status: u16, retry_after: Option<u64>, now: std::time::Instant) {
        let until = now + pause(retry_after);
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        // Answers racing each other: the longest pause asked for stands.
        if held.is_none_or(|(at, _)| at < until) {
            *held = Some((until, status));
        }
    }

    fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value> {
        self.live()?;
        let mut req = self.agent.get(format!("{}{path}", self.base)).header("Authorization", &self.auth).header("Accept", "application/json");
        for (k, v) in query {
            req = req.query(*k, *v);
        }
        self.answer(req.call())
    }

    fn send(&self, method: &str, path: &str, body: &Value) -> Result<Value> {
        self.live()?;
        self.send_now(method, path, body)
    }

    /// [`Client::send`] without asking [`Client::live`] first: any error is the request's own.
    fn send_now(&self, method: &str, path: &str, body: &Value) -> Result<Value> {
        let url = format!("{}{path}", self.base);
        let req = match method {
            "PUT" => self.agent.put(url),
            _ => self.agent.post(url),
        };
        let req = req.header("Authorization", &self.auth).header("Accept", "application/json").header("Content-Type", "application/json");
        self.answer(req.send(body.to_string().as_bytes()))
    }

    pub fn myself(&self) -> Result<User> {
        let v = self.get("/rest/api/3/myself", &[])?;
        user(&v).ok_or_else(|| Error::Parse("myself sem accountId".into()))
    }

    /// The time zone of my Jira profile (an IANA name), if it says.
    pub fn time_zone(&self) -> Result<Option<String>> {
        let v = self.get("/rest/api/3/myself", &[])?;
        Ok(v["timeZone"].as_str().filter(|z| !z.is_empty()).map(str::to_owned))
    }

    pub fn field_ids(&self) -> Result<FieldIds> {
        let v = self.get("/rest/api/3/field", &[])?;
        let mut ids = FieldIds::default();
        let mut flags = Vec::new();
        for f in v.as_array().into_iter().flatten() {
            let id = s(&f["id"]);
            let name = s(&f["name"]).to_lowercase();
            let custom = s(&f["schema"]["custom"]);
            if custom == "com.atlassian.jira.plugin.system.customfieldtypes:multicheckboxes" && name == "flagged" {
                flags.push(id.clone());
            }
            if ids.sprint.is_none() && (custom.ends_with(":gh-sprint") || name == "sprint") {
                ids.sprint = Some(id);
            } else if custom.ends_with(":jsw-story-points") || name == "story point estimate" {
                ids.points = Some(id); // team-managed estimate wins
            } else if ids.points.is_none() && (name == "story points" || name == "pontos da história" || name == "story points estimate") {
                ids.points = Some(id);
            }
        }
        // Several fields named so: none can be told to be the flag.
        if let [one] = flags.as_slice() {
            ids.flagged = Some(one.clone());
        }
        self.set_flag_field(ids.flagged.clone());
        Ok(ids)
    }

    /// Up to `max` cards matching `jql`, following pages of 100 while Jira hands out a new
    /// `nextPageToken` (its absence, or `isLast: true`, ends the list).
    pub fn search(&self, jql: &str, max: usize) -> Result<Vec<Card>> {
        self.search_all(jql, max, &[]).map(|(cards, _)| cards)
    }

    /// [`Client::search`], each card once, and whether those are all of them: the pages ran out
    /// within `max` and no card came twice (pages aren't a snapshot: one moved meanwhile may come
    /// again, and another be skipped). A cursor that stops moving, or a session ended between
    /// pages (see [`Client::until`]), is an error: nothing half-read passes for an answer.
    /// `reconcile`: ids of issues changed lately, read as they are now rather than as Jira's
    /// search index still has them (at most 50).
    pub fn search_all(&self, jql: &str, max: usize, reconcile: &[u64]) -> Result<(Vec<Card>, bool)> {
        let flag = self.flag_field();
        let parse = |v: &Value| card(v, flag.as_deref());
        self.search_pages(json!({ "jql": jql, "fields": Self::card_fields(flag.as_deref()) }), max, reconcile, parse, |c| c)?.whole()
    }

    /// [`Client::search_all`] with the fields (and `expand`) `body` asks for, each issue parsed
    /// by `parse`; `card_of` tells its card (which issue, and which version). The pages read before
    /// the budget ran out or Jira asked for a pause come with that error (see [`Pages`]).
    fn search_pages<T>(&self, base: Value, max: usize, reconcile: &[u64], parse: impl Fn(&Value) -> Option<T>, card_of: impl Fn(&T) -> &Card) -> Result<Pages<T>> {
        let mut out: Vec<T> = Vec::new();
        let mut at = std::collections::HashMap::new();
        let mut twice = false;
        let mut ended = false;
        let mut token: Option<String> = None;
        // Empty pages may still point on; a cursor that goes back, or pages that bring nothing new
        // three times running, cut it short (not all).
        let mut tokens = std::collections::HashSet::new();
        let mut idle = 0;
        // Pages Jira answered, empty ones too: past the first, a stop is a partial answer.
        let mut pages = 0;
        while out.len() < max {
            let before = out.len();
            let mut body = base.clone();
            body["maxResults"] = json!((max - out.len()).min(100));
            if let Some(t) = &token {
                body["nextPageToken"] = json!(t);
            }
            if !reconcile.is_empty() {
                body["reconcileIssues"] = json!(reconcile[..reconcile.len().min(50)]);
            }
            let v = match self.send("POST", "/rest/api/3/search/jql", &body) {
                Ok(v) => v,
                Err(e @ (Error::Budget { .. } | Error::RateLimited { .. })) if pages > 0 => {
                    out.truncate(max);
                    return Ok(Pages { items: out, all: false, stopped: Some(e) });
                }
                Err(e) => return Err(e),
            };
            let page = v["issues"].as_array().ok_or_else(|| Error::Parse("busca sem `issues`".into()))?;
            pages += 1;
            // Once each issue (by id; by key without one), where it first came, as read last unless
            // older: it may have moved meanwhile, even to another key.
            for c in page.iter().filter_map(&parse) {
                let card = card_of(&c);
                let issue = if card.id.is_empty() { card.key.clone() } else { format!("#{}", card.id) };
                match at.get(&issue) {
                    Some(&i) => {
                        twice = true;
                        if card.updated_ms >= card_of(&out[i]).updated_ms {
                            out[i] = c;
                        }
                    }
                    None => {
                        at.insert(issue, out.len());
                        out.push(c);
                    }
                }
            }
            let next = v["nextPageToken"].as_str().filter(|t| !t.is_empty()).map(str::to_owned);
            if next.is_none() || v["isLast"].as_bool() == Some(true) {
                ended = true;
                break;
            }
            idle = if out.len() == before { idle + 1 } else { 0 };
            // The cursor stopped moving: whatever came isn't the answer (a list would lose cards).
            if idle >= 3 || next.as_ref().is_some_and(|t| !tokens.insert(t.clone())) {
                return Err(Error::Invalid("a paginação do Jira parou de avançar; tente de novo".into()));
            }
            token = next;
        }
        let all = ended && !twice && out.len() <= max;
        out.truncate(max);
        Ok(Pages { items: out, all, stopped: None })
    }

    /// Full-text search over summary, description and comments, newest first.
    pub fn text_search(&self, query: &str, max: usize) -> Result<Vec<Card>> {
        let words: Vec<String> = query.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric())).filter(|w| !w.is_empty()).map(|w| format!("{w}*")).collect();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let jql = format!("text ~ {} ORDER BY updated DESC", jql_quote(&words.join(" ")));
        self.search(&jql, max)
    }

    pub fn card(&self, key: &str) -> Result<Card> {
        let flag = self.flag_field();
        let v = self.get(&format!("/rest/api/3/issue/{}", issue(key)?), &[("fields", &Self::card_fields(flag.as_deref()).join(","))])?;
        card(&v, flag.as_deref()).ok_or_else(|| Error::Parse(format!("{key} sem campos")))
    }

    /// Issue `id` (Jira's number for it), under its key now.
    pub fn card_by_id(&self, id: &str) -> Result<Card> {
        if !crate::model::is_issue_id(id) {
            return Err(Error::Invalid(format!("“{id}” não é um id de card.")));
        }
        let flag = self.flag_field();
        let v = self.get(&format!("/rest/api/3/issue/{id}"), &[("fields", &Self::card_fields(flag.as_deref()).join(","))])?;
        card(&v, flag.as_deref()).ok_or_else(|| Error::Parse(format!("{id} sem campos")))
    }

    /// Everything the reading pane shows: the issue, its children and, when it has more
    /// comments than the issue carries, the rest of them.
    /// `all_comments: false` keeps only the comments the issue carries (no extra requests).
    /// `key` is the issue's key or its numeric id.
    pub fn detail(&self, key: &str, ids: &FieldIds, all_comments: bool) -> Result<Detail> {
        let key = if crate::model::is_issue_id(key) { key } else { issue(key)? };
        let flag = ids.flagged.as_deref();
        let mut fields = Self::card_fields(flag);
        fields.extend(["description", "comment", "subtasks", "issuelinks", "attachment", "components", "fixVersions", "duedate", "resolution"]);
        fields.extend(ids.sprint.as_deref());
        fields.extend(ids.points.as_deref());
        let v = self.get(&format!("/rest/api/3/issue/{key}"), &[("fields", &fields.join(","))])?;
        let card = card(&v, flag).ok_or_else(|| Error::Parse(format!("{key} sem campos")))?;
        let f = &v["fields"];
        // `parent = KEY` finds subtasks and epic children with every field. The issue's own
        // `subtasks` (partial: no people, no dates, read before the search) stand in only when
        // the search failed or stopped short: one it didn't find is gone.
        let mut children_partial = false;
        // When the search for children started, worked or not (after the GET: what the issue
        // embeds is older): orders it against other readings' searches.
        let children_read_ms = crate::time::now_ms();
        let mut children = if card.kind.subtask {
            Vec::new()
        } else {
            // By the id read above, as the comments below: the key can pass on meanwhile.
            let parent = if crate::model::is_issue_id(&card.id) { &card.id } else { &card.key };
            match self.search_all(&format!("parent = {parent} ORDER BY rank"), CHILDREN, &[]) {
                Ok((c, all)) => {
                    children_partial = !all;
                    c
                }
                // Jira asked for a pause: nothing more goes to it, the caller hears why.
                Err(e @ (Error::Ended | Error::RateLimited { .. })) => return Err(e),
                Err(e) => {
                    eprintln!("jbb: filhos de {}: {e}", card.key);
                    children_partial = true;
                    Vec::new()
                }
            }
        };
        let full_children = children.len();
        let embedded: Vec<Card> = f["subtasks"].as_array().into_iter().flatten().filter_map(|c| crate::jira::card(c, None)).collect();
        let embedded_ids = embedded.iter().filter(|c| !c.id.is_empty()).map(|c| (c.key.clone(), c.id.clone())).collect();
        for c in embedded.into_iter().filter(|_| children_partial) {
            if !children.iter().any(|x| x.same_issue(&c)) {
                children.push(c);
            }
        }
        // The issue carries its first comments. Used as they are only when they're all of them;
        // otherwise the comments come from their own endpoint, from the first, oldest first.
        let embedded = &f["comment"];
        let mut total = embedded["total"].as_u64().map_or(0, |t| t as usize);
        let raw = embedded["comments"].as_array().map(Vec::as_slice).unwrap_or_default();
        let mut comments = None;
        let mut partial = false;
        if all_comments && (embedded["startAt"].as_u64().unwrap_or(0) != 0 || raw.len() != total
            || raw.iter().map(comment_id).collect::<HashSet<_>>().len() != total)
        {
            // A failed page keeps what the issue carried; `comments_total` tells what's missing.
            // By the id read above: the key could pass on to another issue between requests.
            let by = if crate::model::is_issue_id(&card.id) { card.id.as_str() } else { key };
            match self.comments(by) {
                Ok((all, complete)) => {
                    if complete {
                        total = all.len(); // the endpoint's own count wins over the issue's
                    }
                    partial = !complete;
                    comments = Some(all);
                }
                Err(e @ (Error::Ended | Error::RateLimited { .. })) => return Err(e),
                Err(_) => partial = true,
            }
        }
        let comments = comments.unwrap_or_else(|| {
            let mut seen = HashSet::new();
            raw.iter().filter(|c| seen.insert(comment_id(c))).map(comment).collect()
        });
        let links = f["issuelinks"].as_array().into_iter().flatten().filter_map(link).collect();
        let attachments = f["attachment"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|a| Attachment { name: s(&a["filename"]), size: a["size"].as_u64().unwrap_or(0), url: s(&a["content"]) })
            .collect();
        Ok(Detail {
            description: adf::to_markdown(&f["description"]),
            comments_total: total.max(comments.len()),
            comments_partial: partial,
            comments,
            children,
            full_children,
            children_partial,
            children_read_ms,
            embedded_ids,
            links,
            attachments,
            components: names(&f["components"]),
            fix_versions: names(&f["fixVersions"]),
            sprint: ids.sprint.as_deref().and_then(|id| sprint_name(&f[id])),
            points: ids.points.as_deref().and_then(|id| f[id].as_f64()),
            due: f["duedate"].as_str().map(str::to_owned),
            resolution: f["resolution"]["name"].as_str().map(str::to_owned),
            fetched_ms: time::now_ms(),
            card,
        })
    }

    /// Every comment of `key`, oldest first, each once, and whether that's all of them: the
    /// pages reached the end with the same `total` throughout and delivered exactly that many.
    /// Each page after the first starts one comment early, on the last one already read, so a
    /// shift at the boundary shows. Comments added, deleted or hidden between pages shift the
    /// offsets, so the reading starts
    /// over (a few times); if it never holds still, what it has comes back as partial and
    /// `Detail::comments_total` tells the reader some may be missing.
    fn comments(&self, key: &str) -> Result<(Vec<Comment>, bool)> {
        let mut last = Vec::new();
        for _ in 0..3 {
            let mut out: Vec<Comment> = Vec::new();
            let mut seen = HashSet::new();
            let mut last_id = None;
            let mut start = 0usize;
            let mut total = None;
            let complete = loop {
                let from = start.saturating_sub(1);
                let page = self.get(&format!("/rest/api/3/issue/{key}/comment"), &[("startAt", &from.to_string()), ("maxResults", "100"), ("orderBy", "created")])?;
                let got = page["comments"].as_array().map(Vec::as_slice).unwrap_or_default();
                let end = page["total"].as_u64().map_or(0, |t| t as usize);
                if *total.get_or_insert(end) != end || page["startAt"].as_u64().is_some_and(|at| at as usize != from) {
                    break false; // the set moved under the offsets
                }
                let Some(n) = append_comments(got, &mut last_id, &mut seen, &mut out) else { break false };
                start += n;
                if n == 0 || start >= end {
                    break start == end && out.len() == end;
                }
                if out.len() >= 5000 {
                    return Ok((out, false));
                }
            };
            if complete {
                return Ok((out, true));
            }
            last = out;
        }
        Ok((last, false))
    }

    /// Up to `max` cards matching `jql` with what the inbox reads of each (see
    /// [`crate::inbox::Gathered`]), their histories included when the search carries them whole.
    /// With whether that was all of them, and what stopped it midway (the most urgent read so far
    /// come anyway).
    pub fn gather(&self, jql: &str, ids: &FieldIds, max: usize) -> Result<Pages<Gathered>> {
        let mut fields = Self::card_fields(ids.flagged.as_deref());
        fields.extend(["issuelinks", "subtasks", "duedate"]);
        fields.extend(ids.sprint.as_deref());
        let sprint = ids.sprint.clone();
        let flagged = ids.flagged.clone();
        let parse = move |v: &Value| gathered(v, sprint.as_deref(), flagged.as_deref());
        self.search_pages(json!({ "jql": jql, "fields": fields, "expand": "changelog" }), max, &[], parse, |g| &g.card)
    }

    /// Which of the issues `ids` the JQL `predicate` picks (a board's filter, say), by id, in
    /// batches of 100; the ids a batch searched to its end (any of them not picked isn't); and
    /// what stopped the batches midway, if the budget ran out or Jira asked for a pause after
    /// some (see [`Members`]).
    pub fn members(&self, predicate: &str, ids: &[String]) -> Result<Members> {
        let mut out = Members::default();
        let ids: Vec<String> = ids.iter().filter(|i| crate::model::is_issue_id(i)).cloned().collect();
        for chunk in ids.chunks(100) {
            let jql = format!("({predicate}) AND id in ({})", chunk.join(", "));
            let p = match self.search_pages(json!({ "jql": jql, "fields": ["updated"] }), chunk.len(), &[], |v: &Value| card(v, None), |c| c) {
                Ok(p) => p,
                Err(e @ (Error::Budget { .. } | Error::RateLimited { .. })) if !out.settled.is_empty() || !out.picked.is_empty() => {
                    out.stopped = Some(e);
                    return Ok(out);
                }
                Err(e) => return Err(e),
            };
            // Every one picked: nothing left to come.
            if p.all || p.items.len() == chunk.len() {
                out.settled.extend(chunk.iter().cloned());
            }
            out.picked.extend(p.items.into_iter().map(|c| c.id));
            if p.stopped.is_some() {
                out.stopped = p.stopped;
                return Ok(out);
            }
        }
        Ok(out)
    }

    /// A page of issue `id`'s history (oldest first, append-only) from entry `start`: its changes
    /// of status, how many entries it had, whether it was the last, and the total Jira tells.
    pub fn changelog_page(&self, id: &str, start: usize) -> Result<ChangelogPage> {
        if !crate::model::is_issue_id(id) {
            return Err(Error::Invalid(format!("“{id}” não é um id de card.")));
        }
        let v = self.get(&format!("/rest/api/3/issue/{id}/changelog"), &[("startAt", &start.to_string()), ("maxResults", "100")])?;
        let page = v["values"].as_array().cloned().unwrap_or_default();
        let end = start + page.len();
        let total = v["total"].as_u64().map(|t| t as usize);
        // An empty page that isn't the last: the caller tries again later from the same place.
        let last = v["isLast"].as_bool().unwrap_or_else(|| total.is_none_or(|t| end >= t));
        Ok(ChangelogPage { changes: page.iter().flat_map(status_items).collect(), entries: page.len(), last, total })
    }

    /// One page of history for up to 1,000 issue ids. Only status changes are kept, but all
    /// entries count towards the offset of [`Self::changelog_page`]. The token resumes the batch.
    pub fn bulk_changelog_page(&self, ids: &[String], next: Option<&str>) -> Result<BulkChangelogPage> {
        if ids.is_empty() || ids.len() > 1000 || ids.iter().any(|id| !crate::model::is_issue_id(id)) {
            return Err(Error::Invalid("O histórico em lote exige de 1 a 1.000 ids de cards.".into()));
        }
        let mut body = json!({ "issueIdsOrKeys": ids, "maxResults": 100 });
        if let Some(next) = next {
            body["nextPageToken"] = json!(next);
        }
        let v = self.send("POST", "/rest/api/3/changelog/bulkfetch", &body)?;
        let groups = v["issueChangeLogs"].as_array().ok_or_else(|| Error::Parse("histórico em lote sem issueChangeLogs".into()))?;
        let mut changes = HashMap::<_, Vec<_>>::new();
        let mut entries = HashMap::new();
        for group in groups {
            let id = group["issueId"].as_str().filter(|id| crate::model::is_issue_id(id)).ok_or_else(|| Error::Parse("histórico em lote sem issueId válido".into()))?;
            let histories = group["changeHistories"].as_array().ok_or_else(|| Error::Parse("histórico em lote sem changeHistories".into()))?;
            changes.entry(id.to_owned()).or_default().extend(histories.iter().flat_map(status_items));
            *entries.entry(id.to_owned()).or_default() += histories.len();
        }
        let next = match &v["nextPageToken"] {
            Value::Null => None,
            Value::String(token) if token.is_empty() => None,
            Value::String(token) => Some(token.clone()),
            _ => return Err(Error::Parse("histórico em lote com nextPageToken inválido".into())),
        };
        Ok(BulkChangelogPage { changes, entries, next })
    }

    /// A page of issue `id`'s comments, newest first, from `start_at`, and the total Jira tells.
    pub fn newest_comments(&self, id: &str, start_at: usize, max: usize) -> Result<(Vec<Comment>, usize)> {
        if !crate::model::is_issue_id(id) {
            return Err(Error::Invalid(format!("“{id}” não é um id de card.")));
        }
        let v = self.get(&format!("/rest/api/3/issue/{id}/comment"), &[("startAt", &start_at.to_string()), ("maxResults", &max.to_string()), ("orderBy", "-created")])?;
        let page: Vec<Comment> = v["comments"].as_array().into_iter().flatten().map(comment).collect();
        let total = v["total"].as_u64().map_or(start_at + page.len(), |t| t as usize);
        Ok((page, total))
    }

    /// The id of the site's "Blocks" link type, if it has one.
    pub fn blocks_type(&self) -> Result<Option<String>> {
        let v = self.get("/rest/api/3/issueLinkType", &[])?;
        Ok(v["issueLinkTypes"].as_array().into_iter().flatten().find(|t| s(&t["name"]).eq_ignore_ascii_case("blocks")).map(|t| s(&t["id"])))
    }

    /// Each workflow status's category, by status id.
    pub fn status_categories(&self) -> Result<std::collections::HashMap<String, Category>> {
        let v = self.get("/rest/api/3/status", &[])?;
        Ok(v.as_array().into_iter().flatten().map(|x| (s(&x["id"]), Category::from_key(x["statusCategory"]["key"].as_str().unwrap_or_default()))).filter(|(id, _)| !id.is_empty()).collect())
    }

    pub fn transitions(&self, key: &str) -> Result<Vec<Transition>> {
        let v = self.get(&format!("/rest/api/3/issue/{}/transitions", issue_or_id(key)?), &[])?;
        Ok(v["transitions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["isAvailable"].as_bool().unwrap_or(true))
            .map(|t| Transition { id: s(&t["id"]), name: s(&t["name"]), to: status(&t["to"]) })
            .collect())
    }

    /// The card's status now, straight from Jira, and its id. `key` may be the id itself.
    pub fn status_of(&self, key: &str) -> Result<(Status, String)> {
        let v = self.get(&format!("/rest/api/3/issue/{}", issue_or_id(key)?), &[("fields", "status")])?;
        Ok((status(&v["fields"]["status"]), s(&v["id"])))
    }

    /// A client of the Jira at `base`: a fake one, see [`crate::test_support::FakeJira`].
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests(base: String) -> Self {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(5))).proxy(None).build().into();
        Client { agent, base, auth: "Basic x".into(), live: None, meter: None, held: Default::default(), flag: Default::default() }
    }

    /// [`Client::status_of`], and the key of the project the issue is in now.
    pub fn place_of(&self, key: &str) -> Result<(Status, String, String)> {
        let v = self.get(&format!("/rest/api/3/issue/{}", issue_or_id(key)?), &[("fields", "status,project")])?;
        Ok((status(&v["fields"]["status"]), s(&v["id"]), s(&v["fields"]["project"]["key"])))
    }

    /// Every status the issue types of project `project` use, each once, in Jira's order.
    pub fn project_statuses(&self, project: &str) -> Result<Vec<Status>> {
        let v = self.get(&format!("/rest/api/3/project/{}/statuses", project_key(project)?), &[])?;
        let mut out: Vec<Status> = Vec::new();
        for st in v.as_array().into_iter().flatten().flat_map(|t| t["statuses"].as_array().into_iter().flatten()) {
            let st = status(st);
            if !st.id.is_empty() && !out.iter().any(|x| x.id == st.id) {
                out.push(st);
            }
        }
        Ok(out)
    }

    /// [`Client::status_of`], and whether someone has the card now.
    pub fn status_and_assigned(&self, key: &str) -> Result<(Status, String, bool)> {
        let v = self.get(&format!("/rest/api/3/issue/{}", issue_or_id(key)?), &[("fields", "status,assignee")])?;
        Ok((status(&v["fields"]["status"]), s(&v["id"]), v["fields"]["assignee"].is_object()))
    }

    /// The boards of a project, each with its columns (`/rest/agile/1.0`), every page of them.
    /// `complete` is false when some board's configuration couldn't be read (no access, a rate
    /// limit) or the pages didn't add up: the answer is not worth keeping.
    /// `go_on` is asked before each request: false stops the reading (the session ended, say).
    pub fn project_boards(&self, project: &str, go_on: &dyn Fn() -> bool) -> Result<(Vec<Board>, bool)> {
        let (ids, mut complete) = self.project_board_ids(project, go_on)?;
        let mut out = Vec::new();
        for id in ids {
            if !go_on() {
                return Err(Error::Invalid("leitura dos boards interrompida".into()));
            }
            match self.board(id) {
                Ok(board) => out.push(board),
                Err(e @ Error::RateLimited { .. }) => return Err(e),
                Err(_) => complete = false,
            }
        }
        Ok((out, complete))
    }

    /// The ids of `project`'s boards, and whether that's all of them.
    pub fn project_board_ids(&self, project: &str, go_on: &dyn Fn() -> bool) -> Result<(Vec<u64>, bool)> {
        let (boards, complete) = self.board_summaries(Some(project), go_on)?;
        Ok((boards.into_iter().map(|b| b.id).collect(), complete))
    }

    /// All visible boards, without requesting a separate configuration for each one.
    pub fn board_catalog(&self, go_on: &dyn Fn() -> bool) -> Result<Vec<BoardSummary>> {
        let (mut boards, complete) = self.board_summaries(None, go_on)?;
        if !complete {
            return Err(Error::Parse("A lista de boards veio incompleta.".into()));
        }
        let mut seen = HashSet::new();
        boards.retain(|b| seen.insert(b.id));
        boards.sort_by_cached_key(|b| (b.name.to_lowercase(), b.id));
        Ok(boards)
    }

    fn board_summaries(&self, project: Option<&str>, go_on: &dyn Fn() -> bool) -> Result<(Vec<BoardSummary>, bool)> {
        let mut out = Vec::new();
        let mut start = 0u64;
        loop {
            if !go_on() {
                return Err(Error::Invalid("leitura dos boards interrompida".into()));
            }
            let p = self.boards_page(project, start)?;
            out.extend(p.boards);
            match p.next {
                Some(next) => start = next,
                None => return Ok((out, p.trusted)),
            }
        }
    }

    /// A page of the ids of `project`'s boards from `start`: where the next starts (none: they
    /// ended), and whether the end can be trusted (Jira told it, or nothing more was promised).
    pub fn board_ids_page(&self, project: &str, start: u64) -> Result<BoardIdsPage> {
        let p = self.boards_page(Some(project), start)?;
        Ok(BoardIdsPage { ids: p.boards.into_iter().map(|b| b.id).collect(), next: p.next, trusted: p.trusted })
    }

    fn boards_page(&self, project: Option<&str>, start: u64) -> Result<BoardPage> {
        let at = start.to_string();
        let mut query = vec![("startAt", at.as_str()), ("maxResults", "50")];
        if let Some(project) = project {
            query.push(("projectKeyOrId", project));
        }
        let v = self.get("/rest/agile/1.0/board", &query)?;
        let page = v["values"].as_array().map_or(&[][..], Vec::as_slice);
        let boards = page.iter().filter_map(|b| Some(BoardSummary { id: b["id"].as_u64()?, name: s(&b["name"]), kind: s(&b["type"]) })).collect();
        let next = start + page.len() as u64;
        let (next, trusted) = match (v["isLast"].as_bool(), v["total"].as_u64()) {
            (Some(true), _) => (None, true),
            (None, Some(total)) if next >= total => (None, true),
            // No word on the end: an empty page ends it, but the answer isn't trusted.
            (None, None) if page.is_empty() => (None, false),
            // More promised but nothing came: stop, and don't trust what came so far.
            _ if page.is_empty() => (None, false),
            _ => (Some(next), true),
        };
        Ok(BoardPage { boards, next, trusted })
    }

    /// Board `id` as its configuration has it now: name, columns, filter and sub-filter.
    pub fn board(&self, id: u64) -> Result<Board> {
        let cfg = self.get(&format!("/rest/agile/1.0/board/{id}/configuration"), &[])?;
        // A limit counts cards only when the board limits by count (not by story points).
        let counted = cfg["columnConfig"]["constraintType"].as_str() == Some("issueCount");
        let columns = cfg["columnConfig"]["columns"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| Column {
                name: s(&c["name"]),
                statuses: c["statuses"].as_array().into_iter().flatten().map(|x| s(&x["id"])).filter(|x| !x.is_empty()).collect(),
                max: c["max"].as_u64().filter(|_| counted).and_then(|m| u32::try_from(m).ok()),
            })
            .collect();
        Ok(Board { id, name: s(&cfg["name"]), columns, filter_id: s(&cfg["filter"]["id"]).parse().ok().or(cfg["filter"]["id"].as_u64()), sub_query: s(&cfg["subQuery"]["query"]) })
    }

    /// Takes transition `id`, with `fields` set on its screen (none: no `fields` sent).
    pub fn transition(&self, key: &str, id: &str, fields: &Map<String, Value>) -> Result<()> {
        let mut body = json!({ "transition": { "id": id } });
        if !fields.is_empty() {
            body["fields"] = Value::Object(fields.clone());
        }
        let sent = self.send("POST", &format!("/rest/api/3/issue/{}/transitions", issue_or_id(key)?), &body).map(drop);
        let Err(Error::Http(400, message)) = sent else { return sent };
        // A workflow validator may name what it wants only in its message, by the field's label;
        // or not at all: then the transition's screen is what Jira's own form would show.
        let screen = self.transition_fields(key, id).ok();
        if let Some(fields) = self.named_in(key, screen.as_deref(), &message) {
            return Err(Error::Fields { fields, message, guessed: false });
        }
        let shown: Vec<String> = screen.into_iter().flatten().filter(|f| f.input != capture::Input::Unsupported).map(|f| f.id).collect();
        Err(if shown.is_empty() { Error::Http(400, message) } else { Error::Fields { fields: shown, message, guessed: true } })
    }

    /// The ids of the fields `message` asks for by their whole label in quotes (`quoted_fields`):
    /// each on the transition's `screen` (when read), else on card `key`. A label two fields share
    /// names none.
    fn named_in(&self, key: &str, screen: Option<&[capture::Field]>, message: &str) -> Option<Vec<String>> {
        let mut wanted = quoted_fields(message);
        wanted.sort_unstable();
        wanted.dedup();
        let mut ids = Vec::new();
        // A label found here is done with, named or (shared) not; one absent is looked for next.
        let mut resolve = |all: &[capture::Field], wanted: &mut Vec<&str>| {
            wanted.retain(|label| {
                let same: Vec<&capture::Field> = all.iter().filter(|f| f.name == *label).collect();
                if let [f] = same[..] {
                    ids.push(f.id.clone());
                }
                same.is_empty()
            });
        };
        if !wanted.is_empty()
            && let Some(screen) = screen
        {
            resolve(screen, &mut wanted);
        }
        if !wanted.is_empty()
            && let Ok(card) = self.edit_fields(key)
        {
            resolve(&card, &mut wanted);
        }
        (!ids.is_empty()).then_some(ids)
    }

    /// The fields on the screen of transition `id` of card `key` (none when it has no screen);
    /// refused when the card can't take that transition now.
    pub fn transition_fields(&self, key: &str, id: &str) -> Result<Vec<capture::Field>> {
        let v = self.get(&format!("/rest/api/3/issue/{}/transitions", issue_or_id(key)?), &[("transitionId", id), ("expand", "transitions.fields")])?;
        let t = v["transitions"].as_array().into_iter().flatten().find(|t| s(&t["id"]) == id);
        let t = t.ok_or_else(|| Error::Invalid(format!("A transição {id} não está disponível para {key} agora.")))?;
        // A screen whose fields didn't come: what it takes is unknown.
        if t["hasScreen"].as_bool() == Some(true) && !t["fields"].is_object() {
            return Err(Error::Parse(format!("a tela da transição {id} veio sem campos")));
        }
        Ok(meta_fields(&t["fields"]))
    }

    /// The fields editing card `key` may set.
    pub fn edit_fields(&self, key: &str) -> Result<Vec<capture::Field>> {
        let v = self.get(&format!("/rest/api/3/issue/{}/editmeta", issue_or_id(key)?), &[])?;
        Ok(meta_fields(&v["fields"]))
    }

    /// Sets `fields` of card `key` (values as Jira takes them, by field id).
    pub fn set_fields(&self, key: &str, fields: &Map<String, Value>) -> Result<()> {
        self.send("PUT", &format!("/rest/api/3/issue/{}", issue_or_id(key)?), &json!({ "fields": fields })).map(drop)
    }

    /// The issue id of card `key` and the fields the person may change in it, with what they hold
    /// (see [`edit::editables`]), and whether the sprints to choose from couldn't be read.
    pub fn editables(&self, key: &str, ids: &FieldIds) -> Result<(String, Vec<edit::Editable>, bool)> {
        let v = self.get(&format!("/rest/api/3/issue/{}", issue_or_id(key)?), &[("expand", "editmeta"), ("fields", edit::READ)])?;
        let id = v["id"].as_str().ok_or_else(|| Error::Parse("card sem id".into()))?.to_owned();
        let sprint = ids.sprint.as_deref().is_some_and(|f| v["editmeta"]["fields"].get(f).is_some());
        let project = s(&v["fields"]["project"]["key"]);
        // Out of reach (the boards' API down, say): the rest of the form still comes, the sprint
        // only Jira edits until read again.
        let sprints = (sprint && !project.is_empty()).then(|| self.open_sprints(&project));
        let missed = sprints.as_ref().is_some_and(Result::is_err);
        let sprints = sprints.and_then(Result::ok);
        Ok((id, edit::editables(&v, ids, sprints.as_deref()), missed))
    }

    /// The active and future sprints `(id, name)` of `project`'s boards, to put a card in one.
    /// Kanban boards are skipped, and a team-managed one Jira says doesn't support sprints. Any
    /// other failure, or boards or sprints not all listed, is an error: the list would look whole.
    fn open_sprints(&self, project: &str) -> Result<Vec<(String, String)>> {
        let (boards, complete) = self.board_summaries(Some(project), &|| true)?;
        if !complete {
            return Err(Error::Parse("A lista de boards veio incompleta.".into()));
        }
        let mut out: Vec<(String, String)> = Vec::new();
        for b in boards.iter().filter(|b| b.kind != "kanban") {
            let (board, simple) = (b.id, b.kind == "simple");
            let mut start = 0u64;
            loop {
                let at = start.to_string();
                let query = [("state", "active,future"), ("startAt", at.as_str()), ("maxResults", "50")];
                let v = match self.get(&format!("/rest/agile/1.0/board/{board}/sprint"), &query) {
                    Ok(v) => v,
                    Err(Error::Http(400, message)) if simple && start == 0 && message.to_lowercase().contains("not support sprints") => break,
                    Err(e) => return Err(e),
                };
                let page = v["values"].as_array().map_or(&[][..], Vec::as_slice);
                if page.is_empty() && v["isLast"].as_bool() == Some(false) {
                    return Err(Error::Parse("A lista de sprints veio incompleta.".into()));
                }
                for x in page {
                    let Some(id) = x["id"].as_u64().map(|n| n.to_string()).filter(|id| !out.iter().any(|(o, _)| o == id)) else { continue };
                    out.push((id, s(&x["name"])));
                }
                start += page.len() as u64;
                if page.is_empty() || v["isLast"].as_bool() != Some(false) {
                    break;
                }
            }
        }
        Ok(out)
    }

    /// Sets `field` of card `key` (its key or issue id) to `to`, only if it still holds `then`
    /// (see [`edit::unchanged`]): someone's change since is never written over. Long text holding
    /// what Markdown can't carry back is never replaced.
    pub fn set_field(&self, key: &str, field: &capture::Field, then: &Value, to: &Value) -> Result<()> {
        let issue = issue_or_id(key)?;
        let now = self.get(&format!("/rest/api/3/issue/{issue}"), &[("fields", &field.id)])?;
        // Not in the answer: whether it changed can't be told (an explicit null is empty).
        let now = now["fields"].get(&field.id).ok_or_else(|| Error::Invalid(format!("Não deu para conferir {} no Jira antes de salvar; tente de novo.", field.name)))?;
        if !edit::unchanged(now, then) {
            return Err(Error::Invalid(format!("{} mudou no Jira enquanto você editava; confira o valor novo e edite de novo.", field.name)));
        }
        if field.input == capture::Input::LongText
            && let Some(kind) = adf::lossy(now)
        {
            return Err(Error::Invalid(format!("{} tem conteúdo que o Markdown não preserva ({kind}); edite no Jira.", field.name)));
        }
        match field.id.as_str() {
            // Its own endpoint: assigning takes the assign permission, not the edit one.
            "assignee" => self.assign(issue, to["accountId"].as_str()),
            // Taking the parent away is an operation, not a value (Jira's edit API).
            "parent" if to.is_null() => self.send("PUT", &format!("/rest/api/3/issue/{issue}"), &json!({ "update": { "parent": [{ "set": { "none": true } }] } })).map(drop),
            _ => {
                let mut fields = Map::new();
                fields.insert(field.id.clone(), to.clone());
                self.set_fields(issue, &fields)
            }
        }
    }

    /// People matching `query`: those who can be assigned card `key` when `assignable`, else
    /// anyone with an account (apps and bots left out).
    pub fn people(&self, key: &str, query: &str, assignable: bool) -> Result<Vec<User>> {
        if assignable {
            return self.assignable(key, query);
        }
        let v = self.get("/rest/api/3/user/search", &[("query", query), ("maxResults", "20")])?;
        Ok(v.as_array().into_iter().flatten().filter(|u| u["accountType"].as_str().is_none_or(|t| t == "atlassian")).filter_map(user).collect())
    }

    /// `key`: the issue's key or id.
    pub fn add_comment(&self, key: &str, markdown: &str) -> Result<Comment> {
        let v = self.send("POST", &format!("/rest/api/3/issue/{}/comment", issue_or_id(key)?), &json!({ "body": adf::from_markdown(markdown) }))?;
        Ok(comment(&v))
    }

    /// Deletes issue `id` (its id, not a key another issue could take) for good, never its
    /// subtasks: Jira refuses one that has any (they go first, each on its own).
    pub fn delete_issue(&self, id: &str) -> Result<()> {
        if !crate::model::is_issue_id(id) {
            return Err(Error::Invalid(format!("“{id}” não é o id de um card.")));
        }
        self.live()?;
        let req = self.agent.delete(format!("{}/rest/api/3/issue/{id}", self.base)).query("deleteSubtasks", "false").header("Authorization", &self.auth).header("Accept", "application/json");
        self.answer(req.call()).map(drop)
    }

    /// `None` unassigns.
    /// Flags card `key` (its key or id) as an impediment, or takes the flag off: Jira's own option
    /// of the impediment field `field` (see [`FieldIds::flagged`]), added or removed, the field's
    /// other options as they are. The field is often off the edit screen, where Jira refuses the
    /// edit for it: then by the board's own flag, as Jira's boards do.
    pub fn set_flag(&self, key: &str, field: &str, on: bool) -> Result<()> {
        let issue = issue_or_id(key)?;
        let op = if on { "add" } else { "remove" };
        let edit = json!({ "update": { field: [{ op: { "value": "Impediment" } }] } });
        match self.send("PUT", &format!("/rest/api/3/issue/{issue}"), &edit) {
            Err(Error::Fields { fields, .. }) if fields.iter().any(|f| f == field) => {
                let key = if crate::model::is_issue_id(issue) {
                    let v = self.get(&format!("/rest/api/3/issue/{issue}"), &[("fields", "summary")])?;
                    v["key"].as_str().ok_or_else(|| Error::Parse(format!("{issue} sem chave")))?.to_owned()
                } else {
                    issue.to_owned()
                };
                self.send("POST", "/rest/greenhopper/1.0/xboard/issue/flag/flag.json", &json!({ "issueKeys": [key], "flag": on })).map(drop)
            }
            r => r.map(drop),
        }
    }

    pub fn assign(&self, key: &str, account_id: Option<&str>) -> Result<()> {
        self.send("PUT", &format!("/rest/api/3/issue/{}/assignee", issue_or_id(key)?), &json!({ "accountId": account_id })).map(drop)
    }

    /// Changes the summary and/or replaces the description. Refuses to replace a description
    /// holding what Markdown can't carry back (mentions, media, tables, panels…), which the
    /// replacement would silently delete.
    pub fn edit(&self, key: &str, summary: Option<&str>, description: Option<&str>) -> Result<()> {
        let key = issue(key)?;
        let mut fields = serde_json::Map::new();
        if let Some(sm) = summary {
            fields.insert("summary".into(), json!(sm));
        }
        if let Some(d) = description {
            let now = self.get(&format!("/rest/api/3/issue/{key}"), &[("fields", "description")])?;
            let current = &now["fields"]["description"];
            // Refused when the description holds something Markdown can't carry, or when its own
            // Markdown wouldn't read back the same: replacing it would lose that silently.
            let kind = adf::lossy(current);
            if let Some(kind) = kind {
                return Err(Error::Invalid(format!(
                    "A descrição de {key} tem conteúdo que o Markdown não preserva ({kind}); substituí-la apagaria isso. Edite no Jira ou comente."
                )));
            }
            fields.insert("description".into(), adf::from_markdown(d));
        }
        self.send("PUT", &format!("/rest/api/3/issue/{key}"), &json!({ "fields": fields })).map(drop)
    }

    pub fn create(&self, project: &str, kind: &str, summary: &str, description: &str, parent: Option<&str>) -> Result<String> {
        let mut fields = json!({ "project": { "key": project_key(project)? }, "issuetype": { "name": kind }, "summary": summary });
        if !description.trim().is_empty() {
            fields["description"] = adf::from_markdown(description);
        }
        if let Some(p) = parent {
            fields["parent"] = json!({ "key": issue(p)? });
        }
        let v = self.send("POST", "/rest/api/3/issue", &json!({ "fields": fields }))?;
        v["key"].as_str().map(str::to_owned).ok_or_else(|| Error::Parse("criação sem key".into()))
    }

    /// The issue types a project allows creating, by name.
    pub fn issue_types(&self, project: &str) -> Result<Vec<String>> {
        let v = self.get(&format!("/rest/api/3/issue/createmeta/{}/issuetypes", project_key(project)?), &[])?;
        let list = v["issueTypes"].as_array().or(v["values"].as_array());
        Ok(list.into_iter().flatten().filter_map(|t| t["name"].as_str().map(str::to_owned)).collect())
    }

    /// Project `project`'s id and the issue types it allows creating (see [`capture`]).
    pub fn create_kinds(&self, project: &str) -> Result<(String, Vec<capture::Kind>)> {
        let key = project_key(project)?;
        let p = self.get(&format!("/rest/api/3/project/{key}"), &[])?;
        let id = p["id"].as_str().ok_or_else(|| Error::Parse("projeto sem id".into()))?.to_owned();
        let v = self.get(&format!("/rest/api/3/issue/createmeta/{key}/issuetypes"), &[("maxResults", "200")])?;
        let list = v["issueTypes"].as_array().or(v["values"].as_array());
        Ok((id, list.into_iter().flatten().filter_map(capture::kind).collect()))
    }

    /// The fields creating a card of type `type_id` in `project` takes, every page of them.
    pub fn create_fields(&self, project: &str, type_id: &str) -> Result<Vec<capture::Field>> {
        let key = project_key(project)?;
        if type_id.is_empty() || !type_id.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Error::Invalid(format!("“{type_id}” não é um tipo de card.")));
        }
        let mut fields = Vec::new();
        let mut start = 0;
        loop {
            let at = start.to_string();
            let v = self.get(&format!("/rest/api/3/issue/createmeta/{key}/issuetypes/{type_id}"), &[("startAt", &at), ("maxResults", "200")])?;
            let page = v["fields"].as_array().or(v["values"].as_array()).cloned().unwrap_or_default();
            start += page.len();
            fields.extend(page.iter().filter_map(capture::field));
            if page.is_empty() || v["total"].as_u64().is_none_or(|total| start as u64 >= total) {
                return Ok(fields);
            }
        }
    }

    /// Creates a card from [`capture::body`]'s body; its key.
    /// A 503 Jira answered to it (asking to wait, or not) comes as [`Error::Http`]: the card may
    /// have been created before Jira failed, unlike a pause held here, when nothing was sent.
    pub fn create_from(&self, body: &Value) -> Result<String> {
        self.live()?;
        let v = self.send_now("POST", "/rest/api/3/issue", body).map_err(|e| match e {
            Error::RateLimited { status: 503, .. } => Error::Http(503, "O Jira está indisponível.".into()),
            e => e,
        })?;
        v["key"].as_str().map(str::to_owned).ok_or_else(|| Error::Parse("criação sem key".into()))
    }

    /// The draft card `key` was captured from ([`capture::PROPERTY`]), if any.
    pub fn captured_from(&self, key: &str) -> Result<Option<String>> {
        match self.get(&format!("/rest/api/3/issue/{}/properties/{}", issue(key)?, capture::PROPERTY), &[]) {
            Ok(v) => Ok(v["value"].as_str().map(str::to_owned)),
            Err(Error::Http(404, _)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn favourite_filters(&self) -> Result<Vec<Filter>> {
        let v = self.get("/rest/api/3/filter/favourite", &[])?;
        Ok(v.as_array().into_iter().flatten().map(|f| Filter { id: s(&f["id"]), name: s(&f["name"]), jql: s(&f["jql"]) }).filter(|f| !f.jql.is_empty()).collect())
    }

    /// People who can be assigned `key`, matching `query`.
    pub fn assignable(&self, key: &str, query: &str) -> Result<Vec<User>> {
        let v = self.get("/rest/api/3/user/assignable/search", &[("issueKey", issue(key)?), ("query", query), ("maxResults", "20")])?;
        Ok(v.as_array().into_iter().flatten().filter_map(user).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::thread::JoinHandle;
    use std::time::Instant;

    fn issue_json(id: &str, key: &str, updated: &str) -> Value {
        json!({ "id": id, "key": key, "fields": {
            "summary": "s", "status": { "id": "1", "name": "x", "statusCategory": { "key": "new" } },
            "issuetype": { "id": "t", "name": "Task" }, "project": { "id": "1", "key": "A", "name": "A" },
            "created": "2024-01-15T10:30:00.000-0300", "updated": updated,
        } })
    }

    const UPDATED: &str = "2024-01-15T10:30:00.000-0300";

    #[test]
    fn comment_pages_overlap_by_the_last_raw_id_and_keep_the_first_copy() {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut last = None;
        let a = json!({"id": "1"});
        let b = json!({"id": "2", "author": {"accountId": "first"}});
        let duplicate = json!({"id": "2", "author": {"accountId": "duplicate"}});
        let c = json!({"id": "3"});
        assert_eq!(append_comments(&[a, b, c, duplicate.clone()], &mut last, &mut seen, &mut out), Some(4));
        assert_eq!(append_comments(&[json!({"id": "3"})], &mut last, &mut seen, &mut out), None);
        assert_eq!(append_comments(&[duplicate, json!({"id": "4"})], &mut last, &mut seen, &mut out), Some(1));
        assert_eq!(out.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["1", "2", "3", "4"]);
        assert_eq!(out[1].author.as_ref().unwrap().account_id, "first");
    }

    #[test]
    fn a_bulk_page_merges_repeated_issue_groups_and_keeps_only_status_changes() {
        let body = json!({
            "issueChangeLogs": [
                {"issueId": "1", "changeHistories": [{"created": 1492070429, "items": [
                    {"fieldId": "summary", "from": "old", "to": "new"},
                    {"fieldId": "status", "from": "10", "to": "20"}
                ]}]},
                {"issueId": "2", "changeHistories": []},
                {"issueId": "1", "changeHistories": [
                    {"created": 1492071000000i64, "items": [{"fieldId": "summary", "from": "old", "to": "new"}]},
                    {"created": 1492071429000i64, "items": [{"fieldId": "status", "from": "20", "to": "30"}]}
                ]}
            ],
            "nextPageToken": "next"
        });
        let (client, server) = Server::start([json_response(body)]);
        let page = client.bulk_changelog_page(&["1".into(), "2".into()], None).unwrap();
        let changes = &page.changes["1"];
        assert_eq!(changes, &[
            StatusChange { at_ms: 1492070429000, from: "10".into(), to: "20".into() },
            StatusChange { at_ms: 1492071429000, from: "20".into(), to: "30".into() },
        ]);
        assert!(page.changes["2"].is_empty());
        assert_eq!(page.entries, HashMap::from([("1".into(), 3), ("2".into(), 0)]));
        assert_eq!(page.next.as_deref(), Some("next"));
        assert_eq!(server.finish(), [request("POST", "/rest/api/3/changelog/bulkfetch", json!({ "issueIdsOrKeys": ["1", "2"], "maxResults": 100 }))]);
    }

    #[test]
    fn only_the_impediment_option_flags_a_card() {
        for (options, expected) in [(json!([{ "value": "Impediment" }]), true), (json!([{ "value": "Aguardando cliente" }]), false), (Value::Null, false)] {
            let mut issue = issue_json("1", "A-1", UPDATED);
            issue["fields"]["customfield_9"] = options;
            assert_eq!(gathered(&issue, None, Some("customfield_9")).unwrap().flagged, expected);
            assert_eq!(card(&issue, Some("customfield_9")).unwrap().flagged, Some(expected));
            assert_eq!(card(&issue, None).unwrap().flagged, None, "the field not asked for: unknown");
        }
    }

    #[test]
    fn once_the_flag_field_is_known_every_reading_of_cards_asks_for_it_and_reads_it() {
        let mut flagged = issue_json("1", "A-1", UPDATED);
        flagged["fields"]["customfield_9"] = json!([{ "value": "Impediment" }]);
        let page = json_response(json!({ "issues": [flagged.clone()], "isLast": true }));
        let (client, server) = Server::start([page.clone(), json_response(flagged.clone()), page]);
        // Set on a clone: the session's client and its workers' clones share it.
        client.clone().set_flag_field(Some("customfield_9".into()));
        let (cards, _) = client.search_all("project = A", 5, &[]).unwrap();
        assert!(cards[0].is_flagged());
        assert!(client.card("A-1").unwrap().is_flagged());
        let ids = FieldIds { flagged: Some("customfield_9".into()), ..FieldIds::default() };
        assert!(client.gather("project = A", &ids, 5).unwrap().items[0].card.is_flagged());
        let fields: Vec<&str> = CARD_FIELDS.iter().copied().chain(["customfield_9"]).collect();
        assert_eq!(server.finish(), [
            request("POST", "/rest/api/3/search/jql", json!({ "jql": "project = A", "fields": fields, "maxResults": 5 })),
            request("GET", &format!("/rest/api/3/issue/A-1?fields={}", fields.join("%2C")), Value::Null),
            request("POST", "/rest/api/3/search/jql", json!({ "jql": "project = A", "fields": fields.iter().copied().chain(["issuelinks", "subtasks", "duedate"]).collect::<Vec<_>>(), "expand": "changelog", "maxResults": 5 })),
        ]);
    }

    #[derive(Debug, PartialEq)]
    struct Request {
        method: String,
        path: String,
        body: Value,
    }

    fn request(method: &str, path: &str, body: Value) -> Request {
        Request { method: method.into(), path: path.into(), body }
    }

    struct Server {
        addr: SocketAddr,
        worker: Option<JoinHandle<(TcpListener, Vec<Request>)>>,
    }

    impl Server {
        fn start(answers: impl IntoIterator<Item = String>) -> (Client, Self) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let answers: Vec<_> = answers.into_iter().collect();
            let worker = std::thread::spawn(move || {
                let mut answers = answers.into_iter();
                let mut requests = Vec::new();
                loop {
                    let (mut conn, _) = listener.accept().unwrap();
                    conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                    conn.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
                    let mut reader = BufReader::new(&mut conn);
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 {
                        break; // The test has finished all its calls.
                    }
                    let mut start = line.split_whitespace();
                    let (method, path) = (start.next().unwrap().to_owned(), start.next().unwrap().to_owned());
                    let mut len = 0;
                    loop {
                        line.clear();
                        assert_ne!(reader.read_line(&mut line).unwrap(), 0, "request headers ended early");
                        if line == "\r\n" {
                            break;
                        }
                        if let Some(raw) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            len = raw.trim().parse().unwrap();
                        }
                    }
                    let mut body = vec![0; len];
                    reader.read_exact(&mut body).unwrap();
                    let body = if body.is_empty() { Value::Null } else { serde_json::from_slice(&body).unwrap() };
                    requests.push(Request { method, path, body });
                    let answer = answers.next().unwrap_or_else(|| response("500 Unexpected request", "", ""));
                    conn.write_all(answer.as_bytes()).unwrap();
                }
                (listener, requests)
            });
            (client_of(format!("http://{addr}")), Self { addr, worker: Some(worker) })
        }

        fn finish(mut self) -> Vec<Request> {
            drop(TcpStream::connect_timeout(&self.addr, Duration::from_secs(5)).unwrap());
            let (listener, requests) = self.worker.take().unwrap().join().unwrap();
            listener.set_nonblocking(true).unwrap();
            assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
            requests
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            if let Some(worker) = self.worker.take() {
                drop(TcpStream::connect_timeout(&self.addr, Duration::from_secs(5)));
                let _ = worker.join();
            }
        }
    }

    fn response(status: &str, headers: &str, body: &str) -> String {
        format!("HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
    }

    fn json_response(body: Value) -> String {
        response("200 OK", "Content-Type: application/json\r\n", &body.to_string())
    }

    #[test]
    fn development_summary_reads_jiras_counts_without_a_repository() {
        let (client, server) = Server::start([
            json_response(json!({ "errors": [], "configErrors": [], "summary": {
                "branch": { "overall": { "count": 1 }, "byInstanceType": {
                    "connected-source": { "count": 1 }, "empty-source": { "count": 0 }
                } },
                "repository": { "overall": { "count": 8, "lastUpdated": "2026-11-27T19:21:50.000-0300" } },
                "pullrequest": { "overall": { "count": 1, "state": "OPEN" } },
                "build": { "overall": { "count": 3, "successfulBuildCount": 3, "failedBuildCount": 0 } }
            } })),
            json_response(json!({ "summary": {} })),
            json_response(json!({ "errors": ["permission denied"], "summary": { "branch": { "overall": { "count": 1 } } } })),
            json_response(json!({ "errors": ["permission denied"] })),
        ]);
        assert_eq!(client.development_summary("101").unwrap(), DevelopmentSummary {
            branches: 1,
            commits: 8,
            last_commit: time::parse("2026-11-27T22:21:50Z"),
            pull_requests: 1,
            pull_request_state: Some("OPEN".into()),
            builds: 3,
            successful_builds: 3,
            failed_builds: 0,
            partial: false,
            providers: [(DevelopmentKind::Branch, vec!["connected-source".into()])].into(),
        });
        assert_eq!(client.development_summary("102").unwrap(), DevelopmentSummary::default());
        assert_eq!(client.development_summary("103").unwrap(), DevelopmentSummary { branches: 1, partial: true, ..Default::default() });
        assert!(matches!(client.development_summary("104"), Err(Error::Parse(_))));
        assert_eq!(server.finish(), ["101", "102", "103", "104"].map(|id| {
            request("GET", &format!("/rest/dev-status/latest/issue/summary?issueId={id}"), Value::Null)
        }));
    }

    #[test]
    fn development_items_reads_all_four_categories_and_keeps_partial_results() {
        let (client, server) = Server::start([
            json_response(json!({ "detail": [{ "branches": [{
                "name": "fix/PAG-1", "url": "https://example.com/repo/tree/fix/PAG-1",
                "repository": { "name": "repo" }, "lastCommit": { "displayId": "5e61", "author": { "name": "Ana" } }
            }] }] })),
            json_response(json!({ "detail": [{ "repositories": [{ "name": "repo", "commits": [{
                "message": "Corrige saldo\nDetalhes", "displayId": "5e61", "fileCount": 2,
                "authorTimestamp": "2026-11-27T19:21:50.000-0300", "url": "https://example.com/repo/commit/5e61"
            }] }] }] })),
            json_response(json!({ "detail": [{ "pullRequests": [{
                "id": 42, "name": "Corrige saldo", "status": "OPEN", "url": "https://example.com/repo/pull/42",
                "source": { "branch": "fix/PAG-1" }, "destination": { "branch": "main" },
                "reviewers": [{ "approved": true }, { "approved": false }]
            }] }] })),
            response("403 Forbidden", "", ""),
            json_response(json!({ "detail": [{ "jswddBuildsData": [{
                "providers": [{ "id": "ci", "name": "GitHub Actions" }],
                "builds": [
                    { "displayName": "Testes", "providerId": "ci", "buildNumber": 6, "state": "failed",
                      "createdAt": "2026-11-27T19:00:00Z", "url": "javascript:alert(1)" },
                    { "displayName": "Testes", "providerId": "ci", "buildNumber": 7, "state": "successful",
                      "lastUpdated": "2026-11-27T19:05:00Z", "url": "https://example.com/repo/build/7" }
                ]
            }] }] })),
        ]);
        let providers = ["source".to_owned()];
        let branch = client.development_items("101", DevelopmentKind::Branch, &providers).unwrap().items.remove(0);
        assert_eq!(branch.title, "fix/PAG-1");
        assert_eq!(branch.url.as_deref(), Some("https://example.com/repo/tree/fix/PAG-1"));
        assert_eq!(branch.author.as_deref(), Some("Ana"));
        let commit = client.development_items("101", DevelopmentKind::Commit, &providers).unwrap().items.remove(0);
        assert_eq!(commit.title, "Corrige saldo");
        assert_eq!(commit.updated, time::parse("2026-11-27T22:21:50Z"));
        assert_eq!(commit.files, Some(2));
        let pr = client.development_items("101", DevelopmentKind::PullRequest, &["source".into(), "blocked".into()]).unwrap();
        assert!(pr.partial);
        assert_eq!(pr.items[0].reference.as_deref(), Some("42"));
        assert_eq!(pr.items[0].branches, Some(("fix/PAG-1".into(), "main".into())));
        assert_eq!(pr.items[0].approved, Some((1, 2)));
        let builds = client.development_items("101", DevelopmentKind::Build, &["cloud-providers".into()]).unwrap();
        assert_eq!(builds.items.len(), 2, "both runs of the same pipeline");
        assert_eq!(builds.items[0].state.as_deref(), Some("successful"));
        assert_eq!(builds.items[0].source.as_deref(), Some("GitHub Actions"));
        assert_eq!(builds.items[0].url.as_deref(), Some("https://example.com/repo/build/7"));
        assert!(builds.items[1].url.is_none());
        assert_eq!(server.finish(), [("source", "branch"), ("source", "repository"), ("source", "pullrequest"), ("blocked", "pullrequest"), ("cloud-providers", "build")].map(|(provider, kind)| {
            request("GET", &format!("/rest/dev-status/latest/issue/detail?issueId=101&applicationType={provider}&dataType={kind}"), Value::Null)
        }));
    }

    #[test]
    fn open_sprints_skip_boards_without_them_and_fail_on_any_other_refusal() {
        let boards = json_response(json!({ "isLast": true, "values": [{ "id": 1, "type": "kanban" }, { "id": 2, "type": "simple" }, { "id": 3, "type": "scrum" }] }));
        let unsupported = response("400 Bad Request", "Content-Type: application/json\r\n", r#"{"errorMessages":["The board does not support sprints"]}"#);
        let refused = response("400 Bad Request", "Content-Type: application/json\r\n", "{}");
        let (client, server) = Server::start([boards.clone(), unsupported.clone(), json_response(json!({ "isLast": true, "values": [{ "id": 8, "name": "S8" }] }))]);
        assert_eq!(client.open_sprints("PAG").unwrap(), [("8".to_owned(), "S8".to_owned())]);
        assert_eq!(server.finish().len(), 3, "the kanban board isn't asked");
        let (client, _server) = Server::start([boards.clone(), refused.clone()]);
        assert!(client.open_sprints("PAG").is_err(), "any other 400 isn't 'no sprints'");
        let (client, _server) = Server::start([boards, json_response(json!({ "isLast": true, "values": [] })), unsupported]);
        assert!(client.open_sprints("PAG").is_err(), "a scrum board has sprints");
    }

    #[test]
    fn a_card_is_deleted_by_id_alone_never_with_its_subtasks() {
        let (client, server) = Server::start([response("204 No Content", "", "")]);
        client.delete_issue("10").unwrap();
        assert!(client.delete_issue("A-1").is_err(), "a key could name another issue by now");
        assert_eq!(server.finish(), [request("DELETE", "/rest/api/3/issue/10?deleteSubtasks=false", Value::Null)]);
    }

    #[test]
    fn board_catalog_reads_every_page_without_a_project_or_config_requests() {
        let (client, server) = Server::start([
            json_response(json!({ "isLast": false, "values": [{ "id": 7, "name": "Zulu" }] })),
            json_response(json!({ "isLast": true, "values": [{ "id": 9, "name": "Alpha" }, { "id": 7, "name": "Zulu" }] })),
        ]);
        assert_eq!(client.board_catalog(&|| true).unwrap(), [BoardSummary { id: 9, name: "Alpha".into(), kind: String::new() }, BoardSummary { id: 7, name: "Zulu".into(), kind: String::new() }]);
        assert_eq!(server.finish(), [
            request("GET", "/rest/agile/1.0/board?startAt=0&maxResults=50", Value::Null),
            request("GET", "/rest/agile/1.0/board?startAt=1&maxResults=50", Value::Null),
        ]);
    }

    fn client_of(base: String) -> Client {
        Client::for_tests(base)
    }

    fn with_budget(client: Client, allowed: impl IntoIterator<Item = bool>) -> Client {
        let allowed = std::sync::Mutex::new(allowed.into_iter().collect::<std::collections::VecDeque<_>>());
        client.metered(move || match allowed.lock().unwrap().pop_front().expect("unexpected budget check") {
            true => Ok(()),
            false => Err(Error::Budget { retry_after: 30 }),
        })
    }

    // Pauses of hours in these two (under the cap, MAX_PAUSE): no stall of the test outlasts them.
    #[test]
    fn a_creation_jira_failed_on_is_unsure_and_one_held_here_is_not() {
        let (client, server) = Server::start([response("503 Service Unavailable", "Retry-After: 50000\r\n", "")]);
        let body = json!({ "fields": {} });
        let sent = client.create_from(&body).unwrap_err();
        assert!(matches!(sent, Error::Http(503, ref text) if text == "O Jira está indisponível."));
        assert!(capture::unsure(&sent));
        let held = client.create_from(&body).unwrap_err();
        assert!(matches!(held, Error::RateLimited { status: 503, retry_after: Some(49_000..=50_000) }));
        assert!(!capture::unsure(&held));
        assert_eq!(server.finish(), [request("POST", "/rest/api/3/issue", body)]);
    }

    #[test]
    fn a_transition_refused_for_want_of_fields_names_them_and_goes_again_with_them() {
        let refusal = response("400 Bad Request", "Content-Type: application/json\r\n", &json!({ "errorMessages": [], "errors": { "customfield_10016": "Story Points é obrigatório." } }).to_string());
        let screen = json!({ "transitions": [{ "id": "31", "name": "Concluir", "fields": {
            "customfield_10016": { "required": false, "name": "Story Points", "schema": { "type": "number", "custom": "x:float" } },
            "resolution": { "required": true, "name": "Resolução", "schema": { "type": "resolution", "system": "resolution" }, "allowedValues": [{ "id": "1", "name": "Feito" }] },
        } }] });
        // An entry that isn't an object is a field only Jira fills, not a crash.
        let edit = json!({ "fields": { "odd": "x", "labels": { "required": false, "name": "Labels", "schema": { "type": "array", "items": "string" } } } });
        let (client, server) = Server::start([refusal, json_response(screen), json_response(edit), response("204 No Content", "", "")]);
        let none = Map::new();
        let e = client.transition("PAG-1", "31", &none).unwrap_err();
        assert!(matches!(&e, Error::Fields { fields, .. } if fields == &["customfield_10016"]), "{e:?}");
        assert_eq!(e.to_string(), "O Jira respondeu 400. customfield_10016: Story Points é obrigatório.");
        let fields = client.transition_fields("PAG-1", "31").unwrap();
        assert_eq!(fields.iter().map(|f| (f.id.as_str(), &f.input, f.required)).collect::<Vec<_>>(), [
            ("customfield_10016", &capture::Input::Number, false),
            ("resolution", &capture::Input::Choice(vec![("1".into(), "Feito".into())]), true),
        ]);
        let edit = client.edit_fields("10001").unwrap();
        assert_eq!(edit.iter().map(|f| (f.id.as_str(), &f.input)).collect::<Vec<_>>(), [("labels", &capture::Input::Unsupported), ("odd", &capture::Input::Unsupported)]);
        let fill = json!({ "customfield_10016": 3.0 }).as_object().cloned().unwrap();
        client.transition("PAG-1", "31", &fill).unwrap();
        assert_eq!(server.finish(), [
            request("POST", "/rest/api/3/issue/PAG-1/transitions", json!({ "transition": { "id": "31" } })),
            request("GET", "/rest/api/3/issue/PAG-1/transitions?transitionId=31&expand=transitions.fields", Value::Null),
            request("GET", "/rest/api/3/issue/10001/editmeta", Value::Null),
            request("POST", "/rest/api/3/issue/PAG-1/transitions", json!({ "transition": { "id": "31" }, "fields": { "customfield_10016": 3.0 } })),
        ]);
    }

    #[test]
    fn a_transition_the_card_cant_take_now_has_no_fields_to_ask_for() {
        let (client, _server) = Server::start([json_response(json!({ "transitions": [] })), json_response(json!({ "transitions": [{ "id": "31", "hasScreen": true }] }))]);
        assert!(matches!(client.transition_fields("PAG-1", "31"), Err(Error::Invalid(_))));
        assert!(matches!(client.transition_fields("PAG-1", "31"), Err(Error::Parse(_))), "a screen without its fields is unknown, not empty");
    }

    #[test]
    fn a_validator_naming_a_field_in_its_message_asks_for_it() {
        let refusal = |text: &str| response("400 Bad Request", "Content-Type: application/json\r\n", &json!({ "errorMessages": [text], "errors": {} }).to_string());
        let qa = json!({ "required": false, "name": "QA irá testar?", "schema": { "type": "option", "custom": "x:select" }, "allowedValues": [{ "id": "1", "value": "Sim" }] });
        let team = json!({ "name": "Equipe", "schema": { "type": "string", "custom": "x:textfield" } });
        let screen = json_response(json!({ "transitions": [{ "id": "9", "hasScreen": true, "fields": { "customfield_11472": qa, "customfield_9": team } }] }));
        let edit = json_response(json!({ "fields": { "customfield_7": { "name": "Motivo da entrega", "schema": { "type": "string", "custom": "x:textfield" } } } }));
        let wants = "Falta adicionar uma resposta para o campo \"QA irá testar?\"";
        let both = "Preencha os campos “Motivo da entrega” e \"QA irá testar?\".";
        let other = "O grupo \"Equipe\" não pode mover este card.";
        let (client, server) = Server::start([
            refusal(wants), screen.clone(),
            refusal(both), screen.clone(), edit,
            refusal(other), screen,
        ]);
        let e = client.transition("ACC-1", "9", &Map::new()).unwrap_err();
        assert!(matches!(&e, Error::Fields { fields, guessed: false, .. } if fields == &["customfield_11472"]), "{e:?}");
        assert_eq!(e.to_string(), format!("O Jira respondeu 400. {wants}"));
        // Each label named where it is: on the screen, else on the card.
        let e = client.transition("ACC-1", "9", &Map::new()).unwrap_err();
        assert!(matches!(&e, Error::Fields { fields, guessed: false, .. } if fields == &["customfield_11472", "customfield_7"]), "{e:?}");
        // A label quoted but not as a field's: the screen, as Jira's own form shows it.
        let e = client.transition("ACC-1", "9", &Map::new()).unwrap_err();
        assert!(matches!(&e, Error::Fields { fields, guessed: true, message } if fields == &["customfield_11472", "customfield_9"] && message == other), "{e:?}");
        let screen = || request("GET", "/rest/api/3/issue/ACC-1/transitions?transitionId=9&expand=transitions.fields", Value::Null);
        let post = || request("POST", "/rest/api/3/issue/ACC-1/transitions", json!({ "transition": { "id": "9" } }));
        let edit = || request("GET", "/rest/api/3/issue/ACC-1/editmeta", Value::Null);
        assert_eq!(server.finish(), [post(), screen(), post(), screen(), edit(), post(), screen()]);
    }

    #[test]
    fn a_refusal_naming_nothing_asks_for_the_screen_or_stays_as_it_came() {
        let refusal = || response("400 Bad Request", "", &json!({ "errorMessages": ["Transição inválida"] }).to_string());
        let only_jira = json_response(json!({ "transitions": [{ "id": "9", "hasScreen": true, "fields": { "labels": { "name": "Labels", "schema": { "type": "array" } } } }] }));
        let none = json_response(json!({ "transitions": [{ "id": "9", "hasScreen": false }] }));
        let (client, _server) = Server::start([refusal(), only_jira, refusal(), none, refusal(), json_response(json!({ "transitions": [] }))]);
        for _ in 0..3 {
            let e = client.transition("ACC-1", "9", &Map::new()).unwrap_err();
            assert!(matches!(&e, Error::Http(400, m) if m == "Transição inválida"), "{e:?}");
        }
    }

    #[test]
    fn a_label_two_fields_share_names_neither() {
        let refusal = response("400 Bad Request", "", &json!({ "errorMessages": ["Preencha o campo \"Data\"."] }).to_string());
        let field = |name: &str| json!({ "name": name, "schema": { "type": "date" } });
        let screen = json_response(json!({ "transitions": [{ "id": "9", "hasScreen": true, "fields": { "customfield_1": field("Data"), "customfield_2": field("Data") } }] }));
        let (client, server) = Server::start([refusal, screen]);
        let e = client.transition("ACC-1", "9", &Map::new()).unwrap_err();
        assert!(matches!(&e, Error::Fields { fields, guessed: true, .. } if fields == &["customfield_1", "customfield_2"]), "the whole screen: {e:?}");
        assert_eq!(server.finish().len(), 2, "not looked for on the card, where a third may share it");
    }

    #[test]
    fn quoted_fields_are_the_labels_quoted_as_fields() {
        assert_eq!(quoted_fields("Falta adicionar uma resposta para o campo \"QA irá testar?\""), ["QA irá testar?"]);
        assert_eq!(quoted_fields("Preencha o campo \"Critério 'Equipe'\"."), ["Critério 'Equipe'"]);
        assert_eq!(quoted_fields("Field 'Story Points' is required; won't move « Sprint »."), ["Story Points"]);
        assert_eq!(quoted_fields("O campo « Sprint » é obrigatório."), ["Sprint"]);
        assert!(quoted_fields("O grupo \"Equipe\" não pode mover este card.").is_empty());
        assert!(quoted_fields("O campo \"aberto").is_empty());
        assert_eq!(quoted_fields("Please fill in the field 'Owner's approval'. Or ‘Owner’s note’ field."), ["Owner's approval"]);
        assert_eq!(quoted_fields("Preencha os campos “Data” e \"Hora\"; o grupo \"Equipe\" não pode."), ["Data", "Hora"]);
        assert_eq!(quoted_fields("Preencha o campo \"QA irá testar?\"\nO grupo \"Equipe\" não pode mover este card"), ["QA irá testar?"]);
        assert_eq!(quoted_fields("Preencha o campo \"Data\nPreencha o campo \"Hora\"."), ["Hora"]);
        assert!(quoted_fields("O grupo \"Time de campo\" não pode mover para \"Equipe\".").is_empty());
        assert_eq!(quoted_fields("O campo \"Motivo da entrega\" deve ser preenchido pelo grupo \"QA\"."), ["Motivo da entrega"]);
        assert_eq!(quoted_fields("Preencha o campo \"Equipe responsável\": \"QA\"; os campos \"Data\" E \"Hora\" também."), ["Equipe responsável", "Data", "Hora"]);
        assert_eq!(quoted_fields("Fields \"A\", \"B\" and \"C\" are required, as is the field \"D\" for \"Ops\"."), ["A", "B", "C", "D"]);
    }

    #[test]
    fn only_a_bad_request_naming_fields_is_told_apart() {
        for (status, body, fields) in [
            ("400 Bad Request", json!({ "errors": { "summary": "obrigatório" } }), true),
            ("400 Bad Request", json!({ "errorMessages": [], "errors": {} }), false),
            ("403 Forbidden", json!({ "errors": { "summary": "sem permissão" } }), false),
        ] {
            let (client, _server) = Server::start([response(status, "", &body.to_string())]);
            let e = client.transition("PAG-1", "31", &Map::new()).unwrap_err();
            assert_eq!(matches!(e, Error::Fields { .. }), fields, "{status} {body}: {e:?}");
        }
    }

    #[test]
    fn a_refusal_whose_body_breaks_off_stays_a_refusal() {
        let answer = "HTTP/1.1 400 Bad Request\r\nContent-Length: 200\r\nConnection: close\r\n\r\n{\"errors\":";
        let (client, server) = Server::start([answer.into()]);
        let body = json!({ "fields": {} });
        let sent = client.create_from(&body).unwrap_err();
        assert!(matches!(sent, Error::Http(400, ref text) if text.is_empty()), "{sent:?}");
        assert!(!capture::unsure(&sent));
        assert_eq!(server.finish(), [request("POST", "/rest/api/3/issue", body)]);
    }

    #[test]
    fn the_pages_read_before_the_budget_ran_out_come_with_why() {
        let page = json_response(json!({ "issues": [issue_json("1", "A-1", UPDATED)], "nextPageToken": "next" }));
        let (client, server) = Server::start([page.clone(), page]);
        let client = with_budget(client, [true, false, true, false]);
        let jql = "assignee = currentUser()";
        let p = client.gather(jql, &FieldIds::default(), 200).unwrap();
        assert_eq!(p.items.iter().map(|g| (g.card.id.as_str(), g.card.key.as_str())).collect::<Vec<_>>(), [("1", "A-1")]);
        assert!(!p.all);
        assert!(matches!(p.stopped, Some(Error::Budget { retry_after: 30 })));
        assert!(matches!(client.search_all(jql, 200, &[]), Err(Error::Budget { retry_after: 30 })));
        assert_eq!(server.finish(), [
            request("POST", "/rest/api/3/search/jql", json!({ "jql": jql, "fields": CARD_FIELDS.iter().copied().chain(["issuelinks", "subtasks", "duedate"]).collect::<Vec<_>>(), "expand": "changelog", "maxResults": 100 })),
            request("POST", "/rest/api/3/search/jql", json!({ "jql": jql, "fields": CARD_FIELDS, "maxResults": 100 })),
        ]);
    }

    #[test]
    fn the_batches_answered_before_the_budget_ran_out_stand() {
        let (client, server) = Server::start([json_response(json!({ "issues": [issue_json("1", "A-1", UPDATED)], "isLast": true }))]);
        let client = with_budget(client, [true, false]);
        let ids: Vec<String> = (1..=101).map(|i| i.to_string()).collect();
        let m = client.members("project = A", &ids).unwrap();
        assert_eq!(m.picked, std::collections::HashSet::from(["1".to_owned()]));
        assert_eq!(m.settled, ids[..100].iter().cloned().collect());
        assert!(matches!(m.stopped, Some(Error::Budget { retry_after: 30 })));
        let jql = format!("(project = A) AND id in ({})", ids[..100].join(", "));
        assert_eq!(server.finish(), [request("POST", "/rest/api/3/search/jql", json!({ "jql": jql, "fields": ["updated"], "maxResults": 100 }))]);
    }

    #[test]
    fn a_pause_jira_asked_for_holds_every_later_request_of_the_client_and_its_clones() {
        let (client, server) = Server::start([response("429 Too Many Requests", "Retry-After: 50000\r\n", "")]);
        assert!(matches!(client.myself(), Err(Error::RateLimited { status: 429, retry_after: Some(50_000) })));
        assert!(matches!(client.clone().field_ids(), Err(Error::RateLimited { status: 429, retry_after: Some(49_000..=50_000) })));
        assert_eq!(server.finish(), [request("GET", "/rest/api/3/myself", Value::Null)]);
    }

    #[test]
    fn search_rejects_a_repeated_cursor() {
        let first = json_response(json!({ "issues": [issue_json("1", "A-1", UPDATED)], "nextPageToken": "stuck" }));
        let second = json_response(json!({ "issues": [issue_json("2", "A-2", UPDATED)], "nextPageToken": "stuck" }));
        let (client, server) = Server::start([first, second]);
        assert!(matches!(client.search_all("project = A", 5, &[]), Err(Error::Invalid(text)) if text == "a paginação do Jira parou de avançar; tente de novo"));
        assert_eq!(server.finish(), [
            request("POST", "/rest/api/3/search/jql", json!({ "jql": "project = A", "fields": CARD_FIELDS, "maxResults": 5 })),
            request("POST", "/rest/api/3/search/jql", json!({ "jql": "project = A", "fields": CARD_FIELDS, "maxResults": 4, "nextPageToken": "stuck" })),
        ]);
    }

    #[test]
    fn search_keeps_the_newest_copy_of_a_moved_issue_in_its_original_place() {
        let newer = "2024-01-16T10:30:00.000-0300";
        let first = json_response(json!({ "issues": [issue_json("1", "A-1", UPDATED), issue_json("2", "A-2", UPDATED)], "nextPageToken": "second" }));
        let second = json_response(json!({ "issues": [issue_json("1", "B-1", newer)], "nextPageToken": "last" }));
        let last = json_response(json!({ "issues": [issue_json("1", "A-1", UPDATED)], "isLast": true }));
        let (client, server) = Server::start([first, second, last]);
        let (cards, all) = client.search_all("project in (A, B)", 5, &[1]).unwrap();
        assert_eq!(cards.iter().map(|c| (c.id.as_str(), c.key.as_str(), c.updated_ms)).collect::<Vec<_>>(), [("1", "B-1", 1_705_411_800_000), ("2", "A-2", 1_705_325_400_000)]);
        assert!(!all);
        assert_eq!(server.finish(), [
            request("POST", "/rest/api/3/search/jql", json!({ "jql": "project in (A, B)", "fields": CARD_FIELDS, "maxResults": 5, "reconcileIssues": [1] })),
            request("POST", "/rest/api/3/search/jql", json!({ "jql": "project in (A, B)", "fields": CARD_FIELDS, "maxResults": 3, "reconcileIssues": [1], "nextPageToken": "second" })),
            request("POST", "/rest/api/3/search/jql", json!({ "jql": "project in (A, B)", "fields": CARD_FIELDS, "maxResults": 3, "reconcileIssues": [1], "nextPageToken": "last" })),
        ]);
    }

    #[test]
    fn edit_refuses_to_replace_a_description_with_mentions_but_allows_summary() {
        let issue = json_response(json!({ "fields": { "description": { "type": "doc", "version": 1, "content": [
            { "type": "paragraph", "content": [{ "type": "mention", "attrs": { "id": "ana", "text": "@Ana" } }] }
        ] } } }));
        let (client, server) = Server::start([issue, response("204 No Content", "", "")]);
        assert!(matches!(client.edit("A-1", Some("Another title"), Some("Replacement")), Err(Error::Invalid(text)) if text.contains("A descrição de A-1") && text.contains("(mention)")));
        client.edit("A-1", Some("Another title"), None).unwrap();
        assert_eq!(server.finish(), [
            request("GET", "/rest/api/3/issue/A-1?fields=description", Value::Null),
            request("PUT", "/rest/api/3/issue/A-1", json!({ "fields": { "summary": "Another title" } })),
        ]);
    }

    #[test]
    fn detail_restarts_shifted_comment_pages_and_marks_unstable_comments_partial() {
        let comments = |start, ids: &[&str]| json!({
            "startAt": start, "total": 3, "comments": ids.iter().map(|id| json!({ "id": id })).collect::<Vec<_>>(),
        });
        let mut issue = issue_json("42", "A-1", UPDATED);
        issue["fields"]["issuetype"]["subtask"] = json!(true);
        issue["fields"]["comment"] = comments(0, &["embedded"]);
        for (name, pages, expected_ids, partial) in [
            ("overlap stabilizes", vec![(0, ["1", "2"]), (1, ["7", "8"]), (0, ["3", "4"]), (1, ["4", "5"])], &["3", "4", "5"][..], false),
            ("overlap keeps moving", vec![(0, ["1", "2"]), (1, ["7", "8"]), (0, ["3", "4"]), (1, ["7", "8"]), (0, ["5", "6"]), (1, ["7", "8"])], &["5", "6"][..], true),
        ] {
            let answers = std::iter::once(json_response(issue.clone())).chain(pages.iter().map(|(start, ids)| json_response(comments(*start, ids))));
            let (client, server) = Server::start(answers);
            let d = client.detail("A-1", &FieldIds::default(), true).unwrap();
            assert_eq!(d.comments.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), expected_ids, "{name}");
            assert_eq!((d.comments_total, d.comments_partial), (3, partial), "{name}");
            let sent = server.finish();
            assert_eq!(sent[0].method, "GET", "{name}");
            assert!(sent[0].path.starts_with("/rest/api/3/issue/A-1?fields="), "{name}");
            assert_eq!(sent[1..], pages.iter().map(|(start, _)| {
                request("GET", &format!("/rest/api/3/issue/42/comment?startAt={start}&maxResults=100&orderBy=created"), Value::Null)
            }).collect::<Vec<_>>(), "{name}");
        }
    }

    #[test]
    fn retry_after_dates_and_overlapping_pauses_keep_the_later_deadline() {
        let now = 1_705_325_400;
        let cases = [("Mon, 15 Jan 2024 13:29:59 GMT", 0), ("Mon, 15 Jan 2024 13:30:20 GMT", 20), ("99999999999999999999", u64::MAX)];
        let (client, server) = Server::start(cases.map(|(header, _)| response("429 Too Many Requests", &format!("Retry-After: {header}\r\n"), "")));
        let start = Instant::now();
        for (offset, (header, expected)) in [0, 1, 2].into_iter().zip(cases) {
            let result = Client::finish(client.agent.get(format!("{}/test", client.base)).call(), || now);
            assert!(matches!(result, Err(Error::RateLimited { status: 429, retry_after: Some(secs) }) if secs == expected), "{header}: {result:?}");
            client.hold(429, Some(expected), start + Duration::from_secs(offset));
            let until = start + Duration::from_secs(match offset {
                0 => 1,
                1 => 21,
                _ => 86_402,
            });
            assert_eq!(*client.held.lock().unwrap(), Some((until, 429)), "{header}");
        }
        let capped = start + Duration::from_secs(86_402);
        assert_eq!(*client.held.lock().unwrap(), Some((capped, 429)));
        client.hold(503, Some(60), start + Duration::from_secs(3));
        assert_eq!(*client.held.lock().unwrap(), Some((capped, 429)));
        assert_eq!(server.finish(), [(); 3].map(|_| request("GET", "/test", Value::Null)));
    }

    #[test]
    fn field_ids_disables_ambiguous_flags_and_prefers_team_estimate() {
        let field = |id, name, custom| json!({ "id": id, "name": name, "schema": { "custom": custom } });
        let checkbox = "com.atlassian.jira.plugin.system.customfieldtypes:multicheckboxes";
        let fields = vec![
            field("sp", "Sprint", "plugin:gh-sprint"),
            field("common", "Story Points", "plugin:float"),
            field("team", "Story point estimate", "plugin:jsw-story-points"),
            field("other", "Flagged", "plugin:textfield"),
            field("flag", "Flagged", checkbox),
        ];
        let mut ambiguous = fields.clone();
        ambiguous.push(field("duplicate", "FLAGGED", checkbox));
        let (client, server) = Server::start([json_response(json!(fields)), json_response(json!(ambiguous))]);
        let expected = FieldIds { sprint: Some("sp".into()), points: Some("team".into()), flagged: Some("flag".into()) };
        assert_eq!(client.field_ids().unwrap(), expected);
        assert_eq!(client.flag_field().as_deref(), Some("flag"), "the client asks for it from now on");
        assert_eq!(client.field_ids().unwrap(), FieldIds { flagged: None, ..expected });
        assert_eq!(client.flag_field(), None);
        assert_eq!(server.finish(), [(); 2].map(|_| request("GET", "/rest/api/3/field", Value::Null)));
    }

    #[test]
    fn a_flag_adds_or_removes_jiras_own_option_and_off_the_edit_screen_goes_by_the_boards_flag() {
        let ok = || response("204 No Content", "", "");
        let off_screen = response("400 Bad Request", "Content-Type: application/json\r\n", &json!({ "errorMessages": [], "errors": { "customfield_9": "Field 'customfield_9' cannot be set. It is not on the appropriate screen, or unknown." } }).to_string());
        let other = response("400 Bad Request", "Content-Type: application/json\r\n", &json!({ "errorMessages": [], "errors": { "summary": "obrigatório" } }).to_string());
        let (client, server) = Server::start([ok(), ok(), off_screen.clone(), ok(), off_screen, json_response(json!({ "id": "10", "key": "A-1" })), ok(), other]);
        client.set_flag("A-1", "customfield_9", true).unwrap();
        client.set_flag("A-1", "customfield_9", false).unwrap();
        client.set_flag("A-1", "customfield_9", true).unwrap();
        client.set_flag("10", "customfield_9", false).unwrap();
        assert!(matches!(client.set_flag("A-1", "customfield_9", true), Err(Error::Fields { .. })), "another field's refusal: no fallback");
        let edit = |op: &str| request("PUT", "/rest/api/3/issue/A-1", json!({ "update": { "customfield_9": [{ op: { "value": "Impediment" } }] } }));
        let board = |on: bool| request("POST", "/rest/greenhopper/1.0/xboard/issue/flag/flag.json", json!({ "issueKeys": ["A-1"], "flag": on }));
        assert_eq!(server.finish(), [
            edit("add"),
            edit("remove"),
            edit("add"),
            board(true),
            request("PUT", "/rest/api/3/issue/10", json!({ "update": { "customfield_9": [{ "remove": { "value": "Impediment" } }] } })),
            request("GET", "/rest/api/3/issue/10?fields=summary", Value::Null),
            board(false),
            edit("add"),
        ]);
    }
}
