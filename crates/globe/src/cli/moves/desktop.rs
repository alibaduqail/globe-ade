//! The window supplies its own live local host address. All file and socket
//! operations here run on a background thread, never in the window.
pub(crate) use super::file::Receipt;
use super::{
    Command, Reply,
    file::{Prepared, Source},
};
use globe_engine::engine::cli::ProjectRef;
use std::path::PathBuf;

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

pub(crate) struct Preview {
    pub text: String,
    finish: Box<dyn FnOnce() -> Result<Receipt, String> + Send + Sync>,
}

impl Preview {
    fn new(host: Address, prepared: Prepared) -> Self {
        Self {
            text: prepared.text,
            finish: Box::new(move || prepared.operation.finish(&request(&host))),
        }
    }

    pub(crate) fn finish(self) -> Result<Receipt, String> {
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

pub(crate) fn prepare_import(
    host: Address,
    project: String,
    file: PathBuf,
) -> Result<Preview, String> {
    let prepared = Prepared::import(&request(&host), ProjectRef::Id(project), Source::File(file))?;
    Ok(Preview::new(host, prepared))
}

#[cfg(test)]
pub(crate) fn sample(text: String) -> Preview {
    Preview {
        text,
        finish: Box::new(|| {
            Ok(Receipt {
                text: "Move confirmed.".to_owned(),
                thread_id: None,
            })
        }),
    }
}
