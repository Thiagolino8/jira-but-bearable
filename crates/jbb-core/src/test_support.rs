use crate::model::{Card, Category, Comment, Detail, IssueType, Status};

pub fn card(key: &str) -> Card {
    Card {
        key: key.into(),
        id: String::new(),
        summary: String::new(),
        status: Status { id: "1".into(), name: "To Do".into(), category: Category::ToDo },
        kind: issue_type("1", "Task"),
        priority: None,
        priority_id: String::new(),
        assignee: None,
        reporter: None,
        project_key: String::new(),
        project_id: String::new(),
        project_name: String::new(),
        parent: None,
        labels: vec![],
        created_ms: 0,
        updated_ms: 0,
    }
}

pub fn issue_type(id: &str, name: &str) -> IssueType {
    IssueType { id: id.into(), name: name.into(), subtask: false, level: 0 }
}

pub fn comment(id: &str, created_ms: i64) -> Comment {
    Comment { id: id.into(), author: None, created_ms, edited: false, body: String::new(), mentions: vec![], mention_names: vec![] }
}

/// What Jira answers for `card` with nothing else in it: no description, comments or children.
pub fn detail(card: Card) -> Detail {
    Detail {
        card,
        description: String::new(),
        comments: vec![],
        comments_total: 0,
        comments_partial: false,
        children: vec![],
        full_children: 0,
        children_partial: false,
        children_read_ms: 0,
        embedded_ids: vec![],
        links: vec![],
        attachments: vec![],
        components: vec![],
        fix_versions: vec![],
        sprint: None,
        points: None,
        due: None,
        resolution: None,
        fetched_ms: 0,
    }
}
