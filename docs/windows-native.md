# Run Globe ADE natively on Windows

`GlobeNative.exe` is a native Windows workspace client for a private `globe serve --web-dist` host. It uses .NET 10 WinForms and Microsoft Edge WebView2 without WSL.

## Requirements

- 64-bit Windows (`x86_64`).
- Microsoft Edge WebView2 Evergreen Runtime installed on the Windows machine. `GlobeNative.exe` bundles its .NET 10 runtime and never installs WebView2 or background services automatically.
- A running private Globe host started with `--web-dist` over HTTPS or loopback.

## Start the Globe host

On the machine hosting your project, start `globe serve` with `--web-dist` and either `--web-pair` or `--guest`, as described in [the web companion guide](web.md):

```sh
globe serve --project "/absolute/path/to/your/project" --web-dist "/path/to/web" --web-pair --operate
```

For remote access from Windows, publish the host over HTTPS using `--tailscale` or `--https-origin`. For local access on the same machine, use the printed loopback address (`http://127.0.0.1:<port>`).

## Connect and pair

1. Extract `globe-<version>-windows-native-x86_64.zip` into a permanent folder and run `GlobeNative.exe`.
2. Enter only the server origin (for example `https://studio.tail-net.ts.net:8443` or `http://127.0.0.1:8790`) and select **Connect**.
3. When Globe displays **Pair this browser**, paste your one-time pairing link or code into Globe's masked pairing field and select **Pair**.

You can also prefill the server origin from PowerShell without passing any pairing token on the command line:

```powershell
.\GlobeNative.exe --origin https://studio.tail-net.ts.net:8443
```

## Security boundaries

- **HTTPS or loopback only.** Remote `http://` hosts, wildcard/multicast/broadcast/link-local addresses, credentials in URLs, non-root paths, and non-HTTP schemes are rejected.
- **Strict origin pinning.** Top-level navigation stays on `/` at the selected origin. Only the host's sandboxed MCP app route can open in a frame. Pop-ups, file downloads, cross-origin resources and cross-origin WebSockets are blocked.
- **No native bridges.** WebView2 host objects, `WebMessage` bridges, default script dialogs, DevTools, password autosave, general autofill, external file drops, and OS primary-account single sign-on are disabled.
- **No link token leakage.** Pairing links and tokens are rejected from the origin input, command-line arguments, window title, and saved server catalog.
- **All device permissions denied.** Camera, microphone, geolocation, notifications, clipboard read, file read/write, and local network permission prompts are denied and never saved in the profile.
- **Isolated profiles and sign out.** Each server origin uses its own WebView2 profile directory under `%LOCALAPPDATA%\GlobeADE\Native\Profiles`. Select **Sign out & clear** in the top bar to delete cookies, cache, and local session data for that server, or **Clear all profiles** from the Connect screen.

## Build, test, and package from source

From 64-bit PowerShell on Windows with the .NET 10 SDK installed:

```powershell
./windows/native/build.ps1 -Test -Package
```

Policy unit tests run deterministically without installing WebView2. The packager outputs `target/dist/globe-<version>-windows-native-x86_64.zip` containing `GlobeNative.exe` at the archive root alongside `LICENSE`, `README.txt`, and `THIRD_PARTY_NOTICES.txt`.
