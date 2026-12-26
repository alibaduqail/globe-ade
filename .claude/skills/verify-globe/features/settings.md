# Settings

Open Settings from the sidebar, the macOS app menu or ⌘,. Use Done or Esc to return to the previous page. Up and Down change pages, and Tab reaches what is on them. Settings should ignore project swipes.

## Checks

- `cargo test shell::` checks keyboard navigation, space switching, theme isolation and cancellation in the sign-in UI. Headless tests do not run provider commands.
- `cargo test accounts::` checks status parsing and subprocess cleanup with local test commands.
- On macOS, open **Accounts** to check the sign-ins that Claude Code and Codex report. A tool that reports API key use should not show a subscription. No email, organization ID or key fragment should appear. Below the accounts are the switches for the user's own Claude Code setup, and what leaves the computer. After a change to how Claude Code starts, or an update of it, run `cargo test --locked -p globe-core --test hostile_repository -- --ignored`. It uses no account.
- **Notifications** has one switch for notifications, the Dock number and the bounce. `cargo test -p globe --lib attention` checks what Globe hands to the system. Only the packaged app can show a notification on a Mac.
- **Usage** shows the limits that Claude Code and Codex report, and the tokens in `usage.jsonl` of the data folder. `cargo test -p globe --lib usage` checks the sums, the ranges and the marks under the composer. In the real app, compare the limits with `/usage` in Claude Code, and send one prompt to see the counts grow.
- **Keyboard shortcuts**, or ⌘/, lists every shortcut from the table that binds them.

- `cargo test shell::connect` and `cargo test shell::phone` check the page for phones and computers without a relay or Tailscale. In a build without the address of a relay the page is called **Phone access** and shows only the way over Tailscale. For pictures of every state and a run against the practice relay, see "Looking at every state" in `docs/globe-connect.md`.

## Selectors

- Navigation uses `settings`, `settings-panel`, `appearance`, `spaces`, `import-projects`, `subscriptions`, `phone`, `notifications`, `shortcuts` and `done`.
- Appearance uses `Top-0` through `Top-7`, `Bottom-0` through `Bottom-7`, `dither` and `reset-theme`. Test a rim click, vertical drag beyond the dial, Esc cancellation, double-click reset and keyboard adjustments. `cargo test theme::` covers migration of Smooth, Fine and Bold to 0%, 50% and 100%.
- Spaces uses `add-space`, `activate-0` and subsequent indices for inactive spaces, and `remove` for the active one when multiple spaces exist. Removing asks first while an agent works there.
- Usage uses `usage-settings`, `usage-panel`, `refresh-usage`, `usage-days-0` through `usage-days-2` and `usage-day-0` and up, the oldest first. The line under a composer has `context` and `plan-limit`, which open the page.
- Notifications uses `notify-switch`, and Keyboard shortcuts `shortcuts-list`.
- Accounts uses `accounts`, `install-Codex`, `copy-install-Codex`, `claude-own-setup`, `own-skills`, `own-programs`, `what-leaves`, `needs-cli` when neither CLI is installed, `refresh`, and provider-specific selectors such as `sign-in-Claude Code`, `cancel-Claude Code` and `signed-in-Codex`.
- Phones and computers uses `globe-connect`, `connect-switch`, `connect-state`, `connect-code`, `connect-link`, `connect-joining`, `connect-notice`, `asks-to-join`, `join-sheet`, `connect-device-0` and subsequent indices, and `connect-tailscale`, which unfolds `phone-access`. That one has `phone-switch`, `phone-state`, `pair-phone`, `pair-qr`, `phone-device-0` and `remove-phone-0`.
