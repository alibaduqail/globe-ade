//! Without a desktop window there is no initial catalog from the model picker.
use globe_engine::{engine::Engine, models::LocalAgent};
use rustix::fs::OFlags;
use serde::Deserialize;
use std::{io::Read, os::unix::fs::MetadataExt, path::Path};

#[derive(Deserialize)]
struct Profile {
    #[serde(default, rename = "threadGroupsEnabled")]
    thread_groups_enabled: bool,
    #[serde(default)]
    local_agents: Vec<LocalAgent>,
}

fn read(data: &Path) -> Option<Profile> {
    const LIMIT: u64 = 16 << 20;
    let file = super::profile_lock(&data.join("spaces.json"), OFlags::RDONLY).ok()?;
    let info = file.metadata().ok()?;
    if info.uid() != rustix::process::geteuid().as_raw()
        || info.nlink() != 1
        || info.mode() & 0o077 != 0
        || info.len() > LIMIT
    {
        return None;
    }
    serde_json::from_reader(file.take(LIMIT + 1)).ok()
}

pub(super) fn register(engine: &Engine, headless: bool) {
    if let Some(mut profile) = engine.archive().and_then(|a| read(a.root())) {
        engine.set_thread_groups_enabled(profile.thread_groups_enabled);
        if !headless {
            return;
        }
        profile.local_agents.retain(LocalAgent::shared);
        if !profile.local_agents.is_empty() {
            let mut catalog = engine.models();
            catalog.set_local_agents(profile.local_agents);
            engine.set_models(catalog);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::restore;
    use globe_engine::{archive::Worker, engine::Engine};
    use std::{
        fs, io,
        os::unix::fs::{PermissionsExt, symlink},
    };

    #[test]
    fn cold_start_only_registers_opted_in_commands_from_private_settings() -> io::Result<()> {
        let home = tempfile::tempdir()?;
        let data = home.path().join("profile");
        fs::create_dir(&data)?;
        let settings = data.join("spaces.json");
        let read = || -> io::Result<Vec<String>> {
            let engine = Engine::new(Some(Worker::start(data.clone())));
            restore(&engine, Vec::new()).map_err(io::Error::other)?;
            let agents = engine
                .models()
                .local_agents()
                .iter()
                .map(|a| a.name().to_owned())
                .collect();
            engine.shutdown();
            Ok(agents)
        };
        let saved = serde_json::json!({
            "local_agents":[
                {"name":"Private","executable":"/private/agent"},
                {"name":"Published","executable":"/shared/agent","shared":true}
            ],
            "projects":[{"local_agents":[{"name":"Project","executable":"/project/agent","shared":true}]}]
        });
        globe_engine::saved_file::prepare(&data, |file| Ok(serde_json::to_writer(file, &saved)?))?
            .persist(&settings)?;
        assert_eq!(read()?, ["Published"]);
        fs::set_permissions(&settings, fs::Permissions::from_mode(0o644))?;
        assert!(read()?.is_empty());
        fs::set_permissions(&settings, fs::Permissions::from_mode(0o600))?;
        let other = home.path().join("elsewhere");
        fs::rename(&settings, &other)?;
        symlink(&other, &settings)?;
        assert!(read()?.is_empty());
        Ok(())
    }
}
