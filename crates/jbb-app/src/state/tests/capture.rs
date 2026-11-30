//! Capturing a card (Ctrl N): the draft, its sendings, and what Jira answers to them.

use jbb_core::capture::{Field, Input, Kind, Sent};

use super::*;
use crate::state::INBOX;
use crate::state::capture::Capture;
use crate::testing::{NOW, set_clock};

fn draft(rt: &Runtime<App>) -> &Capture {
    rt.state.capture.as_ref().expect("a draft")
}

fn summary(rt: &mut Runtime<App>, text: &str) {
    rt.state.capture.as_mut().and_then(|c| c.texts.get_mut("summary")).expect("a summary").text = text.into();
}

/// Ctrl N on the card after [`TOP`], with Jira's answers for PAG: a subtask type and a task
/// type, whose fields are a summary (required) and an assignee. The draft's id.
fn capture_with_fields(rt: &mut Runtime<App>) -> String {
    typed(rt, "j");
    press(rt, Key::Command('n'), ctrl());
    let kind = |id: &str, name: &str, subtask| Kind { id: id.into(), name: name.into(), subtask };
    deliver(rt, Ev::CaptureKinds { project: "PAG".into(), kinds: Ok(("100".into(), vec![kind("3", "Subtarefa", true), kind("1", "Tarefa", false)])) });
    let fields = vec![
        Field { id: "summary".into(), name: "Resumo".into(), input: Input::Text, required: true, default: false },
        Field { id: "assignee".into(), name: "Responsável".into(), input: Input::User, required: false, default: false },
    ];
    deliver(rt, Ev::CaptureFields { project: "PAG".into(), kind: "1".into(), fields: Ok(fields) });
    draft(rt).id.clone()
}

/// The draft filled and sent, and Jira's answer that it can't say whether the card was created.
fn sent_unsure(rt: &mut Runtime<App>) -> String {
    let id = capture_with_fields(rt);
    summary(rt, "Pix duplica estornos");
    rt.state.submit_capture(false);
    deliver(rt, Ev::Captured { draft: id.clone(), project: "PAG".into(), sent: Sent::Unsure("Não deu para confirmar se o card foi criado.".into()) });
    assert!(draft(rt).unsure());
    id
}

#[test]
fn ctrl_n_asks_for_the_types_and_fields_of_the_selected_card_s_project() {
    let mut rt = demo();
    // A card of another project than the demo's others, selected.
    let req = rt.state.lists["mine"].req;
    let mut cards = rt.state.lists["mine"].cards.clone();
    cards.push(Card { project_key: "OPS".into(), project_id: "10020".into(), project_name: "Operações".into(), ..testing::card("OPS-5") });
    list_answer(&mut rt, "mine", req, cards);
    reselect(&mut rt, "OPS-5");
    press(&mut rt, Key::Command('n'), ctrl());
    assert!(rt.state.capture_open());
    let c = draft(&rt);
    assert_eq!(c.project_key(), "OPS", "the selected card's project, none captured yet");
    assert!(c.texts["summary"].focused && !c.project.focused, "typing goes to the summary while the fields load");
    assert!(matches!(&c.kinds, Some((p, None)) if p == "OPS"), "its types asked for: {:?}", c.kinds.as_ref().map(|(p, _)| p));
    let kind = |id: &str, name: &str, subtask| Kind { id: id.into(), name: name.into(), subtask };
    deliver(&mut rt, Ev::CaptureKinds { project: "OPS".into(), kinds: Ok(("10020".into(), vec![kind("3", "Subtarefa", true), kind("1", "Tarefa", false)])) });
    let c = draft(&rt);
    assert_eq!(c.kind, "1", "the first type that isn't a subtask");
    assert!(matches!(&c.fields, Some((at, None)) if *at == ("OPS".to_owned(), "1".to_owned())), "its fields asked for: {:?}", c.fields.as_ref().map(|(at, _)| at));
}

#[test]
fn a_project_lookup_starts_at_the_deadline_and_the_field_stays_editable() {
    let mut rt = runtime(|s| {
        scene_demo(s);
        s.selected = None;
        s.capture_project = None;
    });
    rt.key(KeyEvent { key: Key::Command('n'), mods: ctrl() });
    advance(&mut rt, 0.0);
    // When the final edit is at 0.3, subtracting it at 0.7 rounds to less than 0.4.
    rt.key(KeyEvent { key: Key::Text("PAG".into()), mods: Mods::default() });
    advance(&mut rt, 0.3);
    assert_eq!(draft(&rt).project.text, "PAG");
    assert!(draft(&rt).kinds.is_none());
    advance(&mut rt, 0.4);
    assert!(matches!(&draft(&rt).kinds, Some((p, None)) if p == "PAG"));

    typed(&mut rt, "S");
    deliver(&mut rt, Ev::CaptureKinds { project: "PAG".into(), kinds: Ok(("100".into(), Vec::new())) });
    assert_eq!(draft(&rt).project.text, "PAGS");
    assert!(draft(&rt).project.focused && draft(&rt).kinds().is_none());
}

