//! The inbox: which open cards ask for attention now, and why. Pure: the engine gathers what it
//! knows of each card ([`Facts`]), and this scores it, bands it, hides what was triaged and says
//! when to look again (a deadline passing changes the answer without any new data).

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::board::Board;
use crate::model::{Card, Category, Comment, Link, Side};
use crate::settings::Corrections;
use crate::time;

const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;

/// What each signal is worth, and where the bands start: `[inbox]` in `settings.toml`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Weights {
    /// A correction (type and bond), before its priority.
    pub correction: i32,
    pub highest: i32,
    pub high: i32,
    pub medium: i32,
    /// A new comment by someone else.
    pub comment: i32,
    /// On top of `comment`, when it mentions me.
    pub mention: i32,
    /// Per step of time in the column: 2×, 3× and 4× (or more) the median.
    pub column_step: i32,
    pub blocks: i32,
    pub flag: i32,
    pub reopened: i32,
    /// Due in 2 days; each day closer adds a third of the way to `overdue`.
    pub due: i32,
    pub overdue: i32,
    /// The sprint ends within 2 days and the card is still to do.
    pub sprint_end: i32,
    /// Changed since I last read it, with nothing more known yet.
    pub updated: i32,
    /// Where "Agora" starts, and how many cards it holds at most.
    pub now_at: i32,
    pub now_max: usize,
    /// Where "Em seguida" starts; below it, "Pode esperar".
    pub next_at: i32,
    /// Column names (case-insensitive) read as review: their fixed limit is 3 d, not 5 d.
    pub review_columns: Vec<String>,
    /// The working hours and days, local: "aguardando resposta" counts its hours by them.
    pub work_hours: WorkHours,
    pub work_days: WorkDays,
}

impl Default for Weights {
    fn default() -> Self {
        Self {
            correction: 30,
            highest: 30,
            high: 20,
            medium: 10,
            comment: 25,
            mention: 20,
            column_step: 10,
            blocks: 15,
            flag: 15,
            reopened: 20,
            due: 15,
            overdue: 30,
            sprint_end: 10,
            updated: 5,
            now_at: 40,
            now_max: 7,
            next_at: 10,
            review_columns: vec!["code review".into(), "review".into(), "revisão".into(), "em revisão".into()],
            work_hours: WorkHours::default(),
            work_days: WorkDays::default(),
        }
    }
}

/// The working hours of a day, local, in minutes since midnight: `"09:00-18:00"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct WorkHours {
    pub start_min: i64,
    pub end_min: i64,
}

impl Default for WorkHours {
    fn default() -> Self {
        Self { start_min: 9 * 60, end_min: 18 * 60 }
    }
}

impl TryFrom<String> for WorkHours {
    type Error = String;

    fn try_from(s: String) -> Result<Self, String> {
        let minute = |t: &str| {
            let (h, m) = t.trim().split_once(':')?;
            let (h, m) = (h.parse::<i64>().ok()?, m.parse::<i64>().ok()?);
            ((0..=24).contains(&h) && (0..60).contains(&m) && h * 60 + m <= 24 * 60).then_some(h * 60 + m)
        };
        let bad = || format!("horário “{s}” inválido: use \"09:00-18:00\"");
        let (a, b) = s.split_once('-').ok_or_else(bad)?;
        let (start_min, end_min) = (minute(a).ok_or_else(bad)?, minute(b).ok_or_else(bad)?);
        if start_min >= end_min {
            return Err(bad());
        }
        Ok(Self { start_min, end_min })
    }
}

/// The working days of a week, Monday first: `"seg-sex"`, or a list (`"seg,qua,sex"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct WorkDays(pub [bool; 7]);

impl Default for WorkDays {
    fn default() -> Self {
        Self([true, true, true, true, true, false, false])
    }
}

impl TryFrom<String> for WorkDays {
    type Error = String;

    fn try_from(s: String) -> Result<Self, String> {
        const NAMES: [&str; 7] = ["seg", "ter", "qua", "qui", "sex", "sab", "dom"];
        let bad = || format!("dias “{s}” inválidos: use \"seg-sex\" ou \"seg,qua,sex\"");
        let day = |t: &str| {
            let t = t.trim().to_lowercase().replace('á', "a");
            NAMES.iter().position(|n| *n == t)
        };
        let mut days = [false; 7];
        for part in s.split(',') {
            match part.split_once('-') {
                Some((a, b)) => {
                    let (a, b) = (day(a).ok_or_else(bad)?, day(b).ok_or_else(bad)?);
                    // A range may go past Sunday ("sex-seg").
                    let mut d = a;
                    loop {
                        days[d] = true;
                        if d == b {
                            break;
                        }
                        d = (d + 1) % 7;
                    }
                }
                None => days[day(part).ok_or_else(bad)?] = true,
            }
        }
        Ok(Self(days))
    }
}

/// How long my comment waits for an answer, in working time, before the card is "aguardando".
const WAIT_MS: i64 = 4 * HOUR_MS;

impl Weights {
    /// When `need_ms` of working time have passed since `from_ms`, local (none: no working day).
    pub fn work_after(&self, from_ms: i64, need_ms: i64, tz: &Zone) -> Option<i64> {
        let mut left = need_ms;
        let first = tz.day(from_ms);
        // A year of weeks is plenty for any hours (a day off is a day off).
        for day in first..first + 400 {
            // 1970-01-01 was a Thursday: day 4 is a Monday.
            if self.work_days.0[(day - 4).rem_euclid(7) as usize] {
                let start = tz.at_minute(day, self.work_hours.start_min).max(from_ms);
                let end = tz.at_minute(day, self.work_hours.end_min);
                if end > start {
                    if end - start >= left {
                        return Some(start + left);
                    }
                    left -= end - start;
                }
            }
        }
        None
    }

    /// The time in a column past which a card counts as slow when the column has too few cards
    /// to tell a median: 5 d in progress, 3 d in a review column, none otherwise.
    pub fn fixed_limit(&self, column: &str, category: Category) -> Option<i64> {
        let column = column.trim().to_lowercase();
        if self.review_columns.iter().any(|c| c.trim().to_lowercase() == column) {
            Some(3 * DAY_MS)
        } else if category == Category::InProgress {
            Some(5 * DAY_MS)
        } else {
            None
        }
    }
}

/// A new comment by someone else, the newest one read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewComment {
    pub author: String,
    pub at_ms: i64,
    /// The newest of the new comments read that mentions me, if any (another than the newest,
    /// maybe).
    #[serde(default)]
    pub mention: Option<Mention>,
}

/// Who mentioned me, and when.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mention {
    pub author: String,
    pub at_ms: i64,
}

/// My comment that waits for an answer: the card's newest, by me, asking (a `?`) or mentioning
/// someone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asked {
    pub at_ms: i64,
    /// The first one it mentions (not me), by name.
    pub to: Option<String>,
}

/// The words a Markdown comment shows, without URLs: a link keeps its text, not where it goes,
/// and a link whose text is a URL (as Jira writes a pasted one) goes whole.
fn shown(md: &str) -> String {
    let mut text = String::new();
    let mut rest = md;
    while let Some(i) = rest.find("](") {
        text.push_str(&rest[..=i]);
        // The destination ends at its `)`, past any balanced pair inside it (`…/Guia_(Pix)?x`).
        let target = &rest[i + 2..];
        let mut depth = 0usize;
        let end = target.char_indices().find(|&(_, ch)| match ch {
            '(' => {
                depth += 1;
                false
            }
            ')' if depth == 0 => true,
            ')' => {
                depth -= 1;
                false
            }
            _ => false,
        });
        rest = end.map_or("", |(j, _)| &target[j + 1..]);
    }
    text.push_str(rest);
    // A URL goes whole, balanced parentheses included; it ends where what encloses it
    // (`<…>`, `[…]`, `(…)`, `` `…` ``, quotes) closes, and what comes before or after it stays.
    let word = |w: &str| {
        let Some(at) = w.find("://") else { return w.to_owned() };
        let start = w[..at]
            .char_indices()
            .rev()
            .find(|&(_, ch)| !(ch.is_ascii_alphanumeric() || matches!(ch, '+' | '.' | '-')))
            .map_or(0, |(i, ch)| i + ch.len_utf8());
        // A single quote is part of a URL, unless one opens it: then its pair closes it.
        let quote = match w[..start].chars().next_back() {
            Some('\'') => Some('\''),
            Some('‘') => Some('’'),
            _ => None,
        };
        let mut depth = 0usize;
        let end = w[start..]
            .char_indices()
            .find(|&(_, ch)| match ch {
                '(' => {
                    depth += 1;
                    false
                }
                ')' if depth > 0 => {
                    depth -= 1;
                    false
                }
                ')' | '>' | ']' | '`' | '"' | '”' | '»' => true,
                _ => Some(ch) == quote,
            })
            .map_or(w.len(), |(j, _)| start + j);
        format!("{}{}", &w[..start], &w[end..])
    };
    text.split_whitespace().map(word).collect::<Vec<_>>().join(" ")
}

/// What `newest`, a card's newest comment, asks of others, if it's mine and asks anything: a
/// question mark (not one of a link's) or someone else mentioned.
pub fn asked(newest: &Comment, me: &str) -> Option<Asked> {
    if newest.author.as_ref().is_none_or(|a| a.account_id != me) {
        return None;
    }
    let question = shown(&newest.body).contains('?');
    let mut others = newest.mentions.iter().enumerate().filter(|(_, id)| *id != me);
    let first = others.next();
    if first.is_none() && !question {
        return None;
    }
    let to = first.and_then(|(i, _)| newest.mention_names.get(i)).filter(|n| !n.is_empty()).cloned();
    Some(Asked { at_ms: newest.created_ms, to })
}

/// How long the card has been in its column, against the column's median (or fixed limit).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnTime {
    pub column: String,
    pub since_ms: i64,
    /// The column's median; with `limit`, the fixed limit instead (the column had too few cards).
    pub median_ms: i64,
    /// `median_ms` is a fixed limit: the signal starts at it, not at twice it.
    #[serde(default)]
    pub limit: bool,
    /// The status ids the column maps (a move among them stays in it).
    #[serde(default)]
    pub statuses: Vec<String>,
    /// A board's column: the board's filter may leave out a card changed since (another
    /// assignee, a label gone), until a reading confirms the change.
    #[serde(default)]
    pub board: bool,
}

