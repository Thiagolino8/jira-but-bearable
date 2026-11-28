//! A board's columns, and how to walk a card forward through them when its workflow has no
//! transition straight to the column wanted.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::model::Transition;

/// One column of a board: the workflow statuses mapped to it, by id.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Column {
    pub name: String,
    pub statuses: Vec<String>,
    /// The most cards the column should hold (Jira's WIP limit), when the board limits by count.
    #[serde(default)]
    pub max: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Board {
    pub id: u64,
    pub name: String,
    pub columns: Vec<Column>,
    /// The saved filter that picks the board's cards; `None` when the configuration didn't say.
    #[serde(default)]
    pub filter_id: Option<u64>,
    /// A Kanban board's sub-filter (`subQuery`), narrowing the filter; empty when there's none.
    #[serde(default)]
    pub sub_query: String,
}

impl Board {
    /// The JQL that picks the board's cards, before their statuses count: `filter = <id>`, and the
    /// sub-filter when there is one. `None` without a filter to name.
    pub fn predicate(&self) -> Option<String> {
        let filter = format!("filter = {}", self.filter_id?);
        let sub = self.sub_query.trim();
        Some(if sub.is_empty() { filter } else { format!("{filter} AND ({sub})") })
    }

    /// Whether a card the predicate picks, in status `status_id`, is on the board: only statuses
    /// mapped to a column are.
    pub fn shows(&self, status_id: &str) -> bool {
        self.column_of(status_id).is_some()
    }

    /// The column holding the status `id`, if the board shows it.
    pub fn column_of(&self, status_id: &str) -> Option<usize> {
        if status_id.is_empty() {
            return None;
        }
        self.columns.iter().position(|c| c.statuses.iter().any(|s| s == status_id))
    }

    /// The columns after the one holding `status_id` that a card can reach (each maps some
    /// status), with their index: the "Avançar até" destinations.
    pub fn later_columns(&self, status_id: &str) -> Vec<(usize, &Column)> {
        let Some(current) = self.column_of(status_id) else { return Vec::new() };
        self.columns.iter().enumerate().skip(current + 1).filter(|(_, c)| !c.statuses.is_empty()).collect()
    }
}

/// What to do next on the way to a column.
#[derive(Debug, PartialEq)]
pub enum Step<'a> {
    Go(&'a Transition),
    /// Nothing available moves the card toward the column.
    Stuck,
    /// More than one way on and no telling which leads there: the person picks.
    Ambiguous(Vec<&'a Transition>),
}

/// The next move from column `current` toward column `target` (further right), never to a status
/// in `visited` nor backward nor past the target. A single transition into `target` is taken
/// even beside others; otherwise the move is taken only when it is the one way on (to a later
/// column or another status of the same one, as workflows chaining statuses inside a column
/// need). Any choice between ways is the person's: a branch may dead-end. `visited` grows each
/// step, so a walk always ends.
pub fn next_step<'a>(board: &Board, current: usize, target: usize, available: &'a [Transition], visited: &HashSet<String>) -> Step<'a> {
    let toward: Vec<(usize, &Transition)> = available
        .iter()
        .filter(|t| !visited.contains(&t.to.id))
        .filter_map(|t| board.column_of(&t.to.id).filter(|&c| c >= current && c <= target).map(|c| (c, t)))
        .collect();
    let into: Vec<&Transition> = toward.iter().filter(|(c, _)| *c == target).map(|(_, t)| *t).collect();
    let pick = if into.is_empty() { toward.into_iter().map(|(_, t)| t).collect() } else { into };
    match pick.as_slice() {
        [] => Step::Stuck,
        [t] => Step::Go(t),
        _ => Step::Ambiguous(pick),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Category, Status};

    fn board() -> Board {
        let col = |name: &str, ids: &[&str]| Column { name: name.into(), statuses: ids.iter().map(|s| (*s).to_owned()).collect(), max: None };
        Board {
            id: 1,
            name: "PAG".into(),
            columns: vec![col("A fazer", &["1"]), col("Fazendo", &["2", "3"]), col("Revisão", &["4"]), col("QA", &["5"]), col("Feito", &["6"])],
            filter_id: Some(10),
            sub_query: String::new(),
        }
    }

    fn to(id: &str) -> Transition {
        Transition { id: format!("t{id}"), name: format!("ir para {id}"), to: Status { id: id.into(), name: id.into(), category: Category::InProgress } }
    }

    fn go(s: Step<'_>) -> Option<&str> {
        if let Step::Go(t) = s { Some(t.to.id.as_str()) } else { None }
    }

    #[test]
    fn prefers_the_target_column_then_a_single_way_on() {
        let b = board();
        let none = HashSet::new();
        assert_eq!(go(next_step(&b, 0, 2, &[to("2"), to("4"), to("6")], &none)), Some("4"));
        assert_eq!(go(next_step(&b, 0, 3, &[to("2"), to("6")], &none)), Some("2"));
        // A chain inside "Fazendo" (2 → 3) before the next column opens up.
        assert_eq!(go(next_step(&b, 1, 3, &[to("1"), to("3")], &none)), Some("3"));
        // A step inside the column beside one to the next column: the person picks.
        assert!(matches!(next_step(&b, 1, 3, &[to("3"), to("4")], &none), Step::Ambiguous(_)));
    }

    #[test]
    fn two_ways_on_are_left_to_the_person() {
        let b = board();
        let ts = [to("2"), to("4")];
        let s = next_step(&b, 0, 4, &ts, &HashSet::new());
        assert!(matches!(s, Step::Ambiguous(ref ts) if ts.len() == 2), "{s:?}");
    }

    #[test]
    fn never_moves_back_past_the_target_or_to_a_status_seen() {
        let b = board();
        // Back to "A fazer", an unmapped status, past "Revisão", and "3" already walked through.
        let seen = HashSet::from(["3".to_owned()]);
        assert_eq!(next_step(&b, 1, 2, &[to("1"), to("3"), to("99"), to("5")], &seen), Step::Stuck);
    }

    #[test]
    fn finds_the_column_of_a_status() {
        let b = board();
        assert_eq!(b.column_of("3"), Some(1));
        assert_eq!(b.column_of(""), None);
        assert_eq!(b.column_of("99"), None);
        assert!(b.shows("4") && !b.shows("99"));
    }

    #[test]
    fn the_predicate_joins_filter_and_sub_filter() {
        let mut b = board();
        assert_eq!(b.predicate().as_deref(), Some("filter = 10"));
        b.sub_query = "fixVersion in unreleasedVersions() OR fixVersion is EMPTY".into();
        assert_eq!(b.predicate().as_deref(), Some("filter = 10 AND (fixVersion in unreleasedVersions() OR fixVersion is EMPTY)"));
        b.filter_id = None;
        assert_eq!(b.predicate(), None);
    }
}
