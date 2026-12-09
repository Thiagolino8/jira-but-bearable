//! A card's pull requests, by the GitHub CLI (`gh`): those whose text names its key, and the
//! one of the branch `b` suggests. GitHub's search doesn't read branch names: a branch named
//! after the key some other way, with the key nowhere in the PR's title or body, isn't found.
//! One PR is also read whole ([`view`], [`diff`]) to be shown in the app.

use std::io::ErrorKind;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize};

use crate::process;

/// What `gh pr list --json` is asked for.
const FIELDS: &str = "number,title,state,isDraft,reviewDecision,statusCheckRollup,url,headRefName";

/// What `gh pr view --json` is asked for.
const VIEW_FIELDS: &str = "number,title,state,isDraft,author,body,baseRefName,headRefName,createdAt,updatedAt,mergedAt,additions,deletions,changedFiles,reviewDecision,latestReviews,labels,statusCheckRollup,url";

/// How long one `gh` call may take before it's given up.
const TIMEOUT: Duration = Duration::from_secs(20);

/// The largest diff shown. Measured once `gh` has written it all (it's read whole).
const DIFF_MAX: usize = 4 << 20;

/// What's said of a diff too big to show: over [`DIFF_MAX`], or refused by GitHub.
pub const DIFF_TOO_BIG: &str = "O diff deste PR é grande demais para mostrar aqui. Abra no GitHub.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pr {
    pub number: u64,
    pub title: String,
    /// `OPEN`, `CLOSED` or `MERGED`.
    pub state: String,
    #[serde(default)]
    pub is_draft: bool,
    /// `APPROVED`, `CHANGES_REQUESTED`, `REVIEW_REQUIRED`, or none.
    #[serde(default)]
    pub review_decision: Option<String>,
    #[serde(default)]
    pub status_check_rollup: Option<Vec<Check>>,
    pub url: String,
    pub head_ref_name: String,
}

/// A check run (`status`, `conclusion`, `name`, `workflowName`, `detailsUrl`) or a commit
/// status (`state`, `context`, `targetUrl`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub conclusion: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub workflow_name: Option<String>,
    #[serde(default)]
    pub context: Option<String>,
    #[serde(default)]
    pub details_url: Option<String>,
    #[serde(default)]
    pub target_url: Option<String>,
    /// Unix seconds; none when gh gives none or its zero date (a check not started).
    #[serde(default, deserialize_with = "when")]
    pub started_at: Option<i64>,
    #[serde(default, deserialize_with = "when")]
    pub completed_at: Option<i64>,
}

/// A date gh gives, as Unix seconds: none for its zero date (`0001-01-01T00:00:00Z`).
fn when<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.as_deref().and_then(crate::time::parse).filter(|&at| at > 0))
}

/// `null` read as empty.
fn listed<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    Ok(Option::<Vec<T>>::deserialize(d)?.unwrap_or_default())
}

fn is(v: &Option<String>, of: &[&str]) -> bool {
    v.as_deref().is_some_and(|v| of.contains(&v))
}

impl Check {
    /// Failing, pending or passing ([`Checks::None`] is never one check's).
    pub fn outcome(&self) -> Checks {
        if is(&self.conclusion, &["FAILURE", "TIMED_OUT", "CANCELLED", "ACTION_REQUIRED", "STARTUP_FAILURE", "STALE"]) || is(&self.state, &["FAILURE", "ERROR"]) {
            Checks::Failing
        } else if is(&self.state, &["PENDING", "EXPECTED"]) || (self.state.is_none() && !is(&self.status, &["COMPLETED"])) {
            Checks::Pending
        } else {
            Checks::Passing
        }
    }

    /// Its name: the job's, or the status's context.
    pub fn title(&self) -> &str {
        self.name.as_deref().or(self.context.as_deref()).filter(|n| !n.is_empty()).unwrap_or("Check sem nome")
    }

