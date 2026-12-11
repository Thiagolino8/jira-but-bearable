//! What waits, drawn in the shape of what's coming: skeletons where nothing has arrived yet, a
//! sweep under a header while what it shows is read again, and small loaders on the parts of a
//! card still on their way to Jira.

use rune::{Anim, El, LoopSpec, Spring, col, el, row, text};
use rune_kit::Loader;

use crate::state::{CardSync, Sync};
use crate::theme::Look;

/// The opacity of what's shown while it's read again (or another query's, till this one's
/// comes): still there to read and use, plainly not the last word.
pub const STALE: f32 = 0.55;

/// How what one list shows comes in: the usual fade (`SETTLE`'s 0.3 s).
const LIST_ENTER: Spring = Spring::new(0.3, 0.0);

/// What list `list` shows in `pane` (its rows or board, their skeleton, its empty state), as one
/// piece of its own: another list opened takes it away at once, never left fading out under the
/// new list's title as if it were that list's cards read again. It comes in at once too, whole,
/// in the commit that opens it (`opening`): cards kept from the cache already in the tone of
/// being read again, never at full tone nor fading in from nothing first.
pub fn of_list(pane: &str, list: &str, opening: bool, body: El) -> El {
    let e = col().key(format!("{pane}-of-{list}")).w_full().grow(1.0).min_h(0.0).min_w(0.0).transition_motion(Anim::INSTANT, Anim::INSTANT);
    if opening { e.instant_changes() } else { e }.child(body)
}

/// What card `key` shows in the detail pane, as one piece of its own, like [`of_list`]: another
/// card selected takes it away at once, and it comes in whole in the commit that selects it
/// (`opening`): its kept reading already faded and the note by its key saying it's read again,
/// or the shape of what's coming, never fading in from nothing first.
pub fn of_card(key: &str, opening: bool, body: El) -> El {
    let e = col().key(format!("detail-of-{key}")).w_full().transition_motion(Anim::INSTANT, Anim::INSTANT);
    if opening { e.instant_changes() } else { e }.child(body)
}

/// `e` comes in with the usual fade and goes at once: a pane of cards (the list's, the board's)
/// swapped for another never lingers, faded, beside or under what took its place.
pub fn leaves_at_once(e: El) -> El {
    e.transition_motion(LIST_ENTER, Anim::INSTANT)
}

/// How a sign of waiting goes once the reading is over: the usual fade out (`SETTLE`'s 0.24 s).
const SIGN_EXIT: Spring = Spring::new(0.24, 0.0);

/// `e`, a sign that what's shown is read again (the note, a loader): whole, with all it holds,
/// the frame the reading starts, as the cards fade; it fades out once over.
pub fn sign_at_once(e: El) -> El {
    e.instant_changes().transition_motion(Anim::INSTANT, SIGN_EXIT)
}

/// One breath of a skeleton, in seconds.
const BREATH: f64 = 1.6;
/// How far behind the one before each bone breathes: a stack of them ripples down.
const RIPPLE: f64 = 0.07;

/// A stand-in for text or a mark not here yet, `h` tall; the caller sets its width. `i` places
/// it in the ripple. Under Reduce Motion it holds still, at full tone.
pub fn bone(l: &Look, h: f32, i: usize) -> El {
    el().h(h)
        .radius((h / 2.0).min(4.0))
        .fill(l.k.c.text_base.alpha(if l.dark { 0.09 } else { 0.065 }))
        .looping(LoopSpec { delay: i as f64 * RIPPLE, ..LoopSpec::opacity(BREATH, 0.0, 1.0, 0.4) })
        .a11y_hidden()
}

/// A round [`bone`]: an avatar, a status ring.
pub fn dot(l: &Look, size: f32, i: usize) -> El {
    bone(l, size, i).w(size).radius(size / 2.0)
}

/// A line of text not here yet, `frac` of the room wide.
fn line(l: &Look, h: f32, frac: f32, i: usize) -> El {
    bone(l, h, i).w_frac(frac)
}

/// A group of skeletons, read as one indeterminate progress indicator.
fn region(key: &str, label: &str) -> El {
    col().key(key.to_owned()).w_full().role("progressbar").label(label.to_owned()).busy(true)
}

/// A thin bar under a header, an accent run sweeping across it while `on`: what's shown is
/// being read again. Takes its height either way, so nothing below moves when it comes or goes.
/// The run comes and goes at once, with the reading: fading out, it would keep sweeping, faint,
/// over cards already back to full tone.
pub fn sweep(l: &Look, key: &str, on: bool, label: &str) -> El {
    let track = row().key(key.to_owned()).w_full().h(2.0).clip_soft(0.0);
    if !on {
        return track;
    }
    let run = el()
        .key(format!("{key}-run"))
        .w_frac(0.3)
        .h_full()
        .radius(1.0)
        .fill(l.accent.alpha(0.75))
        .looping(LoopSpec::slide(1.3, [-1.0, 0.0], [3.4, 0.0]))
        .instant_changes()
        .transition_motion(Anim::INSTANT, Anim::INSTANT);
    track.role("progressbar").label(label.to_owned()).child(run)
}

