# Contributing to Globe

Bug reports, ideas and pull requests are welcome. For a larger change, open an issue first, so that we can agree on it before you build it.

## Report a bug

Say what you did, what happened, and which system and Globe version you use. If Globe crashed, the sidebar offers to show `crash.log`. Read it before you paste it into an issue. It has places in Globe's code and leaves out your chats.

For a security problem, follow [SECURITY.md](SECURITY.md) instead of opening an issue.

## Build and check

1. Follow **Build it yourself** in the [README](README.md). The first build takes five to ten minutes and about 5 GB of disk space.
2. Start your copy with `cargo run --locked`. It opens the same chats as an installed Globe, so quit that one first.
3. Before you send a change, run `scripts/check.sh`. It checks the format, runs Clippy and runs every test. No account and no signed-in agent is needed.

The build folder grows with every change. `scripts/clean.sh` frees most of it and keeps the libraries.

## What a change needs

- It works on macOS and Linux. The `linux` check has to be green. The Mac one can be cancelled when GitHub has no Mac free, and that is fine.
- A test that fails without it, in the style of the tests beside it.
- The [code rules](CLAUDE.md#code-rules). Tests enforce many of them and say what to do instead.
- For a change of storage, the agent runtime or how processes are split, a look at [SYSTEM_DESIGN.md](SYSTEM_DESIGN.md) first, and an update to it.
- A commit and pull request title such as `fix(chat): keep the words you type`. Say why in the text below it.

CLAUDE.md is written for coding agents. You don't need one, or its plugin, to work on Globe. If you use one, check its work as you would your own.

Never put keys, personal details or real chats in a commit, a test file or a picture. Globe is under the [MIT license](LICENSE), and so is what you send.
