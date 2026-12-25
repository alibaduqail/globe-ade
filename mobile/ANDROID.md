# Globe on Android

The phone app is a React Native and Expo app shared by iOS and Android. Android
already has configuration and platform-specific code, but it still needs to be
built and tested on Android. Start with the existing app in `mobile/` rather
than a separate implementation.

## Architecture

The phone is a remote control for Globe on a computer. The computer owns the
projects, worktrees, agent processes and conversation state; the phone pairs
with it, sends requests and displays updates. It does not run Claude Code or
Codex locally.

```text
React Native screens
        ↓
Mobile client: state, cache and outbox
        ↓
WebSocket connection and remote protocol
        ↓
Globe desktop listener → engine → coding agents
```

- `App.tsx` and `src/screens/` contain navigation, pairing, threads, the
  composer, model selection and settings. `src/ui/` holds shared controls and
  platform-specific navigation presentation.
- `src/client.ts` owns the state the screens subscribe to: connection, spaces,
  threads, open conversations and pending prompts.
- `src/connection.ts` owns the socket, sign-in, reconnects and timeouts.
  `src/protocol.ts` defines and validates the messages. The desktop contract is
  [the remote protocol](../docs/remote-protocol.md).
- `src/storage.ts` stores drafts and a bounded cache. `src/outbox.ts` tracks
  submitted prompts and their outcomes, including uncertain outcomes after a
  disconnect. Pairing credentials are kept separately in protected storage.
- `src/platform.ts` connects the shared client to Expo's secure storage,
  SQLite, network and app lifecycle APIs. `app.json` contains the Android
  package ID, adaptive icon and backup setting.

## Build a development app

Install Node and pnpm using the versions in `package.json`, plus a Java JDK,
Android Studio, the Android SDK and an Android emulator or a connected device.
Configure the Android SDK for your shell and start an emulator before running:

```sh
cd mobile
pnpm install --frozen-lockfile
pnpm check
pnpm exec expo run:android
```

`expo run:android` generates the native Android project if needed, builds the
development app and installs it on the available emulator or device. Use
`pnpm start` to start the JavaScript development server separately when needed.
These commands have not yet been verified on this machine.

## Exercise it against the practice host

The practice host uses temporary data and a fake agent. In another terminal,
from the repository root:

```sh
. "$HOME/.cargo/env"
cargo run -p globe-remote --example practice -- 8787
```

For an Android emulator, forward the port before pairing:

```sh
adb reverse tcp:8787 tcp:8787
```

In the development app, enter `127.0.0.1:8787` and the code printed by the
practice host. A development build can use plain `ws` for this host. A release
build requires `wss` and a Tailscale `ts.net` address. See the
[phone README](README.md) for test prompts and more practice-host states.

## Android verification

After the first successful build, test pairing by camera and by typing a code;
thread creation and model selection; sending and queueing prompts; permission
requests and Stop; reconnecting after network loss; and returning from the
background. Check keyboard and navigation behavior, text scaling, and secure
storage on a real device as well as the emulator. Run `pnpm check` after changes.
