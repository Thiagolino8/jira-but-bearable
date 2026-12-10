//! Toasts and what's said to the screen reader: failures in order, each its full time from the
//! frame that shows it, warnings of lost writes over them, and a close that waits to warn.

use super::*;
use crate::shell::may_close;
use crate::state::{Action, Spoken};

#[test]
fn failures_keep_their_order_around_the_filters_warning() {
    let mut rt = demo();
    rt.state.toast("parou".into(), true);
    rt.state.warn_lost("filtros", false);
    rt.state.toast("outro".into(), true);
    rt.state.toast("notícia".into(), false);
    assert_eq!(toast(&rt).as_deref(), Some("filtros"));
    rt.frame(TICK); // shows it: its time starts
    advance(&mut rt, 7.0);
    assert_eq!(toast(&rt).as_deref(), Some("parou"));
    advance(&mut rt, 7.0);
    assert_eq!(toast(&rt).as_deref(), Some("outro"));
    advance(&mut rt, 7.0);
    assert_eq!(toast(&rt), None, "news never waits behind a failure");
}

#[test]
fn two_lost_writes_warnings_each_get_their_time() {
    let mut rt = demo();
    rt.state.warn_lost("filtros de A", false);
    rt.state.warn_lost("filtros de B", false);
    let shown = |rt: &Runtime<App>| rt.state.toast.as_ref().map(|t| (t.text.clone(), t.keep));
    assert_eq!(shown(&rt), Some(("filtros de A".into(), true)));
    rt.frame(TICK);
    advance(&mut rt, 7.0);
    assert_eq!(shown(&rt), Some(("filtros de B".into(), true)));
}

#[test]
fn a_warning_left_waiting_shows_with_nothing_on_screen() {
    let mut rt = demo();
    rt.state.warn_lost("filtros de A", false);
    rt.state.warn_lost("filtros de B", false);
    rt.state.toast = None; // as a switch of account with the first one's time just up
    rt.frame(TICK);
    assert_eq!(toast(&rt).as_deref(), Some("filtros de B"));
}

#[test]
fn a_warning_gets_its_time_from_when_it_shows() {
    let mut rt = demo();
    // Nothing else due: the open card's fields read once it rests.
    advance(&mut rt, 1.0);
    rt.state.warn_lost("perdeu", true);
    // The frame that shows it comes seconds after (a busy main thread), before anything else
    // wakes the window (a time shown turning, say: one frame that long would poll at that wake
    // on its way). Counted from then, it's still there past 6 s from when it was asked for.
    let late = rt.wake_deadline().map_or(30.0, |due| due - rt.state.now - 0.01).min(30.0);
    assert!(late > 3.0, "{late}");
    advance(&mut rt, late);
    assert!(rt.state.toast.as_ref().is_some_and(|t| t.said && t.text == "perdeu"));
    advance(&mut rt, 5.0);
    assert!(rt.state.toast.is_some(), "5 s after it showed");
    advance(&mut rt, 2.0);
    assert_eq!(toast(&rt), None, "gone after its 6 s");
}

#[test]
fn a_warning_that_stops_a_close_goes_first_and_the_other_comes_back() {
    let mut rt = demo();
    rt.state.warn_lost("filtros", false);
    rt.frame(TICK);
    rt.state.warn_lost("perdeu", true);
    assert_eq!(toast(&rt).as_deref(), Some("perdeu"));
    rt.frame(TICK);
    advance(&mut rt, 7.0);
    assert_eq!(toast(&rt).as_deref(), Some("filtros"), "back after it, its full time again");
    rt.frame(TICK);
    advance(&mut rt, 7.0);
    assert_eq!(toast(&rt), None);
}

#[test]
fn closing_waits_for_the_warning_of_losses_to_show() {
    let mut rt = demo();
    rt.state.warn_lost("perdeu", true);
    rt.state.closing = true;
    assert_eq!(may_close(&mut rt.state), Some(false), "not on screen yet");
    assert!(!rt.state.closing, "called off");
    rt.frame(TICK);
    assert!(rt.state.toast.as_ref().is_some_and(|t| t.said));
    assert_eq!(may_close(&mut rt.state), Some(true));
}

fn spoken(text: &str, error: bool) -> Option<Spoken> {
    Some(Spoken { text: text.into(), error, keep: false })
}

#[test]
fn what_two_polls_of_one_frame_say_is_said_together() {
    let mut rt = demo();
    let s = &mut rt.state;
    assert_eq!(s.say(1.0, None, None), None);
    assert_eq!(s.say(1.0, spoken("A lista falhou.", false), None), Some(("A lista falhou.".into(), false)));
    // Another poll of that frame says more: both.
    assert_eq!(s.say(1.0, spoken("Salvo.", true), None), Some(("A lista falhou. Salvo.".into(), true)));
    assert_eq!(s.say(1.0, None, None), None, "nothing new: it stands");
    // The next frame starts over.
    assert_eq!(s.say(1.5, spoken("Pronto.", false), None), Some(("Pronto.".into(), false)));
    // A retry notice no longer true isn't said.
    assert_eq!(s.say(2.0, None, Some(TOP.into())), None);
}

#[test]
fn signing_out_takes_back_what_a_poll_said_of_the_account() {
    let mut rt = demo();
    let s = &mut rt.state;
    // Signed out after a poll of the frame said a card's news: replaced, by nothing.
    assert!(s.say(1.0, spoken("PAG-1214 avançou até Concluído.", false), None).is_some());
    s.act(Action::SignOut, &mut Tx::default());
    assert_eq!(s.say(1.0, None, None), Some((String::new(), false)));
    assert_eq!(s.say(1.0, None, None), None, "replaced once");
    // Or in a later frame, a poll with nothing to say coming first.
    assert!(s.say(10.0, spoken("PAG-1214 avançou até Concluído.", false), None).is_some());
    assert_eq!(s.say(11.0, None, None), None);
    s.act(Action::SignOut, &mut Tx::default());
    assert_eq!(s.say(11.0, None, None), Some((String::new(), false)));
}

#[test]
fn a_warning_that_outlives_the_account_stays_said() {
    let mut rt = demo();
    let s = &mut rt.state;
    let kept = Some(Spoken { text: "Não deu para guardar os filtros.".into(), error: true, keep: true });
    assert!(s.say(12.0, kept, None).is_some());
    s.act(Action::SignOut, &mut Tx::default());
    assert_eq!(s.say(13.0, None, None), None, "nothing of the account in it");
}
