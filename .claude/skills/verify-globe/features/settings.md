# Settings

Open Settings from the sidebar, the macOS app menu or ⌘,. Use Done or Esc to return to the previous page. Settings should ignore project swipes.

## Checks

- `cargo test shell::` checks keyboard navigation, space switching, theme isolation and cancellation in the sign-in UI. Headless tests do not run provider commands.
- `cargo test accounts::` checks status parsing and subprocess cleanup with local test commands.
- On macOS, open **AI subscriptions** to check the sign-ins that Claude Code and Codex report. A tool that reports API key use should not show a subscription. No email, organization ID or key fragment should appear.

## Selectors

- Navigation uses `settings`, `settings-panel`, `appearance`, `spaces`, `subscriptions`, `phone`, `username` and `done`. `username` is there only with a host.
- Appearance uses `Top-0` through `Top-7`, `Bottom-0` through `Bottom-7`, `dither` and `reset-theme`. Test a rim click, vertical drag beyond the dial, Esc cancellation, double-click reset and keyboard adjustments. `cargo test theme::` covers migration of Smooth, Fine and Bold to 0%, 50% and 100%.
- Spaces uses `add-space`, `activate-0` and subsequent indices for inactive spaces, and `remove` for the active one when multiple spaces exist.
- AI subscriptions uses `accounts`, `needs-cli` when neither CLI is installed, `refresh`, and provider-specific selectors such as `sign-in-Claude Code`, `cancel-Claude Code` and `signed-in-Codex`.
