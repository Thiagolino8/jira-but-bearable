//! What each account keeps that Jira can't give back: the cards opened here and when, and (as
//! the inbox and the automations land) reading marks, triage, rules and their runs.
//!
//! One SQLite file per site and account, `<data dir>/jira-but-bearable/<slug>/state.sqlite3`,
//! owner-only, in WAL mode so the app, the MCP server and the background service share it.
//! Unlike the cache, it's never dropped: each schema change is a step that only adds, and a file
//! of a newer schema is refused (a newer binary is using it).
//!
//! Cards are known by Jira's issue id, which survives a move to another project (the key
//! doesn't). Visits imported from the caches before version 3, which didn't keep the id, stand
//! under their key until [`StateDb::resolve`] finds it.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};

use std::collections::HashMap;

use crate::inbox::{Frontier, Triage, TriageState};
use crate::model::Card;
use crate::{Config, Store, config};

pub struct StateDb {
    conn: Connection,
}

pub type Result<T> = rusqlite::Result<T>;

/// Each step brings the schema one version up; `user_version` counts the steps applied.
const STEPS: &[&str] = &["
CREATE TABLE visit (
    -- NULL while only the key is known (imported, see the module docs).
    issue_id TEXT UNIQUE,
    key TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    -- A new one (see `next_rev`) on each opening or finding: a reading of the row is still current
    -- while it holds (see `StateDb::missed`).
    rev INTEGER NOT NULL DEFAULT 0,
    -- Days Jira answered 404 for the card since it was last opened or found, and the last one.
    misses INTEGER NOT NULL DEFAULT 0,
    missed_ms INTEGER
);
CREATE UNIQUE INDEX visit_provisional ON visit (key) WHERE issue_id IS NULL;
-- Counters that only go up, whatever rows go: `rev` hands out the visits' revisions.
CREATE TABLE counter (name TEXT PRIMARY KEY, value INTEGER NOT NULL);
", "
-- The last reading of each card shown complete here: its version and the newest comment then.
CREATE TABLE read (
    issue_id TEXT PRIMARY KEY,
    version_ms INTEGER NOT NULL,
    last_comment_id TEXT NOT NULL,
    last_comment_ms INTEGER NOT NULL
);
-- The inbox's triage of each card (see `inbox::Triage`).
CREATE TABLE triage (
    issue_id TEXT PRIMARY KEY,
    state TEXT NOT NULL,
    until_ms INTEGER,
    at_version_ms INTEGER NOT NULL,
    set_ms INTEGER NOT NULL,
    had INTEGER NOT NULL
);
-- Requests to Jira per minute, shared by the app and the background service.
CREATE TABLE budget (window_ms INTEGER PRIMARY KEY, used INTEGER NOT NULL);
"];

/// Days (a day or more apart) Jira can answer 404 for a visit's card, with no opening or finding
/// in between, before the visit goes.
pub const MISSES: i64 = 3;

const DAY_MS: i64 = 86_400_000;

/// A revision never handed out before, even to a row deleted since. Call inside the write
/// transaction that uses it.
fn next_rev(tx: &Connection) -> Result<i64> {
    tx.query_row("INSERT INTO counter (name, value) VALUES ('rev', 1) ON CONFLICT (name) DO UPDATE SET value = value + 1 RETURNING value", [], |r| r.get(0))
}

/// How many visits the import brings over: the most recent.
const IMPORTED: i64 = 500;

/// Who spends the request budget: the inbox's readings and the executor may use all of it; the
/// rest (the watcher, a full reconciliation) never the last quarter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spender {
    Reserved,
    General,
}

const MINUTE_MS: i64 = 60_000;

/// The last reading of a card shown complete here.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Read {
    pub version_ms: i64,
    /// The newest comment it had (ms 0 and no id: none).
    pub frontier: Frontier,
}

/// A card opened here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visit {
    /// `None` while only the key is known.
    pub issue_id: Option<String>,
    /// The key it had when last opened (or when its id was found).
    pub key: String,
    pub at_ms: i64,
    /// The row's revision when read (see the `rev` column).
    pub rev: i64,
}

impl StateDb {
    /// The state of `cfg`'s site and verified account.
    pub fn path_for(cfg: &Config) -> std::result::Result<PathBuf, String> {
        let account = cfg.account_id().ok_or("a conta ainda não foi confirmada no Jira")?;
        Ok(config::data_dir().map_err(|e| e.to_string())?.join(cfg.cache_slug(account)).join("state.sqlite3"))
    }

    /// Opens (creating) the state at `path` (see [`crate::store::open_private`]). A new one
    /// imports the visits of the cache at `legacy`, if there is one.
    pub fn open(path: &Path, legacy: Option<&Path>) -> std::result::Result<Self, String> {
        if let Some(parent) = path.parent().and_then(Path::parent) {
            config::private_dir(parent).map_err(|e| e.to_string())?;
        }
        let conn = crate::store::open_private(path)?;
        // Nothing here can be read again from Jira: a write confirmed survives a power cut.
        conn.pragma_update(None, "synchronous", "FULL").map_err(|e| e.to_string())?;
        migrate(&conn, legacy)?;
        Ok(Self { conn })
    }

    pub fn open_for(cfg: &Config) -> std::result::Result<Self, String> {
        let legacy = Store::legacy_path_for(cfg).ok();
        Self::open(&Self::path_for(cfg)?, legacy.as_deref())
    }

