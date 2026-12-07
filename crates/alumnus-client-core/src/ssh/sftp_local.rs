use std::{fs::Permissions, os::unix::fs::PermissionsExt as _, path::PathBuf};

use rustix::fs::{self, Mode, OFlags};

use super::sftp::Error;

pub(super) async fn chmod(path: PathBuf, mode: u32) -> Result<(), Error> {
    tokio::task::spawn_blocking(move || {
        let file = fs::open(
            &path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(std::io::Error::from)?;
        let stat = fs::fstat(&file).map_err(std::io::Error::from)?;
        if !matches!(
            fs::FileType::from_raw_mode(stat.st_mode),
            fs::FileType::RegularFile | fs::FileType::Directory
        ) {
            return Err(Error::UnsupportedKind);
        }
        std::fs::File::from(file).set_permissions(Permissions::from_mode(mode & 0o7777))?;
        Ok(())
    })
    .await
    .map_err(std::io::Error::other)?
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) async fn rename(from: PathBuf, to: PathBuf) -> Result<(), Error> {
    tokio::task::spawn_blocking(move || {
        fs::renameat_with(fs::CWD, from, fs::CWD, to, fs::RenameFlags::NOREPLACE).map_err(|error| {
            if error == rustix::io::Errno::EXIST {
                Error::Exists
            } else {
                std::io::Error::from(error).into()
            }
        })
    })
    .await
    .map_err(std::io::Error::other)?
}
