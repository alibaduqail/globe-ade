# Globe Connect relay

A Cloudflare Worker that lets the devices of one person find each other. It keeps each account's signed device list, says which devices are connected, and passes sealed bytes between them. It holds no key that opens them. How it all works is in [Globe Connect](../docs/globe-connect.md).

## Run it here

Open Terminal on your computer. You need a copy of this repository, [Node.js 24 LTS](https://nodejs.org/en/download), Git, curl and OpenSSL. The relay also supports Node 22.18 and later. Open the repository folder in Terminal. It is the folder that contains `relay` and `docs`. Run each line and wait for it to finish before the next.

```sh
cd relay
npm install --global pnpm@11.20.0
pnpm install --frozen-lockfile
pnpm check
```

`pnpm check` checks the types, builds the Worker without deploying it, and runs the tests. The tests start the Worker on this computer, connect to it with real WebSockets, and stand in for GitHub and Apple. They need no account.

To run it by itself at `http://localhost:8787`, create `.dev.vars` with a key and start it. If the file already exists, check that it contains `ACCOUNT_KEY` and keep the existing key.

```sh
test -e .dev.vars || echo "ACCOUNT_KEY=$(openssl rand -base64 32)" > .dev.vars
pnpm dev
```

## Put it on Cloudflare

You need a Cloudflare account and a GitHub account. Start on Workers Free. Sign in with Apple needs an Apple Developer Program membership, usually US$99 a year, and a primary App ID on that team. You can add it later. The sign-in page offers only the providers you set up.

The phone, computer and server must all use the same relay. This source has no default relay address. The last step below puts yours in. The browser test works before that.

A relay with GitHub sign-in and alerts runs on Cloudflare. Nobody has tried Sign in with Apple against the real service yet.

### 1. Deploy

1. Make an account at <https://dash.cloudflare.com/sign-up> and confirm your email address. Use the same account in the dashboard and in the terminal.
2. For a free address, open **Workers & Pages** in the dashboard. Set **Your subdomain** to a name if it has none. That is the account's name within `workers.dev`. The Worker itself is named `globe-relay` in `wrangler.jsonc`.
3. Follow **Run it here** through `pnpm check`. Stay in the `relay` folder for the rest of the commands. Run `pnpm wrangler login` on the computer with your browser. Approve the request, then return to Terminal. Use `pnpm wrangler whoami` to check the account. If you have several accounts, select the intended account when prompted or set `export CLOUDFLARE_ACCOUNT_ID=ACCOUNT_ID` first. Replace `ACCOUNT_ID` with the ID shown by `whoami`.
4. Run `pnpm wrangler deploy`. It creates the Worker and its four SQLite Durable Object classes. If asked to register a `workers.dev` subdomain, choose **Yes** and enter the account subdomain you want. With the free address, it prints a URL like `https://globe-relay.yourname.workers.dev`.

#### Use your own domain, if you have one

Do this before setting up sign-in. Use an unused name, such as `relay.example.com`, under a domain that is already [active on Cloudflare](https://developers.cloudflare.com/fundamentals/manage-domains/add-site/). In `wrangler.jsonc`, replace the `"workers_dev": true,` line with these two lines. Replace the example host with yours.

```jsonc
"workers_dev": false,
"routes": [{ "pattern": "relay.example.com", "custom_domain": true }],
```

Run `pnpm check` and then `pnpm wrangler deploy` again. The check fails if the domain is there and `workers_dev` is still `true`. Cloudflare creates the DNS record and HTTPS certificate. Check **Workers & Pages > globe-relay > Settings > Domains & Routes** and wait for HTTPS to work. Keep the change to `wrangler.jsonc` for future deploys. With a route in the file, run the relay on your computer with `pnpm dev --local-upstream localhost:8787`, or it takes your computer's requests for plain `http` to your domain and refuses them. Check your registrar's purchase and renewal prices if you need to buy a domain.

The rest of this page writes your final address as `<relay>`. Substitute the full address starting with `https://`, without angle brackets or a slash at the end.

### 2. The account key

The relay turns a GitHub or Apple account number into an account name with a secret key of its own. Make one, and save it in your password manager:

```sh
openssl rand -base64 32
```

Then give it to the Worker. Paste it when asked and press Enter. The terminal may hide what you paste. Run later secret commands the same way. Each `secret put` deploys a new Worker version.

```sh
pnpm wrangler secret put ACCOUNT_KEY
```

Keep this key. Cloudflare does not show it again. With another key every sign-in leads to a new, empty account, and each device has to join again.

### 3. GitHub sign-in

1. Open <https://github.com/settings/developers>, then **OAuth Apps**, then **New OAuth App**. If this is your first app, the button may say **Register a new application**.
2. Fill in:
   - **Application name**: `Globe`. People see it when they sign in.
   - **Homepage URL**: `<relay>`
   - **Authorization callback URL**: `<relay>/sign-in/github/callback`
   - Leave **Enable Device Flow** off. If **Expire user access tokens** appears, keep it on. The relay uses the token once and discards it.
3. Click **Register application**. Copy the **Client ID**, then choose **Generate a new client secret**. Copy the value and keep it in your password manager.
4. Give both to the Worker, pasting each when asked:

```sh
pnpm wrangler secret put GITHUB_CLIENT_ID
pnpm wrangler secret put GITHUB_CLIENT_SECRET
```

GitHub's organization restrictions can stop an OAuth app from reaching private organization resources. Globe sign-in only asks who you are. Use a personal GitHub account you can sign into, and keep using that same account on all your devices.

### 4. Apple sign-in

Go to <https://developer.apple.com/account> as the Account Holder or an Admin with access to **Certificates, Identifiers & Profiles**. Select the team for your app.

1. Under **Identifiers**, open your app's explicit **App ID**. Enable **Sign in with Apple**, click **Configure**, choose **Enable as a primary App ID** if setting it up for the first time, then save the configuration and the App ID. If it is already grouped with a primary App ID, use that primary in the next steps. If you have no App ID for your app on this team, stop here and have the app owner set one up.
2. **Identifiers**, **+**, **Services IDs**: give it the description `Globe` (people see it) and an identifier such as `com.example.globe.signin`. Register it, open it, tick **Sign in with Apple** and choose **Configure**:
   - **Primary App ID**: the one from step 1.
   - **Domains**: the host of `<relay>`, without `https://`.
   - **Return URLs**: `<relay>/sign-in/apple/callback`

   Click **Done**, **Continue**, then **Save**. Apple does not require a verification file for web sign-in.
3. Under **Keys**, click **+** and enter a key name. Tick **Sign in with Apple**, choose **Configure** and the same primary App ID, then **Save**, **Continue** and **Register**. Click **Download** for the `.p8` file. You can download it once. Note the **Key ID**.
4. Find your **Team ID** in **Membership details**. Use the team that owns these identifiers and key.
5. Give all four to the Worker. `APPLE_CLIENT_ID` is the identifier of the Services ID:

```sh
pnpm wrangler secret put APPLE_CLIENT_ID
pnpm wrangler secret put APPLE_TEAM_ID
pnpm wrangler secret put APPLE_KEY_ID
pnpm wrangler secret put APPLE_PRIVATE_KEY < "$HOME/Downloads/AuthKey_XXXXXXXXXX.p8"
```

Replace the example file name with the one you downloaded. If the file is elsewhere, use its full path inside the quotes. Keep it in a secure backup outside the repository.

Apple allows a client secret to last at most six months. The relay makes a new one valid for five minutes each time it exchanges a sign-in code. You do not have to renew those secrets by hand. Keep your membership active. If you replace a key, use the new key ID and file in the Worker before you revoke the old key.

### 5. Choose who may sign in

Without this step, everyone can. `ALLOWED` names the accounts that may use the relay, with commas between them. Everybody else gets a page that says so, and so does their Globe. All that is stored for them is that sign-in, for 15 minutes, without a name.

A GitHub account goes in by its number, because its name can change hands. This prints the number of the user `octocat`:

```sh
curl -s https://api.github.com/users/octocat | grep -m1 '"id"'
pnpm wrangler secret put ALLOWED
```

Paste `github:583231` for one person, or `github:583231, github:9919` for two. The next `secret put` replaces the whole list. An empty list lets nobody in, and `pnpm wrangler secret delete ALLOWED` lets everyone in again.

A person you leave out later can't reach the relay from any device any more. Their device list stays, and works again if you put them back. A cloud assistant that they added can't get in either, and works again with them.

An Apple account goes in as `apple:` and the number that Apple gives this relay for the person. The relay never shows that number, so with a list, use GitHub.

### 6. Alerts on iPhones

With this step the relay can have Apple show an alert on your iPhone when an agent needs you. Without it everything else works, and the phone app says that this relay sends no alerts. Neither the relay nor Apple can read an alert. You need the Apple Developer Program membership and the App ID of the phone app.

Go to <https://developer.apple.com/account> as the Account Holder or an Admin.

1. Under **Identifiers**, open the **App ID** of the phone app. Tick **Push Notifications** and save. You need no certificate, so leave **Configure** alone. Copy the **Bundle ID**, such as `com.example.globe`.
2. Under **Keys**, click **+** and enter a key name, such as `Globe alerts`. Tick **Apple Push Notifications service (APNs)**. If **Configure** appears beside it, open it and choose **Sandbox & Production** and **Team Scoped**, then **Save**. Choose **Continue**, then **Register**.
3. Click **Download** for the `.p8` file. You can download it once. Note the **Key ID**.
4. Find your **Team ID** in **Membership details**.
5. Give all four to the Worker. `APNS_TOPIC` is the Bundle ID:

```sh
pnpm wrangler secret put APNS_KEY_ID
pnpm wrangler secret put APNS_TEAM_ID
pnpm wrangler secret put APNS_TOPIC
pnpm wrangler secret put APNS_KEY < "$HOME/Downloads/AuthKey_XXXXXXXXXX.p8"
```

Replace the example file name with the one you downloaded. Keep the file in a secure backup outside the repository. Whoever has it can send alerts to the users of your app, but none that Globe shows as an agent's words.

To check it, turn alerts on in the phone app, lock the phone and have an agent mention you. The relay picks Apple's test service for an app that you built with Xcode, and the real one for an app from TestFlight or the App Store. If nothing comes, compare the four values first.

To replace the key, make a new one, put its `APNS_KEY_ID` and `APNS_KEY` in the Worker, and then revoke the old one.

### 7. Check it

Before a deploy, `pnpm run preflight` checks `wrangler.jsonc`, the names of the Worker's secrets, the domain and the region. [Relay operations](../docs/relay-operations.md#preflight) says how. After it:

```sh
pnpm run verify <relay>
```

It needs no account, signs nobody in and changes nothing. It fails, and says why, unless all of this holds:

- `<relay>/health` finds no mistake in the settings: a missing account key, only some of a provider's or Apple's alert values, a `.p8` file that is not a key, an `ALLOWED` entry of the wrong shape, a setting that only the tests use or a binding that `wrangler.jsonc` lost.
- A request with no device is refused.
- Each sign-in button leads to its provider and back to `<relay>`.
- The relay calls itself `<relay>`, which is what cloud assistants check.
- Plain `http` is refused or sent on to `https`.

It also says if anyone may sign in, or if alerts are off. Right after a deploy with a new domain, the certificate can take a few minutes. Each run counts against your address's limit, so wait a minute if it says `429`.

It can't tell whether GitHub or Apple accept your secrets, or whether Apple takes your alerts. So sign in once. For each provider you set up, run both lines below to make a fresh link. Copy the printed link into your browser, click the provider's button, and finish in that same browser.

```sh
c=$(openssl rand -base64 32 | tr '+/' '-_' | tr -d '=')
echo "<relay>/sign-in?c=$c&name=Test"
```

It ends on "Go back to Globe". Close the page. This creates no device list and does not check joining or connections between devices. Its temporary sign-in expires 15 minutes after you click the provider's button.

### 8. Use it from Globe

**Computers and servers.** Start Globe or Globe Server with `GLOBE_RELAY=<relay>` in its environment. To build the address in, so that you don't have to, write it into `ADDRESS` in `crates/globe-connect/src/relay.rs` and build again. `GLOBE_RELAY` goes before it.

**Phones.** Set `EXPO_PUBLIC_GLOBE_RELAY=<relay>` in the environment of every build of the app, also a production one. The address is fixed in the app at that time, so a new one needs a new build. For your own iPhone, [`scripts/iphone.sh`](../mobile/README.md#connected-iphone) takes it this way. The source needs no change.

Then sign in on the computer, sign in on the phone with the same account, compare the two codes and approve. Open a thread from the phone to see that the two are connected.

### Later

To update, get the new code. Keep your Worker name, domain settings and account key. In `relay`, run `pnpm install --frozen-lockfile`, `pnpm check`, `pnpm run preflight`, `pnpm wrangler deploy` and `pnpm run verify <relay>`. A deploy can interrupt connections. Devices can connect again. [Relay operations](../docs/relay-operations.md) covers deploying from GitHub, health checks and rolling back.

To take the relay down for good, check the account with `pnpm wrangler whoami`, then run `pnpm wrangler delete --name globe-relay` from `relay`. If you changed the Worker name, use the name in your configuration. Confirm only if the command names the intended Worker. Deletion removes the device lists and ends access through the relay. Remove its OAuth credentials at GitHub and Apple if you no longer use them. If you paid for Workers or bought a domain, manage those renewals separately.

## What it costs

These are Cloudflare's numbers as of December 2026. Check [Workers pricing](https://developers.cloudflare.com/workers/platform/pricing/) and [Durable Objects pricing](https://developers.cloudflare.com/durable-objects/platform/pricing/).

- **Free plan**: 100,000 Worker requests per day. Separately, Durable Objects get 100,000 billable requests, 13,000 GB-seconds, 5 million rows read and 100,000 rows written per day. Stored data has a 5 GB total cap. Going over a free quota can make requests fail. Daily limits reset at midnight UTC.
- **Paid plan**: starts at US$5 a month per Cloudflare account, with monthly allowances. Further use is billed separately. Check both pricing pages before upgrading.
- **Waiting devices** can stay connected while their account's object sleeps. Opening connections, actual activity, and alarms can still use the allowances.
- **Busy streams**: Cloudflare bills 20 incoming WebSocket messages as one Durable Object request. Outgoing messages are free. One continuously billed object uses about 460 GB-seconds in an hour. That makes about 28 such object-hours total per day if duration is the first free limit you hit.

**Anyone with a GitHub or Apple account can sign in to your relay**, unless you [say who may](#5-choose-who-may-sign-in). Each account can pass on 2 GiB and 1,000,000 messages a day. Many accounts can still use up the free plan's day or add to a paid bill.

**One person without an account can use up the free plan's day too.** Every request counts, also one that the relay turns away. 100,000 requests are little more than one a second. After that Cloudflare answers for the relay with error 1027 until midnight UTC. A device that is not connected by then can't reach the others, and can't remove one.

The relay counts requests for each IPv4 address and each IPv6 /64, and those of an IPv6 /48 together, with a higher limit. The numbers are in `wrangler.jsonc`. They are approximate and apply separately at each Cloudflare location. They keep the sign-in pages and the accounts' objects from being flooded. They don't save requests, because the relay has to run to count.

A rate limiting rule of Cloudflare stops a request before it reaches the relay. It needs [your own domain](#use-your-own-domain-if-you-have-one), with `workers_dev` set to `false`. There is no such rule for a `workers.dev` address. The free plan of a domain has one rule:

1. In the dashboard, open your domain, then **Security > Security rules**. Select **Create rule > Rate limiting rules** and give it a name.
2. Choose **Edit expression** and enter `starts_with(http.request.uri.path, "/v1/") or starts_with(http.request.uri.path, "/sign-in")`.
3. Under **With the same characteristics**, keep **IP**.
4. Under **When rate exceeds**, enter 20 requests in 10 seconds. Fewer can stop a home with several devices when they all connect at once.
5. Under **Then take action**, choose **Block**, for 10 seconds. Select **Deploy**.

This stops a flood from one address. It does not stop somebody patient, who stays below it, or somebody with many addresses. If that happens, move to the paid plan. It has no daily stop, and 10 million requests a month are included. More of them cost money, so set the spend limits below. Cloudflare's words are from [its documentation](https://developers.cloudflare.com/waf/rate-limiting-rules/create-zone-dashboard/), read in December 2026.

In the dashboard, open **Workers & Pages**, select **globe-relay**, and open **Metrics**. Open **Durable Objects** for requests, duration and storage by class. On a paid account, use **Billing > Spend limits** to set email alerts or limits for Workers and Durable Objects separately. Alerts leave the relay running. Limits can interrupt service across the account.

## What it stores

- For each account: the device list (device names, kinds, public keys and times) and a count of what the day has used.
- For each phone that wants alerts: the address that Apple gave it, its public key for alerts and which alerts it wants, until it turns them off or is removed. A count of the alerts of the last day.
- For each sign-in, for 15 minutes: the account, and the GitHub user name, or for Apple a few characters of the account name.
- For each cloud assistant: tasks and recent posts, unheard replies, credential digests, and callback secrets used to authenticate deliveries. See [Cloud assistants](../docs/globe-connect.md#cloud-assistants).
- Never: an email address, anything that passes through a stream, a token from GitHub or Apple, or a list of IP addresses.

Deleting the account in Globe deletes the list at once. The day's allowance resets at midnight UTC.

The configuration turns Workers Logs off. Keep observability off and avoid live request logs. Sign-in addresses hold device names and one-time codes.

## Settings

The optional `DAY_BYTES` and `DAY_MESSAGES` settings change what one account may pass on in a day. Use a nonnegative whole number for each. Invalid values leave the usual limit in place and fail preflight. The other settings in `src/env.ts` are for tests.
