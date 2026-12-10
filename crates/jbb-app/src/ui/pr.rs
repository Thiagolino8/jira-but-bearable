//! The pull request dialog: a card's PR on GitHub read here, in three tabs (overview, checks,
//! changed files), with GitHub a press away for the rest.

use jbb_core::github::{Check, Checks, PrView};
use jbb_core::time;
use rune::{Color, El, col, el, icon, row, text};
use rune_kit::diff::{DiffLabel, DiffView, FileStatus, LineKind};
use rune_kit::{Button, ButtonVariant, ControlSize, SegmentedControl};

use super::{detail, pending};
use crate::state::{App, PrScreen, PrTab};
use crate::theme::{self, Look};

const WIDTH: f32 = 960.0;

/// The tabs' body: the same height in all three, the window's room allowing.
fn body_height(room: f32) -> f32 {
    (room - 150.0).clamp(220.0, 720.0)
}

pub fn view(s: &App, l: &Look, room: f32, layer: &mut Vec<El>) {
    let Some(p) = s.pr.as_ref() else { return };
    let k = &l.k;
    let view = p.view.as_ref().and_then(|v| v.as_ref().ok());
    let title = match view {
        Some(v) => format!("#{} {}", v.number, v.title),
        None => format!("Pull request #{}", p.number),
    };
    let labels = PrTab::ALL.map(|tab| match tab {
        PrTab::Overview => "Visão geral".to_owned(),
        PrTab::Checks => view.map_or_else(|| "Checks".to_owned(), |v| format!("Checks {}", v.status_check_rollup.len())),
        PrTab::Files => view.map_or_else(|| "Arquivos alterados".to_owned(), |v| format!("Arquivos alterados {}", v.changed_files)),
    });
    let selected = PrTab::ALL.iter().position(|t| *t == p.tab);
    let tabs = SegmentedControl::new(&labels, selected)
        .as_tabs()
        .fit()
        .label("Partes do pull request")
        .on_pick(|s: &mut App, i, _| s.set_pr_tab(PrTab::ALL[i]))
        .build(k)
        .key("pr-tabs");
    let bar = row().key("pr-bar").w_full().px(20.0).pb(12.0).gap(12.0).center_y().child(tabs).child(el().grow(1.0)).child(on_github(&p.url, l));
    // What the tab waits for says so outside the tab's own body, which comes in anew with each
    // tab picked: another tab picked while it's on its way, the note stays whole (see `pending::note`).
    let waiting = match p.tab {
        PrTab::Overview | PrTab::Checks => p.view.is_none().then_some(("pr-loading", "Carregando o pull request")),
        PrTab::Files => (!matches!(p.view, Some(Err(_))) && p.diff.is_none()).then_some(("pr-files-loading", "Carregando os arquivos alterados")),
    };
    let body = match (waiting, p.tab) {
        (Some((key, words)), _) => col().w_full().px(20.0).py(16.0).child(pending::note(l, key, words)),
        (None, PrTab::Overview) => scrolled("pr-overview", reading(p, l, |v| overview(v, l))),
        (None, PrTab::Checks) => scrolled("pr-checks", reading(p, l, |v| checks(v, l))),
        (None, PrTab::Files) => files(s, p, l),
    };
    rune_kit::Dialog::new("pr", title)
        .description(p.repo.clone())
        .open(true)
        .fit()
        .width(WIDTH)
        .close_label("Fechar")
        .on_close(|s: &mut App| s.close_pr())
        .child(bar)
        .child(col().key("pr-body").w_full().h(body_height(room)).min_h(0.0).border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_weak).child(body.grow(1.0).min_h(0.0)))
        .build(k, layer);
}

/// A chip like the card's, at the tabs' height beside them.
fn on_github(url: &str, l: &Look) -> El {
    let k = &l.k;
    let url = url.to_owned();
    detail::chip_action(l, "pr-github", true)
        .h(28.0)
        .on_press_tx(move |_: &mut App, tx| {
            let _ = tx.open_url(&url);
        })
        .child(icon(&theme::EXTERNAL, 13.0).color(k.c.icon_faint))
        .child(text("Abrir no GitHub").font(k.ty.small_medium).color(k.c.text_base))
}

