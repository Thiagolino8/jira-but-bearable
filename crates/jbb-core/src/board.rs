//! A board's columns, and how to walk a card forward through them when its workflow has no
//! transition straight to the column wanted.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::model::{Status, Transition};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardSummary {
    pub id: u64,
    pub name: String,
    /// `scrum`, `kanban` or `simple` (a team-managed board, sprints on or off).
    pub kind: String,
}

/// One column of a board: the workflow statuses mapped to it, by id.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Column {
    pub name: String,
    pub statuses: Vec<String>,
    /// The most cards the column should hold (Jira's WIP limit), when the board limits by count.
    #[serde(default)]
    pub max: Option<u32>,
}

impl Column {
    /// Whether a card of a project whose workflows use statuses `live` (empty: not known) can
    /// stand here: one of the column's statuses is among them. A column of statuses deleted from
    /// Jira, or only other projects', never holds it.
    pub fn takes(&self, live: &[Status]) -> bool {
        !self.statuses.is_empty() && (live.is_empty() || self.statuses.iter().any(|id| live.iter().any(|s| s.id == *id)))
    }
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

    /// The columns after the one holding `status_id` that a card can reach (see
    /// [`Column::takes`], with `live`), with their index: the "Avançar até" destinations.
    pub fn later_columns(&self, status_id: &str, live: &[Status]) -> Vec<(usize, &Column)> {
        let Some(current) = self.column_of(status_id) else { return Vec::new() };
        self.columns.iter().enumerate().skip(current + 1).filter(|(_, c)| c.takes(live)).collect()
    }
}

/// A project's boards `known`, with what a reading in part brought (`read`): each board read
/// takes its place, the ones it left out stay, and the new ones go last. The order holds, so the
/// board picked by position stays the same.
pub fn merge_read(known: &mut Vec<Board>, read: Vec<Board>) {
    for b in read {
        match known.iter_mut().find(|k| k.id == b.id) {
            Some(k) => *k = b,
            None => known.push(b),
        }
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

    #[test]
    fn prefers_the_target_column_then_a_single_way_on() {
        let b = board();
        let cases: [(_, _, _, &[_], &[_]); 6] = [
            ("direct wins", 0, 2, &["2", "4"], &["t4"]),
            ("past the target", 0, 2, &["2", "6"], &["t2"]),
            ("inside a column", 1, 3, &["1", "3"], &["t3"]),
            ("same and next column", 1, 3, &["3", "4"], &["t3", "t4"]),
            ("two later columns", 0, 4, &["2", "4"], &["t2", "t4"]),
            ("two direct transitions", 0, 1, &["1", "2", "3"], &["t2", "t3"]),
        ];
        for (name, current, target, statuses, expected) in cases {
            let transitions: Vec<_> = statuses.iter().map(|id| to(id)).collect();
            match (next_step(&b, current, target, &transitions, &HashSet::new()), expected) {
                (Step::Go(t), [id]) => assert_eq!(&t.id, id, "{name}"),
                (Step::Ambiguous(ts), [_, _, ..]) => assert_eq!(ts.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), expected, "{name}"),
                (step, _) => panic!("{name}: {step:?}"),
            }
        }
    }

    #[test]
    fn never_moves_back_past_the_target_or_to_a_status_seen() {
        let b = board();
        // Back to "A fazer", an unmapped status, past "Revisão", and "3" already walked through.
        let seen = HashSet::from(["3".to_owned()]);
        assert_eq!(next_step(&b, 1, 2, &[to("1"), to("3"), to("99"), to("5")], &seen), Step::Stuck);
    }

    #[test]
    fn later_columns_skips_empty_columns_without_renumbering_destinations() {
        let mut b = board();
        b.columns[1].statuses.push(String::new());
        b.columns.insert(2, Column { name: "Sem status".into(), statuses: vec![], max: None });
        for (status, index) in [("3", Some(1)), ("4", Some(3)), ("", None), ("99", None)] {
            assert_eq!(b.column_of(status), index, "{status:?}");
            assert_eq!(b.shows(status), index.is_some(), "{status:?}");
        }
        let destinations = |live: &[Status]| b.later_columns("3", live).into_iter().map(|(i, c)| (i, c.name.clone())).collect::<Vec<_>>();
        let named = |pairs: &[(usize, &str)]| pairs.iter().map(|&(i, n)| (i, n.to_owned())).collect::<Vec<_>>();
        assert_eq!(destinations(&[]), named(&[(3, "Revisão"), (4, "QA"), (5, "Feito")]));
        assert!(b.later_columns("99", &[]).is_empty());
        // The project's workflows known: a column of only statuses they don't use (QA's, deleted
        // from Jira) never holds the card, and isn't offered.
        let live: Vec<Status> = ["1", "2", "3", "4", "6"].iter().map(|&id| to(id).to).collect();
        assert_eq!(destinations(&live), named(&[(3, "Revisão"), (5, "Feito")]));
    }

    #[test]
    fn the_predicate_joins_filter_and_sub_filter() {
        let sub = "fixVersion in unreleasedVersions() OR fixVersion is EMPTY";
        for (filter, query, expected) in [
            (Some(10), "", Some("filter = 10")),
            (Some(10), "  ", Some("filter = 10")),
            (Some(10), sub, Some("filter = 10 AND (fixVersion in unreleasedVersions() OR fixVersion is EMPTY)")),
            (None, sub, None),
        ] {
            let b = Board { filter_id: filter, sub_query: query.into(), ..board() };
            assert_eq!(b.predicate().as_deref(), expected);
        }
    }
}
