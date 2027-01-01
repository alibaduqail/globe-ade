use super::super::{
    LinkError,
    link::{self, Line, Up},
};
use super::{Command, Engine, Reply, UNKNOWN, lock, wait};
use std::{io::BufReader, os::unix::net::UnixStream, sync::mpsc, time::Duration};
use uuid::Uuid;

type Ready = Result<(), String>;
type Answer = Result<Reply, String>;

impl Line for Ready {
    fn limit(_: &str) -> usize {
        4096
    }
}

impl Line for Command {
    fn limit(_: &str) -> usize {
        8 << 20
    }
}

impl Line for Answer {
    fn limit(_: &str) -> usize {
        64 << 20
    }
}

impl Command {
    /// A verified peer must acknowledge the build before it gets a prompt.
    /// Never reconnect and resend after a lost reply.
    pub fn request(self, mut stream: UnixStream, build: String) -> Answer {
        let mut input = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
        let unavailable = "The local host did not accept the command. Check that it runs this build of Globe ADE.";
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| e.to_string())?;
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| e.to_string())?;
        link::write(&mut stream, &Up::Command { build }).map_err(|_| unavailable)?;
        link::read::<Ready>(&mut input)
            .map_err(|_| unavailable)?
            .ok_or(unavailable)??;
        let timeout = if self.waits() {
            None
        } else if matches!(&self, Self::Agent {tool, ..}
            if matches!(tool.as_ref(), super::Tool::RequestSecret(_) | super::Tool::DevicePair { .. } | super::Tool::T3ProjectClone(_)))
        {
            Some(Duration::from_secs(3620))
        } else if matches!(&self, Self::Move(_)) {
            // Git stops an import after ten minutes. Nobody is asked meanwhile.
            Some(Duration::from_secs(660))
        } else if matches!(&self, Self::Agent { tool, .. } if matches!(tool.as_ref(), super::Tool::T3ThreadHandoff(_)))
        {
            // The destination, per-turn access and final copy are separate reviews.
            Some(Duration::from_secs(1050))
        } else if matches!(&self, Self::Agent {tool, ..}
            if matches!(tool.as_ref(),
                super::Tool::PullRequestCreate(_)
                | super::Tool::CreateIssue(_)
                | super::Tool::CommentOnIssue(_)
                | super::Tool::SetIssueState(_)
                | super::Tool::PullRequestUpdate(_)
                | super::Tool::PullRequestRespond(_)
                | super::Tool::PullRequestReview(_)
                | super::Tool::PullRequestMerge(_)
                | super::Tool::T3ProjectUpdate(_)
                | super::Tool::T3ThreadTransfer(_)
                | super::Tool::T3EnvironmentPreferencesUpdate(_)
                | super::Tool::T3EnvironmentLink(_)
                | super::Tool::T3EnvironmentUnlink(_)
                | super::Tool::T3McpServerUpdate(_)
                | super::Tool::T3ProjectCreate(_)
                | super::Tool::T3ProjectDelete(_)
                | super::Tool::WritePullRequestGuides(_)
                | super::Tool::DeviceList(_)
                | super::Tool::DeviceOpen(_)
                | super::Tool::DeviceScreenshot(_)
                | super::Tool::DeviceClose(_)
                | super::Tool::T3ThemeSet(_)
                | super::Tool::T3Workflow(_)
                | super::Tool::DeleteScheduledTask(_)
                | super::Tool::RunScheduledTaskNow(_)
                | super::Tool::CiRerun(_)))
        {
            Some(Duration::from_secs(450))
        } else {
            Some(Duration::from_secs(70))
        };
        stream
            .set_read_timeout(timeout)
            .map_err(|e| e.to_string())?;
        link::write(&mut stream, &self).map_err(|_| UNKNOWN)?;
        link::read::<Answer>(&mut input)
            .map_err(|_| UNKNOWN)?
            .ok_or(UNKNOWN)?
    }
}

impl Engine {
    pub(in crate::engine) fn serve_command(
        &self,
        mut input: BufReader<UnixStream>,
        same_build: bool,
    ) -> Result<(), LinkError> {
        if !same_build {
            let refused: Ready = Err("The local host runs a different build of Globe ADE.".into());
            return Ok(link::write(input.get_mut(), &refused)?);
        }
        link::write(input.get_mut(), &Ready::Ok(()))?;
        let Some(command) = link::read::<Command>(&mut input)? else {
            return Err(LinkError::Broken("missing command".into()));
        };
        let _writing = {
            let mut lists = lock(&self.0.lists);
            (!lists.closed).then(|| lists.commands.get_or_insert_with(mpsc::channel).0.clone())
        };
        let waits = command.waits();
        let change = Uuid::new_v4().to_string();
        let mut answer = command.execute_connected(self, &change, Some(input.get_ref()));
        if waits && let Ok(Reply::Changed(receipt)) = &answer {
            answer = wait::finish(self, &receipt.thread_id, &change, input.get_ref());
        }
        link::write(input.get_mut(), &answer)?;
        Ok(())
    }
}
