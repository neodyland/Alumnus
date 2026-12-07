use alumnus_client_core::ssh::sftp::{Entry, Error, FileVersion, Location};
use gpui::{App, Task, Window, prelude::*};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::watch;
use uuid::Uuid;

use super::{
    FilePane,
    editor::Request,
    operations::message,
    working_file::{self, Revision, WatchState},
};
use crate::{
    tr,
    ui::{
        self,
        confirmation_dialog::{Confirmation, confirm_action},
    },
};

pub(super) struct WorkingCopy {
    pub id: Uuid,
    pub name: OsString,
    pub(super) remote: Location,
    baseline: FileVersion,
    local: PathBuf,
    state: WatchState,
    _watch: Option<Task<()>>,
    directory: Arc<WorkingDirectory>,
}

pub(super) struct WorkingDirectory {
    temp: Option<tempfile::TempDir>,
    runtime: tokio::runtime::Handle,
}

impl WorkingDirectory {
    async fn create() -> Result<Arc<Self>, String> {
        let runtime = tokio::runtime::Handle::current();
        // Keep ownership on the blocking task even if opening the file is canceled.
        tokio::task::spawn_blocking(move || {
            tempfile::tempdir().map(|temp| {
                Arc::new(Self {
                    temp: Some(temp),
                    runtime,
                })
            })
        })
        .await
        .map_err(message)?
        .map_err(message)
    }

    fn path(&self) -> &Path {
        self.temp
            .as_ref()
            .expect("working directory is live")
            .path()
    }
}

impl Drop for WorkingDirectory {
    fn drop(&mut self) {
        if let Some(dir) = self.temp.take() {
            self.runtime.spawn_blocking(move || {
                if let Err(error) = dir.close() {
                    tracing::warn!(%error, "Could not clean up the SFTP working directory");
                }
            });
        }
    }
}

impl WorkingCopy {
    pub(super) fn belongs_to(&self, location: &Location) -> bool {
        self.remote.same_remote(location)
    }

    pub(super) fn changed(&self) -> Option<Revision> {
        match self.state {
            WatchState::Readable(revision) if revision.digest != self.baseline.digest() => {
                Some(revision)
            }
            _ => None,
        }
    }

    pub(super) fn can_replace(&self) -> bool {
        self.remote.supports_atomic_replace()
    }

    pub(super) fn watch_state(&self) -> WatchState {
        self.state
    }

    fn has_local_changes(&self) -> bool {
        !matches!(self.state, WatchState::Readable(revision) if revision.digest == self.baseline.digest())
    }

    fn check(&self) -> CopyCheck {
        let revision = match self.state {
            WatchState::Readable(revision) if revision.digest == self.baseline.digest() => {
                Some(revision)
            }
            _ => None,
        };
        CopyCheck {
            path: self.local.clone(),
            revision,
        }
    }
}

pub(crate) struct CopyCheck {
    path: PathBuf,
    revision: Option<Revision>,
}

impl CopyCheck {
    pub(crate) async fn detects_changes(checks: Vec<Self>) -> bool {
        for check in checks {
            let Some(revision) = check.revision else {
                return true;
            };
            if !tokio::fs::symlink_metadata(check.path)
                .await
                .is_ok_and(|metadata| {
                    metadata.is_file()
                        && Some(metadata.len()) == revision.size
                        && metadata.modified().ok() == revision.modified
                })
            {
                return true;
            }
        }
        false
    }
}

