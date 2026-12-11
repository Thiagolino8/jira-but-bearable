//! A made-up team's board for headless scenes (`jbb --snap x.png --scene demo`), so the
//! design can be checked without a Jira account.

use jbb_core::jira::{DevelopmentItem, DevelopmentItems, DevelopmentKind, DevelopmentSummary};
use jbb_core::model::{Card, Category, Comment, Detail, IssueType, Link, ParentRef, Side, Status, User};

use std::collections::HashMap;

use jbb_core::inbox::{Asked, ColumnTime, Facts, Frontier, Row, Weights};
use jbb_core::state_db::Read;

use crate::engine::InboxData;
use crate::state::{App, Development, DevelopmentReading, ListState};

fn user(id: &str, name: &str) -> User {
    User { account_id: id.into(), name: name.into() }
}

fn status(name: &str, category: Category) -> Status {
    Status { id: name.into(), name: name.into(), category }
}

fn kind(name: &str) -> IssueType {
    IssueType { id: format!("t-{name}"), name: name.into(), subtask: name == "Subtarefa", level: if name == "Epic" { 1 } else { 0 } }
}

/// A card of the demo updated `hours_ago` before `now` (Unix seconds).
#[allow(clippy::too_many_arguments)]
fn card(now: i64, key: &str, summary: &str, st: Status, k: &str, prio: &str, who: Option<User>, parent: Option<(&str, &str)>, hours_ago: i64) -> Card {
    Card {
        key: key.into(),
        id: String::new(),
        summary: summary.into(),
        status: st,
        kind: kind(k),
        priority: Some(prio.into()),
        priority_id: format!("p-{prio}"),
        assignee: who,
        reporter: Some(user("u-ana", "Ana Ribeiro")),
        project_key: "PAG".into(),
        project_id: "10010".into(),
        project_name: "Pagamentos".into(),
        parent: parent.map(|(k, s)| ParentRef { id: format!("id-{k}"), key: k.into(), summary: s.into() }),
        labels: Vec::new(),
        flagged: None,
        created_ms: (now - hours_ago * 3600 - 86_400 * 6) * 1000,
        updated_ms: (now - hours_ago * 3600) * 1000,
    }
}

const EPIC: (&str, &str) = ("PAG-1180", "Checkout em uma página");

/// The demo's open card, first of "mine", with the detail, pull requests and comments shown.
pub const TOP: &str = "PAG-1214";

