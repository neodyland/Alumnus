use std::{ffi::OsString, future::Future, sync::Arc};

use alumnus_client_core::ssh::sftp::{CopyConflict, Entry, Error, Kind, Location};
use gpui::{App, Modifiers, PathPromptOptions, Window, prelude::*};

use super::{FilePane, editor::Request, transfer::Reporter};
use crate::{
    tr,
    ui::{
        self,
        confirmation_dialog::{Confirmation, confirm_action},
    },
};

pub(super) enum Navigation {
    Visit,
    History(usize),
    Refresh,
}

#[derive(Clone, Copy)]
pub(super) enum Action {
    Open,
    OpenWith,
    Copy,
    CopyReplace,
    Rename,
    Delete,
    NewFolder,
    Permissions,
    SelectAll,
    Hidden,
    Refresh,
}

impl FilePane {
    pub(super) fn work<R: Send + 'static>(
        &mut self,
        label: String,
        operation: impl Future<Output = Result<R, String>> + Send + 'static,
        finish: impl FnOnce(&mut Self, R, &mut Window, &mut Context<Self>) + 'static,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(label);
        self.error = None;
        let task = self.runtime.spawn(operation);
        cx.spawn_in(window, async move |pane, cx| {
            let result = task.await.unwrap_or_else(|error| Err(error.to_string()));
            let _ = pane.update_in(cx, |pane, window, cx| {
                pane.busy = None;
                if std::mem::take(&mut pane.moving) {
                    pane.transfer.update(cx, |bar, cx| bar.finish(cx));
                }
                match result {
                    Ok(result) => finish(pane, result, window, cx),
                    Err(error) => pane.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn begin_transfer(&mut self, cx: &mut Context<Self>) -> Option<Reporter> {
        if self.busy.is_some() {
            return None;
        }
        let progress = self.transfer.update(cx, |bar, cx| bar.begin(cx))?;
        self.moving = true;
        Some(progress)
    }

    pub(super) fn navigate(
        &mut self,
        destination: Location,
        navigation: Navigation,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.work(
            self.text(tr!("sftp_loading")),
            async move {
                let directory = destination.canonical().await.map_err(message)?;
                let entries = directory.list().await.map_err(message)?;
                Ok((directory, entries))
            },
            move |pane, (directory, entries), window, cx| {
                match navigation {
                    Navigation::Visit
                        if pane
                            .directory
                            .as_ref()
                            .is_none_or(|current| !current.same(&directory)) =>
                    {
                        pane.history.truncate(pane.current + 1);
                        pane.history.push(directory.clone());
                        pane.current = pane.history.len() - 1;
                    }
                    Navigation::History(index) => pane.current = index,
                    Navigation::Refresh | Navigation::Visit => {}
                }
                pane.path.update(cx, |input, cx| {
                    input.set_value(directory.display(), window, cx)
                });
                pane.path_editing = false;
                pane.directory = Some(directory);
                pane.entries = entries;
                pane.sort_entries();
                if !matches!(navigation, Navigation::Refresh) {
                    pane.selection.clear();
                    pane.anchor = None;
                    pane.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
                } else {
                    pane.selection
                        .retain(|name| pane.entries.iter().any(|entry| &entry.name == name));
                }
            },
            window,
            cx,
        );
    }

    pub(super) fn go(&mut self, index: usize, window: &Window, cx: &mut Context<Self>) {
        if let Some(location) = self.history.get(index).cloned() {
            self.navigate(location, Navigation::History(index), window, cx);
        }
    }

    pub(crate) fn refresh(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(directory) = self.directory.clone() {
            self.navigate(directory, Navigation::Refresh, window, cx);
        } else {
            self.navigate(self.initial.clone(), Navigation::Visit, window, cx);
        }
    }

    pub(super) fn browse_local(&mut self, window: &Window, cx: &mut Context<Self>) {
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(self.text(tr!("sftp_browse_local")).into()),
        });
        cx.spawn_in(window, async move |pane, cx| {
            if let Ok(Ok(Some(paths))) = picker.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = pane.update_in(cx, |pane, window, cx| {
                    pane.navigate(Location::Local(path), Navigation::Visit, window, cx);
                });
            }
        })
        .detach();
    }

    pub(super) fn edit_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_none()
            && let Some(directory) = &self.directory
        {
            self.path_editing = true;
            self.path.update(cx, |input, cx| {
                input.set_value(directory.display(), window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        }
    }

    pub(super) fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.anchor = None;
        if !self.selection.is_empty() {
            self.selection.clear();
            cx.notify();
        }
    }

    pub(crate) fn reconnect(
        &mut self,
        remote: Arc<alumnus_client_core::ssh::sftp::Remote>,
        same_host: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if same_host {
            for history in &mut self.history {
                if let Location::Remote(client, _) = history {
                    *client = remote.clone();
                }
            }
            if let Some(Location::Remote(client, _)) = &mut self.directory {
                *client = remote.clone();
            }
        } else {
            self.directory = None;
            self.history.clear();
            self.current = 0;
        }
        if same_host {
            for edit in &mut self.edits {
                if edit.belongs_to(&self.initial)
                    && let Location::Remote(client, _) = &mut edit.remote
                {
                    *client = remote.clone();
                }
            }
        }
        self.initial = Location::Remote(remote, ".".into());
        self.selection.clear();
        self.entries.clear();
        self.refresh(window, cx);
    }

    pub(super) fn visible(&self, cx: &App) -> impl Iterator<Item = &Entry> + use<'_> {
        let query = self.filter.read(cx).value().to_lowercase();
        self.entries.iter().filter(move |entry| {
            let name = entry.name.to_string_lossy();
            (self.hidden || !entry.metadata.hidden)
                && (query.is_empty() || name.to_lowercase().contains(&query))
        })
    }

    pub(super) fn select(&mut self, name: &OsString, modifiers: Modifiers, cx: &mut Context<Self>) {
        if modifiers.shift
            && let Some(anchor) = &self.anchor
        {
            let mut names = self.visible(cx).map(|entry| &entry.name);
            let first = names.find(|item| *item == anchor || *item == name);
            if let Some(first) = first {
                let last = if first == anchor { name } else { anchor };
                let mut range = vec![first.clone()];
                if first != last {
                    for item in names.by_ref() {
                        range.push(item.clone());
                        if item == last {
                            break;
                        }
                    }
                }
                drop(names);
                if !modifiers.secondary(cx) {
                    self.selection.clear();
                }
                self.selection.extend(range);
                cx.notify();
                return;
            }
        }
        if modifiers.secondary(cx) {
            if !self.selection.remove(name) {
                self.selection.insert(name.clone());
            }
        } else {
            self.selection.clear();
            self.selection.insert(name.clone());
        }
        self.anchor = Some(name.clone());
        cx.notify();
    }

    pub(super) fn selected(&self, cx: &App) -> Vec<Entry> {
        self.visible(cx)
            .filter(|entry| self.selection.contains(&entry.name))
            .cloned()
            .collect()
    }

    pub(super) fn open_entry(
        &mut self,
        entry: Entry,
        app: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(location) = self
            .directory
            .as_ref()
            .and_then(|dir| dir.child(&entry.name).ok())
        else {
            return;
        };
        match entry.metadata.kind {
            Kind::Directory if !app => self.navigate(location, Navigation::Visit, window, cx),
            Kind::Link => {
                let resolved = location.clone();
                self.work(
                    self.text(tr!("sftp_opening")),
                    async move {
                        let path = resolved.canonical().await.map_err(message)?;
                        let metadata = path.metadata().await.map_err(message)?;
                        Ok((path, metadata))
                    },
                    move |pane, (location, metadata), window, cx| {
                        if metadata.kind == Kind::Directory && !app {
                            pane.navigate(location, Navigation::Visit, window, cx);
                        } else if metadata.kind == Kind::File {
                            pane.open_file(location, Entry { metadata, ..entry }, app, window, cx);
                        }
                    },
                    window,
                    cx,
                );
            }
            Kind::File => self.open_file(location, entry, app, window, cx),
            _ => {}
        }
    }

    fn open_file(
        &mut self,
        location: Location,
        entry: Entry,
        app: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if app {
            let picker = cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: cfg!(target_os = "macos"),
                multiple: false,
                prompt: Some(self.text(tr!("sftp_open_with")).into()),
            });
            cx.spawn_in(window, async move |pane, cx| {
                if let Ok(Ok(Some(paths))) = picker.await
                    && let Some(program) = paths.into_iter().next()
                {
                    let _ = pane.update_in(cx, |pane, window, cx| {
                        pane.launch(location, entry, Some(program), window, cx);
                    });
                }
            })
            .detach();
        } else {
            self.launch(location, entry, None, window, cx);
        }
    }

