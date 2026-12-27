// The real Worker in Cloudflare's local runtime, a stand-in for GitHub and
// Apple, a browser that signs in, and devices with real WebSockets. The test
// reaches the Worker the way the apps will, over the network.

import assert from 'node:assert/strict';
import { createHash, generateKeyPairSync, randomBytes, verify } from 'node:crypto';
import { createServer } from 'node:http';
import type { AddressInfo } from 'node:net';
import { createTestHarness } from 'wrangler';
import WebSocket from 'ws';
import { encode } from '../../mobile/src/connect/bytes.ts';
import { createApprover, createJoiner } from '../../mobile/src/connect/join.ts';
import {
  checkList,
  makeKeys,
  mergeList,
  signEntry,
  type Change,
  type Device as Listed,
  type Entry,
  type Kind,
  type ListState,
} from '../../mobile/src/connect/list.ts';
import { deviceAuthorization, ticketChallenge } from '../../mobile/src/connect/relay-auth.ts';

export type Json = Record<string, any>;

export const ACCOUNT_KEY = 'an account key that only these tests use';
const random = (length: number) => new Uint8Array(randomBytes(length));
const b64 = (value: string | Buffer) => Buffer.from(value).toString('base64url');

// GitHub and Apple.

export type Person = {
  id: number;
  login?: string;
  /** Claims of Apple's token to get wrong. */
  claims?: Json;
};

/** An alert as Apple got it. */
export type Pushed = { token: string; headers: Json; body: Json };

type Grant = { person: Person; redirect: string; challenge: string | null; nonce: string | null };

async function fakeProviders() {
  const { privateKey, publicKey } = generateKeyPairSync('ec', { namedCurve: 'P-256' });
  const grants = new Map<string, Grant>();
  let url = '';

  /** The claims of a token that this relay signed, or nothing. */
  const signed = (token: string, keyId: string): Json | null => {
    const [head = '', body = '', signature = ''] = token.split('.');
    const read = (part: string) => JSON.parse(Buffer.from(part, 'base64url').toString());
    const good =
      read(head).alg === 'ES256' &&
      read(head).kid === keyId &&
      verify(
        'sha256',
        Buffer.from(`${head}.${body}`),
        { key: publicKey, dsaEncoding: 'ieee-p1363' },
        Buffer.from(signature, 'base64url'),
      );
    return good ? read(body) : null;
  };

  const appleSecretIsGood = (secret: string) => {
    const claims = signed(secret, 'apple-key');
    return (
      claims?.iss === 'apple-team' &&
      claims.sub === 'apple-client' &&
      claims.aud === url &&
      claims.exp > Date.now() / 1000
    );
  };

  /** What a phone's address answers in place of yes. */
  const answers = new Map<string, { status: number; reason: string }>();
  const pushed: Pushed[] = [];

  const server = createServer(async (request, response) => {
    let body = '';
    for await (const chunk of request) body += chunk;
    const sent = new URLSearchParams(body);
    const reply = (status: number, value: Json) => {
      response.writeHead(status, { 'content-type': 'application/json' });
      response.end(JSON.stringify(value));
    };
    const token = /^\/3\/device\/(\w+)$/.exec(request.url ?? '')?.[1];
    if (token) {
      const { headers } = request;
      const claims = signed(headers.authorization?.replace('bearer ', '') ?? '..', 'push-key');
      const fresh = claims?.iss === 'push-team' && Date.now() / 1000 - claims.iat < 3600;
      if (request.method !== 'POST' || !fresh) return reply(403, { reason: 'InvalidProviderToken' });
      const answer = answers.get(token);
      if (answer) return reply(answer.status, { reason: answer.reason });
      pushed.push({ token, headers, body: JSON.parse(body) });
      return reply(200, {});
    }
    const grant = grants.get(sent.get('code') ?? '');
    if (request.url === '/login/oauth/access_token') {
      const proven = createHash('sha256').update(sent.get('code_verifier') ?? '').digest();
      const good =
        sent.get('client_id') === 'github-client' &&
        sent.get('client_secret') === 'github-secret' &&
        sent.get('redirect_uri') === grant?.redirect &&
        proven.toString('base64url') === grant.challenge;
      // GitHub answers 200 to its refusals.
      return reply(200, good ? { access_token: `for ${sent.get('code')}` } : { error: 'bad' });
    }
    if (request.url === '/user') {
      const code = request.headers.authorization?.replace('Bearer for ', '') ?? '';
      const person = grants.get(code)?.person;
      if (!person || !request.headers['user-agent']) return reply(403, {});
      return reply(200, { id: person.id, login: person.login ?? `person-${person.id}` });
    }
    if (request.url === '/auth/token') {
      const good =
        grant &&
        sent.get('client_id') === 'apple-client' &&
        sent.get('grant_type') === 'authorization_code' &&
        sent.get('redirect_uri') === grant.redirect &&
        appleSecretIsGood(sent.get('client_secret') ?? '');
      if (!good) return reply(400, { error: 'invalid_grant' });
      const claims = {
        iss: url,
        aud: 'apple-client',
        exp: Math.floor(Date.now() / 1000) + 600,
        sub: `apple-user-${grant.person.id}`,
        nonce: grant.nonce,
        ...grant.person.claims,
      };
      return reply(200, { id_token: `${b64('{}')}.${b64(JSON.stringify(claims))}.` });
    }
    reply(404, {});
  });
  await new Promise<void>((done) => server.listen(0, '127.0.0.1', done));
  url = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;

  return {
    url,
    appleKey: privateKey.export({ type: 'pkcs8', format: 'pem' }).toString(),
    answers,
    pushed,
    /** The person says yes on the provider's page. The way back to the relay. */
    approve(location: string, person: Person): string {
      const asked = new URL(location).searchParams;
      const code = encode(random(16));
      const redirect = asked.get('redirect_uri')!;
      grants.set(code, {
        person,
        redirect,
        challenge: asked.get('code_challenge'),
        nonce: asked.get('nonce'),
      });
      return `${redirect}?${new URLSearchParams({ code, state: asked.get('state')! })}`;
    },
    close: () => new Promise((done) => server.close(done)),
  };
}

