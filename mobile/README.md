# Globe for phones

The phone app watches and drives the Globe agents that run on your computer. The protocol is in [docs/remote-protocol.md](../docs/remote-protocol.md).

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


## Android sharing and alerts

Build a native app with `pnpm exec expo run:android`. After changing the Android
manifest or share filters, run `pnpm exec expo prebuild --platform android` first.
Expo Go lacks the local Android module.

- Share text or a link from another app with Globe. Check the space and edit the
  new prompt before sending it. Closing the shared draft leaves your regular draft alone.
- In Settings, enable **Approvals and questions**. In a thread’s **…** menu,
  choose **Notify when reply finishes** for that thread. Answer a request on
  the computer to dismiss its alert. Tap an alert to open the thread.
- Both options use the paired computer’s thread list over the existing connection.
  A connected-device service displays an ongoing notification while watching.
  It holds no pairing secret. Network loss, Android suspending or stopping the app,
  or quitting the task can delay or interrupt alerts. Open Globe to resume.
  Turning both options off or unpairing stops the service.
- To flag a thread for later, use **… → Mark unread** on a computer that
  advertises `mark_unread`. Check the **Unread** filter and the computer’s list.
