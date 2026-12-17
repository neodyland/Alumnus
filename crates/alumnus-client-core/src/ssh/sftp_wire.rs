use std::{
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context, Poll, ready},
};

use russh_sftp::{
    client::{RawSftpSession, error::Error as SftpError, rawsession::Limits},
    extensions,
    protocol::{FileAttributes, OpenFlags, Packet, SftpHandle, StatusCode},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::Mutex,
};

use super::sftp::{Entry, Error, remote_metadata, valid_remote_name};

pub(super) const MAX_DIRECTORY_ENTRIES: usize = 20_000;
const MAX_DIRECTORY_REPLY_BYTES: u64 = 8 * 1024 * 1024;
const MAX_DIRECTORY_PAGES: usize = 20_000;
const CHUNK_SIZE: u64 = 32 * 1024;
const LSETSTAT: &str = "lsetstat@openssh.com";
const SSH_FXP_NAME: u8 = 104;

// russh-sftp discards extended attributes when decoding SSH_FXP_NAME, so use
// the original packet size to cap the aggregate cost of a directory listing.
struct MeasuredStream<S> {
    stream: S,
    name_bytes: Arc<AtomicU64>,
    length: [u8; 4],
    length_read: usize,
    remaining: usize,
    payload_len: usize,
}

impl<S> MeasuredStream<S> {
    fn new(stream: S, name_bytes: Arc<AtomicU64>) -> Self {
        Self {
            stream,
            name_bytes,
            length: [0; 4],
            length_read: 0,
            remaining: 0,
            payload_len: 0,
        }
    }

    fn measure(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            if self.remaining == 0 {
                let count = bytes.len().min(self.length.len() - self.length_read);
                let end = self.length_read + count;
                self.length[self.length_read..end].copy_from_slice(&bytes[..count]);
                self.length_read = end;
                bytes = &bytes[count..];
                if end == self.length.len() {
                    self.payload_len = u32::from_be_bytes(self.length) as usize;
                    self.remaining = self.payload_len;
                    self.length_read = 0;
                }
                continue;
            }
            let count = bytes.len().min(self.remaining);
            if self.remaining == self.payload_len && bytes[0] == SSH_FXP_NAME {
                self.name_bytes
                    .fetch_add(self.payload_len as u64 + 4, Ordering::Relaxed);
            }
            self.remaining -= count;
            bytes = &bytes[count..];
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for MeasuredStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let start = buffer.filled().len();
        ready!(Pin::new(&mut self.stream).poll_read(cx, buffer))?;
        self.measure(&buffer.filled()[start..]);
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for MeasuredStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, bytes)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

pub(super) struct Connection {
    pub session: Arc<RawSftpSession>,
    name_bytes: Arc<AtomicU64>,
    listing: Mutex<()>,
    pub posix_rename: bool,
    lsetstat: bool,
    read_size: usize,
    write_size: usize,
}

impl Connection {
    pub(super) async fn open(
        stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    ) -> Result<Self, Error> {
        let name_bytes = Arc::new(AtomicU64::new(0));
        let mut session = RawSftpSession::new(MeasuredStream::new(stream, name_bytes.clone()));
        let version = session.init().await?;
        let has = |name| {
            version
                .extensions
                .get(name)
                .is_some_and(|value| value == "1")
        };
        let limits = if has(extensions::LIMITS) {
            Limits::from(session.limits().await?)
        } else {
            Limits::default()
        };
        session.set_limits(limits);
        let write_size = CHUNK_SIZE
            .min(limits.write_len.unwrap_or(CHUNK_SIZE))
            .min(
                limits
                    .packet_len
                    .map_or(CHUNK_SIZE, |limit| limit.saturating_sub(512)),
            )
            .max(1) as usize;
        Ok(Self {
            session: Arc::new(session),
            name_bytes,
            listing: Mutex::new(()),
            posix_rename: has(extensions::POSIX_RENAME),
            lsetstat: has(LSETSTAT),
            read_size: CHUNK_SIZE.min(limits.read_len.unwrap_or(CHUNK_SIZE)) as usize,
            write_size,
        })
    }

    pub(super) async fn entries(&self, path: &str) -> Result<Vec<Entry>, Error> {
        let _listing = self.listing.lock().await;
        let initial_bytes = self.name_bytes.load(Ordering::Relaxed);
        let opened = self.session.opendir(path).await?;
        let mut handle = Handle::new(self.session.clone(), opened.handle);
        let result = async {
            let mut entries = Vec::new();
            let mut count = 0;
            for _ in 0..MAX_DIRECTORY_PAGES {
                match self.session.readdir(handle.id()).await {
                    Ok(page) if !page.files.is_empty() => {
                        let reply_bytes = self
                            .name_bytes
                            .load(Ordering::Relaxed)
                            .wrapping_sub(initial_bytes);
                        count += page.files.len();
                        if count > MAX_DIRECTORY_ENTRIES || reply_bytes > MAX_DIRECTORY_REPLY_BYTES
                        {
                            return Err(Error::EntryLimit);
                        }
                        entries.extend(page.files.into_iter().filter_map(|file| {
                            if !valid_remote_name(&file.filename) {
                                return None;
                            }
                            let mut metadata = remote_metadata(&file.attrs);
                            metadata.hidden = file.filename.starts_with('.');
                            Some(Entry {
                                name: file.filename.into(),
                                metadata,
                            })
                        }));
                    }
                    Ok(_) => return Err(Error::EntryLimit),
                    Err(SftpError::Status(status)) if status.status_code == StatusCode::Eof => {
                        return Ok(entries);
                    }
                    Err(error) => return Err(error.into()),
                }
            }
            Err(Error::EntryLimit)
        }
        .await;
        let closed = handle.close().await;
        let entries = result?;
        closed?;
        Ok(entries)
    }