impl ColumnTime {
    /// The time each step counts by: the median, or half the fixed limit (so the first step,
    /// twice it, is the limit).
    fn unit(&self) -> i64 {
        if self.limit { self.median_ms / 2 } else { self.median_ms }
    }
}

/// Everything the inbox knows of a card besides the card itself.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    /// The open parents it's a correction of, by key.
    pub corrects: Vec<String>,
    pub comment: Option<NewComment>,
    /// The new comments weren't all read yet (budget, or a list that kept changing).
    pub comments_partial: bool,
    pub column: Option<ColumnTime>,
    /// The cards not done it blocks, by key.
    pub blocks: Vec<String>,
    pub flagged: bool,
    /// When it last left a done status, if it did.
    pub reopened_ms: Option<i64>,
    /// The due date, as days since 1970-01-01 (a calendar date, no zone).
    pub due_day: Option<i64>,
    /// When its active sprint ends.
    pub sprint_end_ms: Option<i64>,
    /// Changed since I last read it, and nothing else tells what changed.
    pub updated_after_read: bool,
    /// My comment, its newest, waiting for an answer (counted from 4 working hours on).
    #[serde(default)]
    pub asked: Option<Asked>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Signal {
    Correction,
    Comment,
    Mention,
    Column,
    Blocks,
    Flag,
    Reopened,
    Due,
    SprintEnd,
    Updated,
    /// Worth no points: it sends the card to "Aguardando resposta".
    Waiting,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reason {
    pub signal: Signal,
    pub points: i32,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scored {
    pub points: i32,
    /// Strongest first.
    pub reasons: Vec<Reason>,
}

impl Scored {
    pub fn has(&self, signal: Signal) -> bool {
        self.reasons.iter().any(|r| r.signal == signal)
    }
}

/// The priority's rank, highest first: 0 Highest, 1 High, 2 Medium, 3 Low, 4 Lowest, 5 none or
/// unknown. By name (English or Portuguese) or, failing that, by Jira's default ids.
pub fn priority_rank(card: &Card) -> u8 {
    // A known name first (a site may have renamed them over the default ids), then the id.
    let name = card.priority.as_deref().unwrap_or_default().to_lowercase();
    match name.as_str() {
        "highest" | "mais alta" | "altíssima" | "crítica" | "critical" | "blocker" => 0,
        "high" | "alta" => 1,
        "medium" | "média" | "media" => 2,
        "low" | "baixa" | "minor" => 3,
        "lowest" | "mais baixa" | "trivial" => 4,
        _ => match card.priority_id.as_str() {
            "1" => 0,
            "2" => 1,
            "3" => 2,
            "4" => 3,
            "5" => 4,
            _ => 5,
        },
    }
}

/// The account's time zone: the days of due dates and sprints, and "9h", count by it (its
/// offset at each moment, summer time included).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Zone(jiff::tz::TimeZone);

impl Default for Zone {
    fn default() -> Self {
        Self(jiff::tz::TimeZone::UTC)
    }
}

impl Zone {
    /// By its IANA name (as the Jira profile tells it), if the system knows it.
    pub fn named(name: &str) -> Option<Self> {
        jiff::tz::TimeZone::get(name).ok().map(Self)
    }

    /// The computer's own.
    pub fn system() -> Self {
        Self(jiff::tz::TimeZone::system())
    }

    /// A fixed offset from UTC, in seconds.
    pub fn fixed(secs: i32) -> Self {
        Self(jiff::tz::TimeZone::fixed(jiff::tz::Offset::from_seconds(secs).unwrap_or(jiff::tz::Offset::UTC)))
    }

    /// The local calendar day of `ms` (days since 1970-01-01).
    pub fn day(&self, ms: i64) -> i64 {
        let offset = jiff::Timestamp::from_millisecond(ms).map_or(0, |t| i64::from(self.0.to_offset(t).seconds()));
        (ms + offset * 1000).div_euclid(DAY_MS)
    }

    /// When local `hour` of `day` comes, in Unix ms (an hour skipped by summer time: the one
    /// after it).
    pub fn at(&self, day: i64, hour: i64) -> i64 {
        self.at_minute(day, hour * 60)
    }

    /// When local `minute` (since midnight) of `day` comes, in Unix ms (as [`Zone::at`]).
    pub fn at_minute(&self, day: i64, minute: i64) -> i64 {
        let wall = day * DAY_MS + minute * 60_000;
        jiff::Timestamp::from_millisecond(wall)
            .map(|t| jiff::tz::TimeZone::UTC.to_datetime(t))
            .and_then(|dt| self.0.to_ambiguous_timestamp(dt).compatible())
            .map_or(wall, |t| t.as_millisecond())
    }
}

/// "agora", "há 5 min", "há 2 h", "ontem", "há 3 d", "em 12 mar".
fn ago(at_ms: i64, now_ms: i64) -> String {
    match time::relative(at_ms.div_euclid(1000), now_ms.div_euclid(1000)) {
        r if r == "agora" || r == "ontem" => r,
        r if r.ends_with(" min") || r.ends_with(" h") || r.ends_with(" d") => format!("há {r}"),
        r => format!("em {r}"),
    }
}

/// "hoje", "amanhã", "em 2 d".
fn ahead(days: i64) -> String {
    match days {
        0 => "hoje".into(),
        1 => "amanhã".into(),
        d => format!("em {d} d"),
    }
}

fn days_label(ms: i64) -> String {
    let days = ms / DAY_MS;
    if days >= 1 { format!("{days} d") } else { format!("{} h", (ms / HOUR_MS).max(1)) }
}

/// What `card` is worth now, and why.
pub fn score(card: &Card, f: &Facts, w: &Weights, now_ms: i64, tz: &Zone) -> Scored {
    let mut reasons = Vec::new();
    let mut add = |signal, points: i32, text: String| {
        if points > 0 {
            reasons.push(Reason { signal, points, text });
        }
    };
    if let Some(parent) = f.corrects.first() {
        let rank = priority_rank(card);
        let extra = [w.highest, w.high, w.medium].get(usize::from(rank)).copied().unwrap_or(0);
        let mut text = format!("Correção de {parent}");
        if f.corrects.len() > 1 {
            text.push_str(&format!(" e mais {}", f.corrects.len() - 1));
        }
        if rank < 3
            && let Some(p) = &card.priority
        {
            text.push_str(&format!(" · {p}"));
        }
        add(Signal::Correction, w.correction + extra, text);
    }
    if let Some(c) = &f.comment {
        let text = if c.author.is_empty() { "Comentários novos (leitura parcial)".to_owned() } else { format!("{} comentou {}", first_name(&c.author), ago(c.at_ms, now_ms)) };
        add(Signal::Comment, w.comment, text);
        if let Some(m) = &c.mention {
            add(Signal::Mention, w.mention, format!("{} te mencionou", first_name(&m.author)));
        }
    }
    if let Some(col) = &f.column
        && col.unit() > 0
    {
        let spent = (now_ms - col.since_ms).max(0);
        let times = spent / col.unit();
        if times >= 2 {
            let steps = (times - 1).min(3) as i32;
            let why = if col.limit { format!("limite de {}", days_label(col.median_ms)) } else { format!("{times}× a mediana") };
            add(Signal::Column, w.column_step * steps, format!("{} em {} ({why})", days_label(spent), col.column));
        }
    }
    if let Some(first) = f.blocks.first() {
        let more = if f.blocks.len() > 1 { format!(" e mais {}", f.blocks.len() - 1) } else { String::new() };
        add(Signal::Blocks, w.blocks, format!("Bloqueia {first}{more}"));
    }
    if f.flagged {
        add(Signal::Flag, w.flag, "Com impedimento".into());
    }
    if let Some(at) = f.reopened_ms
        && now_ms - at < 7 * DAY_MS
        && at <= now_ms
    {
        add(Signal::Reopened, w.reopened, format!("Reaberto {}", ago(at, now_ms)));
    }
    if let Some(due) = f.due_day {
        let left = due - tz.day(now_ms);
        if left < 0 {
            let late = -left;
            add(Signal::Due, w.overdue, if late == 1 { "Venceu ontem".into() } else { format!("Venceu há {late} d") });
        } else if left <= 2 {
            let points = w.due + (w.overdue - w.due) * (2 - left as i32) / 3;
            add(Signal::Due, points, format!("Vence {}", ahead(left)));
        }
    }
    if let Some(end) = f.sprint_end_ms
        && card.status.category == Category::ToDo
        && end > now_ms
        && end - now_ms <= 2 * DAY_MS
    {
        let left = tz.day(end) - tz.day(now_ms);
        add(Signal::SprintEnd, w.sprint_end, format!("Sprint acaba {}", ahead(left)));
    }
    // With a new comment too: until the whole detail is shown, the rest of the change is unseen.
    if f.updated_after_read {
        add(Signal::Updated, w.updated, "Atualizado depois da sua leitura".into());
    }
    if let Some(a) = &f.asked
        && w.work_after(a.at_ms, WAIT_MS, tz).is_some_and(|t| now_ms >= t)
    {
        let since = ago(a.at_ms, now_ms);
        let text = match &a.to {
            Some(name) => format!("Aguardando {} {since}", first_name(name)),
            None => format!("Aguardando resposta {since}"),
        };
        reasons.push(Reason { signal: Signal::Waiting, points: 0, text });
    }
    reasons.sort_by_key(|r| std::cmp::Reverse(r.points));
    Scored { points: reasons.iter().map(|r| r.points).sum(), reasons }
}

fn first_name(name: &str) -> &str {
    name.split_whitespace().next().unwrap_or(name)
}

/// The moments after `now_ms` at which `card`'s score changes with no new data: my question's
/// working hours running out, the column crossing 2×, 3× and 4× its median, the reopening leaving its 7 days, the sprint's last two
/// days, and the local midnights the due date counts by (the next one is enough: each day is
/// recounted then).
pub fn turns(card: &Card, f: &Facts, w: &Weights, now_ms: i64, tz: &Zone) -> Vec<i64> {
    let mut out = vec![tz.at(tz.day(now_ms) + 1, 0)];
    out.extend(f.asked.as_ref().and_then(|a| w.work_after(a.at_ms, WAIT_MS, tz)));
    if let Some(col) = &f.column
        && col.unit() > 0
    {
        out.extend((2..=4).map(|k| col.since_ms + k * col.unit()));
    }
    out.extend(f.reopened_ms.map(|at| at + 7 * DAY_MS));
    if card.status.category == Category::ToDo
        && let Some(end) = f.sprint_end_ms
    {
        out.extend([end - 2 * DAY_MS, end]);
    }
    out.retain(|&t| t > now_ms);
    out
}

/// What a search tells of a card for the inbox.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Gathered {
    pub card: Card,
    pub links: Vec<Link>,
    /// Its subtasks as the issue embeds them (partial cards).
    pub subtasks: Vec<Card>,
    /// The due date, as days since 1970-01-01.
    pub due_day: Option<i64>,
    pub flagged: bool,
    /// When its active sprint ends.
    pub sprint_end_ms: Option<i64>,
    /// Its status changes, oldest first, when the search carried its whole history.
    pub changes: Option<Vec<StatusChange>>,
}

/// A card of the inbox as the engine read it: what doesn't depend on my readings, and the
/// comments it read past the one I had read then.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub card: Card,
    pub facts: Facts,
    /// Comments read past my reading's frontier (any order).
    pub found: Vec<Comment>,
    /// The comments since my reading weren't all read.
    pub partial: bool,
}

