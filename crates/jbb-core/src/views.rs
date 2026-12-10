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

pub const MY_WORK: View = View { id: "mine", title: "Meu trabalho", hint: "Atribuídos a mim e não concluídos", jql: "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC", unscoped: "" };

/// The desktop's optional scope for Meu trabalho, opened through its own control.
pub const ALL_WORK: View = View {
    id: "all-work",
    title: MY_WORK.title,
    hint: "Cards não concluídos de todos os responsáveis, inclusive sem responsável",
    jql: "project in ({projects}) AND statusCategory != Done ORDER BY updated DESC",
    unscoped: "",
};

/// `{projects}` is replaced by the projects of the person's own work (see [`jql_for`]).
pub const VIEWS: &[View] = &[
    MY_WORK,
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

/// Every built-in list the desktop opens: [`VIEWS`] and its own [`ALL_WORK`]. What reads them all
/// (the cache at launch) goes through here, so none is left out.
pub fn desktop() -> impl Iterator<Item = &'static View> {
    VIEWS.iter().chain(std::iter::once(&ALL_WORK))
}

/// The projects that scope the lists, as one canonical set: sorted, each once. The same projects
/// always make the same JQL (the cache's key for a list's answer), whatever order they came in.
pub fn scope(keys: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut keys: Vec<String> = keys.into_iter().collect();
    keys.sort_unstable();
    keys.dedup();
    keys
}

/// The view's JQL with `{projects}` filled in. Without known projects, the project clause becomes
/// the view's `unscoped` clause, or is removed when the clause is empty.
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
        let cases: [(_, &[_], _); 5] = [
            ("up-for-grabs", &[], "sprint in openSprints() AND assignee is EMPTY AND statusCategory = \"To Do\" ORDER BY rank"),
            ("sprint", &[], "sprint in openSprints() AND assignee = currentUser() ORDER BY rank"),
            ("sprint", &["PAG"], "sprint in openSprints() AND project in (\"PAG\") ORDER BY rank"),
            ("sprint", &["PAG", "OPS"], "sprint in openSprints() AND project in (\"PAG\", \"OPS\") ORDER BY rank"),
            ("up-for-grabs", &["PAG"], "sprint in openSprints() AND project in (\"PAG\") AND assignee is EMPTY AND statusCategory = \"To Do\" ORDER BY rank"),
        ];
        for (view, projects, expected) in cases {
            let projects: Vec<_> = projects.iter().map(|p| (*p).to_owned()).collect();
            assert_eq!(jql_for(find(view).unwrap(), &projects), expected, "{view}: {projects:?}");
        }
    }

    #[test]
    fn the_same_projects_in_any_order_make_the_same_jql() {
        let keys = |ks: &[&str]| ks.iter().map(|k| (*k).to_owned()).collect::<Vec<_>>();
        let a = scope(keys(&["VUL", "ACC", "PROD", "ACC"]));
        let b = scope(keys(&["ACC", "PROD", "VUL"]));
        assert_eq!(a, keys(&["ACC", "PROD", "VUL"]));
        for view in desktop().filter(|v| v.jql.contains("{projects}")) {
            assert_eq!(jql_for(view, &a), jql_for(view, &b), "{}", view.id);
        }
    }

    #[test]
    fn the_desktop_reads_every_view_and_all_work() {
        let ids: Vec<_> = desktop().map(|v| v.id).collect();
        assert!(ids.contains(&ALL_WORK.id));
        assert!(VIEWS.iter().all(|v| ids.contains(&v.id)));
    }
}
