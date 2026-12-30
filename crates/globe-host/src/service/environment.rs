//! A public display name, kept separate from the desktop's private project settings.
use super::{Control, connection::lookup};
pub use globe_engine::engine::cli::environment::environment_name;
use globe_engine::engine::{
    Engine,
    cli::environment::{save_environment_name, validate_environment_name as validate},
};
use std::path::Path;

pub(super) fn active(engine: &Engine) -> Option<String> {
    engine
        .archive()
        .and_then(|archive| environment_name(archive.root()).ok().flatten())
}

pub fn set_environment_name(
    data: &Path,
    name: Option<&str>,
    dry_run: bool,
) -> Result<Option<String>, String> {
    let name = name.map(validate).transpose()?;
    let previous = environment_name(data)?;
    if dry_run {
        return Ok(name);
    }
    if previous != name {
        save_environment_name(data, previous.as_deref(), name.as_deref())?;
    }
    refresh_environment_name(data)?;
    Ok(name)
}

pub fn refresh_environment_name(data: &Path) -> Result<(), String> {
    if crate::taken(data) {
        lookup::<()>(data, Control::RefreshName)
            .map_err(|_| "Name saved. Restart the active share to refresh its display name.")?;
    }
    Ok(())
}
