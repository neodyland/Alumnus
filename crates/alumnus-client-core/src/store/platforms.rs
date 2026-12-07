use std::{
    collections::BTreeMap,
    fs::File,
    io::Read as _,
    path::{Path, PathBuf},
    sync::{Mutex, RwLock},
};

use crate::{credentials::identifier, ssh::RemotePlatform};

use super::canonical_host;

const MAX_PLATFORMS: usize = 2048;
const MAX_CACHE_BYTES: u64 = 256 * 1024;

#[derive(Default)]
pub(super) struct Platforms {
    path: Option<PathBuf>,
    entries: RwLock<BTreeMap<String, RemotePlatform>>,
    writer: Mutex<()>,
}

impl Platforms {
    pub(super) fn open(path: PathBuf) -> Self {
        let entries = Self::read(&path).unwrap_or_default();
        Self {
            path: Some(path),
            entries: RwLock::new(entries),
            writer: Mutex::new(()),
        }
    }

    pub(super) fn get(&self, host: &str, port: u16) -> Option<RemotePlatform> {
        self.entries
            .read()
            .ok()?
            .get(&endpoint_key(host, port))
            .copied()
    }

    pub(super) fn remember(&self, host: &str, port: u16, platform: RemotePlatform) -> bool {
        let key = endpoint_key(host, port);
        let Ok(mut entries) = self.entries.write() else {
            return false;
        };
        if entries.get(&key) == Some(&platform) {
            return false;
        }
        if entries.len() >= MAX_PLATFORMS && !entries.contains_key(&key) {
            entries.pop_first();
        }
        entries.insert(key, platform);
        true
    }

    pub(super) fn persist(&self) {
        let Some(path) = &self.path else { return };
        let Ok(_writer) = self.writer.lock() else {
            return;
        };
        let entries = match self.entries.read() {
            Ok(entries) => entries.clone(),
            Err(_) => return,
        };
        if let Err(error) = write_cache(path, &entries) {
            tracing::debug!(%error, "Could not save the remote OS cache");
        }
    }

    fn read(path: &Path) -> Option<BTreeMap<String, RemotePlatform>> {
        let mut contents = Vec::new();
        File::open(path)
            .ok()?
            .take(MAX_CACHE_BYTES + 1)
            .read_to_end(&mut contents)
            .ok()?;
        if contents.len() as u64 > MAX_CACHE_BYTES {
            return None;
        }
        let entries: BTreeMap<String, RemotePlatform> = serde_json::from_slice(&contents).ok()?;
        (entries.len() <= MAX_PLATFORMS).then_some(entries)
    }
}

fn endpoint_key(host: &str, port: u16) -> String {
    identifier(&["remote-os", &canonical_host(host), &port.to_string()])
}

fn write_cache(path: &Path, entries: &BTreeMap<String, RemotePlatform>) -> std::io::Result<()> {
    let mut temporary = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    serde_json::to_writer(&mut temporary, entries)?;
    temporary.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_local_cache_remembers_canonical_endpoints_and_separates_ports() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("platforms.json");
        let cache = Platforms::open(path.clone());
        assert!(cache.remember("Example.test", 22, RemotePlatform::Debian));
        assert!(!cache.remember("example.test", 22, RemotePlatform::Debian));
        assert!(cache.remember("example.test", 2222, RemotePlatform::Ubuntu));
        cache.persist();
        let reopened = Platforms::open(path.clone());
        assert_eq!(
            reopened.get("example.test", 22),
            Some(RemotePlatform::Debian)
        );
        assert_eq!(
            reopened.get("example.test", 2222),
            Some(RemotePlatform::Ubuntu)
        );
        assert!(
            !std::fs::read_to_string(path)
                .unwrap()
                .contains("example.test")
        );
    }
}