fn scrolled(key: &str, content: El) -> El {
    col().key(key.to_owned()).w_full().scroll(rune::ScrollSpec { stick_bottom: false }).child(col().w_full().px(20.0).py(16.0).gap(16.0).child(content))
}

fn faint(l: &Look, t: impl Into<String>) -> El {
    text(t.into()).font(l.k.ty.small).color(l.k.c.text_faint).wrap()
}

/// `f` of the PR once read; on failure why, with a retry (meanwhile, `view` says it's on its way).
fn reading(p: &PrScreen, l: &Look, f: impl Fn(&PrView) -> El) -> El {
    match &p.view {
        None => el(),
        Some(Ok(v)) => f(v),
        Some(Err(e)) => failed(l, e),
    }
}

fn failed(l: &Look, e: &str) -> El {
    let k = &l.k;
    col()
        .key("pr-error")
        .w_full()
        .gap(10.0)
        .child(text(e.to_owned()).font(k.ty.ui).color(k.c.danger.fg).wrap())
        .child(Button::new("Tentar de novo").variant(ButtonVariant::Neutral).control_size(ControlSize::Small).on_press(|s: &mut App| s.reload_pr()).build(k).key("pr-retry"))
}

fn state_color(v: &PrView, l: &Look) -> Color {
    match v.state.as_str() {
        "MERGED" => l.done,
        "CLOSED" => l.k.c.text_faint,
        _ if v.is_draft => l.k.c.text_muted,
        _ => l.accent,
    }
}

/// The card's own chip, so the PR's facts look like the card's.
fn chip(l: &Look, key: &str, words: impl Into<String>, color: Color) -> El {
    detail::chip(l, key).child(text(words.into()).font(l.k.ty.small_medium).color(color))
}

fn heading(l: &Look, words: &str) -> El {
    text(words.to_owned()).font(l.k.ty.small_medium).color(l.k.c.text_muted).role("heading")
}

fn overview(v: &PrView, l: &Look) -> El {
    let k = &l.k;
    let now = time::now();
    let files = if v.changed_files == 1 { "1 arquivo".to_owned() } else { format!("{} arquivos", v.changed_files) };
    let chips = row()
        .key("pr-chips")
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(chip(l, "pr-state", v.state_label(), state_color(v, l)))
        .children(v.review_label().map(|r| chip(l, "pr-review", r, k.c.text_base)))
        .child(chip(l, "pr-size", format!("+{} −{}", v.additions, v.deletions), k.c.text_base))
        .child(chip(l, "pr-files", files, k.c.text_base))
        .children(v.labels.iter().enumerate().map(|(i, label)| detail::label_pill(l, &format!("pr-label-{i}"), label.name.clone())));
    let who = v.author.as_ref().map_or_else(|| "Aberto".to_owned(), |a| format!("Aberto por {}", a.login));
    let dates = [
        Some(who),
        v.created_at.map(|at| format!("criado {}", time::relative(at, now))),
        v.updated_at.map(|at| format!("atualizado {}", time::relative(at, now))),
        v.merged_at.map(|at| format!("mesclado {}", time::relative(at, now))),
    ].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let branches = row()
        .key("pr-branches")
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(text(v.head_ref_name.clone()).font(l.mono(12.0)).color(k.c.text_base))
        .child(text("→").font(k.ty.small).color(k.c.text_faint))
        .child(text(v.base_ref_name.clone()).font(l.mono(12.0)).color(k.c.text_base))
        .label(format!("De {} para {}", v.head_ref_name, v.base_ref_name));
    let reviews = (!v.latest_reviews.is_empty()).then(|| {
        col().key("pr-reviews").w_full().gap(4.0).child(heading(l, "Revisões")).children(v.latest_reviews.iter().enumerate().map(|(i, r)| {
            let who = r.author.as_ref().map_or("Alguém", |a| a.login.as_str());
            text(format!("{who} {}", r.state_label())).key(format!("pr-review-{i}")).font(k.ty.ui).color(k.c.text_base).wrap()
        }))
    });
    let body = if v.body.trim().is_empty() { faint(l, "Sem descrição.") } else { detail::markdown(&format!("pr-{}", v.url), &v.body, l) };
    col()
        .w_full()
        .gap(14.0)
        .child(chips)
        .child(faint(l, dates))
        .child(branches)
        .children(reviews)
        .child(col().key("pr-description").w_full().gap(6.0).child(heading(l, "Descrição")).child(body))
}

