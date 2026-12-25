# Globe on a server

`globe-server` runs your agents on a Linux machine that is always on. You close your laptop and the agents go on. You set it up once over SSH. After that the server shows up in Globe on your phone and on your computer.

You open no port, and you need no Tailscale.

## What you need

- **A Linux machine that you can reach with SSH.** You can rent one from a hosting company, or use a spare computer. It needs an x86_64 or ARM64 processor. Ubuntu and Debian work well for the steps below.
- **Memory.** Globe itself needs little. The agents need much more, and so do the builds and tests that they run. Claude Code asks for at least 4 GB. Take more if several agents work at the same time or if your project is heavy to build.
- **Disk.** Take what your projects need on your own computer, with all that they download and build. Add some for each extra copy of a project that an agent works in.
- **Globe on your phone or computer**, signed in to Globe Connect. A server can't be your first device.
- **A subscription** for Claude Code or Codex.

The hosting company can reach what is on a rented machine. Put nothing there that it must not see.

## 1. Make a user for Globe

Agents can do whatever their user can do. So don't run them as `root`. If you log in as `root`, make a user first. On Ubuntu and Debian:

```sh
adduser globe
```

Let that user log in with your SSH key. If `root` has your key already, this copies it:

```sh
install -d -m 700 -o globe -g globe /home/globe/.ssh
install -m 600 -o globe -g globe /root/.ssh/authorized_keys /home/globe/.ssh/authorized_keys
```

Then log out, and log in again as the new user:

```sh
ssh globe@<address of the server>
```

Don't switch with `su`. The machine then doesn't treat it as a login, and Globe can't start by itself.

`globe-server` works as `root` too, but it warns you.

## 2. Install the tools

First Git and GitHub's command line. This needs a user that may use `sudo`, so you can also do it as `root` without the word `sudo`.

```sh
sudo apt update
sudo apt install curl git gh
```

Tell Git who you are, and sign in to GitHub:

```sh
git config --global user.name "Your name"
git config --global user.email "you@example.com"
gh auth login
```

Choose HTTPS, and let `gh` sign in Git too. It shows a code and an address. Open the address on any device and type the code there.

Now the agents. You need one of them, or both. Install them as the user that runs Globe.

**Claude Code**

```sh
curl -fsSL https://claude.ai/install.sh | bash
~/.local/bin/claude auth login
```

Open the address that it shows on any device. Sign in, and paste the code back into the terminal.

**Codex**

```sh
curl -fsSL https://chatgpt.com/codex/install.sh | sh
~/.local/bin/codex login --device-auth
```

This needs sign-in with a device code, which you turn on once in the security settings of ChatGPT. Open the address and type the code.

Globe looks for both only in `~/.local/bin`, `/usr/local/bin` and `/usr/bin`. It doesn't find one that a tool such as `nvm` put somewhere else.

Install what your projects need as well, such as Node or Python. Do it before the next step, because Globe remembers then where your shell finds its programs.

## 3. Install Globe

```sh
curl -fsSL https://github.com/alibaduqail/globe-ade/releases/latest/download/install-server.sh | sh
```

It puts one program into `~/.local/bin` and needs no `sudo`. It checks that the download is complete and unchanged. At the end it says what to type next:

```sh
~/.local/bin/globe-server up
```

After your next login, `globe-server` is enough on most machines.

## 4. Start it and join

`globe-server up` starts Globe and shows an address and a QR code. Then:

1. Open the address on your phone or computer, and sign in with GitHub.
2. Globe on your phone or computer now asks about the new device. Open that request.
3. Both show a number with six digits. Compare them. If they are the same, type `y` on the server.
4. Approve the request on your phone or computer.

If the numbers differ, type `n`. Then somebody else may be trying to join, and nothing is shared.

You can run `globe-server up` as often as you like. It repairs what is missing and changes nothing else.

If it says that Globe runs only while you are logged in, run the line with `sudo` that it shows. You do that once.

## 5. Add a project

Get your project, and tell Globe about it:

```sh
gh repo clone you/your-project
globe-server add your-project
```

It now appears under this server on your other devices. Start a thread there.

`globe-server remove your-project` takes it off the list. It deletes nothing. If you add it again, its threads are back.

## Look after it

| Command | What it does |
| --- | --- |
| `globe-server status` | Says what runs, what is missing and how to fix it |
| `globe-server update` | Gets the newest version. If agents work, it asks whether to wait for them |
| `globe-server down` | Stops Globe and its agents. It doesn't start again until you run `up` |
| `globe-server leave` | Leaves Globe Connect and deletes the keys. Globe goes on running |

After a restart of the machine, Globe starts by itself. A turn that was running is interrupted. Prompts that were waiting are kept, but they don't start by themselves. Open the thread in Globe on your phone and tap **Resume**. There you can also edit a prompt or take it out.

Update the machine too, with `sudo apt update` and `sudo apt upgrade`.

**If something is wrong**, begin with `globe-server status`. The system also keeps a log of starts and stops:

```sh
journalctl --user -u globe-server
```

**If an agent doesn't find a program** that you installed later, let Globe look again. This stops running agents:

```sh
globe-server down
rm ~/.config/systemd/user/globe-server.service
globe-server up
```

**In a container, or on Linux without systemd**, nothing can start Globe for you. Make `globe-server run` the command of the container. Then run `globe-server up` in a second terminal to join.

## Remove it

```sh
globe-server leave
globe-server down
rm ~/.local/bin/globe-server
rm ~/.config/systemd/user/globe-server.service
```

Your projects stay. Your threads stay too, in `~/.local/share/globe-server`. Delete that folder if you don't want them any more.

If you can't reach the server any more, remove it in Globe on your phone or computer, in the list of devices. It is cut off at once.

## What Globe Connect can see

Globe Connect helps your devices to find each other. Everything they say to each other is sealed with keys that only your devices have.

- **It sees** the names of your devices, their public keys, their IP addresses, and when and how much they send. For a short time after you sign in it also keeps your GitHub user name.
- **It can't see** your prompts, your code or what agents answer. It can't send a prompt or approve a command.

A server can't open your other devices, and it can't approve new ones. Somebody who breaks into your server gets that server, and not your laptop.

[Globe Connect](globe-connect.md) has the details.
