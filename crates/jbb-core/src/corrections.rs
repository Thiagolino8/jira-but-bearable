//! Which cards are corrections of which: the one answer the inbox and the rules share.
//!
//! A correction has a correction type ([`Corrections::is_type`]) **and** a bond to its parent:
//! a link of a configured type with the parent on the configured end, or, for a subtask, its
//! parent. A bug with neither isn't a correction. One correction may have several parents, and a
//! parent several corrections.
//!
//! This reads the cards as they are now. When a bond began and what type a card had at a given
//! moment come from the changelog, for the rules' events.

use crate::model::{Card, Category, Link, Side};
use crate::settings::Corrections;

/// A bond between a correction and its parent, seen from one of them: the other issue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bond {
    pub issue_id: String,
    pub key: String,
    pub via: Via,
    /// The other issue is done (its status in the Done category), as far as the reading tells.
    pub done: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Via {
    /// The issue link with this id.
    Link(String),
    /// A subtask's parent.
    Parent,
}

impl Side {
    pub fn opposite(self) -> Self {
        match self {
            Self::Inward => Self::Outward,
            Self::Outward => Self::Inward,
        }
    }
}

impl Corrections {
    /// The parents `card` is a correction of, given its links: none unless its type is a
    /// correction type. The parent's own state isn't read here (`done` says only what the link
    /// carries; a subtask's parent is taken as open).
    pub fn parents(&self, card: &Card, links: &[Link]) -> Vec<Bond> {
        if !self.is_type(&card.kind) {
            return Vec::new();
        }
        let mut out: Vec<Bond> = links
            .iter()
            .filter(|l| self.links.iter().any(|r| r.type_id == l.type_id && r.parent_side == l.other_side))
            .map(|l| Bond { issue_id: l.issue_id.clone(), key: l.key.clone(), via: Via::Link(l.id.clone()), done: done(l) })
            .collect();
        if card.kind.subtask
            && let Some(p) = &card.parent
        {
            out.push(Bond { issue_id: p.id.clone(), key: p.key.clone(), via: Via::Parent, done: false });
        }
        out
    }

    /// The corrections of `parent`, given its links and children: linked issues of a correction
    /// type on the correction's end of a configured link, and subtasks of a correction type whose
    /// own parent is still `parent` (a child list can be older than the child's move).
    pub fn of_parent(&self, parent: &Card, links: &[Link], children: &[Card]) -> Vec<Bond> {
        let linked = links.iter().filter(|l| {
            l.kind.as_ref().is_some_and(|k| self.is_type(k)) && self.links.iter().any(|r| r.type_id == l.type_id && r.parent_side.opposite() == l.other_side)
        });
        let mut out: Vec<Bond> = linked.map(|l| Bond { issue_id: l.issue_id.clone(), key: l.key.clone(), via: Via::Link(l.id.clone()), done: done(l) }).collect();
        out.extend(
            children
                .iter()
                .filter(|c| c.kind.subtask && self.is_type(&c.kind))
                .filter(|c| c.parent.as_ref().is_some_and(|p| if p.id.is_empty() || parent.id.is_empty() { p.key == parent.key } else { p.id == parent.id }))
                .map(|c| Bond { issue_id: c.id.clone(), key: c.key.clone(), via: Via::Parent, done: c.status.category == Category::Done }),
        );
        out
    }
}