/// A loader `size` points wide in the ink a change's stage reads in: the accent while on its
/// way, faint once Jira took it.
pub fn syncing(l: &Look, sync: Sync, size: f32) -> El {
    let ink = match sync {
        Sync::Saving => l.accent,
        Sync::Confirming => l.k.c.icon_faint,
    };
    Loader::new().size(size).color(ink).build(&l.k).a11y_hidden()
}

/// `e` breathing while a change to what it shows settles: deeper while on its way.
pub fn pulsing(e: El, sync: Sync) -> El {
    let low = match sync {
        Sync::Saving => 0.35,
        Sync::Confirming => 0.7,
    };
    e.looping(LoopSpec::opacity(1.1, 0.0, 1.0, low))
}

/// What a change's stage says, after a field's name: "salvando", "confirmando".
pub fn sync_word(sync: Sync) -> &'static str {
    match sync {
        Sync::Saving => "salvando no Jira",
        Sync::Confirming => "confirmando com o Jira",
    }
}

/// What a card's changes still settling say, field by field: "status salvando no Jira,
/// responsável confirmando com o Jira". `None` with nothing settling.
pub fn sync_said(sync: CardSync) -> Option<String> {
    let said: Vec<String> = [("status", sync.status), ("responsável", sync.assignee)].into_iter().filter_map(|(field, st)| st.map(|st| format!("{field} {}", sync_word(st)))).collect();
    (!said.is_empty()).then(|| said.join(", "))
}

/// A faint loader and a word beside it: "atualizando", "procurando".
pub fn note(l: &Look, key: &str, words: &str) -> El {
    let k = &l.k;
    let note = row()
        .key(key.to_owned())
        .gap(6.0)
        .center_y()
        .role("progressbar")
        .label(words.to_owned())
        .child(Loader::new().size(12.0).build(k).a11y_hidden())
        .child(text(words.to_owned()).font(k.ty.small).color(k.c.text_faint).a11y_hidden());
    sign_at_once(note)
}

// ---------------------------------------------------------------------------------------------
// The list

/// Widths of the skeleton rows' titles: uneven, as real ones are.
const TITLES: [f32; 8] = [0.82, 0.64, 0.74, 0.52, 0.7, 0.58, 0.78, 0.46];

/// The list before its first cards: rows the shape of a card's (status ring, title, key and
/// status, when and who), fading out down the pane. `grouped`: under a status heading.
pub fn list(l: &Look, grouped: bool, card_h: f32, group_h: f32) -> El {
    let mut body = region("list-skeleton", "Carregando cards");
    if grouped {
        body = body.child(row().key("sk-group").w_full().h(group_h).px(16.0).pt(8.0).gap(7.0).center_y().child(dot(l, 12.0, 0)).child(bone(l, 9.0, 0).w(84.0)));
    }
    for (i, title) in TITLES.into_iter().enumerate() {
        let meta = row().w_full().gap(6.0).center_y().child(bone(l, 12.0, i).w(12.0)).child(bone(l, 9.0, i).w(54.0)).child(bone(l, 9.0, i).w(72.0));
        let trailing = col().gap(7.0).items_end().child(bone(l, 8.0, i).w(34.0)).child(dot(l, 20.0, i));
        body = body.child(
            row()
                .key(format!("sk-row-{i}"))
                .w_full()
                .h(card_h)
                .pl(14.0)
                .pr(14.0)
                .gap(10.0)
                .center_y()
                .opacity(1.0 - i as f32 * 0.1)
                .child(el().w(2.5)) // the selection bar's place
                .child(el().pt(13.0).self_start().child(dot(l, 15.0, i)))
                .child(col().grow(1.0).shrink().min_w(0.0).gap(9.0).child(line(l, 11.0, title, i)).child(meta))
                .child(trailing),
        );
    }
    body
}

// ---------------------------------------------------------------------------------------------
// The board

/// How many cards each skeleton column holds, and how many lines each card's title takes.
const COLUMNS: [&[usize]; 4] = [&[2, 1, 2], &[1, 2], &[2, 2, 1, 1], &[1]];

/// How faint the `c`th column of a board's skeleton is: the further right, the fainter.
fn fade(c: usize) -> f32 {
    (1.0 - c as f32 * 0.14).max(0.3)
}

