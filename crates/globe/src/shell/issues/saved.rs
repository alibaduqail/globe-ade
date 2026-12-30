use globe_core::git::issues::{Filter, Target};
use globe_engine::saved_file;
use rustix::fs::{Mode, OFlags};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const MAX: u64 = 256 * 1024;
const INVALID: &str = "Could not read saved issue views. The existing file was left untouched.";

#[derive(Clone)]
pub(super) struct Views {
    file: PathBuf,
    pub(super) items: BTreeMap<String, Filter>,
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.chars().count() <= 64 && !name.chars().any(char::is_control)
}

fn read(file: &Path) -> Result<BTreeMap<String, Filter>, String> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let input = match rustix::fs::open(file, flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(rustix::io::Errno::NOENT) => return Ok(BTreeMap::new()),
        Err(_) => return Err(INVALID.into()),
    };
    if !input
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= MAX)
    {
        return Err(INVALID.into());
    }
    let mut bytes = Vec::new();
    input
        .take(MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| INVALID)?;
    if bytes.len() as u64 > MAX {
        return Err(INVALID.into());
    }
    let views: BTreeMap<String, Filter> = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    if views.len() > 32
        || views
            .iter()
            .any(|(name, f)| !valid_name(name) || f.validate().is_err())
    {
        return Err(INVALID.into());
    }
    Ok(views)
}

impl Views {
    pub(super) fn load(root: &Path, target: &Target) -> Result<Self, String> {
        let scope = format!("https://{}/{}", target.host.domain(), target.repository);
        let id = Uuid::new_v5(&Uuid::NAMESPACE_URL, scope.as_bytes());
        let file = root.join("issue-views").join(format!("{id}.json"));
        Ok(Self {
            items: read(&file)?,
            file,
        })
    }

    pub(super) fn change(&self, name: &str, filter: Option<Filter>) -> Result<Self, String> {
        if !valid_name(name) {
            return Err("Give the view a name up to 64 characters.".into());
        }
        let mut items = read(&self.file)?;
        if items != self.items {
            return Err("Saved views changed. Reopen Issues before editing them.".into());
        }
        if let Some(filter) = filter {
            filter.validate()?;
            items.insert(name.to_owned(), filter);
            if items.len() > 32 {
                return Err("Remove a saved view before adding another.".into());
            }
        } else {
            items.remove(name);
        }
        let failed = "Could not save issue views in the Globe profile.";
        let data = serde_json::to_vec_pretty(&items).map_err(|_| failed)?;
        if data.len() as u64 > MAX {
            return Err("Saved issue views exceed 256 KB.".into());
        }
        let file = saved_file::prepare(self.file.parent().ok_or(failed)?, |out| {
            out.write_all(&data)
        })
        .map_err(|_| failed)?;
        file.persist(&self.file).map_err(|_| failed)?;
        Ok(Self {
            file: self.file.clone(),
            items,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use globe_core::git::issues::{Host, Sort};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn named_views_reopen_on_their_repository_and_corrupt_files_are_not_overwritten() {
        let profile = tempfile::tempdir().unwrap();
        let repository = Target {
            host: Host::GitHub,
            repository: "acme/app".into(),
        };
        let other = Target {
            host: Host::GitLab,
            repository: "acme/app".into(),
        };
        let mut views = Views::load(profile.path(), &repository).unwrap();
        let filter = Filter {
            state: None,
            query: "ui".into(),
            sort: Sort::Created,
            labels: vec!["needs review".into()],
            ..Default::default()
        };
        views = views.change("Inbox", Some(filter.clone())).unwrap();
        assert_eq!(
            Views::load(profile.path(), &repository).unwrap().items["Inbox"],
            filter
        );
        assert!(
            Views::load(profile.path(), &other)
                .unwrap()
                .items
                .is_empty()
        );
        assert_eq!(
            views.file.metadata().unwrap().permissions().mode() & 0o077,
            0
        );
        views = views.change("Inbox", Some(Filter::default())).unwrap();
        assert_eq!(views.items.len(), 1);
        assert_eq!(views.items["Inbox"], Filter::default());
        views = views.change("Inbox", None).unwrap();
        assert!(views.items.is_empty());
        std::fs::write(&views.file, b"invalid").unwrap();
        assert!(Views::load(profile.path(), &repository).is_err());
        assert!(views.change("Private", Some(filter)).is_err());
        assert_eq!(std::fs::read(&views.file).unwrap(), b"invalid");
    }
}