/// "45 s", "3 min 10 s", "1 h 5 min".
fn duration(secs: i64) -> String {
    match secs {
        s if s < 60 => format!("{s} s"),
        s if s < 3_600 => match s % 60 {
            0 => format!("{} min", s / 60),
            r => format!("{} min {r} s", s / 60),
        },
        s => match (s % 3_600) / 60 {
            0 => format!("{} h", s / 3_600),
            m => format!("{} h {m} min", s / 3_600),
        },
    }
}

fn checks(v: &PrView, l: &Look) -> El {
    let k = &l.k;
    if v.status_check_rollup.is_empty() {
        return faint(l, "Nenhum check neste pull request.");
    }
    let mut all: Vec<(usize, &Check)> = v.status_check_rollup.iter().enumerate().collect();
    let rank = |c: &Check| match c.outcome() {
        Checks::Failing => 0,
        Checks::Pending => 1,
        _ => 2,
    };
    all.sort_by_key(|(i, c)| (rank(c), *i));
    let count = |o: Checks| v.status_check_rollup.iter().filter(|c| c.outcome() == o).count();
    let (passing, pending, failing) = (count(Checks::Passing), count(Checks::Pending), count(Checks::Failing));
    let summary = [
        (failing > 0).then(|| format!("{failing} {}", if failing == 1 { "falhou" } else { "falharam" })),
        (pending > 0).then(|| format!("{pending} em andamento")),
        (passing > 0).then(|| format!("{passing} ok")),
    ].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    col()
        .w_full()
        .gap(2.0)
        .child(text(summary).key("pr-checks-summary").font(k.ty.ui_medium).color(if failing > 0 { k.c.danger.fg } else { k.c.text_base }).pb(8.0))
        .children(all.into_iter().map(|(i, c)| check_row(i, c, l)))
}

fn check_row(i: usize, c: &Check, l: &Look) -> El {
    let k = &l.k;
    let color = match c.outcome() {
        Checks::Failing => k.c.danger.fg,
        Checks::Pending => k.c.text_muted,
        _ => l.done,
    };
    let result = c.result_label();
    let meta = [c.workflow_name.clone().filter(|w| !w.is_empty()), c.duration().map(duration)].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let line = row()
        .key(format!("pr-check-{i}"))
        .w_full()
        .min_h(32.0)
        .px(8.0)
        .gap(10.0)
        .center_y()
        .radius(k.radius.md)
        .child(text(result).font(k.ty.small_medium).color(color).w(110.0))
        .child(text(c.title().to_owned()).font(k.ty.ui).color(k.c.text_base).truncate().shrink().min_w(0.0).grow(1.0))
        .children((!meta.is_empty()).then(|| text(meta.clone()).font(k.ty.small).color(k.c.text_faint)));
    let said = [Some(c.title().to_owned()), Some(result.to_owned()), (!meta.is_empty()).then_some(meta)].into_iter().flatten().collect::<Vec<_>>().join(", ");
    match c.url() {
        Some(url) => {
            let url = url.to_owned();
            line.hover_fill(k.c.hover)
                .cursor(rune::Cursor::Pointer)
                .focusable(true)
                .focus_ring(2.0, 1.0, k.c.border_focus)
                .press_on_return()
                .role("link")
                .label(format!("{said}. Abrir no navegador"))
                .on_press_tx(move |_: &mut App, tx| {
                    let _ = tx.open_url(&url);
                })
                .child(icon(&theme::EXTERNAL, 12.0).color(k.c.icon_faint).a11y_hidden())
        }
        None => line.label(said),
    }
}

