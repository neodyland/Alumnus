use std::{
    ffi::{OsStr, OsString},
    io,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

use russh_sftp::{
    client::error::Error as SftpError,
    protocol::{FileAttributes, OpenFlags, StatusCode},
};
use tokio::{
    fs,
    io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _},
};
use tokio_util::sync::CancellationToken;

use super::sftp_wire::{Connection, MAX_DIRECTORY_ENTRIES, RemoteFile};

pub use super::sftp_transfer::{CopyConflict, CopyReport, FileVersion, MAX_WORKING_COPY_BYTES};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Local(#[from] io::Error),
    #[error(transparent)]
    Remote(#[from] SftpError),
    #[error("The file name cannot be used at this destination.")]
    InvalidName,
    #[error("An item with that name already exists.")]
    Exists,
    #[error("A folder cannot be copied into itself.")]
    SameTree,
    #[error("This operation requires a regular file or folder.")]
    UnsupportedKind,
    #[error("The directory nesting limit was reached.")]
    Depth,
    #[error("The file transfer exceeds the supported size.")]
    SizeLimit,
    #[error("The file operation exceeds the supported number of entries.")]
    EntryLimit,
    #[error("The remote file changed since it was opened.")]
    Modified,
    #[error("The local file changed during upload. Confirm the latest changes and try again.")]
    LocalModified,
    #[error("The SFTP server does not support replacing files atomically.")]
    NoAtomicReplace,
    #[error(
        "The SFTP server does not support changing directory permissions without following links."
    )]
    NoSafeDirectoryChmod,
    #[error("Transfer discarded.")]
    Cancelled,
    #[error("{transfer} Could not remove the incomplete file: {cleanup}")]
    Cleanup {
        transfer: Box<Error>,
        cleanup: Box<Error>,
    },
}

impl Error {
    pub(super) fn not_found(&self) -> bool {
        match self {
            Self::Local(err) => err.kind() == io::ErrorKind::NotFound,
            Self::Remote(SftpError::Status(status)) => status.status_code == StatusCode::NoSuchFile,
            _ => false,
        }
    }
}

pub struct Remote {
    pub(super) wire: Connection,
    host_fingerprint: String,
}

impl Remote {
    pub(super) async fn connect(
        stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
        host_fingerprint: String,
    ) -> Result<Self, Error> {
        Ok(Self {
            wire: Connection::open(stream).await?,
            host_fingerprint,
        })
    }
}

#[derive(Clone)]
pub enum Location {
    Local(PathBuf),
    Remote(Arc<Remote>, String),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Directory,
    Link,
    File,
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Metadata {
    pub kind: Kind,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
    pub mode: Option<u32>,
    pub hidden: bool,
}

#[derive(Clone)]
pub struct Entry {
    pub name: OsString,
    pub metadata: Metadata,
}

pub struct Progress {
    pub name: OsString,
    pub copied: u64,
    pub total: Option<u64>,
}

pub struct Permissions {
    pub mode: u32,
    pub user: Option<String>,
    pub group: Option<String>,
}

pub(super) enum FileIo {
    Local(fs::File),
    Remote(RemoteFile),
}

impl FileIo {
    pub(super) async fn read(&mut self, buffer: &mut [u8]) -> Result<usize, Error> {
        match self {
            Self::Local(file) => Ok(file.read(buffer).await?),
            Self::Remote(file) => file.read(buffer).await,
        }
    }

    pub(super) async fn write(&mut self, buffer: &[u8]) -> Result<(), Error> {
        match self {
            Self::Local(file) => Ok(file.write_all(buffer).await?),
            Self::Remote(file) => file.write(buffer).await,
        }
    }

    pub(super) async fn finish(&mut self) -> Result<(), Error> {
        match self {
            Self::Local(file) => Ok(file.flush().await?),
            Self::Remote(file) => file.close().await,
        }
    }
}

impl Location {
    pub fn display(&self) -> String {
        match self {
            Self::Local(path) => path.to_string_lossy().into_owned(),
            Self::Remote(_, path) => path.clone(),
        }
    }

    pub fn is_remote(&self) -> bool {
        matches!(self, Self::Remote(..))
    }