impl FilePane {
    pub(super) fn launch(
        &mut self,
        location: Location,
        entry: Entry,
        program: Option<PathBuf>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if location.is_remote()
            && program.is_none()
            && !safe_default_open(Path::new(&location.file_name()))
        {
            self.error = Some(self.text(tr!("sftp_open_with_required")));
            cx.notify();
            return;
        }
        let existing = self
            .edits
            .iter()
            .find(|edit| edit.remote.same(&location))
            .map(|edit| (edit.local.clone(), edit.directory.clone()));
        let progress = if existing.is_none() && location.is_remote() {
            let Some(progress) = self.begin_transfer(cx) else {
                return;
            };
            Some(progress)
        } else {
            None
        };
        self.work(
            self.text(tr!("sftp_opening")),
            async move {
                let mut working_copy = None;
                let path = if let Some((path, _directory)) = &existing {
                    path.clone()
                } else if let Location::Local(path) = location {
                    path
                } else {
                    let directory = WorkingDirectory::create().await?;
                    let metadata = location.metadata().await.map_err(message)?;
                    let local = Location::Local(directory.path().into())
                        .download_child(&location.file_name())
                        .map_err(message)?;
                    let progress = progress.expect("a new remote working copy has a transfer");
                    let baseline = location
                        .download_working_copy(&local, metadata, &progress.cancel, |update| {
                            progress.report(update)
                        })
                        .await
                        .map_err(message)?;
                    if progress.cancel.is_cancelled() {
                        return Err(message(Error::Cancelled));
                    }
                    if location.metadata().await.map_err(message)? != metadata {
                        return Err(message(Error::Modified));
                    }
                    let Location::Local(local) = local else {
                        unreachable!()
                    };
                    let metadata = tokio::fs::symlink_metadata(&local).await.map_err(message)?;
                    working_copy = Some(WorkingCopy {
                        id: Uuid::new_v4(),
                        name: entry.name,
                        remote: location,
                        baseline,
                        local: local.clone(),
                        state: WatchState::Readable(Revision {
                            digest: baseline.digest(),
                            size: Some(metadata.len()),
                            modified: metadata.modified().ok(),
                        }),
                        _watch: None,
                        directory,
                    });
                    local
                };
                tokio::task::spawn_blocking(move || match program {
                    Some(program) => {
                        #[cfg(target_os = "macos")]
                        if program
                            .extension()
                            .is_some_and(|extension| extension == "app")
                        {
                            return std::process::Command::new("/usr/bin/open")
                                .arg("-a")
                                .arg(program)
                                .arg("--")
                                .arg(path)
                                .spawn()
                                .map(|_| ());
                        }
                        std::process::Command::new(program)
                            .arg(path)
                            .spawn()
                            .map(|_| ())
                    }
                    None => open::that(path),
                })
                .await
                .map_err(message)?
                .map_err(message)?;
                Ok(working_copy)
            },
            |pane, result, _, cx| {
                if let Some(mut edit) = result {
                    pane.watch_working_copy(&mut edit, cx);
                    pane.edits.push(edit);
                }
            },
            window,
            cx,
        );
    }

