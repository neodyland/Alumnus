use gpui_kit_assets::IconName;

use super::{Editor, Hosts, Library, Uuid, Workspace};
use crate::{
    tr,
    ui::storage_select::{StorageChoice, StorageOptions, StorageSelect},
};
use gpui::{Window, prelude::*};
#[derive(Clone, Copy, Eq, PartialEq)]
enum StorageTarget {
    Library(Library),
    Setup,
}

pub(super) struct StoragePicker(StorageSelect<StorageTarget>);

impl StoragePicker {
    pub(super) fn new(draft: Uuid, window: &mut Window, cx: &mut Context<Hosts>) -> Self {
        Self::with_handler(
            window,
            cx,
            move |hosts| {
                !hosts.storage_busy()
                    && hosts.show_details
                    && hosts.editor.as_ref().is_some_and(|editor| {
                        editor.draft == draft && hosts.cloud.can_write(editor.library)
                    })
            },
            move |hosts, library, window, cx| hosts.change_storage(draft, library, window, cx),
        )
    }

    pub(super) fn for_snippet(draft: Uuid, window: &mut Window, cx: &mut Context<Hosts>) -> Self {
        Self::with_handler(
            window,
            cx,
            move |hosts| hosts.can_change_snippet_storage(draft),
            move |hosts, library, window, cx| {
                hosts.change_snippet_storage(draft, library, window, cx);
            },
        )
    }

    fn with_handler(
        window: &mut Window,
        cx: &mut Context<Hosts>,
        enabled: impl Fn(&Hosts) -> bool + 'static,
        choose: impl Fn(&mut Hosts, Library, &mut Window, &mut Context<Hosts>) + 'static,
    ) -> Self {
        Self(StorageSelect::new(
            window,
            cx,
            move |hosts, target, window, cx| {
                if !enabled(hosts) {
                    return;
                }
                match target {
                    StorageTarget::Library(library) => choose(hosts, library, window, cx),
                    StorageTarget::Setup => {
                        hosts.switch_workspace(Workspace::CloudSync, window, cx)
                    }
                }
            },
        ))
    }

    pub(super) fn render(
        &self,
        id: &'static str,
        label: String,
        disabled: bool,
    ) -> impl IntoElement {
        self.0.render(id, label, disabled)
    }
}

impl Library {
    pub(super) fn icon(self) -> IconName {
        match self {
            Self::Local => IconName::HardDrive,
            Self::Cloud(_) | Self::Team(_, _) => IconName::Cloud,
        }
    }

    pub(super) fn label(self, hosts: &Hosts) -> String {
        let label = match self {
            Self::Local => hosts.text(tr!("on_this_device")),
            Self::Cloud(_) => hosts.text(tr!("storage_cloud")),
            Self::Team(connection, id) => hosts
                .cloud
                .team_label(connection, id)
                .unwrap_or_default()
                .to_owned(),
        };
        crate::ui::visible_text(&self.with_account_label(hosts, label), false)
    }

    pub(super) fn with_account_label(self, hosts: &Hosts, label: String) -> String {
        if let Some(account) = hosts.cloud.library_account_label(self) {
            hosts.text(tr!(
                "cloud_vault_label",
                vault = label.as_str(),
                account = account.as_str()
            ))
        } else {
            label
        }
    }
}

impl Hosts {
    pub(super) fn refresh_storage_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else {
            return;
        };
        let selected = editor.library;
        let options = self.storage_options(selected, false);
        if let Some(editor) = &mut self.editor {
            editor
                .storage_picker
                .0
                .refresh(options, StorageTarget::Library(selected), window, cx);
        }
    }

    pub(super) fn refresh_snippet_storage_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(selected) = self.snippet_storage_library() else {
            return;
        };
        let options = self.storage_options(selected, true);
        if let Some(picker) = self.snippet_storage_picker_mut() {
            picker
                .0
                .refresh(options, StorageTarget::Library(selected), window, cx);
        }
    }

    fn storage_options(
        &self,
        selected: Library,
        local_short: bool,
    ) -> StorageOptions<StorageTarget> {
        let mut options = StorageOptions::for_vaults(&self.messages);
        for library in self.cloud.libraries() {
            if library != selected && self.cloud.same_vault(selected, library) {
                continue;
            }
            let writable = self.cloud.can_write(library);
            let mut label = if local_short && library == Library::Local {
                self.text(tr!("host_card_local"))
            } else {
                library.label(self)
            };
            if library == selected && self.moving_storage {
                label = self.text(tr!("storage_moving"));
            } else if matches!(library, Library::Team(_, _)) && !writable {
                label = self.text(tr!("vault_read_only_option", vault = label.as_str()));
            }
            options.sections[usize::from(library != Library::Local)].push(StorageChoice {
                id: format!("storage-choice-{library:?}").into(),
                target: StorageTarget::Library(library),
                icon: library.icon(),
                label: label.into(),
                disabled: !writable,
            });
        }
        if !self.cloud.connected() {
            options.sections[1].push(StorageChoice {
                id: "storage-choice-setup".into(),
                target: StorageTarget::Setup,
                icon: IconName::Settings,
                label: self.text(tr!("storage_setup_cloud")).into(),
                disabled: false,
            });
        }
        options
    }

    pub(super) fn writable_storage_options(&self, selected: Library) -> StorageOptions<Library> {
        let options = self.storage_options(selected, true);
        StorageOptions {
            labels: options.labels,
            sections: options.sections.map(|choices| {
                choices
                    .into_iter()
                    .filter_map(|choice| match choice.target {
                        StorageTarget::Library(target) if !choice.disabled => Some(StorageChoice {
                            id: choice.id,
                            target,
                            label: choice.label,
                            icon: choice.icon,
                            disabled: false,
                        }),
                        _ => None,
                    })
                    .collect()
            }),
        }
    }

    pub(super) fn storage_control(&self, editor: &Editor) -> impl IntoElement {
        editor.storage_picker.render(
            "host-storage",
            self.text(tr!("host_storage")),
            self.storage_busy() || !self.cloud.can_write(editor.library),
        )
    }
}
