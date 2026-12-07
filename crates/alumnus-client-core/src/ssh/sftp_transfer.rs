use std::{
    ffi::{OsStr, OsString},
    io::Read as _,
    path::Path,
    sync::Arc,
};

use tokio::fs;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::sftp::{Error, Kind, Location, Metadata, Progress};

pub const MAX_WORKING_COPY_BYTES: u64 = 128 * 1024 * 1024;
const MAX_TRANSFER_BYTES: u64 = 64 * 1024 * 1024 * 1024;
pub(super) const MAX_TRANSFER_ENTRIES: usize = 100_000;

fn digest_local(path: &Path, cancel: &CancellationToken) -> Result<[u8; 32], Error> {
    let mut file = std::fs::File::open(path)?;
    let mut digest = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA256);
    let mut buffer = vec![0; 64 * 1024];
    let mut remaining = MAX_WORKING_COPY_BYTES;
    loop {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let count = file.read(&mut buffer)?;
        if count == 0 {
            return Ok(digest.finish().as_ref().try_into().expect("SHA-256 output"));
        }
        remaining = remaining
            .checked_sub(count as u64)
            .ok_or(Error::SizeLimit)?;
        digest.update(&buffer[..count]);
    }
}

#[derive(Clone, Copy, Default)]
pub enum CopyConflict {
    #[default]
    Preserve,
    Replace,
}