fn done(l: &Link) -> bool {
    l.status.as_ref().is_some_and(|s| s.category == Category::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{IssueType, ParentRef, Status};
    use crate::settings::LinkRule;
    use crate::test_support;

    fn kind(name: &str, subtask: bool) -> IssueType {
        IssueType { subtask, level: if subtask { -1 } else { 0 }, ..test_support::issue_type("", name) }
    }

    fn card(key: &str, kind: IssueType, parent: Option<&str>) -> Card {
        Card {
            id: format!("id-{key}"),
            kind,
            parent: parent.map(|k| ParentRef { id: format!("id-{k}"), key: k.into(), summary: String::new() }),
            ..test_support::card(key)
        }
    }

    fn link(id: &str, type_id: &str, side: Side, key: &str, kind: IssueType, category: Category) -> Link {
        Link {
            id: id.into(),
            type_id: type_id.into(),
            other_side: side,
            relation: String::new(),
            issue_id: format!("id-{key}"),
            key: key.into(),
            summary: String::new(),
            status: Some(Status { id: "9".into(), name: String::new(), category }),
            kind: Some(kind),
            priority: None,
        }
    }

    fn rules() -> Corrections {
        // "10003": the correction "is caused by" the parent, which sits on the inward end.
        Corrections { types: None, links: vec![LinkRule { type_id: "10003".into(), parent_side: Side::Inward }] }
    }

    #[test]
    fn a_correction_needs_its_type_and_a_configured_bond() {
        let bug = card("PAG-2", kind("Bug", false), None);
        let to_parent = link("1", "10003", Side::Inward, "PAG-1", kind("História", false), Category::InProgress);
        let wrong_end = link("2", "10003", Side::Outward, "PAG-3", kind("História", false), Category::ToDo);
        let other_type = link("3", "10000", Side::Inward, "PAG-4", kind("História", false), Category::ToDo);
        let got = rules().parents(&bug, &[to_parent.clone(), wrong_end, other_type]);
        assert_eq!(got, [Bond { issue_id: "id-PAG-1".into(), key: "PAG-1".into(), via: Via::Link("1".into()), done: false }]);
        // Not a correction type: no parents, whatever the links.
        assert!(rules().parents(&card("PAG-5", kind("Tarefa", false), None), std::slice::from_ref(&to_parent)).is_empty());
        // A bug with no bond isn't a correction either.
        assert!(rules().parents(&bug, &[]).is_empty());
        // Unconfigured links: none count.
        assert!(Corrections::default().parents(&bug, &[to_parent]).is_empty());
    }

    #[test]
    fn a_subtask_of_a_correction_type_corrects_its_parent() {
        let sub = card("PAG-8", kind("Bug", true), Some("PAG-1"));
        assert_eq!(rules().parents(&sub, &[]), [Bond { issue_id: "id-PAG-1".into(), key: "PAG-1".into(), via: Via::Parent, done: false }]);
        assert!(rules().parents(&card("PAG-9", kind("Subtarefa", true), Some("PAG-1")), &[]).is_empty());
    }

    #[test]
    fn a_parent_finds_its_corrections_from_the_other_end() {
        // From the parent, the correction sits on the outward end of the same link.
        let open = link("1", "10003", Side::Outward, "PAG-2", kind("Bug", false), Category::ToDo);
        let closed = link("2", "10003", Side::Outward, "PAG-3", kind("Bug", false), Category::Done);
        let not_bug = link("3", "10003", Side::Outward, "PAG-4", kind("Tarefa", false), Category::ToDo);
        let mut done_sub = card("PAG-6", kind("Bug", true), Some("PAG-1"));
        done_sub.status.category = Category::Done;
        // PAG-10 moved to another parent since the child list was read.
        let children = [card("PAG-5", kind("Bug", true), Some("PAG-1")), done_sub, card("PAG-7", kind("Bug", false), Some("PAG-1")), card("PAG-10", kind("Bug", true), Some("PAG-11"))];
        let parent = card("PAG-1", kind("História", false), None);
        assert_eq!(rules().of_parent(&parent, &[open, closed, not_bug], &children), [
            Bond { issue_id: "id-PAG-2".into(), key: "PAG-2".into(), via: Via::Link("1".into()), done: false },
            Bond { issue_id: "id-PAG-3".into(), key: "PAG-3".into(), via: Via::Link("2".into()), done: true },
            Bond { issue_id: "id-PAG-5".into(), key: "PAG-5".into(), via: Via::Parent, done: false },
            Bond { issue_id: "id-PAG-6".into(), key: "PAG-6".into(), via: Via::Parent, done: true },
        ]);
    }

    #[test]
    fn parent_matching_uses_id_across_key_changes_and_key_when_ids_are_missing() {
        for (name, parent_id, ref_id, ref_key, matches) in [
            ("old key", "41", "41", "OLD-1", true),
            ("reused key", "41", "99", "PAG-1", false),
            ("legacy reference", "41", "", "PAG-1", true),
            ("legacy parent", "", "41", "PAG-1", true),
            ("different keys without ids", "", "", "OLD-1", false),
        ] {
            let parent = Card { id: parent_id.into(), ..card("PAG-1", kind("Story", false), None) };
            let sub = Card {
                parent: Some(ParentRef { id: ref_id.into(), key: ref_key.into(), summary: String::new() }),
                ..card("PAG-8", kind("Bug", true), None)
            };
            let expected = matches.then(|| Bond { issue_id: sub.id.clone(), key: sub.key.clone(), via: Via::Parent, done: false });
            assert_eq!(rules().of_parent(&parent, &[], &[sub]), expected.into_iter().collect::<Vec<_>>(), "{name}");
        }
    }
}
