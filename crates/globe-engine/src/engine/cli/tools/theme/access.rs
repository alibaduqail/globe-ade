use globe_core::{
    policy::{Capability, Policy},
    runtime::{InteractionMode, Permissions},
};

pub(super) enum Access {
    Read,
    Write,
}

type Modes = (Permissions, InteractionMode);

impl Access {
    pub(super) fn check(
        &self,
        policy: &Policy,
        selected: Modes,
        running: Modes,
    ) -> Result<(), String> {
        policy.require(Capability::Desktop)?;
        policy.check_mode(selected.0)?;
        policy.check_mode(running.0)?;
        let full = (Permissions::Bypass, InteractionMode::Default);
        if matches!(self, Self::Write) && (selected != full || running != full) {
            return Err(
                "Changing Globe’s appearance requires a full-access turn outside plan mode.".into(),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Access::{Read, Write};
    use serde_json::json;

    #[test]
    fn requested_and_running_modes_are_both_bounded_by_device_policy() {
        let unrestricted = Policy::default();
        let full = (Permissions::Bypass, InteractionMode::Default);
        assert!(Write.check(&unrestricted, full, full).is_ok());
        for mode in [
            (Permissions::Bypass, InteractionMode::Plan),
            (Permissions::Plan, InteractionMode::Default),
            (Permissions::Manual, InteractionMode::Default),
            (Permissions::Auto, InteractionMode::Default),
            (Permissions::Edits, InteractionMode::Default),
        ] {
            assert!(Read.check(&unrestricted, mode, mode).is_ok());
            assert!(Write.check(&unrestricted, mode, full).is_err());
            assert!(Write.check(&unrestricted, full, mode).is_err());
        }

        let file = tempfile::NamedTempFile::new().unwrap();
        for limits in [
            json!({"maxRuntimeMode":"approval-required"}),
            json!({"clients":["remote"]}),
        ] {
            let policy = json!({"schemaVersion":1,"organization":"Acme","limits":limits});
            std::fs::write(file.path(), policy.to_string()).unwrap();
            let restricted = Policy::check_file(file.path()).unwrap();
            assert!(Write.check(&restricted, full, full).is_err());
            assert!(Read.check(&restricted, full, full).is_err());
        }
    }
}
