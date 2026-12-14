use std::collections::HashSet;

use alumnus_client_core::private_vault::{Credential, Identity, IdentityLink};
use gpui::FocusHandle;
use tokio::sync::oneshot;

use super::{private::StoredIdentity, *};
use crate::ui::search_select::{Confirm, SearchSelect};

pub(super) struct IdentityEditor {
    pub(super) id: Uuid,
    pub(super) original: Option<(PrivateLocation, alumnus_sync_protocol::Document)>,
    pub(super) location: PrivateLocation,
    allowed_personal: Option<PrivateLocation>,
    pub(super) label: Entity<InputState>,
    pub(super) username: Entity<InputState>,
    pub(super) password: Entity<InputState>,
    pub(super) key: Option<Uuid>,
    pub(super) key_picker: Entity<SearchSelect>,
    pub(super) storage_picker: StorageSelect<PrivateLocation>,
    pub(super) focus: FocusHandle,
    pub(super) links: Vec<IdentityLink>,
    saved: Option<Identity>,
    pub(super) saving: bool,
    pub(super) show_intro: bool,
    _picker_updates: [Subscription; 2],
    _input_updates: [Subscription; 3],
}

pub(super) struct IdentityOpening {
    id: Uuid,
    original: Option<(PrivateLocation, alumnus_sync_protocol::Document)>,
    location: PrivateLocation,
    allowed_personal: Option<PrivateLocation>,
    identity: Identity,
}

impl IdentityEditor {
    pub(super) fn clear_secret(&mut self, window: &mut Window, cx: &mut Context<Keychain>) {
        self.password = cx.new(|cx| InputState::new(window, cx).masked(true));
        self.saved = None;
    }
    pub(super) fn incomplete_draft(&self, cx: &App) -> Option<EntityId> {
        let label = self.label.read(cx).value();
        let username = self.username.read(cx).value();
        let has_credential = self.key.is_some() || !self.password.read(cx).value().is_empty();
        let incomplete = label.trim().is_empty() || username.trim().is_empty() || !has_credential;
        let edited = self.original.is_some()
            || !label.trim().is_empty()
            || !username.trim().is_empty()
            || has_credential;
        (incomplete && edited).then(|| self.label.entity_id())
    }

    pub(super) fn value(&self, cx: &gpui::App) -> Option<Identity> {
        let label = self.label.read(cx).value();
        let username = self.username.read(cx).value();
        let password = self.password.read(cx).value();
        let label = label.trim();
        let username = username.trim();
        if !alumnus_sync_protocol::valid_text(label, 200)
            || username.is_empty()
            || username.len() > 255
            || username.chars().any(char::is_control)
            || (password.is_empty() && self.key.is_none())
        {
            return None;
        }
        Some(Identity {
            label: label.to_owned(),
            username: username.to_owned(),
            password: (!password.is_empty()).then(|| Zeroizing::new(password.to_string())),
            key: self.key,
            links: self.links.clone(),
        })
    }

    pub(super) fn is_saved(&self, value: &Identity) -> bool {
        self.original
            .as_ref()
            .is_some_and(|(location, _)| *location == self.location)
            && self.saved.as_ref() == Some(value)
    }

    fn allows(&self, location: PrivateLocation) -> bool {
        location == PrivateLocation::Local
            || self.links.is_empty()
            || self.allowed_personal == Some(location)
    }
}

pub(crate) struct ConnectionIdentity {
    pub id: Uuid,
    pub label: String,
    pub username: String,
    pub password: bool,
    pub key: bool,
}

pub(crate) struct RelinkedIdentity {
    pub vault: alumnus_client_core::private_vault::PrivateVault,
    pub previous: alumnus_sync_protocol::Document,
    pub identity: Identity,
}

pub(crate) struct MovingIdentityLink {
    pub from: String,
    pub to: Option<String>,
    pub requires_pin: bool,
    pub label: String,
}

pub(crate) struct InheritedIdentityLink {
    pub identity: Uuid,
    pub link: IdentityLink,
}