impl Row {
    /// The facts with my reading `read` (none: never shown complete here) by `me`: the new
    /// comments past it (all, if the reading stopped midway: the signal stays, unnamed), or a
    /// change since it.
    pub fn facts(&self, read: Option<&crate::state_db::Read>, me: &str) -> Facts {
        let mut f = self.facts.clone();
        let Some(read) = read else { return f };
        if self.card.updated_ms <= read.version_ms {
            return f;
        }
        f.comment = new_comment(&self.found, &read.frontier, me);
        if self.partial {
            f.comments_partial = true;
            f.comment.get_or_insert(NewComment { author: String::new(), at_ms: self.card.updated_ms, mention: None });
        }
        f.updated_after_read = true;
        f
    }
}

/// My reading of a card, or, if I never read it, the one its triage stands for: comments after
/// the triage count as new (a card muted before it was ever read still hears of a mention).
pub fn reading(read: Option<&crate::state_db::Read>, triage: Option<&Triage>) -> Option<crate::state_db::Read> {
    read.cloned().or_else(|| triage.map(|t| crate::state_db::Read { version_ms: t.at_version_ms, frontier: Frontier { ms: t.set_ms, id: String::new() } }))
}

/// What [`assemble`] reads besides the cards.
pub struct Context<'a> {
    pub corrections: &'a Corrections,
    pub weights: &'a Weights,
    /// The "Blocks" link type's id, if the site has it.
    pub blocks_type: Option<&'a str>,
    /// The board each card counts on, by issue id (none: its status is its column).
    pub boards: &'a HashMap<String, Board>,
    /// The cards whose board couldn't be told (a board's filter not read): no time in column.
    pub undecided: &'a HashSet<String>,
    /// Each card's status changes, oldest first, by issue id (none: unknown).
    pub changes: &'a HashMap<String, Vec<StatusChange>>,
    /// Each status's category, by status id.
    pub categories: &'a HashMap<String, Category>,
    pub now_ms: i64,
}

/// Where a card stands: a board's column (by the statuses it maps, which outlive a reordering of
/// the columns), or (on no board) its project's status.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Place {
    Column(u64, Vec<String>),
    Status(String, String),
}

impl Place {
    fn column(board: &Board, col: usize) -> Place {
        let mut statuses = board.columns[col].statuses.clone();
        statuses.sort_unstable();
        Place::Column(board.id, statuses)
    }

    /// The status ids it maps.
    fn statuses(&self) -> Vec<String> {
        match self {
            Place::Column(_, statuses) => statuses.clone(),
            Place::Status(_, status) => vec![status.clone()],
        }
    }

    /// How [`Samples`] names it.
    fn key(&self) -> String {
        match self {
            Place::Column(board, statuses) => format!("board:{board}:{}", statuses.join(",")),
            Place::Status(project, status) => format!("status:{project}:{status}"),
        }
    }
}

/// A card seen in a column: since when, when it was last seen there, and the card's version then
/// (the one its place was confirmed for).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sample {
    pub since_ms: i64,
    pub seen_ms: i64,
    #[serde(default)]
    pub version_ms: i64,
}

/// The cards seen in each column (by place, then issue id), kept across readings: a column's
/// median counts them too, not only the cards of this reading.
pub type Samples = HashMap<String, HashMap<String, Sample>>;

/// Drops each card's samples in the boards it's known not to be in (`not_in`, board ids by
/// issue id).
pub fn forget_out_of(samples: &mut Samples, not_in: &HashMap<String, Vec<u64>>) {
    for (place, cards) in samples.iter_mut() {
        let Some(board) = place.strip_prefix("board:").and_then(|rest| rest.split_once(':')).and_then(|(b, _)| b.parse::<u64>().ok()) else { continue };
        cards.retain(|id, _| not_in.get(id).is_none_or(|bs| !bs.contains(&board)));
    }
    samples.retain(|_, m| !m.is_empty());
}

/// What a place of [`Samples`] holds, by its name (see `Place::key`): its project (a board's
/// may hold several: none) and the status ids it maps.
fn place_of(place: &str) -> Option<(Option<&str>, Vec<&str>)> {
    if let Some(rest) = place.strip_prefix("board:") {
        rest.split_once(':').map(|(_, st)| (None, st.split(',').collect()))
    } else {
        place.strip_prefix("status:").and_then(|rest| rest.rsplit_once(':')).map(|(project, st)| (Some(project), vec![st]))
    }
}

/// A card's latest known place: its project, status id, and version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Latest {
    pub project: String,
    pub status: String,
    pub version_ms: i64,
}

/// Drops the samples of cards known to have left their column since: `latest` tells a card's
/// latest known copy, by issue id (one older than its entry says nothing). A card done is out
/// of the searches, but not of the column it last counted on, otherwise; one moved to another
/// project is out of its old project's status. A board's filter may leave out any newer copy
/// (another project, a label gone): a board sample goes until a reading confirms that copy.
pub fn forget_left(samples: &mut Samples, latest: impl Fn(&str) -> Option<Latest>) {
    for (place, cards) in samples.iter_mut() {
        let Some((project, statuses)) = place_of(place) else { continue };
        cards.retain(|id, s| {
            latest(id).is_none_or(|l| {
                let unconfirmed = project.is_none() && l.version_ms > s.version_ms;
                l.version_ms < s.since_ms || (!unconfirmed && statuses.contains(&l.status.as_str()) && project.is_none_or(|p| p == l.project))
            })
        });
    }
    samples.retain(|_, m| !m.is_empty());
}

/// How long a card seen in a column counts for its median after it was last seen there.
const SAMPLE_KEPT_MS: i64 = 30 * DAY_MS;