/// The demo, dated by the window's clock (see `App::clock`).
pub fn load(s: &mut App) {
    let now = (s.clock)() / 1000;
    let me = user("u-me", "Caio Moreira");
    let bia = user("u-bia", "Bia Santos");
    let rafa = user("u-rafa", "Rafael Okada");
    let doing = || status("Em desenvolvimento", Category::InProgress);
    let review = || status("Em revisão", Category::InProgress);
    let todo = || status("A fazer", Category::ToDo);
    let done = || status("Concluído", Category::Done);

    let mut mine = vec![
        card(now, TOP, "Pix: QR code expira antes do tempo mostrado na tela", doing(), "Bug", "Highest", Some(me.clone()), Some(EPIC), 0),
        card(now, "PAG-1209", "Guardar o último método de pagamento usado por cliente", review(), "Story", "High", Some(me.clone()), Some(EPIC), 3),
        card(now, "PAG-1201", "Trocar polling do status do Pix por webhook", doing(), "Task", "Medium", Some(me.clone()), None, 20),
        card(now, "PAG-1226", "Mensagem de erro do cartão recusado sem motivo legível", todo(), "Bug", "High", Some(me.clone()), Some(EPIC), 5),
        card(now, "PAG-1230", "Teste de carga do endpoint de captura", todo(), "Task", "Medium", Some(me.clone()), None, 30),
        card(now, "PAG-1198", "Remover flag antiga do checkout v1", todo(), "Task", "Low", Some(me.clone()), None, 80),
        card(now, "PAG-1187", "Boleto: linha digitável copiada com espaços", done(), "Bug", "Medium", Some(me.clone()), Some(EPIC), 50),
        card(now, "PAG-1175", "Documentar contrato do evento payment.captured", done(), "Task", "Low", Some(me.clone()), None, 120),
    ];
    // Flagged in Jira: the first (open in the reading pane) and one further down.
    for c in mine.iter_mut().filter(|c| c.key == TOP || c.key == "PAG-1201") {
        c.flagged = Some(true);
    }
    let grabs = vec![
        card(now, "PAG-1232", "Parcelamento: total exibido difere do cobrado em 1 centavo", todo(), "Bug", "High", None, Some(EPIC), 2),
        card(now, "PAG-1229", "Cupom não aplica quando o carrinho tem item de assinatura", todo(), "Bug", "Medium", None, None, 9),
        card(now, "PAG-1224", "Spike: tokenização de cartão com o novo provedor", todo(), "Story", "Medium", None, None, 26),
    ];
    let sprint: Vec<Card> = mine
        .iter()
        .cloned()
        .chain(grabs.iter().cloned())
        .chain([
            card(now, "PAG-1219", "Retry com backoff na notificação de estorno", doing(), "Task", "Medium", Some(bia.clone()), None, 4),
            card(now, "PAG-1216", "Página de recibo com link de segunda via", review(), "Story", "Medium", Some(rafa.clone()), Some(EPIC), 7),
        ])
        .collect();

    let mut top = mine[0].clone();
    top.labels = vec!["pix".into(), "cliente-reclamou".into()];
    let detail = Detail {
        card: top.clone(),
        description: "O QR code do Pix mostra **30 minutos** de validade, mas a cobrança expira no provedor em **15**. \
Quem paga entre o minuto 15 e o 30 recebe erro e o pedido fica pendente.\n\n\
### Como reproduzir\n\n1. Fechar um pedido com Pix em homologação\n2. Esperar 16 minutos\n3. Pagar pelo app do banco\n\n\
### Esperado\n\nA validade na tela é a mesma da cobrança. Se o provedor não aceitar 30 minutos, a tela mostra 15.\n\n\
```\nPOST /v2/cob\n{ \"calendario\": { \"expiracao\": 900 } }\n```\n\n\
> Ticket do suporte com 14 casos só ontem: [SUP-882](https://exemplo.atlassian.net/browse/SUP-882)"
            .into(),
        comments_total: 2,
        comments_partial: false,
        comments: vec![
            Comment {
                id: "1".into(),
                author: Some(bia.clone()),
                created_ms: (now - 3600 * 26) * 1000,
                edited: false,
                body: "Confirmei no log do provedor: estamos mandando `expiracao: 900` fixo desde o deploy de terça.".into(),
                mentions: Vec::new(),
                mention_names: Vec::new(),
            },
            Comment {
                id: "2".into(),
                author: Some(me.clone()),
                created_ms: (now - 3600 * 2) * 1000,
                edited: true,
                body: "Vou ler a validade da configuração da loja e usar o mesmo valor nos dois lugares. PR até amanhã.".into(),
                mentions: Vec::new(),
                mention_names: Vec::new(),
            },
        ],
        children: vec![
            card(now, "PAG-1215", "Ler validade da configuração da loja", done(), "Subtarefa", "Medium", Some(me.clone()), None, 1),
            card(now, "PAG-1217", "Contagem regressiva usa o horário do servidor", doing(), "Subtarefa", "Medium", Some(me.clone()), None, 1),
            card(now, "PAG-1218", "Teste de ponta a ponta com 16 minutos", todo(), "Subtarefa", "Medium", None, None, 1),
        ],
        full_children: 3,
        children_partial: false,
        children_read_ms: 0,
        embedded_ids: vec![],
        links: vec![Link {
            id: "l-1".into(),
            type_id: "10003".into(),
            other_side: Side::Inward,
            relation: "é causado por".into(),
            issue_id: "id-PAG-1170".into(),
            key: "PAG-1170".into(),
            summary: "Unificar chamadas ao provedor de Pix".into(),
            status: Some(done()),
            kind: Some(kind("Story")),
            priority: Some("Medium".into()),
        }],
        attachments: Vec::new(),
        components: vec!["checkout".into()],
        fix_versions: Vec::new(),
        sprint: Some("Pagamentos 42".into()),
        points: Some(3.0),
        due: None,
        resolution: None,
        fetched_ms: now * 1000,
    };

    s.me = Some(me);
    s.signin = None;
    s.cfg = Some(jbb_core::Config::new("pagamentos".into(), "caio@pagamentos.dev".into(), String::new()));
    s.booted = true;
    s.projects = vec!["PAG".into()];
    s.rebuild_views();
    for (id, cards) in [("mine", mine), ("up-for-grabs", grabs), ("sprint", sprint)] {
        let jql = s.view(id).map(|v| v.jql.clone()).unwrap_or_default();
        s.lists.insert(id.into(), ListState { cards, jql, fetched_ms: (now - 40) * 1000, ..ListState::default() });
    }
    s.current = "mine".into();
    s.rebuild_rows();
    s.selected = Some(top.key.clone());
    s.development.insert(Development::lookup_key(&top).to_owned(), Development {
        asked: f64::INFINITY,
        jira: Some(Ok(DevelopmentSummary {
            branches: 1,
            commits: 1,
            last_commit: Some(now - 3600),
            pull_requests: 1,
            pull_request_state: Some("OPEN".into()),
            builds: 1,
            successful_builds: 1,
            ..Default::default()
        })),
        github: Some(Ok(prs())),
        items: [
            (DevelopmentKind::Branch, "PAG-1214-ajusta-cobranca", "tree/PAG-1214-ajusta-cobranca", Some("a1463c2"), None),
            (DevelopmentKind::Commit, "Corrige o arredondamento da cobrança", "commit/a1463c2", Some("a1463c2"), None),
            (DevelopmentKind::PullRequest, "Ajusta o cálculo da cobrança", "pull/42", Some("42"), Some("OPEN")),
            (DevelopmentKind::Build, "Testes de pagamentos", "actions/runs/91", Some("91"), Some("successful")),
        ].into_iter().map(|(kind, title, path, reference, state)| {
            let item = DevelopmentItem {
                title: title.into(),
                url: Some(format!("https://github.com/org/pagamentos/{path}")),
                source: Some("pagamentos".into()),
                reference: reference.map(str::to_owned),
                author: (kind != DevelopmentKind::Build).then(|| "Ana Ribeiro".into()),
                updated: Some(now - 3600),
                state: state.map(str::to_owned),
                ..Default::default()
            };
            (kind, DevelopmentReading { asked: f64::INFINITY, answer: Some(Ok(DevelopmentItems { items: vec![item], partial: false })), ..Default::default() })
        }).collect(),
        ..Default::default()
    });
    s.seen = vec![top];
    s.keep_detail(detail, None, crate::state::Source::Jira);
}