    pub(super) fn copy(
        &mut self,
        from: Location,
        entries: Vec<Entry>,
        target: Location,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.copy_with_conflicts(from, entries, target, CopyConflict::Preserve, window, cx);
    }

    fn copy_with_conflicts(
        &mut self,
        from: Location,
        entries: Vec<Entry>,
        target: Location,
        conflicts: CopyConflict,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if entries.is_empty() || from.same(&target) {
            return;
        }
        let Some(progress) = self.begin_transfer(cx) else {
            return;
        };
        let status = self.text(tr!("sftp_copying"));
        self.work(
            status,
            async move {
                let mut errors = Vec::new();
                let mut discarded = false;
                let mut skipped_links = 0;
                for entry in entries {
                    let result = async {
                        let destination = if from.is_remote() {
                            target.download_child(&entry.name)?
                        } else {
                            target.child(&entry.name)?
                        };
                        from.child(&entry.name)?
                            .copy_tree(&destination, conflicts, &progress.cancel, |update| {
                                progress.report(update)
                            })
                            .await
                    }
                    .await;
                    match result {
                        Ok(report) => skipped_links += report.skipped_links,
                        Err(Error::Cancelled) => {
                            discarded = true;
                            break;
                        }
                        Err(error) => {
                            errors.push(format!(
                                "{}: {}",
                                ui::visible_text(&entry.name.to_string_lossy(), false),
                                message(error)
                            ));
                        }
                    }
                }
                Ok((target, errors, discarded, skipped_links))
            },
            move |pane, (target, mut errors, discarded, skipped_links), window, cx| {
                if pane.directory.as_ref().is_some_and(|dir| dir.same(&target)) {
                    pane.refresh(window, cx);
                }
                if discarded {
                    errors.push(pane.text(tr!("sftp_discarded")));
                }
                if skipped_links > 0 {
                    errors.push(pane.text(tr!("sftp_skipped_links", count = skipped_links as i64)));
                }
                if !errors.is_empty() {
                    pane.error = Some(errors.join("\n"));
                }
            },
            window,
            cx,
        );
    }

