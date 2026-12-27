# Globe for phones

The phone app watches and drives the Globe agents that run on your computer. The protocol is in [docs/remote-protocol.md](../docs/remote-protocol.md).

## Android development builds

Android registers the bundled Ionicons font as `ionicons` at startup so drawing
icons works even when Metro cannot serve the font. If your development app
predates this change, regenerate the Android project and install the new build
once. Run these commands from `mobile/` with your Android device connected.

```sh
pnpm install --frozen-lockfile
pnpm exec expo prebuild --platform android --no-install
pnpm exec expo run:android
```

For a USB connection to Metro, run `adb reverse tcp:8081 tcp:8081`. The debug
app still needs Metro for JavaScript.

## Run it against the practice computer

The practice computer is the real listener and engine with invented projects and a fake agent. It keeps everything in a temporary folder.

```sh
# in the repository root
cargo run -p globe-remote --example practice -- 8787

# in mobile/
pnpm install
pnpm start
```

It prints a pairing link and a code. On the phone app, choose to type them in, with the address `127.0.0.1:8787`. A prompt that says `permission`, `question` or `slow` makes the reply do that.

A development build may talk to this computer over plain `ws`. A release build only talks to a `ts.net` name over `wss`, so it can't pair with the practice computer.

An Android emulator needs `adb reverse tcp:8787 tcp:8787` first.

A pairing link opens a native Debug build on the iOS simulator like this:

```sh
xcrun simctl openurl booted 'globe://127.0.0.1:8787/pair#code=THECODE'
```

The practice computer's folder is new each time, so after you restart it the app says a different computer answered. Unpair in Settings, then pair again.

### States it can't be brought to

`node scripts/practice-host.ts` is a small stand-in on the same port for the rest. Pair with the link it prints, then call one of these with `curl 127.0.0.1:8787/NAME`:

| Name | What the app sees |
| --- | --- |
| `old`, `new` | The computer speaks an older or newer protocol |
| `lose` | The next prompt gets no answer, so its outcome is unknown |
| `restart` | Globe restarts and keeps the pairing |
| `swap` | The open request is replaced by another |
| `forget` | The next answer arrives too late |
| `empty` | No projects and no threads |
| `reset` | Back to the start |

It also has a thread with tables, a quote, links, raw HTML and shortened tool output, and a failed turn with an error.

## Sign in from Android or iOS

Open **Settings → AI subscriptions → OpenAI · Codex** on the paired phone.
Globe checks the Codex CLI on the paired computer. An existing ChatGPT
sign-in appears here automatically. For a signed-out account, choose
**Sign in with ChatGPT**, then **Continue with ChatGPT**. Enter the code on
OpenAI’s site and return to Globe. The phone can cancel the pending request.
The paired computer keeps the Codex credentials. This flow needs a desktop
build advertising `codex_account` and a Codex CLI with device authorization
enabled. [OpenAI’s device sign-in guide](https://developers.openai.com/codex/auth/)

Choose **Sign in with GitHub** in Settings or GitHub. For first-time setup,
register a GitHub OAuth app, enable **Device Flow**, and enter the public
client ID. Use the register button on the phone or
[GitHub’s OAuth app settings](https://github.com/settings/developers).
The phone remembers the client ID. Leave private access off for public
repositories or switch it on to request the broader `repo` scope.
Request a code and enter it at **Continue on GitHub**. Return to Globe after
approval. Both tabs share the verified session. Sign out to clear this phone’s
session or revoke the app under GitHub’s authorized applications.

## GitHub on Android and iOS

Open **GitHub** and enter `owner/repository`. From a thread, tap the pull request icon to filter by its branch. You choose the repository because the paired computer sends a branch name and space, but no remote URL. Clear the branch filter to browse the whole repository.

Public browsing works without signing in. To use a fine-grained token instead of OAuth, enter it in the optional token field and open the repository. Disconnect clears that repository session. Use Sign out of GitHub to clear OAuth access on this phone.

- Filter pull requests by state and draft status. Search each page by title, number, author, label or branch. The issues list skips pull requests, so a page can have fewer than 30 issues.
- Open a pull request to see the conversation, reviews, inline comments, patches and check runs. Each detail list shows up to 100 items. Open the original on GitHub for the full history.
- Use **Files** to read repository files and **Branches & commits** to inspect history and diffs. These views use the pushed branch or the repository’s default branch.
- With write access, post comments, open issues and create draft or ready pull requests from a pushed source branch. Confirm each submission on the phone.

**Thread tools and details** offers editable agent prompts for reviewing the local worktree, running a command and planning a commit, push and PR. You send each prompt yourself. Side chat starts a new thread in the same space.

**Activity** groups threads by project using each thread’s last activity time. Tap a project to filter Threads or a title to open the chat. You can customize thread rows in **Settings** and star models in the model picker. These display choices are local to the phone.

## Checks

```sh
pnpm check   # types and tests
```

## Native build

You need Xcode, CocoaPods and about 6 GB of free disk. No Apple account is needed for the simulator.

```sh
npx expo prebuild --platform ios    # writes ios/, which stays out of git
npx expo run:ios                    # Debug build, loads the code from your computer
npx expo run:ios --configuration Release
```

The camera, key storage, haptics and clipboard are native parts. The simulator has no camera, so scan a QR code on a real phone.
