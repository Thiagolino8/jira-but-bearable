//! The local cache: every card and detail the app or the MCP server has seen, the last answer of
//! each list, and a full-text index over keys, summaries, descriptions and comments. Lists open
//! from here at launch before Jira answers, and search runs here in a few milliseconds, offline.
//!
//! One SQLite file per site, account and schema version, owner-only, in WAL mode so the app and
//! the MCP server can share it. Writes never move a card back in time: an answer older than what's
//! stored (a late prefetch, a partial subtask) leaves the row alone.
//!
//! The version is in the file name: an older binary still running keeps to its own file and never
//! drops this one's tables, and this one refuses a file of a newer schema instead of dropping it.
//! What can't be rebuilt from Jira lives apart, in [`crate::state_db`].

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::model::{Card, Comment, Detail};
use crate::{Config, config, time};

pub struct Store {
    conn: Connection,
}

/// What the cache has after [`Store::put_detail`], read in the same transaction.
pub struct Stored {
    /// The children joined (see [`Detail::join_children`]), each as its newest copy; the body is
    /// the stored detail's, if one was stored.
    pub children: Detail,
    /// The newest copy of each child the reading brought (some may have left the list).
    pub brought: Vec<Card>,
    /// The newest copy of the card itself.
    pub card: Card,
}

/// Bumped when the tables change, and part of the file name (see the module docs).
const VERSION: i64 = 3;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS issue (
    rid INTEGER PRIMARY KEY,
    key TEXT NOT NULL UNIQUE,
    -- Jira's number for the issue: the same when the key changes (the card moved project).
    issue_id TEXT,
    updated INTEGER NOT NULL,
    card TEXT NOT NULL,
    detail TEXT
);
CREATE INDEX IF NOT EXISTS issue_by_id ON issue (issue_id);
CREATE VIRTUAL TABLE IF NOT EXISTS issue_fts USING fts5(
    key, summary, body, tokenize = 'unicode61 remove_diacritics 2'
);
CREATE TABLE IF NOT EXISTS list (
    name TEXT NOT NULL,
    jql TEXT NOT NULL,
    -- JSON [[key, issue id], ...], in the answer's order.
    keys TEXT NOT NULL,
    -- When the answer arrived (ms).
    fetched_ms INTEGER NOT NULL,
    -- When the request behind this answer started (ms): a slower, older request never wins.
    started INTEGER NOT NULL,
    PRIMARY KEY (name, jql)
);
CREATE TABLE IF NOT EXISTS kv (k TEXT PRIMARY KEY, v TEXT NOT NULL);
";

pub type Result<T> = rusqlite::Result<T>;

impl Store {
    /// The cache of `cfg`'s site and verified account.
    pub fn path_for(cfg: &Config) -> std::result::Result<PathBuf, String> {
        Ok(config::cache_dir().map_err(|e| e.to_string())?.join(format!("{}.v{VERSION}.sqlite3", slug(cfg)?)))
    }

    /// The cache versions before 3 kept, named without the version: only read, by
    /// [`crate::state_db`], for the visits it held.
    pub fn legacy_path_for(cfg: &Config) -> std::result::Result<PathBuf, String> {
        Ok(config::cache_dir().map_err(|e| e.to_string())?.join(format!("{}.sqlite3", slug(cfg)?)))
    }

    /// Opens (creating) the cache at `path`, in a private folder, readable only by its owner (see
    /// [`open_private`]).
    pub fn open(path: &Path) -> std::result::Result<Self, String> {
        let conn = open_private(path)?;
        migrate(&conn)?;
        Ok(Self { conn })
    }

    pub fn open_for(cfg: &Config) -> std::result::Result<Self, String> {
        Self::open(&Self::path_for(cfg)?)
    }