/// The pull requests of the demo's open card: one in review, one merged, and one maybe its.
fn prs() -> jbb_core::github::Found {
    use jbb_core::github::{Check, Pr};
    let pr = |number: u64, title: &str, state: &str, review: Option<&str>, check: Option<(&str, &str)>| Pr {
        number,
        title: title.into(),
        state: state.into(),
        is_draft: false,
        review_decision: review.map(Into::into),
        status_check_rollup: check.map(|(status, conclusion)| vec![Check { status: Some(status.into()), conclusion: Some(conclusion.into()).filter(|c: &String| !c.is_empty()), ..Check::default() }]),
        url: format!("https://github.com/org/pagamentos/pull/{number}"),
        head_ref_name: format!("PAG-1214-pr-{number}"),
    };
    jbb_core::github::Found {
        linked: vec![pr(482, "PAG-1214: usa a validade da cobrança no QR code", "OPEN", Some("REVIEW_REQUIRED"), Some(("IN_PROGRESS", ""))), pr(470, "PAG-1214: mostra a validade no checkout", "MERGED", Some("APPROVED"), Some(("COMPLETED", "SUCCESS")))],
        possible: vec![pr(475, "Troca o polling do Pix por webhook", "OPEN", None, None)],
    }
}

/// The demo's epic open (the scene `epic`): its children each in the column of the board that
/// shows them, known by Jira ids so they can be moved from it.
pub fn load_epic(s: &mut App) {
    let now = (s.clock)() / 1000;
    for c in s.lists.values_mut().flat_map(|l| l.cards.iter_mut()).chain(s.seen.iter_mut()) {
        c.id = format!("id-{}", c.key);
    }
    // The open card's reading by its id too, as Jira's has it (see `scene_bulk`).
    if let Some(mut d) = s.details.get(TOP).cloned() {
        d.card.id = format!("id-{TOP}");
        s.keep_detail(d, None, crate::state::Source::Jira);
    }
    let sprint = s.lists.get("sprint").map(|l| l.cards.clone()).unwrap_or_default();
    let children: Vec<Card> = sprint.into_iter().filter(|c| c.parent.as_ref().is_some_and(|p| p.key == EPIC.0)).collect();
    let mut epic = card(now, EPIC.0, EPIC.1, status("Em desenvolvimento", Category::InProgress), "Epic", "High", Some(user("u-ana", "Ana Ribeiro")), None, 6);
    epic.id = format!("id-{}", EPIC.0);
    let Some(mut d) = s.details.get(TOP).cloned() else { return };
    d.card = epic.clone();
    d.description = "Juntar carrinho, entrega e pagamento em uma só página para reduzir o abandono no checkout.".into();
    d.full_children = children.len();
    d.children = children;
    d.links.clear();
    d.comments.clear();
    d.comments_total = 0;
    let col = |name: &str, statuses: &[&str]| jbb_core::board::Column { name: name.into(), statuses: statuses.iter().map(|s| (*s).to_owned()).collect(), max: None };
    let board = jbb_core::board::Board {
        id: 7,
        name: "Pagamentos".into(),
        columns: vec![col("Backlog", &["A fazer"]), col("Fazendo", &["Em desenvolvimento"]), col("Code review", &["Em revisão"]), col("Pronto", &["Concluído"])],
        ..Default::default()
    };
    s.project_boards.insert("PAG".into(), (vec![board], 0));
    s.selected = Some(epic.key.clone());
    s.seen = vec![epic];
    s.keep_detail(d, None, crate::state::Source::Jira);
}

