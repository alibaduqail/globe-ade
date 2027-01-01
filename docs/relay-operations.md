# Relay operations

How to check, deploy, watch and roll back a Globe Connect relay. How to set one up from nothing, with its sign-in providers and alerts, is in [the relay's README](../relay/README.md). What the relay does is in [Globe Connect](globe-connect.md).

Run every command here from the `relay` folder after `pnpm install --frozen-lockfile`.

## The checks

| Command | Needs | What it shows |
|---|---|---|
| `pnpm check` | Nothing | The types, a build of the Worker without a deploy (`wrangler deploy --dry-run`), and every test. |
| `pnpm run smoke` | Nothing | The configuration tests, then the Worker built from `wrangler.jsonc` in Cloudflare's local runtime, with real settings and no stand-ins, passing `GET /health`, the preflight and `verify`. It takes a few seconds. |
| `pnpm run preflight` | `wrangler.jsonc`, and the secret names if you give them | What would go wrong with a deploy, before you make it. |
| `pnpm run verify <relay>` | A deployed relay | That it answers as a Globe relay at that address. It signs nobody in and changes nothing. |
| `GET <relay>/health` | A deployed relay | Whether it is ready. See [Health and readiness](#health-and-readiness). |

`<relay>` is the relay's full address, such as `https://relay.example.com`, with no slash at the end.

## Preflight

```sh
pnpm exec wrangler secret list --format json > "$TMPDIR/globe-relay-secrets.json"
pnpm run preflight --address <relay> --secrets "$TMPDIR/globe-relay-secrets.json"
```

`wrangler secret list` signs in to Cloudflare and prints the names of the Worker's secrets, never their values. The preflight itself reaches no account. `--secrets -` reads the list from standard input. A file that is not that list is refused whole and not repeated, because it might hold values. Leave out `--secrets` or `--address` to skip those checks. The preflight then says it skipped them.

It fails, and names each problem, unless all of this holds:

- **Bindings.** Every Durable Object and rate limit that `src/settings.ts` lists is bound. Each object is a class that `src/index.ts` exports, lives in this Worker, and keeps SQLite storage after all migrations. No two migrations share a tag, and no two rate limits share a `namespace_id`. Wrangler itself rejects a rate limit period other than 10 or 60 seconds.
- **Nothing is kept.** Observability and its logs are off, `preview_urls` is `false`, and there is no Logpush and no tail consumer. A request's address can hold a device's name and a one-time code.
- **Variables.** `vars` holds only `ALLOWED`, `DAY_BYTES` and `DAY_MESSAGES`, and the daily limits are numbers. A secret or a setting for the tests in `vars` fails.
- **Secrets, by name.** `ACCOUNT_KEY` is there. GitHub's or Apple's sign-in is complete, and no provider or alert setting is there only in part. No setting for the tests is there. It notes a secret that the relay doesn't use, a missing `ALLOWED`, and alerts that are off.
- **Addresses.** There is exactly one way to the relay. A custom domain is a bare host name, with no path, port or `*`. A zone route is `HOST/*`, because the relay answers at the root of its host. With a domain, `workers_dev` is `false`, because cloud assistants check that the relay's name matches its address. With `--address`, the address is `https://` and is the custom domain, or `globe-relay.<subdomain>.workers.dev` when `workers_dev` is on.
- **Region.** `compliance_region` in `wrangler.jsonc` and `CLOUDFLARE_COMPLIANCE_REGION` agree, as wrangler requires. With `--region public` or `--region fedramp_high`, the deploy goes there. It notes `placement`, which moves only the Worker. Each account's Durable Object stays where Cloudflare made it.

It ends with the hosts and the region the deploy would use.

## Health and readiness

`GET <relay>/health` answers `200` with `"ok": true` when the relay is ready, and `503` with each problem named when it is not. It names settings and bindings, never a value. It reads no Durable Object, so it creates nothing and costs one Worker request.

```json
{ "ok": true, "protocol": 1, "signIn": ["github"], "alerts": false, "invited": true, "problems": [] }
```

- `signIn` lists the providers whose settings are complete.
- `alerts` says whether all four alert settings are there.
- `invited` says whether `ALLOWED` is set. Without it anyone with a GitHub or Apple account can sign in.
- `problems` can name a missing or short `ACCOUNT_KEY`, part of a provider's or the alerts' settings, a `.p8` key that is not a key, an `ALLOWED` entry of the wrong shape, a daily limit that is not a number, a setting for the tests, and a binding that `wrangler.jsonc` lost.

A Worker has no process to restart, so there is no separate liveness check. Any answer with `"protocol": 1` means the Worker runs. The answer is never cached. Health shares the connection limit of 120 requests a minute for each address. On the free plan every request counts toward 100,000 a day, so an uptime monitor should ask at most once a minute.

## Deploy by hand

```sh
pnpm exec wrangler whoami
pnpm check
pnpm exec wrangler secret list --format json > "$TMPDIR/globe-relay-secrets.json"
pnpm run preflight --address <relay> --secrets "$TMPDIR/globe-relay-secrets.json"
pnpm exec wrangler deploy
pnpm run verify <relay>
```

Stop at the first command that fails. A deploy can interrupt connections, and devices connect again. Right after a first deploy to a new domain, the certificate can take a few minutes, so `verify` may fail until it is there.

The first deploy of a relay is by hand, as in the README. `wrangler secret list` needs the Worker to exist.

## Deploy from GitHub

[`relay-deploy.yml`](../.github/workflows/relay-deploy.yml) runs only when someone starts it. It takes the relay's address and a **deploy** box, which is off unless ticked.

1. The `check` job has no credentials. It runs `pnpm check`, which includes the local smoke test, and the preflight against the address.
2. The `deploy` job runs only with **deploy** ticked, and only after the `relay-production` environment allows it. It checks the secret names with the preflight, deploys, and runs `verify`.

To set it up, open the repository's **Settings > Environments** on GitHub and create `relay-production`. Add yourself under **Required reviewers**, and limit **Deployment branches** to `main`. Add two environment secrets:

- `CLOUDFLARE_API_TOKEN`: an API token made in the Cloudflare dashboard from the **Edit Cloudflare Workers** template. Limit it to the relay's account and, with a custom domain, to that domain's zone.
- `CLOUDFLARE_ACCOUNT_ID`: the account ID that `pnpm exec wrangler whoami` shows.

Nothing else goes to GitHub. Set the relay's own secrets, such as `ACCOUNT_KEY`, with `pnpm exec wrangler secret put` from your computer. Then start **Actions > Relay deploy > Run workflow** with **deploy** off, read the result, and run it again with **deploy** on.

## Roll back

```sh
pnpm exec wrangler deployments list
pnpm exec wrangler rollback <version-id>
```

Then run `pnpm run verify <relay>`. A rollback changes the code and not the stored data. It doesn't undo a Durable Object migration, so if the bad deploy added one, fix forward instead.

## Watching it

Open **Workers & Pages > globe-relay > Metrics** in the Cloudflare dashboard for requests and errors, and **Durable Objects** for their requests, duration and storage. The relay keeps no logs on purpose. Don't turn on observability, Logpush or `wrangler tail`. Each would record request addresses, which can hold device names and one-time codes.

An answer of `500` with the code `internal` means something failed inside the relay. It says nothing more, because the error might name a person or hold a secret. Reproduce it on your computer with `pnpm dev` or a test.
