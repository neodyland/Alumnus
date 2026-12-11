use alumnus_client_core::private_vault::IdentityLink;
use gpui::{
    Div, FocusHandle, KeyDownEvent, ScrollHandle, SharedString, Stateful, Window, div, prelude::*,
    px,
};
use gpui_kit_assets::IconName;

use super::ProfileCredentials;
use crate::{
    hosts::{Document, Editor, Hosts, Library, ProfileFields, Uuid},
    tr,
    ui::{
        self, CONTROL, MUTED,
        search_select::{choice_button, choice_popup},
    },
};

pub(in crate::hosts) struct UsernamePicker {
    focus: FocusHandle,
    scroll: ScrollHandle,
    selected: usize,
    dismissed: bool,
    link: IdentityLinkState,
}

#[derive(Default, PartialEq, Eq)]
enum IdentityLinkState {
    #[default]
    Idle,
    Saving,
    ConnectAfterSave,
}

impl IdentityLinkState {
    fn defer_connect(&mut self) -> bool {
        if *self == Self::Idle {
            return false;
        }
        *self = Self::ConnectAfterSave;
        true
    }

    fn finish(&mut self, saved: bool) -> bool {
        let state = std::mem::take(self);
        saved && state == Self::ConnectAfterSave
    }
}

impl UsernamePicker {
    pub(super) fn new(cx: &mut Context<Hosts>) -> Self {
        Self {
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            selected: 0,
            dismissed: false,
            link: IdentityLinkState::Idle,
        }
    }

    pub(in crate::hosts) fn reset(&mut self) {
        self.selected = 0;
        self.dismissed = false;
        self.scroll.set_offset(gpui::Point::default());
    }

    pub(in crate::hosts) fn linking(&self) -> bool {
        self.link != IdentityLinkState::Idle
    }

    pub(in crate::hosts) fn connect_after_link(&mut self) -> bool {
        self.link.defer_connect()
    }
}

