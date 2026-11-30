//! First run (or after "Sair"): three fields and a way to get a token, nothing else.

use rune::{El, KeyEvent, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Loader, TextInput};

use crate::state::{App, SignIn};
use crate::theme::Look;

const TOKEN_URL: &str = "https://id.atlassian.com/manage-profile/security/api-tokens";

pub fn view(f: &SignIn, l: &Look, reveal: bool) -> El {
    let k = &l.k;
    // Enter moves on; on the last field it signs in. Tab keeps its usual order (Shift Tab too).
    let next = |to: &'static str| move |_: &mut App, ev: &KeyEvent, tx: &mut Tx| {
        if ev.key == rune::Key::Enter {
            tx.focus(to, true);
            return true;
        }
        false
    };
    let site = TextInput::new(&f.site)
        .label("Site do Jira")
        .placeholder("empresa.atlassian.net")
        .width(None)
        .disabled(f.busy)
        .on_edit(|s: &mut App| &mut s.signin.as_mut().expect("signing in").site)
        .on_key(next("signin-email"))
        .build(k)
        .key("signin-site");
    let email = TextInput::new(&f.email)
        .label("E-mail")
        .placeholder("voce@empresa.com")
        .width(None)
        .disabled(f.busy)
        .on_edit(|s: &mut App| &mut s.signin.as_mut().expect("signing in").email)
        .on_key(next("signin-token"))
        .build(k)
        .key("signin-email");
    let token = TextInput::new(&f.token)
        .label("Token de API")
        .placeholder("Cole o token aqui")
        .secure()
        .width(None)
        .disabled(f.busy)
        .on_edit(|s: &mut App| &mut s.signin.as_mut().expect("signing in").token)
        .on_submit(|s: &mut App, _: &mut Tx| s.submit_signin())
        .build(k)
        .key("signin-token");

    let get_token = row()
        .key("get-token")
        .gap(4.0)
        .cursor(rune::Cursor::Pointer)
        .role("link")
        .label("Criar um token de API no site da Atlassian")
        .on_press_tx(|_: &mut App, tx: &mut Tx| {
            let _ = tx.open_url(TOKEN_URL);
        })
        .child(text("Criar um token").font(k.ty.small_medium).color(l.accent))
        .child(text("↗").font(k.ty.small).color(l.accent));

    let submit = Button::new(if f.busy { "Conferindo…" } else { "Entrar" })
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Large)
        .disabled(f.busy)
        .shortcut("Enter")
        .on_press(|s: &mut App| s.submit_signin());
    let show_shortcut = reveal && !f.busy;
    let submit = if show_shortcut { submit.show_shortcut() } else { submit };

    let mut title = k.ty.body_medium;
    title.size = 24.0;
    title.line_height = 30.0;
    title.tracking = -0.4;

    let form = col()
        .key("signin")
        .w_full()
        .max_w(380.0)
        .gap(14.0)
        .child(
            row()
                .gap(10.0)
                .center_y()
                .child(el().size(10.0, 10.0).radius(5.0).fill(l.accent))
                .child(text("jira, mas suportável").font(l.mono(12.0)).color(k.c.text_muted)),
        )
        .child(col().gap(6.0).pb(10.0).child(text("Entre com seu Jira").font(title).color(k.c.text_strong)).child(
            text("O app conversa direto com a API do Jira usando seu e-mail e um token pessoal. O token fica só neste computador.").font(k.ty.ui).color(k.c.text_muted).wrap(),
        ))
        .child(labeled(l, "Site", site, show_shortcut))
        .child(labeled(l, "E-mail da conta Atlassian", email, show_shortcut))
        .child(labeled(l, "Token de API", token, false))
        .child(row().w_full().center_y().child(get_token).child(el().grow(1.0)).child(if f.busy { Loader::new().build(k) } else { el() }))
        .children(f.error.as_ref().map(|e| text(e.clone()).key("signin-error").font(k.ty.small).color(k.c.danger.fg).wrap()))
        .child(el().h(4.0))
        .child(submit.build(k).key("signin-submit"));

    col().key("signin-page").w_full().h_full().fill(l.paper).padding(32.0).center().child(form)
}

fn labeled(l: &Look, label: &str, field: El, show_shortcut: bool) -> El {
    let title = row().h(18.0).gap(6.0).center_y()
        .child(text(label.to_owned()).font(l.k.ty.small_medium).color(l.k.c.text_muted).a11y_hidden())
        .children(show_shortcut.then(|| super::hint(l, &["Enter"], "Avançar")));
    col().w_full().gap(6.0).child(title).child(field)
}
