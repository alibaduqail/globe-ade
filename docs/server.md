# Globe on a server

`globe-server` runs your agents on a Linux machine that is always on. You close your laptop and the agents go on. You set it up once over SSH. After that the server shows up in Globe on your phone and on your computer.

Globe Server starts agents without project instructions from `CLAUDE.md` or `AGENTS.md`. A server has no space setting that grants permission to read those files.

Globe uses an outgoing internet connection. You need incoming SSH access to set it up. You do not need to open a port for Globe.

## What you need

- **A Linux machine with SSH and systemd.** Choose a current Ubuntu Server LTS or Debian image on an x86_64 or ARM64 machine. A rented server often has an administrator login and no desktop. Use your host's setup page to add your SSH public key and get the address and login name. On a spare machine, [set up OpenSSH](https://ubuntu.com/server/docs/how-to/security/openssh-server/) first, leave the machine powered on and turn off its automatic suspend.
- **Memory.** Globe itself needs little. The agents need much more, and so do the builds and tests that they run. Claude Code asks for at least 4 GB. Start with 8 GB if a few agents will work at once. Builds may need more. A rented machine can cost money while it is powered off too.
- **Disk.** Take what your projects need on your own computer, with all that they download and build. Add some for each extra copy of a project that an agent works in.
- **Globe on your phone or computer**, signed in to Globe Connect on the same relay this server will use. A server can't be your first device. If you run your own relay, have its full HTTPS address ready and get a phone or computer build configured for it before you start.
- **An account for Claude Code or Codex.** With a subscription, the agents use its limits. With an API key, you pay for what they use.

The hosting company can reach what is on a rented machine. Put nothing there that it must not see.

## 1. Make a user for Globe

Agents can do whatever their Linux user can do. Give Globe its own user without administrator rights.

On your own computer, open Terminal or PowerShell. Use the SSH command from your hosting company to connect as the administrator. If SSH asks about the server's identity, compare its fingerprint with the host's instructions or console before accepting. In this SSH session, run the commands below. If the login name is `root`, leave off `sudo` on each line. These steps assume your administrator login already works with an SSH key in `~/.ssh/authorized_keys`.

```sh
sudo apt update
sudo apt install ca-certificates curl git gh
sudo adduser globe
sudo install -d -m 700 -o globe -g globe /home/globe/.ssh
sudo install -m 600 -o globe -g globe "$HOME/.ssh/authorized_keys" /home/globe/.ssh/authorized_keys
sudo loginctl enable-linger globe
```

For `adduser`, set a strong password and save it. Terminal does not show the password as you type it. Press Enter to skip the optional contact details. If the key file is missing, ask your host how to install your own **public** SSH key for the `globe` user. Keep this administrator session open until the new login works.

Open a second Terminal or PowerShell window on your own computer. Replace `SERVER_ADDRESS` with the server's address and press Enter:

```sh
ssh globe@SERVER_ADDRESS
```

Run the rest of the setup in this second window. Use a direct SSH login so systemd starts the user's session. Check it with `systemctl --user show-environment`. If it says it cannot connect to the bus, have the administrator check that the image runs systemd and has PAM login support for SSH before you continue. Linger lets the service stay up after logout and start at boot.

## 2. Install the tools

If your projects are on GitHub, tell Git who you are and sign in. Use your own name and commit email in the first two lines. You can get a private commit email in your GitHub email settings.

```sh
git config --global user.name "Your name"
git config --global user.email "you@example.com"
gh auth login
```

Choose **GitHub.com**, **HTTPS**, and **Yes** to authenticate Git. Choose **Login with a web browser**. If the server cannot open a browser, open the printed address on your own device and type the code there. For a private organization repository, you may need the owner's approval or your organization's single sign-on.

Now the agents. You need one of them, or both. Install them as the user that runs Globe.

**Claude Code**

```sh
curl -fsSL https://claude.ai/install.sh | bash
~/.local/bin/claude auth login
```

Open the printed address in a browser on your own device. Sign in and paste the code the browser gives you into the SSH terminal. If instructed to use `/login`, open `~/.local/bin/claude` and enter `/login` there. The native install updates in the background. Run `~/.local/bin/claude update` for an immediate update.

**Codex**

```sh
curl -fsSL https://chatgpt.com/codex/install.sh | sh
~/.local/bin/codex login --device-auth
```

Before running the sign-in command, enable device code login in ChatGPT's **Settings > Security**. For a work account, a workspace administrator may have to enable it. Open the address printed by Codex on your own device, sign in, and enter the code. If device login is unavailable, see [Codex sign-in on a remote machine](https://learn.chatgpt.com/docs/auth). Run the same install command again to update.

The installers above put the commands in `~/.local/bin`, where Globe can find them. Globe also checks `/usr/local/bin` and `/usr/bin`. An installation only inside a version manager's folder may be missed.

Install what your projects need as well, such as Node or Python. Do it before the next step, because Globe remembers then where your shell finds its programs.

## 3. Install Globe

Use a published Globe release with Linux server downloads. If there is no such release yet, ask the person who supplies Globe for one before continuing.

