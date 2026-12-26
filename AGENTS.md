# Globe in Codex

Read [CLAUDE.md](CLAUDE.md) for Globe's architecture, [code rules and their checks](CLAUDE.md#code-rules), and verification commands.
Use the Codex workflow below in place of its Claude Code workflow section.

Start non-trivial tasks with `$pstack`. Read `.agents/skills/pstack/SKILL.md`
and follow the matching playbook. Skip this for simple lookups and trivial edits.
For changes users can see or interact with, also follow `.claude/skills/verify-globe/SKILL.md`.

## Clipboard and Linux release checks

Keep sent prompts and replies selectable. Check copying selected text, copying
a whole message with its Markdown, and pasting multiline text into the composer
without submitting it. Preserve the terminal's Ctrl+Shift+C and Ctrl+Shift+V.

## Rebuilds and Linux window controls

Whenever rebuilding Globe for the owner, inspect the rendered app and its window
controls before reporting the build ready. Use `$pstack` or the Impeccable UI
review workflow, and follow `.claude/skills/verify-globe/SKILL.md`. Check for
clipping and overlap at normal and narrow window sizes. On Linux, verify the
actual desktop session; the macOS screenshot helper does not prove Linux UI.
If a visual check cannot be performed, say so explicitly rather than treating a
successful build or headless tests as visual verification. Never close an
existing Globe instance to perform the check; it may be running agents.

Always use the desktop's standard Linux title bar when available. On GNOME
Wayland with XWayland available, launch the release binary in the owner's
normal environment and verify that the desktop draws a single title bar.
Check the packaged build with a project open at normal and narrow widths,
including the top-right toolbar. When only client decorations are available,
keep controls in a separate row above all app content. Test both paths.
