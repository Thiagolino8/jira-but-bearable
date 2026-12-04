//! Restart without discarding drafts or interrupting writes.
use crate::updater::Status;

impl super::App {
    pub fn restart_for_update(&mut self, tx: &mut rune::Tx) {
        // Drafts live in memory. Never make an update button silently discard them or
        // interrupt a request to Jira; the user can finish it and click again.
        if self.update_has_work() {
            self.toast("Conclua ou descarte as edições e aguarde os envios ao Jira antes de reiniciar para atualizar.".into(), true);
            return;
        }
        match &self.updater.status {
            Status::Ready(_) if crate::updater::system_installation() => {
                self.updater.install();
                return;
            }
            Status::InstallFailed(_) | Status::Pending(_) => {
                self.updater.install();
                return;
            }
            Status::Ready(_) | Status::Installed => {}
            _ => return,
        }
        self.restarting = true;
        self.closing = true;
        tx.request_poll();
    }

    pub(crate) fn update_has_work(&self) -> bool {
        !self.composer.text.trim().is_empty()
            || self.drafts.values().any(|s| !s.trim().is_empty())
            || !self.sending.is_empty()
            || !self.moving.is_empty()
            || !self.advancing.is_empty()
            || self.pending.values().any(|p| !p.confirmed)
            || !self.taking.is_empty()
            || self.held_capture.is_some()
            || self.signin.as_ref().is_some_and(|s| s.busy)
            || self.editing.is_some()
            || self.capture.is_some()
            || self.deleting.is_some()
            || self.fields_form.is_some()
            || !self.fields_waiting.is_empty()
            || self.themes_screen.as_ref().is_some_and(|t| t.draft.is_some())
    }
}
