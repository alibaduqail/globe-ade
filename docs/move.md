# Take a conversation to another computer

Globe can take an idle conversation to another computer with its unpushed commits and working files. You review it on both computers. Send a package over an existing SSH connection or carry a private file yourself.

## Before you start

- Both computers have the project open in Globe as a Git repository, and run compatible builds.
- The second computer has the commit that the work is based on. Push or fetch it first. Import names a commit that is missing.
- **Share history with providers and tools** is on above the composer. This setting also lets new provider sessions, side chats and tools read earlier messages. Managed policy allows linked environments on both computers.
- Wait until the conversation has no active reply, question, queued message, goal or background task. No other conversation can be working in the same checkout.

## Use the desktop

1. On the first computer, open the conversation and choose **Move conversation** in Settings or the command palette. Select **Export to file…** and choose a new file outside the project and its checkout.
2. Check the file path, messages, commits and working files. Scroll through the review and select **Write move file**. Keep the receipt so you can compare the fingerprint.
3. Carry the private `.globe-move` file to the other computer. Open the destination project there, choose **Move conversation** and select **Import file…**.
4. Check the destination and compare the fingerprint with the export receipt. Review the contents before selecting **Import conversation**. Select **Open conversation** to see the result.
5. Delete the move file from both computers when you're done. Anyone with the file can read its contents.

**Cancel** or **Escape** discards a pending review. An approved write continues if you close Settings. Reopen **Move conversation** for its receipt. If the file or destination folder changes before you approve, start again with a fresh review. Use the CLI to select individual files or send a package directly.

## Send over SSH

On the first computer run `globe move send THREAD --to name@host`. Use a host you already know, with a verified OpenSSH key and key-based sign-in. Add `--port 2222` for a different port. The other computer needs a compatible `globe` command on the SSH session’s PATH.

Review the destination, conversation and changed paths before typing `send`. Globe sends one package over SSH. The receiving command stores it under its fingerprint in the private Globe profile. It never starts an agent, applies files, or decides which project to use.

On the other computer run `globe move inbox`. Compare the fingerprint with the receipt printed by the sender. Use `globe move accept FINGERPRINT --project /absolute/project/path`, read the review, and type `import` to continue. If the sender lost its connection before the receipt, check the inbox first. A retry of the same package stores one copy.

The inbox holds at most 16 files. They are private and unencrypted on disk. Remove the corresponding `.globe-move` file from the folder shown by `globe move inbox` after importing.

## Carry a file with the CLI

1. On the first computer, run `globe thread list` to find the thread, then `globe move export THREAD ~/work.globe-move`.
2. Read the messages, commits and file names it shows. Type `export` to write the file.
3. Copy the file to the second computer.
4. There, run `globe move import ~/work.globe-move --project /absolute/project/path`.
5. Compare the fingerprint with the one that export printed. Type `import` to create the conversation.
6. Delete the file from both computers.

Use `--only PATH` once for each working file to take along, or `--commits-only` for none. Unpushed commits always go along, complete. Both commands need a terminal, because a person has to agree.

## What arrives

A new, idle conversation in a checkout and branch of its own. The project folder on the second computer stays as it is. The staged and unstaged parts of an edit stay apart. Permissions start at **Manual**, history transfer starts off, no setup runs and no agent starts.

The original conversation, its checkout and its branch stay as they were. Nothing keeps the two in step afterwards. Settle the original if you are done with it.

Importing the same file again finds the first import and changes nothing, also after a restart. If the imported conversation was deleted, the file can't bring it back. Export again after the work has changed.

## What stays behind

- Tool activity, pictures, attachments and the unsent message.
- Exchanges that look like they hold a credential, and older ones beyond 128 KiB or 256 exchanges. The review counts what it leaves out.
- The provider's own session. The next prompt starts a new one.
- Files that Git ignores. Git's hooks, settings and stashes.

Side chats, delegated threads, comparisons that haven't started and threads with several repositories can't move. Submodules, large files and other unusual Git states are refused with a reason.

## Limits and risks

The file holds up to 6 MiB, and the packed Git work in it at most 2.5 MiB. Push larger work instead.

The file is private to your account on disk, but **not encrypted**. Whoever can read it has the messages, the code and every version of each file in the unpushed commits.

The fingerprint shows that the file is the one you exported. It is no signature: Globe can't tell who wrote a file that somebody else gave you. Treat the code and the messages in it as untrusted.

The review protects against a mistake. A program that already runs as you can answer a terminal too.

Globe checks the conversation and its checkout again after you agree, and stops if either changed. It doesn't know about programs that you started in the folder yourself. If Globe stops during an import, run the same command again. It goes on as long as the project is still on the same branch and commit. Otherwise it refuses, and you can remove the unfinished worktree with `git worktree remove`.