// What wakes the assistants.

/** A delivery as the address that it was for got it. */
export type Woken = { headers: Json; text: string; body: Json };
type Answer = { status: number; headers?: Record<string, string>; body?: string; after?: Promise<void> };

/** Stands in for every address on the web that the relay sends to. */
async function fakeWeb() {
  const got = new Map<string, Woken[]>();
  /** What an address answers, if not the challenge or yes. */
  const answers = new Map<string, (woken: Woken) => Answer>();
  let wake = () => {};
  const server = createServer(async (request, response) => {
    let text = '';
    for await (const chunk of request) text += chunk;
    const url = decodeURIComponent((request.url ?? '').slice(1));
    const woken = { headers: request.headers, text, body: JSON.parse(text) };
    const answer = answers.get(url)?.(woken) ?? {
      status: 200,
      body: JSON.stringify({ challenge: woken.body.challenge }),
    };
    got.set(url, [...(got.get(url) ?? []), woken]);
    wake();
    await answer.after;
    response.writeHead(answer.status, answer.headers);
    response.end(answer.body);
  });
  await new Promise<void>((done) => server.listen(0, '127.0.0.1', done));
  const arrived = (url: string) => got.get(url) ?? [];
  return {
    url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
    answers,
    arrived,
    /** What came to `url`, once there are `count`. */
    async until(url: string, count: number): Promise<Woken[]> {
      const deadline = Date.now() + PATIENCE;
      while (arrived(url).length < count) {
        assert.ok(Date.now() < deadline, `${arrived(url).length} of ${count} came to ${url}`);
        await new Promise<void>((done) => {
          const timer = setTimeout(done, 100);
          const others = wake;
          wake = () => (clearTimeout(timer), others(), done());
        });
        wake = () => {};
      }
      return arrived(url);
    },
    close: () => new Promise((done) => server.close(done)),
  };
}

