use std::{
    cell::Cell,
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
    rc::Rc,
};

use directories::ProjectDirs;
use gpui::Global;
use uuid::Uuid;

const ACTIVE_PROFILE: &str = "active-device-profile";
const DEV_PROFILE: &str = "active-dev-profile";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AppProfile {
    Release,
    Dev,
}

impl Global for AppProfile {}

impl AppProfile {
    fn selection(self) -> &'static str {
        match self {
            Self::Release => ACTIVE_PROFILE,
            Self::Dev => DEV_PROFILE,
        }
    }

    pub(crate) fn current() -> io::Result<Self> {
        Self::resolve(
            cfg!(debug_assertions),
            std::env::var_os("ALUMNUS_PROFILE").as_deref(),
        )
    }

    fn resolve(debug: bool, requested: Option<&OsStr>) -> io::Result<Self> {
        match requested {
            Some(value) if value == "dev" => Ok(Self::Dev),
            Some(_) => Err(io::Error::other(
                "Set ALUMNUS_PROFILE to dev or leave it unset",
            )),
            None if debug => Ok(Self::Dev),
            None => Ok(Self::Release),
        }
    }

    pub(crate) fn root(self, override_dir: Option<PathBuf>) -> io::Result<PathBuf> {
        if let Some(path) = override_dir {
            if path.as_os_str().is_empty() {
                return Err(io::Error::other("ALUMNUS_DATA_DIR cannot be empty"));
            }
            return Ok(path);
        }
        let name = match self {
            Self::Release => "Alumnus",
            Self::Dev => "Alumnus-Dev",
        };
        ProjectDirs::from("", "Alumnus", name)
            .map(|dirs| dirs.data_local_dir().to_owned())
            .ok_or_else(|| io::Error::other("The local user data directory is unavailable"))
    }
}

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
    selection: PathBuf,
    pub(crate) directory: PathBuf,
    pub(crate) profile: Option<Uuid>,
}

