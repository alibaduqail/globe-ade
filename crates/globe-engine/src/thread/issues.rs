use super::Thread;
use crate::{archive::Saving, engine::SupervisedId};
use serde::{Deserialize, Serialize};

const CHANGED: &str = "This request ID belongs to a different issue change.";
const UNCERTAIN: &str =
    "Globe cannot confirm this request. Check the tracker before making a new request.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Receipt {
    fingerprint: [u8; 32],
    number: Option<u64>,
}

impl Thread {
    pub(crate) fn issue_result(&self, id: &SupervisedId) -> Result<Option<u64>, String> {
        match self.record.issue_writes.get(&id.command) {
            None => Ok(None),
            Some(saved) if saved.fingerprint != id.fingerprint => Err(CHANGED.into()),
            Some(saved) => saved.number.map(Some).ok_or_else(|| UNCERTAIN.into()),
        }
    }

    // The first save claims the write. A crash before the second must never authorize a resend.
    pub(crate) fn save_issue_write(
        &mut self,
        id: &SupervisedId,
        number: Option<u64>,
    ) -> Result<Saving, String> {
        let writes = &mut self.record.issue_writes;
        match (writes.get_mut(&id.command), number) {
            (None, _) => {
                writes.insert(
                    id.command.clone(),
                    Receipt {
                        fingerprint: id.fingerprint,
                        number,
                    },
                );
            }
            (Some(saved), Some(_))
                if saved.fingerprint == id.fingerprint && saved.number.is_none() =>
            {
                saved.number = number;
            }
            _ => return Err(CHANGED.into()),
        }
        self.begin_save().ok_or_else(|| UNCERTAIN.into())
    }
}