// The relay.

let address = 0;
/** The settings of a relay that may ask Apple to pass alerts on. */
export const pushVars = (providers: { url: string; appleKey: string }) => ({
  APNS_KEY: providers.appleKey,
  APNS_KEY_ID: 'push-key',
  APNS_TEAM_ID: 'push-team',
  APNS_TOPIC: 'com.example.globe',
  APNS_URL: providers.url,
});

/** An address of its own, so that one test's limits are not another's. */
export const someAddress = () => `10.${(address >> 16) & 255}.${(address >> 8) & 255}.${address++ & 255}`;

export async function startRelay(vars: Record<string, string> = {}) {
  const providers = await fakeProviders();
  const web = await fakeWeb();
  const harness = createTestHarness({
    workers: [
      {
        configPath: new URL('../wrangler.jsonc', import.meta.url),
        vars: {
          ACCOUNT_KEY,
          GITHUB_CLIENT_ID: 'github-client',
          GITHUB_CLIENT_SECRET: 'github-secret',
          APPLE_CLIENT_ID: 'apple-client',
          APPLE_TEAM_ID: 'apple-team',
          APPLE_KEY_ID: 'apple-key',
          APPLE_PRIVATE_KEY: providers.appleKey,
          GITHUB_URL: providers.url,
          GITHUB_API_URL: providers.url,
          APPLE_URL: providers.url,
          ...pushVars(providers),
          WAKE_URL: web.url,
          WAKE_SECONDS: '0.3',
          ...vars,
        },
      },
    ],
  });
  const { url } = await harness.listen();
  const origin = url.origin;

  return {
    origin,
    host: url.host,
    providers,
    web,
    harness,
    /** Puts the account to sleep, with its connections kept, as Cloudflare does. */
    evict: (account: string) =>
      harness.getWorker().evictDurableObject('Account', { name: account, webSockets: 'hibernate' }),
    async stop() {
      await harness.close();
      await providers.close();
      await web.close();
    },
  };
}

export type Relay = Awaited<ReturnType<typeof startRelay>>;

// A browser.

export type Start = { ticket?: Uint8Array; name?: string; provider?: 'github' | 'apple' };

/** Presses the button on the sign-in page: where it leads, and the cookie. */
export async function press(relay: Relay, c: string, provider = 'github') {
  const response = await fetch(`${relay.origin}/sign-in/${provider}`, {
    method: 'POST',
    redirect: 'manual',
    headers: { origin: relay.origin, 'cf-connecting-ip': someAddress() },
    body: new URLSearchParams({ c }),
  });
  assert.equal(response.status, 303);
  return {
    location: response.headers.get('location')!,
    cookie: response.headers.get('set-cookie')!.split(';')[0]!,
  };
}

export const come = (url: string, cookie?: string) =>
  fetch(url, { headers: { 'cf-connecting-ip': someAddress(), ...(cookie && { cookie }) } });

/** The whole way through the browser. The ticket that is now signed in. */
export async function signIn(
  relay: Relay,
  person: Person,
  { ticket = random(32), provider = 'github' }: Start = {},
) {
  const { location, cookie } = await press(relay, ticketChallenge(ticket), provider);
  const done = await come(relay.providers.approve(location, person), cookie);
  assert.equal(done.status, 200, await done.clone().text());
  return ticket;
}

// Sockets.

const PATIENCE = 8000;

export class Socket {
  /** Binary messages as bytes, `ping` and `pong` and `open` as text. */
  readonly #queue: (Json | string | Buffer)[] = [];
  #wake = () => {};
  readonly closed: Promise<{ code: number; reason: string }>;
  readonly ws: WebSocket;
  /** What a computer was told of its assistants when it connected. */
  assistants: Json[] = [];

  constructor(ws: WebSocket) {
    this.ws = ws;
    ws.on('message', (data: Buffer, binary) => {
      const text = binary ? '' : data.toString();
      this.#queue.push(binary ? data : text.startsWith('{') ? JSON.parse(text) : text);
      this.#wake();
    });
    this.closed = new Promise((done) => {
      ws.on('close', (code, reason) => {
        done({ code, reason: reason.toString() });
        this.#wake();
      });
    });
    ws.on('error', () => {});
  }