    pub(super) fn act(
        &mut self,
        action: Action,
        opposite: Option<gpui::WeakEntity<Self>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        let selected = self.selected(cx);
        match action {
            Action::Open | Action::OpenWith => {
                if let [entry] = &selected[..] {
                    self.open_entry(
                        entry.clone(),
                        matches!(action, Action::OpenWith),
                        window,
                        cx,
                    );
                }
            }
            Action::Copy | Action::CopyReplace => {
                if let Some((_, from)) = self.destination()
                    && let Some(other) = opposite.and_then(|pane| pane.upgrade())
                    && let Some((_, target)) = other.read(cx).destination()
                {
                    if selected.is_empty() || from.same(&target) {
                        return;
                    }
                    if matches!(action, Action::CopyReplace) {
                        let destination = ui::visible_text(&target.display(), false);
                        confirm_action(
                            window,
                            cx,
                            self.messages.clone(),
                            Confirmation {
                                title: self.text(tr!("sftp_copy_replace")),
                                description: self.text(tr!(
                                    "sftp_confirm_copy_replace",
                                    destination = destination
                                )),
                                action_id: "sftp-confirm-copy-replace",
                                destructive: true,
                                action_label: self.text(tr!("sftp_replace")),
                                enabled: true,
                            },
                            move |_, window, cx| {
                                other.update(cx, |other, cx| {
                                    other.copy_with_conflicts(
                                        from,
                                        selected,
                                        target,
                                        CopyConflict::Replace,
                                        window,
                                        cx,
                                    );
                                });
                            },
                        );
                    } else {
                        other.update(cx, |other, cx| {
                            other.copy(from, selected, target, window, cx)
                        });
                    }
                }
            }
            Action::Delete => self.confirm_delete(selected, window, cx),
            Action::NewFolder => {
                if let Some(directory) = self.directory.clone() {
                    self.open_editor(Request::NewFolder(directory), window, cx);
                }
            }
            Action::Rename | Action::Permissions => {
                if let (Some(directory), [entry]) = (self.directory.clone(), &selected[..]) {
                    if matches!(action, Action::Rename) {
                        self.open_editor(
                            Request::Rename {
                                directory,
                                name: entry.name.clone(),
                            },
                            window,
                            cx,
                        );
                    } else if let Ok(path) = directory.child(&entry.name) {
                        let target = path.clone();
                        self.work(
                            self.text(tr!("sftp_loading_permissions")),
                            async move { target.permissions().await.map_err(message) },
                            move |pane, details, window, cx| {
                                pane.open_editor(Request::Permissions { path, details }, window, cx)
                            },
                            window,
                            cx,
                        );
                    }
                }
            }
            Action::Hidden => {
                self.hidden = !self.hidden;
                self.selection = self
                    .selected(cx)
                    .into_iter()
                    .map(|entry| entry.name)
                    .collect();
                self.anchor = None;
                cx.notify();
            }
            Action::SelectAll => {
                self.selection = self.visible(cx).map(|entry| entry.name.clone()).collect();
                self.anchor = None;
                cx.notify();
            }
            Action::Refresh => self.refresh(window, cx),
        }
    }

