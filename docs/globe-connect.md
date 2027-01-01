# Globe Connect, version 1

Sign in once, and every computer you own shows up in Globe. This page says how the parts work together: the relay (`relay/`), the computers (`crates/`) and the phone app (`mobile/`). Where code and this page differ, one of them has a bug.

The [remote protocol](remote-protocol.md) runs unchanged inside a sealed channel. Reaching a computer over Tailscale stays as a second way in and uses none of this.

## Who is trusted with what

The relay finds your computers. The right to use a computer is a key that never leaves your own devices. The relay can read and change the tasks, posts and reports of a cloud assistant. Chat traffic uses the sealed channel.

| Someone who takes over the relay, or your account | |
| --- | --- |
| Can | See the names of your devices, their public keys, IP addresses, times and sizes. See that an alert went out, when, how large it is, to which phone, and whether it needs you. Cut connections. Hold back news and alerts, repeat an alert, or make a phone show one of Globe's two fixed sentences. Ask for an approval, which you would have to give. Alter cloud assistant posts and reports on the board. Delete the account at the relay |
| Can't | Read sealed chats or alerts, or fetch files from a computer. Put its own words in a sealed alert. Send a chat prompt as the user. Approve a command. Add a device |

Apple passes the alerts on to an iPhone. It sees that one went out, when, how large it is, and whether it needs you, but not what it says. See [Alerts](#alerts).

Not covered: a stolen phone that is unlocked, an approval that you give to a stranger by mistake, malware on a computer, a false update of Globe itself, and a rented server, which its hosting company can reach.

A **server** is a device that others open and that opens nothing itself. It can't approve devices either. So someone who breaks into a server that is always on gets that server, and not your laptop.

## Words

- **Device**: one installation of Globe that has joined. Its kind is `phone`, `computer` or `server`.
- **Account**: what you sign in to at the relay. It holds one device list, alert settings and the list of cloud assistants.
- **Device list**: the signed record of which devices belong together. Each device keeps its own copy and checks every entry.
- **Joining**: how a new device gets on the list.
- **Channel**: the sealed connection from one device to one computer or server.

## Bytes and text

- Binary values in JSON are base64url without padding. Readers refuse any other spelling of the same bytes.
- JSON is UTF-8. Every signature, hash and code starts with a label that names its use, so that one can never stand for another.
- `‖` below joins bytes. `text(x)` is the length of `x` in UTF-8 bytes as 2 bytes, big end first, and then those bytes.

## Keys

A device makes two key pairs when it starts to join. It makes new ones each time it joins.

- An **Ed25519** pair signs. Its public key, as text, is the device's `id`.
- An **X25519** pair opens channels. Its public key is the device's `channel`.

A phone that wants [alerts](#alerts) makes one more X25519 pair for them alone.

A computer keeps them in the folder `connect` in Globe's data folder, readable by its user only. A phone keeps them in protected storage, out of backups. Nothing sends or logs a private key.

A phone also keeps threads, drafts and unsent prompts. They are in a sealed database, and its key is in the same protected storage. So a backup, or a copy to a new phone, holds nothing that can be read. A database without its key is thrown away and made anew.

## The device list

An entry is the exact text that was signed, and the signature:

```json
{"body":"{\"v\":1,\"n\":1,…}","sig":"…"}
```

`body` is JSON text:

| Field | Meaning |
| --- | --- |
| `v` | `1` |
| `n` | Its place in the list. The first is `0` |
| `prev` | The hash of the entry before it. `null` in the first |
| `at` | Milliseconds since 1970 by the signer's clock. Only for showing |
| `by` | The `id` of the device that signed |
| `add` | `{"id","channel","kind","name"}` of the device that comes in. Or: |
| `remove` | `["id",…]`, the devices that go. 1 to 32, all different |

`v`, `n` and `at` are written in digits only, with no sign, point or exponent, and are below 2^53.

The signature is Ed25519 over `"globe-connect list v1\n" ‖ body`. The hash of an entry is SHA-256 of `body`, as base64url.

A device accepts a list only if every entry passes, from the first on:

1. `n` counts up by one, and `prev` is the hash of the entry before.
2. There is exactly one of `add` and `remove`, no unknown field, and no field twice.
3. The first entry adds its own signer, which is a `phone` or a `computer`.
4. In every later entry, `by` is on the list at that point and is a `phone` or a `computer`. A `server` may sign only the removal of itself, and of nobody else in the same entry.
5. `add` names an `id` and a `channel` that were never on the list before. A device that was removed comes back with new keys.
6. Every `id` in `remove` is on the list at that point.
7. The signature is right. An `id` in `add` and the first half of a signature are points of the prime order group, and not its zero. Libraries differ about other points, and one signature must not be right for one device and wrong for another.
8. The limits hold: 2048 bytes for `body`, 200 entries, 32 devices at a time, and a `name` of 1 to 64 Unicode code points. A name has no control character (U+0000 to U+001F, U+007F to U+009F), no line or paragraph separator (U+2028, U+2029), nothing that changes the direction of text (U+061C, U+200E, U+200F, U+202A to U+202E, U+2066 to U+2069) and no half of a surrogate pair.
9. An `add` leaves room to remove everybody: the number of entries after it and the number of devices after it are at most 200 together. A removal never makes that sum larger, so nobody can fill the list to stay on it.

A device keeps the result of its checks with the list, so that it checks each entry once.

An entry with a higher `v` comes from a newer Globe. The device keeps what it has, says that Globe needs an update, and opens and serves nothing over Globe Connect until then.

### Keeping it true

The hash of the first entry names the whole list. A device saves it when it joins and never accepts another.

The list only grows. A device that holds entry `n` refuses a list that is shorter, or that has another entry at a place it already knows. A shorter one is old news from the relay: keep the longer one and carry on. A different entry at a known place, rightly signed by a device that was on the list, means that somebody made two lists: stop using Globe Connect, say so, and offer to leave and join again. The device remembers this even after a restart or after switching Globe Connect off and on. It opens and serves nothing over Globe Connect until it leaves and joins anew. Without such a signature it is junk from the relay and is only refused. A different first entry is another list, and is refused too.

A device never signs two different entries for the same place. Otherwise the relay could give one of them to half of the devices and the other one to the rest, and all of them would stop. So:

- A device saves an entry before it sends it. As long as its list ends where that entry begins, it sends that same entry and signs no other. If the person wants something else meanwhile, that follows after it.
- After a lost connection it waits for the relay's list, and sends the saved entry again if the list doesn't have it.
- Once its list has moved on, it forgets the saved entry, and signs anew if the change is still wanted.
- `conflict` without a new entry is no reason to try again. The device says that it didn't work.
- So a refused `add` can still come onto the list later, with the next connection. The device says that when it is refused, and tells the person when it happens.

The relay can hold back an entry, such as a removal. So two devices also compare lists each time a channel opens, and the one that is behind gets the missing entries there. See [The channel](#the-channel).

## Signing in

There is one way for every device, with or without a screen of its own.

1. The device makes a random **ticket** of 32 bytes. `c` is the SHA-256 of the ticket's bytes, as base64url.
2. It opens, or prints, `https://<relay>/sign-in?c=<c>&name=<device name>`.
3. The page names the device and offers GitHub and Apple. The person signs in there. The relay then shows "Go back to Globe" with a `globe://signed-in` link.
4. Meanwhile the device tries `/v1/join` with the ticket every two seconds. It is refused until the sign-in is done. A ticket ends 15 minutes after the sign-in starts.

The relay asks GitHub and Apple for no email address and no access to anything. It uses the account number that they return and drops their token at once. The **account** is `HMAC-SHA256(key of the relay, "github:<number>")` as base64url, or with `apple:`. So the relay keeps no list of people, and an account can't be guessed.

A ticket gives little: whoever holds one can see the device list, ask to join, and start the account again. It can't approve anything.

Nothing stops a person from signing in on a link that a stranger sent them. The stranger then holds that ticket, so they get the names of the person's devices, can ask to join, and can start the account again, which cuts the devices off. They still can't open or read anything, unless the person also approves them. The page of the relay names the device that signs in and says to go on only for one's own.

## Joining

The device connects to `/v1/join` with its ticket. The relay's first message is:

```json
{"type":"hello","account":"…","who":"octocat","entries":[]}
```

`who` is for showing only. The device shows it, so that a person notices if they are in somebody else's account. For Apple it is `Apple account` and four characters of the account, because the relay asks Apple for no name.

### The first device

If `entries` is empty, a phone or computer signs the first entry, sends `{"type":"append","id":1,"entry":{…}}`, and is done. A server can't be first. It says "Sign in on your phone or your computer first."

### Every other device

Both screens show the same six digits, and the person says on both that they match. The digits depend on the keys that each side really saw. Each side is bound to its own random number before it sees the other's, so the relay gets one guess in a million for each of at most 20 rounds, and a wrong guess shows two different codes.

The new device is **N**. The device that approves is **A**, a phone or a computer on the list. One round goes like this:

| | From | Message | Meaning |
| --- | --- | --- | --- |
| 1 | N | `{"type":"join","round":1,"device":{"id","channel","kind","name"},"commit":"…"}` | `commit = SHA-256("globe-connect commit v1\n" ‖ nonceN ‖ who(N))`. The relay passes it to every phone and computer that is connected, with the number `join` in front |
| 2 | A | `{"type":"answer","join":7,"round":1,"nonce":"…","first":"…"}` | Sent when the person opens the request. `first` is the hash of the first entry. The relay adds `by`, the `id` of A |
| 3 | N | `{"type":"reveal","round":1,"nonce":"…"}` | Its own nonce. Only now. A checks it against `commit`, and drops the request if it is wrong |

`nonce` is 32 random bytes. `who(N) = id ‖ channel ‖ text(kind) ‖ text(name)`, with the keys as bytes. `id of A` and `first` also go in as their 32 bytes.

Both sides then have:

```text
digest = SHA-256("globe-connect code v1\n" ‖ nonceN ‖ nonceA ‖ who(N) ‖ id of A ‖ first)
code   = the first 8 bytes of digest as a number, big end first, modulo 1000000, as 6 digits
```

They show it as `123 456`.

- On **N** the person confirms that the codes match. Without that N accepts no list, so the relay can't put it into a stranger's account.
- On **A** the person approves. A signs an `add` entry with exactly the device it saw, and appends it. `join_ended` comes as soon as N is on the list, while the person may still have to compare the code on N, so A keeps showing it until they close it. **Refuse** sends `{"type":"refuse","join":7}`. A round that was already on its way does not bring the request back. The relay also ends the ticket of the device that was refused, so it has to sign in again before it can ask once more.

N accepts the list when all of this is true:

- The list passes every rule.
- The entry that adds N has N's own `id`, `channel`, `kind` and `name`, and was signed by the A of one of N's rounds.
- The hash of the first entry is the `first` of that round.
- The person confirmed the code of that round. If they have not yet, N shows that code and asks.

Then N saves its keys and the list, and connects as a device. If the person says that the codes differ, N deletes its keys and tells them to remove it on the other device, in case it was approved there.

These rules keep the relay from trying many codes until two agree:

- A answers once each time the person opens a request. A later `join` for a request that is open changes nothing on A's screen and gets no answer by itself.
- N uses a round once. After a `reveal` it sends a new `join` with the next `round`, a new nonce and a new commit, so that another device can answer too. N shows the newest code and the name of the device it belongs to. Once the person has confirmed a code, N takes no more answers. The last `join` has `round` 20, and its code can still be confirmed.
- An account passes on at most 20 requests to join in an hour, with at most 5 from one ticket. The next one gets the error `too_many`. The rounds of one request count as one. Each ticket has one joining connection. A newer connection replaces the older one.

### When no old device is left

`{"type":"start_again","id":1}` with a ticket deletes the list and clears the counts of requests to join. The device then becomes the first one. The other devices keep the old list, so they refuse the new one until each of them joins again. This lets someone with your account cut your devices off. It does not let them in.

## The relay

One Cloudflare Worker. Two kinds of Durable Object: `Account`, one for each account, holds the device list, the connected devices and the streams. `SignIn`, one for each ticket, lives for 15 minutes. There is no other database. The relay checks the list's rules too. That only keeps junk out. No device relies on it.

### Requests

| Request | Who | What |
| --- | --- | --- |
| `GET /sign-in` and below | A browser | The pages of [Signing in](#signing-in) |
| `GET /health` | Anyone | Whether the settings and bindings are ready |
| `GET /v1/join` | `Authorization: Ticket <ticket>` | WebSocket for a device that joins |
| `GET /v1/device?serves=0` or `1` | A device | WebSocket that a device keeps while it runs. `serves=1` means that others may open it |
| `GET /v1/open/<id>` | A phone or computer | WebSocket that becomes one end of a stream to that device |
| `GET /v1/accept/<stream>` | The device being opened | WebSocket that becomes the other end |

The relay serves `https` alone. It answers 404 to everything over plain `http`, unless the address is `localhost`, `127.0.0.1` or `[::1]`.

`/health` answers 200, or 503 if `problems` names anything:

```json
{"ok":true,"protocol":1,"signIn":["github"],"alerts":false,"invited":true,"problems":[]}
```

`problems` names missing bindings or invalid settings and never gives a secret value. `invited` says that the relay has a list of who may use it. This check asks neither GitHub nor Apple and reads no stored account data. See [operating a relay](relay-operations.md) for the preflight and external checks.

A device proves itself with:

```text
Authorization: Globe <account>.<id>.<at>.<signature>
signature = Ed25519 over "globe-connect relay v1\n" ‖ <host of the relay> ‖ "\n" ‖ <path with query> ‖ "\n" ‖ <account> ‖ "\n" ‖ <at>
```

`<host of the relay>` is the host as in the address: in small letters, with the port only if it is not the usual one. `at` is the time in milliseconds. The relay allows 10 minutes of difference. A refusal is an HTTP status with `{"code":"…","message":"…"}`:

| Status | `code` | |
| --- | --- | --- |
| 401 | `not_signed_in` | The ticket is not signed in yet, or has ended |
| 401 | `not_listed` | The device is not on the list, or the signature is wrong |
| 401 | `clock` | The device's clock is wrong. `now` has the relay's time |
| 403 | `not_allowed` | A server tried to open something |
| 403 | `not_invited` | The relay has a list of who may use it, and this account is not on it. A device that joins stops there. One that has joined says so and keeps its keys and its list |
| 404 | `offline` | That device is not connected, or does not serve |
| 426 | `upgrade_required` | The request is in order, and has to come as a WebSocket |
| 429 | `too_many` | A limit |

After `clock` a device corrects its time by `now` and tries again. It believes the relay for at most 24 hours of difference. If there is more, the device says that its own clock is wrong, and signs nothing with the relay's time. Otherwise the relay could collect signatures for a time far ahead.

A plain `GET` gets the same refusals, and 426 if there is none. An app that can't read why a WebSocket failed asks this way.

### Messages of a device

JSON text. The device sends the text `ping` every 30 seconds and gets `pong`. A device that has not done so for 90 seconds counts as gone. The relay looks at that when somebody connects or opens a stream, and runs no timer for it.

| From | Message | |
| --- | --- | --- |
| Relay | `{"type":"list","entries":[…],"online":["id"]}` | First message. The whole list |
| Relay | `{"type":"entry","entry":{…}}` | A new entry |
| Relay | `{"type":"online","online":["id"]}` | The devices that serve and are connected, on each change |
| Relay | `{"type":"join","join":7,"round":1,"device":{…},"commit":"…"}` | Somebody wants to join. Again for each round, and to a device that connects meanwhile. Not sent to servers |
| Relay | `{"type":"reveal","join":7,"round":1,"nonce":"…"}` | Only to the device that answered that round |
| Relay | `{"type":"join_ended","join":7}` | It was approved or refused, or the device left |
| Relay | `{"type":"stream","stream":"…","from":"id"}` | Somebody opens this device |
| Relay | `{"type":"done","id":1}` or `{"type":"error","id":1,"code":"…","message":"…"}` | Reply to the message with that `id` |
| Relay | `{"type":"alerts","phones":[…]}` | To computers and servers. See [Alerts](#alerts) |
| Relay | `{"type":"gone"}` | The account was deleted or started again. The relay closes after it |
| Device | `{"type":"append","id":1,"entry":{…}}` | Add an entry. `conflict` if somebody else was first: take the new entries, check again and sign anew. See [Keeping it true](#keeping-it-true) |
| Device | `answer`, `refuse` | See [Joining](#joining) |
| Device | `alerts`, `alert` | See [Alerts](#alerts) |
| Device | `{"type":"delete_account","id":1}` | Deletes everything that the relay has. Not from a server |

A joining device gets `hello`, `answer`, `refused`, `entries` (the whole list, once it is on it), `done` and `error`. It may send `join`, `reveal`, `append` (only the first entry of an empty list) and `start_again`.

The relay closes a connection with 4401 (the device was removed, or the account or ticket is gone), 4408 (silent too long), 4409 (the same device connected again), 4429 (a limit), or 1002, 1003, 1007 or 1009 for a message that it can't take.

### Streams

1. The opener connects to `/v1/open/<id>`. The relay sends `stream` to that device.
2. That device connects to `/v1/accept/<stream>` within 10 seconds, or the opener gets the close code 4404.
3. The relay sends the text `open` to the opener. From here on both ends send binary messages, and the relay passes each on as it is. The text `ping` is answered with `pong` by the relay and not passed on. Any other text message, or one over 65535 bytes, ends the stream.
4. When one end closes, the relay closes the other with the same code.

When an entry removes a device, the relay closes all its connections. The computers do the same on their own.

### Limits

| | |
| --- | --- |
| Devices connected, for each account | 32, one connection for each device. A newer one replaces the older |
| Devices that join at once | 3 |
| Requests to join, for each account and hour | 20, at most 5 from one ticket |
| Streams to one device | 8 |
| Taken in, for each account and day | 2 GiB and 1,000,000 messages, of streams and of devices |
| Alerts, for each account | 200 an hour and 500 a day. One for each phone that gets it |
| One sealed alert | 3600 characters |
| Sign-in pages, for each IPv4 address or IPv6 /64 | 30 a minute, and 120 for each IPv6 /48 |
| Connections, for each IPv4 address or IPv6 /64 | 120 a minute, and 480 for each IPv6 /48 |
| Cloud assistants | 10 per account |
| Cloud assistant storage | 50 open tasks and 2 MiB per assistant, including unheard posts and reports |
| One cloud assistant text | 16 KiB and a device message of at most 128 KiB characters for `assistant_say` |
| Cloud assistant calls | 120 a minute per assistant, 600 a minute per IPv4 address or IPv6 /64, and 2400 per IPv6 /48 |
| Consent code attempts | 5 a minute per IPv4 address or IPv6 /64, and 20 per IPv6 /48 |
| Waking cloud assistants | 30 outbound attempts an hour per assistant, including challenges and retries. Up to 5 event subscriptions |

Past the day's limit no stream opens. Messages close their connection except when an append, an account deletion or the removal of a cloud assistant succeeds.

### What it keeps

The device list: names, public keys and times. For each phone that wants alerts, the address that Apple gave it, its level and its key for alerts, until it switches them off or is removed. A count of what the day has used, one of the alerts, and the times of the last hour's requests to join, each with a mark of the sign-in it came from. For 15 minutes after a sign-in, the account and the GitHub user name. No email address, no sealed channel content, no log of IP addresses. Deleting the account deletes the list. The counts go at midnight UTC.

## Cloud assistants

Only computers and servers can send these messages. Every assistant belongs to the device that added it. A directory and separate storage for each assistant hold its settings, tasks, recent posts, unheard replies, token digests and callback secrets. Removing a device, starting the list again or deleting the account also ends its assistants' access.

Each request includes an `id` and gets `done` or `error` with that same `id`. An assistant id is 16 bytes encoded as base64url. The relay gives its object a separate random name.

| From | Message | Fields and effect |
| --- | --- | --- |
| Device | `assistant_add` | `assistant`, `maker` (`chatgpt`, `claude`, `grok` or `muse`). Repeating the same pair is safe |
| Device | `assistant_code` | `assistant`. Reply includes a new `code` and its expiry `until` in milliseconds since the Unix epoch |
| Device | `assistant_key` | `assistant`. Reply includes a new fixed `key`. Replaces the old key |
| Device | `assistant_wake` | `assistant`, `url` and `key`. Leave both URL and key out to turn off the webhook |
| Device | `assistant_remove` | `assistant`. Removes the assistant and ends its tokens |
| Device | `assistant_say` | `assistant`, positive integer `seq`, `task`, `what`. Task IDs contain 1 to 64 ASCII letters, digits, underscores or hyphens |
| Relay | `assistants` | `assistants` array after `list` and `alerts`, then when status changes. Each record has `assistant`, `linked`, `looked` (milliseconds rounded down to a minute or null), `wakes` and `seq` |
| Relay | `assistant_said` | `assistant`, `n`, `at` (milliseconds), `task`, `what`. It is replayed after reconnect until heard |
| Device | `assistant_heard` | `assistant`, `n`. Deletes unheard replies through `n` |

Each `what` has a `type`. The computer can send these types with `assistant_say`.

- `assigned` carries `project`, `title` and `text`.
- `posted` carries `by`, `from` (`user`, `main`, `globe` or `task`), and `text`. The role comes from `from`.
- `state` carries `state` (`sent_back`, `done` or `dropped`). Include `text` for `sent_back`. Closing a task deletes its text and posts. Unheard replies stay until acknowledged.
- `removed` carries either the original post's `seq` or its `n`.

For `assistant_said`, `posted` carries `text`, and `report` carries `state` (`ready` or `blocked`) and `text`.

Send one `assistant_say` at a time for each assistant and wait for the reply. A `seq` no greater than the last accepted one returns `done` without changes. A `limit` leaves the sequence available to retry. After `not_found` for a closed task, continue with the next sequence. Reply numbers `n` start at 1 and have no gaps. Removing and adding an assistant starts both counters again.

### MCP and consent

The relay serves stateless Streamable HTTP at `/mcp` for protocol versions 2025-03-26, 2025-06-18, 2025-11-25 and 2026-07-28. It returns JSON and supports `server/discover` for the last version. The bearer credential identifies the assistant. Its tools are `board_read` (optionally with a task ID), `board_post` and `task_report`. A task read returns the task and up to 20 posts. A closed task and an unknown task give the same refusal.

OAuth metadata is at `/.well-known/oauth-protected-resource` (also with `/mcp` appended) and `/.well-known/oauth-authorization-server`. Registration is stateless. Registered redirect URIs use HTTPS or loopback. Authorization uses PKCE S256 and the MCP `resource` address. The consent page shows the redirect host and asks for the code Globe made. ChatGPT codes require a callback on its maker domain or loopback. Grok Bot's callback host is unconfirmed, so its code works with any registered redirect.

Consent codes expire in ten minutes. Access tokens expire in an hour. A refresh token remains usable until a replacement is used. Reuse after that ends the grant. Replaying a redeemed authorization code with matching client and proof also ends its grant. Credentials and codes are stored as digests. The relay stores callback secrets so it can sign or authenticate wake requests.

### Waking

`events/list`, `events/subscribe` and `events/unsubscribe` expose one event, `task_waiting`. A delivery carries `data.tasks` with task IDs and no post text. The relay verifies the callback with a challenge and signs deliveries with Standard Webhooks. An event subscription lasts up to seven days and ends with its credential. A routine webhook sends the same event with the configured bearer key.

Both kinds require HTTPS and a public hostname, reject literal IP addresses, ignore redirects and time out after ten seconds. Workers cannot pin DNS, so the hostname check cannot verify the resolved address. New work within ten seconds is grouped. Failed deliveries are retried with increasing intervals and the same event ID unless newer work replaces the delivery. A 410 ends delivery to that callback.

## The channel

The opener and the computer speak `Noise_XK_25519_ChaChaPoly_SHA256`. The opener is the initiator. It takes the computer's `channel` key from its own checked list, never from the relay.

The prologue is `"globe-connect channel v1\n" ‖ hash of the first entry ‖ "\n" ‖ id of the computer`, all as text.

Each handshake message is one binary message. The payloads are JSON:

| | Payload |
| --- | --- |
| 1, opener | Empty |
| 2, computer | `{"n":4,"hash":"…"}`, the last entry it has |
| 3, opener | `{"id":"…","n":5,"hash":"…"}`, its own id and the last entry it has |

After the handshake each sealed message starts with one byte:

| Byte | Rest |
| --- | --- |
| `0` | A piece of a text message. More follows |
| `1` | The last piece of a text message |
| `2` | 4 bytes, big end first: how many bytes of pieces the reader has taken since it last said so |

A piece has at least 1 byte. A sender has at most 1 MiB of pieces on the way that the reader has not taken. Only the bytes of the text count, not the first byte or the seal. The reader says what it has taken before one more full piece would make it more than 256 KiB, and never says 0. So a slow phone makes the computer wait, and nothing piles up in the relay. Each end goes on reading while it waits to send, or both could wait for each other. A computer accepts text messages up to 1 MiB, an opener up to 16 MiB.

The first text message each way brings the other up to date:

1. The opener sends `{"entries":[…]}`: what it has after the computer's `n`. It is empty if the computer has as much or more.
2. The computer checks and saves them. Then it looks up the opener on its list. The opener has to be there now, be a `phone` or a `computer`, and have the `channel` key that this handshake proved. If not, the computer sends `{"refused":"not_listed"}` and closes.
3. The computer sends `{"entries":[…]}`: what the opener misses. The opener checks and saves them, and closes if the computer is no longer on the list.

If the entries at the lower of the two `n` differ, the side that sees it closes, as in [Keeping it true](#keeping-it-true).

Then the [remote protocol](remote-protocol.md) starts with the computer's `hello`. The channel has already proved who the opener is, so there is no `pair` or `sign_in`, and both are refused with `invalid_message`, as is `unpair`. Pings, limits and retries are those of the remote protocol.

A computer ends every channel of a device as soon as its list says that the device is gone. What a device asked before that is finished. Nothing starts after it.

## Alerts

An agent on a [message board](remote-protocol.md#the-message-board) can need the user while their phone is asleep. The computer then sends an alert through the relay and Apple. Neither can read it.

### The phone asks for them

The phone makes an X25519 pair for alerts and never uses its `channel` key for them: the part of the app that opens alerts runs while the phone is locked. It tells the relay over `/v1/device`, and again on a connection after something changed:

```json
{"type":"alerts","id":1,"level":"needed","token":"<hex>","sandbox":false,"key":"…","sig":"…"}
```

| Field | Meaning |
| --- | --- |
| `level` | `all`, or `needed` for only those where an agent needs the user |
| `token` | The address that Apple gave this phone, in hex |
| `sandbox` | `true` when the app uses a development provisioning profile, including a Release build signed for development |
| `key` | The public key for alerts |
| `sig` | The phone's Ed25519 key over `"globe-connect alerts v1\n" ‖ hash of the first entry ‖ "\n" ‖ key`, all as text |

To switch them off it sends `{"type":"alerts","id":1,"level":"off"}` and nothing else, and the relay deletes what it had. The reply is `done`, or an error: `not_offered` if this relay can't reach Apple, or `invalid`. Only a phone may send this.

The relay keeps it beside the device and drops it with the device. After `list` and on each change, it tells the computers and servers which phones want alerts, without the token:

```json
{"type":"alerts","phones":[{"id":"…","key":"…","sig":"…","level":"needed"}]}
```

### The computer sends one

A computer seals only for a phone that is on its own checked list and whose `sig` is right. So the relay can't have an alert sealed for a key of its own. It leaves out the phones whose `level` doesn't want this alert.

```json
{"type":"alert","id":2,"needed":true,"to":[{"id":"…","sealed":"…"}]}
```

`sealed` is HPKE (RFC 9180) in base mode with X25519, HKDF-SHA256 and ChaCha20-Poly1305. `info` is `globe alert v1`, and there is no additional data. It is the base64url text of the encapsulated key, which is 32 bytes, ‖ the ciphertext. Inside is JSON:

```json
{"body":"{\"by\":\"…\",…}","sig":"…"}
```

`sig` is the computer's Ed25519 key over `"globe alert v1\n" ‖ body`. `body` is JSON text:

| Field | Meaning |
| --- | --- |
| `by`, `to` | The `id` of the computer and of the phone |
| `at` | Milliseconds since 1970 by the computer's clock |
| `space` | The space of the board |
| `entry` | The post that it is about. Absent if a thread waits for a permission or an answer |
| `task` | The task that the post is in. Absent for `#main-chat` |
| `thread` | The thread that waits, in place of `entry` |
| `title`, `text` | What to show, at most 120 and 300 bytes. Plain text from an agent |

The reply is `done` once Apple has taken the alert for every phone that still wants it, also if none does. `limit` means that the account has sent too many, `not_offered` that this relay can't reach Apple, and `failed` that Apple didn't take it. The computer tries again after `failed` or a lost connection, waiting longer each time. So an alert can come twice. A phone shows the second one in place of the first, by `by`, `space` and `entry` or `thread`.

An alert that needs the user waits for a connection for as long as its question or mention is open. An update that is older than 10 minutes is dropped. The board notes an alert once the relay took it, and hands it out again after a restart if it didn't.

### Apple

The relay asks Apple with `POST /3/device/<token>`. `apns-push-type` is `alert`, `apns-priority` is `10` and `apns-expiration` is a day ahead:

```json
{"aps":{"alert":{"title":"Globe","body":"An agent needs you"},"sound":"default","mutable-content":1},"s":"<sealed>"}
```

An update that needs nobody says `An agent has an update` and has no sound. The relay checks each phone's `level` too. It forgets a token that Apple calls dead.

### The phone shows it

The app opens `s` before iOS shows the alert, and shows `title` and `text` in place of the fixed sentence. It does so only if all of this is true:

- The seal opens with its key for alerts.
- `by` is a computer or a server on the phone's own checked list, and `sig` is right.
- `to` is the phone's own `id`.

If not, it shows one of the two fixed sentences, `An agent needs you` or `An agent has an update`, and never other words from `aps.alert`. So the relay can't put words of its own on the screen.

`fixtures/globe-connect/alerts.json` has one sealed alert with made-up keys, to open in a test.

### The username

Agents reach the user with `@` and a name. The computer keeps it with its boards, and there is one for the whole computer. The computer's page and the phone app ask "What should agents call you?" once the person is signed in, and offer the GitHub name if it is allowed. The person can skip it. The answer goes to the computer with [`set_username`](remote-protocol.md#the-message-board) through the channel, and never to the relay.

## Removing a device

Any phone or computer can remove any device. It signs one `remove` entry for everybody who has to go, and appends it. Then it opens its channels again, so that every computer it reaches hears of it even if the relay keeps quiet. A computer that is off hears of it from the first device or relay that reaches it.

Globe follows the chain of approvals from the device that goes. It names the devices still on the list and offers to remove them too. The chain ends at the device in the person's hand, because the person approved what came after it. The person can choose to remove only the selected device.

Whoever a removed device brings in after the person was asked goes with it. The question was made from a list with a certain number of entries. From there on, in order, each `add` that was signed by a device that goes adds one more that goes. Those of them that are still listed are in the one entry. The device works this out each time it signs. So a device can't stay by bringing in another one at the last moment.

A computer cuts the device off by itself at once, before the relay has the entry, and remembers to send it. A phone has nobody to cut off. It saves the pending removal and shows it as Removing until the devices are gone. If another entry takes its place, the phone checks the list again and signs a new removal if needed.

## Being taken off

The relay's `not_listed` and `gone` are only its word. A device then stops using Globe Connect, says so, and keeps its keys and its list. A computer tries again every 5 minutes, and a phone when the person asks. Both offer to join again. Only a signed entry that removes the device makes it delete its keys. So does the person who leaves with it. If a saved approval goes through as a phone or computer leaves, it removes the newcomer in the same entry as itself. It also includes any removals still in progress. A server removes only itself. A computer then also deletes what an earlier run left in the folder: a damaged file, or half of one. It does the same when it joins anew.

## On the computer's screen

`crates/globe/src/shell/connect.rs` is the page in Settings, `connect/asking.rs` is the card and the sheet for a device that wants to join, and `connect/text.rs` is what they say. They show the `Status` of `crates/globe-host/src/connect.rs` and send its `Ask`s. The phone app uses the same words, in `mobile/src/present-connect.ts`.

- While the state is `NotSetUp`, the page is the one for phone access and has its name.
- The browser opens once for each press of the button, and only for the sign-in page of this build's relay, or for one on this computer.
- An answer to a code counts only for the code that was drawn when the person pressed.
- The card takes neither the screen nor the keyboard. Only opening the sheet makes a code.
- `Device::added_by` gives the approver’s name for display. The removal question names the devices in `Device::let_in`, which follows the chain of approvals, without this computer and removals already in progress. It remembers the size of the list when the question opens.

### Looking at every state

These pictures need no relay and no account. `CONNECT_WIDTH` and `CONNECT_HEIGHT` change the size of the window. This works on macOS only:

```sh
CONNECT_PICTURES=/tmp/globe-connect cargo test --locked -p globe --lib pictures -- --ignored
```

For the real thing, run the practice relay in one terminal. It has two invented computers, Laptop and Box:

```sh
(cd relay && pnpm install --frozen-lockfile)
(cd mobile && pnpm install --frozen-lockfile && node scripts/practice-connect.ts)
```

In another terminal, open a window with a home folder of its own, so that it doesn't touch your threads, your sign-ins or the Globe that you use:

```sh
cargo build --locked -p globe
H=$(mktemp -d /tmp/globe.XXXX)
env -i HOME="$H" CFFIXED_USER_HOME="$H" TMPDIR="$H" PATH=/usr/bin:/bin \
    GLOBE_RELAY=http://localhost:8797 target/debug/globe "$H"
```

Open **Settings**, then **Phones and computers**. A third terminal says what happens next, with `curl 127.0.0.1:8798/COMMAND`:

| To see | Do |
| --- | --- |
| Signing in | Press **Sign in**. The page in the browser signs in too, or `sign-in` does it for you |
| The first device | `empty` before signing in |
| Waiting for another device | `first` before signing in |
| The code to compare | `look`, which also prints the code that Laptop shows |
| The other device approved first | `look`, then `approve`, then **It is the same** |
| Codes match, not approved yet | `look`, then **It is the same**. `approve` ends it |
| Refused | `refuse` |
| A device that asks | `ask-box` or `ask-laptop`. `code` prints the code on its screen, `withdraw` ends it |
| No connection | `down`, and `up` ends it |
| A newer Globe elsewhere | `newer`. After `up`, switch off and on again |
| Not in the account any more | `empty` |
| Two different device lists | `fork` |
| Off, leaving and signed out | The switch, and **Leave with this computer** |

Without `GLOBE_RELAY`, the same window shows the page as it is today. Quit with **Stop Everything and Quit**, and delete the folder.
