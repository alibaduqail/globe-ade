//! Explicit commands for installed agents. Saving a preset never runs it.
use globe_core::login_shell::managed::Cli;

#[derive(Clone, Copy)]
pub(super) enum Setup {
    Guide,
    Manage(Cli),
    Copy(&'static str),
    Cursor,
}

pub(super) struct Preset {
    pub name: &'static str,
    pub command: &'static str,
    pub arguments: &'static [&'static str],
    pub setup: &'static str,
    pub guide: &'static str,
    pub action: Setup,
}

pub(super) const PRESETS: &[Preset] = &[
    Preset {
        name: "Kiro",
        action: Setup::Guide,
        command: "kiro-cli",
        arguments: &["acp", "--agent-engine=v3", "--auth-method=cli"],
        setup: "Run kiro-cli login. Globe checks that Supervised mode is active before each session.",
        guide: "https://kiro.dev/docs/cli/",
    },
    Preset {
        name: "fx",
        action: Setup::Guide,
        command: "fx",
        arguments: &["acp"],
        setup: "Install fx from fx.sh and run fx login in Terminal.",
        guide: "https://fx.sh",
    },
    Preset {
        name: "Antigravity",
        action: Setup::Manage(Cli::Antigravity),
        command: "agy",
        arguments: &["acp"],
        setup: "Install Antigravity CLI and sign in with agy in Terminal.",
        guide: "https://antigravity.google/docs/getting-started",
    },
    Preset {
        name: "OpenCode",
        action: Setup::Copy("npm install -g opencode-ai"),
        command: "opencode",
        arguments: &["acp"],
        setup: "Set up a provider in OpenCode and confirm that opencode acp is available.",
        guide: "https://opencode.ai/docs/cli/acp/",
    },
    Preset {
        name: "OpenCode 2",
        action: Setup::Guide,
        command: "opencode",
        arguments: globe_core::runtime::opencode::ARGUMENTS,
        setup: "Use OpenCode 2.2.5 or later for native goals. Sign in with OpenCode and enter model IDs as provider/model, or leave the list empty for its default.",
        guide: "https://opencode.ai/docs/cli/",
    },
    Preset {
        name: "GitHub Copilot",
        action: Setup::Copy("npm install -g @github/copilot"),
        command: "copilot",
        arguments: &["--acp", "--stdio"],
        setup: "Install and sign in to GitHub Copilot CLI. Its ACP support is in preview.",
        guide: "https://docs.github.com/en/copilot/reference/copilot-cli-reference/acp-server",
    },
    Preset {
        name: "Grok Build",
        action: Setup::Guide,
        command: "grok",
        arguments: &["agent", "stdio"],
        setup: "Install Grok Build CLI, then run grok login in Terminal.",
        guide: "https://docs.grok.com/build/cli/headless-scripting",
    },
    Preset {
        name: "Cursor",
        action: Setup::Cursor,
        command: "cursor-agent",
        arguments: &["acp"],
        setup: "Use the installed Cursor CLI. Older versions may use agent acp. Use the Grok Build preset for the newer grok CLI.",
        guide: "https://github.com/agentclientprotocol/registry/blob/main/cursor/agent.json",
    },
    Preset {
        name: "Muse Code",
        action: Setup::Guide,
        command: "muse",
        arguments: &["acp"],
        setup: "Install Muse Code and run muse login in Terminal.",
        guide: "https://dev.meta.ai/docs/muse-code",
    },
    Preset {
        name: "Pi",
        action: Setup::Guide,
        command: "pi",
        arguments: globe_core::runtime::PI_RPC_ARGS,
        setup: "Run pi and use /login in Terminal. Globe asks before commands and edits. Project settings and other extensions stay off.",
        guide: "https://pi.dev",
    },
];
