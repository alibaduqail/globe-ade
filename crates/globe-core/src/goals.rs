//! A goal belongs to the native provider session. Only provider reports change it.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Support {
    Codex,
    Claude,
    OpenCode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command<'a> {
    Show,
    Set(&'a str),
    Clear,
    Pause,
    Resume,
}

impl<'a> Command<'a> {
    pub fn parse(text: &'a str, attached: bool) -> Option<Self> {
        let tail = text.trim().strip_prefix("/goal")?;
        if attached || (!tail.is_empty() && !tail.starts_with(char::is_whitespace)) {
            return None;
        }
        let arg = tail.trim();
        Some(if arg.is_empty() || arg.eq_ignore_ascii_case("edit") {
            Self::Show
        } else if arg.eq_ignore_ascii_case("clear") {
            Self::Clear
        } else if arg.eq_ignore_ascii_case("pause") {
            Self::Pause
        } else if arg.eq_ignore_ascii_case("resume") {
            Self::Resume
        } else {
            Self::Set(arg)
        })
    }

    pub fn interrupts(self, goal: Option<&Goal>) -> bool {
        match self {
            Self::Set(_) | Self::Resume => true,
            Self::Pause | Self::Clear => goal.is_some_and(Goal::active),
            Self::Show => false,
        }
    }
}

impl Support {
    pub fn command(self, cmd: Command<'_>) -> Result<Command<'_>, &'static str> {
        match (self, cmd) {
            (Self::Claude, Command::Pause | Command::Resume) => Err(
                "Claude goals cannot be paused or resumed. Send /goal clear to remove the goal.",
            ),
            (Self::Codex, Command::Set(text))
                if text
                    .split_once(char::is_whitespace)
                    .is_some_and(|(word, _)| word.eq_ignore_ascii_case("edit")) =>
            {
                Ok(Command::Show)
            }
            (Self::Codex, Command::Set(text)) if text.chars().count() > 4_000 => Err(
                "Codex supports at most 4,000 characters in a goal. Shorten it and send /goal again.",
            ),
            (_, Command::Set(text)) if !valid_objective(text) => {
                Err("Use a goal of up to 64 KB without control characters.")
            }
            _ => Ok(cmd),
        }
    }
}

pub(crate) fn valid_objective(text: &str) -> bool {
    !text.trim().is_empty()
        && text.len() <= 64 * 1024
        && !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Active,
    Paused,
    Blocked,
    UsageLimited,
    BudgetLimited,
    Complete,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Blocked => "blocked",
            Self::UsageLimited => "usage limited",
            Self::BudgetLimited => "budget limited",
            Self::Complete => "complete",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Goal {
    pub objective: String,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_check: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_used: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_used_seconds: Option<u64>,
}

impl Goal {
    pub fn active(&self) -> bool {
        self.status == Status::Active
    }
}

#[cfg(test)]
mod tests {
    use super::{Command, Support};

    #[test]
    fn only_standalone_goal_commands_control_the_selected_provider() {
        use Command::*;
        let parse = |text| Command::parse(text, false);
        assert_eq!(parse(" /goal \n"), Some(Show));
        assert_eq!(parse("/goal EDIT"), Some(Show));
        assert_eq!(parse("/goal PaUsE"), Some(Pause));
        assert_eq!(parse("/goal resume"), Some(Resume));
        assert_eq!(parse("/goal clear"), Some(Clear));
        assert_eq!(
            parse("/goal Clear the tests\nand lint"),
            Some(Set("Clear the tests\nand lint"))
        );
        assert_eq!(parse("/goals"), None);
        assert_eq!(parse("/Goal clear"), None);
        assert_eq!(Command::parse("/goal clear", true), None);
        assert_eq!(Support::Codex.command(Set("edit  my tests")), Ok(Show));
        assert_eq!(
            Support::Claude.command(Set("edit  my tests")),
            Ok(Set("edit  my tests"))
        );
        assert!(Support::Claude.command(Pause).is_err());
        assert!(Support::Claude.command(Resume).is_err());
        assert!(Support::Codex.command(Set(&"✓".repeat(4000))).is_ok());
        assert!(Support::Codex.command(Set(&"✓".repeat(4001))).is_err());
    }
}
