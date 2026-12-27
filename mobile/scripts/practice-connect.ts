// Globe Connect on this computer, for looking at its screens (see README.md):
// the real relay with a stand-in for GitHub, and two invented computers. Laptop
// can approve other devices. Box is a server. It is a developer tool and not
// part of the app.
//
//   node scripts/practice-connect.ts         needs `pnpm install` in relay/ too
//   curl 127.0.0.1:8798/first                or any command listed in `commands`
//
// The phone reaches the relay through `front`, which can cut the line and lie
// as a broken relay would. What the computers show is of `practice-host.ts`,
// one space each. That one runs too, to pair with by code.

import { spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { mkdtempSync, rmSync } from 'node:fs';
import { createServer, request as ask, type IncomingMessage } from 'node:http';
import type { Socket as Line } from 'node:net';
import { tmpdir } from 'node:os';
import { join as within } from 'node:path';
import { fileURLToPath } from 'node:url';
import { Device, accepted, join, signIn, startRelay, type Json, type Socket } from '../../relay/test/support.ts';
import { decode, encode } from '../src/connect/bytes.ts';
import { createApprover, showCode } from '../src/connect/join.ts';
import type { Change } from '../src/connect/list.ts';
import { computerEnd } from '../test/connect-responder.ts';
import { push, sealAlert } from './practice-alert.ts';

const FRONT = 8797;
const CONTROL = 8798;
const HOST = Number(process.env.PORT ?? 8787);
const HOST_CODE = 'ABCD2345EFGH';
const PERSON = { id: 4711, login: 'octocat' };
const STRANGER = { id: 1147, login: 'somebody-else' };
const random = (length: number) => new Uint8Array(randomBytes(length));

const host = spawn(process.execPath, [fileURLToPath(new URL('practice-host.ts', import.meta.url))], {
  env: { ...process.env, PORT: String(HOST) },
  stdio: ['ignore', 'ignore', 'inherit'],
});
// The relay's tools keep their files in the folder they are started from.
const folder = mkdtempSync(within(tmpdir(), 'globe-practice-'));
process.chdir(folder);
const relay = await startRelay({
  GITHUB_URL: `http://127.0.0.1:${CONTROL}`,
  // The page offers only what is set up.
  APPLE_CLIENT_ID: '',
});

/** Waits a moment for something that a command has set off. */
async function soon<T>(what: string, look: () => T | null | undefined): Promise<T> {
  for (let tries = 0; tries < 100; tries++) {
    const found = look();
    if (found !== null && found !== undefined) return found;
    await new Promise((done) => setTimeout(done, 50));
  }
  throw new Error(`${what} did not come`);
}

/** Every message until the connection ends, and a ping whenever it is quiet. */
async function* messages(socket: Socket): AsyncGenerator<Json> {
  while (socket.ws.readyState === socket.ws.OPEN) {
    const message = await socket.take().catch(() => null);
    if (message === null) socket.send('ping');
    else if (typeof message === 'object' && !Buffer.isBuffer(message)) yield message;
  }
}

// The invented computers.

function machine(kind: 'computer' | 'server', name: string, space: string) {
  let device = new Device(relay, kind, name);
  let control: Socket | null = null;
  let asking: Socket | null = null;
  let approver: ReturnType<typeof createApprover> | null = null;
  const streams = new Set<Socket>();
  const self = {
    name,
    /** The code that its own screen shows. */
    code: null as string | null,
    /** It speaks an older protocol than the app. */
    old: false,
    /** It says that it is the computer of `practice-host.ts`. */
    same: false,
    get device() {
      return device;
    },
    get control() {
      if (!control) throw new Error(`${name} is not on the list, or is off`);
      return control;
    },

    async on() {
      if (control) return;
      const socket = (control = await device.online());
      approver = createApprover({ id: device.keys.id, first: device.list.hashes[0]! }, random);
      void (async () => {
        for await (const message of messages(socket)) {
          if (message.type === 'entry') device.take([message.entry]);
          else if (message.type === 'stream') void accept(message.stream).catch(() => {});
          else approver?.receive(message);
        }
        if (control === socket) control = null;
      })();
    },
    async off() {
      for (const stream of streams) stream.ws.close();
      const socket = control;
      control = null;
      await socket?.close();
    },

    /** The first on an empty account. */
    async first() {
      device = new Device(relay, kind, name);
      await device.first(PERSON);
      await self.on();
    },
    /** Signs in and asks to join. It is on as soon as somebody has approved it. */
    async ask() {
      await self.off();
      await asking?.close();
      device = new Device(relay, kind, name);
      self.code = null;
      const { socket, joiner } = await device.ask(PERSON);
      asking = socket;
      void (async () => {
        for await (const message of messages(socket)) {
          for (const reply of joiner.receive(message)) socket.send(reply);
          // The person at this computer always says that the codes match, once
          // the phone has approved. Until then the phone can look again.
          const shown = joiner.status;
          if (shown.step === 'compare') {
            self.code = showCode(shown.code);
            if (shown.approved) joiner.confirm(shown.round);
          }
          const { status } = joiner;
          if (status.step === 'joined') {
            Object.assign(device, { entries: status.entries, list: status.list });
            await socket.close();
            await self.on();
          }
          if (status.step === 'failed') await socket.close();
        }
        if (asking === socket) asking = null;
      })();
    },
    async withdraw() {
      await asking?.close();
    },

    /** Opens the newest request to join, as a person at this computer would. */
    async look() {
      const { join: id } = await soon('a request', () => approver?.requests.at(-1));
      approver!.close(id);
      self.control.send(approver!.open(id)!);
      const { code } = await soon('a code', () => approver!.requests.find((one) => one.code));
      return showCode(code!);
    },
    approve() {
      const request = approver?.requests.find((one) => one.code);
      if (!request) throw new Error('look first');
      self.sign({ add: approver!.approve(request.join)! });
    },
    async refuse() {
      const request = await soon('a request', () => approver?.requests.at(-1));
      self.control.send(approver!.refuse(request.join));
    },
    sign(change: Change) {
      const entry = device.sign(change);
      self.control.send({ type: 'append', id: 1, entry });
      device.take([entry]);
    },
  };

  /** One channel, with the practice host behind it. */
  async function accept(stream: string) {
    const { ws, hello } = await practice();
    const socket = await accepted(device.get(`/v1/accept/${stream}`));
    streams.add(socket);
    const end = computerEnd({
      who: { device: device.listed, keys: device.keys },
      list: { entries: device.entries, state: device.list },
      random,
      send: (bytes) => socket.ws.send(bytes),
      opened: () =>
        setImmediate(() => {
          const id = self.same ? hello.host.id : `host-${name}`;
          const protocol = self.old ? { min: 0, max: 0 } : hello.protocol;
          end.say(JSON.stringify({ ...hello, protocol, host: { id, name } }));
        }),
      text: (text) => ws.send(text),
    });
    ws.onmessage = ({ data }) => {
      const message = JSON.parse(String(data)) as Json;
      if (message.type === 'list') {
        message.spaces = message.spaces.filter((one: Json) => one.id === space);
        message.threads = message.threads.filter((one: Json) => one.space === space);
      }
      if (message.type === 'boards') {
        message.boards = message.boards.filter((one: Json) => one.space === space);
      }
      if (message.type === 'put_thread' && message.thread.space !== space) return;
      if (message.type === 'put_board' && message.board.space !== space) return;
      end.say(JSON.stringify(message));
    };
    ws.onclose = () => socket.ws.close();
    socket.ws.on('message', (bytes: Buffer, binary: boolean) => {
      if (binary) end.receive(new Uint8Array(bytes));
    });
    socket.ws.on('close', () => {
      streams.delete(socket);
      ws.close();
    });
  }
  return self;
}

/** A connection to the practice host that has signed in, and its hello. */
async function practice(): Promise<{ ws: WebSocket; hello: Json }> {
  const ws = new WebSocket(`ws://127.0.0.1:${HOST}/ws`);
  return new Promise((done, fail) => {
    let hello: Json;
    ws.onerror = () => fail(new Error('the practice host is not there'));
    ws.onmessage = ({ data }) => {
      const message = JSON.parse(String(data)) as Json;
      if (message.type !== 'hello') return done({ ws, hello });
      hello = message;
      ws.send(JSON.stringify({ id: 'pair', op: 'pair', code: HOST_CODE, name: 'Practice' }));
    };
  });
}

/** The board of the first space, as the practice host has it now. */
async function firstBoard(): Promise<Json> {
  const { ws } = await practice();
  return new Promise((done) => {
    ws.onmessage = ({ data }) => {
      const message = JSON.parse(String(data)) as Json;
      if (message.type !== 'boards') return;
      ws.close();
      done(message.boards[0]);
    };
    ws.send(JSON.stringify({ id: 'boards', op: 'watch_boards' }));
  });
}

const laptop = machine('computer', 'Laptop', 'space-1');
const box = machine('server', 'Box', 'space-2');

// What the phone talks to in place of the relay.

const lies = {
  /** Nothing gets through. */
  down: false,
  /** Who is signed in is known, but the connection does not come up. */
  hold: false,
  /** The relay says that the phone is not on the list. */
  unlisted: false,
  /** There is an entry of a newer Globe on the list. */
  newer: false,
  /** The ticket that has ended before its time. */
  expired: null as string | null,
};
/** The phone's connections as a device, and as one that joins. */
const lines = { device: new Set<Line>(), join: new Set<Line>() };
const held = new Set<Line>();
let ticket: string | null = null;
/** What alerts for the phone are sealed for. It told the relay. */
let alertKey: string | null = null;

const kindOf = (path = '') =>
  path.startsWith('/v1/device') ? 'device' : path.startsWith('/v1/join') ? 'join' : null;

/** The refusal that stands in for the relay's answer. */
function lie({ url, headers }: IncomingMessage): string | null {
  const kind = kindOf(url);
  if (kind === 'join') {
    ticket = headers.authorization?.replace('Ticket ', '') ?? null;
    if (ticket === lies.expired) return 'not_signed_in';
  }
  return kind === 'device' && lies.unlisted ? 'not_listed' : null;
}

/** Puts a message of the relay's on the line. */
function inject(line: Line, message: Json) {
  const text = Buffer.from(JSON.stringify(message));
  const head = Buffer.from([0x81, 126, text.length >> 8, text.length & 255]);
  line.write(text.length < 126 ? Buffer.from([0x81, text.length, ...text]) : Buffer.concat([head, text]));
}

/**
 * Whether these bytes are the phone's wish for alerts. Nothing here can reach
 * Apple, so this takes it from the line and says that all is well.
 */
function takesAlerts(line: Line, bytes: Buffer): boolean {
  const size = bytes[1]! & 127;
  const at = size === 126 ? 4 : 2;
  const mask = bytes.subarray(at, at + 4);
  const text = String(Buffer.from(bytes.subarray(at + 4).map((byte, i) => byte ^ mask[i % 4]!)));
  if (bytes[0] !== 0x81 || !text.includes('"type":"alerts"')) return false;
  const message = JSON.parse(text) as Json;
  alertKey = message.key ?? null;
  inject(line, { type: 'done', id: message.id });
  return true;
}

/** An alert of Laptop, for `xcrun simctl push`. */
function alert(about: object): string {
  const phone = laptop.device.list.devices.findLast((one) => one.kind === 'phone');
  if (!phone || !alertKey) throw new Error('turn alerts on in the app first');
  return push(sealAlert(laptop.device.keys, phone.id, alertKey, { space: 'space-1', ...about }, random));
}

const NEWER = { type: 'entry', entry: { body: '{"v":2}', sig: encode(new Uint8Array(64)) } };

/** The same request, to the relay. The host stays, because devices sign it. */
function pass({ method, url, headers }: IncomingMessage) {
  // Safari takes no `Secure` cookie from a plain address, so here it has none.
  const cookie = headers.cookie?.replace('globe-sign-in', '__Host-globe-sign-in');
  const { port } = new URL(relay.origin);
  return ask({ host: '127.0.0.1', port, method, path: url, headers: { ...headers, ...(cookie && { cookie }) } });
}

const front = createServer((request, response) => {
  if (lies.down) return void request.socket.destroy();
  const code = lie(request);
  if (code) {
    response.writeHead(401, { 'content-type': 'application/json' });
    return void response.end(JSON.stringify({ code, message: 'Practice' }));
  }
  const onward = pass(request);
  onward.on('response', (answer) => {
    const cookies = answer.headers['set-cookie']?.map((one) =>
      one.replace('__Host-', '').replace(' Secure;', ''),
    );
    response.writeHead(answer.statusCode!, { ...answer.headers, ...(cookies && { 'set-cookie': cookies }) });
    answer.pipe(response);
  });
  onward.on('error', () => response.destroy());
  request.pipe(onward);
});
front.on('upgrade', (request: IncomingMessage, line: Line) => {
  const kind = kindOf(request.url);
  line.on('error', () => {});
  if (lies.down || lie(request)) return void line.destroy();
  // It stays open without a word, until `up`.
  if (kind === 'join' && lies.hold) return void held.add(line);
  const onward = pass(request);
  onward.on('upgrade', (answer, other: Line, first) => {
    // A command may have come meanwhile.
    if (lies.down || lie(request)) {
      other.destroy();
      return void line.destroy();
    }
    const headers = answer.rawHeaders.reduce((text, part, i) => text + part + (i % 2 ? '\r\n' : ': '), '');
    line.write(`HTTP/1.1 101 Switching Protocols\r\n${headers}\r\n`);
    line.write(first);
    other.pipe(line);
    line.on('data', (bytes: Buffer) => {
      if (kind !== 'device' || !takesAlerts(line, bytes)) other.write(bytes);
    });
    line.on('end', () => other.end());
    other.on('error', () => line.destroy());
    line.on('close', () => other.destroy());
    if (!kind) return;
    lines[kind].add(line);
    line.on('close', () => lines[kind].delete(line));
    if (kind === 'device' && lies.newer) inject(line, NEWER);
  });
  onward.on('response', () => line.destroy());
  onward.on('error', () => line.destroy());
  onward.end();
});

const cut = (which: Set<Line>) => which.forEach((line) => line.destroy());

// The commands.

async function empty() {
  await box.off();
  await laptop.off();
  const socket = await accepted(join(relay, await signIn(relay, PERSON)));
  await socket.next('hello');
  socket.send({ type: 'start_again', id: 1 });
  await socket.until('done');
  await socket.close();
}

const commands: Record<string, () => unknown> = {
  /** Nobody is on the account. The next to sign in is the first. */
  empty,
  /** Laptop starts the account again and approves Box. The phone is not on it. */
  first: async () => {
    await empty();
    await laptop.first();
    await box.ask();
    await laptop.look();
    laptop.approve();
    await soon('Box', () => (box.device.list ? true : null));
  },
  /** The phone's sign-in, without the browser. */
  'sign-in': async () => {
    const bytes = decode(ticket, 32);
    if (!bytes) throw new Error('the phone is not signing in');
    await signIn(relay, PERSON, { ticket: bytes });
  },

  // The phone joins, and Laptop approves it.
  look: () => laptop.look(),
  approve: () => laptop.approve(),
  refuse: () => laptop.refuse(),
  expire: () => ((lies.expired = ticket), cut(lines.join)),
  hold: () => void (lies.hold = true),

  // The phone is on the account, and approves the others.
  'ask-laptop': () => laptop.ask(),
  'ask-box': () => box.ask(),
  /** The code on the screen of the computer that asks. */
  code: () => laptop.code ?? box.code ?? 'none yet',
  withdraw: async () => {
    await laptop.withdraw();
    await box.withdraw();
  },

  'laptop-off': () => laptop.off(),
  'laptop-on': () => laptop.on(),
  'box-off': () => box.off(),
  'box-on': () => box.on(),
  /** Globe on Laptop is too old for the app, or good again. */
  'laptop-old': async () => {
    laptop.old = !laptop.old;
    await laptop.off();
    await laptop.on();
  },
  /** Laptop says that it is the practice host, which can be paired by code. */
  'laptop-same': async () => {
    laptop.same = !laptop.same;
    await laptop.off();
    await laptop.on();
  },

  /** What Apple would bring: about a post in a task, about a chat that waits, and a damaged one. */
  alert: async () => {
    const { mentions } = await firstBoard();
    const { id, task, by, text } = mentions[0] as Json;
    return alert({ entry: id, task, title: `${by.name} mentioned you`, text });
  },
  'alert-chat': async () => {
    const { tasks } = await firstBoard();
    const { id, by, title, thread } = (tasks as Json[]).find((one) => one.needs_attention)!;
    return alert({ thread, task: id, title: `${by.name} waits for you`, text: title });
  },
  'alert-bad': () => push('AAAA'),

  /** Laptop takes the phone off the list. */
  remove: () => {
    const phone = laptop.device.list.devices.findLast((one) => one.kind === 'phone');
    if (!phone) throw new Error('no phone is on the list');
    laptop.sign({ remove: [phone.id] });
  },
  unlisted: () => ((lies.unlisted = true), cut(lines.device)),
  /** Laptop signs two lists. */
  fork: () => {
    const add = (name: string) => ({ add: new Device(relay, 'phone', name).listed });
    const entry = laptop.device.sign(add('Another phone'));
    laptop.sign(add('Old phone'));
    for (const line of lines.device) inject(line, { type: 'entry', entry });
  },
  newer: () => ((lies.newer = true), cut(lines.device)),
  down: () => ((lies.down = true), cut(lines.device), cut(lines.join)),
  /** Ends every lie. */
  up: () => {
    Object.assign(lies, { down: false, hold: false, unlisted: false, newer: false });
    cut(held);
    held.clear();
  },
};

/** The commands, and the page that GitHub would show. */
const control = createServer(async (request, response) => {
  const url = new URL(request.url ?? '/', `http://127.0.0.1:${CONTROL}`);
  if (url.pathname === '/login/oauth/authorize') {
    const link = (person: typeof PERSON) =>
      `<p><a href="${relay.providers.approve(url.href, person).replaceAll('&', '&amp;')}">Sign in as ${person.login}</a></p>`;
    response.writeHead(200, { 'content-type': 'text/html' });
    return void response.end(
      `<meta name="viewport" content="width=device-width"><h1>Practice GitHub</h1>${link(PERSON)}${link(STRANGER)}`,
    );
  }
  if (url.pathname === '/login/oauth/access_token') {
    const answer = ask(`${relay.providers.url}${request.url}`, { method: 'POST', headers: request.headers });
    answer.on('response', (from) => (response.writeHead(from.statusCode!, from.headers), from.pipe(response)));
    return void request.pipe(answer);
  }
  const command = commands[url.pathname.slice(1)];
  try {
    const said = await command?.();
    response.writeHead(command ? 200 : 404);
    response.end(command ? `${typeof said === 'string' ? said : 'ok'}\n` : `commands: ${Object.keys(commands).join(' ')}\n`);
  } catch (error) {
    response.writeHead(409).end(`${(error as Error).message}\n`);
  }
});

front.listen(FRONT, '127.0.0.1');
control.listen(CONTROL, '127.0.0.1', () => {
  console.log(`start the app with: EXPO_PUBLIC_GLOBE_RELAY=http://localhost:${FRONT} pnpm start`);
  console.log(`then: curl 127.0.0.1:${CONTROL}/COMMAND`);
  console.log(`commands: ${Object.keys(commands).join(' ')}`);
  console.log(`pair by code with: http://127.0.0.1:${HOST}/pair#code=${HOST_CODE}`);
});

// However this ends, also when the relay's own tools end it.
process.on('exit', () => {
  host.kill();
  rmSync(folder, { recursive: true, force: true });
});
for (const signal of ['SIGINT', 'SIGTERM'] as const) process.on(signal, () => process.exit(0));