    fn watch_working_copy(&self, edit: &mut WorkingCopy, cx: &mut Context<Self>) {
        let (revisions, mut updates) = watch::channel(edit.state);
        let id = edit.id;
        self.runtime.spawn(working_file::observe(
            edit.local.clone(),
            revisions,
            edit.directory.clone(),
        ));
        edit._watch = Some(cx.spawn(async move |pane, cx| {
            while updates.changed().await.is_ok() {
                let revision = *updates.borrow_and_update();
                if pane
                    .update(cx, |pane, cx| {
                        if let Some(edit) = pane.edits.iter_mut().find(|edit| edit.id == id) {
                            edit.state = revision;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
        }));
    }

    pub(super) fn upload(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.edits.iter().find(|edit| edit.id == id) else {
            return;
        };
        if !edit.belongs_to(&self.initial) || !edit.can_replace() {
            return;
        }
        let Some(revision) = edit.changed() else {
            return;
        };
        let name = ui::visible_text(&edit.name.to_string_lossy(), false);
        confirm_action(
            window,
            cx,
            self.messages.clone(),
            Confirmation {
                title: self.text(tr!("sftp_upload")),
                description: self.text(tr!("sftp_confirm_upload", name = name.as_str())),
                action_id: "sftp-confirm-upload",
                destructive: false,
                action_label: self.text(tr!("sftp_upload")),
                enabled: self.busy.is_none() && !self.transfer.read(cx).is_active(),
            },
            move |pane, window, cx| {
                let Some(edit) = pane.edits.iter().find(|edit| edit.id == id) else {
                    return;
                };
                if !edit.belongs_to(&pane.initial) {
                    return;
                }
                let (remote, local, baseline, directory) = (
                    edit.remote.clone(),
                    Location::Local(edit.local.clone()),
                    edit.baseline,
                    edit.directory.clone(),
                );
                let Some(progress) = pane.begin_transfer(cx) else {
                    return;
                };
                pane.work(
                    pane.text(tr!("sftp_copying")),
                    async move {
                        let result = remote
                            .replace_remote(
                                &local,
                                baseline,
                                revision.digest,
                                &progress.cancel,
                                |update| progress.report(update),
                            )
                            .await
                            .map_err(message);
                        drop(directory);
                        result
                    },
                    move |pane, baseline, window, cx| {
                        if let Some(edit) = pane.edits.iter_mut().find(|edit| edit.id == id) {
                            edit.baseline = baseline;
                        }
                        pane.refresh(window, cx);
                    },
                    window,
                    cx,
                );
            },
        );
    }

    pub(super) fn request_upload_as(&self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.edits.iter().find(|edit| edit.id == id) else {
            return;
        };
        if let Some(directory) = edit.remote.parent() {
            self.open_editor(Request::UploadAs { directory, id }, window, cx);
        }
    }

    pub(super) fn upload_as(
        &mut self,
        id: Uuid,
        remote: Location,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = self
            .edits
            .iter()
            .find(|edit| edit.id == id && edit.belongs_to(&self.initial))
        else {
            return;
        };
        let Some(revision) = edit.changed() else {
            return;
        };
        let local = Location::Local(edit.local.clone());
        let directory = edit.directory.clone();
        let Some(progress) = self.begin_transfer(cx) else {
            return;
        };
        self.work(
            self.text(tr!("sftp_copying")),
            async move {
                let version = remote
                    .upload_working_copy_as(&local, revision.digest, &progress.cancel, |update| {
                        progress.report(update)
                    })
                    .await
                    .map_err(message)?;
                drop(directory);
                Ok((remote, version))
            },
            move |pane, (remote, version), window, cx| {
                if let Some(edit) = pane.edits.iter_mut().find(|edit| edit.id == id) {
                    edit.name = remote.file_name();
                    edit.remote = remote;
                    edit.baseline = version;
                }
                pane.refresh(window, cx);
            },
            window,
            cx,
        );
    }

    pub(super) fn close_edit(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.edits.iter().find(|edit| edit.id == id) else {
            return;
        };
        if edit.has_local_changes() {
            self.confirm_discard_copy(id, window, cx);
            return;
        }
        let check = edit.check();
        self.work(
            self.text(tr!("sftp_working")),
            async move { Ok(CopyCheck::detects_changes(vec![check]).await) },
            move |pane, dirty, window, cx| {
                if dirty
                    || pane
                        .edits
                        .iter()
                        .any(|edit| edit.id == id && edit.has_local_changes())
                {
                    pane.confirm_discard_copy(id, window, cx);
                } else {
                    pane.edits.retain(|edit| edit.id != id);
                }
            },
            window,
            cx,
        );
    }

    fn confirm_discard_copy(&self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        confirm_action(
            window,
            cx,
            self.messages.clone(),
            Confirmation {
                title: self.text(tr!("sftp_discard_copy")),
                description: self.text(tr!("sftp_confirm_discard_copy")),
                action_id: "sftp-confirm-close-copy",
                destructive: true,
                action_label: self.text(tr!("sftp_discard")),
                enabled: self.busy.is_none(),
            },
            move |pane, _, cx| {
                pane.edits.retain(|edit| edit.id != id);
                cx.notify();
            },
        );
    }

    pub(crate) fn can_disconnect(&self, cx: &App) -> bool {
        self.busy.is_none() && !self.transfer.read(cx).is_active()
    }

    pub(crate) fn has_modified_copies(&self) -> bool {
        self.edits.iter().any(WorkingCopy::has_local_changes)
    }

    pub(crate) fn copy_checks(&self) -> impl Iterator<Item = CopyCheck> + '_ {
        self.edits.iter().map(WorkingCopy::check)
    }
}

fn safe_default_open(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "txt"
            | "log"
            | "md"
            | "csv"
            | "json"
            | "yaml"
            | "yml"
            | "toml"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "bmp"
            | "tiff"
            | "pdf"
            | "docx"
            | "xlsx"
            | "pptx"
            | "odt"
            | "ods"
            | "odp"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn closing_a_watched_copy_releases_its_working_directory() {
        use std::time::Duration;
        use tokio::time::{sleep, timeout};

        let directory = WorkingDirectory::create().await.unwrap();
        let root = directory.path().to_owned();
        let path = root.join("working-copy.txt");
        tokio::fs::write(&path, "working copy").await.unwrap();
        let (sender, mut receiver) = watch::channel(WatchState::Scanning);
        let watcher = tokio::spawn(working_file::observe(path, sender, directory.clone()));
        timeout(Duration::from_secs(5), receiver.changed())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(*receiver.borrow(), WatchState::Readable(_)));
        drop(directory);
        drop(receiver);
        timeout(Duration::from_secs(5), async {
            watcher.await.unwrap();
            loop {
                match tokio::fs::try_exists(&root).await {
                    Ok(false) => break,
                    Ok(true) => {}
                    // Windows can briefly deny access while deletion is pending.
                    Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {}
                    Err(error) => panic!("could not check the working directory: {error}"),
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_missing_working_copy_is_treated_as_possibly_modified() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("working-copy.txt");
        let clean = Revision {
            digest: [0; 32],
            size: Some(0),
            modified: None,
        };
        assert!(
            CopyCheck::detects_changes(vec![CopyCheck {
                path,
                revision: Some(clean)
            }])
            .await
        );
    }

    #[test]
    fn remote_files_require_a_known_document_extension_for_default_open() {
        assert!(safe_default_open(Path::new("report.PDF")));
        for name in [
            "report.pdf.exe",
            "shortcut.url",
            "script.command",
            "app.desktop",
            "README",
        ] {
            assert!(!safe_default_open(Path::new(name)));
        }
    }
}
