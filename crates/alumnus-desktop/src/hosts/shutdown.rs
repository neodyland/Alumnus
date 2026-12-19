use super::{Hosts, Library, Uuid};
use crate::{
    device_data::{DataReset, ResetOnExit},
    tr,
};
use gpui::{Context, Window};
impl Hosts {
    pub(super) fn cancel_deferred_close(&mut self) {
        self.autosave.close_after = None;
        self.autosave.reset = None;
    }

    pub(crate) fn cache_reset_targets(&self) -> Vec<(Uuid, String)> {
        self.cloud
            .libraries()
            .filter_map(|library| match library {
                Library::Cloud(id) => Some((id, library.label(self))),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn confirm_data_reset(
        &self,
        action: DataReset,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (title, description) = match action {
            DataReset::SyncCache(id) => {
                if !self
                    .cloud
                    .libraries()
                    .any(|library| library == Library::Cloud(id))
                {
                    return;
                }
                let name = Library::Cloud(id).label(self);
                (
                    self.text(tr!("reset_sync_cache")),
                    self.text(tr!("confirm_reset_sync_cache", account = name.as_str())),
                )
            }
            DataReset::Device => (
                self.text(tr!("reset_device_data")),
                self.text(tr!("confirm_reset_device_data")),
            ),
        };
        use crate::ui::confirmation_dialog::{Confirmation, confirm_action};
        confirm_action(
            window,
            cx,
            self.messages.clone(),
            Confirmation {
                action_label: title.clone(),
                title,
                description,
                action_id: "confirm-data-reset",
                destructive: true,
                enabled: true,
            },
            move |hosts, window, cx| {
                hosts.autosave.reset = Some(action);
                hosts.resume_close(window, cx);
            },
        );
    }

    fn data_reset_blocked(&self, cx: &Context<Self>) -> bool {
        self.cloud.signing_in()
            || self.incomplete_inspector(cx).is_some()
            || self.keychain.read(cx).incomplete_draft(cx).is_some()
            || self.appearance.read(cx).invalid_terminal_numbers(cx)
            || self.sftp_reset_blocked(cx)
            || matches!(self.autosave.reset, Some(DataReset::SyncCache(id)) if self.library_store.database.is_none() || !self.cloud.libraries().any(|library| library == Library::Cloud(id)))
    }

    fn writes_pending(&self, cx: &Context<Self>) -> bool {
        self.moving_storage
            || self.agents.saving_history()
            || self.library_store.saving_stars
            || self.proxy_saving()
            || self.removing_records
            || self.known_hosts.read(cx).writing()
            || self.cloud.saving_default_storage
            || self.cloud.saving_vault_archive()
            || self.autosave.busy()
            || self.credential_writes.busy()
            || self.keychain.read(cx).writes_pending()
            || self.appearance.read(cx).saving()
    }

    pub(super) fn finish_deferred_close(&mut self, cx: &mut Context<Self>) {
        if !self.writes_pending(cx)
            && let Some(window) = self.autosave.close_after.take()
        {
            let hosts = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, cx| {
                    let _ = hosts.update(cx, |hosts, cx| hosts.resume_close(window, cx));
                });
            });
        }
    }

    fn resume_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finish_before_close(window, cx) {
            window.remove_window();
        }
    }

    pub(super) fn finish_before_close(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.autosave.reset.is_some() && self.data_reset_blocked(cx) {
            self.cancel_deferred_close();
            self.appearance.update(cx, |appearance, cx| {
                appearance.report_data_reset_blocked(cx)
            });
            return false;
        }
        if self.sftp.transfer_active(cx) {
            self.open_sftp(window, cx);
            return false;
        }
        if self.incomplete_inspector(cx).is_some() {
            self.open_new_inspector(window, cx, Self::resume_close);
            return false;
        }
        let incomplete_keychain = self.keychain.read(cx).incomplete_draft(cx);
        if let Some(draft) = incomplete_keychain {
            crate::ui::confirmation_dialog::confirm_discard(
                window,
                cx,
                self.messages.clone(),
                move |hosts, window, cx| {
                    hosts.keychain.update(cx, |keychain, cx| {
                        if keychain.incomplete_draft(cx) == Some(draft) && !keychain.busy() {
                            keychain.dismiss_editor(window, cx);
                        }
                    });
                    hosts.resume_close(window, cx);
                },
            );
            return false;
        }
        if self.appearance.read(cx).invalid_terminal_numbers(cx) {
            crate::ui::confirmation_dialog::confirm_discard(
                window,
                cx,
                self.messages.clone(),
                |hosts, window, cx| {
                    hosts.appearance.update(cx, |appearance, cx| {
                        appearance.discard_invalid_terminal_numbers(window, cx)
                    });
                    hosts.resume_close(window, cx);
                },
            );
            return false;
        }
        if self
            .editor
            .as_ref()
            .is_none_or(|editor| editor.save_error.is_none())
        {
            self.flush_editor(cx);
        }
        self.flush_snippet(cx);
        self.flush_forwarding(cx);
        self.keychain
            .update(cx, |keychain, cx| keychain.flush(window, cx));
        if self.writes_pending(cx) {
            self.autosave.close_after = Some(window.window_handle());
            false
        } else {
            let ready = self.sftp_ready_to_exit(window, cx);
            if ready && let Some(reset) = self.autosave.reset.take() {
                cx.global::<ResetOnExit>().0.set(Some(reset));
            }
            ready
        }
    }
}