/// The facts of each of `rows`, in order, except what depends on my readings (the new comments,
/// a change since I read it): those the window adds. `samples` gets each card where it is now,
/// and its median counts those seen before (for as long as each was known to be there).
pub fn assemble(rows: &[Gathered], ctx: &Context, samples: &mut Samples) -> Vec<Facts> {
    // Where each card is and since when, then each column's median over the cards in it.
    let entries: Vec<Option<(Place, String, i64)>> = rows
        .iter()
        .map(|g| {
            let c = &g.card;
            if ctx.undecided.contains(&c.id) {
                return None;
            }
            let changes = ctx.changes.get(&c.id)?;
            match ctx.boards.get(&c.id) {
                Some(b) => {
                    let col = b.column_of(&c.status.id)?;
                    let since = column_entry(changes, &c.status.id, c.created_ms, |s| b.column_of(s))?;
                    Some((Place::column(b, col), b.columns[col].name.clone(), since))
                }
                None => {
                    let since = column_entry(changes, &c.status.id, c.created_ms, |s| (s == c.status.id).then_some(0))?;
                    Some((Place::Status(c.project_key.clone(), c.status.id.clone()), c.status.name.clone(), since))
                }
            }
        })
        .collect();
    // Each card of this reading where it is now (and nowhere else); the old ones fade.
    for (g, entry) in rows.iter().zip(&entries) {
        if let Some((place, _, since)) = entry {
            samples.values_mut().for_each(|m| {
                m.remove(&g.card.id);
            });
            samples.entry(place.key()).or_default().insert(g.card.id.clone(), Sample { since_ms: *since, seen_ms: ctx.now_ms, version_ms: g.card.updated_ms });
        }
    }
    samples.values_mut().for_each(|m| m.retain(|_, s| ctx.now_ms - s.seen_ms < SAMPLE_KEPT_MS));
    samples.retain(|_, m| !m.is_empty());
    let mut durations: HashMap<&Place, Vec<i64>> = HashMap::new();
    for (place, _, _) in entries.iter().flatten() {
        if durations.contains_key(place) {
            continue;
        }
        // This reading's cards were just put there, seen now: as long as they've been in it.
        let seen = samples.get(&place.key()).into_iter().flatten().map(|(_, s)| (s.seen_ms - s.since_ms).max(0));
        durations.insert(place, seen.collect());
    }
    let medians: HashMap<&Place, Option<i64>> = durations.into_iter().map(|(p, s)| (p, median(s))).collect();
    rows.iter()
        .zip(&entries)
        .map(|(g, entry)| {
            let c = &g.card;
            // A link whose target's status is unknown says nothing: it may be done already.
            let open = |l: &Link| l.status.as_ref().is_some_and(|s| s.category != Category::Done);
            let column = entry.as_ref().and_then(|(place, name, since)| {
                let (median_ms, limit) = match medians.get(place).copied().flatten() {
                    Some(m) => (m, false),
                    None => (ctx.weights.fixed_limit(name, c.status.category)?, true),
                };
                Some(ColumnTime { column: name.clone(), since_ms: *since, median_ms, limit, statuses: place.statuses(), board: matches!(place, Place::Column(..)) })
            });
            Facts {
                // The bond counts whatever the parent's status: a correction still open is work.
                corrects: ctx.corrections.parents(c, &g.links).into_iter().map(|b| b.key).collect(),
                blocks: g.links.iter().filter(|l| ctx.blocks_type == Some(l.type_id.as_str()) && l.other_side == Side::Outward && open(l)).map(|l| l.key.clone()).collect(),
                column,
                flagged: g.flagged,
                reopened_ms: ctx.changes.get(&c.id).and_then(|ch| reopened(ch, |s| ctx.categories.get(s).copied())),
                due_day: g.due_day,
                sprint_end_ms: g.sprint_end_ms,
                ..Facts::default()
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Bands

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Band {
    Now,
    Next,
    /// My question unanswered (see `Signal::Waiting`), unless it's worth "Agora".
    Waiting,
    Later,
}

impl Band {
    pub fn title(self) -> &'static str {
        match self {
            Self::Now => "Agora",
            Self::Next => "Em seguida",
            Self::Waiting => "Aguardando resposta",
            Self::Later => "Pode esperar",
        }
    }
}

/// A card to place: its key, what it's worth, and the tie-breakers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub key: String,
    pub points: i32,
    pub priority: u8,
    pub updated_ms: i64,
    /// Waiting for an answer (see `Signal::Waiting`).
    pub waiting: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bands {
    pub now: Vec<String>,
    pub next: Vec<String>,
    /// Those of `next` worth "Agora" that didn't fit.
    pub spilled: Vec<String>,
    pub waiting: Vec<String>,
    pub later: Vec<String>,
}

impl Bands {
    pub fn band_of(&self, key: &str) -> Option<Band> {
        if self.now.iter().any(|k| k == key) {
            Some(Band::Now)
        } else if self.next.iter().any(|k| k == key) {
            Some(Band::Next)
        } else if self.waiting.iter().any(|k| k == key) {
            Some(Band::Waiting)
        } else if self.later.iter().any(|k| k == key) {
            Some(Band::Later)
        } else {
            None
        }
    }

}

/// Orders by points, then priority, then the latest change; then cuts into bands. "Agora" holds
/// at most `now_max`: the rest of it goes to "Em seguida", in the same order. A card waiting for
/// an answer goes to "Aguardando resposta", unless it's worth "Agora". `pin`: a card kept in a band
/// whatever its points (the selected row stays put until the next move), in its place by the
/// same order; kept in "Agora", it takes a place there and the last one goes down.
pub fn arrange(mut entries: Vec<Entry>, w: &Weights, pin: Option<(&str, Band)>) -> Bands {
    entries.sort_by(|a, b| b.points.cmp(&a.points).then(a.priority.cmp(&b.priority)).then(b.updated_ms.cmp(&a.updated_ms)).then(a.key.cmp(&b.key)));
    let pin = pin.filter(|(k, _)| entries.iter().any(|e| e.key == *k));
    let seats = w.now_max.saturating_sub(usize::from(pin.is_some_and(|(_, b)| b == Band::Now)));
    let mut out = Bands::default();
    let mut taken = 0;
    for e in entries {
        let pinned = pin.is_some_and(|(k, _)| k == e.key);
        let band = match pin.filter(|_| pinned) {
            Some((_, b)) => b,
            None if e.points >= w.now_at => Band::Now,
            None if e.waiting => Band::Waiting,
            None if e.points >= w.next_at => Band::Next,
            None => Band::Later,
        };
        match band {
            Band::Now if pinned => out.now.push(e.key),
            Band::Now if taken < seats => {
                taken += 1;
                out.now.push(e.key);
            }
            Band::Now => {
                out.spilled.push(e.key.clone());
                out.next.push(e.key);
            }
            Band::Next => out.next.push(e.key),
            Band::Waiting => out.waiting.push(e.key),
            Band::Later => out.later.push(e.key),
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Triage

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TriageState {
    /// `e`: back when the card changes, or a correction or due signal comes in.
    Seen,
    /// `z`: back at `until_ms` (none: "até ter novidade") or when the card changes.
    Snoozed,
    /// `m`: back only for a new mention, or on turning into a Highest correction.
    Muted,
}

/// Signals a card had when it was triaged: one coming in later brings it back.
pub const HAD_CORRECTION: u8 = 1;
pub const HAD_DUE: u8 = 2;
pub const HAD_HIGHEST_CORRECTION: u8 = 4;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Triage {
    pub state: TriageState,
    pub until_ms: Option<i64>,
    /// The card's version when it was triaged.
    pub at_version_ms: i64,
    /// When it was triaged.
    pub set_ms: i64,
    /// The `HAD_*` signals it had then.
    pub had: u8,
}

impl Triage {
    /// A triage of `card` now, as scored.
    pub fn new(state: TriageState, until_ms: Option<i64>, card: &Card, scored: &Scored, now_ms: i64) -> Self {
        Self { state, until_ms, at_version_ms: card.updated_ms, set_ms: now_ms, had: had(card, scored) }
    }

    /// This triage without the signals the card no longer has, if it lost any: one coming in
    /// again then brings the card back (a correction muted at Highest, lowered, then raised).
    pub fn narrowed(&self, card: &Card, scored: &Scored) -> Option<Self> {
        // A copy older than the triage says nothing of what the card has now.
        if card.updated_ms < self.at_version_ms {
            return None;
        }
        let had = self.had & had(card, scored);
        (had != self.had).then(|| Self { had, ..self.clone() })
    }

    /// Whether the card stays out of the inbox now.
    pub fn hides(&self, card: &Card, f: &Facts, scored: &Scored, now_ms: i64) -> bool {
        let now_has = had(card, scored);
        let came_in = |bit: u8| now_has & bit != 0 && self.had & bit == 0;
        let changed = card.updated_ms > self.at_version_ms;
        match self.state {
            TriageState::Seen => !(changed || came_in(HAD_CORRECTION) || came_in(HAD_DUE)),
            TriageState::Snoozed => !(changed || self.until_ms.is_some_and(|t| now_ms >= t)),
            TriageState::Muted => {
                let mention = f.comment.as_ref().and_then(|c| c.mention.as_ref()).is_some_and(|m| m.at_ms > self.set_ms);
                !(mention || came_in(HAD_HIGHEST_CORRECTION))
            }
        }
    }
}

fn had(card: &Card, scored: &Scored) -> u8 {
    let mut bits = 0;
    if scored.has(Signal::Correction) {
        bits |= HAD_CORRECTION;
        if priority_rank(card) == 0 {
            bits |= HAD_HIGHEST_CORRECTION;
        }
    }
    if scored.has(Signal::Due) {
        bits |= HAD_DUE;
    }
    bits
}

/// When "adiar" brings a card back: "amanhã 9h", "segunda 9h" (the next Monday, a week on if
/// today is Monday), local time.
pub fn snooze_until(choice: Snooze, now_ms: i64, tz: &Zone) -> Option<i64> {
    let today = tz.day(now_ms);
    match choice {
        Snooze::Tomorrow => Some(tz.at(today + 1, 9)),
        Snooze::Monday => {
            // 1970-01-01 was a Thursday: day 4 is a Monday.
            let weekday = (today - 4).rem_euclid(7);
            Some(tz.at(today + 7 - weekday, 9))
        }
        Snooze::News => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Snooze {
    Tomorrow,
    Monday,
    News,
}

// ---------------------------------------------------------------------------------------------
// Comments

/// Where my reading of a card's comments stopped: the newest one read, by (time, id).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frontier {
    pub ms: i64,
    pub id: String,
}

/// Comment ids are numbers: compared as such (a longer one is larger), else as text.
fn id_cmp(a: &str, b: &str) -> Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(x), Ok(y)) => x.cmp(&y),
        _ => a.len().cmp(&b.len()).then_with(|| a.cmp(b)),
    }
}

/// The newest of `comments` (any order), by (time, id).
pub fn newest(comments: &[Comment]) -> Option<&Comment> {
    comments.iter().max_by(|a, b| a.created_ms.cmp(&b.created_ms).then_with(|| id_cmp(&a.id, &b.id)))
}

impl Frontier {
    /// The newest of `comments`, by (time, id).
    pub fn of(comments: &[Comment]) -> Option<Self> {
        newest(comments).map(|c| Self { ms: c.created_ms, id: c.id.clone() })
    }

    /// Whether a comment made at `ms` with id `id` comes after this: later, or at the same
    /// millisecond with a larger id.
    pub fn before(&self, ms: i64, id: &str) -> bool {
        ms.cmp(&self.ms).then_with(|| id_cmp(id, &self.id)) == Ordering::Greater
    }
}

/// The new comment signal from `comments` (any order) past `frontier` by someone other than
/// `me`: the newest of them, and the newest that mentions me.
pub fn new_comment(comments: &[Comment], frontier: &Frontier, me: &str) -> Option<NewComment> {
    let fresh: Vec<&Comment> = comments.iter().filter(|c| frontier.before(c.created_ms, &c.id) && c.author.as_ref().is_some_and(|a| a.account_id != me)).collect();
    let order = |a: &&&Comment, b: &&&Comment| a.created_ms.cmp(&b.created_ms).then_with(|| id_cmp(&a.id, &b.id));
    let name = |c: &Comment| c.author.as_ref().map(|a| a.name.clone()).unwrap_or_default();
    let newest = fresh.iter().max_by(order)?;
    let mention = fresh.iter().filter(|c| c.mentions.iter().any(|m| m == me)).max_by(order).map(|c| Mention { author: name(c), at_ms: c.created_ms });
    Some(NewComment { author: name(newest), at_ms: newest.created_ms, mention })
}

/// A light reading of a card's comments, newest first, page by page, down to the frontier. It
/// can stop midway (the budget ran out) and go on in a later cycle from where it was; a list that
/// changed under it (a comment added or deleted meanwhile) starts it over.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Scan {
    /// The card's version it reads: another one starts a new scan.
    pub updated_ms: i64,
    /// The reading it looks past: another one (a triage undone, say) starts a new scan.
    #[serde(default)]
    pub frontier: Frontier,
    /// Where the next page starts.
    pub offset: usize,
    /// The total the first page told.
    pub total: Option<usize>,
    /// The id of the last comment read: the next page starts on it again (one of overlap).
    pub last_id: Option<String>,
    pub seen: BTreeSet<String>,
    /// The comments read past the frontier.
    pub found: Vec<Comment>,
    /// Starts over since the last stable pass.
    pub restarts: u8,
    pub done: bool,
}

/// The most times a scan starts over in a cycle before it gives up until the next one.
pub const MAX_RESTARTS: u8 = 3;

/// What a scan wants next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanStep {
    /// The page starting at this index.
    Fetch(usize),
    /// Read down to the frontier, or to the end.
    Done,
    /// Kept changing: partial until the next cycle.
    Unstable,
}

impl Scan {
    pub fn new(updated_ms: i64, frontier: Frontier) -> Self {
        Self { updated_ms, frontier, ..Self::default() }
    }

    /// Whether this scan reads version `updated_ms` past `frontier`.
    pub fn reads(&self, updated_ms: i64, frontier: &Frontier) -> bool {
        self.updated_ms == updated_ms && &self.frontier == frontier
    }

    /// The page to ask for: one before where it stopped, to check the list held still.
    pub fn next(&self) -> ScanStep {
        if self.done {
            ScanStep::Done
        } else if self.restarts >= MAX_RESTARTS {
            ScanStep::Unstable
        } else {
            ScanStep::Fetch(if self.last_id.is_some() { self.offset.saturating_sub(1) } else { 0 })
        }
    }

    fn restart(&mut self) {
        let restarts = self.restarts + 1;
        *self = Self { updated_ms: self.updated_ms, frontier: std::mem::take(&mut self.frontier), restarts, ..Self::default() };
    }

    /// Takes the page that started at `start_at` (newest first), of a list of `total`.
    pub fn take(&mut self, start_at: usize, page: &[Comment], total: usize, frontier: &Frontier) -> ScanStep {
        let mut items = page;
        if self.last_id.is_some() {
            // The overlap: the page must open on the last one read, and tell the same total.
            if self.total != Some(total) || items.first().map(|c| &c.id) != self.last_id.as_ref() {
                self.restart();
                return self.next();
            }
            items = &items[1..];
            // Only the overlap while more is told: no way forward, as if the list moved.
            if items.is_empty() && start_at + page.len() < total {
                self.restart();
                return self.next();
            }
        } else if start_at == 0 {
            // Nothing where the total says there's something: the list moved under it.
            if page.is_empty() && total > 0 {
                self.restart();
                return self.next();
            }
            self.total = Some(total);
        }
        for c in items {
            if !self.seen.insert(c.id.clone()) {
                self.restart();
                return self.next();
            }
            // Past the group tied with the frontier: everything further is older.
            if c.created_ms < frontier.ms {
                self.done = true;
                return ScanStep::Done;
            }
            if frontier.before(c.created_ms, &c.id) {
                self.found.push(c.clone());
            }
        }
        self.offset = start_at + page.len();
        self.last_id = page.last().map(|c| c.id.clone());
        if page.is_empty() || self.offset >= total {
            self.done = true;
            return ScanStep::Done;
        }
        self.next()
    }

    /// A new cycle: an unstable scan gets its tries back.
    pub fn resume(&mut self) {
        if !self.done && self.restarts >= MAX_RESTARTS {
            self.restarts = 0;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Time in the column

/// A change of status in a card's history, by status id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusChange {
    pub at_ms: i64,
    pub from: String,
    pub to: String,
}

/// When the card entered the column it's in: the last change into it from outside it (another
/// column, or a status no column maps). With none, its creation, if it was created in the
/// column (the status it was created in: the first change's origin, or the current one with no
/// changes); else unknown. `column` maps a status to its column (`None`: none).
pub fn column_entry(changes: &[StatusChange], current: &str, created_ms: i64, column: impl Fn(&str) -> Option<usize>) -> Option<i64> {
    let here = column(current)?;
    let mut sorted: Vec<&StatusChange> = changes.iter().collect();
    sorted.sort_by_key(|c| c.at_ms);
    if let Some(entry) = sorted.iter().rev().find(|c| column(&c.to) == Some(here) && column(&c.from) != Some(here)) {
        return Some(entry.at_ms);
    }
    let born = sorted.first().map_or(current, |c| c.from.as_str());
    (column(born) == Some(here)).then_some(created_ms)
}

/// When the card last left a done status, given each status's category.
pub fn reopened(changes: &[StatusChange], category: impl Fn(&str) -> Option<Category>) -> Option<i64> {
    changes.iter().filter(|c| category(&c.from) == Some(Category::Done) && category(&c.to).is_some_and(|k| k != Category::Done)).map(|c| c.at_ms).max()
}

/// The median of `samples`, with at least 5 of them.
pub fn median(mut samples: Vec<i64>) -> Option<i64> {
    if samples.len() < 5 {
        return None;
    }
    samples.sort_unstable();
    let n = samples.len();
    Some(if n % 2 == 1 { samples[n / 2] } else { (samples[n / 2 - 1] + samples[n / 2]) / 2 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{IssueType, Status, User};

    const NOW: i64 = 1_705_325_400_000; // 2024-01-15 (a Monday) 13:30 UTC
    /// São Paulo's offset.
    fn tz() -> Zone {
        Zone::fixed(-10_800)
    }

    #[test]
    fn a_review_column_is_known_in_any_case() {
        let w = Weights::default();
        assert_eq!(w.fixed_limit(" EM REVISÃO ", Category::InProgress), Some(3 * DAY_MS));
        assert_eq!(w.fixed_limit("Em andamento", Category::InProgress), Some(5 * DAY_MS));
    }

    #[test]
    fn a_known_priority_name_counts_over_the_default_id() {
        let mut c = card("Low", Category::ToDo);
        c.priority_id = "1".into();
        assert_eq!(priority_rank(&c), 3);
        c.priority = Some("P0".into());
        assert_eq!(priority_rank(&c), 0, "an unknown name: by the id");
    }

    #[test]
    fn a_question_waits_four_working_hours() {
        let w = Weights::default();
        // Friday 17:00 and Monday 12:00 in São Paulo.
        let friday_5pm = NOW - 3 * DAY_MS + 6 * HOUR_MS + HOUR_MS / 2;
        let monday_noon = NOW + HOUR_MS + HOUR_MS / 2;
        assert_eq!(w.work_after(friday_5pm, WAIT_MS, &tz()), Some(monday_noon), "1 h on Friday, 3 h on Monday");
        let c = card("", Category::InProgress);
        let f = Facts { asked: Some(Asked { at_ms: friday_5pm, to: Some("Ana Lima".into()) }), ..Facts::default() };
        assert!(!score(&c, &f, &w, NOW, &tz()).has(Signal::Waiting), "Monday 10:30: 2 h 30 so far");
        let s = score(&c, &f, &w, monday_noon, &tz());
        let r = s.reasons.iter().find(|r| r.signal == Signal::Waiting).unwrap();
        assert_eq!((r.points, r.text.as_str()), (0, "Aguardando Ana há 2 d"));
        assert!(turns(&c, &f, &w, NOW, &tz()).contains(&monday_noon), "looked at again then");
        let none = Weights { work_days: WorkDays([false; 7]), ..Weights::default() };
        assert_eq!(none.work_after(friday_5pm, WAIT_MS, &tz()), None);
    }

    #[test]
    fn a_card_waiting_for_an_answer_has_its_band_unless_worth_now() {
        let e = |key: &str, points, waiting| Entry { key: key.into(), points, priority: 3, updated_ms: 0, waiting };
        let b = arrange(vec![e("1", 20, true), e("2", 45, true), e("3", 0, true), e("4", 20, false)], &Weights::default(), None);
        assert_eq!((b.now, b.next, b.waiting, b.later), (vec!["2".to_owned()], vec!["4".to_owned()], vec!["1".to_owned(), "3".to_owned()], Vec::new()));
    }

    #[test]
    fn my_newest_comment_asks_with_a_question_or_a_mention() {
        let mut c = comment("1", NOW, "me", &[]);
        c.body = "O log está em https://x.io/a?b=1".into();
        assert_eq!(asked(&c, "me"), None, "a link's question mark asks nothing");
        c.body = "Pode ver [o log](https://x.io/a?b=1) e [está resolvido?](https://x.io/b)".into();
        assert!(asked(&c, "me").is_some(), "a link's words do ask");
        c.body = "Veja [o log](https://x.io/a?b=1).".into();
        assert_eq!(asked(&c, "me"), None);
        c.body = "Você viu [o log](https://x.io/a)?".into();
        assert!(asked(&c, "me").is_some(), "asked right after a link");
        c.body = "Log: [https://x.io/a?b=1](https://x.io/a?b=1)".into();
        assert_eq!(asked(&c, "me"), None, "a pasted URL, as Jira writes it");
        c.body = "Você viu [https://x.io/pix](https://x.io/pix)?".into();
        assert!(asked(&c, "me").is_some(), "asked right after a pasted URL");
        c.body = "Você viu <https://x.io/pix>?".into();
        assert!(asked(&c, "me").is_some(), "asked right after an autolink");
        c.body = "[Guia](https://wiki.x.io/Guia_(Pix)?oldid=42)".into();
        assert_eq!(asked(&c, "me"), None, "a destination with parentheses goes whole");
        c.body = "[Guia](https://wiki.x.io/Guia_(Pix)) ajuda?".into();
        assert!(asked(&c, "me").is_some());
        let code = serde_json::json!({"type": "doc", "version": 1, "content": [{"type": "paragraph", "content": [
            {"type": "text", "text": "https://wiki.x.io/Guia_(Pix)?oldid=42", "marks": [{"type": "code"}]}
        ]}]});
        c.body = crate::adf::to_markdown(&code);
        assert_eq!(asked(&c, "me"), None, "a URL in inline code goes whole");
        c.body = "Veja https://wiki.x.io/Guia_(Pix)?oldid=42".into();
        assert_eq!(asked(&c, "me"), None, "a bare URL with parentheses goes whole");
        c.body = "Viu o guia (https://wiki.x.io/Guia_(Pix)?oldid=42)?".into();
        assert!(asked(&c, "me").is_some(), "asked right after a URL in parentheses");
        let quoted = serde_json::json!({"type": "doc", "version": 1, "content": [{"type": "paragraph", "content": [
            {"type": "text", "text": "Está em “https://x.io/pix?a=1” agora."}
        ]}]});
        c.body = crate::adf::to_markdown(&quoted);
        assert_eq!(asked(&c, "me"), None, "a URL in typographic quotes, cut on a char boundary");
        c.body = "Viu “https://x.io/pix”?".into();
        assert!(asked(&c, "me").is_some());
        c.body = "Viu 'https://x.io/pix'?".into();
        assert!(asked(&c, "me").is_some(), "closed by the single quote that opened it");
        c.body = "Em https://x.io/it's?".into();
        assert_eq!(asked(&c, "me"), None, "a single quote not opening it is the URL's");
        c.body = "Isso ainda acontece?".into();
        assert_eq!(asked(&c, "me"), Some(Asked { at_ms: NOW, to: None }));
        c.body = "@Caio e @Ana Lima, podem ver.".into();
        c.mentions = vec!["me".into(), "ana".into()];
        c.mention_names = vec!["Caio".into(), "Ana Lima".into()];
        assert_eq!(asked(&c, "me"), Some(Asked { at_ms: NOW, to: Some("Ana Lima".into()) }), "the first one not me");
        assert_eq!(asked(&c, "ana"), None, "someone else's");
    }

    #[test]
    fn the_sprint_end_signal_is_gone_at_its_end() {
        let f = Facts { sprint_end_ms: Some(NOW), ..Facts::default() };
        assert!(!score(&card("", Category::ToDo), &f, &Weights::default(), NOW, &tz()).has(Signal::SprintEnd));
    }

    fn card(priority: &str, category: Category) -> Card {
        Card {
            key: "PAG-1".into(),
            id: "1".into(),
            summary: "Algo".into(),
            status: Status { id: "3".into(), name: "Em andamento".into(), category },
            kind: IssueType { id: "1".into(), name: "Bug".into(), subtask: false, level: 0 },
            priority: (!priority.is_empty()).then(|| priority.to_owned()),
            priority_id: String::new(),
            assignee: None,
            reporter: None,
            project_key: "PAG".into(),
            project_id: "10".into(),
            project_name: "Pagamentos".into(),
            parent: None,
            labels: vec![],
            created_ms: NOW - 30 * DAY_MS,
            updated_ms: NOW - HOUR_MS,
        }
    }

    fn comment(id: &str, ms: i64, by: &str, mentions: &[&str]) -> Comment {
        Comment {
            id: id.into(),
            author: Some(User { account_id: by.into(), name: format!("{by} Silva") }),
            created_ms: ms,
            edited: false,
            body: String::new(),
            mentions: mentions.iter().map(|m| (*m).to_owned()).collect(),
            mention_names: Vec::new(),
        }
    }

    #[test]
    fn each_signal_scores_and_says_why() {
        let w = Weights::default();
        let col = |since_days: i64| ColumnTime { column: "Code Review".into(), since_ms: NOW - since_days * DAY_MS, median_ms: DAY_MS, limit: false, statuses: Vec::new(), board: false };
        let today = tz().day(NOW);
        let cases: Vec<(&str, Card, Facts, i32, &str)> = vec![
            ("correção Highest", card("Highest", Category::InProgress), Facts { corrects: vec!["PAG-1180".into()], ..Facts::default() }, 60, "Correção de PAG-1180 · Highest"),
            ("correção Medium", card("Medium", Category::InProgress), Facts { corrects: vec!["PAG-1180".into()], ..Facts::default() }, 40, "Correção de PAG-1180 · Medium"),
            ("correção Low", card("Low", Category::InProgress), Facts { corrects: vec!["PAG-1180".into(), "PAG-2".into()], ..Facts::default() }, 30, "Correção de PAG-1180 e mais 1"),
            (
                "comentário",
                card("", Category::InProgress),
                Facts { comment: Some(NewComment { author: "Ana Lima".into(), at_ms: NOW - 2 * HOUR_MS, mention: None }), ..Facts::default() },
                25,
                "Ana comentou há 2 h",
            ),
            ("menção", card("", Category::InProgress), Facts { comment: Some(NewComment { author: "Ana Lima".into(), at_ms: NOW - 2 * HOUR_MS, mention: Some(Mention { author: "Ana Lima".into(), at_ms: NOW - 2 * HOUR_MS }) }), ..Facts::default() }, 45, "Ana comentou há 2 h"),
            ("coluna 1×", card("", Category::InProgress), Facts { column: Some(col(1)), ..Facts::default() }, 0, ""),
            ("coluna 2×", card("", Category::InProgress), Facts { column: Some(col(2)), ..Facts::default() }, 10, "2 d em Code Review (2× a mediana)"),
            ("coluna 14×", card("", Category::InProgress), Facts { column: Some(col(14)), ..Facts::default() }, 30, "14 d em Code Review (14× a mediana)"),
            ("bloqueia", card("", Category::InProgress), Facts { blocks: vec!["PAG-1180".into()], ..Facts::default() }, 15, "Bloqueia PAG-1180"),
            ("flag", card("", Category::InProgress), Facts { flagged: true, ..Facts::default() }, 15, "Com impedimento"),
            ("reaberto", card("", Category::InProgress), Facts { reopened_ms: Some(NOW - DAY_MS - HOUR_MS), ..Facts::default() }, 20, "Reaberto ontem"),
            ("reaberto há 8 d", card("", Category::InProgress), Facts { reopened_ms: Some(NOW - 8 * DAY_MS), ..Facts::default() }, 0, ""),
            ("vence em 2 d", card("", Category::InProgress), Facts { due_day: Some(today + 2), ..Facts::default() }, 15, "Vence em 2 d"),
            ("vence amanhã", card("", Category::InProgress), Facts { due_day: Some(today + 1), ..Facts::default() }, 20, "Vence amanhã"),
            ("vence hoje", card("", Category::InProgress), Facts { due_day: Some(today), ..Facts::default() }, 25, "Vence hoje"),
            ("venceu", card("", Category::InProgress), Facts { due_day: Some(today - 3), ..Facts::default() }, 30, "Venceu há 3 d"),
            ("vence em 3 d", card("", Category::InProgress), Facts { due_day: Some(today + 3), ..Facts::default() }, 0, ""),
            ("sprint a fazer", card("", Category::ToDo), Facts { sprint_end_ms: Some(NOW + DAY_MS), ..Facts::default() }, 10, "Sprint acaba amanhã"),
            ("sprint em andamento", card("", Category::InProgress), Facts { sprint_end_ms: Some(NOW + DAY_MS), ..Facts::default() }, 0, ""),
            ("atualizado", card("", Category::InProgress), Facts { updated_after_read: true, ..Facts::default() }, 5, "Atualizado depois da sua leitura"),
        ];
        for (name, c, f, points, why) in cases {
            let s = score(&c, &f, &w, NOW, &tz());
            assert_eq!(s.points, points, "{name}");
            assert_eq!(s.reasons.first().map_or("", |r| r.text.as_str()), why, "{name}");
        }
    }

    #[test]
    fn a_new_comment_adds_to_the_update_signal() {
        let f = Facts { updated_after_read: true, comment: Some(NewComment { author: "Ana".into(), at_ms: NOW, mention: None }), ..Facts::default() };
        let s = score(&card("", Category::InProgress), &f, &Weights::default(), NOW, &tz());
        assert!(s.has(Signal::Updated) && s.has(Signal::Comment));
        assert_eq!(s.points, Weights::default().comment + Weights::default().updated);
    }

    #[test]
    fn bands_cut_by_points_and_spill_past_seven() {
        let w = Weights::default();
        let e = |key: &str, points, priority, updated_ms| Entry { key: key.into(), points, priority, updated_ms, waiting: false };
        let mut entries: Vec<Entry> = (0..9).map(|i| e(&format!("N-{i}"), 40 + i, 3, 0)).collect();
        entries.extend([e("M-1", 20, 1, 5), e("M-2", 20, 0, 1), e("M-3", 20, 0, 9), e("L-1", 5, 0, 0)]);
        let b = arrange(entries, &w, None);
        assert_eq!(b.now, ["N-8", "N-7", "N-6", "N-5", "N-4", "N-3", "N-2"]);
        assert_eq!(b.next, ["N-1", "N-0", "M-3", "M-2", "M-1"], "spilled first; then priority, then the latest change");
        assert_eq!(b.spilled.len(), 2);
        assert_eq!(b.later, ["L-1"]);
    }

    #[test]
    fn a_pinned_row_stays_in_its_band() {
        let w = Weights::default();
        let e = |key: &str, points| Entry { key: key.into(), points, priority: 3, updated_ms: 0, waiting: false };
        let b = arrange(vec![e("A-1", 50), e("A-2", 5)], &w, Some(("A-2", Band::Now)));
        assert_eq!(b.now, ["A-1", "A-2"], "in its place by points");
        assert!(b.later.is_empty());
        // Kept in "Em seguida", it doesn't jump ahead of the cards worth more there.
        let b = arrange(vec![e("B-1", 25), e("B-2", 50), e("B-3", 20)], &w, Some(("B-2", Band::Next)));
        assert!(b.now.is_empty());
        assert_eq!(b.next, ["B-2", "B-1", "B-3"]);
        // Nor behind one that didn't fit "Agora" and is worth less.
        let all: Vec<Entry> = (0..9).map(|i| e(&format!("N-{i}"), 50 + i)).collect();
        let b = arrange(all, &w, Some(("N-8", Band::Next)));
        assert_eq!(b.next, ["N-8", "N-0"]);
        assert_eq!(b.spilled.len(), 1);
        let b = arrange(vec![e("C-1", 25), e("C-2", 2), e("C-3", 20)], &w, Some(("C-2", Band::Next)));
        assert_eq!(b.next, ["C-1", "C-3", "C-2"]);
        assert!(b.later.is_empty());
    }

    #[test]
    fn a_pinned_row_keeps_agora_within_its_limit() {
        let w = Weights::default();
        let e = |key: &str, points| Entry { key: key.into(), points, priority: 3, updated_ms: 0, waiting: false };
        let all = || (0..8).map(|i| e(&format!("N-{i}"), 50 + i)).chain([e("X-1", 20)]).collect::<Vec<_>>();
        // The selected card lost its points while in "Agora": it stays, last, and one goes down.
        let b = arrange(all(), &w, Some(("X-1", Band::Now)));
        assert_eq!(b.now.len(), 7);
        assert_eq!(b.now[6], "X-1");
        assert_eq!(b.next, ["N-1", "N-0"]);
        assert_eq!(b.spilled.len(), 2);
        // One kept in "Em seguida" frees a place in "Agora" for the first that didn't fit.
        let b = arrange(all(), &w, Some(("N-7", Band::Next)));
        assert_eq!(b.now.len(), 7);
        assert!(b.now.contains(&"N-0".to_owned()));
        assert_eq!(b.next, ["N-7", "X-1"]);
        assert_eq!(b.spilled.len(), 0);
    }

    #[test]
    fn low_and_lowest_rank_apart() {
        let with = |p: &str| Card { priority: Some(p.into()), priority_id: String::new(), ..card("", Category::ToDo) };
        assert!(priority_rank(&with("Low")) < priority_rank(&with("Lowest")));
        assert!(priority_rank(&with("Lowest")) < priority_rank(&with("Qualquer")));
    }

    #[test]
    fn triage_brings_cards_back_by_its_own_rule() {
        let w = Weights::default();
        let c = card("Highest", Category::InProgress);
        let plain = Facts::default();
        let s0 = score(&c, &plain, &w, NOW, &tz());
        let seen = Triage::new(TriageState::Seen, None, &c, &s0, NOW);
        assert!(seen.hides(&c, &plain, &s0, NOW));
        let mut changed = c.clone();
        changed.updated_ms += 1;
        assert!(!seen.hides(&changed, &plain, &s0, NOW), "a change brings it back");
        let due = Facts { due_day: Some(tz().day(NOW)), ..Facts::default() };
        let s1 = score(&c, &due, &w, NOW, &tz());
        assert!(!seen.hides(&c, &due, &s1, NOW), "a due date coming in brings it back");
        let seen_due = Triage::new(TriageState::Seen, None, &c, &s1, NOW);
        assert!(seen_due.hides(&c, &due, &s1, NOW + HOUR_MS), "one it already had doesn't");

        let snoozed = Triage::new(TriageState::Snoozed, Some(NOW + HOUR_MS), &c, &s0, NOW);
        assert!(snoozed.hides(&c, &plain, &s0, NOW + HOUR_MS - 1));
        assert!(!snoozed.hides(&c, &plain, &s0, NOW + HOUR_MS));
        let news = Triage::new(TriageState::Snoozed, None, &c, &s0, NOW);
        assert!(news.hides(&c, &plain, &s0, NOW + 30 * DAY_MS) && !news.hides(&changed, &plain, &s0, NOW));

        let muted = Triage::new(TriageState::Muted, None, &c, &s0, NOW);
        assert!(muted.hides(&changed, &plain, &s0, NOW), "a change alone doesn't");
        let mention = Facts { comment: Some(NewComment { author: "Ana".into(), at_ms: NOW + 1, mention: Some(Mention { author: "Ana".into(), at_ms: NOW + 1 }) }), ..Facts::default() };
        assert!(!muted.hides(&changed, &mention, &s0, NOW + 2));
        let fix = Facts { corrects: vec!["PAG-9".into()], ..Facts::default() };
        let s2 = score(&c, &fix, &w, NOW, &tz());
        assert!(!muted.hides(&c, &fix, &s2, NOW), "turning into a Highest correction");
        let low = card("Low", Category::InProgress);
        let s3 = score(&low, &fix, &w, NOW, &tz());
        assert!(Triage::new(TriageState::Muted, None, &low, &s0, NOW).hides(&low, &fix, &s3, NOW), "a lower one doesn't");
        // Muted as a Highest correction, lowered, then raised again: back.
        let at_highest = Triage::new(TriageState::Muted, None, &c, &s2, NOW);
        assert!(at_highest.hides(&c, &fix, &s2, NOW) && at_highest.narrowed(&c, &s2).is_none());
        let older = Card { updated_ms: c.updated_ms - 1, ..low.clone() };
        assert!(at_highest.narrowed(&older, &s3).is_none(), "a copy from before the triage says nothing");
        let lowered = at_highest.narrowed(&low, &s3).expect("lost Highest");
        assert!(lowered.hides(&low, &fix, &s3, NOW));
        assert!(!lowered.hides(&c, &fix, &s2, NOW));
    }

    #[test]
    fn snoozing_picks_local_nine_o_clock() {
        // 2024-01-15 13:30 UTC is a Monday, 10:30 in UTC−3.
        assert_eq!(snooze_until(Snooze::Tomorrow, NOW, &tz()), Some(NOW + DAY_MS - (HOUR_MS + HOUR_MS / 2)));
        assert_eq!(snooze_until(Snooze::Monday, NOW, &tz()), Some(NOW + 7 * DAY_MS - (HOUR_MS + HOUR_MS / 2)));
        assert_eq!(snooze_until(Snooze::News, NOW, &tz()), None);
    }

    #[test]
    fn nine_o_clock_counts_by_the_offset_of_that_day() {
        // Where the system has the zone: New York goes to summer time on 2026-03-08.
        let Some(ny) = Zone::named("America/New_York") else { return };
        let ms = |s: &str| s.parse::<jiff::Timestamp>().expect("timestamp").as_millisecond();
        let now = ms("2026-03-07T17:00:00Z"); // 12h, standard time
        assert_eq!(snooze_until(Snooze::Tomorrow, now, &ny), Some(ms("2026-03-08T13:00:00Z")), "9h in summer time");
        assert_eq!(ny.day(ms("2026-03-08T04:30:00Z")), ny.day(now), "23h30 the day before");
    }

    #[test]
    fn a_comment_tied_with_the_frontier_still_counts_when_its_id_is_larger() {
        let f = Frontier { ms: 1000, id: "50".into() };
        assert!(f.before(1000, "51") && !f.before(1000, "50") && !f.before(1000, "49") && f.before(1001, "1"));
        assert!(f.before(1000, "100"), "ids compare as numbers");
        let comments = [comment("51", 1000, "ana", &["me"]), comment("52", 2000, "me", &[]), comment("49", 1000, "bia", &[])];
        let n = new_comment(&comments, &f, "me").unwrap();
        assert_eq!((n.author.as_str(), n.at_ms, n.mention.is_some()), ("ana Silva", 1000, true), "my own comment doesn't count");
    }

    #[test]
    fn a_scan_reads_down_past_the_tied_group_and_resumes_on_the_overlap() {
        let front = Frontier { ms: 100, id: "10".into() };
        let all = [comment("14", 300, "a", &[]), comment("13", 200, "a", &[]), comment("12", 100, "a", &[]), comment("10", 100, "a", &[]), comment("11", 100, "a", &[]), comment("9", 50, "a", &[])];
        let mut s = Scan::new(7, front.clone());
        assert_eq!(s.next(), ScanStep::Fetch(0));
        assert_eq!(s.take(0, &all[0..2], 6, &front), ScanStep::Fetch(1), "the next page opens on the last one read");
        // The budget ran out here; the next cycle goes on.
        assert_eq!(s.take(1, &all[1..4], 6, &front), ScanStep::Fetch(3));
        assert_eq!(s.take(3, &all[3..6], 6, &front), ScanStep::Done, "stops past the tie, on an older one");
        let ids: Vec<&str> = s.found.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["14", "13", "12", "11"], "the whole tied group is looked at");
    }

    #[test]
    fn a_sample_of_a_card_known_out_of_its_column_is_dropped() {
        // Each seen at version 200 (the one its place was confirmed for).
        let at = Sample { since_ms: 100, seen_ms: 110, version_ms: 200 };
        let ids = |ids: &[&str]| ids.iter().map(|id| ((*id).to_owned(), at)).collect::<HashMap<_, _>>();
        let mut samples: Samples = HashMap::from([
            ("board:7:r1,r2".to_owned(), ids(&["1", "2", "3", "4", "6", "7"])),
            ("status:PAG:q".to_owned(), ids(&["5", "8"])),
        ]);
        let at_v = |project: &str, status: &str, version_ms| Some(Latest { project: project.into(), status: status.into(), version_ms });
        let latest = |id: &str| match id {
            "1" => at_v("PAG", "d", 200),  // done since
            "2" => at_v("PAG", "r2", 200), // another status of the column, as confirmed
            "3" => at_v("PAG", "d", 50),   // a copy from before it came in
            "5" => at_v("OPS", "q", 300),  // the same status id in another project
            "6" => at_v("OPS", "r1", 300), // the same status, a newer copy in another project
            "7" => at_v("PAG", "r1", 300), // a newer copy the board's filter may leave out
            "8" => at_v("PAG", "q", 300),  // a newer copy in the same project's status
            _ => None,
        };
        forget_left(&mut samples, latest);
        let mut left: Vec<&str> = samples["board:7:r1,r2"].keys().map(String::as_str).collect();
        left.sort_unstable();
        assert_eq!(left, ["2", "3", "4"], "a newer copy waits for a reading that confirms it");
        assert_eq!(samples["status:PAG:q"].keys().collect::<Vec<_>>(), ["8"]);
    }

    #[test]
    fn a_sample_in_a_board_the_card_is_known_not_in_is_dropped() {
        let at = Sample { since_ms: 100, seen_ms: 110, version_ms: 110 };
        let mut samples: Samples = HashMap::from([
            ("board:7:r1".to_owned(), HashMap::from([("1".to_owned(), at), ("2".to_owned(), at)])),
            ("board:8:r1".to_owned(), HashMap::from([("1".to_owned(), at)])),
        ]);
        forget_out_of(&mut samples, &HashMap::from([("1".to_owned(), vec![7])]));
        assert_eq!(samples["board:7:r1"].keys().collect::<Vec<_>>(), ["2"]);
        assert!(samples["board:8:r1"].contains_key("1"), "another board: not known");
    }

    #[test]
    fn a_page_of_only_the_overlap_counts_as_a_list_that_moved() {
        let front = Frontier { ms: 0, id: "0".into() };
        let mut s = Scan::new(1, front.clone());
        assert_eq!(s.take(0, &[comment("5", 10, "a", &[]), comment("4", 9, "a", &[])], 4, &front), ScanStep::Fetch(1));
        assert_eq!(s.take(1, &[comment("4", 9, "a", &[])], 4, &front), ScanStep::Fetch(0));
        assert_eq!(s.restarts, 1);
    }

    #[test]
    fn a_list_that_changes_under_the_scan_starts_it_over_then_gives_up_for_the_cycle() {
        let front = Frontier { ms: 0, id: "0".into() };
        let page = [comment("5", 10, "a", &[]), comment("4", 9, "a", &[])];
        let mut s = Scan::new(1, front.clone());
        s.take(0, &page, 4, &front);
        // A comment came in: the overlap no longer opens on the last one read.
        assert_eq!(s.take(1, &[comment("9", 9, "a", &[])], 5, &front), ScanStep::Fetch(0));
        assert!(s.found.is_empty() && s.restarts == 1);
        s.restarts = MAX_RESTARTS - 1;
        s.take(0, &page, 4, &front);
        assert_eq!(s.take(1, &[comment("4", 9, "a", &[]), comment("4", 9, "a", &[])], 4, &front), ScanStep::Unstable, "a repeated id");
        s.resume();
        assert_eq!(s.next(), ScanStep::Fetch(0));
        // An empty first page of a list that says it has comments isn't the end.
        let mut s = Scan::new(1, front.clone());
        assert_eq!(s.take(0, &[], 3, &front), ScanStep::Fetch(0));
        assert!(!s.done && s.restarts == 1 && s.reads(1, &front) && !s.reads(1, &Frontier::default()));
    }

    #[test]
    fn column_entry_is_the_last_move_in_from_outside() {
        let ch = |at, from: &str, to: &str| StatusChange { at_ms: at, from: from.into(), to: to.into() };
        // Columns: 1 → 0, 2 and 3 → 1 (one column, two statuses), 9 → none.
        let column = |s: &str| match s {
            "1" => Some(0),
            "2" | "3" => Some(1),
            _ => None,
        };
        let changes = [ch(10, "1", "2"), ch(20, "2", "3"), ch(30, "3", "1"), ch(40, "9", "2"), ch(50, "2", "3")];
        assert_eq!(column_entry(&changes, "3", 0, column), Some(40), "a status with no column counts as outside; a move within doesn't");
        assert_eq!(column_entry(&[], "2", 5, column), Some(5), "created in the column, never moved");
        assert_eq!(column_entry(&[ch(10, "3", "2")], "2", 5, column), Some(5), "created in it, moved only within");
        assert_eq!(column_entry(&[ch(10, "9", "9")], "2", 5, column), None, "never entered it");
        assert_eq!(column_entry(&[], "9", 5, column), None, "not on the board");
    }

    #[test]
    fn reopening_and_median() {
        let ch = |at, from: &str, to: &str| StatusChange { at_ms: at, from: from.into(), to: to.into() };
        let category = |s: &str| Some(if s == "d" { Category::Done } else { Category::InProgress });
        assert_eq!(reopened(&[ch(1, "a", "d"), ch(2, "d", "a"), ch(3, "a", "d"), ch(4, "d", "b")], category), Some(4));
        assert_eq!(reopened(&[ch(1, "a", "d")], category), None);
        assert_eq!(median(vec![5, 1, 4, 2]), None);
        assert_eq!(median(vec![5, 1, 4, 2, 3]), Some(3));
        assert_eq!(median(vec![6, 5, 1, 4, 2, 3]), Some(3));
    }

    #[test]
    fn assembled_facts_read_bonds_blocks_columns_and_reopenings() {
        use crate::board::Column;
        use crate::settings::LinkRule;
        let link = |id: &str, type_id: &str, side: Side, key: &str, done: bool| Link {
            id: id.into(),
            type_id: type_id.into(),
            other_side: side,
            relation: String::new(),
            issue_id: format!("9{id}"),
            key: key.into(),
            summary: String::new(),
            status: Some(Status { id: "d".into(), name: "x".into(), category: if done { Category::Done } else { Category::InProgress } }),
            kind: None,
            priority: None,
        };
        let row = |id: &str, status: &str, links: Vec<Link>| {
            let mut c = card("High", Category::InProgress);
            c.id = id.into();
            c.key = format!("PAG-{id}");
            c.status.id = status.into();
            Gathered { card: c, links, subtasks: vec![], due_day: Some(3), flagged: id == "1", sprint_end_ms: None, changes: None }
        };
        let rows: Vec<Gathered> = vec![
            row("1", "r", vec![link("1", "fix", Side::Inward, "PAG-100", false), link("2", "fix", Side::Inward, "PAG-101", true), link("3", "blk", Side::Outward, "PAG-200", false), link("4", "blk", Side::Inward, "PAG-201", false), Link { status: None, ..link("5", "blk", Side::Outward, "PAG-202", false) }]),
            row("2", "r", vec![]),
            row("3", "r", vec![]),
            row("4", "r", vec![]),
            row("5", "r", vec![]),
            row("6", "q", vec![]),
        ];
        let corrections = Corrections { types: None, links: vec![LinkRule { type_id: "fix".into(), parent_side: Side::Inward }] };
        let w = Weights::default();
        let board = Board { id: 7, name: "B".into(), columns: vec![Column { name: "Code Review".into(), statuses: vec!["r".into()], max: None }, Column { name: "Feito".into(), statuses: vec!["d".into()], max: None }], filter_id: None, sub_query: String::new() };
        let boards: HashMap<String, Board> = ["1", "2", "3", "4", "5"].iter().map(|i| ((*i).to_owned(), board.clone())).collect();
        let ch = |at, from: &str, to: &str| StatusChange { at_ms: at, from: from.into(), to: to.into() };
        let mut changes: HashMap<String, Vec<StatusChange>> = HashMap::new();
        for (i, days) in [("1", 10), ("2", 1), ("3", 2), ("4", 3), ("5", 4)] {
            changes.insert(i.into(), vec![ch(NOW - 20 * DAY_MS, "r", "d"), ch(NOW - days * DAY_MS, "d", "r")]);
        }
        changes.insert("6".into(), vec![]);
        let categories: HashMap<String, Category> = [("d".to_owned(), Category::Done), ("r".to_owned(), Category::InProgress)].into();
        let ctx = Context { corrections: &corrections, weights: &w, blocks_type: Some("blk"), boards: &boards, undecided: &HashSet::new(), changes: &changes, categories: &categories, now_ms: NOW };
        let f = assemble(&rows, &ctx, &mut Samples::new());
        assert_eq!(f[0].corrects, ["PAG-100", "PAG-101"], "a done parent's correction is still one");
        assert_eq!(f[0].blocks, ["PAG-200"], "only the blocking end, with its status known open");
        assert!(f[0].flagged && f[0].due_day == Some(3));
        assert_eq!(f[0].column, Some(ColumnTime { column: "Code Review".into(), since_ms: NOW - 10 * DAY_MS, median_ms: 3 * DAY_MS, limit: false, statuses: vec!["r".into()], board: true }), "the median of five");
        assert_eq!(f[0].reopened_ms, Some(NOW - 10 * DAY_MS));
        // Off the board, alone in its status, in progress: the fixed 5 d; created there.
        assert_eq!(f[5].column, Some(ColumnTime { column: "Em andamento".into(), since_ms: NOW - 30 * DAY_MS, median_ms: 5 * DAY_MS, limit: true, statuses: vec!["q".into()], board: false }));
        // The columns reordered: what was seen in "Code Review" still counts for it.
        let mut samples = Samples::new();
        assemble(&rows, &ctx, &mut samples);
        let mut moved = board.clone();
        moved.columns.reverse();
        let boards: HashMap<String, Board> = [("1".to_owned(), moved)].into();
        let f = assemble(&rows[..1], &Context { boards: &boards, ..ctx }, &mut samples);
        assert_eq!(f[0].column.as_ref().map(|c| (c.median_ms, c.limit)), Some((3 * DAY_MS, false)));
    }

    #[test]
    fn a_column_s_median_counts_the_cards_seen_there_before() {
        let mut c = card("", Category::InProgress);
        c.status.id = "s".into();
        let rows = vec![Gathered { card: c, links: vec![], subtasks: vec![], due_day: None, flagged: false, sprint_end_ms: None, changes: None }];
        let changes: HashMap<String, Vec<StatusChange>> = [("1".to_owned(), vec![StatusChange { at_ms: NOW - 10 * DAY_MS, from: "x".into(), to: "s".into() }])].into();
        let (corrections, w, boards, categories) = (Corrections::default(), Weights::default(), HashMap::new(), HashMap::new());
        let ctx = Context { corrections: &corrections, weights: &w, blocks_type: None, boards: &boards, undecided: &HashSet::new(), changes: &changes, categories: &categories, now_ms: NOW };
        // Five cards seen in the column before, two days each; one seen too long ago.
        let mut samples = Samples::new();
        let place = samples.entry("status:PAG:s".into()).or_default();
        for i in 0..5 {
            place.insert(format!("o{i}"), Sample { since_ms: NOW - 5 * DAY_MS, seen_ms: NOW - 3 * DAY_MS, version_ms: 0 });
        }
        place.insert("old".into(), Sample { since_ms: NOW - 90 * DAY_MS, seen_ms: NOW - 40 * DAY_MS, version_ms: 0 });
        let f = assemble(&rows, &ctx, &mut samples);
        assert_eq!(f[0].column.as_ref().map(|c| (c.median_ms, c.limit)), Some((2 * DAY_MS, false)));
        assert!(samples["status:PAG:s"].contains_key("1") && !samples["status:PAG:s"].contains_key("old"));
        // Its board unknown: no time in column at all (not its status's).
        let undecided: HashSet<String> = ["1".to_owned()].into();
        let f = assemble(&rows, &Context { undecided: &undecided, ..ctx }, &mut samples);
        assert_eq!(f[0].column, None);
    }

    #[test]
    fn a_row_s_comments_count_from_my_reading_now() {
        use crate::state_db::Read;
        let c = card("", Category::InProgress);
        let row = Row { card: c.clone(), facts: Facts::default(), found: vec![comment("5", 100, "ana", &["me"]), comment("6", 200, "bia", &[])], partial: false };
        assert_eq!(row.facts(None, "me"), Facts::default(), "never read here: nothing to compare with");
        let before = Read { version_ms: c.updated_ms - 1, frontier: Frontier { ms: 50, id: "1".into() } };
        let f = row.facts(Some(&before), "me");
        assert_eq!(f.comment, Some(NewComment { author: "bia Silva".into(), at_ms: 200, mention: Some(Mention { author: "ana Silva".into(), at_ms: 100 }) }));
        let mid = Read { version_ms: c.updated_ms - 1, frontier: Frontier { ms: 100, id: "5".into() } };
        assert!(row.facts(Some(&mid), "me").comment.unwrap().mention.is_none(), "the mention was read");
        let after = Read { version_ms: c.updated_ms, frontier: Frontier { ms: 100, id: "5".into() } };
        assert_eq!(row.facts(Some(&after), "me"), Facts::default(), "read since");
        let partial = Row { partial: true, found: vec![], ..row };
        let f = partial.facts(Some(&before), "me");
        assert!(f.comments_partial && f.comment.is_some_and(|c| c.author.is_empty()));
    }

    #[test]
    fn turns_are_the_moments_the_score_moves_alone() {
        let c = card("", Category::ToDo);
        let f = Facts { column: Some(ColumnTime { column: "X".into(), since_ms: NOW - 3 * DAY_MS, median_ms: DAY_MS, limit: false, statuses: Vec::new(), board: false }), reopened_ms: Some(NOW - DAY_MS), sprint_end_ms: Some(NOW + 3 * DAY_MS), ..Facts::default() };
        let t = turns(&c, &f, &Weights::default(), NOW, &tz());
        let midnight = tz().at(tz().day(NOW) + 1, 0);
        assert_eq!(t, [midnight, NOW + DAY_MS, NOW + 6 * DAY_MS, NOW + DAY_MS, NOW + 3 * DAY_MS]);
    }
}
