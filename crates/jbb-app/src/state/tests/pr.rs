//! A card's pull request read here: its overview, checks and changed files in a dialog, the
//! browser only for what isn't on GitHub.

use jbb_core::github::{Check, Login, PrView};

use super::*;
use crate::state::{Menu, PrTab, Target};

/// The demo's first bound PR (see `demo::prs`).
const URL: &str = "https://github.com/org/pagamentos/pull/482";

const PATCH: &str = "diff --git a/src/pix.rs b/src/pix.rs
index 1..2 100644
--- a/src/pix.rs
+++ b/src/pix.rs
@@ -1,2 +1,2 @@
 fn a() {}
-fn b() {}
+fn c() {}
";

/// The demo, tall enough to show the open card's pull requests.
fn tall() -> Runtime<App> {
    runtime_with_size(scene_demo, (1320.0, 1440.0))
}

fn click(rt: &mut Runtime<App>, element: &str) {
    let (x, y) = rt.find(element).unwrap_or_else(|| panic!("{element} should be visible"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(TICK);
}

fn right_click(rt: &mut Runtime<App>, element: &str) {
    let (x, y) = rt.find(element).unwrap_or_else(|| panic!("{element} should be visible"));
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(TICK);
}

/// Presses the dialog's tab whose name starts with `name`.
fn tab(rt: &mut Runtime<App>, name: &str) {
    let [x, y, w, h] = rt
        .elements()
        .into_iter()
        .find(|e| e.role == "tab" && !e.exiting && e.label.as_deref().or(e.text.as_deref()).is_some_and(|l| l.starts_with(name)))
        .unwrap_or_else(|| panic!("tab {name}"))
        .rect;
    rt.pointer_down(x + w / 2.0, y + h / 2.0);
    rt.pointer_up(x + w / 2.0, y + h / 2.0);
    rt.frame(TICK);
}

fn shows(rt: &Runtime<App>, words: &str) -> bool {
    rt.elements().iter().any(|e| !e.exiting && (e.text.as_deref() == Some(words) || e.label.as_deref() == Some(words)))
}

fn read(number: u64) -> PrView {
    let check = |name: &str, conclusion: &str, url: &str| Check {
        status: Some("COMPLETED".into()),
        conclusion: Some(conclusion.into()),
        name: Some(name.into()),
        workflow_name: Some("CI".into()),
        details_url: Some(url.into()),
        started_at: Some(1_000),
        completed_at: Some(1_070),
        ..Check::default()
    };
    PrView {
        number,
        title: "Usa a validade da cobrança".into(),
        state: "OPEN".into(),
        is_draft: false,
        author: Some(Login { login: "ana-ribeiro".into() }),
        body: "Corrige o vencimento do QR code.".into(),
        base_ref_name: "main".into(),
        head_ref_name: "PAG-1214-x".into(),
        created_at: None,
        updated_at: None,
        merged_at: None,
        additions: 1,
        deletions: 1,
        changed_files: 1,
        review_decision: Some("APPROVED".into()),
        latest_reviews: Vec::new(),
        labels: Vec::new(),
        status_check_rollup: vec![check("Testes", "SUCCESS", "https://ci.example.com/ok"), check("Lint", "FAILURE", "https://ci.example.com/lint")],
        url: URL.into(),
    }
}

/// The PR the dialog waits on, as the engine was asked for it.
fn waited(rt: &Runtime<App>) -> u64 {
    let (url, req) = rt.state.engine.pull_request_waiting().expect("a reading asked for");
    assert_eq!(url, URL);
    assert_eq!(rt.state.pr.as_ref().map(|p| p.req), Some(req));
    req
}

#[test]
fn a_github_pr_opens_here_with_its_overview_checks_and_files() {
    let mut rt = tall();
    click(&mut rt, "pr-482");
    assert!(rt.take_url_requests().is_empty(), "not the browser");
    let req = waited(&rt);
    assert!(rt.find("pr-loading").is_some());
    assert!(shows(&rt, "Pull request #482"));

    // An older reading's answer is dropped.
    deliver(&mut rt, Ev::PullRequest { url: URL.into(), req: req - 1, result: Ok(read(1)) });
    assert!(rt.state.pr.as_ref().is_some_and(|p| p.view.is_none()));

    deliver(&mut rt, Ev::PullRequest { url: URL.into(), req, result: Ok(read(482)) });
    assert!(shows(&rt, "#482 Usa a validade da cobrança"));
    for words in ["Aberto", "Aprovado", "+1 −1", "1 arquivo", "Aberto por ana-ribeiro", "Corrige o vencimento do QR code."] {
        assert!(shows(&rt, words), "{words}");
    }

    tab(&mut rt, "Checks 2");
    assert_eq!(rt.state.pr.as_ref().map(|p| p.tab), Some(PrTab::Checks));
    assert!(shows(&rt, "1 falhou · 1 ok"));
    // Failing first; a press opens its log.
    let first = rt.find("pr-check-1").expect("the failing check").1;
    let second = rt.find("pr-check-0").expect("the passing check").1;
    assert!(first < second, "failing above passing");
    assert!(shows(&rt, "Lint, Falhou, CI · 1 min 10 s. Abrir no navegador"));
    click(&mut rt, "pr-check-1");
    assert_eq!(rt.take_url_requests(), ["https://ci.example.com/lint"]);

    tab(&mut rt, "Arquivos alterados 1");
    assert!(rt.find("pr-files-loading").is_some(), "the diff comes after the rest");
    deliver(&mut rt, Ev::PullRequestDiff { url: URL.into(), req, result: Ok(PATCH.into()) });
    assert_eq!(rt.state.pr_diff.files().len(), 1);
    assert!(rt.find("pr-diff").is_some());
    assert!(rt.elements().iter().any(|e| e.label.as_deref().is_some_and(|l| l.starts_with("src/pix.rs, 1 adições, 1 remoções"))));

    click(&mut rt, "pr-github");
    assert_eq!(rt.take_url_requests(), [URL]);
}

#[test]
fn a_failed_reading_says_why_and_reads_again() {
    let mut rt = tall();
    click(&mut rt, "pr-482");
    let req = waited(&rt);
    let why = "Entre no GitHub com gh auth login para ver os PRs do card.";
    deliver(&mut rt, Ev::PullRequest { url: URL.into(), req, result: Err(why.into()) });
    deliver(&mut rt, Ev::PullRequestDiff { url: URL.into(), req, result: Err(why.into()) });
    assert!(shows(&rt, why));
    tab(&mut rt, "Arquivos alterados");
    assert!(shows(&rt, why), "the files tab says it too");
    click(&mut rt, "pr-retry");
    let again = waited(&rt);
    assert!(again > req);
    assert!(rt.find("pr-files-loading").is_some());
    assert_eq!(rt.state.pr.as_ref().map(|p| p.tab), Some(PrTab::Files), "on the tab it was on");
}

#[test]
fn escape_closes_only_the_dialog_and_single_keys_act_not_behind_it() {
    let mut rt = tall();
    let card = rt.state.selected.clone();
    click(&mut rt, "pr-482");
    typed(&mut rt, "js");
    assert_eq!(rt.state.selected, card, "j moves nothing");
    assert!(rt.state.menu.is_none(), "s opens no status menu");
    press(&mut rt, Key::Escape, Mods::default());
    assert!(rt.state.pr.is_none());
    assert_eq!(rt.state.selected, card, "the card stays open");
    advance(&mut rt, 1.0);
    assert!(rt.find("pr-dialog").is_none());
}

#[test]
fn the_pr_menu_shows_it_here_or_on_github() {
    let mut rt = tall();
    right_click(&mut rt, "pr-482");
    assert!(matches!(&rt.state.menu, Some(Menu::Context(Target::Pr(url), _)) if url == URL));
    assert!(rt.find("ctx-open-url").is_some(), "Abrir no GitHub");
    click(&mut rt, "ctx-show-pr");
    assert!(rt.state.menu.is_none());
    waited(&rt);
}

#[test]
fn a_pr_jira_links_opens_here_on_github_and_in_the_browser_elsewhere() {
    use jbb_core::jira::{DevelopmentItem, DevelopmentItems, DevelopmentKind, DevelopmentSummary};

    let mut rt = tall();
    let issue = "10042".to_owned();
    let mut d = detail(&rt, TOP);
    d.card.id.clone_from(&issue);
    deliver(&mut rt, from_jira(d));
    let kind = DevelopmentKind::PullRequest;
    deliver(&mut rt, Ev::DevelopmentSummary { issue: issue.clone(), summary: Ok(DevelopmentSummary { pull_requests: 2, providers: [(kind, vec!["source".into()])].into(), ..Default::default() }) });
    deliver(&mut rt, Ev::Development { issue: issue.clone(), found: Ok(None) });
    click(&mut rt, "development-PullRequest");
    let req = rt.state.development[&issue].items[&kind].req;
    let item = |title: &str, url: &str| DevelopmentItem { title: title.into(), url: Some(url.into()), ..Default::default() };
    let elsewhere = "https://bitbucket.org/org/pagamentos/pull-requests/9";
    deliver(&mut rt, Ev::DevelopmentItems { issue, kind, req, result: Ok(DevelopmentItems { items: vec![item("No GitHub", URL), item("No Bitbucket", elsewhere)], partial: false }) });

    click(&mut rt, "development-PullRequest-1-link");
    assert_eq!(rt.take_url_requests(), [elsewhere]);
    assert!(rt.state.pr.is_none());
    click(&mut rt, "development-PullRequest-0-link");
    assert!(rt.take_url_requests().is_empty());
    waited(&rt);
}

#[test]
fn leaving_the_account_closes_the_dialog() {
    let mut rt = tall();
    click(&mut rt, "pr-482");
    let req = waited(&rt);
    deliver(&mut rt, Ev::PullRequestDiff { url: URL.into(), req, result: Ok(PATCH.into()) });
    assert_eq!(rt.state.pr_diff.files().len(), 1);
    rt.state.reset_account();
    assert!(rt.state.pr.is_none());
    assert!(rt.state.pr_diff.files().is_empty());
}

#[test]
fn a_pull_request_on_its_way_keeps_saying_so_whole_across_tabs() {
    let mut rt = demo();
    rt.state.open_pr("https://github.com/org/pagamentos/pull/42", &mut Tx::default());
    rt.invalidate();
    advance(&mut rt, 1.0);
    assert_eq!(drawn(&rt, "pr-loading"), Some(1.0));
    let pick = |rt: &mut Runtime<App>, tab: &str| {
        let t = rt.elements().into_iter().find(|e| e.text.as_deref() == Some(tab)).unwrap_or_else(|| panic!("the {tab} tab"));
        let (x, y) = (t.rect[0] + t.rect[2] / 2.0, t.rect[1] + t.rect[3] / 2.0);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(TICK);
    };
    // Another tab picked while it's read: the note stays whole, never fading back in.
    pick(&mut rt, "Checks");
    assert_eq!(rt.state.pr.as_ref().map(|p| p.tab), Some(crate::state::PrTab::Checks));
    assert_eq!(drawn(&rt, "pr-loading"), Some(1.0), "the pull request's note");
    pick(&mut rt, "Arquivos alterados");
    assert_eq!(rt.state.pr.as_ref().map(|p| p.tab), Some(crate::state::PrTab::Files));
    assert_eq!(drawn(&rt, "pr-files-loading"), Some(1.0), "the changed files' note");
}

#[test]
fn a_pull_request_s_dates_say_how_long_ago() {
    let mut rt = demo();
    rt.state.open_pr(URL, &mut Tx::default());
    let req = rt.state.pr.as_ref().unwrap().req;
    let now = crate::testing::NOW / 1000;
    let view = PrView {
        number: 482, title: "Corrige Pix".into(), state: "OPEN".into(), is_draft: false, author: None, body: String::new(),
        base_ref_name: "main".into(), head_ref_name: "fix".into(), created_at: Some(now - 300), updated_at: Some(now - 7200),
        merged_at: None, additions: 1, deletions: 1, changed_files: 1, review_decision: None, latest_reviews: Vec::new(),
        labels: Vec::new(), status_check_rollup: Vec::new(), url: URL.into(),
    };
    deliver(&mut rt, Ev::PullRequest { url: URL.into(), req, result: Ok(view) });
    let dates = rt.elements().into_iter().filter_map(|e| e.text).find(|t| t.contains("criado")).expect("dates line");
    assert!(dates.contains("criado há 5 min") && dates.contains("atualizado há 2 h"), "{dates:?}");
}
