//! What the crate's tests share: a card and a detail to shape, and a fixed wall clock.

use std::cell::Cell;

use jbb_core::model::{Card, Category, Status};
use jbb_core::test_support;

/// The tests' "now" (Unix ms): Friday 2027-01-15, 08:00 UTC.
pub const NOW: i64 = 1_800_000_000_000;

thread_local! {
    static CLOCK: Cell<i64> = const { Cell::new(NOW) };
}

/// The wall clock of the test running on this thread (see `App::clock`): [`NOW`] until
/// [`set_clock`] moves it.
pub fn clock() -> i64 {
    CLOCK.with(Cell::get)
}

/// Sets this thread's [`clock`] to `ms`.
pub fn set_clock(ms: i64) {
    CLOCK.with(|c| c.set(ms));
}

/// A card of project PAG under `key`, with no id, assignee or priority, in progress, a task.
/// Shape the rest with `Card { .., ..card(key) }`.
pub fn card(key: &str) -> Card {
    Card {
        summary: key.into(),
        status: Status { id: "1".into(), name: "Em andamento".into(), category: Category::InProgress },
        kind: test_support::issue_type("10002", "Tarefa"),
        project_key: "PAG".into(),
        project_id: "10010".into(),
        project_name: "Pagamentos".into(),
        ..test_support::card(key)
    }
}

/// The detail of `card` alone: no description, comments, children or links, all read.
pub use test_support::detail as detail_of;