  async take(): Promise<Json | string | Buffer> {
    const deadline = Date.now() + PATIENCE;
    while (this.#queue.length === 0) {
      assert.ok(this.ws.readyState !== WebSocket.CLOSED, 'the connection closed');
      assert.ok(Date.now() < deadline, 'nothing arrived');
      await new Promise<void>((wake) => {
        const timer = setTimeout(wake, 500);
        this.#wake = () => (clearTimeout(timer), wake());
      });
    }
    return this.#queue.shift()!;
  }

  /** The next message, which has to be of this `type`. */
  async next(type: string): Promise<Json> {
    const message = (await this.take()) as Json;
    assert.equal(message.type, type, JSON.stringify(message));
    return message;
  }

  /** The next message of this `type`, past any others. */
  async until(type: string): Promise<Json> {
    for (;;) {
      const message = (await this.take()) as Json;
      if (message.type === type) return message;
    }
  }

  /** The next message that this is right for. The others stay. */
  async pick(right: string | ((message: Json) => boolean)): Promise<Json> {
    const others = [];
    for (;;) {
      const message = (await this.take()) as Json;
      if (typeof right === 'string' ? message.type === right : right(message)) {
        this.#queue.unshift(...others);
        return message;
      }
      others.push(message);
    }
  }

  send(message: Json | string | Uint8Array) {
    const plain = typeof message === 'string' || message instanceof Uint8Array;
    this.ws.send(plain ? message : JSON.stringify(message));
  }

  /** Everything that arrived before the relay answered this. */
  async settle(): Promise<(Json | string | Buffer)[]> {
    this.send('ping');
    const seen = [];
    for (;;) {
      const message = await this.take();
      if (message === 'pong') return seen;
      seen.push(message);
    }
  }

  async close(code = 1000) {
    this.ws.close(code);
    await this.closed;
  }
}

export type Refusal = { status: number; code: string; message: string; now?: number };

/** The socket, or the refusal that came in its place. */
export function connect(
  relay: Relay,
  path: string,
  authorization: string,
  ip = someAddress(),
): Promise<Socket | Refusal> {
  const ws = new WebSocket(`${relay.origin.replace('http', 'ws')}${path}`, {
    headers: { authorization, 'cf-connecting-ip': ip },
    // The local runtime ends the TCP connection seconds after a close that the
    // relay starts. The code is in the close frame, which is here at once.
    closeTimeout: 100,
  } as object);
  // The socket listens at once: the relay may speak before the caller does.
  const socket = new Socket(ws);
  return new Promise((done, fail) => {
    ws.once('open', () => done(socket));
    ws.once('error', fail);
    ws.once('unexpected-response', async (_, response) => {
      let body = '';
      for await (const chunk of response) body += chunk;
      done({ status: response.statusCode!, ...JSON.parse(body) });
    });
  });
}

export async function accepted(result: Promise<Socket | Refusal>): Promise<Socket> {
  const socket = await result;
  assert.ok(socket instanceof Socket, JSON.stringify(socket));
  return socket;
}

export async function refused(result: Promise<Socket | Refusal>): Promise<Refusal> {
  const refusal = await result;
  assert.ok(!(refusal instanceof Socket), 'it was let in');
  return refusal;
}

// Devices.

export const join = (relay: Relay, ticket: Uint8Array) =>
  connect(relay, '/v1/join', `Ticket ${encode(ticket)}`);

/** An installation of Globe, with its keys and its copy of the list. */
export class Device {
  readonly keys = makeKeys(random);
  readonly listed: Listed;
  account = '';
  entries: Entry[] = [];
  list!: ListState;
  readonly relay: Relay;

  constructor(relay: Relay, kind: Kind, name = `Test ${kind}`) {
    this.relay = relay;
    this.listed = { id: this.keys.id, channel: this.keys.channel, kind, name };
  }