impl Hosts {
    pub(super) fn username_identity_picker(
        &self,
        editor: &Editor,
        profile: &ProfileFields,
        field: Div,
        editable: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let picker = &profile.credentials.username_picker;
        let field = field
            .id("username-identity-picker")
            .track_focus(&picker.focus);
        let keychain = self.keychain.read(cx);
        if !editable
            || picker.dismissed
            || picker.linking()
            || !picker.focus.contains_focused(window, cx)
            || profile.credentials.association.is_none()
            || keychain.busy()
        {
            return field;
        }
        let connection = editor.library.connection();
        let query = profile.username.read(cx).value().trim().to_lowercase();
        let identities: Vec<_> = keychain
            .connection_identities(connection)
            .into_iter()
            .filter(|identity| identity.matches(&query))
            .collect();
        if identities.is_empty() {
            return field;
        }

        let draft = editor.draft;
        let selected = picker.selected.min(identities.len() - 1);
        let selected_id = identities[selected].id;
        let count = identities.len();
        let rows = identities
            .into_iter()
            .enumerate()
            .map(|(index, identity)| {
                let key_label = keychain
                    .identity_in_scope(connection, identity.id)
                    .and_then(|record| record.key)
                    .and_then(|key| keychain.entries().iter().find(|entry| entry.id == key))
                    .map(|key| key.label.as_str());
                let summary = identity.summary(&self.messages, key_label);
                let id = identity.id;
                choice_button(
                    SharedString::from(format!("host-identity-choice-{id}")),
                    identity.label.clone(),
                )
                .h(px(48.))
                .tab_stop(false)
                .when(index == selected, |row| row.bg(CONTROL.rgb()))
                .child(
                    div()
                        .flex()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .child(ui::icon(IconName::Contact, 14.).text_color(MUTED.rgb()))
                        .child(ui::record_labels(identity.label, summary)),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.attach_host_identity(draft, id, window, cx);
                }))
            })
            .collect();

        field
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                let Some(profile) = this
                    .editor
                    .as_mut()
                    .filter(|editor| editor.draft == draft)
                    .and_then(|editor| editor.profile.as_mut())
                else {
                    return;
                };
                let picker = &mut profile.credentials.username_picker;
                match event.keystroke.key.as_str() {
                    "escape" => {
                        picker.dismissed = true;
                        cx.notify();
                    }
                    key @ ("up" | "down") => {
                        let step = if key == "up" { -1 } else { 1 };
                        picker.selected = selected.saturating_add_signed(step).min(count - 1);
                        picker.scroll.scroll_to_item(picker.selected);
                        cx.notify();
                    }
                    "enter" => this.attach_host_identity(draft, selected_id, window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(choice_popup(
                "host-identity-choices",
                &picker.scroll,
                rows,
                None,
            ))
    }

    fn attach_host_identity(
        &mut self,
        draft: Uuid,
        id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = &self.editor else { return };
        let Some(profile) = &editor.profile else {
            return;
        };
        let keychain = self.keychain.read(cx);
        let library = editor.library;
        let private_team_link = matches!(library, Library::Team(..));
        if editor.draft != draft
            || !self.can_edit_draft()
            || profile.credentials.username_picker.linking()
            || (!private_team_link && !self.cloud.can_write(library))
            || self.uses_shared_team_credentials(editor, cx)
            || keychain.busy()
        {
            return;
        }
        let connection = library.connection();
        let Some(identity) = keychain.identity_in_scope(connection, id) else {
            return;
        };
        let Some((original, mut target)) = self.form_association(cx) else {
            return;
        };
        let Ok(Document::Profile { name, .. }) = editor.document(cx) else {
            return;
        };
        let username = identity.username.clone();
        if !private_team_link {
            target.username.clone_from(&username);
        }
        let Some(association) = self.association(editor.library, editor.key.id, &target) else {
            return;
        };
        if keychain.has_identity_link(&association) {
            return;
        }
        let Some(store) = self.library_store.database.clone() else {
            return;
        };
        let draft_pin = self
            .draft_credentials(&association, cx)
            .map(|value| value.host_fingerprint);
        let credential_id = association.clone();
        let Some(profile) = self
            .editor
            .as_mut()
            .and_then(|editor| editor.profile.as_mut())
        else {
            return;
        };
        profile.credentials.username_picker.link = IdentityLinkState::Saving;
        self.error = None;
        let lookup = self.runtime.spawn(async move {
            let pin = match draft_pin {
                Some(pin) => pin,
                None => {
                    tokio::task::spawn_blocking(move || ProfileCredentials::load(&credential_id))
                        .await
                        .ok()?
                        .ok()?
                        .and_then(|value| value.host_fingerprint)
                }
            };
            match pin.filter(|fingerprint| !fingerprint.is_empty()) {
                Some(pin) => Some(Some(pin)),
                None => store
                    .saved_host_key(&target.host, target.port)
                    .await
                    .ok()
                    .map(|key| key.map(|key| key.fingerprint)),
            }
        });
        self.focus.focus(window, cx);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = lookup.await.ok().flatten();
            let write = this.update_in(cx, |this, window, cx| {
                let editor = this
                    .editor
                    .as_ref()
                    .filter(|editor| editor.draft == draft)?;
                if !this.show_details
                    || !this.can_edit_draft()
                    || editor.library != library
                    || (!private_team_link && !this.cloud.can_write(library))
                    || this.uses_shared_team_credentials(editor, cx)
                    || this
                        .form_association(cx)
                        .is_none_or(|(current, _)| current != original)
                {
                    return None;
                }
                let keychain = this.keychain.read(cx);
                if keychain.busy()
                    || keychain.has_identity_link(&association)
                    || keychain
                        .identity_in_scope(connection, id)
                        .is_none_or(|identity| identity.username != username)
                {
                    return None;
                }
                let Some(fingerprint) = result else {
                    this.error = Some(this.text(tr!("host_credentials_load_failed")));
                    return None;
                };
                let write = this.keychain.update(cx, |keychain, cx| {
                    keychain.link_identity(
                        id,
                        IdentityLink {
                            association: association.clone(),
                            label: name,
                            fingerprint,
                        },
                        connection,
                        cx,
                    )
                })?;
                if !private_team_link {
                    this.flush_profile_credentials(cx);
                    let profile = this
                        .editor
                        .as_mut()
                        .and_then(|editor| editor.profile.as_mut())?;
                    profile.dormant_username = None;
                    profile
                        .username
                        .update(cx, |input, cx| input.set_value(username, window, cx));
                    this.refresh_profile_credentials(window, cx);
                    this.schedule_editor_save(cx);
                }
                Some(write)
            });
            let saved = match write {
                Ok(Some(write)) => write.await.unwrap_or(false),
                _ => false,
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(profile) = this
                    .editor
                    .as_mut()
                    .filter(|editor| editor.draft == draft)
                    .and_then(|editor| editor.profile.as_mut())
                else {
                    return;
                };
                let connect = profile.credentials.username_picker.link.finish(saved);
                if !saved {
                    if this.error.is_none() {
                        this.error = Some(this.text(tr!("host_credentials_save_failed")));
                    }
                } else if connect
                    && this.show_details
                    && this.shell.active_tab.is_none()
                    && this
                        .form_association(cx)
                        .is_some_and(|(current, _)| current == association)
                {
                    this.connect_from_editor(window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::IdentityLinkState;

    #[test]
    fn connect_waits_for_the_identity_link_and_runs_once_on_success() {
        let mut link = IdentityLinkState::Saving;
        assert!(link.defer_connect());
        assert!(link.defer_connect());
        assert!(link.finish(true));
        assert!(!link.finish(true));
        assert!(!link.defer_connect());
    }

    #[test]
    fn a_failed_identity_link_cancels_the_pending_connection() {
        let mut link = IdentityLinkState::Saving;
        assert!(link.defer_connect());
        assert!(!link.finish(false));
        assert!(!link.defer_connect());
    }
}
