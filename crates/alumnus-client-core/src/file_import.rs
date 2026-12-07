use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};

use zeroize::Zeroizing;

pub(crate) enum Error {
    Io(io::Error),
    NotFile,
    TooLarge,
}

pub(crate) fn read(path: &Path, limit: usize) -> Result<Zeroizing<Vec<u8>>, Error> {
    let metadata = path.metadata().map_err(Error::Io)?;
    if !metadata.is_file() {
        return Err(Error::NotFile);
    }
    if metadata.len() > limit as u64 {
        return Err(Error::TooLarge);
    }
    let file = File::open(path).map_err(Error::Io)?;
    if !file.metadata().map_err(Error::Io)?.is_file() {
        return Err(Error::NotFile);
    }
    let mut result = Zeroizing::new(Vec::new());
    file.take(limit as u64 + 1)
        .read_to_end(&mut result)
        .map_err(Error::Io)?;
    if result.len() > limit {
        return Err(Error::TooLarge);
    }
    Ok(result)
}
