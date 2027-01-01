# Use another issue tracker

**Issues** opens the tracker of the project's own `origin` on GitHub.com, GitLab.com, Codeberg.org or Gitea.com, through that host's command-line tool. You can connect one project to Linear, Jira Cloud, Azure DevOps or Bitbucket Cloud instead, or to Jira Data Center, Azure DevOps Server or Bitbucket Data Center on your own server. Other projects keep theirs.

## Connect a project

1. Open a local thread of the project, then open **Issues**.
2. Choose **Tracker…** and pick the service. For a server of your own, choose **Your own server…** and then the product. If `origin` is on Bitbucket Cloud or Azure DevOps, Globe fills in the names. It never takes a server's address from `origin`. It contacts nobody until you connect.
3. Enter the names and a token, then choose **Connect**. Globe signs in and looks for the team, project or repository before it saves anything.

| Service | You enter | The token needs |
| --- | --- | --- |
| Linear | Team key, such as `ENG` | A personal API key that can read and write |
| Jira Cloud | Site, project key and account email | An Atlassian API token without scopes |
| Azure DevOps | Organization and project | A personal access token with Work Items (Read & write) and Project and Team (Read) |
| Bitbucket Cloud | Workspace, repository and account email | An Atlassian API token with scopes to read your user and the repository, and to read and write pull requests |
| Jira Data Center | Server address, such as `https://jira.example.com/jira`, and project key | A personal access token, from Jira 8.14 |
| Azure DevOps Server | Collection address, such as `https://devops.example.com/tfs/DefaultCollection`, and project | A personal access token with Work Items (Read & write) and Project and Team (Read), from Azure DevOps Server 2020 |
| Bitbucket Data Center | Server address, and project key and repository, such as `PROJ/app` | An HTTP access token with Repository read, or Repository write to edit pull requests that others opened |

To leave the token in 1Password, enter a reference such as `op://vault/item/field`. Globe reads it with the 1Password CLI each time it contacts the tracker.

On Linux, a pasted token needs `/usr/bin/secret-tool` and a running Secret Service keyring, such as GNOME Keyring. Debian and Ubuntu have the tool in the `libsecret-tools` package. Without them, use a 1Password reference. Globe never saves the token in a file instead.

To disconnect, choose **Tracker…**, then **Disconnect** and confirm. This removes the token from this computer. If the keychain is locked and the token cannot be removed, the project stays connected so that you can try again. Connecting again replaces the earlier token and removes it. Revoke a token at the service as well if you no longer need it.

## Your own server

Globe uses a server only after you choose it and type its address. The address is saved with the connection, and the token works only for that exact address, path, port and project. Globe sends the token only over HTTPS, checks the server's certificate as your system does, follows no redirect, and goes straight to the server without a proxy or a proxy login from the environment. A server whose certificate your system does not trust, or that you reach only through a proxy, cannot be connected.

Globe never sends a server token to a cloud service, and refuses an address on `atlassian.net`, `atlassian.com`, `bitbucket.org`, `dev.azure.com` or `visualstudio.com`. Choose the cloud service for those. It never follows an address that a server sends back, such as the next page of a list.

## What you can do

| | Linear | Jira Cloud | Azure DevOps | Bitbucket Cloud |
| --- | --- | --- | --- | --- |
| Works with | Issues | Issues | Work items | Pull requests |
| Search, filter, read, comment | Yes | Yes | Yes | Yes, without label or assignee filters |
| Create | Yes | As a Task, or the first type offered | As the project's usual type, which the review names | From the checkout's pushed branch into the main branch |
| Edit | Title, text, labels, assignee | Title, text, labels, assignee | Title, text, tags, assignee | Title and text |
| Change the state | Any state of the team | The moves its workflow offers | Any state of its type | Decline |
| Linked pull requests | Yes | No, Jira has no public API for them | Yes, without their state | |

On your own server:

| | Jira Data Center | Azure DevOps Server | Bitbucket Data Center |
| --- | --- | --- | --- |
| Works with | Issues | Work items | Pull requests |
| Search, filter, read, comment | Yes | Yes | Yes, without label or assignee filters, sorted by latest update |
| Create | As a Task, or the first type offered | As the project's usual type, which the review names | From the checkout's pushed branch into the default branch |
| Edit | Title, text, labels, assignee | Title, text, tags, assignee | Title and text |
| Change the state | The moves its workflow offers | Any state of its type | Decline |
| Linked pull requests | No | Yes, without their state | |
| Text | Shown and sent as Jira wiki markup | Sent as plain text, which the server keeps as HTML | As written |

Open an item by number with `#12`, by name with `ENG-12`, or by its web address. **Link to this thread** keeps it with the conversation. For a self-hosted tracker, open the item in **Issues** first. Globe checks the link against the connected server and project. Disconnecting the tracker leaves saved links in the thread, where you can remove them. You can also paste a Linear, Jira Cloud or Azure DevOps cloud address under **Linked items**.

Every change has a review that names the account, the item and what will be sent. Globe checks all of it again before it sends the change once. Azure DevOps and Bitbucket Data Center also refuse an edit or a state change if the item changed since the review. If no clear answer comes back, Globe says so and does not try again. Check the tracker first.

## Limits

- Atlassian removed issues from Bitbucket Cloud on August 20, 2026, and the API for them. Pull requests are what is left. Merge them, change reviewers and reopen them in Bitbucket, where that is possible.
- Jira Cloud sites on a custom domain are not supported. A cloud token is sent only to `api.linear.app`, your `atlassian.net` site, `dev.azure.com` or `api.bitbucket.org`. A server token is sent only to the address you typed.
- Bitbucket Data Center names the account of a token only in a response header, `X-AUSERNAME`. Globe cannot connect if the server or something in front of it removes that header. Personal repositories, under `~name`, are not supported.
- Globe edits a Jira Cloud description only if it can write all of its formatting back. It edits an Azure DevOps description only if it is empty or stored as Markdown, and an Azure DevOps Server description only if it is empty or was written as plain text. Otherwise it shows the text and asks you to edit it there.
- Globe does not comment in Jira Service Management projects, because customers may see the comment.
- A Jira project or workflow can require fields that Globe does not offer. Jira then refuses the change.
- A search shows up to 1,000 results.

## Where the token is

A pasted token is in the Mac Keychain or, on Linux, in your Secret Service keyring. The item is called "Globe issue tracker". Globe keeps the rest of the connection in `issue-trackers.json` in its private profile, with a random name for the token or your 1Password reference. Only your user can read the file, and Globe refuses it if others can. It also refuses a file with a token in plain text.

A saved token works only for the Globe profile, project, service, site or server address, scope and account email it was saved with. If the file is edited or copied, or the profile or project folder moves, Globe finds no token and asks you to connect again. The earlier token then stays in the keychain until you delete it there.

The token never goes into the repository, a log or a command line. Globe passes it to `curl` and `secret-tool` through a pipe and does not follow redirects. While a Linux keyring is unlocked, other programs that run as your user, agents included, can usually ask it for the token.

Shared projects, phones, browsers and the agents' issue tools do not use these connections. They keep to the tracker of `origin`, with the access you gave them.