/// The cards of the `c`th column of a board before its first cards, the shape of the board's;
/// `fading`: fainter the further right (else the column they're in fades).
pub fn board_cards(l: &Look, c: usize, fading: bool) -> El {
    let k = &l.k;
    let faces = COLUMNS[c % COLUMNS.len()].iter().enumerate().map(|(j, &lines)| {
        let i = c + j;
        let mut title = col().w_full().gap(7.0).child(line(l, 10.0, 0.92, i));
        if lines > 1 {
            title = title.child(line(l, 10.0, 0.58, i));
        }
        col()
            .key(format!("sk-card-{c}-{j}"))
            .w_full()
            .padding(12.0)
            .gap(12.0)
            .radius(k.radius.md)
            .fill(l.paper)
            .border(1.0, k.c.border_weak)
            .child(title)
            .child(row().w_full().gap(6.0).center_y().child(bone(l, 12.0, i).w(12.0)).child(bone(l, 9.0, i).w(52.0)).child(el().grow(1.0)).child(dot(l, 20.0, i)))
    });
    col().w_full().px(8.0).pb(8.0).pt(2.0).gap(8.0).opacity(if fading { fade(c) } else { 1.0 }).children(faces)
}

/// A column head not here yet: its status mark, title and count.
fn board_head(l: &Look, c: usize) -> El {
    row().w_full().h(40.0).pl(12.0).pr(12.0).gap(8.0).center_y().child(dot(l, 13.0, c)).child(bone(l, 9.0, c).w(70.0 + 18.0 * (c % 2) as f32)).child(bone(l, 9.0, c).w(12.0))
}

/// The board before its first cards, its columns not known yet either: columns of cards the
/// shape of a board's.
pub fn board(l: &Look, col_w: f32, gap: f32, pad: f32) -> El {
    let k = &l.k;
    let cols = (0..COLUMNS.len()).map(|c| col().key(format!("sk-col-{c}")).w(col_w).radius(k.radius.lg).fill(k.c.layer_01).opacity(fade(c)).child(board_head(l, c)).child(board_cards(l, c, false)));
    board_region().child(row().px(pad).pb(16.0).gap(gap).items_start().children(cols))
}

/// What holds a board's skeleton: one indeterminate progress indicator, the room under the
/// header.
pub fn board_region() -> El {
    region("board-skeleton", "Carregando o quadro").grow(1.0).min_h(0.0)
}

// ---------------------------------------------------------------------------------------------
// The open card

/// The head of a card not here at all yet, under its key: the breadcrumb, the title, the
/// properties and the stamp, where they'll be.
pub fn head(l: &Look, key: &str) -> El {
    let k = &l.k;
    let crumbs = row().w_full().gap(6.0).center_y().child(bone(l, 9.0, 0).w(96.0)).child(text("/").font(k.ty.small).color(k.c.text_faint)).child(text(key.to_owned()).font(l.mono(11.0)).color(k.c.text_muted));
    let title = col().w_full().gap(10.0).pt(2.0).child(line(l, 18.0, 0.86, 1)).child(line(l, 18.0, 0.5, 2));
    let chips = row().w_full().gap(6.0).children([104.0, 132.0, 78.0, 88.0].into_iter().enumerate().map(|(i, w)| bone(l, 26.0, 3 + i).w(w).radius(k.radius.md)));
    col().key("head-skeleton").w_full().gap(14.0).child(crumbs).child(title).child(chips).child(bone(l, 9.0, 7).w(220.0))
}

/// The body of a card whose detail is on its way: a few paragraphs of description, then a
/// couple of comments.
pub fn reading(l: &Look) -> El {
    let k = &l.k;
    let description = col().key("sk-description").w_full().pt(26.0).gap(10.0).children([1.0, 0.96, 0.98, 0.9, 0.42].into_iter().enumerate().map(|(i, w)| line(l, 10.0, w, i)));
    let heading = row().key("sk-comments").w_full().pt(30.0).pb(10.0).gap(8.0).center_y().child(bone(l, 9.0, 5).w(86.0)).child(el().grow(1.0).h(1.0).fill(k.c.border_weak));
    let comments = (0..2).map(|c| {
        let i = 6 + c * 2;
        row()
            .key(format!("sk-comment-{c}"))
            .w_full()
            .pt(14.0)
            .gap(12.0)
            .child(el().self_start().child(dot(l, 26.0, i)))
            .child(col().grow(1.0).shrink().min_w(0.0).gap(9.0).pt(2.0).child(bone(l, 9.0, i).w(120.0)).child(line(l, 10.0, 0.94, i + 1)).child(line(l, 10.0, if c == 0 { 0.66 } else { 0.38 }, i + 1)))
    });
    region("reading-skeleton", "Lendo o card…").child(description).child(heading).children(comments)
}

pub fn development(l: &Look) -> El {
    region("development-skeleton", "Lendo o resumo de desenvolvimento…")
        .gap(8.0)
        .children([100.0, 140.0].into_iter().enumerate().map(|(i, w)| bone(l, 10.0, i).w(w)))
}

/// First search results on their way to the palette.
pub fn palette_rows(l: &Look, item_h: f32) -> El {
    let rows = [0.58, 0.42].into_iter().enumerate().map(|(i, w)| {
        row().key(format!("sk-pal-{i}")).w_full().h(item_h).px(16.0).gap(10.0).center_y().child(dot(l, 14.0, i)).child(bone(l, 9.0, i).w(52.0)).child(line(l, 10.0, w, i))
    });
    region("pal-skeleton", "Buscando cards…").children(rows)
}
