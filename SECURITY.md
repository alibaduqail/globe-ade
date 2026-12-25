# Security

## Report a problem

Please don't open a public issue for a security problem. Open the [Security tab](https://github.com/alibaduqail/globe-ade/security) of this repository and click **Report a vulnerability**. Only the maintainer sees the report.

If that button is missing, open an issue that only asks for a private way to reach the maintainer. Leave out what you found.

Say which version and system you use, what someone can do, and the steps that show it. Leave out keys, account details and real chats.

One person maintains Globe. Fixes go into the newest version, so please check that it still has the problem.

## What counts

Anything that gets past a promise Globe makes, for example:

- a project, a chat or an import that runs a command, changes how an agent runs or gets a key without your permission
- a request that hides part of what it would do, or a click that allows something you didn't see
- a link or file that Globe opens although it could run something
- a phone, a web page or another device that reaches your threads without being paired
- another account on the same computer that can read Globe's files

## What doesn't

- What an agent does after you allowed it, or on **Bypass permissions**. A worktree keeps changes apart. It is not a sandbox.
- Chats on your disk without encryption. Globe says so, and only your account can read them.
- Problems in Claude Code, Codex, Git or Tailscale themselves. Please tell their makers. If Globe makes one worse, tell us too.

The README says [what Globe trusts](README.md#what-globe-trusts) and [what leaves your computer](README.md#what-leaves-your-computer).