/// The demo's inbox (the scene `inbox`): its cards get Jira ids, which the other scenes' don't.
pub fn load_inbox(s: &mut App) {
    let list = |id: &str| s.lists.get(id).map(|l| l.cards.clone()).unwrap_or_default();
    let (mine, grabs) = (list("mine"), list("up-for-grabs"));
    let attention = inbox((s.clock)(), &mine, &grabs, &user("u-rafa", "Rafael Okada"));
    s.inbox_arrived(s.inbox.req(), Ok(Box::new(attention)), false);
}

/// The inbox of the made-up team, as the engine would read it: a correction, a comment that
/// mentions me, a review standing still, a due date, an impediment and the rest.
fn inbox(now: i64, mine: &[Card], grabs: &[Card], rafa: &User) -> InboxData {
    const DAY: i64 = 86_400_000;
    let with_id = |c: &Card| Card { id: c.key.trim_start_matches("PAG-").into(), ..c.clone() };
    let find = |key: &str| mine.iter().chain(grabs).find(|c| c.key == key).map(with_id).expect("a card of the demo");
    let row = |key: &str, facts: Facts| Row { card: find(key), facts, found: Vec::new(), partial: false };
    let mut review = row(
        "PAG-1209",
        Facts { column: Some(ColumnTime { column: "Em revisão".into(), since_ms: now - 5 * DAY, median_ms: 4 * DAY, limit: false, statuses: Vec::new(), board: true }), ..Facts::default() },
    );
    review.found = vec![Comment {
        id: "31".into(),
        author: Some(rafa.clone()),
        created_ms: now - 2 * 3_600_000,
        edited: false,
        body: "@Caio Moreira consegue olhar o teste que falhou no CI?".into(),
        mentions: vec!["u-me".into()],
        mention_names: vec!["Caio Moreira".into()],
    }];
    // The team's zone (UTC-3): "tomorrow" is the zone's, whatever the hour in UTC.
    let zone = jbb_core::inbox::Zone::fixed(-10_800);
    let today = zone.day(now);
    let rows = vec![
        row(TOP, Facts { corrects: vec!["PAG-1180".into()], ..Facts::default() }),
        review,
        row("PAG-1226", Facts { due_day: Some(today + 1), ..Facts::default() }),
        row("PAG-1201", Facts { flagged: true, ..Facts::default() }),
        row("PAG-1232", Facts { blocks: vec!["PAG-1216".into()], ..Facts::default() }),
        // My question three days ago: past its working hours, whatever the weekday.
        row("PAG-1230", Facts::default()),
        row("PAG-1198", Facts { asked: Some(Asked { at_ms: now - 3 * DAY, to: Some("Ana Ribeiro".into()) }), ..Facts::default() }),
    ];
    let read = Read { version_ms: now - 30 * DAY, frontier: Frontier { ms: now - 30 * DAY, id: "1".into() } };
    InboxData { rows, reads: HashMap::from([("1209".to_owned(), read)]), weights: Weights::default(), zone, ..InboxData::default() }
}

