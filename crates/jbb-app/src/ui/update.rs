//! Available before sign-in as well as in the main window.
use crate::{state::App, theme::Look, updater::Status};
use rune::El;
use rune_kit::{Button, ControlSize};

pub(super) fn button(s: &App, l: &Look) -> Option<El> {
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
    Some(
        Button::new(label)
            .control_size(ControlSize::Small)
            .help(help)
            .disabled(disabled)
            .on_press_tx(|s: &mut App, tx| {
                if matches!(s.updater.status, Status::Ready(_) | Status::InstallFailed(_) | Status::Installed) {
                    s.restart_for_update(tx);
                } else {
                    s.updater.check();
                }
            })
            .build(&l.k)
            .key("app-update"),
    )
}