    fn confirm_delete(&mut self, entries: Vec<Entry>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(directory) = self.directory.clone() else {
            return;
        };
        if entries.is_empty() {
            return;
        }
        confirm_action(
            window,
            cx,
            self.messages.clone(),
            Confirmation {
                title: self.text(tr!("sftp_delete")),
                description: self.text(tr!("sftp_confirm_delete", count = entries.len() as u64)),
                action_id: "sftp-confirm-delete",
                destructive: true,
                action_label: self.text(tr!("sftp_delete")),
                enabled: true,
            },
            move |pane, window, cx| {
                if !pane
                    .directory
                    .as_ref()
                    .is_some_and(|current| current.same(&directory))
                    || pane.busy.is_some()
                {
                    return;
                }
                let cancel = tokio_util::sync::CancellationToken::new();
                pane.delete_guard = Some(cancel.clone().drop_guard());
                pane.work(
                    pane.text(tr!("sftp_working")),
                    async move {
                        let mut errors = Vec::new();
                        for entry in entries {
                            let result =
                                async { directory.child(&entry.name)?.delete(&cancel).await }.await;
                            if cancel.is_cancelled() {
                                break;
                            }
                            if let Err(error) = result {
                                errors.push(format!(
                                    "{}: {}",
                                    ui::visible_text(&entry.name.to_string_lossy(), false),
                                    message(error)
                                ));
                            }
                        }
                        Ok(errors)
                    },
                    |pane, errors, window, cx| {
                        pane.delete_guard = None;
                        pane.refresh(window, cx);
                        if !errors.is_empty() {
                            pane.error = Some(errors.join("\n"));
                        }
                    },
                    window,
                    cx,
                );
            },
        );
    }
}

pub(super) fn message(error: impl std::fmt::Display) -> String {
    ui::visible_text(&error.to_string(), false)
}