    pub fn memory() -> std::result::Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
        migrate(&conn)?;
        Ok(Self { conn })
    }

    pub fn put_cards(&mut self, cards: &[Card]) -> Result<()> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for c in cards {
            upsert(&tx, c, Reading::Full)?;
        }
        tx.commit()
    }

    /// Stores a detail unless the cache already knows a newer version of the card. Its children
    /// join the stored detail's by when their searches started (see [`Detail::join_children`]),
    /// whichever body is kept. Returns what the cache has after it, read in the same transaction.
    pub fn put_detail(&mut self, d: &Detail) -> Result<Stored> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Read before a newer version drops the stored detail. Only this issue's: a key that
        // passed on to another lends nothing.
        let stored: Option<(i64, Option<String>)> = tx
            .prepare_cached("SELECT rid, detail FROM issue WHERE key = ?1 AND (?2 = '' OR issue_id IS NULL OR issue_id = ?2)")?
            .query_row(params![d.card.key, d.card.id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let stored = stored.and_then(|(rid, j)| Some((rid, serde_json::from_str::<Detail>(&j?).ok()?)));
        let joined = stored.map(|(rid, mut old)| {
            old.join_children(d);
            (rid, old)
        });
        // Only in the detail: the cards themselves take just what this reading brought.
        let received = &d.children;
        let full = d.full_children; // of `received`: read whole, whatever the list misses
        let merged = joined.as_ref().map(|(_, j)| {
            let mut m = d.clone();
            m.children_from(j);
            m
        });
        let d = merged.as_ref().unwrap_or(d);
        let mut kept = None;
        // The same version as stored: the detail's card is the complete one, so it replaces a
        // partial copy (a subtask seen from its parent). A partial reading (comments skipped on
        // purpose, or a page that failed) keeps the fuller set stored for the same version; a
        // complete one is the truth, even with fewer (a comment deleted or hidden since).
        let rid = match upsert(&tx, &d.card, Reading::Partial)? {
            Write::Newer(rid) => Some(rid),
            Write::Same(rid) => {
                // The detail's card, with any id it lacks taken from the stored copy.
                let mut card = d.card.clone();
                let stored: String = tx.prepare_cached(CARD_AT)?.query_row([rid], |r| r.get(0))?;
                if let Ok(old) = serde_json::from_str::<Card>(&stored) {
                    card.fill_ids(&old);
                }
                tx.prepare_cached("UPDATE issue SET card = ?1 WHERE rid = ?2")?.execute(params![serde_json::to_string(&card).unwrap_or_default(), rid])?;
                if let Some((_, old)) = &joined
                    && d.missing_comments()
                    && old.comments.len() > d.comments.len()
                {
                    kept = Some(Detail {
                        comments: old.comments.clone(),
                        comments_total: old.comments_total.max(d.comments_total),
                        // A failed attempt still says so; a deliberate skip changes nothing.
                        comments_partial: old.comments_partial || d.comments_partial,
                        ..d.clone()
                    });
                }
                Some(rid)
            }
            // The issue is older than the cache's, its children (searched after it) needn't be:
            // the stored body keeps the joined ones.
            Write::Older => {
                if let Some((rid, j)) = &joined {
                    tx.prepare_cached("UPDATE issue SET detail = ?1 WHERE rid = ?2")?.execute(params![serde_json::to_string(j).unwrap_or_default(), rid])?;
                }
                None
            }
        };
        if let Some(rid) = rid {
            let d = kept.as_ref().unwrap_or(d);
            let json = serde_json::to_string(d).unwrap_or_default();
            tx.prepare_cached("UPDATE issue SET detail = ?1 WHERE rid = ?2")?.execute(params![json, rid])?;
            let mut body = d.description.clone();
            for c in &d.comments {
                body.push('\n');
                body.push_str(&c.body);
            }
            index(&tx, rid, &d.card, Some(&body))?;
        }
        for (i, c) in received.iter().enumerate() {
            upsert(&tx, c, if i < full { Reading::Full } else { Reading::Partial })?;
        }
        let mut out = joined.map_or_else(|| d.clone(), |(_, j)| j);
        let mut brought = received.clone();
        let mut card = d.card.clone();
        current(&tx, out.children.iter_mut().chain(&mut brought).chain(std::iter::once(&mut card)));
        tx.commit()?;
        Ok(Stored { children: out, brought, card })
    }

    pub fn card(&self, key: &str) -> Option<Card> {
        let json: String = self.conn.prepare_cached("SELECT card FROM issue WHERE key = ?1").ok()?.query_row([key], |r| r.get(0)).ok()?;
        serde_json::from_str(&json).ok()
    }

    /// The newest copy of issue `id`, under whatever key it was read last.
    pub fn card_by_id(&self, id: &str) -> Option<Card> {
        if id.is_empty() {
            return None;
        }
        let json: String = self.conn.prepare_cached("SELECT card FROM issue WHERE issue_id = ?1 ORDER BY updated DESC, rid DESC LIMIT 1").ok()?.query_row([id], |r| r.get(0)).ok()?;
        serde_json::from_str(&json).ok()
    }

    /// The cached detail, its card given any id the card row has and it lacks (a detail cached
    /// before ids were kept).
    pub fn detail(&self, key: &str) -> Option<Detail> {
        let (json, card): (String, String) = self.conn.prepare_cached(DETAIL_AT_KEY).ok()?.query_row([key], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
        let mut d: Detail = serde_json::from_str(&json).ok()?;
        if let Ok(c) = serde_json::from_str::<Card>(&card) {
            d.card.fill_ids(&c);
        }
        d.dedup_children();
        current(&self.conn, &mut d.children);
        Some(d)
    }

    /// The complete cached comments for this issue at this version or newer.
    pub fn complete_comments(&self, card: &Card) -> Option<Vec<Comment>> {
        #[derive(serde::Deserialize)]
        struct CachedComments {
            card: Card,
            comments: Vec<Comment>,
            #[serde(default)]
            comments_total: usize,
            #[serde(default)]
            comments_partial: bool,
        }
        let (json, raw): (String, String) = self.conn.prepare_cached(DETAIL_AT_KEY).ok()?.query_row([&card.key], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
        let mut d: CachedComments = serde_json::from_str(&json).ok()?;
        if d.card.id.is_empty() && let Ok(c) = serde_json::from_str::<Card>(&raw) {
            d.card.fill_ids(&c);
        }
        (d.card.same_issue(card) && d.card.updated_ms >= card.updated_ms && !d.comments_partial && d.comments.len() >= d.comments_total).then_some(d.comments)
    }

    /// The cards for ordered (key, id) pairs, skipping misses. A known id follows the issue under
    /// whatever key it has now. Only a missing id falls back to looking up the key.
    pub fn cards_for<'a>(&self, entries: impl IntoIterator<Item = (&'a str, Option<&'a str>)>) -> Vec<Card> {
        let entries: Vec<_> = entries.into_iter().collect();
        resolve_cards(&self.conn, &entries, false).into_iter().flatten().collect()
    }

    /// Stores a list's answer to `jql` together with its cards, in one transaction, unless a
    /// request that started later already answered. `started` orders the requests (strictly
    /// increasing, see the engine). An accepted answer also gets to rescope the sprint lists, in
    /// the same transaction: `scope` sees the stored projects and returns new ones, if any.
    /// Returns whether the answer was stored, and the scope stored with it (see [`Scope`]).
    pub fn put_list(
        &mut self,
        name: &str,
        jql: &str,
        cards: &[Card],
        started: i64,
        scope: impl FnOnce(Vec<String>) -> Option<Vec<String>>,
    ) -> Result<(bool, Option<Scope>)> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for c in cards {
            upsert(&tx, c, Reading::Full)?;
        }
        let keys: Vec<(&str, &str)> = cards.iter().map(|c| (c.key.as_str(), c.id.as_str())).collect();
        let stored = tx.prepare_cached(
            "INSERT INTO list (name, jql, keys, fetched_ms, started) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(name, jql) DO UPDATE SET keys = excluded.keys, fetched_ms = excluded.fetched_ms, started = excluded.started
             WHERE excluded.started > list.started",
        )?.execute(
            params![name, jql, serde_json::to_string(&keys).unwrap_or_default(), time::now_ms(), started],
        )? > 0;
        let mut projects = None;
        if stored {
            let (rev, known) = read_projects(&tx);
            projects = scope(known).map(|p| (rev + 1, p));
            if let Some(p) = &projects {
                tx.execute(
                    "INSERT INTO kv (k, v) VALUES ('projects', ?1) ON CONFLICT(k) DO UPDATE SET v = excluded.v",
                    [serde_json::to_string(p).unwrap_or_default()],
                )?;
            }
        }
        tx.commit()?;
        Ok((stored, projects))
    }

    /// The projects that scope the sprint lists, with the stamp of the list answer that set them.
    pub fn projects(&self) -> Scope {
        read_projects(&self.conn)
    }

    /// A list's last answer, when it was fetched (ms), if it answered the same `jql`.
    pub fn list(&self, name: &str, jql: &str) -> Option<(Vec<Card>, i64)> {
        let (keys, at): (String, i64) =
            self.conn.prepare_cached("SELECT keys, fetched_ms FROM list WHERE name = ?1 AND jql = ?2").ok()?.query_row([name, jql], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
        Some((self.list_cards(&keys)?, at))
    }

    /// A list's answer to `jql`, else its latest answer to another query (the list rescoped, or
    /// its JQL written another way by an older version): the cards, when they were fetched (ms),
    /// and whether they answered `jql` itself.
    pub fn list_or_latest(&self, name: &str, jql: &str) -> Option<(Vec<Card>, i64, bool)> {
        let (keys, at, exact): (String, i64, bool) = self
            .conn
            .prepare_cached("SELECT keys, fetched_ms, jql = ?2 FROM list WHERE name = ?1 ORDER BY jql = ?2 DESC, fetched_ms DESC LIMIT 1")
            .ok()?
            .query_row([name, jql], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .ok()?;
        Some((self.list_cards(&keys)?, at, exact))
    }

    /// The cards of a list's stored `keys` (JSON [[key, issue id], ...]), in order.
    fn list_cards(&self, keys: &str) -> Option<Vec<Card>> {
        let entries: Vec<(String, String)> = serde_json::from_str(keys).ok()?;
        Some(self.cards_for(entries.iter().map(|(key, id)| (key.as_str(), Some(id.as_str()).filter(|id| !id.is_empty())))))
    }

    /// Full-text search: every word must match (as a prefix), key and summary weigh most, and
    /// ties go to the most recently updated.
    pub fn search(&self, query: &str, limit: usize) -> Vec<Card> {
        let words: Vec<String> = query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(|w| format!("\"{}\"*", w.replace('"', "")))
            .collect();
        if words.is_empty() {
            return Vec::new();
        }
        let sql = "SELECT i.card FROM issue_fts f JOIN issue i ON i.rid = f.rowid
                   WHERE issue_fts MATCH ?1
                   ORDER BY bm25(issue_fts, 12.0, 6.0, 1.0) - (i.updated / 1.0e13) LIMIT ?2";
        let Ok(mut st) = self.conn.prepare_cached(sql) else { return Vec::new() };
        st.query_map(params![words.join(" "), limit as i64], |r| r.get::<_, String>(0))
            .map(|rows| rows.flatten().filter_map(|j| serde_json::from_str(&j).ok()).collect())
            .unwrap_or_default()
    }

    pub fn get<T: serde::de::DeserializeOwned>(&self, k: &str) -> Option<T> {
        let v: String = self.conn.prepare_cached("SELECT v FROM kv WHERE k = ?1").ok()?.query_row([k], |r| r.get(0)).ok()?;
        serde_json::from_str(&v).ok()
    }

    pub fn set<T: serde::Serialize>(&self, k: &str, v: &T) -> Result<()> {
        self.conn.prepare_cached(SET)?.execute(params![k, serde_json::to_string(v).unwrap_or_default()])?;
        Ok(())
    }

    /// Stores related cache entries atomically.
    pub fn set_many<T: serde::Serialize>(&self, entries: &[(String, T)]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        {
            let mut stmt = tx.prepare_cached(SET)?;
            for (k, v) in entries {
                stmt.execute(params![k, serde_json::to_string(v).unwrap_or_default()])?;
            }
        }
        tx.commit()
    }

    /// Reads entry `k` (the default if absent or unreadable), changes it and stores it, in one
    /// transaction: another connection (another window, the MCP server) can't write in between.
    pub fn update<T: serde::Serialize + serde::de::DeserializeOwned + Default>(&self, k: &str, change: impl FnOnce(&mut T)) -> Result<()> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let v: Option<String> = tx.prepare_cached("SELECT v FROM kv WHERE k = ?1")?.query_row([k], |r| r.get(0)).optional()?;
        let mut value: T = v.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default();
        change(&mut value);
        tx.prepare_cached(SET)?.execute(params![k, serde_json::to_string(&value).unwrap_or_default()])?;
        tx.commit()
    }

    pub fn count(&self) -> usize {
        self.conn.query_row("SELECT count(*) FROM issue", [], |r| r.get::<_, i64>(0)).unwrap_or(0) as usize
    }
}

const SET: &str = "INSERT INTO kv (k, v) VALUES (?1, ?2) ON CONFLICT(k) DO UPDATE SET v = excluded.v";
const CARD_AT: &str = "SELECT card FROM issue WHERE rid = ?1";
const DETAIL_AT_KEY: &str = "SELECT detail, card FROM issue WHERE key = ?1 AND detail IS NOT NULL";

fn read_projects(conn: &Connection) -> Scope {
    let Ok(v) = conn.prepare_cached("SELECT v FROM kv WHERE k = 'projects'")
        .and_then(|mut stmt| stmt.query_row([], |r| r.get::<_, String>(0))) else { return Scope::default() };
    // Caches from before the revision kept the bare list; older versions kept it in any order.
    let (rev, keys): Scope = serde_json::from_str(&v).or_else(|_| serde_json::from_str(&v).map(|keys| (0, keys))).unwrap_or_default();
    (rev, crate::views::scope(keys))
}

/// The projects that scope the sprint lists, with the revision of the write that set them:
/// increasing with every write, so the window applies only the latest.
pub type Scope = (i64, Vec<String>);

/// The file-name part for `cfg`'s site and verified account.
fn slug(cfg: &Config) -> std::result::Result<String, String> {
    let account = cfg.account_id().ok_or("a conta ainda não foi confirmada no Jira")?;
    Ok(cfg.cache_slug(account))
}

/// Opens (creating) the SQLite file at `path`, in a private folder, readable only by its owner,
/// in WAL mode. Existing files are checked before SQLite touches them, and SQLite won't follow a
/// link.
pub(crate) fn open_private(path: &Path) -> std::result::Result<Connection, String> {
    // Links the user put in the base folders (`~/.local/share` pointing elsewhere) are resolved:
    // SQLite refuses a link anywhere on the way.
    let path = &match (path.parent(), path.file_name()) {
        (Some(dir), Some(name)) => config::private_dir(dir).map_err(|e| e.to_string())?.join(name),
        _ => path.to_path_buf(),
    };
    let files = || {
        ["", "-wal", "-shm"].map(|suffix| {
            let mut p = path.as_os_str().to_owned();
            p.push(suffix);
            PathBuf::from(p)
        })
    };
    let check = |p: &Path| match config::private_file(p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    };
    files().iter().try_for_each(|p| check(p))?;
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(path, flags).map_err(|e| e.to_string())?;
    // SQLite creates the database with the umask's mode: close it before writing anything.
    files().iter().try_for_each(|p| check(p))?;
    conn.busy_timeout(std::time::Duration::from_secs(3)).map_err(|e| e.to_string())?;
    // Turning WAL on for a new file takes a lock the busy timeout doesn't wait for: another
    // process opening it at the same moment makes this fail at once, so it's tried again a while.
    let mut tries = 0;
    loop {
        match conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;") {
            Ok(()) => break,
            Err(rusqlite::Error::SqliteFailure(e, _)) if matches!(e.code, rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) && tries < 60 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    files().iter().try_for_each(|p| check(p))?; // the WAL files exist from here on
    Ok(conn)
}

/// Brings the tables to [`VERSION`] inside one write transaction, so the app and the MCP server
/// opening a new cache together create it once. A file of a newer schema is refused, never
/// dropped: a newer binary may be using it.
fn migrate(conn: &Connection) -> std::result::Result<(), String> {
    let newer = || format!("este cache é de um jbb mais novo (versão maior que {VERSION}); atualize o jbb");
    // Up to date (nearly always): nothing to write, so no write lock to wait for.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(|e| e.to_string())?;
    if version == VERSION {
        return Ok(());
    }
    if version > VERSION {
        return Err(newer());
    }
    conn.execute_batch("BEGIN IMMEDIATE").map_err(|e| e.to_string())?;
    let done = (|| -> Result<i64> {
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version >= VERSION {
            return Ok(version);
        }
        conn.execute_batch("DROP TABLE IF EXISTS issue; DROP TABLE IF EXISTS issue_fts; DROP TABLE IF EXISTS list; DROP TABLE IF EXISTS kv;")?;
        conn.execute_batch(SCHEMA)?;
        conn.pragma_update(None, "user_version", VERSION)?;
        Ok(VERSION)
    })();
    conn.execute_batch(if done.is_ok() { "COMMIT" } else { "ROLLBACK" }).map_err(|e| e.to_string())?;
    match done {
        Ok(v) if v > VERSION => Err(newer()),
        Ok(_) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// Each of `cards` as the cache has it now, if not older (a list may have read it since): the
/// issue's newest copy, by its id (under whatever key it has now), or by key when the id is
/// unknown (never another issue's).
fn current<'a>(conn: &Connection, cards: impl IntoIterator<Item = &'a mut Card>) {
    let mut cards: Vec<_> = cards.into_iter().collect();
    let entries: Vec<_> = cards.iter().map(|c| (c.key.as_str(), Some(c.id.as_str()).filter(|id| !id.is_empty()))).collect();
    let resolved = resolve_cards(conn, &entries, true);
    for (c, now) in cards.iter_mut().zip(resolved) {
        if let Some(now) = now.filter(|n| n.updated_ms >= c.updated_ms && n.same_issue(c)) {
            **c = now;
        }
    }
}

fn resolve_cards(conn: &Connection, entries: &[(&str, Option<&str>)], legacy: bool) -> Vec<Option<Card>> {
    if entries.is_empty() {
        return Vec::new();
    }
    let sql = "WITH wanted AS (SELECT key AS pos, value ->> 0 AS name, value ->> 1 AS id FROM json_each(?1))
               SELECT i.card FROM wanted w LEFT JOIN issue i ON i.rid = CASE
                 WHEN w.id IS NULL THEN (SELECT rid FROM issue WHERE key = w.name)
                 WHEN w.id = '' THEN NULL
                 ELSE COALESCE(
                   (SELECT rid FROM issue WHERE issue_id = w.id ORDER BY updated DESC, rid DESC LIMIT 1),
                   (SELECT rid FROM issue WHERE ?2 AND key = w.name AND issue_id IS NULL)
                 ) END
               ORDER BY w.pos";
    let Ok(mut stmt) = conn.prepare_cached(sql) else { return Vec::new() };
    let json = serde_json::to_string(entries).unwrap_or_default();
    stmt.query_map(params![json, legacy], |r| r.get::<_, Option<String>>(0))
        .map(|rows| rows.map(|r| r.ok().flatten().and_then(|j| serde_json::from_str(&j).ok())).collect())
        .unwrap_or_default()
}

/// What [`upsert`] did with a card.
enum Write {
    /// Stored: it was new, or newer than the cached version (whose detail is dropped).
    Newer(i64),
    /// The cache already had this version; nothing changed.
    Same(i64),
    /// The cache has a newer version; nothing changed.
    Older,
}

/// Gives the stored copy the ids it was cached without: the issue's own from any version; of the
/// same version, type, status, priority and project, where the names agree. Nothing else changes.
fn fill_ids(conn: &Connection, rid: i64, card: &Card) -> Result<()> {
    let raw: String = conn.prepare_cached(CARD_AT)?.query_row([rid], |r| r.get(0))?;
    let Ok(mut old) = serde_json::from_str::<Card>(&raw) else { return Ok(()) };
    let changed = old.fill_ids(card);
    if changed {
        conn.prepare_cached("UPDATE issue SET card = ?1 WHERE rid = ?2")?.execute(params![serde_json::to_string(&old).unwrap_or(raw), rid])?;
    }
    Ok(())
}

/// What a reading of a card holds.
#[derive(Clone, Copy)]
enum Reading {
    /// Every field (a list's, a search's): of the same version, the last to arrive wins (a status
    /// renamed in Jira doesn't change `updated`).
    Full,
    /// A subtask seen from its parent, or a detail's card (stored by [`Store::put_detail`]
    /// itself): of the same version, only gives the stored copy its missing ids.
    Partial,
}

/// Puts a full reading of the stored version in place of the stored card (keeping any id it
/// lacks), in the cached detail too, and reindexes it.
fn replace_same(conn: &Connection, rid: i64, card: &Card) -> Result<()> {
    let raw: String = conn.prepare_cached(CARD_AT)?.query_row([rid], |r| r.get(0))?;
    let old = serde_json::from_str::<Card>(&raw).ok();
    if old.as_ref() == Some(card) {
        return Ok(());
    }
    let mut card = card.clone();
    if let Some(old) = old {
        card.fill_ids(&old);
        if old == card {
            return Ok(());
        }
    }
    let detail: Option<String> = conn.prepare_cached("SELECT detail FROM issue WHERE rid = ?1")?.query_row([rid], |r| r.get(0))?;
    let body = detail.is_none().then_some("");
    let detail = detail.and_then(|j| serde_json::from_str::<Detail>(&j).ok()).map(|d| serde_json::to_string(&Detail { card: card.clone(), ..d }).unwrap_or_default());
    conn.prepare_cached("UPDATE issue SET card = ?1, detail = COALESCE(?2, detail) WHERE rid = ?3")?.execute(params![serde_json::to_string(&card).unwrap_or_default(), detail, rid])?;
    index(conn, rid, &card, body)
}

/// Writes `card` if it's newer than the stored version, and reindexes it. A tie: see [`Reading`].
///
/// Rows are one per key, and an issue is known by its id. An issue takes a key (created, or moved
/// in) after the one that had it left it, so of two issues read under one key the one updated
/// later holds it now. A reading older than a version of its issue stored under another key (it
/// moved since), or than another issue's stored under its key (the key passed on since), changes
/// nothing. Otherwise the key's row of another issue is dropped first, and once a version of the
/// issue is stored under its key, the copies under its earlier keys that aren't newer go.
fn upsert(conn: &Connection, card: &Card, reading: Reading) -> Result<Write> {
    if !card.id.is_empty() {
        let moved: bool = conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM issue WHERE issue_id = ?1 AND key != ?2 AND updated > ?3)")?
            .query_row(params![card.id, card.key, card.updated_ms], |r| r.get(0))?;
        let other: Option<(i64, i64)> = conn.prepare_cached("SELECT rid, updated FROM issue WHERE key = ?1 AND issue_id IS NOT NULL AND issue_id != ?2")?
            .query_row(params![card.key, card.id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        if moved || other.is_some_and(|(_, updated)| updated > card.updated_ms) {
            return Ok(Write::Older);
        }
        if let Some((rid, _)) = other {
            drop_row(conn, rid)?;
        }
    }
    let written = upsert_card(conn, card, reading)?;
    // The issue's id never changes: whatever this reading's version, the row is findable by it.
    if !card.id.is_empty() {
        conn.prepare_cached("UPDATE issue SET issue_id = ?1 WHERE key = ?2 AND issue_id IS NULL")?.execute(params![card.id, card.key])?;
        if !matches!(written, Write::Older) {
            let stale: Vec<i64> = {
                let mut st = conn.prepare_cached("SELECT rid FROM issue WHERE issue_id = ?1 AND key != ?2 AND updated <= ?3")?;
                st.query_map(params![card.id, card.key, card.updated_ms], |r| r.get(0))?.collect::<Result<_>>()?
            };
            for rid in stale {
                drop_row(conn, rid)?;
            }
        }
    }
    Ok(written)
}

fn drop_row(conn: &Connection, rid: i64) -> Result<()> {
    conn.prepare_cached("DELETE FROM issue_fts WHERE rowid = ?1")?.execute([rid])?;
    conn.prepare_cached("DELETE FROM issue WHERE rid = ?1")?.execute([rid])?;
    Ok(())
}

fn upsert_card(conn: &Connection, card: &Card, reading: Reading) -> Result<Write> {
    let stored: Option<(i64, i64)> = conn.prepare_cached("SELECT rid, updated FROM issue WHERE key = ?1")?.query_row([&card.key], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let rid = match stored {
        Some((rid, updated)) if card.updated_ms == updated => {
            match reading {
                Reading::Full => replace_same(conn, rid, card)?,
                Reading::Partial => fill_ids(conn, rid, card)?,
            }
            return Ok(Write::Same(rid));
        }
        Some((rid, updated)) if card.updated_ms < updated => {
            fill_ids(conn, rid, card)?; // the issue's id, from an older reading too
            return Ok(Write::Older);
        }
        Some((rid, _)) => {
            let filled = if card.id.is_empty() {
                let raw: String = conn.prepare_cached(CARD_AT)?.query_row([rid], |r| r.get(0))?;
                serde_json::from_str::<Card>(&raw).ok().map(|old| {
                    let mut card = card.clone();
                    card.fill_ids(&old);
                    card
                })
            } else {
                None
            };
            // A newer version makes the cached detail stale: drop it so nobody reads old comments.
            let json = serde_json::to_string(filled.as_ref().unwrap_or(card)).unwrap_or_default();
            conn.prepare_cached("UPDATE issue SET updated = ?1, card = ?2, detail = NULL WHERE rid = ?3")?.execute(params![card.updated_ms, json, rid])?;
            rid
        }
        None => conn.prepare_cached("INSERT INTO issue (key, updated, card) VALUES (?1, ?2, ?3) RETURNING rid")?
            .query_row(params![card.key, card.updated_ms, serde_json::to_string(card).unwrap_or_default()], |r| r.get(0))?,
    };
    index(conn, rid, card, Some(""))?;
    Ok(Write::Newer(rid))
}

/// Rewrites changed index entries. Pass `None` to keep the body of a retained detail.
fn index(conn: &Connection, rid: i64, card: &Card, body: Option<&str>) -> Result<()> {
    let key = format!("{} {}", card.key, card.key.replace('-', " "));
    let unchanged: bool = conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM issue_fts WHERE rowid = ?1 AND key = ?2 AND summary = ?3 AND (?4 IS NULL OR body = ?4))")?
        .query_row(params![rid, key, card.summary, body], |r| r.get(0))?;
    if !unchanged {
        let stored: Option<String> = if body.is_none() {
            conn.prepare_cached("SELECT body FROM issue_fts WHERE rowid = ?1")?.query_row([rid], |r| r.get(0)).optional()?
        } else {
            None
        };
        let body = body.or(stored.as_deref()).unwrap_or_default();
        conn.prepare_cached("DELETE FROM issue_fts WHERE rowid = ?1")?.execute([rid])?;
        conn.prepare_cached("INSERT INTO issue_fts (rowid, key, summary, body) VALUES (?1, ?2, ?3, ?4)")?.execute(params![rid, key, card.summary, body])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_base_folder_that_is_a_link_still_opens_and_one_below_it_does_not() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::create_dir_all(root.join("real")).unwrap();
        // The base (here the parent of the app's folder) is the user's: its link is followed.
        std::os::unix::fs::symlink(root.join("real"), root.join("base")).unwrap();
        open_private(&root.join("base").join("app").join("x.sqlite3")).unwrap();
        assert!(root.join("real").join("app").join("x.sqlite3").is_file());
        // Below the base, a link is refused before SQLite opens anything behind it.
        std::fs::create_dir_all(root.join("elsewhere")).unwrap();
        std::os::unix::fs::symlink(root.join("elsewhere"), root.join("real").join("app").join("acct")).unwrap();
        assert!(open_private(&root.join("base").join("app").join("acct").join("y.sqlite3")).is_err());
        assert!(!root.join("elsewhere").join("y.sqlite3").exists());
    }
    use crate::{model::Status, test_support};

    #[test]
    fn updates_from_several_connections_lose_none() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("kv.sqlite3");
        Store::open(&path).unwrap();
        let writers: Vec<_> = (0..4)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let s = Store::open(&path).unwrap();
                    for _ in 0..25 {
                        s.update("n", |n: &mut u32| *n += 1).unwrap();
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        assert_eq!(Store::open(&path).unwrap().get::<u32>("n"), Some(100));
    }

    #[test]
    fn batches_keep_order_and_follow_ids_without_borrowing_a_reused_key() {
        let mut s = Store::memory().unwrap();
        let mut moved = card("NEW-1", "newest", 20);
        moved.id = "123".into();
        let mut replacement = card("OLD-1", "replacement", 30);
        replacement.id = "456".into();
        let legacy = card("LEG-1", "legacy", 10);
        s.put_cards(&[moved.clone(), replacement.clone(), legacy.clone()]).unwrap();
        // Leftover versions of an id can exist in an old cache.
        let stale = Card { key: "ALT-1".into(), updated_ms: 19, ..moved.clone() };
        s.conn.execute("INSERT INTO issue (key, issue_id, updated, card) VALUES (?1, ?2, ?3, ?4)",
            params![stale.key, stale.id, stale.updated_ms, serde_json::to_string(&stale).unwrap()]).unwrap();

        assert_eq!(
            s.cards_for([("OLD-1", None), ("OLD-1", Some("123")), ("LEG-1", Some("999")), ("LEG-1", None), ("OLD-1", Some(""))]),
            [replacement, moved.clone(), legacy.clone()],
        );
        let mut cards = [
            Card { id: "789".into(), updated_ms: 5, ..legacy.clone() },
            Card { key: "OLD-1".into(), updated_ms: 15, ..moved.clone() },
            Card { id: "999".into(), ..card("OLD-1", "different", 1) },
            Card { updated_ms: 25, ..stale },
        ];
        let before = cards.clone();
        current(&s.conn, &mut cards);
        assert_eq!(cards, [legacy, moved, before[2].clone(), before[3].clone()]);
    }

    fn card(key: &str, summary: &str, updated: i64) -> Card {
        Card {
            summary: summary.into(),
            kind: test_support::issue_type("10001", "Story"),
            project_key: "PROD".into(),
            project_id: "10000".into(),
            project_name: "Produto".into(),
            updated_ms: updated,
            ..test_support::card(key)
        }
    }

    #[test]
    fn searches_keys_summaries_and_accents() {
        let mut s = Store::memory().unwrap();
        s.put_cards(&[card("PROD-12", "Integração com pagamento", 1), card("PROD-123", "Tela de login", 2)]).unwrap();
        for (query, expected) in [
            ("integracao", &["PROD-12"][..]),
            ("prod-12", &["PROD-12", "PROD-123"][..]),
            ("123", &["PROD-123"][..]),
            ("tela log", &["PROD-123"][..]),
        ] {
            let mut keys: Vec<_> = s.search(query, 10).into_iter().map(|c| c.key).collect();
            keys.sort();
            assert_eq!(keys, expected, "{query}");
        }
    }

    #[test]
    fn the_same_version_fills_in_ids_cached_without_them() {
        let mut s = Store::memory().unwrap();
        let mut old = card("PROD-7", "Antigo", 5);
        old.status.id.clear();
        old.kind.id.clear();
        old.project_id.clear();
        s.put_cards(&[old]).unwrap();
        // Seen as a subtask of another card: a partial copy, it only fills ids in.
        let mut renamed = card("PROD-7", "Outro título no mesmo instante", 5);
        renamed.status.name = "Outro nome".into();
        let mut parent = detail(card("PROD-9", "Pai", 1), "");
        parent.children = vec![renamed];
        s.put_detail(&parent).unwrap();
        let got = s.card("PROD-7").unwrap();
        assert_eq!((got.kind.id.as_str(), got.project_id.as_str(), got.summary.as_str()), ("10001", "10000", "Antigo"));
        assert!(got.status.id.is_empty(), "a status of another name isn't this one's id");
        parent.children = vec![card("PROD-7", "Cópia com status correspondente", 5)];
        s.put_detail(&parent).unwrap();
        let got = s.card("PROD-7").unwrap();
        assert_eq!((got.status.id.as_str(), got.status.name.as_str(), got.summary.as_str()), ("1", "To Do", "Antigo"));
    }

    #[test]
    fn a_reading_that_didnt_ask_for_the_flag_keeps_it_and_one_that_did_decides() {
        let mut s = Store::memory().unwrap();
        s.put_cards(&[Card { flagged: Some(true), ..card("PROD-3", "Travado", 5) }]).unwrap();
        // The same version, read before the site's flag field was known: it says nothing.
        s.put_cards(&[card("PROD-3", "Travado", 5)]).unwrap();
        assert_eq!(s.card("PROD-3").unwrap().flagged, Some(true));
        s.put_detail(&detail(card("PROD-3", "Travado", 5), "corpo")).unwrap();
        assert_eq!(s.card("PROD-3").unwrap().flagged, Some(true), "nor does a detail of it");
        assert_eq!(s.detail("PROD-3").unwrap().card.flagged, Some(true));
        // A reading that asked: the flag came off in Jira without a new version.
        s.put_cards(&[Card { flagged: Some(false), ..card("PROD-3", "Travado", 5) }]).unwrap();
        assert_eq!(s.card("PROD-3").unwrap().flagged, Some(false));
    }

    #[test]
    fn a_detail_cached_without_ids_gets_them_from_the_card() {
        let mut s = Store::memory().unwrap();
        s.put_cards(&[card("PROD-8", "Com ids", 5)]).unwrap();
        let mut bare = card("PROD-8", "Com ids", 5);
        bare.kind.id.clear();
        bare.status.id.clear();
        s.put_detail(&detail(bare, "corpo")).unwrap();
        let got = s.card("PROD-8").unwrap();
        assert_eq!((got.kind.id.as_str(), got.status.id.as_str()), ("10001", "1"), "the stored card keeps its ids");
        let d = s.detail("PROD-8").unwrap();
        assert_eq!(d.card, got);
        assert_eq!((d.description.as_str(), d.card.updated_ms), ("corpo", 5));
    }

    fn detail(c: Card, body: &str) -> Detail {
        Detail { description: body.into(), ..test_support::detail(c) }
    }

    #[test]
    fn a_later_search_for_children_replaces_stand_ins_under_a_newer_body() {
        let mut s = Store::memory().unwrap();
        let mut stored = detail(card("PROD-5", "Pai", 1), "");
        stored.children = vec![card("PROD-50", "Removido", 1), card("PROD-51", "Fica", 1)];
        stored.full_children = 2;
        s.put_detail(&stored).unwrap();
        // A newer body whose search failed: the stored children stand in.
        let mut partial = detail(card("PROD-5", "Pai", 20), "mais novo");
        partial.children_partial = true;
        partial.children_read_ms = 5;
        s.put_detail(&partial).unwrap();
        let kept = |s: &Store, read_ms| {
            let d = s.detail("PROD-5").unwrap();
            assert_eq!((d.description.as_str(), d.full_children, d.children_partial, d.children_read_ms), ("mais novo", 2, true, read_ms));
            assert_eq!(d.children.iter().map(|c| c.key.as_str()).collect::<Vec<_>>(), ["PROD-50", "PROD-51"]);
        };
        kept(&s, 5);
        // An older body whose search started before the failed one: no order, nothing changes.
        let mut whole = detail(card("PROD-5", "Pai", 10), "velho");
        whole.children = vec![card("PROD-51", "Fica", 1)];
        whole.full_children = 1;
        whole.children_read_ms = 3;
        s.put_detail(&whole).unwrap();
        kept(&s, 5);
        // A failed attempt with an older body still counts as the last search...
        let mut failed = detail(card("PROD-5", "Pai", 10), "velho");
        failed.children_partial = true;
        failed.children_read_ms = 9;
        s.put_detail(&failed).unwrap();
        // ...so a search that worked but started before it changes nothing either.
        whole.children_read_ms = 7;
        s.put_detail(&whole).unwrap();
        kept(&s, 9);
        // One whose search started after it and worked: what it found, under the newer body.
        whole.children_read_ms = 11;
        s.put_detail(&whole).unwrap();
        let got = s.detail("PROD-5").unwrap();
        assert_eq!(got.description, "mais novo");
        assert_eq!((got.full_children, got.children_partial, got.children_read_ms), (1, false, 11));
        assert_eq!(got.children.iter().map(|c| c.key.as_str()).collect::<Vec<_>>(), ["PROD-51"]);
    }

    #[test]
    fn parent_detail_returns_the_latest_copies_even_of_children_no_longer_listed() {
        let mut s = Store::memory().unwrap();
        s.put_cards(&[card("PROD-61", "Concluído em outra janela", 20)]).unwrap();
        let mut pai = detail(card("PROD-6", "Pai", 1), "");
        pai.children = vec![card("PROD-61", "Em andamento", 10)];
        pai.full_children = 1;
        let Stored { children: got, brought, .. } = s.put_detail(&pai).unwrap();
        assert_eq!(got.children.iter().map(|c| c.summary.as_str()).collect::<Vec<_>>(), ["Concluído em outra janela"]);
        // Even when it left the list (another window's later search): its newest copy.
        let mut later = detail(card("PROD-6", "Pai", 1), "");
        later.children_read_ms = 50;
        s.put_detail(&later).unwrap();
        assert_eq!(brought.iter().map(|c| (c.key.as_str(), c.summary.as_str())).collect::<Vec<_>>(), [("PROD-61", "Concluído em outra janela")]);
        let Stored { children: got, brought, .. } = s.put_detail(&pai).unwrap();
        assert!(got.children.is_empty());
        assert_eq!(brought.iter().map(|c| (c.key.as_str(), c.summary.as_str())).collect::<Vec<_>>(), [("PROD-61", "Concluído em outra janela")]);
    }

    #[test]
    fn the_issue_id_comes_from_any_reading() {
        let mut s = Store::memory().unwrap();
        s.put_cards(&[card("PROD-70", "Sem id", 20)]).unwrap();
        // An older copy (a subtask embedded in its parent) brings the id: kept, the rest isn't.
        let mut older = card("PROD-70", "Antigo", 0);
        older.id = "10070".into();
        let mut pai = detail(card("PROD-7", "Pai", 1), "");
        pai.children = vec![older];
        pai.children_partial = true;
        s.put_detail(&pai).unwrap();
        let got = s.card("PROD-70").unwrap();
        assert_eq!((got.id.as_str(), got.summary.as_str()), ("10070", "Sem id"));
        // A newer reading without it keeps it.
        s.put_cards(&[card("PROD-70", "Mais novo", 30)]).unwrap();
        assert_eq!(s.card("PROD-70").unwrap().id, "10070");
    }

    #[test]
    fn late_answers_never_move_a_card_back() {
        let mut s = Store::memory().unwrap();
        s.put_cards(&[card("PROD-1", "Novo título", 20)]).unwrap();
        s.put_cards(&[card("PROD-1", "Título antigo", 10)]).unwrap();
        assert_eq!(s.card("PROD-1").unwrap().summary, "Novo título");
        s.put_detail(&detail(card("PROD-1", "Título antigo", 10), "texto velho")).unwrap();
        assert!(s.detail("PROD-1").is_none(), "an older detail is dropped");
        assert!(s.search("velho", 10).is_empty());
    }

    #[test]
    fn a_newer_card_drops_the_stale_detail_and_its_indexed_text() {
        let mut s = Store::memory().unwrap();
        s.put_detail(&detail(card("PROD-2", "Pix", 10), "texto da descrição")).unwrap();
        assert_eq!(s.search("descrição", 10), [card("PROD-2", "Pix", 10)]);
        s.put_cards(&[card("PROD-2", "Pix", 11)]).unwrap();
        assert!(s.detail("PROD-2").is_none());
        assert!(s.search("descrição", 10).is_empty());
        assert_eq!(s.search("pix", 10), [card("PROD-2", "Pix", 11)]);
    }

    #[test]
    fn tied_full_readings_replace_the_card_but_keep_the_cached_body() {
        let mut s = Store::memory().unwrap();
        s.put_cards(&[card("PROD-3", "Primeira lista", 10)]).unwrap();
        let read = detail(card("PROD-3", "Do detalhe", 10), "corpo");
        s.put_detail(&read).unwrap();
        assert_eq!(s.card("PROD-3"), Some(read.card.clone()));

        // A list can read a renamed status even when Jira didn't bump the issue's version.
        let from_list = Card { status: Status { name: "Renomeado".into(), ..read.card.status.clone() }, ..read.card.clone() };
        s.put_cards(std::slice::from_ref(&from_list)).unwrap();
        assert_eq!(s.card("PROD-3"), Some(from_list.clone()));
        assert_eq!(s.detail("PROD-3"), Some(Detail { card: from_list, ..read }));
    }

    #[test]
    fn only_a_full_child_reading_replaces_a_tied_card() {
        let mut s = Store::memory().unwrap();
        let known = card("PROD-3", "Completo", 10);
        s.put_cards(std::slice::from_ref(&known)).unwrap();
        let mut parent = detail(card("PROD-4", "Pai", 1), "");
        for (name, full, child, expected) in [
            ("embedded subtask", 0, card("PROD-3", "Parcial", 10), known),
            ("child search", 1, card("PROD-3", "Da busca dos filhos", 10), card("PROD-3", "Da busca dos filhos", 10)),
        ] {
            parent.children = vec![child];
            parent.full_children = full;
            let stored = s.put_detail(&parent).unwrap();
            assert_eq!(s.card("PROD-3").as_ref(), Some(&expected), "{name}");
            assert_eq!(stored.brought, [expected], "{name}");
        }
    }

    #[test]
    fn a_detail_with_a_parent_only_a_list_read_newer_still_refreshes_its_children() {
        let mut s = Store::memory().unwrap();
        let newer = card("PROD-4", "Pai mais novo", 2);
        // The child known already, at an older version: the reading must update it, not just add.
        s.put_cards(&[newer.clone(), card("PROD-3", "Filho conhecido", 10)]).unwrap();
        let mut incoming = detail(card("PROD-4", "Pai", 1), "corpo antigo");
        let child = card("PROD-3", "Filho mais novo", 11);
        incoming.children = vec![child.clone()];
        incoming.full_children = 1;
        let stored = s.put_detail(&incoming).unwrap();
        assert_eq!(stored.card, newer, "the list's copy stands");
        assert_eq!(stored.brought, std::slice::from_ref(&child));
        assert_eq!(s.card("PROD-4"), Some(newer));
        assert_eq!(s.card("PROD-3"), Some(child));
        assert_eq!(s.detail("PROD-4"), None, "an older body isn't kept under a newer card");
    }

    #[test]
    fn a_detail_with_an_older_parent_still_refreshes_its_children() {
        let mut s = Store::memory().unwrap();
        let mut current = detail(card("PROD-4", "Pai mais novo", 2), "corpo novo");
        current.children = vec![card("PROD-3", "Filho original", 10)];
        current.full_children = 1;
        s.put_detail(&current).unwrap();

        let mut incoming = detail(card("PROD-4", "Pai", 1), "corpo antigo");
        let child = card("PROD-3", "Filho mais novo", 11);
        incoming.children = vec![child.clone()];
        incoming.full_children = 1;
        incoming.children_read_ms = 3;
        let stored = s.put_detail(&incoming).unwrap();
        assert_eq!(stored.card, current.card);
        assert_eq!(stored.brought, std::slice::from_ref(&child));
        assert_eq!(s.card("PROD-3"), Some(child.clone()));
        let expected = Detail { children: vec![child], children_read_ms: 3, ..current };
        assert_eq!(stored.children, expected);
        assert_eq!(s.detail("PROD-4"), Some(expected));
    }

    #[test]
    fn a_cached_parent_detail_reads_the_current_child_without_a_new_parent_reading() {
        let mut s = Store::memory().unwrap();
        let mut parent = detail(card("PROD-4", "Pai", 2), "");
        parent.children = vec![card("PROD-3", "Filho", 11)];
        parent.full_children = 1;
        s.put_detail(&parent).unwrap();
        assert_eq!(s.detail("PROD-4").as_ref(), Some(&parent));

        let newest = card("PROD-3", "Filho lido na lista", 11);
        s.put_cards(std::slice::from_ref(&newest)).unwrap();
        assert_eq!(s.detail("PROD-4"), Some(Detail { children: vec![newest], ..parent }));
    }

    #[test]
    fn a_failed_child_search_keeps_the_known_children_and_adds_new_subtasks_once() {
        let mut s = Store::memory().unwrap();
        let mut parent = detail(card("PROD-4", "Pai", 2), "");
        parent.children = vec![card("PROD-3", "Filho original", 10)];
        parent.full_children = 1;
        s.put_detail(&parent).unwrap();

        let known = card("PROD-3", "Renomeado na lista", 11);
        s.put_cards(std::slice::from_ref(&known)).unwrap();
        let new = card("PROD-30", "Subtarefa nova", 0);
        let mut failed = detail(card("PROD-4", "Pai", 3), "corpo novo");
        failed.children_partial = true;
        failed.children_read_ms = 3;
        failed.children = vec![new.clone(), new.clone()];
        let expected = Detail { children: vec![known.clone(), new], full_children: 1, ..failed.clone() };
        for name in ["first reading", "replay"] {
            let stored = s.put_detail(&failed).unwrap();
            assert_eq!(stored.card, expected.card, "{name}");
            assert_eq!(stored.children.children, expected.children, "{name}");
            assert_eq!((stored.children.full_children, stored.children.children_partial, stored.children.children_read_ms), (1, true, 3), "{name}");
            assert_eq!(s.detail("PROD-4").as_ref(), Some(&expected), "{name}");
            assert_eq!(s.card("PROD-3").as_ref(), Some(&known), "{name}");
        }
    }

    #[test]
    fn reading_a_legacy_detail_deduplicates_its_children_and_full_count() {
        let mut s = Store::memory().unwrap();
        let parent = detail(card("PROD-5", "Pai", 1), "corpo");
        let child = card("PROD-51", "Filho", 1);
        let partial = card("PROD-52", "Subtarefa embutida", 1);
        let legacy = Detail { children: vec![child.clone(), child.clone(), partial.clone()], full_children: 2, ..parent.clone() };
        s.put_cards(std::slice::from_ref(&parent.card)).unwrap();
        assert_eq!(s.conn.execute("UPDATE issue SET detail = ?1 WHERE key = ?2", params![serde_json::to_string(&legacy).unwrap(), parent.card.key]).unwrap(), 1);

        let expected = Detail { children: vec![child, partial], full_children: 1, ..parent };
        assert_eq!(s.detail("PROD-5"), Some(expected));
    }

    #[test]
    fn a_child_search_that_repeats_a_child_reads_back_once() {
        let mut s = Store::memory().unwrap();
        let child = card("PROD-51", "Filho", 1);
        let reading = Detail { children: vec![child.clone(), child.clone()], full_children: 2, ..detail(card("PROD-5", "Pai", 1), "corpo") };
        s.put_detail(&reading).unwrap();
        assert_eq!(s.detail("PROD-5"), Some(Detail { children: vec![child.clone()], full_children: 1, ..reading }));
        assert_eq!(s.card("PROD-51"), Some(child));
    }

    #[test]
    fn a_slower_older_list_request_never_replaces_a_newer_one() {
        let mut s = Store::memory().unwrap();
        let scope = |p: &'static str| move |_: Vec<String>| Some(vec![p.to_owned()]);
        assert_eq!(s.put_list("mine", "q", &[card("PROD-4", "Novo", 1)], 200, scope("NOVO")).unwrap(), (true, Some((1, vec!["NOVO".into()]))));
        let fetched = s.list("mine", "q").unwrap().1;
        assert_eq!(s.put_list("mine", "q", &[], 100, scope("VELHO")).unwrap(), (false, None));
        assert!(!s.put_list("mine", "q", &[], 200, scope("VELHO")).unwrap().0, "a tie isn't newer");
        assert_eq!(s.list("mine", "q"), Some((vec![card("PROD-4", "Novo", 1)], fetched)));
        assert_eq!(s.projects(), (1, vec!["NOVO".into()]), "a refused answer never rescopes");
        // Whatever the request's stamp, each accepted rescoping gets the next revision.
        assert_eq!(s.put_list("recent", "r", &[], 150, scope("OUTRO")).unwrap(), (true, Some((2, vec!["OUTRO".into()]))));
        assert_eq!(s.projects(), (2, vec!["OUTRO".into()]));
        assert!(s.list("mine", "other").is_none());
        let other = card("PROD-5", "Outra consulta", 2);
        s.put_list("mine", "other", std::slice::from_ref(&other), 50, |_| None).unwrap();
        let other_fetched = s.list("mine", "other").unwrap().1;
        assert_eq!(s.list("mine", "other"), Some((vec![other], other_fetched)));
        assert_eq!(s.list("mine", "q"), Some((vec![card("PROD-4", "Novo", 1)], fetched)));
    }

    #[test]
    fn a_list_s_answer_to_another_query_stands_in_only_without_its_own() {
        let mut s = Store::memory().unwrap();
        assert!(s.list_or_latest("sprint", "nova").is_none(), "never answered");
        let old = card("PROD-1", "Ordem antiga", 1);
        s.put_list("sprint", "velha", std::slice::from_ref(&old), 10, |_| None).unwrap();
        let (cards, at, exact) = s.list_or_latest("sprint", "nova").expect("the other query's answer");
        assert_eq!((cards, exact), (vec![old.clone()], false));
        assert_eq!(at, s.list("sprint", "velha").unwrap().1);
        let own = card("PROD-2", "Ordem nova", 2);
        s.put_list("sprint", "nova", std::slice::from_ref(&own), 20, |_| None).unwrap();
        // Another query answered later still loses to the list's own answer.
        let later = card("PROD-3", "Outra", 3);
        s.put_list("sprint", "outra", std::slice::from_ref(&later), 30, |_| None).unwrap();
        let (cards, at, exact) = s.list_or_latest("sprint", "nova").unwrap();
        assert_eq!((cards, exact), (vec![own], true));
        assert_eq!(at, s.list("sprint", "nova").unwrap().1);
        assert!(s.list_or_latest("mine", "nova").is_none(), "another list's answers never stand in");
    }

    #[test]
    fn a_project_scope_kept_in_any_order_reads_sorted() {
        let s = Store::memory().unwrap();
        s.set("projects", &(3, vec!["VUL", "ACC", "PROD"])).unwrap();
        assert_eq!(s.projects(), (3, vec!["ACC".into(), "PROD".into(), "VUL".into()]));
    }

    #[test]
    fn reads_a_project_scope_cached_before_revisions() {
        let s = Store::memory().unwrap();
        s.set("projects", &vec!["LEGADO"]).unwrap();
        assert_eq!(s.projects(), (0, vec!["LEGADO".into()]));
    }

    #[test]
    fn put_list_rolls_back_cards_index_and_snapshot_if_the_scope_write_fails() {
        let mut s = Store::memory().unwrap();
        let scope = |key: &'static str| move |_: Vec<String>| Some(vec![key.into()]);
        let old = card("PROD-4", "Original", 1);
        s.put_list("mine", "q", std::slice::from_ref(&old), 10, scope("PROD")).unwrap();
        let snapshot = s.list("mine", "q").unwrap();
        s.conn.execute_batch("
            CREATE TRIGGER reject_scope BEFORE UPDATE ON kv WHEN NEW.k = 'projects'
            BEGIN SELECT RAISE(ABORT, 'scope write failed'); END;
        ").unwrap();
        let updated = card("PROD-4", "Alterado", 2);
        let new = card("PAG-1", "Novo", 3);
        let cards = [updated.clone(), new.clone()];
        let err = s.put_list("mine", "q", &cards, 20, scope("PAG")).unwrap_err();
        assert!(err.to_string().contains("scope write failed"), "{err}");
        assert_eq!(s.list("mine", "q"), Some(snapshot));
        assert_eq!(s.projects(), (1, vec!["PROD".into()]));
        assert_eq!(s.card("PROD-4"), Some(old.clone()));
        assert_eq!(s.search("Original", 10), [old]);
        assert!(s.card("PAG-1").is_none());
        assert!(s.search("Alterado", 10).is_empty());

        s.conn.execute_batch("DROP TRIGGER reject_scope").unwrap();
        assert_eq!(s.put_list("mine", "q", &cards, 20, scope("PAG")).unwrap(), (true, Some((2, vec!["PAG".into()]))));
        assert_eq!(s.list("mine", "q").unwrap().0, cards);
        assert_eq!(s.search("Alterado", 10), [updated]);
        assert_eq!(s.search("Novo", 10), [new]);
    }

    #[test]
    fn a_partial_comment_read_keeps_the_stored_comments_and_a_complete_one_can_remove_them() {
        let c = card("PROD-5", "Pix", 10);
        let older = crate::model::Comment { body: "comentário antigo".into(), ..test_support::comment("1", 1) };
        let more_recent = crate::model::Comment { body: "comentário recente".into(), ..test_support::comment("2", 2) };
        let full = Detail { comments: vec![older, more_recent], comments_total: 2, ..detail(c.clone(), "") };
        for (name, shown, total, partial, kept, kept_total, kept_partial) in [
            ("incomplete", 1, 2, false, 2, 2, false),
            ("unstable", 1, 1, true, 2, 2, true),
            ("skipped", 0, 2, false, 2, 2, false),
            ("deleted", 0, 0, false, 0, 0, false),
        ] {
            let mut s = Store::memory().unwrap();
            s.put_detail(&full).unwrap();
            let reading = Detail { comments: full.comments[..shown].to_vec(), comments_total: total, comments_partial: partial, ..detail(c.clone(), "") };
            s.put_detail(&reading).unwrap();
            let got = s.detail(&c.key).unwrap();
            assert_eq!(got.comments, full.comments[..kept], "{name}");
            assert_eq!((got.comments_total, got.comments_partial), (kept_total, kept_partial), "{name}");
            assert_eq!(s.complete_comments(&c), (!kept_partial).then_some(got.comments), "{name}");
            assert!(s.complete_comments(&Card { updated_ms: c.updated_ms + 1, ..c.clone() }).is_none(), "{name}: an older version");
            assert_eq!(s.search("antigo", 10), if kept == 0 { vec![] } else { vec![c.clone()] }, "{name}");
        }
    }

    #[test]
    fn a_key_given_to_another_issue_drops_the_old_one() {
        let mut s = Store::memory().unwrap();
        let mut old = card("PROD-9", "Apagado", 10);
        old.id = "1".into();
        let mut parent = detail(old.clone(), "corpo antigo");
        parent.children = vec![card("PROD-90", "Filho", 10)];
        parent.full_children = 1;
        s.put_detail(&parent).unwrap();
        // The new issue's detail, read without its children: it inherits none of the old one's.
        let mut new = card("PROD-9", "Outro card", 50);
        new.id = "2".into();
        let mut read = detail(new, "");
        read.children_partial = true;
        let stored = s.put_detail(&read).unwrap();
        assert!(stored.children.children.is_empty(), "{:?}", stored.children.children);
        assert_eq!(s.card("PROD-9").map(|c| (c.id, c.summary)), Some(("2".into(), "Outro card".into())));
        assert!(s.card_by_id("1").is_none());
        assert!(s.detail("PROD-9").is_some_and(|d| d.children.is_empty()) && s.search("antigo", 5).is_empty());
        // A late reading of the old issue under the key changes nothing.
        s.put_cards(&[old]).unwrap();
        assert_eq!(s.card("PROD-9").map(|c| c.id).as_deref(), Some("2"));
    }

    #[test]
    fn a_late_reading_under_a_key_passed_on_drops_nobody() {
        let mut s = Store::memory().unwrap();
        let with = |key: &str, id: &str, updated: i64| {
            let mut c = card(key, id, updated);
            c.id = id.into();
            c
        };
        // A moved from X-1 to Y-1, then X-1 went to B.
        s.put_cards(&[with("X-1", "A", 10), with("Y-1", "A", 20), with("X-1", "B", 30)]).unwrap();
        s.put_cards(&[with("X-1", "A", 10)]).unwrap();
        assert_eq!(s.card_by_id("B").map(|c| c.key).as_deref(), Some("X-1"));
        assert_eq!(s.card_by_id("A").map(|c| c.key).as_deref(), Some("Y-1"));
        assert_eq!(s.card("X-1").map(|c| c.id).as_deref(), Some("B"));
    }

    #[test]
    fn a_stored_answer_keeps_its_issues_when_their_keys_pass_on() {
        let mut s = Store::memory().unwrap();
        let mut a = card("X-1", "A", 10);
        a.id = "A".into();
        s.put_list("mine", "q", &[a], 1, |_| None).unwrap();
        // A moved to Y-1, and X-1 went to B, read elsewhere (the MCP server, say).
        let mut moved = card("Y-1", "A", 20);
        moved.id = "A".into();
        let mut b = card("X-1", "B", 30);
        b.id = "B".into();
        s.put_cards(&[moved, b]).unwrap();
        let (cards, _) = s.list("mine", "q").unwrap();
        assert_eq!(cards.iter().map(|c| (c.key.as_str(), c.id.as_str())).collect::<Vec<_>>(), [("Y-1", "A")]);
    }

    #[test]
    fn a_moved_card_leaves_no_copy_under_its_old_key() {
        for new_version in [10, 20] {
            let mut s = Store::memory().unwrap();
            let old = Card { id: "7".into(), ..card("PROD-4", "Antes", 10) };
            let moved = Card { id: "7".into(), ..card("PAG-1", "Depois", new_version) };
            s.put_cards(&[old.clone(), moved.clone()]).unwrap();
            assert_eq!(s.card_by_id("7"), Some(moved.clone()));
            assert!(s.card_by_id("").is_none());
            assert!(s.card(&old.key).is_none());
            let old = Card { updated_ms: 9, ..old };
            s.put_cards(std::slice::from_ref(&old)).unwrap();
            assert_eq!(s.card_by_id("7"), Some(moved));
            assert!(s.card(&old.key).is_none());
        }
    }

    #[test]
    fn opening_v2_cache_rebuilds_fts_and_removes_obsolete_snapshots() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("cache.sqlite3");
        let old = Connection::open(&path).unwrap();
        old.execute_batch("
            CREATE TABLE issue (key TEXT PRIMARY KEY);
            INSERT INTO issue VALUES ('PROD-1');
            CREATE VIRTUAL TABLE issue_fts USING fts5(text);
            INSERT INTO issue_fts VALUES ('obsolete');
            CREATE TABLE list (name TEXT, jql TEXT, keys TEXT, fetched_ms INTEGER);
            INSERT INTO list VALUES ('mine', 'q', '[]', 200);
            PRAGMA user_version = 2;
        ").unwrap();
        drop(old);

        let mut s = Store::open(&path).unwrap();
        assert_eq!(s.conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0)).unwrap(), VERSION);
        assert!(s.card("PROD-1").is_none());
        assert!(s.search("obsolete", 10).is_empty());
        assert!(s.list("mine", "q").is_none());
        let new = card("PROD-2", "Novo", 10);
        s.put_detail(&detail(new.clone(), "descrição pesquisável")).unwrap();
        for query in ["PROD-2", "pesquisável"] {
            assert_eq!(s.search(query, 10), std::slice::from_ref(&new));
        }
        assert!(s.put_list("mine", "q", std::slice::from_ref(&new), 100, |_| None).unwrap().0);
        assert_eq!(s.list("mine", "q").unwrap().0, [new]);
    }

    #[cfg(unix)]
    #[test]
    fn open_private_refuses_a_linked_database_or_sidecar_without_touching_the_target() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        for suffix in ["", "-wal", "-shm"] {
            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path();
            let path = dir.join("state.sqlite3");
            let linked = dir.join(format!("state.sqlite3{suffix}"));
            let target = dir.join("sentinel");
            std::fs::write(&target, b"intact").unwrap();
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
            symlink(&target, &linked).unwrap();
            assert!(open_private(&path).is_err(), "{suffix:?}");
            assert_eq!(std::fs::read(&target).unwrap(), b"intact", "{suffix:?}");
            assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o644, "{suffix:?}");
            assert_eq!(std::fs::read_link(&linked).unwrap(), target);
            if !suffix.is_empty() {
                assert!(!path.exists(), "{suffix:?}");
            }
        }
    }

    #[test]
    fn a_cache_of_a_newer_schema_is_refused_not_dropped() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let path = dir.join("x.v3.sqlite3");
        let mut s = Store::open(&path).unwrap();
        s.put_cards(&[card("PROD-1", "Fica", 1)]).unwrap();
        s.conn.pragma_update(None, "user_version", VERSION + 1).unwrap();
        drop(s);
        let err = Store::open(&path).err().unwrap_or_default();
        assert!(err.contains("mais novo"), "{err}");
        let raw = Connection::open(&path).unwrap();
        let stored: String = raw.query_row("SELECT card FROM issue WHERE key = 'PROD-1'", [], |r| r.get(0)).unwrap();
        assert_eq!(serde_json::from_str::<Card>(&stored).unwrap(), card("PROD-1", "Fica", 1));
        assert_eq!(raw.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0)).unwrap(), VERSION + 1);
    }
}