impl Keychain {
    pub(crate) fn new_identity(
        &mut self,
        seed: Option<(Identity, Option<Uuid>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_identity_with_location(seed, None, window, cx);
    }

    pub(crate) fn new_identity_at(
        &mut self,
        location: PrivateLocation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_identity_with_location(None, Some(location), window, cx);
    }

    fn new_identity_with_location(
        &mut self,
        seed: Option<(Identity, Option<Uuid>)>,
        location: Option<PrivateLocation>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending {
            return;
        }
        let (identity, cloud) = seed.unwrap_or_else(|| {
            (
                Identity {
                    label: String::new(),
                    username: String::new(),
                    password: None,
                    key: None,
                    links: Vec::new(),
                },
                None,
            )
        });
        let allowed_personal = (!identity.links.is_empty())
            .then(|| cloud.map(PrivateLocation::Personal))
            .flatten();
        let default = location.unwrap_or_else(|| self.default_location());
        let location = if (identity.links.is_empty() || allowed_personal == Some(default))
            && identity
                .key
                .is_none_or(|key| self.identity_can_use_key(default, key))
        {
            default
        } else {
            PrivateLocation::Local
        };
        self.request_identity_editor(
            IdentityOpening {
                id: Uuid::new_v4(),
                original: None,
                location,
                allowed_personal,
                identity,
            },
            window,
            cx,
        );
    }

    pub(crate) fn edit_identity(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending
            || self
                .identity_editor
                .as_ref()
                .is_some_and(|editor| editor.id == id)
        {
            return;
        }
        let Some(record) = self
            .private
            .identities
            .iter()
            .find(|record| record.document.key().id == id)
        else {
            return;
        };
        self.request_identity_editor(
            IdentityOpening {
                id,
                original: Some((record.location, record.document.clone())),
                location: record.location,
                allowed_personal: Some(record.location),
                identity: record.identity.clone(),
            },
            window,
            cx,
        );
    }

    fn request_identity_editor(
        &mut self,
        opening: IdentityOpening,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_editor_change(AfterSave::Identity(Box::new(opening)), window, cx);
    }

    pub(super) fn open_identity(
        &mut self,
        opening: IdentityOpening,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let IdentityOpening {
            id,
            original,
            location,
            allowed_personal,
            identity,
        } = opening;
        let saved = original.as_ref().map(|_| identity.clone());
        let show_intro = original.is_none();
        self.dismiss_editor(window, cx);
        self.closing_editor = None;
        let label = cx.new(|cx| InputState::new(window, cx).default_value(identity.label));
        let username = cx.new(|cx| InputState::new(window, cx).default_value(identity.username));
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .default_value(identity.password.as_deref().map_or("", String::as_str))
        });
        let key_picker = cx.new(|cx| {
            let mut picker = SearchSelect::new(self.text(tr!("key_field")), window, cx);
            picker.set_display(self.identity_key_label(identity.key), window, cx);
            picker
        });
        let storage_picker = Self::new_location_picker(window, cx, |this, location, window, cx| {
            if let Some(editor) = &mut this.identity_editor
                && editor.allows(location)
            {
                editor.location = location;
                this.schedule_identity_save(window, cx);
            }
        });
        let input_updates = [&label, &username, &password].map(|input| {
            cx.subscribe_in(
                input,
                window,
                |this, _, event: &gpui_component::input::InputEvent, window, cx| {
                    if matches!(event, gpui_component::input::InputEvent::Change) {
                        this.schedule_identity_save(window, cx);
                    }
                },
            )
        });
        let picker_updates = [
            cx.observe(&key_picker, |_, _, cx| cx.notify()),
            cx.subscribe_in(
                &key_picker,
                window,
                |this, picker, _: &Confirm, window, cx| {
                    let Some(editor) = this
                        .identity_editor
                        .as_ref()
                        .filter(|editor| &editor.key_picker == picker)
                    else {
                        return;
                    };
                    let select = picker.read(cx);
                    let choices =
                        this.identity_key_choices(editor.location, select.query(cx).as_str());
                    let index = select.selected_index(0, choices.len());
                    if let Some(choice) = choices.get(index) {
                        this.set_identity_key(picker, Some(choice.id), window, cx);
                    }
                },
            ),
        ];
        self.identity_editor = Some(IdentityEditor {
            id,
            original,
            location,
            allowed_personal,
            label: label.clone(),
            username,
            password,
            key: identity.key,
            key_picker,
            storage_picker,
            focus: cx.focus_handle(),
            links: identity.links,
            saved,
            saving: false,
            show_intro,
            _picker_updates: picker_updates,
            _input_updates: input_updates,
        });
        self.details_motion = PanelMotion::default();
        if !self.unlock_editor_location(location, window, cx) {
            cx.focus_view(&label, window);
            self.schedule_identity_save(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn link_identity(
        &mut self,
        id: Uuid,
        link: IdentityLink,
        cloud: Option<Uuid>,
        cx: &mut Context<Self>,
    ) -> Option<oneshot::Receiver<bool>> {
        if self.pending || self.has_identity_link(&link.association) {
            return None;
        }
        let record = self
            .identities_in_scope(cloud)
            .find(|record| record.document.key().id == id)?;
        let (location, previous) = (record.location, record.document.clone());
        let mut identity = record.identity.clone();
        identity.links.push(link);
        self.write_identity(id, location, identity, Some((location, previous)), None, cx)
    }

    pub(crate) fn unlink_identity(&mut self, id: Uuid, association: &str, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        let Some((record, _)) = self
            .linked_identities(association)
            .find(|(record, _)| record.document.key().id == id)
        else {
            return;
        };
        let (location, previous) = (record.location, record.document.clone());
        let mut identity = record.identity.clone();
        identity
            .links
            .retain(|link| link.association != association);
        let _ = self.write_identity(
            previous.key().id,
            location,
            identity,
            Some((location, previous)),
            None,
            cx,
        );
    }

    pub(super) fn schedule_identity_save(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.editor_unlock_open() {
            return;
        }
        if !self.pending {
            self.error = None;
        }
        self.timer = None;
        if let Some(editor) = &self.identity_editor
            && let Some(value) = editor.value(cx)
            && !editor.is_saved(&value)
        {
            self.timer = Some(debounce_save_in(window, cx, |this, window, cx| {
                if this.pending {
                    this.schedule_identity_save(window, cx);
                } else {
                    this.save_identity(window, cx);
                }
                cx.notify();
            }));
        }
        cx.notify();
    }

    pub(super) fn save_identity(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        if self.pending || self.editor_unlock_open() {
            return false;
        }
        self.timer = None;
        let Some(editor) = &self.identity_editor else {
            return false;
        };
        let Some(mut identity) = editor.value(cx) else {
            return false;
        };
        if editor.is_saved(&identity) {
            return false;
        }
        if editor
            .key
            .is_some_and(|key| !self.identity_can_use_key(editor.location, key))
        {
            self.error = Some(self.text(tr!("identity_key_location")));
            cx.notify();
            return false;
        }
        self.conflict_free_links(&mut identity.links, editor.id);
        self.write_identity(
            editor.id,
            editor.location,
            identity,
            editor.original.clone(),
            Some(window.window_handle()),
            cx,
        )
        .is_some()
    }

    fn identity_can_use_key(&self, location: PrivateLocation, key: Uuid) -> bool {
        location == PrivateLocation::Local || self.key_location(key) == location
    }

    pub(super) fn identity_key_label(&self, key: Option<Uuid>) -> String {
        self.entries
            .iter()
            .find(|entry| Some(entry.id) == key)
            .map(|entry| entry.label.clone())
            .unwrap_or_default()
    }

    pub(super) fn identity_key_choices(
        &self,
        location: PrivateLocation,
        query: &str,
    ) -> Vec<&KeyEntry> {
        let query = query.trim().to_lowercase();
        self.entries
            .iter()
            .filter(|entry| {
                self.identity_can_use_key(location, entry.id)
                    && entry.label.to_lowercase().contains(&query)
            })
            .collect()
    }

    pub(super) fn set_identity_key(
        &mut self,
        picker: &Entity<SearchSelect>,
        key: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self
            .identity_editor
            .as_ref()
            .filter(|editor| &editor.key_picker == picker)
        else {
            return;
        };
        if self.pending || key.is_some_and(|id| !self.identity_can_use_key(editor.location, id)) {
            return;
        }
        let display = self.identity_key_label(key);
        editor.focus.focus(window, cx);
        let editor = self.identity_editor.as_mut().expect("checked above");
        editor.key = key;
        picker.update(cx, |select, cx| select.set_display(display, window, cx));
        self.schedule_identity_save(window, cx);
    }

    pub(super) fn refresh_identity_location_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = &self.identity_editor {
            let location = editor.location;
            let options = self.location_options(location, |location| editor.allows(location));
            if let Some(editor) = &mut self.identity_editor {
                editor.storage_picker.refresh(options, location, window, cx);
            }
        }
    }

    pub(super) fn key_can_move(&self, key: Uuid, destination: PrivateLocation) -> bool {
        if destination != PrivateLocation::Local
            && self
                .entries
                .iter()
                .any(|entry| entry.id == key && entry.is_windows_hello())
        {
            return false;
        }
        !self.private.identities.iter().any(|record| {
            record.identity.key == Some(key)
                && record.location != PrivateLocation::Local
                && record.location != destination
        })
    }

    pub(super) fn write_identity(
        &mut self,
        id: Uuid,
        location: PrivateLocation,
        identity: Identity,
        previous: Option<(PrivateLocation, alumnus_sync_protocol::Document)>,
        editor_window: Option<gpui::AnyWindowHandle>,
        cx: &mut Context<Self>,
    ) -> Option<oneshot::Receiver<bool>> {
        if self.pending {
            return None;
        }
        let Some(destination) = self.private.destination(location) else {
            self.error = Some(self.text(tr!("private_vault_locked")));
            cx.notify();
            return None;
        };
        let (source, previous) = match previous {
            Some((origin, document)) if origin != location => {
                let Some(source) = self.private.destination(origin) else {
                    self.error = Some(self.text(tr!("private_vault_locked")));
                    cx.notify();
                    return None;
                };
                (Some((source, document)), None)
            }
            Some((_, document)) => (None, Some(document)),
            None => (None, None),
        };
        let cloud_changed = location != PrivateLocation::Local
            || source
                .as_ref()
                .is_some_and(|(source, _)| source.authorization.is_some());
        self.pending = true;
        if editor_window.is_some()
            && let Some(editor) = &mut self.identity_editor
        {
            editor.saving = true;
        }
        self.error = None;
        let value = identity.clone();
        let work = self.runtime.spawn(async move {
            let credential = Credential::Identity(value);
            let document = if source.is_some() {
                destination
                    .vault
                    .copy_for_move(id, &credential, destination.authorization.as_deref())
                    .await?
            } else {
                destination.vault.save(id, &credential, previous).await?
            };
            if let Some((source, previous)) = source {
                source.vault.delete(previous).await?;
            }
            Ok::<_, alumnus_client_core::private_vault::Error>(document)
        });
        let (finished, completion) = oneshot::channel();
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.pending = false;
                if editor_window.is_some()
                    && let Some(editor) = &mut this.identity_editor
                {
                    editor.saving = false;
                }
                let saved = result.as_ref().is_ok_and(Result::is_ok);
                if let Ok(Ok(document)) = result {
                    if let Some(editor) = this
                        .identity_editor
                        .as_mut()
                        .filter(|editor| editor.id == id)
                    {
                        editor.original = Some((location, document.clone()));
                        if editor_window.is_some() {
                            editor.links.clone_from(&identity.links);
                            editor.saved = Some(identity.clone());
                        } else if let Some(saved) = &mut editor.saved {
                            if editor.links == saved.links {
                                editor.links.clone_from(&identity.links);
                            }
                            saved.links.clone_from(&identity.links);
                        }
                    }
                    this.private
                        .identities
                        .retain(|record| record.document.key().id != id);
                    this.private.identities.push(StoredIdentity {
                        location,
                        document,
                        identity,
                    });
                    if let Some(window) = editor_window
                        && this.after_save.is_some()
                    {
                        let keychain = cx.weak_entity();
                        cx.defer(move |cx| {
                            let _ = window.update(cx, |_, window, cx| {
                                let _ = keychain
                                    .update(cx, |this, cx| this.finish_editor_save(window, cx));
                            });
                        });
                    }
                    if cloud_changed {
                        this.sync_private(None, cx);
                    }
                } else {
                    if editor_window.is_some() {
                        this.after_save = None;
                    }
                    let error = this.text(tr!("private_vault_error"));
                    this.error = Some(error.clone());
                    this.private.status = Some(error);
                }
                cx.notify();
                let _ = finished.send(saved);
            });
        })
        .detach();
        cx.notify();
        Some(completion)
    }

    pub(super) fn conflict_free_links(&self, links: &mut Vec<IdentityLink>, identity: Uuid) {
        let used: HashSet<_> = self
            .private
            .identities
            .iter()
            .filter(|record| record.document.key().id != identity)
            .flat_map(|record| {
                record
                    .identity
                    .links
                    .iter()
                    .map(|link| link.association.as_str())
            })
            .collect();
        links.retain(|link| !used.contains(link.association.as_str()));
    }
}