#[test]
fn ctrl_enter_from_a_select_checks_required_fields() {
    let mut rt = demo();
    capture_with_fields(&mut rt);
    press(&mut rt, Key::Tab, Mods::default());
    assert!(!draft(&rt).texts["summary"].focused, "focus left the summary");
    press(&mut rt, Key::Enter, Mods { ctrl: true, ..Mods::default() });
    let c = draft(&rt);
    assert!(!c.sending);
    assert!(c.problem.as_deref().is_some_and(|p| p.contains("Resumo")), "the required field named: {:?}", c.problem);
    assert!(c.said, "the problem said to the screen reader in the key's frame");
}

#[test]
fn a_closed_capture_keeps_its_draft() {
    let mut rt = demo();
    let id = capture_with_fields(&mut rt);
    summary(&mut rt, "Pix duplica estornos");
    press(&mut rt, Key::Escape, Mods::default());
    assert!(!rt.state.capture_open());
    press(&mut rt, Key::Command('n'), ctrl());
    assert!(rt.state.capture_open());
    let c = draft(&rt);
    assert_eq!((c.id.as_str(), c.texts["summary"].text.as_str()), (id.as_str(), "Pix duplica estornos"));
}

#[test]
fn an_answer_with_the_form_closed_is_said_when_it_opens() {
    let mut rt = demo();
    let id = capture_with_fields(&mut rt);
    summary(&mut rt, "Pix duplica estornos");
    rt.state.submit_capture(false);
    assert!(draft(&rt).sending && draft(&rt).sent.as_ref().is_some_and(|(p, _)| p == "PAG"));
    press(&mut rt, Key::Escape, Mods::default());
    deliver(&mut rt, Ev::Captured { draft: id, project: "PAG".into(), sent: Sent::Unsure("Não deu para confirmar se o card foi criado.".into()) });
    let c = draft(&rt);
    assert!(c.unsure() && !c.sending && !c.open && !c.said);
    press(&mut rt, Key::Command('n'), ctrl());
    assert!(draft(&rt).open && draft(&rt).said, "said with the form back");
}

#[test]
fn an_unsure_capture_is_never_sent_again_unasked() {
    let mut rt = demo();
    sent_unsure(&mut rt);
    rt.state.submit_capture(false);
    assert!(!draft(&rt).sending, "not sent again without asking");
    rt.state.submit_capture(true);
    assert!(draft(&rt).sending, "sent again when asked to");
}

#[test]
fn a_resend_after_unsure_only_goes_to_its_project() {
    let mut rt = demo();
    sent_unsure(&mut rt);
    // What fails after an unsure sending leaves it unsure.
    summary(&mut rt, "");
    rt.state.submit_capture(true);
    let c = draft(&rt);
    assert!(c.unsure() && !c.sending && c.problem.as_deref().is_some_and(|p| p.contains("Resumo")));
    summary(&mut rt, "Pix duplica estornos");
    // Never to another project: the search looks only in the unsure one's.
    rt.state.capture.as_mut().expect("a draft").project.text = "OUT".into();
    rt.state.submit_capture(true);
    let c = draft(&rt);
    assert!(!c.sending && c.problem.as_deref().is_some_and(|p| p.contains("PAG")), "{:?}", c.problem);
    rt.state.capture.as_mut().expect("a draft").project.text = "PAG".into();
    rt.state.submit_capture(true);
    assert!(draft(&rt).sending);
}

#[test]
fn a_refusal_after_unsure_keeps_the_earliest_unsure() {
    let mut rt = demo();
    let id = sent_unsure(&mut rt);
    let first = Some(("PAG".to_owned(), NOW));
    assert_eq!(draft(&rt).unsure, first, "unsure of the sending at NOW");
    // Each resend a minute later than the one before, so the earliest is told apart.
    set_clock(NOW + 60_000);
    rt.state.submit_capture(true);
    assert!(draft(&rt).sending && draft(&rt).sent == Some(("PAG".to_owned(), NOW + 60_000)), "sent again, dated now");
    deliver(&mut rt, Ev::Captured { draft: id.clone(), project: "PAG".into(), sent: Sent::Refused("O Jira respondeu 400.".into()) });
    assert_eq!(draft(&rt).unsure, first, "still unsure of the first");
    rt.state.submit_capture(false);
    assert!(!draft(&rt).sending);
    set_clock(NOW + 120_000);
    rt.state.submit_capture(true);
    assert!(draft(&rt).sending && draft(&rt).sent == Some(("PAG".to_owned(), NOW + 120_000)), "sent again, dated now");
    deliver(&mut rt, Ev::Captured { draft: id, project: "PAG".into(), sent: Sent::Unsure("Sem conexão.".into()) });
    assert_eq!(draft(&rt).unsure, first, "searched from the earliest");
}