/// The capture form of a task with every kind of field, filled in part.
pub fn capture(s: &mut App) {
    use jbb_core::capture::{self, Field, Input, Kind};
    let parent = s.cards().first().cloned();
    let Some(c) = s.capture.as_mut() else { return };
    let project = c.project_key();
    let kind = |id: &str, name: &str, subtask| Kind { id: id.into(), name: name.into(), subtask };
    c.kind = "10001".into();
    c.kinds = Some((project.clone(), Some(Ok(("10000".into(), vec![kind("10001", "Tarefa", false), kind("10002", "Bug", false), kind("10003", "Subtarefa", true)])))));
    let f = |id: &str, name: &str, input, required| Field { id: id.into(), name: name.into(), input, required, default: false };
    let fields = capture::form(vec![
        f("summary", "Resumo", Input::Text, true),
        f("description", "Descrição", Input::LongText, false),
        f("parent", "Pai", Input::Parent, false),
        f("assignee", "Responsável", Input::User, false),
        f("priority", "Prioridade", Input::Choice(vec![("2".into(), "Alta".into()), ("3".into(), "Média".into())]), true),
        f("duedate", "Data limite", Input::Date, true),
    ]);
    for (id, text) in [("summary", "Conciliação do Pix duplica estornos parciais"), ("description", "Acontece quando o estorno chega antes da liquidação."), ("duedate", "")] {
        c.texts.insert(id.into(), rune::TextEdit::new(text));
    }
    if let Some(p) = parent {
        c.texts.insert("parent".into(), rune::TextEdit::new(&p.key));
        c.parent = Some((p.key.clone(), Some(Ok(Box::new(p)))));
    }
    c.picks.insert("assignee".into(), capture::ME.into());
    c.picks.insert("priority".into(), "3".into());
    c.fields = Some(((project, "10001".into()), Some(Ok(fields))));
}

/// The demo's patch: what PR 482 changes.
const PR_PATCH: &str = "diff --git a/src/pix/qr.rs b/src/pix/qr.rs
index 3f1a2b0..9c4d7e1 100644
--- a/src/pix/qr.rs
+++ b/src/pix/qr.rs
@@ -12,14 +12,16 @@ use crate::cobranca::Cobranca;
 /// O QR code de uma cobrança Pix.
 pub struct Qr {
     pub payload: String,
-    pub expira_em: Duration,
+    /// Quando a cobrança vence: o QR code não vale depois disso.
+    pub vence_em: OffsetDateTime,
 }
 
 impl Qr {
     pub fn de(cobranca: &Cobranca) -> Qr {
-        let expira_em = Duration::from_secs(15 * 60);
-        Qr { payload: payload(cobranca), expira_em }
+        let vence_em = cobranca.criada_em + cobranca.validade;
+        Qr { payload: payload(cobranca), vence_em }
     }
+
+    pub fn vencido(&self, agora: OffsetDateTime) -> bool {
+        agora >= self.vence_em
+    }
 }