    pub fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Local(a), Self::Local(b)) => a == b,
            (Self::Remote(a, x), Self::Remote(b, y)) => Arc::ptr_eq(a, b) && x == y,
            _ => false,
        }
    }

    pub fn same_remote(&self, other: &Self) -> bool {
        matches!((self, other), (Self::Remote(a, _), Self::Remote(b, _)) if Arc::ptr_eq(a, b))
    }

    pub(super) fn same_directory_for_copy(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Remote(a, path), Self::Remote(b, other_path)) => {
                a.host_fingerprint == b.host_fingerprint && path == other_path
            }
            _ => self.same(other),
        }
    }

    pub fn parent(&self) -> Option<Self> {
        match self {
            Self::Local(path) => Some(Self::Local(path.parent()?.to_path_buf())),
            Self::Remote(client, path) => {
                let (parent, _) = path.trim_end_matches('/').rsplit_once('/')?;
                Some(Self::Remote(
                    client.clone(),
                    if parent.is_empty() { "/" } else { parent }.into(),
                ))
            }
        }
    }

    pub fn resolve(&self, input: &str) -> Self {
        match self {
            Self::Local(path) => Self::Local(path.join(input)),
            Self::Remote(client, path) => Self::Remote(
                client.clone(),
                if input.starts_with('/') {
                    input.into()
                } else {
                    format!("{}/{input}", path.trim_end_matches('/'))
                },
            ),
        }
    }

    pub fn child(&self, name: &OsStr) -> Result<Self, Error> {
        match self {
            Self::Local(path) => {
                let mut parts = Path::new(name).components();
                if !matches!((parts.next(), parts.next()), (Some(Component::Normal(part)), None) if part == name)
                    || cfg!(windows) && !valid_windows_name(name)
                {
                    return Err(Error::InvalidName);
                }
                Ok(Self::Local(path.join(name)))
            }
            Self::Remote(client, path) => {
                let name = name
                    .to_str()
                    .filter(|name| valid_remote_name(name))
                    .ok_or(Error::InvalidName)?;
                Ok(Self::Remote(
                    client.clone(),
                    format!("{}/{name}", path.trim_end_matches('/')),
                ))
            }
        }
    }

    pub fn download_child(&self, name: &OsStr) -> Result<Self, Error> {
        if !self.is_remote()
            && name.to_str().is_some_and(|name| name.chars().any(|ch| {
                ch.is_control() || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            }))
        {
            return Err(Error::InvalidName);
        }
        self.child(name)
    }

    pub async fn canonical(&self) -> Result<Self, Error> {
        match self {
            Self::Local(path) => {
                let path = fs::canonicalize(path).await?;
                #[cfg(windows)]
                let path = {
                    let value = path.to_str();
                    if let Some(unc) = value.and_then(|path| path.strip_prefix(r"\\?\UNC\")) {
                        PathBuf::from(format!(r"\\{unc}"))
                    } else if let Some(drive) = value
                        .and_then(|path| path.strip_prefix(r"\\?\"))
                        .filter(|path| path.as_bytes().get(1) == Some(&b':'))
                    {
                        PathBuf::from(drive)
                    } else {
                        path
                    }
                };
                Ok(Self::Local(path))
            }
            Self::Remote(client, path) => {
                let path = client
                    .wire
                    .session
                    .realpath(path.as_str())
                    .await?
                    .files
                    .into_iter()
                    .next()
                    .ok_or(Error::InvalidName)?
                    .filename;
                Ok(Self::Remote(client.clone(), path))
            }
        }
    }

    pub async fn list(&self) -> Result<Vec<Entry>, Error> {
        let mut entries = Vec::new();
        match self {
            Self::Local(path) => {
                let mut directory = fs::read_dir(path).await?;
                let mut count = 0;
                while let Some(item) = directory.next_entry().await? {
                    count += 1;
                    if count > MAX_DIRECTORY_ENTRIES {
                        return Err(Error::EntryLimit);
                    }
                    if let Ok(metadata) = fs::symlink_metadata(item.path()).await {
                        let name = item.file_name();
                        let mut metadata = local_metadata(&metadata);
                        metadata.hidden |= name.to_string_lossy().starts_with('.');
                        entries.push(Entry { name, metadata });
                    }
                }
            }
            Self::Remote(client, path) => {
                entries = client.wire.entries(path).await?;
            }
        }
        entries.sort_unstable_by(|a, b| {
            a.metadata
                .kind
                .cmp(&b.metadata.kind)
                .then_with(|| {
                    a.name
                        .to_string_lossy()
                        .to_lowercase()
                        .cmp(&b.name.to_string_lossy().to_lowercase())
                })
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok(entries)
    }

    pub async fn metadata(&self) -> Result<Metadata, Error> {
        Ok(match self {
            Self::Local(path) => local_metadata(&fs::symlink_metadata(path).await?),
            Self::Remote(client, path) => {
                remote_metadata(&client.wire.session.lstat(path.as_str()).await?.attrs)
            }
        })
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    async fn absent(&self) -> Result<(), Error> {
        match self.metadata().await {
            Ok(_) => Err(Error::Exists),
            Err(error) if error.not_found() => Ok(()),
            Err(error) => Err(error),
        }
    }

    pub async fn mkdir(&self) -> Result<(), Error> {
        match self {
            Self::Local(path) => fs::create_dir(path).await?,
            Self::Remote(client, path) => {
                client
                    .wire
                    .session
                    .mkdir(path.as_str(), FileAttributes::empty())
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn rename(&self, destination: &Self) -> Result<(), Error> {
        if self.same(destination) {
            return Ok(());
        }
        match (self, destination) {
            (Self::Local(_from), Self::Local(_to)) => {
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                super::sftp_local::rename(_from.clone(), _to.clone()).await?;
                #[cfg(windows)]
                super::sftp_windows::rename(_from.clone(), _to.clone()).await?;
                #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
                {
                    destination.absent().await?;
                    fs::rename(_from, _to).await?;
                }
            }
            (Self::Remote(client, from), Self::Remote(other, to)) if Arc::ptr_eq(client, other) => {
                client
                    .wire
                    .session
                    .rename(from.as_str(), to.as_str())
                    .await?;
            }
            _ => return Err(Error::InvalidName),
        }
        Ok(())
    }

    pub async fn chmod(&self, mode: u32) -> Result<(), Error> {
        let kind = self.metadata().await?.kind;
        if !matches!(kind, Kind::Directory | Kind::File) {
            return Err(Error::UnsupportedKind);
        }
        match self {
            Self::Remote(client, path) => client.wire.chmod(path, mode).await?,
            #[cfg(unix)]
            Self::Local(path) => super::sftp_local::chmod(path.clone(), mode).await?,
            #[cfg(not(unix))]
            Self::Local(_) => return Err(Error::UnsupportedKind),
        }
        Ok(())
    }

    pub async fn permissions(&self) -> Result<Permissions, Error> {
        match self {
            Self::Remote(client, path) => {
                let attrs = client.wire.session.lstat(path.as_str()).await?.attrs;
                if !matches!(remote_metadata(&attrs).kind, Kind::Directory | Kind::File) {
                    return Err(Error::UnsupportedKind);
                }
                Ok(Permissions {
                    mode: attrs.permissions.ok_or(Error::UnsupportedKind)? & 0o7777,
                    user: attrs.user.or_else(|| attrs.uid.map(|uid| uid.to_string())),
                    group: attrs.group.or_else(|| attrs.gid.map(|gid| gid.to_string())),
                })
            }
            #[cfg(unix)]
            Self::Local(path) => {
                use std::os::unix::fs::MetadataExt as _;
                let metadata = fs::symlink_metadata(path).await?;
                if !matches!(local_metadata(&metadata).kind, Kind::Directory | Kind::File) {
                    return Err(Error::UnsupportedKind);
                }
                Ok(Permissions {
                    mode: metadata.mode() & 0o7777,
                    user: Some(metadata.uid().to_string()),
                    group: Some(metadata.gid().to_string()),
                })
            }
            #[cfg(not(unix))]
            Self::Local(_) => Err(Error::UnsupportedKind),
        }
    }

    async fn unlink(&self, directory: bool) -> Result<(), Error> {
        match (self, directory) {
            (Self::Local(path), true) => fs::remove_dir(path).await?,
            (Self::Local(path), false) => {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::FileTypeExt as _;
                    if fs::symlink_metadata(path)
                        .await?
                        .file_type()
                        .is_symlink_dir()
                    {
                        return Ok(fs::remove_dir(path).await?);
                    }
                }
                fs::remove_file(path).await?;
            }
            (Self::Remote(client, path), true) => {
                client.wire.session.rmdir(path.as_str()).await?;
            }
            (Self::Remote(client, path), false) => {
                client.wire.session.remove(path.as_str()).await?;
            }
        }
        Ok(())
    }

    pub async fn delete(&self, cancel: &CancellationToken) -> Result<(), Error> {
        let mut work = vec![(self.clone(), 0, false)];
        let mut queued = 1;
        while let Some((path, depth, listed)) = work.pop() {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            if depth > 128 {
                return Err(Error::Depth);
            }
            let kind = path.metadata().await?.kind;
            if kind == Kind::Directory && !listed {
                let entries = tokio::select! {
                    _ = cancel.cancelled() => return Err(Error::Cancelled),
                    entries = path.list() => entries?,
                };
                queued += entries.len();
                if queued > super::sftp_transfer::MAX_TRANSFER_ENTRIES {
                    return Err(Error::EntryLimit);
                }
                work.push((path.clone(), depth, true));
                for entry in entries {
                    work.push((path.child(&entry.name)?, depth + 1, false));
                }
            } else {
                path.unlink(listed && kind == Kind::Directory).await?;
            }
        }
        Ok(())
    }

    pub(super) async fn reader(&self) -> Result<FileIo, Error> {
        Ok(match self {
            Self::Local(path) => FileIo::Local(fs::File::open(path).await?),
            Self::Remote(client, path) => FileIo::Remote(
                client
                    .wire
                    .file(path, OpenFlags::READ, FileAttributes::empty())
                    .await?,
            ),
        })
    }

    pub(super) async fn exclusive_writer(
        &self,
        private: bool,
        _download: bool,
    ) -> Result<FileIo, Error> {
        Ok(match self {
            Self::Local(path) => {
                let mut options = fs::OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                if private {
                    options.mode(0o600);
                }
                let file = options.open(path).await?;
                #[cfg(windows)]
                if _download {
                    let mut zone = path.as_os_str().to_owned();
                    zone.push(":Zone.Identifier");
                    if let Err(error) =
                        fs::write(PathBuf::from(zone), b"[ZoneTransfer]\r\nZoneId=3\r\n").await
                    {
                        drop(file);
                        return self.cleanup_incomplete(Err(error.into())).await;
                    }
                }
                FileIo::Local(file)
            }
            Self::Remote(client, path) => FileIo::Remote(
                client
                    .wire
                    .file(
                        path,
                        OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                        FileAttributes {
                            permissions: private.then_some(0o600),
                            ..FileAttributes::empty()
                        },
                    )
                    .await?,
            ),
        })
    }

    pub(super) async fn cleanup_incomplete<T>(&self, result: Result<T, Error>) -> Result<T, Error> {
        if let Err(transfer) = result {
            match self.unlink(false).await {
                Ok(()) => Err(transfer),
                Err(cleanup) if cleanup.not_found() => Err(transfer),
                Err(cleanup) => Err(Error::Cleanup {
                    transfer: Box::new(transfer),
                    cleanup: Box::new(cleanup),
                }),
            }
        } else {
            result
        }
    }
}

pub(super) fn valid_remote_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\0'])
}

fn valid_windows_name(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !name.ends_with(['.', ' '])
        && !name.chars().any(|ch| ch.is_ascii_control())
        && !name.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*', '\0'])
        && !matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        && !stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|suffix| {
                matches!(
                    suffix,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
}

fn local_metadata(metadata: &std::fs::Metadata) -> Metadata {
    #[cfg(windows)]
    let (link, hidden) = {
        use std::os::windows::fs::MetadataExt as _;
        let attributes = metadata.file_attributes();
        (
            metadata.is_symlink() || attributes & 0x400 != 0 && metadata.is_dir(),
            attributes & 0x2 != 0,
        )
    };
    #[cfg(not(windows))]
    let (link, hidden) = (metadata.is_symlink(), false);
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt as _;
        Some(metadata.permissions().mode())
    };
    #[cfg(not(unix))]
    let mode = None;
    let kind = if link {
        Kind::Link
    } else if metadata.is_dir() {
        Kind::Directory
    } else if metadata.is_file() {
        Kind::File
    } else {
        Kind::Other
    };
    Metadata {
        kind,
        size: (kind != Kind::Directory).then_some(metadata.len()),
        modified: metadata.modified().ok(),
        mode,
        hidden,
    }
}

pub(super) fn remote_metadata(metadata: &FileAttributes) -> Metadata {
    let ty = metadata.file_type();
    let kind = if ty.is_dir() {
        Kind::Directory
    } else if ty.is_symlink() {
        Kind::Link
    } else if ty.is_file() {
        Kind::File
    } else {
        Kind::Other
    };
    Metadata {
        kind,
        size: if kind == Kind::Directory {
            None
        } else {
            metadata.size
        },
        modified: metadata.modified().ok(),
        mode: metadata.permissions,
        hidden: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancelled_delete_preserves_the_directory_and_its_files() {
        let fixture = tempfile::tempdir().unwrap();
        let directory = fixture.path().join("files");
        fs::create_dir(&directory).await.unwrap();
        fs::write(directory.join("report.txt"), "report")
            .await
            .unwrap();
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(matches!(
            Location::Local(directory.clone()).delete(&cancel).await,
            Err(Error::Cancelled)
        ));
        assert_eq!(
            fs::read(directory.join("report.txt")).await.unwrap(),
            b"report"
        );
    }

    #[test]
    fn remote_download_names_cannot_hide_the_extension_with_direction_controls() {
        let destination = Location::Local(PathBuf::from("downloads"));
        assert!(matches!(
            destination.download_child(OsStr::new("report\u{202e}txt.exe")),
            Err(Error::InvalidName)
        ));
        assert!(destination.download_child(OsStr::new("報告.pdf")).is_ok());
    }

    #[tokio::test]
    async fn cancelled_copy_removes_partial_file_and_preserves_source() {
        let directory = tempfile::tempdir().unwrap();
        let source_path = directory.path().join("source");
        let destination_path = directory.path().join("destination");
        let contents = vec![0x4a; 128 * 1024];
        fs::write(&source_path, &contents).await.unwrap();
        let cancel = CancellationToken::new();

        let result = Location::Local(source_path.clone())
            .copy_with_progress(
                &Location::Local(destination_path.clone()),
                &cancel,
                |state| {
                    if state.copied > 0 {
                        cancel.cancel();
                    }
                },
            )
            .await;

        assert!(matches!(result, Err(Error::Cancelled)));
        assert!(!destination_path.exists());
        assert_eq!(fs::read(source_path).await.unwrap(), contents);
    }

    #[tokio::test]
    async fn copy_preserves_an_existing_destination() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        let destination = directory.path().join("destination");
        fs::write(&source, b"source").await.unwrap();
        fs::write(&destination, b"original").await.unwrap();

        assert!(
            Location::Local(source)
                .copy_to(&Location::Local(destination.clone()))
                .await
                .is_err()
        );
        assert_eq!(fs::read(destination).await.unwrap(), b"original");
    }

    #[tokio::test]
    async fn explicit_merge_replaces_matching_files_and_keeps_other_files() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        let destination = directory.path().join("destination");
        fs::create_dir(&source).await.unwrap();
        fs::create_dir(&destination).await.unwrap();
        fs::write(source.join("shared"), b"new").await.unwrap();
        fs::write(destination.join("shared"), b"old").await.unwrap();
        fs::write(destination.join("existing"), b"keep")
            .await
            .unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("shared", source.join("alias")).unwrap();

        let result = Location::Local(source)
            .copy_tree(
                &Location::Local(destination.clone()),
                CopyConflict::Replace,
                &CancellationToken::new(),
                |_| {},
            )
            .await
            .unwrap();

        assert_eq!(fs::read(destination.join("shared")).await.unwrap(), b"new");
        assert_eq!(
            fs::read(destination.join("existing")).await.unwrap(),
            b"keep"
        );
        assert!(!destination.join("alias").exists());
        assert_eq!(result.skipped_links, usize::from(cfg!(unix)));
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[tokio::test]
    async fn rename_refuses_to_replace_an_existing_file() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        let destination = directory.path().join("destination");
        fs::write(&source, b"source").await.unwrap();
        fs::write(&destination, b"original").await.unwrap();

        let result = Location::Local(source.clone())
            .rename(&Location::Local(destination.clone()))
            .await;

        assert!(matches!(result, Err(Error::Exists)));
        assert_eq!(fs::read(source).await.unwrap(), b"source");
        assert_eq!(fs::read(destination).await.unwrap(), b"original");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn download_writer_applies_mark_of_the_web_before_writing() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("download.txt");
        let location = Location::Local(path.clone());

        let mut writer = location.exclusive_writer(true, true).await.unwrap();
        writer.finish().await.unwrap();
        drop(writer);

        let mut zone = path.into_os_string();
        zone.push(":Zone.Identifier");
        assert_eq!(
            fs::read(PathBuf::from(zone)).await.unwrap(),
            b"[ZoneTransfer]\r\nZoneId=3\r\n"
        );
    }
}
