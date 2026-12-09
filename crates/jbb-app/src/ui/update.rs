//! Available before sign-in as well as in the main window.
use crate::{state::App, theme::Look, updater::Status};
use rune::{El, text};

pub(super) fn button(s: &App, l: &Look) -> Option<El> {
    let busy = matches!(s.updater.status, Status::Checking | Status::Downloading | Status::Pending(_) | Status::Installing);
    let (label, help, disabled) = match &s.updater.status {
        Status::Disabled => return None,
        Status::Idle => (format!("v{}", env!("CARGO_PKG_VERSION")), "Verificar atualizações".into(), false),
        Status::Checking => ("Verificando…".into(), "Verificando atualizações".into(), true),
        Status::Downloading => ("Baixando atualização…".into(), "Você pode continuar trabalhando durante o download".into(), true),
        Status::Ready(version) => {
            ("Atualizar e reiniciar".into(), format!("Versão {version} pronta. Também será instalada na próxima abertura do app."), s.closing)
        }
        Status::Pending(_) | Status::Installing => ("Instalando…".into(), "Aguarde a instalação e confirme a autorização do sistema se solicitada.".into(), true),
        Status::InstallFailed(error) => ("Tentar instalar".into(), error.clone(), false),
        Status::Installed => ("Reiniciar agora".into(), "Abrir a versão instalada".into(), s.closing),
        Status::Failed(error) => ("Tentar atualização".into(), format!("Não foi possível verificar ou baixar a atualização: {error}"), false),
    };
    // A chip like the card's, at the search's height beside it in the toolbar.
    let k = &l.k;
    let chip = super::detail::chip_action(l, "app-update", !disabled).h(28.0).help(help);
    let chip = if disabled {
        chip.busy(busy)
    } else {
        chip.on_press_tx(|s: &mut App, tx| {
            if matches!(s.updater.status, Status::Ready(_) | Status::InstallFailed(_) | Status::Installed) {
                s.restart_for_update(tx);
            } else {
                s.updater.check();
            }
        })
    };
    Some(chip.child(text(label).font(k.ty.small_medium).color(if disabled { k.c.text_muted } else { k.c.text_base })))
}