  authorization(path: string, at = Date.now()) {
    const { account, keys, relay } = this;
    return deviceAuthorization({ host: relay.host, path, account, device: keys, at });
  }

  get(path: string, at?: number) {
    return connect(this.relay, path, this.authorization(path, at));
  }

  take(entries: Entry[]) {
    if (this.list) {
      const merged = mergeList(this.list, entries);
      assert.ok(merged.ok, JSON.stringify(merged));
      this.entries = [...this.entries, ...merged.added];
      this.list = merged.state;
    } else {
      const checked = checkList(entries);
      assert.ok(checked.ok, JSON.stringify(checked));
      this.entries = entries;
      this.list = checked.state;
    }
  }

  /** The control socket, with the first message read. */
  async online(serves = this.listed.kind !== 'phone') {
    const socket = await accepted(this.get(`/v1/device?serves=${serves ? 1 : 0}`));
    const first = await socket.next('list');
    this.take(first.entries);
    if (this.listed.kind !== 'phone') {
      await socket.next('alerts');
      socket.assistants = (await socket.pick('assistants')).assistants;
    }
    return socket;
  }

  sign(change: Change): Entry {
    return signEntry(this.list ?? null, change, this.keys, Date.now());
  }

  async append(socket: Socket, change: Change, id = 1) {
    const entry = this.sign(change);
    socket.send({ type: 'append', id, entry });
    assert.deepEqual(await socket.until('done'), { type: 'done', id });
    this.take([entry]);
    return entry;
  }

  /** Becomes the first device of an empty account. */
  async first(person: Person) {
    const socket = await accepted(join(this.relay, await signIn(this.relay, person)));
    const hello = await socket.next('hello');
    assert.deepEqual(hello.entries, []);
    this.account = hello.account;
    await this.append(socket, { add: this.listed });
    await socket.close();
    return hello;
  }

  /** Signs in and asks to join. The joiner state machine is ready. */
  async ask(person: Person) {
    const socket = await accepted(join(this.relay, await signIn(this.relay, person)));
    const hello = await socket.next('hello');
    this.account = hello.account;
    const joiner = createJoiner(this.listed, random);
    for (const message of joiner.start()) socket.send(message);
    return { socket, joiner, hello };
  }

  /** Joins, with `approver` and its socket saying yes. */
  async joins(person: Person, approver: Device, socket: Socket) {
    const asking = await this.ask(person);
    const side = createApprover(
      { id: approver.keys.id, first: approver.list.hashes[0]! },
      random,
    );
    // Another device may be waiting at the same time.
    let request = await socket.until('join');
    while (request.device.id !== this.listed.id) request = await socket.until('join');
    side.receive(request);
    socket.send(side.open(request.join)!);
    for (const message of asking.joiner.receive(await asking.socket.next('answer'))) {
      asking.socket.send(message);
    }
    side.receive(await socket.until('reveal'));
    const status = asking.joiner.status;
    assert.ok(status.step === 'compare');
    assert.equal(side.requests[0]!.code, status.code, 'both screens show the same digits');
    asking.joiner.confirm(status.round);
    await approver.append(socket, { add: side.approve(request.join)! });
    asking.joiner.receive(await asking.socket.until('entries'));
    const joined = asking.joiner.status;
    assert.ok(joined.step === 'joined', joined.step);
    this.entries = joined.entries;
    this.list = joined.list;
    await asking.socket.close();
  }
}

/** A phone, a computer and, if asked for, a server, on one new account. */
export async function household(relay: Relay, person: Person, withServer = false) {
  const phone = new Device(relay, 'phone');
  await phone.first(person);
  const phoneSocket = await phone.online();
  const computer = new Device(relay, 'computer');
  await computer.joins(person, phone, phoneSocket);
  const server = new Device(relay, 'server');
  if (withServer) await server.joins(person, phone, phoneSocket);
  const computerSocket = await computer.online();
  await phoneSocket.settle();
  return { person, phone, phoneSocket, computer, computerSocket, server };
}
