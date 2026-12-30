//! The spaces of a server: folders on its machine, saved in one file.

use crate::settings;
use globe_engine::saved_file;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

const LIMIT: u64 = 16 << 20;

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    /// Each one is read on its own. One that this build can't read stays in the
    /// file and doesn't take the others with it.
    spaces: Vec<Value>,
    #[serde(flatten)]
    other: serde_json::Map<String, Value>,
}

pub struct Spaces {
    file: PathBuf,
    saved: Saved,
}

fn folder(entry: &Value) -> Option<PathBuf> {
    let folder = PathBuf::from(entry.get("folder")?.as_str()?);
    folder.is_absolute().then_some(folder)
}

impl Spaces {
    /// Reads the list. An error means that the file is there and can't be read,
    /// so nothing may be saved over it.
    pub fn open(data: &Path) -> Result<Self, String> {
        let file = data.join("spaces.json");
        match settings::read(data, "spaces.json", LIMIT) {
            Ok(saved) => Ok(Self { file, saved }),
            Err(_) => Err(
                "The list of spaces, spaces.json in Globe's data folder, can't be read. Globe \
                 leaves it as it is. Repair it, or move it away and add the spaces again."
                    .into(),
            ),
        }
    }

    pub fn folders(&self) -> Vec<PathBuf> {
        self.saved.spaces.iter().filter_map(folder).collect()
    }

    /// Returns whether it is new.
    pub fn add(&mut self, new: &Path) -> Result<bool, String> {
        if self.folders().iter().any(|folder| folder == new) {
            return Ok(false);
        }
        let Some(name) = new.to_str().filter(|_| new.is_absolute()) else {
            return Err("Globe can't use a folder whose name isn't plain text.".into());
        };
        if !new.is_dir() || new.canonicalize().as_deref().ok() != Some(new) {
            return Err(format!("There is no folder {name}."));
        }
        self.saved.spaces.push(json!({ "folder": name }));
        self.save()?;
        Ok(true)
    }

    /// Returns whether it was there. The folder itself stays as it is.
    pub fn remove(&mut self, old: &Path) -> Result<bool, String> {
        let before = self.saved.spaces.len();
        self.saved
            .spaces
            .retain(|entry| folder(entry).is_none_or(|folder| folder != old));
        if self.saved.spaces.len() == before {
            return Ok(false);
        }
        self.save()?;
        Ok(true)
    }

    fn save(&self) -> Result<(), String> {
        let folder = self.file.parent().unwrap_or(Path::new("."));
        let write = || -> io::Result<()> {
            let bytes = serde_json::to_vec_pretty(&self.saved)?;
            if bytes.len() as u64 > LIMIT {
                return Err(io::Error::other("The list of spaces is too large."));
            }
            let new = saved_file::prepare(folder, |out| out.write_all(&bytes))?;
            new.as_file().sync_all()?;
            new.persist(&self.file)?;
            Ok(())
        };
        write().map_err(|error| format!("Globe couldn't save its list of spaces: {error}"))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::disallowed_methods, clippy::unwrap_used)]
    use super::Spaces;
    use std::fs;

    #[test]
    fn a_redirected_project_list_is_never_used_or_replaced() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("spaces.json");
        let other = root.path().join("other.json");
        let contents = r#"{"spaces":[]}"#;
        fs::write(&other, contents).unwrap();
        symlink(&other, &file).unwrap();
        assert!(Spaces::open(root.path()).is_err());
        assert!(file.is_symlink());
        assert_eq!(fs::read_to_string(&other).unwrap(), contents);
        fs::remove_file(&file).unwrap();
        fs::hard_link(&other, &file).unwrap();
        assert!(Spaces::open(root.path()).is_err());
        assert_eq!(fs::read_to_string(&other).unwrap(), contents);
    }

    #[test]
    fn spaces_are_kept_in_order_and_what_cannot_be_read_stays() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap();
        let [first, second] = ["first", "second"].map(|name| data.join(name));
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        let mut spaces = Spaces::open(&data).unwrap();
        assert_eq!(spaces.add(&second), Ok(true));
        assert_eq!(spaces.add(&first), Ok(true));
        assert_eq!(spaces.add(&second), Ok(false));
        assert!(spaces.add(&data.join("none")).is_err());
        assert_eq!(
            Spaces::open(&data).unwrap().folders(),
            [second.clone(), first.clone()]
        );

        // One entry of a newer Globe, and one that is damaged.
        let file = data.join("spaces.json");
        let text = fs::read_to_string(&file).unwrap();
        let text = text.replacen('{', r#"{"future":true,"#, 1);
        let text = text.replacen('[', r#"[{"cloud": "x"}, 7, {"folder": "relative"},"#, 1);
        fs::write(&file, text).unwrap();
        let mut spaces = Spaces::open(&data).unwrap();
        assert_eq!(spaces.folders(), [second.clone(), first.clone()]);
        assert_eq!(spaces.remove(&second), Ok(true));
        assert_eq!(spaces.remove(&second), Ok(false));
        let text = fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("cloud") && text.contains("relative") && text.contains("future"),
            "{text}"
        );
        assert!(second.exists());

        fs::write(&file, "half").unwrap();
        assert!(Spaces::open(&data).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "half");
    }
}
