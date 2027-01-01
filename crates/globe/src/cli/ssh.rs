//! The remote half of a desktop-managed SSH session. Its controller owns only
//! this share. The remote host keeps any turns it already accepted.
pub(crate) mod protocol;
pub(crate) mod target;

use super::{serve, threads::project};
use crate::spaces::Settings;
use globe_engine::engine::{cli::ProjectRef, space_id};
use globe_host::service::{self, Access, Pairing};
use protocol::{HEARTBEAT, Permission, Request, readable};
use std::{
    io::{self, IsTerminal, Write},
    process::ExitCode,
};

pub(super) fn run() -> ExitCode {
    if share().is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

pub(super) fn projects() -> ExitCode {
    use globe_core::policy::{self, Capability};
    if policy::current().require(Capability::Remote).is_err() || io::stdout().is_terminal() {
        return ExitCode::FAILURE;
    }
    let Some(file) = Settings::path() else {
        return ExitCode::FAILURE;
    };
    let Some(data) = file.parent() else {
        return ExitCode::FAILURE;
    };
    let rows = match service::live_project_roots(data) {
        Ok(Some(roots)) => roots,
        Ok(None) => match super::threads::saved_spaces(&file) {
            Ok(spaces) => spaces.into_iter().map(|space| space.root).collect(),
            Err(_) => return ExitCode::FAILURE,
        },
        Err(_) => return ExitCode::FAILURE,
    };
    let roots: Vec<_> = rows
        .iter()
        .filter_map(|root| root.to_str())
        .filter(|root| Request::listed_project(root))
        .collect();
    if serde_json::to_writer(io::stdout().lock(), &roots).is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn share() -> Result<(), String> {
    globe_core::policy::current().require(globe_core::policy::Capability::Remote)?;
    let input = io::stdin();
    let mut output = io::stdout().lock();
    if input.is_terminal() || output.is_terminal() {
        return Err("SSH requires a non-interactive session.".into());
    }
    let request = Request::read(&input).ok_or("Invalid SSH request.")?;
    let id = match project(&request.project)? {
        ProjectRef::Id(id) => id,
        ProjectRef::Path(root) => space_id(&root),
    };
    let file = Settings::path().ok_or("Missing Globe profile.")?;
    let digest = service::token_digest(&service::fresh_token()?).ok_or("Invalid token.")?;
    let mut controller = serve::reach(
        &file,
        &globe_host::build_id(),
        &id,
        request.access(),
        digest,
    )?;
    let port = controller.port;
    let link = controller.pairing(Pairing::Native)?;
    let code = link
        .strip_prefix(&format!("http://127.0.0.1:{port}/pair#token="))
        .filter(|code| service::token_digest(code).is_some())
        .ok_or("Invalid pairing link.")?;
    writeln!(output, "{port} {code}")
        .and_then(|()| output.flush())
        .map_err(|_| "SSH disconnected.")?;
    drop(link);
    drop(output);

    // A lost network can leave sshd waiting indefinitely before delivering EOF.
    let mut pulse = [0];
    while readable(&input, HEARTBEAT * 4).unwrap_or(false)
        && matches!(
            rustix::io::retry_on_intr(|| rustix::io::read(&input, &mut pulse)),
            Ok(1)
        )
        && pulse == *b"."
    {}
    drop(controller);
    Ok(())
}

impl Request {
    fn access(&self) -> Access {
        let edit_files = self.permissions.contains(&Permission::EditFiles);
        let edit_issues = self.permissions.contains(&Permission::EditIssues);
        Access {
            operate: self.permissions.contains(&Permission::Operate),
            changes: self.permissions.contains(&Permission::Changes),
            workflows: false,
            mcp_apps: false,
            issues: edit_issues || self.permissions.contains(&Permission::Issues),
            edit_issues,
            files: edit_files || self.permissions.contains(&Permission::Files),
            edit_files,
            terminal: self.permissions.contains(&Permission::Terminal),
            git_write: self.permissions.contains(&Permission::GitWrite),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connected_issues_over_ssh_require_a_separate_grant() {
        let mut request = Request {
            project: "/srv/notes".into(),
            permissions: [Permission::Operate, Permission::Files, Permission::GitWrite].into(),
        };
        assert!(!request.access().issues);
        assert!(!request.access().edit_issues);
        request.permissions = [Permission::Issues].into();
        assert_eq!(
            request.access().scopes(),
            ["orchestration:read", "issues:read"]
        );
        request.permissions = [Permission::EditIssues].into();
        let access = request.access();
        assert!(access.issues && access.edit_issues);
        assert_eq!(
            access.scopes(),
            ["orchestration:read", "issues:read", "issues:write"]
        );
    }

    #[test]
    fn file_editing_does_not_grant_terminal_or_agent_control() {
        let mut request = Request {
            project: "/srv/notes".into(),
            permissions: Default::default(),
        };
        let read = request.access();
        assert!(
            !read.operate
                && !read.terminal
                && !read.changes
                && !read.files
                && !read.edit_files
                && !read.git_write
        );
        request.permissions.insert(Permission::EditFiles);
        let edit = request.access();
        assert!(edit.files && edit.edit_files);
        assert!(!edit.operate && !edit.terminal && !edit.changes && !edit.git_write);
        request.permissions = [Permission::GitWrite].into();
        let git = request.access();
        assert!(git.git_write);
        assert!(!git.files && !git.edit_files && !git.operate && !git.terminal && !git.changes);
    }
}