diff --git a/src/checkout/tela.rs b/src/checkout/tela.rs
index 77ab010..5be2c3f 100644
--- a/src/checkout/tela.rs
+++ b/src/checkout/tela.rs
@@ -40,3 +40,3 @@ fn contagem(qr: &Qr, agora: OffsetDateTime) -> String {
-    let restante = qr.expira_em;
+    let restante = qr.vence_em - agora;
     format!(\"{:02}:{:02}\", restante.whole_minutes(), restante.whole_seconds() % 60)
 }
diff --git a/tests/pix_qr.rs b/tests/pix_qr.rs
new file mode 100644
index 0000000..b8e21aa
--- /dev/null
+++ b/tests/pix_qr.rs
@@ -0,0 +1,8 @@
+use pagamentos::pix::Qr;
+
+#[test]
+fn o_qr_code_vence_com_a_cobranca() {
+    let cobranca = cobranca_de_teste(30 * 60);
+    let qr = Qr::de(&cobranca);
+    assert!(qr.vencido(cobranca.criada_em + cobranca.validade));
+}
";

/// The pull request dialog over the demo, on `tab`, PR 482 read.
pub fn pr(s: &mut App, tab: crate::state::PrTab) {
    use jbb_core::github::{Check, Label, Login, PrView, Review};
    let now = (s.clock)() / 1000;
    let url = "https://github.com/org/pagamentos/pull/482".to_owned();
    let check = |workflow: &str, name: &str, conclusion: &str, status: &str, took: Option<i64>| Check {
        status: Some(status.into()),
        conclusion: Some(conclusion.into()).filter(|c: &String| !c.is_empty()),
        name: Some(name.into()),
        workflow_name: Some(workflow.into()),
        details_url: Some(format!("https://github.com/org/pagamentos/actions/runs/91/job/{}", name.len())),
        started_at: Some(now - 1800),
        completed_at: took.map(|t| now - 1800 + t),
        ..Check::default()
    };
    let view = PrView {
        number: 482,
        title: "PAG-1214: usa a validade da cobrança no QR code".into(),
        state: "OPEN".into(),
        is_draft: false,
        author: Some(Login { login: "ana-ribeiro".into() }),
        body: "Corrige **PAG-1214**: o QR code do Pix expirava em 15 minutos fixos, antes da validade da cobrança.\n\n- `Qr` guarda quando a cobrança vence.\n- A contagem do checkout usa esse horário.\n- Teste novo cobre o vencimento.".into(),
        base_ref_name: "main".into(),
        head_ref_name: "PAG-1214-pr-482".into(),
        created_at: Some(now - 2 * 86_400),
        updated_at: Some(now - 1800),
        merged_at: None,
        additions: 17,
        deletions: 5,
        changed_files: 3,
        review_decision: Some("REVIEW_REQUIRED".into()),
        latest_reviews: vec![Review { author: Some(Login { login: "rafael-okada".into() }), state: "COMMENTED".into() }],
        labels: vec![Label { name: "pix".into() }, Label { name: "bug".into() }],
        status_check_rollup: vec![
            check("CI", "Testes", "SUCCESS", "COMPLETED", Some(252)),
            check("CI", "Clippy", "SUCCESS", "COMPLETED", Some(71)),
            check("CI", "Testes de integração", "FAILURE", "COMPLETED", Some(418)),
            check("CI", "Build", "", "IN_PROGRESS", None),
        ],
        url: url.clone(),
    };
    s.pr = Some(crate::state::PrScreen { url, repo: "org/pagamentos".into(), number: 482, req: 0, tab, view: Some(Ok(view)), diff: Some(Ok(())) });
    s.pr_diff.set_files(rune_kit::diff::parse(PR_PATCH));
}
