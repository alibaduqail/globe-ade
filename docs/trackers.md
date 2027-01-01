# Use another issue tracker

**Issues** opens the tracker of the project's own `origin` on GitHub.com, GitLab.com, Codeberg.org or Gitea.com, through that host's command-line tool. You can connect one project to Linear, Jira Cloud, Azure DevOps or Bitbucket Cloud instead. Other projects keep theirs.

## Connect a project

1. Open a local thread of the project, then open **Issues**.
2. Choose **Tracker…** and pick the service. If `origin` is on Bitbucket or Azure DevOps, Globe fills in the names. It contacts nobody until you connect.
3. Enter the names and a token, then choose **Connect**. Globe signs in and looks for the team, project or repository before it saves anything.

| Service | You enter | The token needs |
| --- | --- | --- |
| Linear | Team key, such as `ENG` | A personal API key that can read and write |
| Jira Cloud | Site, project key and account email | An Atlassian API token without scopes |
| Azure DevOps | Organization and project | A personal access token with Work Items (Read & write) and Project and Team (Read) |
| Bitbucket Cloud | Workspace, repository and account email | An Atlassian API token with scopes to read your user and the repository, and to read and write pull requests |

To leave the token in 1Password, enter a reference such as `op://vault/item/field`. Globe reads it with the 1Password CLI each time it contacts the tracker.

On Linux, a pasted token needs `/usr/bin/secret-tool` and a running Secret Service keyring, such as GNOME Keyring. Debian and Ubuntu have the tool in the `libsecret-tools` package. Without them, use a 1Password reference. Globe never saves the token in a file instead.

To disconnect, choose **Tracker…**, then **Disconnect** and confirm. This removes the token from this computer. If the keychain is locked and the token cannot be removed, the project stays connected so that you can try again. Connecting again replaces the earlier token and removes it. Revoke a token at the service as well if you no longer need it.

## What you can do

| | Linear | Jira Cloud | Azure DevOps | Bitbucket Cloud |
| --- | --- | --- | --- | --- |
| Works with | Issues | Issues | Work items | Pull requests |
| Search, filter, read, comment | Yes | Yes | Yes | Yes, without label or assignee filters |
| Create | Yes | As a Task, or the first type offered | As the project's usual type, which the review names | From the checkout's pushed branch into the main branch |
| Edit | Title, text, labels, assignee | Title, text, labels, assignee | Title, text, tags, assignee | Title and text |
| Change the state | Any state of the team | The moves its workflow offers | Any state of its type | Decline |
| Linked pull requests | Yes | No, Jira has no public API for them | Yes, without their state | |

Open an item by number with `#12`, by name with `ENG-12`, or by its web address. **Link to this thread** keeps it with the conversation. You can also paste the address of a Linear, Jira or Azure DevOps item under **Linked items**.

Every change has a review that names the account, the item and what will be sent. Globe checks all of it again before it sends the change once. If no clear answer comes back, Globe says so and does not try again. Check the tracker first.

## Limits

- Atlassian removed issues from Bitbucket Cloud on August 20, 2026, and the API for them. Pull requests are what is left. Merge them, change reviewers and reopen them in Bitbucket, where that is possible.
- Self-hosted Jira, Bitbucket Data Center and Azure DevOps Server are not supported. Neither are Jira sites on a custom domain. A token is sent only to `api.linear.app`, your `atlassian.net` site, `dev.azure.com` or `api.bitbucket.org`.
- Globe edits a Jira description only if it can write all of its formatting back. It edits an Azure DevOps description only if it is empty or stored as Markdown. Otherwise it shows the text and asks you to edit it there.
- Globe does not comment in Jira Service Management projects, because customers may see the comment.
- A Jira project or workflow can require fields that Globe does not offer. Jira then refuses the change.
- A search shows up to 1,000 results.

## Where the token is

A pasted token is in the Mac Keychain or, on Linux, in your Secret Service keyring. The item is called "Globe issue tracker". Globe keeps the rest of the connection in `issue-trackers.json` in its private profile, with a random name for the token or your 1Password reference. Only your user can read the file, and Globe refuses it if others can. It also refuses a file with a token in plain text.

A saved token works only for the Globe profile, project, service, site, scope and account email it was saved with. If the file is edited or copied, or the profile or project folder moves, Globe finds no token and asks you to connect again. The earlier token then stays in the keychain until you delete it there.

The token never goes into the repository, a log or a command line. Globe passes it to `curl` and `secret-tool` through a pipe and does not follow redirects. While a Linux keyring is unlocked, other programs that run as your user, agents included, can usually ask it for the token.

Shared projects, phones, browsers and the agents' issue tools do not use these connections. They keep to the tracker of `origin`, with the access you gave them.