#[derive(Default)]
pub struct CopyReport {
    pub skipped_links: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FileVersion {
    metadata: Metadata,
    digest: [u8; 32],
}

impl FileVersion {
    pub fn digest(self) -> [u8; 32] {
        self.digest
    }
}

impl Location {
    async fn copy_file(
        &self,
        destination: &Self,
        total: Option<u64>,
        cancel: &CancellationToken,
        progress: &mut impl FnMut(Progress),
        remaining: &mut u64,
        private: bool,
    ) -> Result<[u8; 32], Error> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let name = self.file_name();
        let mut input = self.reader().await?;
        if total.is_some_and(|size| size > *remaining) {
            return Err(Error::SizeLimit);
        }
        let mut output = destination
            .exclusive_writer(
                private || self.is_remote() && !destination.is_remote(),
                self.is_remote(),
            )
            .await?;
        progress(Progress {
            name: name.clone(),
            copied: 0,
            total,
        });
        let copy = async {
            let mut digest = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA256);
            let mut buffer = vec![0; 64 * 1024];
            let mut copied = 0;
            loop {
                if cancel.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                let count = input.read(&mut buffer).await?;
                if count == 0 {
                    break;
                }
                *remaining = remaining
                    .checked_sub(count as u64)
                    .ok_or(Error::SizeLimit)?;
                output.write(&buffer[..count]).await?;
                digest.update(&buffer[..count]);
                copied += count as u64;
                progress(Progress {
                    name: name.clone(),
                    copied,
                    total,
                });
            }
            output.finish().await?;
            Ok::<_, Error>(digest.finish().as_ref().try_into().expect("SHA-256 output"))
        };
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = copy => result,
        };
        if result.is_err() {
            // Windows SFTP servers may refuse to unlink a file with an open handle.
            let _ = output.finish().await;
        }
        drop(output);
        destination.cleanup_incomplete(result).await
    }

    pub async fn copy_to(&self, destination: &Self) -> Result<(), Error> {
        self.copy_with_progress(destination, &CancellationToken::new(), |_| {})
            .await
    }

    pub async fn copy_with_progress(
        &self,
        destination: &Self,
        cancel: &CancellationToken,
        progress: impl FnMut(Progress),
    ) -> Result<(), Error> {
        self.copy_tree(destination, CopyConflict::Preserve, cancel, progress)
            .await
            .map(|_| ())
    }

    pub async fn copy_tree(
        &self,
        destination: &Self,
        conflicts: CopyConflict,
        cancel: &CancellationToken,
        mut progress: impl FnMut(Progress),
    ) -> Result<CopyReport, Error> {
        let kind = self.metadata().await?.kind;
        if self.same(destination) {
            return Err(Error::SameTree);
        }
        if kind == Kind::Directory {
            let parent = destination
                .parent()
                .ok_or(Error::InvalidName)?
                .canonical()
                .await?;
            let source = self.canonical().await?;
            let mut ancestor = Some(parent);
            while let Some(path) = ancestor {
                if path.same_directory_for_copy(&source) {
                    return Err(Error::SameTree);
                }
                ancestor = path.parent();
            }
        }
        let mut work = vec![(self.clone(), destination.clone(), 0)];
        let mut visited = 1;
        let mut remaining = MAX_TRANSFER_BYTES;
        let mut report = CopyReport::default();
        while let Some((source, destination, depth)) = work.pop() {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            if depth > 128 {
                return Err(Error::Depth);
            }
            let metadata = source.metadata().await?;
            match metadata.kind {
                Kind::Directory => {
                    let children = tokio::select! {
                        _ = cancel.cancelled() => return Err(Error::Cancelled),
                        children = source.list() => children?,
                    };
                    visited += children.len();
                    if visited > MAX_TRANSFER_ENTRIES {
                        return Err(Error::EntryLimit);
                    }
                    if !matches!(conflicts, CopyConflict::Replace)
                        || !destination
                            .metadata()
                            .await
                            .is_ok_and(|metadata| metadata.kind == Kind::Directory)
                    {
                        destination.mkdir().await?;
                    }
                    for entry in children.into_iter().rev() {
                        work.push((
                            source.child(&entry.name)?,
                            if source.is_remote() {
                                destination.download_child(&entry.name)?
                            } else {
                                destination.child(&entry.name)?
                            },
                            depth + 1,
                        ));
                    }
                }
                Kind::File => {
                    let existing = match conflicts {
                        CopyConflict::Preserve => None,
                        CopyConflict::Replace => match destination.metadata().await {
                            Ok(metadata) if metadata.kind == Kind::File => Some(metadata),
                            Ok(_) => return Err(Error::Exists),
                            Err(error) if error.not_found() => None,
                            Err(error) => return Err(error),
                        },
                    };
                    let staged = if let Some(existing) = existing {
                        if matches!(&destination, Self::Remote(client, _) if !client.wire.posix_rename)
                        {
                            return Err(Error::NoAtomicReplace);
                        }
                        let temporary = destination.temporary_sibling()?;
                        Some((temporary, existing))
                    } else {
                        None
                    };
                    let output = staged
                        .as_ref()
                        .map_or(&destination, |(temporary, _)| temporary);
                    source
                        .copy_file(
                            output,
                            metadata.size,
                            cancel,
                            &mut progress,
                            &mut remaining,
                            staged.is_some(),
                        )
                        .await?;
                    if let Some((temporary, existing)) = staged {
                        let replaced = async {
                            if cancel.is_cancelled() {
                                return Err(Error::Cancelled);
                            }
                            if destination.metadata().await? != existing {
                                return Err(Error::Modified);
                            }
                            if let Some(mode) = existing.mode {
                                temporary.chmod(mode & 0o777).await?;
                            }
                            temporary.commit_replace(&destination).await
                        }
                        .await;
                        temporary.cleanup_incomplete(replaced).await?;
                    }
                }
                Kind::Link if depth != 0 => report.skipped_links += 1,
                _ => return Err(Error::UnsupportedKind),
            }
        }
        Ok(report)
    }

    fn temporary_sibling(&self) -> Result<Self, Error> {
        self.parent()
            .ok_or(Error::InvalidName)?
            .child(OsStr::new(&format!(".alumnus-{}.tmp", Uuid::new_v4())))
    }

    async fn commit_replace(&self, destination: &Self) -> Result<(), Error> {
        match (self, destination) {
            (Self::Local(from), Self::Local(to)) => fs::rename(from, to).await?,
            (Self::Remote(client, from), Self::Remote(other, to))
                if Arc::ptr_eq(client, other) && client.wire.posix_rename =>
            {
                client
                    .wire
                    .session
                    .posix_rename(from.as_str(), to.as_str())
                    .await?;
            }
            _ => return Err(Error::NoAtomicReplace),
        }
        Ok(())
    }

    pub async fn download_working_copy(
        &self,
        destination: &Self,
        metadata: Metadata,
        cancel: &CancellationToken,
        mut progress: impl FnMut(Progress),
    ) -> Result<FileVersion, Error> {
        if !self.is_remote() || destination.is_remote() || metadata.kind != Kind::File {
            return Err(Error::UnsupportedKind);
        }
        let mut remaining = MAX_WORKING_COPY_BYTES;
        let digest = self
            .copy_file(
                destination,
                metadata.size,
                cancel,
                &mut progress,
                &mut remaining,
                true,
            )
            .await?;
        Ok(Self::version(metadata, digest))
    }

    pub fn file_name(&self) -> OsString {
        match self {
            Self::Local(path) => path.file_name().unwrap_or(path.as_os_str()).to_owned(),
            Self::Remote(_, path) => path.rsplit('/').next().unwrap_or(path).into(),
        }
    }

    pub async fn digest(&self, cancel: &CancellationToken) -> Result<[u8; 32], Error> {
        let metadata = self.metadata().await?;
        if metadata.kind != Kind::File {
            return Err(Error::UnsupportedKind);
        }
        if metadata
            .size
            .is_some_and(|size| size > MAX_WORKING_COPY_BYTES)
        {
            return Err(Error::SizeLimit);
        }
        if let Self::Local(path) = self {
            let path = path.clone();
            let cancel = cancel.child_token();
            let _cancel_on_drop = cancel.clone().drop_guard();
            return tokio::task::spawn_blocking(move || digest_local(&path, &cancel))
                .await
                .map_err(std::io::Error::other)?;
        }
        let mut reader = self.reader().await?;
        let mut digest = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA256);
        let mut buffer = vec![0; 64 * 1024];
        let mut remaining = MAX_WORKING_COPY_BYTES;
        loop {
            let count = tokio::select! {
                _ = cancel.cancelled() => return Err(Error::Cancelled),
                count = reader.read(&mut buffer) => count?,
            };
            if count == 0 {
                break;
            }
            remaining = remaining
                .checked_sub(count as u64)
                .ok_or(Error::SizeLimit)?;
            digest.update(&buffer[..count]);
        }
        Ok(digest.finish().as_ref().try_into().expect("SHA-256 output"))
    }

    pub fn version(metadata: Metadata, digest: [u8; 32]) -> FileVersion {
        FileVersion { metadata, digest }
    }

    pub fn supports_atomic_replace(&self) -> bool {
        matches!(self, Self::Remote(client, _) if client.wire.posix_rename)
    }

    pub async fn upload_working_copy_as(
        &self,
        source: &Self,
        expected_digest: [u8; 32],
        cancel: &CancellationToken,
        mut progress: impl FnMut(Progress),
    ) -> Result<FileVersion, Error> {
        if !self.is_remote() || source.is_remote() {
            return Err(Error::UnsupportedKind);
        }
        match self.metadata().await {
            Ok(_) => return Err(Error::Exists),
            Err(error) if error.not_found() => {}
            Err(error) => return Err(error),
        }
        let metadata = source.metadata().await?;
        if metadata.kind != Kind::File {
            return Err(Error::UnsupportedKind);
        }
        let temp = self.temporary_sibling()?;
        let mut remaining = MAX_WORKING_COPY_BYTES;
        let digest = source
            .copy_file(
                &temp,
                metadata.size,
                cancel,
                &mut progress,
                &mut remaining,
                true,
            )
            .await?;
        let result = async {
            if digest != expected_digest {
                return Err(Error::LocalModified);
            }
            let version = Self::version(temp.metadata().await?, digest);
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            temp.rename(self).await?;
            Ok(version)
        }
        .await;
        temp.cleanup_incomplete(result).await
    }

    pub async fn replace_remote(
        &self,
        source: &Self,
        baseline: FileVersion,
        expected_digest: [u8; 32],
        cancel: &CancellationToken,
        mut progress: impl FnMut(Progress),
    ) -> Result<FileVersion, Error> {
        if !self.is_remote() {
            return Err(Error::UnsupportedKind);
        }
        if !self.supports_atomic_replace() {
            return Err(Error::NoAtomicReplace);
        }
        if self.metadata().await? != baseline.metadata {
            return Err(Error::Modified);
        }
        let temp = self.temporary_sibling()?;
        let metadata = source.metadata().await?;
        if metadata.kind != Kind::File {
            return Err(Error::UnsupportedKind);
        }
        let mut remaining = MAX_WORKING_COPY_BYTES;
        let digest = source
            .copy_file(
                &temp,
                metadata.size,
                cancel,
                &mut progress,
                &mut remaining,
                true,
            )
            .await?;
        let result = async {
            if digest != expected_digest {
                return Err(Error::LocalModified);
            }
            let current = self.digest(cancel).await?;
            if self.metadata().await? != baseline.metadata || current != baseline.digest {
                return Err(Error::Modified);
            }
            if let Some(mode) = baseline.metadata.mode {
                temp.chmod(mode & 0o777).await?;
            }
            let version = Self::version(temp.metadata().await?, digest);
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            temp.commit_replace(self).await?;
            Ok(version)
        }
        .await;
        temp.cleanup_incomplete(result).await
    }
}
