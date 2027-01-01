# Globe for phones

The phone app watches and drives the Globe agents that run on your computer. The protocol is in [docs/remote-protocol.md](../docs/remote-protocol.md).

## Connect and review work

You can pair by code over Tailscale without an account. Turn on phone access in Globe on the computer, then scan its code or type the address and code. Confirm the computer name. In **Settings**, choose **Pair another computer** to add another one.

If the build has a [Globe Connect relay](#globe-connect), you can also choose **Sign in**. Compare the code on both devices before approving a request. The **Globe Connect** page in **Settings** lists the devices on the account. Removing one pairing leaves the other computers and their drafts alone.

- In **Threads**, filter by space, **Needs you**, **Running**, **Unread** or **Pinned**. Search by title or branch. Use **Thread options** to find text in loaded messages and tool output. **Load earlier** extends the search.
- Open a waiting chat to review a command or answer a question. **Allow once** applies only to that request. A text field appears only for a question that accepts a written answer. **Plan first** and **Allow edits** describe permissions set on the computer.
- Choose **Thread options** and **Changes** to inspect the files and open a diff. Staging, discarding and committing stay on the computer.
- In **Main Chat**, choose a project's board, open an agent's task, or use **Open chat** to review the agent's work. Hold a post to copy it. Computers with board actions also offer reactions, replies, pinning and removal of your own posts.
- Use **Edit** to revise an unsent prompt. **Send again** retries the original. If its project disappears, choose another space before sending.

The app checks each computer's supported operations again after reconnecting. A computer can support chats without boards, queue controls or Git review. The Unread filter uses the computer's unread status. The Connect v1 protocol has no command to mark a thread unread.

## Open a project by its link

The phone can also open one shared project at its own HTTPS address. This needs no paired computer and no Globe Connect. It uses T3 protocol 2, the same one that the web app uses, and it stays apart from the paired computers, their drafts and their alerts.

1. Share the project in Globe on the computer over HTTPS and copy its pairing link, `https://HOST/pair#token=…`. The phone must trust the certificate.
2. Choose **Open a project by its link**, on the first page or in **Settings**. Paste the link and choose what the phone may do. Reading chats is always part of it, and everything else starts off.
3. Compare the computer's name and address, then choose **Pair**. The link works once.

Pick a thread to read it, send a message, answer the agent or stop it. A request says what kind it is, such as **Run a command?** or **Change files?**, and how many wait. The phone hides values that look like secrets. For a long request, tap **Show full request before allowing** to read the middle. Any hidden credentials stay hidden. Use the computer to review those values. **Hide** folds the request so that the chat shows. A phone that only reads sees the request and why it can't answer. If the agent's question closes or changes before you answer, what you wrote goes to the message box. Where the computer passes words on with a decline, you can write what the agent should do instead.

**Thread options** on a thread renames, pins or snoozes it, or wakes a snoozed one. **…** on its row in the list pins, snoozes or wakes it. Pinned threads come after those that need you. A change that got no answer isn't sent again. With **Send and approve**, **New thread** starts one: write the first message, choose an installed model, and choose a **Separate copy** (a new Git worktree) or the **Project folder**. It asks before it acts. Sending needs **Send and approve** and a chat that asks before it acts. The tabs over the chat open the **Terminal**, **Repository**, **Automation** and **MCP** tools, and only those that the access covers.

- A **suggestion link** gives a guest read access to the project’s conversations for 15 minutes and allows suggestions on one thread. You can suggest messages there, and the owner reads each one in Globe before sending or declining it. The list says what became of each one, and **Withdraw** takes back one that waits. A suggestion that got no answer goes again only with **Send the same suggestion again**, which the computer takes at most once.
- The phone keeps the access in protected storage until you disconnect, the computer ends it, or it expires, which takes up to a day. A guest's lasts 15 minutes. **Disconnect** also asks the computer to end it, and says so if the computer didn't confirm.
- The code goes out in a request body, and the token only in a header. Neither is ever in an address, and a redirect is refused.
- The connection closes when the app goes to the background or you leave these pages. Drafts stay until the app closes or the access changes.
- A message or change that got no answer is never sent again. The app says that it is unsure and looks for the message in the chat.
- A new thread that got no answer stays on its page until the computer lists it. **Send the same request again** repeats it unchanged, which the computer starts at most once. Nothing repeats by itself.
- The draft of a new thread, and an unconfirmed one, are kept until the app closes or the access changes.

Use **Terminal**, **Repository**, **Automation** or **MCP apps** in an open thread. The [project tools guide](../docs/web.md#project-tools) lists the corresponding host permissions. Interactive apps run in a sandbox. Check the server, tool and arguments before each call. A shell can run commands as the signed-in computer user even outside the project. Grant it only to a trusted device.

`test/direct.test.ts` runs the client against a stand-in for the host. A development build also accepts plain HTTP to `127.0.0.1`. See [production and internal builds](../docs/mobile-release.md) for distribution settings and the release preflight.

## Run it against the practice computer

The practice computer is the real listener and engine with invented projects and a fake agent. It keeps everything in a temporary folder.

```sh
# in the repository root
cargo run -p globe-remote --example practice -- 8787

# in mobile/
pnpm install
pnpm start
```

It prints a pairing link and a code. On the phone app, choose to type them in, with the address `127.0.0.1:8787`. A prompt that says `permission`, `question` or `slow` makes the reply do that. One that says `changes`, in a new thread, leaves changed files in its worktree.

A development build may talk to this computer over plain `ws`. For direct pairing, a release build requires a `ts.net` name over `wss`, so it can't pair with the practice computer.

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
| `plain` | The computer is an older one that has none of the [optional parts](../docs/remote-protocol.md#connect). Again, and it has them |
| `lose` | The next prompt or post gets no answer, so its outcome is unknown |
| `restart` | Globe restarts and keeps the pairing |
| `swap` | The open request is replaced by another |
| `forget` | The next answer arrives too late |
| `ask`, `mention` | An agent asks a question, or mentions you, in `# main-chat` |
| `pause` | The board is paused. Again, and it isn't |
| `finish` | The task that was ready is done, so its page takes no more posts |
| `gone` | The changed files are gone. A file that is still in the list can't be opened |
| `empty` | No projects and no threads |
| `reset` | Back to the start |

It also has a thread with tables, a quote, links, raw HTML and shortened tool output, and a failed turn with an error. "Tidy the settings page" has a paused queue with three prompts, "Rename the color tables" has a lost session, and each project has a settled thread.

"Tidy the settings page" also has changes, in the menu of the thread: an edited, a large, a binary and a new file, one with only new permissions, one that is a single long line, and a deleted one. "Explain how the theme works" has a worktree with no changes. The others have no worktree, so they show a reason.

Each project has a [message board](../docs/remote-protocol.md) with invented agents, one of them from a provider that the app has no logo for. An agent answers what you post a moment later. The name `builder` is taken.

### Globe Connect

Set `EXPO_PUBLIC_GLOBE_RELAY` when bundling the app to choose a relay. The fallback is `RELAY_ADDRESS` in `src/platform.ts`. With neither set, the app does not offer [Globe Connect](../docs/globe-connect.md). A development build also accepts local `http`.

`node scripts/practice-connect.ts` runs the real relay on this computer, with a stand-in for GitHub and two invented computers. Laptop can approve other devices. Box is a server. It needs `pnpm install` in `relay/` too, and keeps everything in a temporary folder.

```sh
# in mobile/, one terminal each
node scripts/practice-connect.ts
EXPO_PUBLIC_GLOBE_RELAY=http://localhost:8797 pnpm start
```

It also starts `practice-host.ts` on port 8787, to pair with by the code `ABCD2345EFGH`. `PORT` moves it. An Android emulator needs `adb reverse` for 8797, 8798 and 8787.

Call a command with `curl 127.0.0.1:8798/NAME`. Start with `first` or `empty`.

| Name | What happens |
| --- | --- |
| `first` | Laptop starts the account and lets Box in. The phone is not on it |
| `empty` | Nobody is on the account. The next to sign in is the first |
| `sign-in` | Signs the phone in without the browser, after "Continue in the browser" |
| `look` | Laptop opens the phone's request and prints the code. Again, and the code is new |
| `approve`, `refuse` | Laptop answers the phone's request |
| `expire` | The phone's sign-in is too old |
| `hold` | The phone stays at "You are signed in". Call it before `sign-in` |
| `ask-laptop`, `ask-box` | A computer signs in and asks to join. The phone can approve it |
| `code` | The code that the asking computer shows |
| `withdraw` | The computers stop asking |
| `laptop-off`, `laptop-on`, `box-off`, `box-on` | Globe stops or starts there |
| `laptop-old` | Globe on Laptop is too old for the app. Again, and it is good |
| `laptop-same` | Laptop says that it is the computer on port 8787. Pair with that one too |
| `alert`, `alert-chat` | Prints a sealed alert of Laptop: about a post, or about a chat that waits. Turn alerts on in the app first |
| `alert-bad` | Prints one that can't be opened |
| `remove` | Laptop removes the phone |
| `unlisted` | The relay says that the phone is not on the list |
| `fork` | Laptop signs two lists, which must never be |
| `newer` | The relay needs a newer app |
| `down` | No connection to the relay |
| `up` | Ends `hold`, `unlisted`, `newer` and `down` |

`relay/test/phone.test.ts` runs the app without its screens against the real relay.

## Checks

```sh
pnpm install --frozen-lockfile
pnpm check   # types and tests
pnpm exec expo export --platform all --output-dir /tmp/globe-phone-export
```

The tests use invented devices, a simulated relay and the shared protocol fixtures. The export checks both JavaScript bundles. It does not install the app, sign in or send notifications.

## Native build

### Android sharing and local alerts

Build a native app with the Android SDK and `pnpm exec expo run:android`. After changing the manifest, share filter or SQLite configuration, run `pnpm exec expo prebuild --platform android` first. Expo Go lacks the local module.

1. Share plain text or a link with Globe. Choose a space, review the text and tap Send. Closing the share leaves your regular new-thread draft alone.
2. Under a computer in **Settings**, turn on **Approvals and questions**. For a specific chat, choose **Notify when reply finishes** in **Thread options**. Android asks for notification permission when needed.
3. Tap a notification to open the chat on its original computer. Android waits for that computer's live thread list. The notification contains no message text.
4. Turn off both types of alerts in **Settings** or unpair to stop watching that computer.

These options start off for each computer. A connected-device service shows an ongoing notification and keeps opted-in connections active. This uses extra battery. Network loss, Android suspending the app or quitting the task can interrupt delivery. Reopen Globe to resume. Android uses the existing thread list over Tailscale or Globe Connect. It does not register a push token.

### iOS simulator

You need Xcode, CocoaPods and about 6 GB of free disk. No Apple account is needed for the simulator.

```sh
npx expo prebuild --platform ios    # writes ios/, which stays out of git
npx expo run:ios                    # Debug build, loads the code from your computer
npx expo run:ios --configuration Release
```

The camera, key storage, haptics and clipboard are native parts. The simulator has no camera, so scan a QR code on a real phone.

### Connected iPhone

With Xcode, CocoaPods and the packages installed, connect one unlocked iPhone with Developer Mode enabled. From `mobile/`, run:

```sh
GLOBE_APPLE_TEAM=YOURTEAM EXPO_PUBLIC_GLOBE_RELAY=https://relay.example.com scripts/iphone.sh
```

Prebuild sets automatic signing for Globe and GlobeAlerts using that team. The script builds Release with Apple Development signing, then installs and opens Globe. Set up the signing assets in Xcode first. Pass `--register` only when you want Xcode to update provisioning in your Apple Developer account, which can register the bundle IDs.

### iPhone alerts

With Globe Connect, open **Settings** and choose the alerts you want. Only enabling alerts requests notification permission. A tap opens the corresponding chat or board post.

`plugins/alerts/` is a config plugin. `npx expo prebuild` puts it in `ios/` as a second target, `GlobeAlerts`, with the bundle id of the app and `.alerts` behind it. iOS starts it for each alert, and it opens what a computer sealed ("Alerts" in [docs/globe-connect.md](../docs/globe-connect.md)). The app leaves it a key of its own in a Keychain group that both share, `group.<bundle id>.alerts`. For an iPhone, both bundle IDs need that App Group, which also grants access to the shared Keychain group. Enable Push Notifications for the app bundle ID. A development provisioning profile uses the APNs sandbox even in Release.

`test/alert-opener.test.ts` runs the Swift that opens an alert, on a Mac. A simulator shows an alert like this:

```sh
curl -s 127.0.0.1:8798/alert | xcrun simctl push booted dev.globe.mobile -
```

`simctl push` doesn't start the extension, so this shows the words from outside the seal. Only an alert that came through Apple shows whether iOS starts it. To try where a tap leads, push what the extension hands on, with the id of a listed computer:

```json
{"aps":{"alert":{"title":"Codex PR tester","body":"Hello"}},"globe":{"by":"<device id>","space":"space-1","entry":72,"task":70}}
```

### The sealed database

Threads, drafts and unsent prompts are in `globe.db`, sealed by SQLCipher. `useSQLCipher` in `app.json` builds it in. An `ios/` or `android/` folder from before that needs `npx expo prebuild` again. Its key is in protected storage, for this phone only. Expo Go has no SQLCipher. There, and in a build without it, the app keeps these things in memory only, and they are gone after a restart.

When upgrading the single-computer app, Globe uses the existing phone-only pairing to move drafts, unsent prompts and the last contact time into the sealed database. It fetches the chats again. The old store is removed after migration. A locked phone defers migration until a later unlocked start. A restored copy without the pairing imports no text.

`test/sealed.test.ts` uses SQLite with simulated key handling. Check the native behavior on each platform with a Release build.

1. Install the version before this one and open a thread. Update. The app starts, and the folder `SQLite` holds `globe.db` and no `ExpoSQLiteStorage`. On the simulator, `xcrun simctl get_app_container booted dev.globe.mobile data` prints the folder that has `Documents/SQLite`.
2. Write a draft, close the app and open it again. The draft is there. `head -c 15 globe.db` does not print `SQLite format 3`, and `strings globe.db globe.db-wal` does not show the draft.
3. Restore a backup of the phone on another phone, and copy one phone directly to another. The app starts there with no threads and no drafts, and keeps new ones after a restart.
4. Lock the phone while the app starts. It starts, and the drafts are there after the next start.
