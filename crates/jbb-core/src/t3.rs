//! Start a thread through the local T3 CLI, which authenticates to its MCP server.

use std::ffi::{OsStr, OsString};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use serde::Deserialize;

use crate::{Config, Detail, issue_text, process, time};

/// Starts the thread in `project` (an id or a path inside it); without one, in T3 Code's "No
/// project", whose workspace is `<T3 home>/scratch`.
pub fn start(project: Option<&str>, key: &str) -> Result<Child, String> {
    let configured = std::env::var_os("T3CODE_CLI_PATH").filter(|p| !p.is_empty());
    let home = std::env::var_os("T3CODE_HOME").filter(|p| !p.is_empty()).map(PathBuf::from).or_else(|| dirs::home_dir().map(|p| p.join(".t3")));
    let project = match project {
        Some(project) => OsString::from(project),
        None => scratch(home.as_deref()).ok_or("Não deu para achar a pasta do T3 Code. Preencha t3_project no settings.toml.")?.into_os_string(),
    };
    let desktop_cli = home.map(|p| p.join("bin").join(if cfg!(windows) { "t3.cmd" } else { "t3" }));
    let cli = configured.as_deref().unwrap_or(OsStr::new("t3"));
    let fallback = if configured.is_none() { desktop_cli.as_deref() } else { None };
    start_cli(cli, fallback, &project, key).map_err(|e| match e.kind() {
        ErrorKind::NotFound if configured.is_some() => format!("O CLI indicado por T3CODE_CLI_PATH não foi encontrado: {}", cli.to_string_lossy()),
        ErrorKind::NotFound => "O CLI t3 não foi encontrado. Abra o T3 Code Desktop ou instale t3 no PATH.".to_owned(),
        _ => format!("Não deu para rodar o CLI t3: {e}"),
    })
}

/// The workspace of T3 Code's "No project".
fn scratch(home: Option<&Path>) -> Option<PathBuf> {
    home.map(|p| p.join("scratch"))
}

fn start_cli(cli: &OsStr, fallback: Option<&Path>, project: &OsStr, key: &str) -> io::Result<Child> {
    let spawn = |program: &OsStr| {
        Command::new(program)
            .args(["thread", "start", "--json", "--title", &format!("Corrigir {key}"), "--"])
            .args([project, OsStr::new("-")])
            .env_remove("JIRA_API_TOKEN")
            .env("NO_COLOR", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    };
    match (spawn(cli), fallback) {
        (Err(e), Some(path)) if e.kind() == ErrorKind::NotFound => spawn(path.as_os_str()),
        (result, _) => result,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Started {
    thread_id: String,
    run_id: Option<String>,
}

/// `hint` follows the CLI's own error when it refuses the thread.
pub fn finish(child: Child, cfg: &Config, detail: &Detail, hint: Option<&str>) -> Result<(), String> {
    let url = cfg.browse_url(&detail.card.key);
    let message = format!(
        "Identifique os projetos relevantes e corrija o item {url} da melhor forma que puder. Use `t3_project_list` para localizar os projetos disponíveis. Use as informações abaixo apenas como contexto do item.\n\n{}",
        issue_text::render(detail, url.clone(), false, time::now()),
    );
    let output = process::output(child, Some(message), Duration::from_secs(30)).map_err(|e| match e.kind() {
        ErrorKind::TimedOut => "O T3 Code não confirmou a abertura em 30 s. Confira as threads do projeto antes de tentar de novo.".to_owned(),
        _ => format!("Não deu para confirmar a abertura no T3 Code: {e}"),
    })?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        let reason = error.lines().find(|line| !line.trim().is_empty()).unwrap_or("sem mensagem de erro");
        return Err(match hint {
            Some(hint) => format!("O CLI t3 falhou: {reason} {hint}"),
            None => format!("O CLI t3 falhou: {reason}"),
        });
    }
    let started: Started = serde_json::from_slice(&output.stdout)
        .map_err(|_| "O CLI t3 retornou uma resposta inesperada. Confira as threads do projeto antes de tentar de novo.".to_owned())?;
    if started.thread_id.is_empty() {
        return Err("O T3 Code não confirmou o início da execução. Confira as threads do projeto antes de tentar de novo.".to_owned());
    }
    if started.run_id.as_deref().is_none_or(str::is_empty) {
        return Err("A thread foi criada no T3 Code, mas a execução não iniciou. Abra a thread criada para continuar.".to_owned());
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::test_support::{card, detail, issue_type};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn uses_the_desktop_launcher_only_when_the_primary_cli_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let primary = dir.path().join("t3");
        let desktop = dir.path().join("desktop cli");
        std::fs::write(&desktop, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
        std::fs::set_permissions(&desktop, std::fs::Permissions::from_mode(0o700)).unwrap();

        let launch = || start_cli(primary.as_os_str(), Some(&desktop), OsStr::new("/meu projeto"), "PROD-12");
        let output = launch().unwrap().wait_with_output().unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"thread\nstart\n--json\n--title\nCorrigir PROD-12\n--\n/meu projeto\n-\n");

        std::fs::write(&primary, "#!/bin/sh\nexit 17\n").unwrap();
        std::fs::set_permissions(&primary, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(launch().unwrap_err().kind(), ErrorKind::PermissionDenied);
        std::fs::set_permissions(&primary, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(launch().unwrap().wait().unwrap().code(), Some(17));
    }

    #[test]
    fn defaults_to_the_no_project_workspace() {
        assert_eq!(scratch(Some(Path::new("/home/ana/.t3"))), Some(PathBuf::from("/home/ana/.t3/scratch")));
        assert_eq!(scratch(None), None);
    }

    #[test]
    fn adds_the_hint_to_the_cli_error() {
        let child = Command::new("sh")
            .args(["-c", "cat >/dev/null; echo 'No T3 Code project matches' >&2; exit 1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let cfg = Config::new("example.atlassian.net".into(), String::new(), String::new());
        let error = finish(child, &cfg, &detail(card("PROD-12")), Some("Abra No project.")).unwrap_err();
        assert_eq!(error, "O CLI t3 falhou: No T3 Code project matches Abra No project.");
    }

    #[test]
    fn sends_the_epic_and_children_in_full_over_stdin() {
        let dir = tempfile::tempdir().unwrap();
        let message = dir.path().join("message.txt");
        let child = Command::new("sh")
            .args(["-c", r#"cat > "$1" && printf '%s' '{"threadId":"thread","runId":"run"}'"#, "t3"])
            .arg(&message)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let cfg = Config::new("example.atlassian.net".into(), String::new(), String::new());
        let mut epic = detail(card("PROD-12"));
        epic.card.kind = issue_type("10000", "Epic");
        epic.description = "Reproduzir com `--flag` e ‘ação’.\n".repeat(5_000);
        epic.children.push(card("PROD-13"));

        finish(child, &cfg, &epic, None).unwrap();

        let message = std::fs::read_to_string(message).unwrap();
        assert!(message.starts_with("Identifique os projetos relevantes e corrija o item https://example.atlassian.net/browse/PROD-12"));
        assert!(message.contains(&epic.description));
        assert!(message.contains("- **Tipo:** Epic"));
        assert!(message.contains("## Filhos\n\n- PROD-13"));
    }
}