    /// Where its log or page is.
    pub fn url(&self) -> Option<&str> {
        self.details_url.as_deref().or(self.target_url.as_deref()).filter(|u| !u.is_empty())
    }

    /// Seconds it ran, when it has finished.
    pub fn duration(&self) -> Option<i64> {
        Some(self.completed_at? - self.started_at?).filter(|&d| d >= 0)
    }

    /// What came of it, in pt-BR.
    pub fn result_label(&self) -> &'static str {
        // gh gives an empty conclusion to a check still running.
        fn word(v: &Option<String>) -> Option<&str> {
            v.as_deref().filter(|v| !v.is_empty())
        }
        match (word(&self.conclusion), word(&self.state), word(&self.status)) {
            (Some("SUCCESS"), ..) | (None, Some("SUCCESS"), _) => "Sucesso",
            (Some("FAILURE"), ..) | (None, Some("FAILURE"), _) => "Falhou",
            (Some("TIMED_OUT"), ..) => "Tempo esgotado",
            (Some("CANCELLED"), ..) => "Cancelado",
            (Some("ACTION_REQUIRED"), ..) => "Requer ação",
            (Some("STARTUP_FAILURE"), ..) => "Não iniciou",
            (Some("STALE"), ..) => "Expirado",
            (Some("SKIPPED"), ..) => "Ignorado",
            (Some("NEUTRAL"), ..) => "Neutro",
            (None, Some("ERROR"), _) => "Erro",
            (None, Some("EXPECTED"), _) => "Aguardando",
            (None, None, Some("IN_PROGRESS")) => "Rodando",
            (None, None, Some("QUEUED")) => "Na fila",
            (None, None, Some("COMPLETED")) => "Concluído",
            _ => "Pendente",
        }
    }
}

/// All of a PR's checks told as one: failing over pending over passing.
pub fn checks_of(all: &[Check]) -> Checks {
    let outcomes = || all.iter().map(Check::outcome);
    if outcomes().any(|o| o == Checks::Failing) {
        Checks::Failing
    } else if outcomes().any(|o| o == Checks::Pending) {
        Checks::Pending
    } else if all.is_empty() {
        Checks::None
    } else {
        Checks::Passing
    }
}

/// "Aberto", "Rascunho", "Mesclado" or "Fechado".
pub fn state_label(state: &str, is_draft: bool) -> &'static str {
    match state {
        "MERGED" => "Mesclado",
        "CLOSED" => "Fechado",
        _ if is_draft => "Rascunho",
        _ => "Aberto",
    }
}

/// The review's decision, if any: "Aprovado", "Pede mudanças", "Aguardando revisão".
pub fn review_label(decision: Option<&str>) -> Option<&'static str> {
    match decision? {
        "APPROVED" => Some("Aprovado"),
        "CHANGES_REQUESTED" => Some("Pede mudanças"),
        "REVIEW_REQUIRED" => Some("Aguardando revisão"),
        _ => None,
    }
}

/// A PR's checks, all told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Checks {
    None,
    Passing,
    Pending,
    Failing,
}

impl Pr {
    pub fn checks(&self) -> Checks {
        checks_of(self.status_check_rollup.as_deref().unwrap_or_default())
    }

    pub fn state_label(&self) -> &'static str {
        state_label(&self.state, self.is_draft)
    }

    pub fn review_label(&self) -> Option<&'static str> {
        review_label(self.review_decision.as_deref())
    }
}

/// Someone on GitHub.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Login {
    pub login: String,
}

/// A review's latest word: `APPROVED`, `CHANGES_REQUESTED`, `COMMENTED`, `DISMISSED`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Review {
    #[serde(default)]
    pub author: Option<Login>,
    pub state: String,
}

