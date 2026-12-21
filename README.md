<img src="assets/icon.svg" align="right" width="72" height="72" alt="">

# Globe

Globe is a desktop app for working with Claude Code and Codex. Open a project folder and ask an agent to explain the code, fix a bug, or add a feature.

Each project has its own space with pinned chats, a default model and a map of how its files connect. Swipe sideways in the sidebar to switch projects while agents keep working.

![Globe showing three chats for a bakery website and a map of its files. In the open chat, Claude suggests a change to Saturday's closing time.](assets/globe-example.png)

*In this sample chat, Claude shows how one edit would update the bakery's hours on two pages.*

## Try Globe on your Mac

Globe runs on Macs with Apple silicon. You can explore the file map and read the built-in example without signing in.

<details>
<summary>Build and open Globe</summary>

In Terminal, run `xcode-select --install` to install the Xcode Command Line Tools. Install [Rust using rustup](https://rustup.rs/), then open a new Terminal window and run these commands.

```sh
git clone https://github.com/alibaduqail/globe-ade.git
cd globe-ade
cargo run --locked
```

The first build can take a few minutes. To open Globe from Finder later, run `scripts/bundle.sh` in the same folder. It creates `target/release/Globe ADE.app`.

</details>

## Try Globe on Linux

The Linux build supports Wayland and X11. Install Rust with [rustup](https://rustup.rs/) and, on Ubuntu, the build and graphics dependencies:

```sh
sudo apt install build-essential pkg-config sqlite3 libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libfontconfig1-dev libfreetype-dev libvulkan1 mesa-vulkan-drivers
cargo run --locked
```

Run these commands from the project directory. The first build can take several minutes. Linux shortcuts use Ctrl in place of Command; for example, Ctrl+N opens a new thread and Ctrl+, opens settings. Globe looks for Claude Code and Codex in `/usr/bin`, `/usr/local/bin`, and `~/.local/bin`.

Use the account for the agent you want to run.

1. Install [Claude Code](https://code.claude.com/docs/en/quickstart) or [Codex](https://developers.openai.com/codex/cli/). In Globe, open **Settings**, then **AI subscriptions**, and sign in if needed.
2. Click **+ Project** and choose your project folder.
3. Click **New thread**, choose a model beside **Send**, and ask, "What does this project do, and which file should I read first?"

Click **Project graph** to open the map. Rotate the globe and hover over a file to see its connections.

To change project colors, open **Settings** and choose **Appearance**. On macOS, you can also change Globe's Dock icon there.

## Make a space your own

Click the project name to set its name, symbol and default model. Reorder spaces in **Settings → Spaces**. Use **Control+Tab** to cycle through them or **Command+1** through **Command+9** on macOS (Ctrl+1 through Ctrl+9 on Linux) to jump directly. **Pin** keeps a chat at the top of its space.

Every composer has its own model picker. Search for a model or enter an exact model ID and choose its provider. You can return to **Use space default**. Changing models during a reply affects the next prompt.

Switching providers keeps the transcript and working folder but starts a fresh provider session. To give the new agent context, click **Insert last exchange**. Review or edit the text before sending. Globe never transfers earlier messages automatically.

## Before an agent makes changes

Check which folder the agent will work in.

- **With Git**, Globe gives each new chat a separate folder based on the last version you saved in Git. Newer edits stay in your original folder. When the agent finishes, click **Changes** to review its work.
- **Without Git**, agents edit files directly in the folder you opened. All chats for that project share those files.

Agents can take some actions without asking. When an agent asks for permission, choose **Allow once** or **Deny**. Clicking **Stop** interrupts the agent. It doesn't undo earlier edits.

Globe saves your chats on your computer without encrypting them. Each provider can send your messages and relevant project content to its online service.

GitHub Actions builds an ad-hoc signed macOS app and a Linux x86-64 binary. Download them from the artifacts attached to a successful CI run. The Linux binary requires compatible system graphics libraries; the macOS app is not notarized.

---

Created in [T3 Code](https://t3.codes/).
