use std::{
    io,
    os::windows::ffi::OsStrExt as _,
    path::{Path, PathBuf},
};

use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS},
    Storage::FileSystem::MoveFileExW,
};

use super::sftp::Error;

pub(super) async fn rename(from: PathBuf, to: PathBuf) -> Result<(), Error> {
    tokio::task::spawn_blocking(move || {
        let from = wide_path(&from)?;
        let to = wide_path(&to)?;
        // With no flags, Windows leaves an existing destination intact.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } != 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if matches!(
            error.raw_os_error().map(|code| code as u32),
            Some(ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS)
        ) {
            return Err(Error::Exists);
        }
        Err(error.into())
    })
    .await
    .map_err(io::Error::other)?
}

fn wide_path(path: &Path) -> Result<Vec<u16>, Error> {
    let mut path: Vec<_> = path.as_os_str().encode_wide().collect();
    if path.contains(&0) {
        return Err(Error::InvalidName);
    }
    path.push(0);
    Ok(path)
}