```sh
curl -fsSL https://github.com/alibaduqail/globe-ade/releases/latest/download/install-server.sh -o globe-install.sh && sh globe-install.sh
```

The installer checks the archive against the published checksum. Wait for `globe-server is installed in` and a `Next:` line. If the download fails, stop and check that the release has the installer, your Linux archive and its checksum.

Make the command available in this SSH window:

```sh
export PATH="$HOME/.local/bin:$PATH"
globe-server --version
```

If a later SSH window cannot find `globe-server`, run the export line again.

## 4. Start it and join

Run `globe-server up` in the SSH terminal. If you use your own relay, replace the example address below and run this form instead on first setup:

```sh
GLOBE_RELAY=https://relay.example.com globe-server up
```

If Globe says `This build has no Globe Connect yet.`, check that the server has the relay address or ask for a build configured for it. For a new join, Globe prints `Open this on your phone or computer to sign in:` and shows a QR code in the terminal.

1. Open the printed link in your own browser or scan the QR code. Sign in with the same provider and account you used on your existing Globe device. When the page says `Go back to Globe`, you can close it.
2. Open the new device request in Globe on the device already signed in.
3. Compare the six digits on both screens. If they match, type `y` and press Enter at the prompt on the server.
4. When the terminal says `Now approve it there.`, approve on your phone or computer. Wait for `This server is on Globe Connect`.

If the numbers differ, type `n` and press Enter. Start again from the server only when you recognize the request.

Check `globe-server status`. Look for `It starts by itself when the machine does.` If it says Globe only runs while you are logged in, run `sudo loginctl enable-linger globe` from the administrator session. Leave off `sudo` as root. Check status again before closing both SSH windows.

## 5. Add a project

Get your project and tell Globe about it. Replace `OWNER` and `PROJECT` with the two parts of your GitHub repository name. Use the same `PROJECT` in both lines:

```sh
gh repo clone OWNER/PROJECT
globe-server add PROJECT
```

It now appears under this server on your other devices. Start a thread there.

`globe-server remove PROJECT` takes the project off the list. If agents are busy there, it asks before stopping them. The folder and threads stay on disk. If you add it again, its threads are back.

## Look after it

| Command | What it does |
| --- | --- |
| `globe-server status` | Says what runs, what is missing and how to fix it |
| `globe-server update` | Gets the newest version. If agents are working, choose `finish` or `now`. Agents waiting for your answer stop either way |
| `globe-server down` | Stops Globe and its agents. It doesn't start again until you run `up` |
| `globe-server leave` | Leaves Globe Connect and deletes the keys while the host is running. Local Globe keeps running |

After a restart of the machine, Globe starts by itself if status says it starts with the machine. A turn that was running is interrupted. Prompts that were waiting are kept, but they don't start by themselves. Open the thread in Globe on your phone and tap **Resume**. There you can also edit a prompt or take it out.

Use the administrator login for `sudo apt update` and `sudo apt upgrade`. Leave off `sudo` as root.

**If something is wrong**, begin with `globe-server status`. The system also keeps a log of starts and stops:

```sh
journalctl --user -u globe-server --no-pager
```

**If an agent doesn't find a program** you installed later, first check that your SSH shell finds it. Then let Globe save that shell's PATH again. This stops running agents. If you set a custom `GLOBE_RELAY` above, use the same form of the `up` command here:

```sh
globe-server down
rm ~/.config/systemd/user/globe-server.service
globe-server up
```

**In a container, or on Linux without systemd**, have your container or service manager keep `globe-server run` running. To join, use `globe-server up` in a second interactive terminal in the same container or machine, as the same user with the same data folder. Set `GLOBE_RELAY` for the process running `globe-server run` if you use your own relay.

## Remove it

Run these commands as the Globe user. Leave while Globe is still running. If the server is unavailable, remove it from a device already signed in instead.

```sh
globe-server leave
globe-server down
rm ~/.local/bin/globe-server
rm -f ~/.config/systemd/user/globe-server.service
systemctl --user daemon-reload
```

Skip the last line if the machine has no systemd. Your projects and Globe threads stay. The default data folder is `~/.local/share/globe-server`. If you set an absolute `XDG_DATA_HOME`, look under that folder instead. Deleting the data folder permanently removes the threads it holds. If this was a rented server you no longer need, back up what you want to keep and delete the machine in the host's dashboard to stop the server charge.

If you can't reach the server any more, remove it in Globe on your phone or computer, in the list of devices. It is cut off at once.

## What Globe Connect can see

Globe Connect helps your devices to find each other. Everything they say to each other is sealed with keys that only your devices have.

- **It sees** the names of your devices, their public keys, their IP addresses, and when and how much they send. For a short time after you sign in it also keeps your GitHub user name.
- **It can't see** your prompts, your code or what agents answer. It can't send a prompt or approve a command.

A server can't open your other devices, and it can't approve new ones. Somebody who breaks into your server gets that server, and not your laptop.

[Globe Connect](globe-connect.md) has the details.