impl DeviceData {
    pub(crate) fn current_directory() -> io::Result<PathBuf> {
        let app = AppProfile::current()?;
        let root = app.root(std::env::var_os("ALUMNUS_DATA_DIR").map(PathBuf::from))?;
        let selection = root.join(app.selection());
        match read_profile(&selection) {
            Ok(id) => Ok(profile_path(&root, id)),
            Err(error) if app == AppProfile::Release && error.kind() == io::ErrorKind::NotFound => {
                Ok(root)
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn open(root: PathBuf, app: AppProfile) -> io::Result<Self> {
        // An explicit data root can also contain a release database and its reset marker.
        let selection = root.join(app.selection());
        let profile = match read_profile(&selection) {
            Ok(profile) => Some(profile),
            Err(error) if error.kind() == io::ErrorKind::NotFound => match app {
                AppProfile::Release => None,
                AppProfile::Dev => Some(create_dev_profile(&root, &selection)?),
            },
            Err(error) => return Err(error),
        };
        let directory = profile.map_or_else(|| root.clone(), |id| profile_path(&root, id));
        create_private_directory(&directory)?;
        Ok(Self {
            root,
            selection,
            directory,
            profile,
        })
    }

    pub(crate) fn reset(&self) -> io::Result<()> {
        let profile = Uuid::new_v4();
        create_private_directory(&profile_path(&self.root, profile))?;
        profile_file(&self.root, profile)?.persist(&self.selection)?;
        Ok(())
    }
}

fn create_dev_profile(root: &Path, selection: &Path) -> io::Result<Uuid> {
    if !root.exists() {
        create_private_directory(root)?;
    }
    let id = Uuid::new_v4();
    match profile_file(root, id)?.persist_noclobber(selection) {
        Ok(_) => Ok(id),
        // Another process may have published its UUID during first launch.
        Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => read_profile(selection),
        Err(err) => Err(err.error),
    }
}

fn read_profile(path: &Path) -> io::Result<Uuid> {
    fs::read_to_string(path)?
        .trim()
        .parse()
        .map_err(io::Error::other)
}

fn profile_file(root: &Path, id: Uuid) -> io::Result<tempfile::NamedTempFile> {
    use std::io::Write as _;
    let mut selection = tempfile::NamedTempFile::new_in(root)?;
    writeln!(selection, "{id}")?;
    selection.as_file().sync_all()?;
    Ok(selection)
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
    fn debug_is_isolated_and_release_can_opt_in() {
        assert_eq!(AppProfile::resolve(true, None).unwrap(), AppProfile::Dev);
        assert_eq!(
            AppProfile::resolve(false, None).unwrap(),
            AppProfile::Release
        );
        for debug in [true, false] {
            assert_eq!(
                AppProfile::resolve(debug, Some(OsStr::new("dev"))).unwrap(),
                AppProfile::Dev
            );
            assert!(AppProfile::resolve(debug, Some(OsStr::new("deev"))).is_err());
        }
        assert_ne!(
            AppProfile::Dev.root(None).unwrap(),
            AppProfile::Release.root(None).unwrap()
        );
    }

    #[test]
    fn explicit_data_root_separates_release_dev_and_resets() {
        let dir = tempfile::tempdir().unwrap();
        let open = |app: AppProfile| {
            let root = app.root(Some(dir.path().to_path_buf())).unwrap();
            assert_eq!(root, dir.path());
            DeviceData::open(root, app).unwrap()
        };
        let release = open(AppProfile::Release);
        fs::write(release.directory.join("alumnus.sqlite3"), b"release").unwrap();
        let dev = open(AppProfile::Dev);
        assert!(dev.profile.is_some());
        assert_ne!(dev.directory, release.directory);
        assert!(!dev.directory.join("alumnus.sqlite3").exists());
        assert_eq!(open(AppProfile::Release).profile, None);
        release.reset().unwrap();
        let release = open(AppProfile::Release);
        assert_ne!(release.profile, dev.profile);
        assert_eq!(open(AppProfile::Dev).profile, dev.profile);
        dev.reset().unwrap();
        let fresh = open(AppProfile::Dev);
        assert_ne!(fresh.profile, dev.profile);
        assert_ne!(fresh.profile, release.profile);
        assert_eq!(open(AppProfile::Release).profile, release.profile);
        assert_eq!(
            fs::read(dir.path().join("alumnus.sqlite3")).unwrap(),
            b"release"
        );
    }

    #[test]
    fn invalid_dev_marker_never_falls_back_to_release() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(DEV_PROFILE), "corrupt").unwrap();
        assert!(DeviceData::open(dir.path().into(), AppProfile::Dev).is_err());
        assert_eq!(
            fs::read_to_string(dir.path().join(DEV_PROFILE)).unwrap(),
            "corrupt"
        );
    }

    #[test]
    fn concurrent_dev_launches_select_the_same_identity() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("new");
        let barrier = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        DeviceData::open(root.clone(), AppProfile::Dev)
                            .unwrap()
                            .profile
                            .unwrap()
                    })
                })
                .collect();
            let mut ids = workers.into_iter().map(|worker| worker.join().unwrap());
            let id = ids.next().unwrap();
            assert!(ids.all(|other| other == id));
        });
    }

    #[test]
    fn device_reset_selects_an_empty_profile_and_preserves_previous_data() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().to_path_buf();
        let legacy = DeviceData::open(root.clone(), AppProfile::Release).unwrap();
        let original = legacy.directory.join("alumnus.sqlite3");
        fs::write(&original, b"legacy state").unwrap();

        legacy.reset().unwrap();
        let first = DeviceData::open(root.clone(), AppProfile::Release).unwrap();
        assert!(first.profile.is_some());
        assert!(fs::read_dir(&first.directory).unwrap().next().is_none());
        let first_saved = first.directory.join("alumnus.sqlite3");
        fs::write(&first_saved, b"first state").unwrap();

        first.reset().unwrap();
        let second = DeviceData::open(root, AppProfile::Release).unwrap();
        assert_ne!(second.profile, first.profile);
        assert!(fs::read_dir(second.directory).unwrap().next().is_none());
        assert_eq!(fs::read(original).unwrap(), b"legacy state");
        assert_eq!(fs::read(first_saved).unwrap(), b"first state");
    }
}
