use alumnus_client_core::{
    host_import::{self, Format, Mode, Plan, Preview},
    termius::{self, LocalKey, Skipped},
};
use gpui::{Entity, PathPromptOptions, ScrollHandle, WeakEntity, Window, prelude::*, px};
use gpui_component::{Disableable as _, input::InputState};
use gpui_kit_assets::IconName;
use mf2::{Message, native::NativeI18n};
use std::rc::Rc;
use tokio::runtime::Handle;

use super::{backup_source, matching::ImportLogins};
use crate::{
    hosts::{Hosts, Library, Scope, Workspace, host_export::ExportPanel},
    tr,
    ui::{self, storage_select::StorageSelect},
};

pub(super) enum Origin {
    File(String),
    Termius(Skipped),
    Backup(String),
}

pub(super) struct Source {
    pub(super) origin: Origin,
    pub(super) plan: Plan,
}

impl Source {
    pub(super) fn preview(&self) -> &Preview {
        &self.plan.preview
    }
}

pub(super) enum Stage {
    Choose,
    Review(Source),
    Done {
        summary: String,
        counts: String,
        failures: Vec<String>,
        destination: String,
    },
}

fn import_destination(
    suggested: Library,
    reviewing: Option<Library>,
    writable: impl Fn(Library) -> bool,
) -> (Library, bool) {
    match reviewing {
        Some(selected) => (selected, !writable(selected)),
        None if writable(suggested) => (suggested, false),
        None => (Library::Local, false),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Reading {
    File,
    Termius,
    Backup,
}

enum TermiusFailure {
    NotFound,
    NeedKey,
    WrongKey,
    TooMany,
    Read,
}

pub(in crate::hosts) struct ImportPage {
    pub(super) hosts: WeakEntity<Hosts>,
    messages: Rc<NativeI18n>,
    pub(super) runtime: Handle,
    pub(super) scroll: ScrollHandle,
    pub(super) storage: StorageSelect<Library>,
    pub(super) destination: Library,
    pub(super) destination_required: bool,
    pub(super) logins: ImportLogins,
    pub(super) review_index: super::matching::ReviewIndex,
    pub(super) stage: Stage,
    pub(super) reading: Option<Reading>,
    pub(super) key_needed: bool,
    pub(super) termius_open: bool,
    pub(super) key_input: Entity<InputState>,
    pub(super) backup: Option<backup_source::Locked>,
    pub(super) backup_input: Entity<InputState>,
    pub(super) key_cursor: usize,
    pub(super) saving: bool,
    pub(super) mode: Mode,
    pub(super) error: Option<String>,
    pub(in crate::hosts) export: Entity<ExportPanel>,
}

impl Hosts {
    pub(in crate::hosts) fn new_host_actions(
        &self,
        can_create: bool,
        ready: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let owner = cx.weak_entity();
        let group = self.text(tr!("new_group"));
        let import = self.text(tr!("import_hosts_action"));
        ui::library_toolbar_split(
            ui::library_toolbar_action(
                "new-profile",
                IconName::Plus,
                self.text(tr!("new_connection")),
            )
            .disabled(!can_create)
            .on_click(
                cx.listener(|hosts, _, window, cx| hosts.new_profile(String::new(), window, cx)),
            ),
            "new-host-options",
            self.text(tr!("new_host_options")),
            !ready,
            move |menu, _, _| {
                let group_owner = owner.clone();
                let import_owner = owner.clone();
                menu.min_w(px(220.))
                    .item(
                        ui::popup_menu_item(group.clone(), IconName::LayoutGrid)
                            .disabled(!can_create)
                            .on_click(move |_, window, cx| {
                                let owner = group_owner.clone();
                                window.defer(cx, move |window, cx| {
                                    let _ =
                                        owner.update(cx, |hosts, cx| hosts.new_group(window, cx));
                                });
                            }),
                    )
                    .item(
                        ui::popup_menu_item(import.clone(), IconName::Download).on_click(
                            move |_, window, cx| {
                                let owner = import_owner.clone();
                                window.defer(cx, move |window, cx| {
                                    let _ = owner.update(cx, |hosts, cx| {
                                        hosts.switch_workspace(Workspace::ImportExport, window, cx)
                                    });
                                });
                            },
                        ),
                    )
            },
        )
    }

    pub(in crate::hosts) fn prepare_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let destination = match self.scope {
            Scope::Group(library, _) => library,
            Scope::All => self
                .vault_filter
                .unwrap_or_else(|| self.cloud.default_library()),
        };
        let page = self.import.read(cx);
        let reviewing = matches!(&page.stage, Stage::Review(source) if !source.preview().documents().is_empty())
            .then_some(page.destination);
        let (destination, unavailable) = import_destination(destination, reviewing, |library| {
            self.cloud.can_write(library)
        });
        let options = self.writable_storage_options(if unavailable {
            Library::Local
        } else {
            destination
        });
        self.import.update(cx, |page, cx| {
            if matches!(page.stage, Stage::Done { .. }) {
                page.stage = Stage::Choose;
            }
            page.destination = destination;
            page.destination_required = unavailable;
            page.logins = ImportLogins::default();
            page.review_index = Default::default();
            page.error = None;
            page.storage.refresh(options, destination, window, cx);
            cx.notify();
        });
        self.prepare_export(window, cx);
    }
}

impl ImportPage {
    pub(in crate::hosts) fn new(
        hosts: WeakEntity<Hosts>,
        runtime: Handle,
        messages: Rc<NativeI18n>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let storage = StorageSelect::new(window, cx, |page: &mut Self, destination, _, cx| {
            page.destination = destination;
            page.destination_required = false;
            page.error = None;
            cx.notify();
        });
        let export = cx.new(|cx| {
            ExportPanel::new(hosts.clone(), runtime.clone(), messages.clone(), window, cx)
        });
        let backup_input = cx.new(|cx| InputState::new(window, cx).masked(true));
        let key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(messages.format(&tr!("import_termius_key_placeholder")))
        });
        Self {
            hosts,
            messages,
            runtime,
            scroll: ScrollHandle::new(),
            storage,
            destination: Library::Local,
            destination_required: false,
            logins: ImportLogins::default(),
            review_index: Default::default(),
            stage: Stage::Choose,
            reading: None,
            key_needed: false,
            termius_open: false,
            key_input,
            backup: None,
            backup_input,
            key_cursor: 0,
            saving: false,
            mode: Mode::Add,
            error: None,
            export,
        }
    }

    pub(super) fn text(&self, message: impl Message) -> String {
        self.messages.format(&message)
    }

    pub(super) fn start_review(
        &mut self,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.export.update(cx, |panel, cx| panel.reset(window, cx));
        self.review_index = Default::default();
        self.logins = Default::default();
        self.stage = Stage::Review(source);
    }

    pub(super) fn choose_file(&mut self, format: Format, window: &Window, cx: &mut Context<Self>) {
        if self.reading.is_some() || self.saving {
            return;
        }
        self.reading = Some(Reading::File);
        self.error = None;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.text(tr!("import_hosts_choose_file")).into()),
        });
        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |page, cx| {
            let result = match picker.await {
                Ok(Ok(paths)) => match paths.and_then(|paths| paths.into_iter().next()) {
                    Some(path) => runtime
                        .spawn_blocking(move || {
                            let name = path
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned();
                            host_import::read(&path, format).map(|preview| {
                                Some(Source {
                                    origin: Origin::File(name),
                                    plan: Plan {
                                        preview,
                                        ..Default::default()
                                    },
                                })
                            })
                        })
                        .await
                        .ok(),
                    None => Some(Ok(None)),
                },
                _ => None,
            };
            let _ = page.update_in(cx, |page, window, cx| {
                page.reading = None;
                match result {
                    Some(Ok(Some(source))) => page.start_review(source, window, cx),
                    Some(Ok(None)) => {}
                    error => {
                        page.error = Some(match error {
                            Some(Err(host_import::Error::FileTooLarge)) => {
                                page.text(tr!("import_hosts_file_large"))
                            }
                            Some(Err(host_import::Error::TooManyRecords)) => {
                                page.text(tr!("import_hosts_too_many"))
                            }
                            _ => page.text(tr!("import_hosts_read_failed")),
                        })
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn read_termius(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.reading.is_some() || self.saving {
            return;
        }
        let pasted = if self.key_needed {
            let Some(key) = termius::parse_key(&self.key_input.read(cx).value()) else {
                self.error = Some(self.text(tr!("import_termius_key_invalid")));
                cx.notify();
                return;
            };
            Some(key)
        } else {
            None
        };
        self.reading = Some(Reading::Termius);
        self.error = None;
        let job = self.runtime.spawn_blocking(move || read_termius(pasted));
        cx.spawn_in(window, async move |page, cx| {
            let result = job.await.unwrap_or(Err(TermiusFailure::Read));
            let _ = page.update_in(cx, |page, window, cx| {
                page.reading = None;
                match result {
                    Ok(source) => {
                        page.key_needed = false;
                        page.key_input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        page.start_review(source, window, cx);
                    }
                    Err(TermiusFailure::NeedKey) => page.key_needed = true,
                    Err(TermiusFailure::WrongKey) => {
                        page.key_needed = true;
                        page.error = Some(page.text(tr!("import_termius_key_wrong")));
                    }
                    Err(TermiusFailure::NotFound) => {
                        page.error = Some(page.text(tr!("import_termius_not_found")))
                    }
                    Err(TermiusFailure::TooMany) => {
                        page.error = Some(page.text(tr!("import_hosts_too_many")))
                    }
                    Err(TermiusFailure::Read) => {
                        page.error = Some(page.text(tr!("import_termius_read_failed")))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

fn read_termius(pasted: Option<LocalKey>) -> Result<Source, TermiusFailure> {
    let dir = termius::locate().ok_or(TermiusFailure::NotFound)?;
    let key = match pasted {
        Some(key) => key,
        None => termius::keychain_key().ok_or(TermiusFailure::NeedKey)?,
    };
    let export = termius::read(&dir, &key).map_err(|error| match error {
        termius::Error::WrongKey => TermiusFailure::WrongKey,
        _ => TermiusFailure::Read,
    })?;
    let (plan, skipped) = termius::plan(export).map_err(|error| match error {
        termius::Error::Import(host_import::Error::TooManyRecords) => TermiusFailure::TooMany,
        _ => TermiusFailure::Read,
    })?;
    Ok(Source {
        origin: Origin::Termius(skipped),
        plan,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn review_keeps_the_selected_library_or_requires_reselection() {
        let default = Library::Cloud(Uuid::from_u128(1));
        let team = Library::Team(Uuid::from_u128(1), Uuid::from_u128(2));
        let writable = |library| library != team;
        assert_eq!(
            import_destination(default, Some(Library::Local), writable),
            (Library::Local, false)
        );
        assert_eq!(
            import_destination(default, Some(team), writable),
            (team, true)
        );
        assert_eq!(
            import_destination(team, None, writable),
            (Library::Local, false)
        );
    }
}