    pub fn memory() -> std::result::Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
        migrate(&conn, None)?;
        Ok(Self { conn })
    }

    /// Records that issue `id` (now `key`) was opened at `at_ms`; with no id (a card cached before
    /// ids were kept), it stands under its key. The time never moves back: a later visit recorded
    /// first stays. One with an id takes over the visit its key had while the id was unknown.
    pub fn visit(&mut self, id: Option<&str>, key: &str, at_ms: i64) -> Result<()> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        match id.filter(|i| !i.is_empty()) {
            Some(id) => take_over(&tx, key, id, key, Some(at_ms))?,
            None => provisional(&tx, key, at_ms)?,
        }
        tx.commit()
    }

    /// The cards opened here, most recent first.
    pub fn visits(&self, limit: usize) -> Result<Vec<Visit>> {
        self.select("SELECT issue_id, key, at_ms, rev FROM visit ORDER BY at_ms DESC, rowid DESC LIMIT ?1", limit)
    }

    /// The visits whose card's id isn't known yet, most recent first.
    pub fn provisional(&self, limit: usize) -> Result<Vec<Visit>> {
        self.select("SELECT issue_id, key, at_ms, rev FROM visit WHERE issue_id IS NULL ORDER BY at_ms DESC, rowid DESC LIMIT ?1", limit)
    }

    fn select(&self, sql: &str, limit: usize) -> Result<Vec<Visit>> {
        let mut st = self.conn.prepare_cached(sql)?;
        st.query_map([limit as i64], |r| Ok(Visit { issue_id: r.get(0)?, key: r.get(1)?, at_ms: r.get(2)?, rev: r.get(3)? }))?.collect()
    }

    /// The visit standing under `old_key` belongs to issue `id`, whose key is now `key`: it
    /// becomes that issue's, joined with any visit the issue already had (the later one wins,
    /// keeping its place).
    pub fn resolve(&mut self, old_key: &str, id: &str, key: &str) -> Result<()> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        take_over(&tx, old_key, id, key, None)?;
        tx.commit()
    }

    /// Jira answered 404 at `now_ms` for `visit`'s card, as read before asking: deleted, or out
    /// of reach for now (permissions can come back). Counts once a day at most, and only while the
    /// row is as read: an opening or a finding since (another window's, too) bumps its revision
    /// and starts the count over. The visit goes on the [`MISSES`]th. Whether it went.
    pub fn missed(&mut self, visit: &Visit, now_ms: i64) -> Result<bool> {
        let (sql, by) = match &visit.issue_id {
            Some(id) => ("issue_id = ?1 AND rev = ?2", id),
            None => ("key = ?1 AND issue_id IS NULL AND rev = ?2", &visit.key),
        };
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(&format!("UPDATE visit SET misses = misses + 1, missed_ms = ?3 WHERE {sql} AND (missed_ms IS NULL OR missed_ms <= ?3 - ?4)"), params![by, visit.rev, now_ms, DAY_MS])?;
        let gone = tx.execute(&format!("DELETE FROM visit WHERE {sql} AND misses >= ?3"), params![by, visit.rev, MISSES])? > 0;
        tx.commit()?;
        Ok(gone)
    }

    /// Jira answered for issue `id` again: its misses start over.
    pub fn found(&mut self, id: &str) -> Result<()> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let rev = next_rev(&tx)?;
        tx.execute("UPDATE visit SET misses = 0, missed_ms = NULL, rev = ?2 WHERE issue_id = ?1", params![id, rev])?;
        tx.commit()
    }

    /// Issue `id` was shown complete at version `version_ms`, its newest comment `frontier`.
    /// Neither moves back: a reading of an older version recorded later changes nothing it has.
    pub fn mark_read(&mut self, id: &str, version_ms: i64, frontier: Option<&Frontier>) -> Result<()> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let had: Option<Read> = tx
            .query_row("SELECT version_ms, last_comment_id, last_comment_ms FROM read WHERE issue_id = ?1", [id], |r| Ok(Read { version_ms: r.get(0)?, frontier: Frontier { id: r.get(1)?, ms: r.get(2)? } }))
            .optional()?;
        let mut read = Read { version_ms, frontier: frontier.cloned().unwrap_or_default() };
        if let Some(had) = had {
            read.version_ms = read.version_ms.max(had.version_ms);
            // The newer frontier of the two (a reading with no comments has none).
            if !had.frontier.id.is_empty() && (read.frontier.id.is_empty() || read.frontier.before(had.frontier.ms, &had.frontier.id)) {
                read.frontier = had.frontier;
            }
        }
        tx.execute(
            "INSERT INTO read (issue_id, version_ms, last_comment_id, last_comment_ms) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (issue_id) DO UPDATE SET version_ms = excluded.version_ms, last_comment_id = excluded.last_comment_id, last_comment_ms = excluded.last_comment_ms",
            params![id, read.version_ms, read.frontier.id, read.frontier.ms],
        )?;
        tx.commit()
    }

    /// Every card's last reading, by issue id.
    pub fn reads(&self) -> Result<HashMap<String, Read>> {
        let mut st = self.conn.prepare_cached("SELECT issue_id, version_ms, last_comment_id, last_comment_ms FROM read")?;
        st.query_map([], |r| Ok((r.get(0)?, Read { version_ms: r.get(1)?, frontier: Frontier { id: r.get(2)?, ms: r.get(3)? } })))?.collect()
    }

    /// Triages issue `id` (`None`: takes its triage back).
    pub fn set_triage(&mut self, id: &str, triage: Option<&Triage>) -> Result<()> {
        match triage {
            None => self.conn.execute("DELETE FROM triage WHERE issue_id = ?1", [id]).map(drop),
            Some(t) => self
                .conn
                .execute(
                    "INSERT INTO triage (issue_id, state, until_ms, at_version_ms, set_ms, had) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT (issue_id) DO UPDATE SET state = excluded.state, until_ms = excluded.until_ms, at_version_ms = excluded.at_version_ms, set_ms = excluded.set_ms, had = excluded.had",
                    params![id, state_name(t.state), t.until_ms, t.at_version_ms, t.set_ms, t.had],
                )
                .map(drop),
        }
    }

    /// Leaves issue `id`'s triage with the signals `had` only if it's still `seen` (another window
    /// may have changed or taken it back meanwhile): whether it did.
    pub fn narrow_triage(&mut self, id: &str, seen: &Triage, had: u8) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE triage SET had = ?7 WHERE issue_id = ?1 AND state = ?2 AND until_ms IS ?3 AND at_version_ms = ?4 AND set_ms = ?5 AND had = ?6",
            params![id, state_name(seen.state), seen.until_ms, seen.at_version_ms, seen.set_ms, seen.had, had],
        )?;
        Ok(n > 0)
    }

    /// Takes one request from the minute's budget of `per_minute` at `now_ms`: `None` when taken,
    /// else the seconds until the next minute's.
    pub fn take_budget(&mut self, now_ms: i64, per_minute: u32, who: Spender) -> Result<Option<u64>> {
        let window = now_ms.div_euclid(MINUTE_MS) * MINUTE_MS;
        let cap = i64::from(match who {
            Spender::Reserved => per_minute,
            // At most three quarters, rounded down.
            Spender::General => per_minute * 3 / 4,
        });
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM budget WHERE window_ms < ?1", [window - MINUTE_MS])?;
        let used: i64 = tx.query_row("SELECT used FROM budget WHERE window_ms = ?1", [window], |r| r.get(0)).optional()?.unwrap_or(0);
        if used >= cap {
            tx.commit()?;
            return Ok(Some(((window + MINUTE_MS - now_ms + 999) / 1000).max(1) as u64));
        }
        tx.execute("INSERT INTO budget (window_ms, used) VALUES (?1, 1) ON CONFLICT (window_ms) DO UPDATE SET used = used + 1", [window])?;
        tx.commit()?;
        Ok(None)
    }

    /// Every card's triage, by issue id (a state this binary doesn't know is skipped).
    pub fn triages(&self) -> Result<HashMap<String, Triage>> {
        let mut st = self.conn.prepare_cached("SELECT issue_id, state, until_ms, at_version_ms, set_ms, had FROM triage")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?;
        let mut out = HashMap::new();
        for row in rows {
            let (id, state, until_ms, at_version_ms, set_ms, had) = row?;
            if let Some(state) = state_of(&state) {
                out.insert(id, Triage { state, until_ms, at_version_ms, set_ms, had });
            }
        }
        Ok(out)
    }

    /// Drops `visit` (a key that can't be one, say), as read: a visit recorded since has a later
    /// time and stays.
    pub fn forget(&self, visit: &Visit) -> Result<()> {
        match &visit.issue_id {
            Some(id) => self.conn.execute("DELETE FROM visit WHERE issue_id = ?1 AND at_ms = ?2", params![id, visit.at_ms]),
            None => self.conn.execute("DELETE FROM visit WHERE key = ?1 AND issue_id IS NULL AND at_ms = ?2", params![visit.key, visit.at_ms]),
        }
        .map(drop)
    }
}