    pub(super) async fn file(
        &self,
        path: &str,
        flags: OpenFlags,
        attrs: FileAttributes,
    ) -> Result<RemoteFile, Error> {
        let opened = self.session.open(path, flags, attrs).await?;
        Ok(RemoteFile {
            handle: Handle::new(self.session.clone(), opened.handle),
            offset: 0,
            read_size: self.read_size,
            write_size: self.write_size,
        })
    }

    pub(super) async fn chmod(&self, path: &str, mode: u32) -> Result<(), Error> {
        const PERMISSIONS_ATTRIBUTE: u32 = 0x0000_0004;
        let mode = mode & 0o7777;
        let expected = self.session.lstat(path).await?.attrs;
        if !expected.is_regular() && !expected.is_dir() {
            return Err(Error::UnsupportedKind);
        }
        if self.lsetstat {
            let length = u32::try_from(path.len()).map_err(|_| Error::InvalidName)?;
            let mut request = Vec::with_capacity(path.len() + 12);
            request.extend(length.to_be_bytes());
            request.extend(path.as_bytes());
            request.extend(PERMISSIONS_ATTRIBUTE.to_be_bytes());
            request.extend(mode.to_be_bytes());
            return match self.session.extended(LSETSTAT, request).await? {
                Packet::Status(status) if status.status_code == StatusCode::Ok => Ok(()),
                Packet::Status(status) => Err(SftpError::Status(status).into()),
                _ => Err(SftpError::UnexpectedPacket.into()),
            };
        }
        let mut attrs = FileAttributes::empty();
        attrs.permissions = Some(mode);
        if expected.is_dir() {
            return Err(Error::NoSafeDirectoryChmod);
        }
        let mut file = self
            .file(path, OpenFlags::READ, FileAttributes::empty())
            .await?;
        let handle = file.handle.id();
        let result = async {
            let metadata = self.session.fstat(handle.clone()).await?.attrs;
            if !metadata.is_regular()
                || metadata.permissions != expected.permissions
                || metadata.uid != expected.uid
                || metadata.gid != expected.gid
                || metadata.size != expected.size
                || metadata.mtime != expected.mtime
            {
                return Err(Error::Modified);
            }
            self.session.fsetstat(handle, attrs).await?;
            Ok(())
        }
        .await;
        let closed = file.close().await;
        result.and(closed)
    }
}

struct Handle {
    session: Arc<RawSftpSession>,
    id: Option<SftpHandle>,
}

impl Handle {
    fn new(session: Arc<RawSftpSession>, id: SftpHandle) -> Self {
        Self {
            session,
            id: Some(id),
        }
    }

    fn id(&self) -> SftpHandle {
        self.id.as_ref().expect("an open handle").clone()
    }

    async fn close(&mut self) -> Result<(), Error> {
        if let Some(id) = self.id.take() {
            self.session.close(id).await?;
        }
        Ok(())
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if let Some(id) = self.id.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let session = self.session.clone();
            runtime.spawn(async move {
                let _ = session.close(id).await;
            });
        }
    }
}

pub(super) struct RemoteFile {
    handle: Handle,
    offset: u64,
    read_size: usize,
    write_size: usize,
}

impl RemoteFile {
    pub(super) fn seek(&mut self, offset: u64) {
        self.offset = offset;
    }

    pub(super) async fn read(&mut self, buffer: &mut [u8]) -> Result<usize, Error> {
        let len = buffer.len().min(self.read_size);
        let data = match self
            .handle
            .session
            .read(self.handle.id(), self.offset, len as u32)
            .await
        {
            Ok(packet) => packet.data,
            Err(SftpError::Status(status)) if status.status_code == StatusCode::Eof => {
                return Ok(0);
            }
            Err(error) => return Err(error.into()),
        };
        if data.len() > len || data.is_empty() {
            return Err(SftpError::UnexpectedBehavior("Invalid SFTP read response".into()).into());
        }
        buffer[..data.len()].copy_from_slice(&data);
        self.offset += data.len() as u64;
        Ok(data.len())
    }

    pub(super) async fn write(&mut self, data: &[u8]) -> Result<(), Error> {
        for part in data.chunks(self.write_size) {
            self.handle
                .session
                .write(self.handle.id(), self.offset, part.to_vec())
                .await?;
            self.offset += part.len() as u64;
        }
        Ok(())
    }

    pub(super) async fn close(&mut self) -> Result<(), Error> {
        self.handle.close().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_budget_counts_the_entire_name_frame_across_reads() {
        let name_bytes = Arc::new(AtomicU64::new(0));
        let mut stream = MeasuredStream::new((), name_bytes.clone());
        let status = [0, 0, 0, 1, 101];
        let name = [0, 0, 0, 9, SSH_FXP_NAME, 0, 0, 0, 1, 0, 0, 0, 0];
        let bytes = [status.as_slice(), name.as_slice(), name.as_slice()].concat();
        for chunk in bytes.chunks(3) {
            stream.measure(chunk);
        }
        assert_eq!(name_bytes.load(Ordering::Relaxed), (name.len() * 2) as u64);
    }
}
