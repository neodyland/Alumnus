use std::{
    cell::Cell,
    fs, io,
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui::Global;
use uuid::Uuid;

const ACTIVE_PROFILE: &str = "active-device-profile";

#[derive(Clone, Copy)]
pub(crate) enum DataReset {
    SyncCache(Uuid),
    Device,
}

#[derive(Clone, Default)]
pub(crate) struct ResetOnExit(pub(crate) Rc<Cell<Option<DataReset>>>);

impl Global for ResetOnExit {}

pub(crate) struct DeviceData {
    root: PathBuf,
    pub(crate) directory: PathBuf,
    pub(crate) profile: Option<Uuid>,
}

impl DeviceData {
    pub(crate) fn open(root: PathBuf) -> io::Result<Self> {
        let profile = match fs::read_to_string(root.join(ACTIVE_PROFILE)) {
            Ok(value) => Some(value.trim().parse::<Uuid>().map_err(io::Error::other)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let directory = profile.map_or_else(|| root.clone(), |id| profile_path(&root, id));
        create_private_directory(&directory)?;
        Ok(Self {
            root,
            directory,
            profile,
        })
    }

    pub(crate) fn reset(&self) -> io::Result<()> {
        let profile = Uuid::new_v4();
        create_private_directory(&profile_path(&self.root, profile))?;
        let mut selection = tempfile::NamedTempFile::new_in(&self.root)?;
        use std::io::Write as _;
        writeln!(selection, "{profile}")?;
        selection.as_file().sync_all()?;
        selection.persist(self.root.join(ACTIVE_PROFILE))?;
        Ok(())
    }
}

fn profile_path(root: &Path, profile: Uuid) -> PathBuf {
    root.join("device-profiles").join(profile.to_string())
}

fn create_private_directory(path: &Path) -> io::Result<()> {
    let mut directory = fs::DirBuilder::new();
    directory.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        directory.mode(0o700);
    }
    directory.create(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_reset_selects_an_empty_profile_and_preserves_previous_data() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().to_path_buf();
        let legacy = DeviceData::open(root.clone()).unwrap();
        let original = legacy.directory.join("alumnus.sqlite3");
        fs::write(&original, b"legacy state").unwrap();

        legacy.reset().unwrap();
        let first = DeviceData::open(root.clone()).unwrap();
        assert!(first.profile.is_some());
        assert!(fs::read_dir(&first.directory).unwrap().next().is_none());
        let first_saved = first.directory.join("alumnus.sqlite3");
        fs::write(&first_saved, b"first state").unwrap();

        first.reset().unwrap();
        let second = DeviceData::open(root).unwrap();
        assert_ne!(second.profile, first.profile);
        assert!(fs::read_dir(second.directory).unwrap().next().is_none());
        assert_eq!(fs::read(original).unwrap(), b"legacy state");
        assert_eq!(fs::read(first_saved).unwrap(), b"first state");
    }
}