impl Review {
    pub fn state_label(&self) -> &'static str {
        match self.state.as_str() {
            "APPROVED" => "aprovou",
            "CHANGES_REQUESTED" => "pediu mudanças",
            "DISMISSED" => "revisão descartada",
            "PENDING" => "revisão em andamento",
            _ => "comentou",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Label {
    pub name: String,
}

/// One PR, read whole to be shown in the app (`gh pr view --json`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrView {
    pub number: u64,
    pub title: String,
    /// `OPEN`, `CLOSED` or `MERGED`.
    pub state: String,
    #[serde(default)]
    pub is_draft: bool,
    #[serde(default)]
    pub author: Option<Login>,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub base_ref_name: String,
    #[serde(default)]
    pub head_ref_name: String,
    #[serde(default, deserialize_with = "when")]
    pub created_at: Option<i64>,
    #[serde(default, deserialize_with = "when")]
    pub updated_at: Option<i64>,
    #[serde(default, deserialize_with = "when")]
    pub merged_at: Option<i64>,
    #[serde(default)]
    pub additions: u64,
    #[serde(default)]
    pub deletions: u64,
    #[serde(default)]
    pub changed_files: u64,
    #[serde(default)]
    pub review_decision: Option<String>,
    #[serde(default, deserialize_with = "listed")]
    pub latest_reviews: Vec<Review>,
    #[serde(default, deserialize_with = "listed")]
    pub labels: Vec<Label>,
    #[serde(default, deserialize_with = "listed")]
    pub status_check_rollup: Vec<Check>,
    pub url: String,
}

impl PrView {
    pub fn checks(&self) -> Checks {
        checks_of(&self.status_check_rollup)
    }

    pub fn state_label(&self) -> &'static str {
        state_label(&self.state, self.is_draft)
    }

    pub fn review_label(&self) -> Option<&'static str> {
        review_label(self.review_decision.as_deref())
    }
}

/// The repository (`owner/name`) and number of a PR on github.com, from its address (a
/// trailing `/files`, query or fragment is fine). None for any other address.
pub fn pr_ref(url: &str) -> Option<(String, u64)> {
    let rest = ["https://github.com/", "http://github.com/", "https://www.github.com/"].iter().find_map(|p| url.strip_prefix(p))?;
    let rest = rest.split(['?', '#']).next()?;
    let mut parts = rest.split('/');
    let (owner, name, pull, number) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let number = number.parse().ok().filter(|&n| n > 0)?;
    (!owner.is_empty() && !name.is_empty() && pull == "pull").then(|| (format!("{owner}/{name}"), number))
}

/// A card's PRs: those bound to it (its key, as a whole word, in the title or the branch, or
/// the suggested branch), and the rest of what the search found, maybe its.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub linked: Vec<Pr>,
    pub possible: Vec<Pr>,
}

