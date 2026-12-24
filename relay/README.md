# Globe Connect relay

A Cloudflare Worker that lets the devices of one person find each other. It keeps each account's signed device list, says which devices are connected, and passes sealed bytes between them. It holds no key that opens them. How it all works is in [Globe Connect](../docs/globe-connect.md).

## Run it here

You need Node 22.18 or newer.

```sh
cd relay
corepack enable
pnpm install --frozen-lockfile
pnpm check
```

`pnpm check` checks the types, builds the Worker without deploying it, and runs the tests. The tests start the Worker on this computer, connect to it with real WebSockets, and stand in for GitHub and Apple. They need no account.

To run it by itself at `http://localhost:8787`, put a key in `.dev.vars` (git ignores it) and start it:

```sh
echo "ACCOUNT_KEY=$(openssl rand -base64 32)" > .dev.vars
pnpm dev
```

## Put it on Cloudflare

You need a Cloudflare account (the free plan is enough to start) and a GitHub account. Sign in with Apple also needs a paid Apple Developer membership, and you can add it later: the sign-in page offers only what is set up.

Nobody has run these steps against the real services yet.

### 1. Deploy

1. Make an account at <https://dash.cloudflare.com/sign-up> and confirm your email address.
2. In `relay/`, run `pnpm wrangler login`. A browser opens. Allow it.
3. Run `pnpm wrangler deploy`. The first time, it may ask you to choose a `workers.dev` name. It prints the address of the relay, such as `https://globe-relay.yourname.workers.dev`.

The rest of this page writes that address as `<relay>`. Choose it with care. The apps are built with it, and GitHub and Apple are told it.

### 2. The account key

The relay turns a GitHub or Apple account number into an account name with a secret key of its own. Make one, and save it in your password manager:

```sh
openssl rand -base64 32
```

Then give it to the Worker. Paste it when asked:

```sh
pnpm wrangler secret put ACCOUNT_KEY
```

Keep this key. Cloudflare does not show it again. With another key every sign-in leads to a new, empty account, and each device has to join again.

### 3. GitHub sign-in

1. Open <https://github.com/settings/developers>, then **OAuth Apps**, then **New OAuth App**.
2. Fill in:
   - **Application name**: `Globe`. People see it when they sign in.
   - **Homepage URL**: `<relay>`
   - **Authorization callback URL**: `<relay>/sign-in/github/callback`
   - Leave **Enable Device Flow** off.
3. Register it. Copy the **Client ID**, then choose **Generate a new client secret**.
4. Give both to the Worker, pasting each when asked:

```sh
pnpm wrangler secret put GITHUB_CLIENT_ID
pnpm wrangler secret put GITHUB_CLIENT_SECRET
```

### 4. Apple sign-in

Go to <https://developer.apple.com/account>, then **Certificates, Identifiers & Profiles**.

1. **Identifiers**: have an **App ID** with **Sign in with Apple** ticked. Use the phone app's, or make one.
2. **Identifiers**, **+**, **Services IDs**: give it the description `Globe` (people see it) and an identifier such as `com.example.globe.signin`. Register it, open it, tick **Sign in with Apple** and choose **Configure**:
   - **Primary App ID**: the one from step 1.
   - **Domains**: the host of `<relay>`, without `https://`.
   - **Return URLs**: `<relay>/sign-in/apple/callback`
3. **Keys**, **+**: tick **Sign in with Apple**, choose **Configure** and the same App ID, and register. Download the `.p8` file. Apple lets you do that once. Note the **Key ID**.
4. Find your **Team ID** on the membership page.
5. Give all four to the Worker. `APPLE_CLIENT_ID` is the identifier of the Services ID:

```sh
pnpm wrangler secret put APPLE_CLIENT_ID
pnpm wrangler secret put APPLE_TEAM_ID
pnpm wrangler secret put APPLE_KEY_ID
pnpm wrangler secret put APPLE_PRIVATE_KEY < /path/to/AuthKey_XXXXXXXXXX.p8
```

Keep the `.p8` file out of the repository. If Apple asks you to verify the domain with a file, the relay can't serve one yet.

### 5. Check it

```sh
curl '<relay>/v1/device?serves=0'
```

The answer is `{"code":"not_listed",…}`. Then open the sign-in page in a browser and sign in:

```sh
c=$(openssl rand -base64 32 | tr '+/' '-_' | tr -d '=')
echo "<relay>/sign-in?c=$c&name=Test"
```

It ends on "Go back to Globe". Nothing is left of this test after 15 minutes.

### Later

To update, pull the code, then run `pnpm install --frozen-lockfile`, `pnpm check` and `pnpm wrangler deploy`. A deploy cuts the connections, and devices connect again. To take the relay down, with everything it holds, run `pnpm wrangler delete`.

## What it costs

These are Cloudflare's numbers as of December 2026. Check [Workers pricing](https://developers.cloudflare.com/workers/platform/pricing/) and [Durable Objects pricing](https://developers.cloudflare.com/durable-objects/platform/pricing/).

- **Free plan**: about 100,000 requests a day and 13,000 GB-seconds of Durable Object time. Past a limit, requests fail until midnight UTC, and there is no bill.
- **Paid plan**: from 5 US dollars a month, with much higher limits. Past them you pay for what you use.
- **Devices that only wait** cost almost nothing. The relay sleeps while they are connected.
- **Open streams** cost the most. Each message passed on counts as a twentieth of a request, and an account's object is awake while its streams are busy, at about 460 GB-seconds an hour. The free plan covers roughly 28 busy hours a day.

**Anyone with a GitHub or Apple account can sign in to your relay.** There is no list of allowed people. Each account can pass on 2 GiB and 1,000,000 messages a day, and each IP address is limited (see `wrangler.jsonc`). Those limits are per account and per address, so many of either can still use up the free plan's day or add to a paid bill. Set a usage notification in the Cloudflare dashboard.

## What it stores

- For each account: the device list (device names, kinds, public keys and times) and a count of what the day has used.
- For each sign-in, for 15 minutes: the account, and the GitHub user name, or for Apple a few characters of the account name.
- Never: an email address, anything that passes through a stream, a token from GitHub or Apple, or a list of IP addresses.

Deleting the account in Globe deletes the list at once. The day's count goes at midnight UTC.

Logs are off. Keep them off: the addresses of the sign-in pages hold device names and one-time codes.

## Settings

The secrets are above. Two more settings are optional: `DAY_BYTES` and `DAY_MESSAGES` change what one account may pass on in a day. The others in `src/env.ts` are for the tests.
