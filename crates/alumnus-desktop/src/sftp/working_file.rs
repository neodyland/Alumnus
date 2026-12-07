use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime},
};

use alumnus_client_core::ssh::sftp::{Kind, Location};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};
use tokio::{
    sync::{mpsc, watch},
    time::sleep,
};
use tokio_util::sync::CancellationToken;

use super::file_edit::WorkingDirectory;

const SETTLE: Duration = Duration::from_millis(200);
const RESCAN_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Revision {
    pub digest: [u8; 32],
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum WatchState {
    Scanning,
    Readable(Revision),
    Unreadable,
    TooLarge,
}

fn publish(revisions: &watch::Sender<WatchState>, state: WatchState) {
    revisions.send_if_modified(|current| {
        let changed = *current != state;
        *current = state;
        changed
    });
}

pub(super) async fn observe(
    path: PathBuf,
    revisions: watch::Sender<WatchState>,
    directory: Arc<WorkingDirectory>,
) {
    let cancel = CancellationToken::new();
    let (changes, mut changed) = mpsc::channel(1);
    let watching_directory = directory.clone();
    let parent = path.parent().map(|parent| parent.to_path_buf());
    let watcher = tokio::task::spawn_blocking(move || {
        parent.and_then(|path| {
            let watcher = start_watch(&path, changes)?;
            Some(DirectoryWatch {
                watcher,
                path,
                _directory: watching_directory,
            })
        })
    })
    .await
    .ok()
    .flatten();
    let location = Location::Local(path);
    let mut last_metadata = None;
    let mut rescan = true;
    loop {
        let metadata = location
            .metadata()
            .await
            .ok()
            .filter(|meta| meta.kind == Kind::File);
        if let Some(metadata) = metadata {
            if rescan || last_metadata != Some(metadata) {
                last_metadata = None;
                let digest = location.digest(&cancel);
                tokio::pin!(digest);
                let digest = tokio::select! {
                    _ = revisions.closed() => {
                        cancel.cancel();
                        let _ = digest.await;
                        break;
                    }
                    result = &mut digest => result,
                };
                match digest {
                    Ok(digest)
                        if location
                            .metadata()
                            .await
                            .is_ok_and(|current| current == metadata) =>
                    {
                        last_metadata = Some(metadata);
                        publish(
                            &revisions,
                            WatchState::Readable(Revision {
                                digest,
                                size: metadata.size,
                                modified: metadata.modified,
                            }),
                        );
                    }
                    Ok(_) => {
                        publish(&revisions, WatchState::Scanning);
                        tokio::select! {
                            _ = revisions.closed() => break,
                            _ = sleep(SETTLE) => {}
                        }
                        rescan = true;
                        continue;
                    }
                    Err(alumnus_client_core::ssh::sftp::Error::SizeLimit) => {
                        publish(&revisions, WatchState::TooLarge)
                    }
                    _ => publish(&revisions, WatchState::Unreadable),
                }
            }
        } else {
            last_metadata = None;
            publish(&revisions, WatchState::Unreadable);
        }
        rescan = tokio::select! {
            _ = revisions.closed() => break,
            _ = sleep(RESCAN_INTERVAL) => false,
            Some(()) = changed.recv() => {
                publish(&revisions, WatchState::Scanning);
                // External editors can replace the original with a temporary file in several steps.
                sleep(SETTLE).await;
                let _ = changed.try_recv();
                true
            }
        };
    }
    let _ = tokio::task::spawn_blocking(move || drop(watcher)).await;
    drop(directory);
}

struct DirectoryWatch {
    watcher: RecommendedWatcher,
    path: PathBuf,
    _directory: Arc<WorkingDirectory>,
}

impl Drop for DirectoryWatch {
    fn drop(&mut self) {
        // On Windows Drop only requests shutdown, while unwatch waits for the handle.
        let _ = self.watcher.unwatch(&self.path);
    }
}

fn start_watch(
    directory: &std::path::Path,
    changes: mpsc::Sender<()>,
) -> Option<RecommendedWatcher> {
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        let relevant = event.map_or(true, |event| {
            event.need_rescan() || !matches!(event.kind, EventKind::Access(_))
        });
        if relevant {
            let _ = changes.try_send(());
        }
    })
    .ok()?;
    // Watch the directory so a safe-save rename keeps being observed.
    watcher.watch(directory, RecursiveMode::NonRecursive).ok()?;
    Some(watcher)
}
