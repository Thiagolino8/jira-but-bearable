//! Start a thread through the local T3 CLI, which authenticates to its MCP server.

use std::io::ErrorKind;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use serde::Deserialize;

use crate::{Config, Detail, issue_text, process, time};

pub fn start(project: &str, key: &str) -> Result<Child, String> {
    let cli = std::env::var_os("T3CODE_CLI_PATH").filter(|p| !p.is_empty()).unwrap_or_else(|| "t3".into());
    Command::new(cli)
        .args(["thread", "start", "--json", "--title", &format!("Corrigir {key}"), "--", project, "-"])
        .env_remove("JIRA_API_TOKEN")
        .env("NO_COLOR", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            ErrorKind::NotFound => "O CLI t3 não foi encontrado. Instale-o e deixe-o no PATH.".to_owned(),
            _ => format!("Não deu para rodar o CLI t3: {e}"),
        })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Started {
    thread_id: String,
    run_id: Option<String>,
}

pub fn finish(child: Child, cfg: &Config, detail: &Detail) -> Result<(), String> {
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
        return Err(format!("O CLI t3 falhou: {reason}"));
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

        finish(child, &cfg, &epic).unwrap();

        let message = std::fs::read_to_string(message).unwrap();
        assert!(message.starts_with("Identifique os projetos relevantes e corrija o item https://example.atlassian.net/browse/PROD-12"));
        assert!(message.contains(&epic.description));
        assert!(message.contains("- **Tipo:** Epic"));
        assert!(message.contains("## Filhos\n\n- PROD-13"));
    }
}