/// The branch `b` suggests for card `key`: `<KEY>-<slug>`, the slug its summary in ASCII, at
/// most 40 characters.
pub fn branch(key: &str, summary: &str) -> String {
    let mut slug = String::new();
    for ch in summary.chars().flat_map(char::to_lowercase) {
        let ch = match ch {
            'à' | 'á' | 'â' | 'ã' | 'ä' => 'a',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            c => c,
        };
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    // Cut at 40, at a word's end when there's one.
    if slug.len() > 40 {
        let cut = &slug[..40];
        slug = match slug.as_bytes()[40] {
            b'-' => cut.to_owned(),
            _ => cut.rsplit_once('-').map_or(cut, |(head, _)| head).to_owned(),
        };
    }
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() { key.to_owned() } else { format!("{key}-{slug}") }
}

/// Whether `text` names `key` as a whole word (`\bPAG-12\b`), in any case.
pub fn names(text: &str, key: &str) -> bool {
    let (text, key) = (text.to_ascii_lowercase(), key.to_ascii_lowercase());
    let word = |b: Option<&u8>| b.is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
    text.match_indices(&key).any(|(at, _)| !word(at.checked_sub(1).and_then(|i| text.as_bytes().get(i))) && !word(text.as_bytes().get(at + key.len())))
}

/// Sorts what the two searches found (by the key, by the suggested branch) into bound and
/// possible, each PR once: the open ones first, then the newest.
pub fn sort(by_key: Vec<Pr>, by_branch: Vec<Pr>, key: &str, branch: &str) -> Found {
    let mut out = Found::default();
    for pr in by_branch.into_iter().chain(by_key) {
        if out.linked.iter().chain(&out.possible).any(|p| p.number == pr.number) {
            continue;
        }
        if pr.head_ref_name == branch || names(&pr.title, key) || names(&pr.head_ref_name, key) {
            out.linked.push(pr);
        } else {
            out.possible.push(pr);
        }
    }
    for list in [&mut out.linked, &mut out.possible] {
        list.sort_by_key(|p| (p.state != "OPEN", std::cmp::Reverse(p.number)));
    }
    out
}

/// Card `key`'s PRs in GitHub repository `repo` (`org/name`), `branch` the suggested one.
pub fn find(repo: &str, key: &str, branch: &str) -> Result<Found, String> {
    let by_key = run(&["pr", "list", "--repo", repo, "--search", key, "--state", "all", "--limit", "50", "--json", FIELDS])?;
    let by_branch = run(&["pr", "list", "--repo", repo, "--head", branch, "--state", "all", "--json", FIELDS])?;
    Ok(sort(by_key, by_branch, key, branch))
}

/// PR `url` (see [`pr_ref`]) read whole: what the app shows of it but the diff.
pub fn view(url: &str) -> Result<PrView, String> {
    let out = gh(&["pr", "view", url, "--json", VIEW_FIELDS]).map_err(|e| e.unwrap_or_else(|stderr| failure(&stderr)))?;
    serde_json::from_slice(&out).map_err(|e| format!("Resposta do gh que não deu para ler: {e}"))
}

/// PR `url`'s changes as a unified diff, at most [`DIFF_MAX`] bytes.
pub fn diff(url: &str) -> Result<String, String> {
    let out = gh(&["pr", "diff", url, "--color", "never"]).map_err(|e| e.unwrap_or_else(|stderr| diff_failure(&stderr)))?;
    if out.len() > DIFF_MAX {
        return Err(DIFF_TOO_BIG.to_owned());
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// One `gh` call, its output read as PRs; what's missing for it to work said plainly.
fn run(args: &[&str]) -> Result<Vec<Pr>, String> {
    let out = gh(args).map_err(|e| e.unwrap_or_else(|stderr| failure(&stderr)))?;
    serde_json::from_slice(&out).map_err(|e| format!("Resposta do gh que não deu para ler: {e}"))
}

/// One `gh` call's output. Failing: why, said, or (`Err`) what gh wrote to stderr, for the
/// caller to say.
fn gh(args: &[&str]) -> Result<Vec<u8>, Result<String, String>> {
    let child = Command::new("gh")
        .args(args)
        .env("GH_PROMPT_DISABLED", "1")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            Ok(match e.kind() {
                std::io::ErrorKind::NotFound => "O GitHub CLI (gh) não está instalado: instale-o para ver os PRs do card.".to_owned(),
                _ => format!("Não deu para rodar o gh: {e}"),
            })
        })?;
    let output = process::output(child, None, TIMEOUT).map_err(|e| {
        Ok(match e.kind() {
            ErrorKind::TimedOut => "O gh não respondeu em 20 s.".to_owned(),
            _ => format!("Não deu para rodar o gh: {e}"),
        })
    })?;
    if !output.status.success() {
        return Err(Err(String::from_utf8_lossy(&output.stderr).into_owned()));
    }
    Ok(output.stdout)
}

/// What gh's failure, by what it wrote to stderr, means.
fn failure(err: &str) -> String {
    if err.contains("gh auth login") || err.contains("not logged") {
        "Entre no GitHub com gh auth login para ver os PRs do card.".to_owned()
    } else {
        format!("O gh falhou: {}", err.lines().find(|l| !l.trim().is_empty()).unwrap_or("sem mensagem"))
    }
}

/// [`failure`], for a diff: GitHub refuses one too big (`HTTP 406`, `too_large`, "exceeded the
/// maximum number of lines").
fn diff_failure(err: &str) -> String {
    if err.contains("HTTP 406") || err.contains("too_large") || err.contains("exceeded the maximum") {
        DIFF_TOO_BIG.to_owned()
    } else {
        failure(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr(number: u64, title: &str, head: &str, state: &str) -> Pr {
        Pr { number, title: title.into(), state: state.into(), is_draft: false, review_decision: None, status_check_rollup: None, url: format!("https://github.com/org/pagamentos/pull/{number}"), head_ref_name: head.into() }
    }

    #[test]
    fn the_suggested_branch_is_the_key_and_an_ascii_slug() {
        assert_eq!(branch("PAG-1214", "Pix: QR code expira antes do tempo mostrado na tela"), "PAG-1214-pix-qr-code-expira-antes-do-tempo");
        assert_eq!(branch("PAG-7", "Ação já concluída — revisão"), "PAG-7-acao-ja-concluida-revisao");
        assert_eq!(branch("PAG-8", "!!!"), "PAG-8");
        assert_eq!(branch("PAG-9", &"a".repeat(60)), format!("PAG-9-{}", "a".repeat(40)));
    }

    #[test]
    fn the_key_counts_as_a_whole_word() {
        assert!(names("Corrige PAG-1214: expiração", "PAG-1214"));
        assert!(names("pag-1214-pix-expira", "PAG-1214"), "in any case, before a hyphen");
        assert!(!names("Corrige PAG-12145", "PAG-1214"));
        assert!(!names("XPAG-1214", "PAG-1214"));
    }

    #[test]
    fn bound_and_possible_prs_each_once_open_first() {
        let by_key = vec![pr(10, "PAG-1214 corrige expiração", "fix-x", "MERGED"), pr(11, "Refatora o checkout", "main-2", "OPEN"), pr(12, "Outra coisa", "pag-1214-y", "OPEN")];
        let by_branch = vec![pr(13, "Sem a chave", "PAG-1214-pix", "OPEN"), pr(12, "Outra coisa", "pag-1214-y", "OPEN")];
        let f = sort(by_key, by_branch, "PAG-1214", "PAG-1214-pix");
        assert_eq!(f.linked.iter().map(|p| p.number).collect::<Vec<_>>(), [13, 12, 10]);
        assert_eq!(f.possible.iter().map(|p| p.number).collect::<Vec<_>>(), [11]);
    }

    #[test]
    fn checks_tell_failing_over_pending_over_passing() {
        let check = |status: Option<&str>, conclusion: Option<&str>, state: Option<&str>| Check { status: status.map(Into::into), conclusion: conclusion.map(Into::into), state: state.map(Into::into), ..Check::default() };
        let mut p = pr(1, "", "", "OPEN");
        assert_eq!(p.checks(), Checks::None);
        p.status_check_rollup = Some(vec![check(Some("COMPLETED"), Some("SUCCESS"), None), check(None, None, Some("SUCCESS"))]);
        assert_eq!(p.checks(), Checks::Passing);
        p.status_check_rollup.as_mut().unwrap().push(check(Some("IN_PROGRESS"), None, None));
        assert_eq!(p.checks(), Checks::Pending);
        p.status_check_rollup.as_mut().unwrap().push(check(None, None, Some("ERROR")));
        assert_eq!(p.checks(), Checks::Failing);
        p.status_check_rollup = Some(vec![check(Some("COMPLETED"), Some("SUCCESS"), None), check(Some("COMPLETED"), Some("STALE"), None)]);
        assert_eq!(p.checks(), Checks::Failing, "an expired check is no pass");
    }

    #[test]
    fn reads_what_gh_answers() {
        let raw = r#"[{"number":5,"title":"PAG-1 x","state":"OPEN","isDraft":true,"reviewDecision":"APPROVED","statusCheckRollup":[{"status":"COMPLETED","conclusion":"SUCCESS"}],"url":"https://github.com/org/pagamentos/pull/5","headRefName":"PAG-1-x"},{"number":6,"title":"PAG-2 y","state":"MERGED","isDraft":false,"reviewDecision":"","statusCheckRollup":null,"url":"https://github.com/org/pagamentos/pull/6","headRefName":"PAG-2-y"}]"#;
        let prs: Vec<Pr> = serde_json::from_str(raw).unwrap();
        assert_eq!(prs, [Pr {
            is_draft: true,
            review_decision: Some("APPROVED".into()),
            status_check_rollup: Some(vec![Check { status: Some("COMPLETED".into()), conclusion: Some("SUCCESS".into()), ..Check::default() }]),
            ..pr(5, "PAG-1 x", "PAG-1-x", "OPEN")
        // What gh says with no review and no checks yet: an empty decision and a null rollup.
        }, Pr { review_decision: Some(String::new()), ..pr(6, "PAG-2 y", "PAG-2-y", "MERGED") }]);
        let labels = |p: &Pr| (p.state_label(), p.review_label(), p.checks());
        assert_eq!(labels(&prs[0]), ("Rascunho", Some("Aprovado"), Checks::Passing));
        assert_eq!(labels(&prs[1]), ("Mesclado", None, Checks::None));
    }

    #[test]
    fn a_pr_address_on_github_gives_its_repository_and_number() {
        let at = |n| Some(("org/pagamentos".to_owned(), n));
        assert_eq!(pr_ref("https://github.com/org/pagamentos/pull/42"), at(42));
        assert_eq!(pr_ref("https://github.com/org/pagamentos/pull/42/files"), at(42));
        assert_eq!(pr_ref("https://github.com/org/pagamentos/pull/42#issuecomment-1"), at(42));
        assert_eq!(pr_ref("http://www.github.com/org/pagamentos/pull/7?x=1").map(|(_, n)| n), None, "www only over https");
        assert_eq!(pr_ref("https://www.github.com/org/pagamentos/pull/7?x=1"), at(7));
        assert_eq!(pr_ref("https://github.com/org/pagamentos/issues/42"), None);
        assert_eq!(pr_ref("https://github.com/org/pagamentos/pull/x"), None);
        assert_eq!(pr_ref("https://bitbucket.org/org/pagamentos/pull-requests/42"), None);
        assert_eq!(pr_ref("https://github.empresa.com/org/pagamentos/pull/42"), None, "GitHub Enterprise goes to the browser");
    }

    #[test]
    fn reads_a_whole_pr_as_gh_pr_view_gives_it() {
        let raw = r#"{"number":43,"title":"fix(app): abre no T3","state":"OPEN","isDraft":false,
            "author":{"id":"x","is_bot":false,"login":"ana","name":"Ana"},"body":"Corrige **PAG-1**.",
            "baseRefName":"main","headRefName":"PAG-1-x","createdAt":"2026-12-09T04:00:23Z","updatedAt":"2026-12-09T04:08:54Z","mergedAt":null,
            "additions":58,"deletions":17,"changedFiles":4,"reviewDecision":"CHANGES_REQUESTED",
            "latestReviews":[{"author":{"login":"bia"},"state":"CHANGES_REQUESTED","body":""}],
            "labels":[{"id":"l","name":"bug","color":"d73a4a"}],
            "statusCheckRollup":[
                {"__typename":"CheckRun","completedAt":"2026-12-09T04:01:39Z","conclusion":"SUCCESS","detailsUrl":"https://github.com/org/r/actions/runs/1/job/2","name":"Testes","startedAt":"2026-12-09T04:00:29Z","status":"COMPLETED","workflowName":"CI"},
                {"__typename":"CheckRun","completedAt":"0001-01-01T00:00:00Z","conclusion":"","detailsUrl":"https://github.com/org/r/actions/runs/1/job/3","name":"Build","startedAt":"2026-12-09T04:00:30Z","status":"IN_PROGRESS","workflowName":"CI"},
                {"__typename":"StatusContext","context":"deploy/preview","state":"FAILURE","targetUrl":"https://preview.example.com/43","startedAt":"2026-12-09T04:02:00Z"}
            ],"url":"https://github.com/org/r/pull/43"}"#;
        let pr: PrView = serde_json::from_str(raw).unwrap();
        assert_eq!((pr.number, pr.author.as_ref().map(|a| a.login.as_str()), pr.base_ref_name.as_str(), pr.head_ref_name.as_str()), (43, Some("ana"), "main", "PAG-1-x"));
        assert_eq!((pr.additions, pr.deletions, pr.changed_files), (58, 17, 4));
        assert_eq!((pr.created_at, pr.merged_at), (crate::time::parse("2026-12-09T04:00:23Z"), None));
        assert_eq!((pr.state_label(), pr.review_label()), ("Aberto", Some("Pede mudanças")));
        assert_eq!(pr.latest_reviews[0].state_label(), "pediu mudanças");
        assert_eq!(pr.labels[0].name, "bug");
        let [done, running, status] = &pr.status_check_rollup[..] else { panic!("three checks") };
        assert_eq!((done.title(), done.workflow_name.as_deref(), done.outcome(), done.result_label(), done.duration()), ("Testes", Some("CI"), Checks::Passing, "Sucesso", Some(70)));
        assert_eq!(done.url(), Some("https://github.com/org/r/actions/runs/1/job/2"));
        assert_eq!((running.completed_at, running.duration(), running.outcome(), running.result_label()), (None, None, Checks::Pending, "Rodando"), "gh's zero date is no date");
        assert_eq!((status.title(), status.outcome(), status.result_label(), status.duration()), ("deploy/preview", Checks::Failing, "Falhou", None));
        assert_eq!(status.url(), Some("https://preview.example.com/43"));
        assert_eq!(pr.checks(), Checks::Failing);
    }

    #[test]
    fn a_pr_without_reviews_labels_or_checks_reads_as_empty() {
        let raw = r#"{"number":1,"title":"x","state":"MERGED","isDraft":false,"author":null,"body":"","baseRefName":"main","headRefName":"y",
            "createdAt":"2026-12-09T04:00:23Z","updatedAt":"2026-12-09T04:00:23Z","mergedAt":"2026-12-09T05:00:23Z","additions":0,"deletions":0,"changedFiles":0,
            "reviewDecision":"","latestReviews":null,"labels":[],"statusCheckRollup":null,"url":"https://github.com/o/r/pull/1"}"#;
        let pr: PrView = serde_json::from_str(raw).unwrap();
        assert!(pr.latest_reviews.is_empty() && pr.status_check_rollup.is_empty() && pr.author.is_none());
        assert_eq!((pr.state_label(), pr.review_label(), pr.checks()), ("Mesclado", None, Checks::None));
    }

    #[test]
    fn a_diff_github_refuses_for_its_size_is_said_as_too_big() {
        assert_eq!(diff_failure("HTTP 406: Sorry, the diff exceeded the maximum number of lines (20000) (https://api.github.com/...)"), DIFF_TOO_BIG);
        assert_eq!(diff_failure("could not find pull request diff: too_large"), DIFF_TOO_BIG);
        assert_eq!(diff_failure("HTTP 502: Bad Gateway (https://api.github.com/repos/o/r/pulls/4061)"), "O gh falhou: HTTP 502: Bad Gateway (https://api.github.com/repos/o/r/pulls/4061)", "a 406 in the address is no 406");
        assert_eq!(diff_failure("To get started with GitHub CLI, please run:  gh auth login"), "Entre no GitHub com gh auth login para ver os PRs do card.");
        assert_eq!(diff_failure("\nGraphQL: Could not resolve to a PullRequest\n"), "O gh falhou: GraphQL: Could not resolve to a PullRequest");
    }
}
