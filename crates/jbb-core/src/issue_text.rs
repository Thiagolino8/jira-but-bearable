use crate::{Card, Detail, time};

pub fn card_line(c: &Card, now: i64) -> String {
    let who = c.assignee.as_ref().map_or_else(|| "sem responsável".to_owned(), |u| u.name.clone());
    let flag = if c.is_flagged() { " · com impedimento" } else { "" };
    format!("- {} [{}] {} · {} · {}{flag} · atualizado {}", c.key, c.status.name, c.summary, c.kind.name, who, time::relative(c.updated(), now))
}

pub fn render(d: &Detail, url: String, comments: bool, now: i64) -> String {
    let c = &d.card;
    let mut s = format!("# {} {}\n\n", c.key, c.summary);
    let mut field = |k: &str, v: String| s.push_str(&format!("- **{k}:** {v}\n"));
    field("Status", format!("{} ({})", c.status.name, c.status.category.label()));
    field("Tipo", c.kind.name.clone());
    field("Responsável", c.assignee.as_ref().map_or("ninguém".into(), |u| u.name.clone()));
    field("Relator", c.reporter.as_ref().map_or("—".into(), |u| u.name.clone()));
    if let Some(p) = &c.priority {
        field("Prioridade", p.clone());
    }
    if c.is_flagged() {
        field("Impedimento", "sinalizado no Jira".into());
    }
    field("Projeto", format!("{} ({})", c.project_name, c.project_key));
    if let Some(p) = &c.parent {
        field("Pai", format!("{} {}", p.key, p.summary));
    }
    if let Some(sp) = &d.sprint {
        field("Sprint", sp.clone());
    }
    if let Some(p) = d.points {
        field("Pontos", format!("{p}"));
    }
    if let Some(due) = &d.due {
        field("Prazo", due.clone());
    }
    if !c.labels.is_empty() {
        field("Labels", c.labels.join(", "));
    }
    if !d.components.is_empty() {
        field("Componentes", d.components.join(", "));
    }
    if !d.fix_versions.is_empty() {
        field("Versões", d.fix_versions.join(", "));
    }
    field("Criado", time::relative(c.created(), now));
    field("Atualizado", time::relative(c.updated(), now));
    field("Link", url);
    s.push_str("\n## Descrição\n\n");
    s.push_str(if d.description.is_empty() { "_Sem descrição._" } else { &d.description });
    s.push('\n');
    if !d.children.is_empty() {
        s.push_str("\n## Filhos\n\n");
        for ch in &d.children {
            s.push_str(&card_line(ch, now));
            s.push('\n');
        }
    }
    if !d.links.is_empty() {
        s.push_str("\n## Vínculos\n\n");
        for l in &d.links {
            let st = l.status.as_ref().map_or(String::new(), |x| format!(" [{}]", x.name));
            s.push_str(&format!("- {} {}{st} {}\n", l.relation, l.key, l.summary));
        }
    }
    if !d.attachments.is_empty() {
        s.push_str("\n## Anexos\n\n");
        for a in &d.attachments {
            s.push_str(&format!("- {} ({} KB)\n", a.name, a.size / 1024));
        }
    }
    if comments {
        if d.comments_total > d.comments.len() {
            s.push_str(&format!("\n## Comentários ({} de {}; o Jira não entregou os demais)\n", d.comments.len(), d.comments_total));
        } else if d.comments_partial {
            s.push_str(&format!("\n## Comentários ({}; não deu para confirmar que vieram todos)\n", d.comments.len()));
        } else {
            s.push_str(&format!("\n## Comentários ({})\n", d.comments.len()));
        }
        for cm in &d.comments {
            let who = cm.author.as_ref().map_or("?", |u| u.name.as_str());
            s.push_str(&format!("\n### {who} · {}\n\n{}\n", time::relative(cm.created(), now), cm.body));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::card;

    #[test]
    fn a_flagged_card_says_so() {
        let flagged = Card { flagged: Some(true), ..card("A-1") };
        assert!(card_line(&flagged, 0).contains("· com impedimento ·"));
        assert!(!card_line(&card("A-2"), 0).contains("impedimento"));
    }
}
