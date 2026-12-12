use alumnus_client_core::{
    backup::{self, Backup},
    host_import::Key,
    keys,
};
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
    pub(super) fn locked_key<'a>(&self, source: &'a Source) -> Option<(usize, &'a Key)> {
        source
            .plan
            .keys
            .iter()
            .enumerate()
            .skip(self.key_cursor)
            .find(|(_, key)| key.requires_passphrase())
    }

    pub(super) fn clear_key_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.backup_input
            .update(cx, |input, cx| input.set_value("", window, cx));
    }

    pub(super) fn key_prompt(&self, index: usize, key: &Key, cx: &Context<Self>) -> Div {
        let label = if key.label.trim().is_empty() {
            self.text(tr!("import_backup_key_label"))
        } else {
            key.label.clone()
        };
        let busy = self.saving || self.reading.is_some();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(Self::muted(
                self.text(tr!("import_key_locked", label = label.as_str())),
            ))
            .child(ui::field(
                self.text(tr!("key_passphrase")),
                &self.backup_input,
            ))
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(
                        Button::new("import-unlock-key")
                            .primary()
                            .label(self.text(tr!("import_key_unlock")))
                            .loading(self.reading == Some(Reading::Backup))
                            .disabled(busy)
                            .on_click(cx.listener(move |page, _, window, cx| {
                                page.unlock_key(index, window, cx)
                            })),
                    )
                    .child(
                        Button::new("import-skip-key")
                            .ghost()
                            .label(self.text(tr!("import_key_skip")))
                            .disabled(busy)
                            .on_click(cx.listener(move |page, _, window, cx| {
                                page.clear_key_input(window, cx);
                                page.error = None;
                                page.key_cursor = index + 1;
                                cx.notify();
                            })),
                    ),
            )
    }

    fn unlock_key(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Stage::Review(source) = &self.stage else {
            return;
        };
        if self.reading.is_some()
            || self.saving
            || self.locked_key(source).map(|(i, _)| i) != Some(index)
        {
            return;
        }
        let secret = source.plan.keys[index].private_key.clone();
        let passphrase = Zeroizing::new(self.backup_input.read(cx).value().to_string());
        self.clear_key_input(window, cx);
        self.reading = Some(Reading::Backup);
        self.error = None;
        let job = self.runtime.spawn_blocking(move || {
            let info = keys::describe(&secret, Some(passphrase.as_str())).ok()?;
            Some((info.fingerprint, passphrase))
        });
        cx.spawn(async move |page, cx| {
            let result = job.await;
            let _ = page.update(cx, |page, cx| {
                page.reading = None;
                if let Stage::Review(source) = &mut page.stage {
                    if let Ok(Some((fingerprint, passphrase))) = result {
                        let key = &mut source.plan.keys[index];
                        key.fingerprint = Some(fingerprint);
                        key.passphrase = passphrase;
                        page.key_cursor = index + 1;
                    } else {
                        page.error = Some(page.text(tr!("import_key_wrong")));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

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
            let _ = page.update_in(cx, |page, window, cx| {
                page.reading = None;
                match result {
                    Some(Ok(Opened::Ready(source))) => page.start_review(source, window, cx),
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
        let passphrase = Zeroizing::new(self.backup_input.read(cx).value().to_string());
        if !passphrase.is_empty() {
            self.open_backup(Some(passphrase), window, cx);
        }
    }

    /// Plans the locked backup, opening its secrets with `passphrase`, or leaving them out when
    /// there is none.
    fn open_backup(
        &mut self,
        passphrase: Option<Zeroizing<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.reading.is_some() || self.saving {
            return;
        }
        let Some(locked) = &self.backup else {
            return;
        };
        self.clear_key_input(window, cx);
        let name = locked.name.clone();
        let backup = locked.backup.clone();
        self.reading = Some(Reading::Backup);
        self.error = None;
        let job = self.runtime.spawn_blocking(move || {
            let secrets = match passphrase {
                Some(passphrase) => backup.open(&passphrase)?,
                None => None,
            };
            backup::plan(backup, secrets)
        });
        cx.spawn_in(window, async move |page, cx| {
            let result = job.await.unwrap_or(Err(backup::Error::Crypto));
            let _ = page.update_in(cx, |page, window, cx| {
                page.reading = None;
                match result {
                    Ok(plan) => {
                        page.backup = None;
                        page.start_review(
                            Source {
                                origin: Origin::Backup(name),
                                plan,
                            },
                            window,
                            cx,
                        );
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
                    .child(
                        Button::new("import-backup-without-secrets")
                            .ghost()
                            .label(self.text(tr!("import_backup_skip_secrets")))
                            .disabled(busy)
                            .on_click(cx.listener(|page, _, window, cx| {
                                page.open_backup(None, window, cx)
                            })),
                    )
                    .child(choose.ghost()),
            })
    }
}
