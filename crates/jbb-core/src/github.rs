//! A card's pull requests, by the GitHub CLI (`gh`): those whose text names its key, and the
//! one of the branch `b` suggests. GitHub's search doesn't read branch names: a branch named
//! after the key some other way, with the key nowhere in the PR's title or body, isn't found.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// What `gh pr list --json` is asked for.
const FIELDS: &str = "number,title,state,isDraft,reviewDecision,statusCheckRollup,url,headRefName";

/// How long one `gh` call may take before it's given up.
const TIMEOUT: Duration = Duration::from_secs(20);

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

/// A check run (`status`, `conclusion`) or a commit status (`state`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub conclusion: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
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
        let all = self.status_check_rollup.as_deref().unwrap_or_default();
        let is = |v: &Option<String>, of: &[&str]| v.as_deref().is_some_and(|v| of.contains(&v));
        if all.iter().any(|c| is(&c.conclusion, &["FAILURE", "TIMED_OUT", "CANCELLED", "ACTION_REQUIRED", "STARTUP_FAILURE", "STALE"]) || is(&c.state, &["FAILURE", "ERROR"])) {
            Checks::Failing
        } else if all.iter().any(|c| is(&c.state, &["PENDING", "EXPECTED"]) || (c.state.is_none() && !is(&c.status, &["COMPLETED"]))) {
            Checks::Pending
        } else if all.is_empty() {
            Checks::None
        } else {
            Checks::Passing
        }
    }

    /// "Aberto", "Rascunho", "Mesclado" or "Fechado".
    pub fn state_label(&self) -> &'static str {
        match self.state.as_str() {
            "MERGED" => "Mesclado",
            "CLOSED" => "Fechado",
            _ if self.is_draft => "Rascunho",
            _ => "Aberto",
        }
    }

    /// The review's decision, if any: "Aprovado", "Pede mudanças", "Aguardando revisão".
    pub fn review_label(&self) -> Option<&'static str> {
        match self.review_decision.as_deref()? {
            "APPROVED" => Some("Aprovado"),
            "CHANGES_REQUESTED" => Some("Pede mudanças"),
            "REVIEW_REQUIRED" => Some("Aguardando revisão"),
            _ => None,
        }
    }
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

/// One `gh` call, its output read as PRs; what's missing for it to work said plainly.
fn run(args: &[&str]) -> Result<Vec<Pr>, String> {
    let mut child = Command::new("gh")
        .args(args)
        .env("GH_PROMPT_DISABLED", "1")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => "O GitHub CLI (gh) não está instalado: instale-o para ver os PRs do card.".to_owned(),
            _ => format!("Não deu para rodar o gh: {e}"),
        })?;
    // Read while it runs: a full pipe would hold it forever.
    let (stdout, stderr) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < TIMEOUT => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("O gh não respondeu em 20 s.".to_owned());
            }
            Err(e) => return Err(format!("Não deu para rodar o gh: {e}")),
        }
    };
    let (out, err) = (stdout.join().unwrap_or_default(), stderr.join().unwrap_or_default());
    if !status.success() {
        let err = String::from_utf8_lossy(&err);
        return Err(if err.contains("gh auth login") || err.contains("not logged") {
            "Entre no GitHub com gh auth login para ver os PRs do card.".to_owned()
        } else {
            format!("O gh falhou: {}", err.lines().find(|l| !l.trim().is_empty()).unwrap_or("sem mensagem"))
        });
    }
    serde_json::from_slice(&out).map_err(|e| format!("Resposta do gh que não deu para ler: {e}"))
}

/// All of `pipe`, read on a thread of its own.
fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(mut p) = pipe {
            let _ = p.read_to_end(&mut out);
        }
        out
    })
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
        let check = |status: Option<&str>, conclusion: Option<&str>, state: Option<&str>| Check { status: status.map(Into::into), conclusion: conclusion.map(Into::into), state: state.map(Into::into) };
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
            status_check_rollup: Some(vec![Check { status: Some("COMPLETED".into()), conclusion: Some("SUCCESS".into()), state: None }]),
            ..pr(5, "PAG-1 x", "PAG-1-x", "OPEN")
        // What gh says with no review and no checks yet: an empty decision and a null rollup.
        }, Pr { review_decision: Some(String::new()), ..pr(6, "PAG-2 y", "PAG-2-y", "MERGED") }]);
        let labels = |p: &Pr| (p.state_label(), p.review_label(), p.checks());
        assert_eq!(labels(&prs[0]), ("Rascunho", Some("Aprovado"), Checks::Passing));
        assert_eq!(labels(&prs[1]), ("Mesclado", None, Checks::None));
    }
}
