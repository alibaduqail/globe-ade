//! The window supplies its own live local host address. All file, socket, SSH
//! and Git operations here run on a background thread, never in the window.
use super::{Command, Destination, Reply, adopt, delivery, file::Prepared};
pub(crate) use super::{
    adopt::Adopted,
    delivery::Arrived,
    file::{Receipt, Source},
};
use globe_engine::engine::cli::ProjectRef;
use std::path::{Path, PathBuf};

type Address = (PathBuf, String);

fn request((data, build): &Address) -> impl Fn(Command) -> Result<Reply, String> + '_ {
    move |command| {
        let stream =
            globe_host::connect(data).map_err(|e| format!("Cannot reach the local host. {e}"))?;
        command
            .request(stream, build.clone())
            .map_err(|error| super::line(&error))
    }
}

/// What confirming a review produced.
pub(crate) enum Finished {
    /// The move is complete on this side.
    Receipt(Receipt),
    /// A new project to register before its import can be reviewed.
    Adopted(Adopted),
}

pub(crate) struct Preview {
    pub text: String,
    finish: Box<dyn FnOnce() -> Result<Finished, String> + Send + Sync>,
}

impl Preview {
    fn new(host: Address, prepared: Prepared) -> Self {
        Self {
            text: prepared.text,
            finish: Box::new(move || {
                prepared
                    .operation
                    .finish(&request(&host))
                    .map(Finished::Receipt)
            }),
        }
    }

    pub(crate) fn finish(self) -> Result<Finished, String> {
        (self.finish)()
    }
}

pub(crate) fn prepare_export(
    host: Address,
    thread: String,
    file: PathBuf,
) -> Result<Preview, String> {
    let prepared = Prepared::export(&request(&host), thread, None, file)?;
    Ok(Preview::new(host, prepared))
}

pub(crate) fn prepare_send(
    host: Address,
    thread: String,
    destination: Destination,
    program: PathBuf,
) -> Result<Preview, String> {
    let prepared = Prepared::send(&request(&host), thread, None, destination, program)?;
    Ok(Preview::new(host, prepared))
}

pub(crate) fn prepare_import(
    host: Address,
    project: String,
    source: Source,
) -> Result<Preview, String> {
    let prepared = Prepared::import(&request(&host), ProjectRef::Id(project), source, None)?;
    Ok(Preview::new(host, prepared))
}

/// The import review for a project that was just added for `adopted`. The
/// package must be the one that the first review showed.
pub(crate) fn prepare_adopted(
    host: Address,
    project: String,
    adopted: Adopted,
) -> Result<Preview, String> {
    let Adopted {
        source,
        fingerprint,
        ..
    } = adopted;
    let prepared = Prepared::import(
        &request(&host),
        ProjectRef::Id(project),
        source,
        Some(fingerprint.as_str()),
    )?;
    Ok(Preview::new(host, prepared))
}

/// Checks the address as it is typed in, before any picker opens.
pub(crate) fn check_address(address: &str) -> Result<(), String> {
    adopt::address(address).map(drop)
}

/// Reviews a clone into `folder` for the package in `source`. Needs no host,
/// because nothing in it is a project yet. `profile` is the Globe profile.
pub(crate) fn prepare_adoption(
    source: Source,
    address: &str,
    folder: &Path,
    profile: &Path,
) -> Result<Preview, String> {
    let adoption =
        adopt::Adoption::prepare(source, address, folder, profile, adopt::After::Adding)?;
    Ok(Preview {
        text: adoption.text.clone(),
        finish: Box::new(move || adoption.finish().map(Finished::Adopted)),
    })
}

/// The packages in the private inbox of the Globe profile at `home`.
pub(crate) fn received(home: &Path) -> Result<Vec<Arrived>, String> {
    delivery::received(home).map(|(_, arrived)| arrived)
}

#[cfg(test)]
pub(crate) fn sample(text: String) -> Preview {
    Preview {
        text,
        finish: Box::new(|| {
            Ok(Finished::Receipt(Receipt {
                text: "Move confirmed.".to_owned(),
                thread_id: None,
            }))
        }),
    }
}