fn files(s: &App, p: &PrScreen, l: &Look) -> El {
    let k = &l.k;
    let padded = |e: El| col().w_full().px(20.0).py(16.0).child(e);
    match (&p.view, &p.diff) {
        (Some(Err(e)), _) => padded(failed(l, e)),
        (_, None) => el(), // on its way: `view` says so
        (_, Some(Err(e))) => padded(failed(l, e)),
        (_, Some(Ok(()))) if s.pr_diff.files().is_empty() => padded(faint(l, "Nenhum arquivo alterado.")),
        (_, Some(Ok(()))) => DiffView::new(|s: &App| &s.pr_diff, |s: &mut App| &mut s.pr_diff).key("pr-diff").labels(label).scroll_bar(true).build(s, k),
    }
}

/// The diff view's words, in pt-BR.
fn label(label: DiffLabel<'_>) -> Option<String> {
    let lines = |n: u32, one: &str, many: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {many}") };
    Some(match label {
        DiffLabel::List => "Arquivos alterados".into(),
        DiffLabel::Line { kind, number, text } => {
            let word = match kind {
                LineKind::Added => "linha adicionada",
                LineKind::Removed => "linha removida",
                LineKind::Context => "linha sem mudança",
            };
            format!("{word} {number}: {text}")
        }
        DiffLabel::CommentLine => "Comentar esta linha".into(),
        DiffLabel::NoNewlineAtEndOfFile => "Sem quebra de linha no fim do arquivo".into(),
        DiffLabel::UnchangedLines(n) => lines(n, "linha sem mudança", "linhas sem mudança"),
        DiffLabel::UnmodifiedLines(n) => lines(n, "linha sem mudança", "linhas sem mudança"),
        DiffLabel::UnchangedLinesBefore { count, header } => format!("{}, depois {header}", lines(count, "linha sem mudança", "linhas sem mudança")),
        DiffLabel::ShowHiddenLines(n) => format!("Mostrar {}", lines(n, "linha oculta", "linhas ocultas")),
        DiffLabel::ShowMoreLinesAbove(n) => format!("Mostrar mais {} acima", lines(n, "linha", "linhas")),
        DiffLabel::ShowMoreLinesBelow(n) => format!("Mostrar mais {} abaixo", lines(n, "linha", "linhas")),
        DiffLabel::ShowAllLines(n) => format!("Mostrar todas as {n} linhas"),
        DiffLabel::ExpandFile => "Expandir arquivo".into(),
        DiffLabel::CollapseFile => "Recolher arquivo".into(),
        DiffLabel::FileStatus(FileStatus::Added) => "Adicionado".into(),
        DiffLabel::FileStatus(FileStatus::Deleted) => "Removido".into(),
        DiffLabel::FileStatus(FileStatus::Renamed) => "Renomeado".into(),
        DiffLabel::FileStatus(FileStatus::Copied) => "Copiado".into(),
        DiffLabel::FileStatus(FileStatus::Modified) => "Modificado".into(),
        DiffLabel::FileSummary { path, renamed_from, additions, deletions } => match renamed_from {
            Some(old) => format!("{path}, renomeado de {old}, {additions} adições, {deletions} remoções"),
            None => format!("{path}, {additions} adições, {deletions} remoções"),
        },
        DiffLabel::BinaryFile => "Arquivo binário não mostrado".into(),
        DiffLabel::MovedWithoutChanges => "Arquivo movido sem mudanças".into(),
        DiffLabel::ModeChanged => "Permissões do arquivo alteradas".into(),
        DiffLabel::EmptyFile => "Arquivo vazio".into(),
        DiffLabel::NoChanges => "Sem mudanças".into(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn durations_read_as_people_say_them() {
        assert_eq!(super::duration(45), "45 s");
        assert_eq!(super::duration(70), "1 min 10 s");
        assert_eq!(super::duration(120), "2 min");
        assert_eq!(super::duration(3_900), "1 h 5 min");
        assert_eq!(super::duration(7_200), "2 h");
    }
}