fn state_name(s: TriageState) -> &'static str {
    match s {
        TriageState::Seen => "seen",
        TriageState::Snoozed => "snoozed",
        TriageState::Muted => "muted",
    }
}

fn state_of(s: &str) -> Option<TriageState> {
    [TriageState::Seen, TriageState::Snoozed, TriageState::Muted].into_iter().find(|t| state_name(*t) == s)
}

fn provisional(tx: &Connection, key: &str, at: i64) -> Result<()> {
    tx.execute(
        "INSERT INTO visit (issue_id, key, at_ms, rev) VALUES (NULL, ?1, ?2, ?3)
         ON CONFLICT (key) WHERE issue_id IS NULL DO UPDATE SET at_ms = max(at_ms, excluded.at_ms), rev = excluded.rev, misses = 0, missed_ms = NULL",
        params![key, at, next_rev(tx)?],
    )
    .map(drop)
}

/// Joins into one visit of issue `id` (now `key`) the one standing under `old_key` while the id
/// was unknown, the one the issue already had, and a new one at `fresh`. The latest wins: by time,
/// then by row (the later written); a new one is later than any row of its time only if it's
/// later in time. The winner keeps its row, and so its place among visits of the same
/// millisecond; a new one takes a new row, on top. The key follows the winner (`key`, for the one
/// under `old_key`, or for a new one).
fn take_over(tx: &Connection, old_key: &str, id: &str, key: &str, fresh: Option<i64>) -> Result<()> {
    let by_key: Option<(i64, i64)> = tx.query_row("SELECT at_ms, rowid FROM visit WHERE key = ?1 AND issue_id IS NULL", [old_key], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let by_id: Option<(i64, i64)> = tx.query_row("SELECT at_ms, rowid FROM visit WHERE issue_id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let best = by_key.map(|(at, row)| (at, row, true)).into_iter().chain(by_id.map(|(at, row)| (at, row, false))).max();
    let rows = [by_key, by_id].into_iter().flatten().map(|(_, row)| row);
    match best {
        Some((had, winner, keyed)) if fresh.is_none_or(|at| at <= had) => {
            for row in rows.filter(|r| *r != winner) {
                tx.execute("DELETE FROM visit WHERE rowid = ?1", [row])?;
            }
            // A new visit of the same millisecond doesn't move it, but its key is the latest seen.
            let take_key = keyed || fresh == Some(had);
            tx.execute(
                "UPDATE visit SET issue_id = ?1, key = CASE WHEN ?3 THEN ?2 ELSE key END, rev = ?5, misses = 0, missed_ms = NULL WHERE rowid = ?4",
                params![id, key, take_key, winner, next_rev(tx)?],
            )
            .map(drop)
        }
        _ => {
            let Some(at) = fresh else { return Ok(()) };
            for row in rows {
                tx.execute("DELETE FROM visit WHERE rowid = ?1", [row])?;
            }
            tx.execute("INSERT INTO visit (issue_id, key, at_ms, rev) VALUES (?1, ?2, ?3, ?4)", params![id, key, at, next_rev(tx)?]).map(drop)
        }
    }
}

/// Applies the steps missing, in one write transaction (the app and the MCP server opening it
/// together apply them once). The first also imports the legacy cache's visits.
fn migrate(conn: &Connection, legacy: Option<&Path>) -> std::result::Result<(), String> {
    let latest = STEPS.len() as i64;
    let newer = || format!("o estado desta conta é de um jbb mais novo (versão maior que {latest}); atualize o jbb");
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(|e| e.to_string())?;
    if version == latest {
        return Ok(());
    }
    if version > latest {
        return Err(newer());
    }
    conn.execute_batch("BEGIN IMMEDIATE").map_err(|e| e.to_string())?;
    let done = (|| -> std::result::Result<i64, String> {
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(|e| e.to_string())?;
        if version >= latest {
            return Ok(version);
        }
        for (i, step) in STEPS.iter().enumerate().skip(version as usize) {
            conn.execute_batch(step).map_err(|e| e.to_string())?;
            if i == 0
                && let Some(path) = legacy
            {
                import(conn, path)?;
            }
        }
        conn.pragma_update(None, "user_version", latest).map_err(|e| e.to_string())?;
        Ok(latest)
    })();
    conn.execute_batch(if done.is_ok() { "COMMIT" } else { "ROLLBACK" }).map_err(|e| e.to_string())?;
    match done {
        Ok(v) if v > latest => Err(newer()),
        Ok(_) => Ok(()),
        Err(e) => Err(e),
    }
}

/// Copies the most recent visits of the cache at `path` (from before version 3), oldest first, so
/// that among visits of the same millisecond the later one stays on top. Nothing when there's no
/// such file, or it never kept visits. Any other failure (the file busy, not ours) fails the
/// import and with it the migration, tried again on the next opening. The file is only read,
/// never changed.
fn import(conn: &Connection, path: &Path) -> std::result::Result<(), String> {
    let fail = |e: &dyn std::fmt::Display| format!("não deu para importar os cards abertos do cache antigo ({}): {e}", path.display());
    let dir = match copy_legacy(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(fail(&e)),
        Ok(dir) => dir,
    };
    let read = read_legacy(conn, &dir.join("legacy.sqlite3")).map_err(|e| fail(&e));
    let _ = std::fs::remove_dir_all(&dir);
    read
}

/// Copies the legacy cache at `path` and its WAL (commits not yet in the main file) into a
/// private folder of their own, read without following a link and never written: SQLite may
/// create or write `-wal` and `-shm` files even for a read-only connection. A checkpoint between
/// the two readings (the last old binary closing, say) moves commits from the WAL into the main
/// file already read: the pair is read again until neither file changed around it, and a cache
/// that never holds still fails the import, tried again on the next opening.
fn copy_legacy(path: &Path) -> std::io::Result<PathBuf> {
    use std::io::ErrorKind::NotFound;
    const TRIES: usize = 5;
    let named = |suffix: &str| {
        let mut p = path.as_os_str().to_owned();
        p.push(suffix);
        PathBuf::from(p)
    };
    let (main, wal) = (named(""), named("-wal"));
    let stamp = |p: &Path| match std::fs::symlink_metadata(p) {
        Ok(m) => Ok(Some((m.len(), m.modified()?))),
        Err(e) if e.kind() == NotFound => Ok(None),
        Err(e) => Err(e),
    };
    let stamps = || -> std::io::Result<_> { Ok((stamp(&main)?, stamp(&wal)?)) };
    let (bytes, wal_bytes) = 'read: {
        for _ in 0..TRIES {
            let before = stamps()?;
            let bytes = config::read_owned(&main)?;
            let wal_bytes = match config::read_owned(&wal) {
                Err(e) if e.kind() == NotFound => None,
                other => Some(other?),
            };
            if stamps()? == before {
                break 'read (bytes, wal_bytes);
            }
        }
        return Err(std::io::Error::other("o cache antigo mudou durante a cópia"));
    };
    // As resolved (no link on the way): SQLite opens the copy with `NOFOLLOW`.
    // One of its own per import, even two at once in this process.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = config::private_dir(&std::env::temp_dir().join(format!("jbb-import-{}-{}-{n}", std::process::id(), crate::time::now_ms())))?;
    let written = config::write_private(&dir.join("legacy.sqlite3"), &bytes).and_then(|()| match &wal_bytes {
        Some(w) => config::write_private(&dir.join("legacy.sqlite3-wal"), w),
        None => Ok(()),
    });
    if let Err(e) = written {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
    Ok(dir)
}

fn read_legacy(conn: &Connection, copy: &Path) -> Result<()> {
    let old = Connection::open_with_flags(copy, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
    let has_seen: bool = old.query_row("SELECT count(*) FROM pragma_table_info('issue') WHERE name = 'seen'", [], |r| r.get::<_, i64>(0))? > 0;
    if !has_seen {
        return Ok(());
    }
    let mut st = old.prepare("SELECT key, card, seen FROM issue WHERE seen IS NOT NULL ORDER BY seen DESC LIMIT ?1")?;
    let mut rows: Vec<(String, String, i64)> = st.query_map([IMPORTED], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).and_then(Iterator::collect)?;
    rows.reverse();
    for (key, card, seen) in rows {
        let id = serde_json::from_str::<Card>(&card).ok().map(|c| c.id).filter(|id| !id.is_empty());
        let at = to_ms(seen);
        match id {
            Some(id) => take_over(conn, &key, &id, &key, Some(at)),
            None => provisional(conn, &key, at),
        }
        ?;
    }
    Ok(())
}

/// The legacy cache stamped visits in microseconds; anything smaller is taken as already in
/// milliseconds, or in seconds.
fn to_ms(stamp: i64) -> i64 {
    match stamp {
        s if s >= 100_000_000_000_000 => s / 1000,
        s if s >= 100_000_000_000 => s,
        s => s * 1000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support;

    fn card(key: &str, id: &str) -> Card {
        Card { id: id.into(), ..test_support::card(key) }
    }

    const LEGACY_ISSUE: &str = "CREATE TABLE issue (key TEXT PRIMARY KEY, card TEXT, seen INTEGER);";

    fn plain(db: &StateDb, n: usize) -> Vec<(Option<String>, String, i64)> {
        db.visits(n).unwrap().into_iter().map(|v| (v.issue_id, v.key, v.at_ms)).collect()
    }

    fn keys(db: &StateDb) -> Vec<String> {
        db.visits(10).unwrap().into_iter().map(|v| v.key).collect()
    }

    #[test]
    fn a_reading_never_moves_back() {
        let mut db = StateDb::memory().unwrap();
        let f = |ms, id: &str| Frontier { ms, id: id.into() };
        db.mark_read("6", 20, Some(&f(100, "9"))).unwrap();
        db.mark_read("6", 10, Some(&f(100, "8"))).unwrap();
        assert_eq!(db.reads().unwrap()["6"], Read { version_ms: 20, frontier: f(100, "9") });
        db.mark_read("6", 30, None).unwrap();
        assert_eq!(db.reads().unwrap()["6"], Read { version_ms: 30, frontier: f(100, "9") }, "a reading with no comments keeps the frontier");
        db.mark_read("6", 30, Some(&f(100, "10"))).unwrap();
        assert_eq!(db.reads().unwrap()["6"].frontier, f(100, "10"));
    }

    #[test]
    fn the_budget_keeps_a_quarter_for_the_reserved_spenders() {
        let mut db = StateDb::memory().unwrap();
        let at = 120_000 + 30_000;
        for _ in 0..6 {
            assert_eq!(db.take_budget(at, 8, Spender::General).unwrap(), None);
        }
        assert_eq!(db.take_budget(at, 8, Spender::General).unwrap(), Some(30), "the general share is spent");
        assert_eq!(db.take_budget(at, 8, Spender::Reserved).unwrap(), None);
        assert_eq!(db.take_budget(at, 8, Spender::Reserved).unwrap(), None);
        assert_eq!(db.take_budget(at, 8, Spender::Reserved).unwrap(), Some(30));
        assert_eq!(db.take_budget(at + 30_000, 8, Spender::General).unwrap(), None, "a new minute");
    }

    #[test]
    fn a_triage_is_kept_and_taken_back() {
        let mut db = StateDb::memory().unwrap();
        let t = Triage { state: TriageState::Snoozed, until_ms: Some(5), at_version_ms: 3, set_ms: 4, had: 2 };
        db.set_triage("6", Some(&t)).unwrap();
        assert_eq!(db.triages().unwrap()["6"], t);
        db.set_triage("6", None).unwrap();
        assert!(db.triages().unwrap().is_empty());
    }

    #[test]
    fn two_handles_share_budget_and_reject_an_obsolete_triage_update() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("acct").join("state.sqlite3");
        let mut a = StateDb::open(&path, None).unwrap();
        let mut b = StateDb::open(&path, None).unwrap();
        for db in [&mut a, &mut b] {
            assert_eq!(db.take_budget(150_000, 4, Spender::General).unwrap(), None);
        }
        assert_eq!(a.take_budget(150_000, 4, Spender::General).unwrap(), None);
        assert_eq!(b.take_budget(150_000, 4, Spender::General).unwrap(), Some(30));
        assert_eq!(b.take_budget(150_000, 4, Spender::Reserved).unwrap(), None);
        assert_eq!(a.take_budget(150_000, 4, Spender::Reserved).unwrap(), Some(30));

        let triage = Triage { state: TriageState::Muted, until_ms: None, at_version_ms: 3, set_ms: 4, had: 3 };
        a.set_triage("6", Some(&triage)).unwrap();
        let read = b.triages().unwrap().remove("6").unwrap();
        assert_eq!(read, triage);
        let changed = Triage { set_ms: 5, ..triage };
        a.set_triage("6", Some(&changed)).unwrap();
        assert!(!b.narrow_triage("6", &read, 1).unwrap());
        assert_eq!(b.triages().unwrap()["6"], changed);
    }

    #[test]
    fn a_triage_is_narrowed_only_as_it_was_seen() {
        let mut db = StateDb::memory().unwrap();
        let t = Triage { state: TriageState::Muted, until_ms: None, at_version_ms: 3, set_ms: 4, had: 3 };
        // Taken back elsewhere: nothing comes back.
        assert!(!db.narrow_triage("6", &t, 1).unwrap());
        assert!(db.triages().unwrap().is_empty());
        db.set_triage("6", Some(&t)).unwrap();
        assert!(db.narrow_triage("6", &t, 1).unwrap());
        assert_eq!(db.triages().unwrap()["6"].had, 1);
        // Changed elsewhere since: it stands.
        let other = Triage { set_ms: 9, ..t.clone() };
        db.set_triage("6", Some(&other)).unwrap();
        assert!(!db.narrow_triage("6", &t, 0).unwrap());
        assert_eq!(db.triages().unwrap()["6"], other);
    }

    #[test]
    fn a_visit_never_moves_back_and_follows_the_card_across_keys() {
        let mut db = StateDb::memory().unwrap();
        db.visit(Some("6"), "PAG-6", 30).unwrap();
        db.visit(Some("7"), "PAG-7", 20).unwrap();
        db.visit(Some("6"), "PAG-6", 10).unwrap();
        assert_eq!(plain(&db, 10), [(Some("6".into()), "PAG-6".into(), 30), (Some("7".into()), "PAG-7".into(), 20)]);
        // Moved to another project: the same card, under its new key.
        db.visit(Some("7"), "OPS-1", 40).unwrap();
        let moved = [(Some("7".into()), "OPS-1".into(), 40), (Some("6".into()), "PAG-6".into(), 30)];
        assert_eq!(plain(&db, 10), moved);
        // A late write of an older visit under the old key changes neither key nor time.
        db.visit(Some("7"), "PAG-7", 35).unwrap();
        assert_eq!(plain(&db, 10), moved);
    }

    #[test]
    fn a_visit_known_by_key_is_taken_over_once_the_id_is_known() {
        let mut db = StateDb::memory().unwrap();
        db.visit(None, "PAG-1", 50).unwrap();
        db.visit(None, "PAG-2", 20).unwrap();
        assert_eq!(db.provisional(10).unwrap().into_iter().map(|v| v.key).collect::<Vec<_>>(), ["PAG-1", "PAG-2"]);
        // Opened again, now with its id: one visit, the later time.
        db.visit(Some("100"), "PAG-1", 30).unwrap();
        assert_eq!(plain(&db, 10), [(Some("100".into()), "PAG-1".into(), 50), (None, "PAG-2".into(), 20)]);
        // Found by its old key under a new one.
        db.resolve("PAG-2", "200", "OPS-9").unwrap();
        assert!(db.provisional(10).unwrap().is_empty());
        assert_eq!(keys(&db), ["PAG-1", "OPS-9"]);
        db.visit(None, "PAG-3", 60).unwrap();
        let read = db.provisional(1).unwrap().remove(0);
        db.forget(&read).unwrap();
        assert_eq!(keys(&db), ["PAG-1", "OPS-9"]);
        // Forgetting a visit read before another window opened the card again keeps the new one.
        let read = db.visits(1).unwrap().remove(0);
        db.visit(Some("100"), "PAG-1", 70).unwrap();
        db.forget(&read).unwrap();
        assert_eq!(keys(&db), ["PAG-1", "OPS-9"]);
    }

    #[test]
    fn a_new_state_imports_the_old_cache_visits_in_milliseconds() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let legacy = dir.join("old.sqlite3");
        let old = Connection::open(&legacy).unwrap();
        old.execute_batch(LEGACY_ISSUE).unwrap();
        let put = |key: &str, id: &str, seen: Option<i64>| {
            old.execute("INSERT INTO issue (key, card, seen) VALUES (?1, ?2, ?3)", params![key, serde_json::to_string(&card(key, id)).unwrap(), seen]).unwrap();
        };
        put("PAG-1", "100", Some(1_700_000_000_000_000));
        old.execute("INSERT INTO issue VALUES ('PAG-2', '{', 1700000001000000)", []).unwrap();
        // The same millisecond as PAG-2, a few microseconds later: on top of it.
        put("PAG-4", "", Some(1_700_000_001_000_400));
        put("PAG-3", "300", None);
        drop(old);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&legacy, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let path = dir.join("acct").join("state.sqlite3");
        let mut db = StateDb::open(&path, Some(&legacy)).unwrap();
        let first = vec![(None, "PAG-4".into(), 1_700_000_001_000), (None, "PAG-2".into(), 1_700_000_001_000), (Some("100".into()), "PAG-1".into(), 1_700_000_000_000)];
        assert_eq!(plain(&db, 10), first);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&legacy).unwrap().permissions().mode() & 0o777, 0o644, "the old file is only read");
        }
        db.resolve("PAG-4", "400", "PAG-4").unwrap();
        db.visit(Some("900"), "PAG-9", 1).unwrap();
        let expected = [
            (Some("400".into()), "PAG-4".into(), 1_700_000_001_000),
            (None, "PAG-2".into(), 1_700_000_001_000),
            (Some("100".into()), "PAG-1".into(), 1_700_000_000_000),
            (Some("900".into()), "PAG-9".into(), 1),
        ];
        assert_eq!(plain(&db, 10), expected);
        drop(db);
        Connection::open(&legacy).unwrap().execute("INSERT INTO issue VALUES ('PAG-8', '{}', 1700000002000000)", []).unwrap();
        let db = StateDb::open(&path, Some(&legacy)).unwrap();
        assert_eq!(plain(&db, 10), expected, "new visits in the legacy cache are not imported again");
    }

    #[test]
    fn a_future_state_schema_is_refused_with_its_visits_intact() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("acct").join("state.sqlite3");
        let mut db = StateDb::open(&path, None).unwrap();
        db.visit(Some("9"), "PAG-9", 1).unwrap();
        let future = STEPS.len() as i64 + 1;
        db.conn.pragma_update(None, "user_version", future).unwrap();
        drop(db);
        assert!(StateDb::open(&path, None).err().is_some_and(|e| e.contains("mais novo")));
        let db = StateDb { conn: Connection::open(&path).unwrap() };
        assert_eq!(db.conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0)).unwrap(), future);
        assert_eq!(plain(&db, 10), [(Some("9".into()), "PAG-9".into(), 1)]);
    }

    #[test]
    fn opens_v1_state_and_preserves_visits_and_the_revision_counter() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("acct").join("state.sqlite3");
        std::fs::create_dir(path.parent().unwrap()).unwrap();
        let v1 = Connection::open(&path).unwrap();
        v1.execute_batch("
            CREATE TABLE visit (
                issue_id TEXT UNIQUE, key TEXT NOT NULL, at_ms INTEGER NOT NULL,
                rev INTEGER NOT NULL DEFAULT 0, misses INTEGER NOT NULL DEFAULT 0, missed_ms INTEGER
            );
            CREATE UNIQUE INDEX visit_provisional ON visit (key) WHERE issue_id IS NULL;
            CREATE TABLE counter (name TEXT PRIMARY KEY, value INTEGER NOT NULL);
            INSERT INTO visit (issue_id, key, at_ms, rev) VALUES ('6', 'PAG-6', 40, 7), (NULL, 'PAG-7', 20, 8);
            INSERT INTO counter VALUES ('rev', 41);
            PRAGMA user_version = 1;
        ").unwrap();
        drop(v1);

        let mut db = StateDb::open(&path, None).unwrap();
        let visits = [
            Visit { issue_id: Some("6".into()), key: "PAG-6".into(), at_ms: 40, rev: 7 },
            Visit { issue_id: None, key: "PAG-7".into(), at_ms: 20, rev: 8 },
        ];
        assert_eq!(db.conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0)).unwrap(), STEPS.len() as i64);
        assert_eq!(db.visits(10).unwrap(), visits);
        db.visit(Some("6"), "OPS-1", 50).unwrap();
        assert_eq!(db.visits(10).unwrap(), [
            Visit { issue_id: Some("6".into()), key: "OPS-1".into(), at_ms: 50, rev: 42 },
            visits[1].clone(),
        ]);
        db.mark_read("6", 9, None).unwrap();
        assert_eq!(db.reads().unwrap()["6"], Read { version_ms: 9, frontier: Frontier::default() });
        let triage = Triage { state: TriageState::Muted, until_ms: None, at_version_ms: 9, set_ms: 10, had: 0 };
        db.set_triage("6", Some(&triage)).unwrap();
        assert_eq!(db.triages().unwrap()["6"], triage);
        assert_eq!(db.take_budget(150_000, 1, Spender::Reserved).unwrap(), None);
        assert_eq!(db.take_budget(150_000, 1, Spender::Reserved).unwrap(), Some(30));
    }

    #[test]
    fn an_old_cache_without_visits_imports_nothing_and_a_broken_one_waits() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let legacy = dir.join("old.sqlite3");
        Connection::open(&legacy).unwrap().execute_batch("CREATE TABLE issue (key TEXT);").unwrap();
        assert!(StateDb::open(&dir.join("a").join("state.sqlite3"), Some(&legacy)).unwrap().visits(5).unwrap().is_empty());
        // Not a database: the state isn't created, so the import is tried again next time.
        let junk = dir.join("junk.sqlite3");
        std::fs::write(&junk, b"isto nao e sqlite").unwrap();
        let path = dir.join("b").join("state.sqlite3");
        assert!(StateDb::open(&path, Some(&junk)).is_err());
        let raw = Connection::open(&path).unwrap();
        assert_eq!(raw.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        assert_eq!(raw.query_row("SELECT count(*) FROM sqlite_master WHERE name = 'visit'", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        drop(raw);
        std::fs::remove_file(&junk).unwrap();
        let repaired = Connection::open(&junk).unwrap();
        repaired.execute_batch(LEGACY_ISSUE).unwrap();
        repaired.execute("INSERT INTO issue VALUES ('PAG-2', '{}', 1700000000)", []).unwrap();
        drop(repaired);
        let db = StateDb::open(&path, Some(&junk)).unwrap();
        assert_eq!(plain(&db, 5), [(None, "PAG-2".into(), 1_700_000_000_000)]);
    }

    #[test]
    fn joining_two_visits_of_an_issue_keeps_the_later_one_s_place() {
        let mut db = StateDb::memory().unwrap();
        // Three visits of the same millisecond, the provisional one written last (on top).
        db.visit(Some("1"), "PAG-1", 50).unwrap();
        db.visit(Some("2"), "PAG-2", 50).unwrap();
        db.visit(None, "PAG-9", 50).unwrap();
        assert_eq!(keys(&db), ["PAG-9", "PAG-2", "PAG-1"]);
        // PAG-9 is issue 1, now PAG-1: one visit, still on top.
        db.resolve("PAG-9", "1", "PAG-1").unwrap();
        assert_eq!(keys(&db), ["PAG-1", "PAG-2"]);
        // An opening of the same millisecond moves nothing.
        db.visit(Some("2"), "PAG-2", 50).unwrap();
        assert_eq!(keys(&db), ["PAG-1", "PAG-2"]);
    }

    #[test]
    fn a_visit_goes_only_after_jira_misses_it_on_several_days() {
        const DAY: i64 = 86_400_000;
        let mut db = StateDb::memory().unwrap();
        db.visit(Some("1"), "PAG-1", 10).unwrap();
        let read = db.visits(1).unwrap().remove(0);
        for day in 1..MISSES {
            assert!(!db.missed(&read, day * DAY).unwrap());
            assert!(!db.missed(&read, day * DAY + 1).unwrap());
            assert_eq!(db.visits(10).unwrap(), std::slice::from_ref(&read));
        }
        assert!(db.missed(&read, MISSES * DAY).unwrap());
        assert!(!db.missed(&read, MISSES * DAY + 1).unwrap());
        assert!(db.visits(10).unwrap().is_empty());
        // Opened again meanwhile (permission back): a 404 read before it changes nothing.
        db.visit(Some("1"), "PAG-1", 20).unwrap();
        // The reopening took a new row (the old one, gone, had the highest revision): its revision
        // is still a new one.
        for day in 9..9 + MISSES {
            assert!(!db.missed(&read, day * DAY).unwrap(), "a reading from before the reopening");
        }
        assert_eq!(db.visits(1).unwrap()[0].at_ms, 20);
        // Found again: the count starts over, at the new revision.
        let read = db.visits(1).unwrap().remove(0);
        db.found("1").unwrap();
        assert!(!db.missed(&read, 20 * DAY).unwrap(), "a reading from before the finding");
        let read = db.visits(1).unwrap().remove(0);
        for day in 1..MISSES {
            assert!(!db.missed(&read, (30 + day) * DAY).unwrap());
        }
        assert!(db.missed(&read, 40 * DAY).unwrap());
        assert!(db.visits(5).unwrap().is_empty());
    }

    #[test]
    fn the_import_sees_commits_still_in_the_old_cache_wal_and_writes_nothing_there() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let legacy = dir.join("old.sqlite3");
        let old = Connection::open(&legacy).unwrap();
        old.execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;").unwrap();
        old.execute_batch(LEGACY_ISSUE).unwrap();
        old.execute("INSERT INTO issue VALUES ('PAG-5', ?1, 1700000000000000)", [serde_json::to_string(&card("PAG-5", "500")).unwrap()]).unwrap();
        // Every file beside the old cache (its database, WAL and -shm, anything left there), by
        // name, with its bytes. The new state goes in a folder of its own.
        let contents = || {
            let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap()).filter(|e| e.file_type().unwrap().is_file()).map(|e| (std::fs::read(e.path()).unwrap(), e.file_name().into_string().unwrap())).collect();
            files.sort_by(|a, b| a.1.cmp(&b.1));
            files
        };
        let before = contents();
        assert!(before.iter().any(|(bytes, n)| n.ends_with("-wal") && !bytes.is_empty()), "the commit waits in the WAL");
        let db = StateDb::open(&dir.join("acct").join("state.sqlite3"), Some(&legacy)).unwrap();
        assert_eq!(plain(&db, 10), [(Some("500".into()), "PAG-5".into(), 1_700_000_000_000)]);
        assert_eq!(contents(), before, "the old cache's files are untouched");
    }

    #[test]
    fn stamps_of_any_unit_become_milliseconds() {
        assert_eq!(to_ms(1_700_000_000_123_456), 1_700_000_000_123);
        assert_eq!(to_ms(1_700_000_000_123), 1_700_000_000_123);
        assert_eq!(to_ms(1_700_000_000), 1_700_000_000_000);
    }
}
