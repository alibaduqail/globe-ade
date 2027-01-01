//! A local agent's own XDG base folders. They keep apart only what a CLI
//! stores under those variables. `HOME` stays, so a CLI that ignores XDG
//! still shares the user's files. This is not a sandbox.
use std::{
    fs::DirBuilder,
    io::{self, Error, ErrorKind},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};

const FOLDERS: [(&str, &str); 4] = [
    ("XDG_CONFIG_HOME", "config"),
    ("XDG_DATA_HOME", "data"),
    ("XDG_STATE_HOME", "state"),
    ("XDG_CACHE_HOME", "cache"),
];

/// Creates `home` and its folders for the owner alone. Refuses a link, or a
/// folder that another account owns or other accounts can open.
pub(super) fn prepare(home: &Path) -> io::Result<Vec<(&'static str, PathBuf)>> {
    let parent = home
        .parent()
        .filter(|_| home.is_absolute())
        .ok_or_else(refused)?;
    private(parent)?;
    private(home)?;
    FOLDERS
        .iter()
        .map(|(key, name)| {
            let folder = home.join(name);
            private(&folder)?;
            Ok((*key, folder))
        })
        .collect()
}

fn private(folder: &Path) -> io::Result<()> {
    if let Err(error) = DirBuilder::new().mode(0o700).create(folder)
        && error.kind() != ErrorKind::AlreadyExists
    {
        return Err(refused());
    }
    let meta = folder.symlink_metadata().map_err(|_| refused())?;
    if !meta.is_dir()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o077 != 0
    {
        return Err(refused());
    }
    Ok(())
}

fn refused() -> Error {
    Error::new(
        ErrorKind::NotADirectory,
        "Globe couldn’t prepare the agent’s private configuration folder. It must be a folder that only you can open.",
    )
}

#[cfg(test)]
mod tests {
    use super::prepare;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn folders_are_private_and_a_link_or_an_open_folder_is_refused() {
        let profile = tempfile::tempdir().unwrap();
        let home = profile.path().join("agents").join("one");
        let folders = prepare(&home).unwrap();
        let keys: Vec<_> = folders.iter().map(|(key, _)| *key).collect();
        assert_eq!(
            keys,
            [
                "XDG_CONFIG_HOME",
                "XDG_DATA_HOME",
                "XDG_STATE_HOME",
                "XDG_CACHE_HOME"
            ]
        );
        for folder in [profile.path().join("agents"), home.clone()]
            .into_iter()
            .chain(folders.into_iter().map(|(_, folder)| folder))
        {
            let mode = std::fs::metadata(&folder).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "{}", folder.display());
        }
        prepare(&home).unwrap();

        let shared = profile.path().join("shared");
        std::fs::create_dir(&shared).unwrap();
        let linked = profile.path().join("agents").join("linked");
        symlink(&shared, &linked).unwrap();
        let error = prepare(&linked).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotADirectory);
        assert!(std::fs::read_dir(&shared).unwrap().next().is_none());

        let data = home.join("data");
        let mut open = std::fs::metadata(&data).unwrap().permissions();
        open.set_mode(0o755);
        std::fs::set_permissions(&data, open).unwrap();
        assert!(prepare(&home).is_err());
        assert!(prepare(std::path::Path::new("agents/relative")).is_err());
    }
}
