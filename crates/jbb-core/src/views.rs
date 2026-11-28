//! The lists a person doing the work opens every day, as JQL. Shared by the app's sidebar and
//! the MCP server's `jira_list` tool, so both name them the same way.

pub struct View {
    pub id: &'static str,
    pub title: &'static str,
    pub hint: &'static str,
    pub jql: &'static str,
    /// What `project in ({projects})` becomes while the person's projects aren't known yet.
    pub unscoped: &'static str,
}

/// `{projects}` is replaced by the projects of the person's own work (see [`jql_for`]).
pub const VIEWS: &[View] = &[
    View { id: "mine", title: "Meu trabalho", hint: "Atribuídos a mim e não concluídos", jql: "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC", unscoped: "" },
    View { id: "sprint", title: "Sprint atual", hint: "Tudo das sprints abertas dos meus projetos", jql: "sprint in openSprints() AND project in ({projects}) ORDER BY rank", unscoped: "assignee = currentUser()" },
    View { id: "up-for-grabs", title: "Livres na sprint", hint: "Sem responsável e ainda a fazer", jql: "sprint in openSprints() AND project in ({projects}) AND assignee is EMPTY AND statusCategory = \"To Do\" ORDER BY rank", unscoped: "" },
    View { id: "recent", title: "Vistos no Jira", hint: "Histórico de visualização do Jira", jql: "issuekey in issueHistory() ORDER BY lastViewed DESC", unscoped: "" },
    View { id: "watching", title: "Observando", hint: "Cards que eu sigo", jql: "watcher = currentUser() AND statusCategory != Done ORDER BY updated DESC", unscoped: "" },
    View { id: "reported", title: "Criados por mim", hint: "Reportados por mim", jql: "reporter = currentUser() ORDER BY created DESC", unscoped: "" },
    View { id: "done", title: "Entregues", hint: "Concluídos por mim nas últimas 2 semanas", jql: "assignee = currentUser() AND statusCategory = Done AND updated >= -14d ORDER BY updated DESC", unscoped: "" },
];

pub fn find(id: &str) -> Option<&'static View> {
    VIEWS.iter().find(|v| v.id == id)
}

/// The view's JQL with `{projects}` filled in. Without known projects, the project clause becomes
/// the view's `unscoped` one: the sprint shows the person's own cards, and cards up for grabs
/// come from every open sprint they can see.
pub fn jql_for(view: &View, projects: &[String]) -> String {
    if !view.jql.contains("{projects}") {
        return view.jql.to_owned();
    }
    if projects.is_empty() {
        return match view.unscoped {
            "" => view.jql.replace("project in ({projects}) AND ", ""),
            clause => view.jql.replace("project in ({projects})", clause),
        };
    }
    let list: Vec<String> = projects.iter().map(|p| crate::jira::jql_quote(p)).collect();
    view.jql.replace("{projects}", &list.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn up_for_grabs_works_before_projects_are_known() {
        let jql = jql_for(find("up-for-grabs").unwrap(), &[]);
        assert!(!jql.contains("currentUser") && !jql.contains("{projects}"), "{jql}");
        assert!(jql.contains("assignee is EMPTY"));
        assert!(jql_for(find("sprint").unwrap(), &[]).contains("assignee = currentUser()"));
        assert!(jql_for(find("sprint").unwrap(), &["PAG".into()]).contains("project in (\"PAG\")"));
    }
}