#[test]
fn a_created_card_opens() {
    let mut rt = demo();
    let id = capture_with_fields(&mut rt);
    summary(&mut rt, "Pix duplica estornos");
    rt.state.submit_capture(false);
    deliver(&mut rt, Ev::Captured { draft: id, project: "PAG".into(), sent: Sent::Created("PAG-2000".into()) });
    assert!(rt.state.capture.is_none(), "done with the draft");
    assert_eq!(rt.state.capture_project.as_deref(), Some("PAG"));
    assert_eq!(rt.state.selected.as_deref(), Some("PAG-2000"), "the card created opens");
    assert_eq!(notice(&rt), said("PAG-2000 criado", false));
}

#[test]
fn a_capture_refused_keeps_the_draft_with_jiras_message() {
    let mut rt = demo();
    let id = capture_with_fields(&mut rt);
    summary(&mut rt, "Pix duplica estornos");
    rt.state.submit_capture(false);
    deliver(&mut rt, Ev::Captured { draft: id, project: "PAG".into(), sent: Sent::Refused("O Jira respondeu 400. summary: obrigatório".into()) });
    let c = draft(&rt);
    assert_eq!(c.problem.as_deref(), Some("O Jira respondeu 400. summary: obrigatório"));
    assert!(!c.unsure() && !c.sending);
}

#[test]
fn rejected_credentials_go_back_to_sign_in_on_the_default_list() {
    let mut rt = demo();
    assert_ne!(rt.state.current, INBOX);
    let cfg = rt.state.cfg.clone();
    deliver(&mut rt, Ev::Rejected { cfg, error: "outra conta".into() });
    assert!(rt.state.cfg.is_none() && rt.state.lists.is_empty());
    assert_eq!(rt.state.signin.as_ref().and_then(|f| f.error.as_deref()), Some("outra conta"));
    assert_eq!(rt.state.current, INBOX);
}

#[test]
fn a_capture_sent_as_the_token_was_refused_comes_back_unsure_for_the_same_account() {
    let mut rt = demo();
    capture_with_fields(&mut rt);
    summary(&mut rt, "Pix duplica estornos");
    rt.state.submit_capture(false);
    let (cfg, me) = (rt.state.cfg.clone().expect("signed in"), rt.state.me.clone().expect("someone"));
    deliver(&mut rt, Ev::Rejected { cfg: Some(cfg.clone()), error: "token expirado".into() });
    assert!(rt.state.capture.is_none(), "not shown under the sign-in");
    deliver(&mut rt, Ev::SignedIn(Ok((cfg, me))));
    let c = draft(&rt);
    assert_eq!(c.texts["summary"].text, "Pix duplica estornos");
    assert!(!c.sending && c.unsure.as_ref().is_some_and(|(p, _)| p == "PAG"), "a sending never answered may have created it");
}

#[test]
fn a_capture_comes_back_for_the_account_its_credentials_were_confirmed_for() {
    let mut rt = demo();
    // No profile yet (an empty cache): the account the refused credentials were confirmed for.
    let me = rt.state.me.take().expect("someone");
    rt.state.cfg = rt.state.cfg.take().map(|c| c.with_account(me.account_id.clone()));
    rt.state.open_capture();
    let cfg = rt.state.cfg.clone().expect("signed in");
    deliver(&mut rt, Ev::Rejected { cfg: Some(cfg.clone()), error: "token expirado".into() });
    assert!(rt.state.capture.is_none());
    deliver(&mut rt, Ev::SignedIn(Ok((cfg, me))));
    assert!(rt.state.capture.is_some());
}

#[test]
fn another_account_never_sees_the_capture() {
    let mut rt = demo();
    rt.state.open_capture();
    summary(&mut rt, "Pix duplica estornos");
    let (cfg, mut me) = (rt.state.cfg.clone().expect("signed in"), rt.state.me.clone().expect("someone"));
    deliver(&mut rt, Ev::Rejected { cfg: Some(cfg.clone()), error: "token expirado".into() });
    me.account_id = "outra".into();
    deliver(&mut rt, Ev::SignedIn(Ok((cfg, me))));
    assert!(rt.state.capture.is_none());
}
