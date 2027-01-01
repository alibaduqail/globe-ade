# Issue and pull request triggers

A workflow can start one run for each issue or pull request opened in a project's tracker. It uses T3 Code's trigger definitions:

```ts
const { workflow, step, issues, Issue } = T3;

export default workflow(
  "triage",
  { version: 1, payload: Issue, triggers: [issues.opened({ project: "/home/me/app", labels: ["bug"] })] },
  Effect.fn(function* (issue) {
    return yield* step("seen", { returns: Schema.String }, Effect.succeed(`${issue.displayKey} ${issue.title}`));
  }),
);
```

`pullRequests.opened({ project, query? })` works the same way with `payload: PullRequest`.

## Turning one on

Saving the definition reads nothing. Open the named project, choose **Review & run → Tracker trigger**, and confirm the declared trigger name. You can also enable it from the command line.

```sh
globe workflow hook create triage issues --project /home/me/app
```

The name is the kind, `issues` or `pull-requests`, and `-2`, `-3` for later triggers of the same kind in one definition. A wrong name lists the right ones. Turning a trigger on in any other project is refused.

A trigger is a hook without a path. `globe workflow hook list` shows it, and pause, resume and remove work as they do for a webhook. Rotate is refused, and no request from outside can start its runs.

Managed policy that blocks webhooks blocks these triggers too.

## What starts a run

- Globe reads the tracker about once a minute while the owner's computer runs Globe with workflows enabled. A restart reads at once.
- Only items opened after the owner turned the trigger on start runs. Resuming a paused trigger, or turning workflows back on, moves that point forward, so nothing opened in between starts a run. GitHub writes whole seconds, so an item it dates to the second of that click also counts.
- Each item starts one run. The receipt that proves it is saved in the same write as the run, so a retry, a restart, a second read of the same listing, the same item listed twice, a remote renamed to other capitals or forgetting the run starts nothing new.
- A search index can list an item minutes after it opened. An item that appears up to ten minutes later than newer ones still starts its run once.
- A look reads at most the 100 newest issues, or the 300 most recently updated pull requests. If it reaches that limit before older items, the trigger says that older new items may have started no run.
- A look stops at the first item older than what it still needs, so it needs the newest first. A tracker that lists issues in another order, or a GitHub page that promises more without a cursor or repeats one, fails the look, which starts nothing and tries again a minute later.
- The run belongs to the trigger's project. Its subject is the item's web address, and it gets the item as its payload.
- Issues read closed items too, because one can open and close between looks. `labels` must all be on the issue, and `query` goes to the tracker's search.
- Issues come from the tracker connected to the project on this computer, as its Issues view shows them: Linear, Jira or Azure DevOps, in the cloud or on a server. A project with no connection reads its origin's host: GitHub.com, GitLab.com, Codeberg.org or Gitea.com. A Bitbucket connection lists pull requests, so an issue trigger on it fails with a message.
- For pull requests, `query` keeps items whose title, branches or author contain it, ignoring case and the spaces around it, or whose number it is. This is how `pull_request_list` filters. It reads the text as GitHub wrote it, so a title that the payload redacts still matches.

## The tracker stays the one approved

The first look records the tracker it read, such as `github.com/acme/app` or `jira:acme.atlassian.net/ENG`. A connected tracker is named by its service, site and scope, never by its login or token. The hook list shows it. Capitals don't matter, so `github.com/Acme/App` is the same tracker.

If the project later reads another tracker, because its origin moved or its connection changed or was removed, the next look pauses the trigger, names both trackers and starts nothing. Resuming approves the tracker that message named, from that moment. If the project moved again before the Resume, the next look pauses again and names the newer one. A plain pause and Resume approve nothing new.

A read that a pause, resume or removal overtook keeps nothing.

## What the hook list says

The hook's error names the last look's problem, such as a failed read or a full workflow history. The next good look clears it, and a full history leaves its items for a later look.

After that it names what started no run for good, until the owner resumes the trigger or turns workflows back on:

- up to three items that the workflow refused, with their addresses and why,
- items whose opening time Globe could not read,
- a look that reached its limit before older items,
- more than 256 items opened within ten minutes, so that the receipts moved the floor past any that the tracker lists late.

Each reason appears once, however many looks repeat it.

## Payloads

Tracker text is untrusted. Titles, names and labels are cleaned as in Globe's issue tools: lines that look like credentials become `[redacted]`, and each field has a size limit. A payload holds no token. A git host is read through its command-line client, which keeps its own login. A connected tracker is read with the token Globe saved for it, which goes only to its site and never into a run or the workflow file. Globe runs either client outside the project folder and runs nothing from the project.

An `Issue` has `projectId`, `projectTitle`, `tracker`, `host`, `scope`, `key`, `displayKey`, `title`, `url`, `author`, `state` (`category` and `name`), `createdAt`, `updatedAt`, `closedAt`, `assignees`, `labels` and `commentCount`. Authors and assignees carry `login`, with `name` and `avatarUrl` null. Labels carry `name`, with `color` null. At most 20 assignees and 20 labels are kept.

On a git host, `host` is its domain and `scope` is `owner/repo`. On a connected tracker, `tracker` is `linear`, `jira`, `azure-devops`, `jira-data-center` or `azure-devops-server`, `host` is the host of the item's address, `scope` is the team or project key, and `displayKey` is how the tracker names the item, such as `ENG-12`. Jira lists no comment count, so it is 0.

A `PullRequest` comes from GitHub and has `provider`, `host`, `projectId`, `projectTitle`, `repository`, `number`, `title`, `url`, `author`, `headBranch`, `baseBranch`, `state`, `isDraft`, `mergeability`, `additions`, `deletions`, `createdAt`, `updatedAt`, `viewerReviewRequested`, and when known `viewer`, `reviewDecision` and `checksState`. GitHub's listing gives no counts or mergeability, so these are `0`, `0` and `unknown`, as in T3 Code. It gives no labels, so a workflow that reads `labels` is refused when it is saved.

## Not supported

- Mixing these triggers with schedules or webhooks, or issue triggers with pull request triggers, in one definition.
- Pull request triggers on hosts other than GitHub.
- Issue triggers on a project connected to Bitbucket, which has pull requests instead of issues.
- The `issues` and `pullRequests` calls inside a workflow body.

The engine code is in `crates/globe-engine/src/engine/cli/workflows/issues.rs`. The definitions are parsed in `workflows/source/triggers.rs`.
