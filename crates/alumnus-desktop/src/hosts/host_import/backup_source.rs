use alumnus_client_core::backup::{self, Backup};
use gpui::{Context, Div, PathPromptOptions, Window, div, prelude::*};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
};
use zeroize::Zeroizing;

use super::{ImportPage, Origin, Reading, Source, Stage};
use crate::{tr, ui};

/// A backup whose secrets wait for their passphrase.
pub(super) struct Locked {
    name: String,
    backup: Backup,
}

enum Opened {
    Ready(Source),
    Locked(Locked),
}

impl ImportPage {
    fn backup_error(&self, error: &backup::Error) -> String {
        self.text(match error {
            backup::Error::FileTooLarge => tr!("import_backup_file_large"),
            backup::Error::Format => tr!("import_backup_invalid"),
            backup::Error::Version => tr!("import_backup_version"),
            backup::Error::WrongPassphrase => tr!("import_backup_wrong"),
            backup::Error::TooManyRecords => tr!("import_hosts_too_many"),
            backup::Error::Io(_) | backup::Error::Crypto => tr!("import_backup_read_failed"),
        })
    }

    fn choose_backup(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.reading.is_some() || self.saving {
            return;
        }
        self.reading = Some(Reading::Backup);
        self.error = None;
        self.backup = None;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.text(tr!("import_backup_choose")).into()),
        });
        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |page, cx| {
            let path = match picker.await {
                Ok(Ok(paths)) => paths.and_then(|paths| paths.into_iter().next()),
                _ => None,
            };
            let result = match path {
                Some(path) => Some(
                    runtime
                        .spawn_blocking(move || {
                            let name = path
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned();
                            let backup = backup::read(&path)?;
                            if backup.has_secrets() {
                                return Ok(Opened::Locked(Locked { name, backup }));
                            }
                            Ok(Opened::Ready(Source {
                                origin: Origin::Backup(name),
                                plan: backup::plan(backup, None)?,
                            }))
                        })
                        .await
                        .unwrap_or(Err(backup::Error::Crypto)),
                ),
                None => None,
            };
            let _ = page.update(cx, |page, cx| {
                page.reading = None;
                match result {
                    Some(Ok(Opened::Ready(source))) => page.stage = Stage::Review(source),
                    Some(Ok(Opened::Locked(locked))) => page.backup = Some(locked),
                    Some(Err(error)) => page.error = Some(page.backup_error(&error)),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn unlock_backup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.reading.is_some() || self.saving {
            return;
        }
        let Some(locked) = &self.backup else {
            return;
        };
        let passphrase = Zeroizing::new(self.backup_input.read(cx).value().to_string());
        if passphrase.is_empty() {
            return;
        }
        self.backup_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        let name = locked.name.clone();
        let backup = locked.backup.clone();
        self.reading = Some(Reading::Backup);
        self.error = None;
        let job = self.runtime.spawn_blocking(move || {
            let secrets = backup.open(&passphrase)?;
            backup::plan(backup, secrets)
        });
        cx.spawn_in(window, async move |page, cx| {
            let result = job.await.unwrap_or(Err(backup::Error::Crypto));
            let _ = page.update(cx, |page, cx| {
                page.reading = None;
                match result {
                    Ok(plan) => {
                        page.backup = None;
                        page.stage = Stage::Review(Source {
                            origin: Origin::Backup(name),
                            plan,
                        });
                    }
                    Err(error) => page.error = Some(page.backup_error(&error)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn backup_section(&self, cx: &Context<Self>) -> Div {
        let busy = self.reading.is_some() || self.saving;
        let reading = self.reading == Some(Reading::Backup);
        let choose = Button::new("import-backup")
            .label(self.text(tr!("import_backup_action")))
            .loading(reading && self.backup.is_none())
            .disabled(busy)
            .on_click(cx.listener(|page, _, window, cx| page.choose_backup(window, cx)));
        ui::section(self.text(tr!("import_backup_title")))
            .child(Self::muted(self.text(tr!("import_backup_description"))))
            .when_some(self.backup.as_ref(), |section, locked| {
                section
                    .child(Self::muted(self.text(tr!(
                        "import_backup_locked",
                        file = locked.name.as_str()
                    ))))
                    .child(ui::field(
                        self.text(tr!("import_backup_passphrase")),
                        &self.backup_input,
                    ))
            })
            .child(match &self.backup {
                None => div().child(choose.primary()),
                Some(_) => div()
                    .flex()
                    .gap_3()
                    .child(
                        Button::new("unlock-backup")
                            .primary()
                            .label(self.text(tr!("import_backup_unlock")))
                            .loading(reading)
                            .disabled(busy)
                            .on_click(
                                cx.listener(|page, _, window, cx| page.unlock_backup(window, cx)),
                            ),
                    )
                    .child(choose.ghost()),
            })
    }
}
