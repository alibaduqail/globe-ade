// A fake clock, a fake socket and a client built on them.

import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { createClient } from '../src/client.ts';
import type { AlertSink } from '../src/alerts.ts';
import type { RelayDeps } from '../src/connect/relay.ts';
import type { SocketEvents } from '../src/connection.ts';
import { PAIRING_KEY, memoryStore, type Store } from '../src/storage.ts';

export type Json = Record<string, any>;
export type Line = { from: 'app' | 'host'; message: Json };

const FIXTURES = new URL('../../fixtures/remote-protocol/', import.meta.url);

export const fixtureNames = readdirSync(FIXTURES)
  .filter((name) => name.endsWith('.jsonl'))
  .map((name) => name.slice(0, -'.jsonl'.length))
  .sort();

export function fixture(name: string): Line[] {
  return readFileSync(new URL(`${name}.jsonl`, FIXTURES), 'utf8')
    .split('\n')
    .filter(Boolean)
    .map((line) => JSON.parse(line) as Line);
}

export const HOST = { id: 'host-7f3a9c', name: 'Studio computer' };
export const KEY = 'example-device-key-not-real';
export const URL_ = 'wss://studio.example-tailnet.ts.net/ws';
export const PAIRING = {
  url: URL_,
  hostId: HOST.id,
  hostName: HOST.name,
  device: 'device-1',
  key: KEY,
};
export const HELLO = {
  type: 'hello',
  protocol: { min: 1, max: 1 },
  host: HOST,
  globe: '0.1.0',
  features: [] as string[],
};
export const SETTINGS = {
  model: { provider: 'claude', id: 'opus' },
  effort: 'high',
  permissions: 'manual' as const,
};

export function fakeClock() {
  let now = 1_000_000;
  let timers: { at: number; run: () => void }[] = [];
  return {
    now: () => now,
    setTimeout(run: () => void, ms: number) {
      const timer = { at: now + ms, run };
      timers.push(timer);
      return () => {
        timers = timers.filter((other) => other !== timer);
      };
    },
    advance(ms: number) {
      const end = now + ms;
      for (;;) {
        const due = timers.filter((t) => t.at <= end).sort((a, b) => a.at - b.at)[0];
        if (!due) break;
        timers = timers.filter((other) => other !== due);
        now = due.at;
        due.run();
      }
      now = end;
    },
    /** Time passes and no timer runs, as on Android in the background. */
    sleep(ms: number) {
      now += ms;
    },
    pending: () => timers.length,
  };
}

export type FakeSocket = ReturnType<typeof fakeSocket>;

function fakeSocket(url: string, events: SocketEvents) {
  const socket = {
    url,
    sent: [] as Json[],
    closed: false,
    send(text: string) {
      if (socket.closed) throw new Error('closed');
      socket.sent.push(JSON.parse(text));
    },
    close() {
      socket.closed = true;
    },
    receive(message: unknown) {
      events.message(typeof message === 'string' ? message : JSON.stringify(message));
    },
    /** The network or the computer ends it. */
    fail() {
      socket.closed = true;
      events.close();
    },
    /** The last message the app sent with this op. */
    last(op: string): Json {
      const found = socket.sent.findLast((message) => message.op === op);
      assert.ok(found, `the app sent no ${op}`);
      return found;
    },
    reply(op: string, result: Json = { kind: 'done' }) {
      socket.receive({ type: 'reply', id: socket.last(op).id, result });
    },
    refuse(op: string, code: string) {
      socket.receive({ type: 'reply', id: socket.last(op).id, error: { code, message: code } });
    },
  };
  return socket;
}

export type Options = {
  notifications?: AlertSink;
  paired?: boolean;
  secrets?: Map<string, string>;
  data?: Map<string, string>;
  dataStore?: Store;
  secretStore?: Store;
  random?: () => number;
  dev?: boolean;
  url?: string;
  clock?: ReturnType<typeof fakeClock>;
  relay?: RelayDeps;
};

let ids = 0;

export function rig(options: Options = {}) {
  const clock = options.clock ?? fakeClock();
  const sockets: FakeSocket[] = [];
  const secrets = options.secrets ?? new Map<string, string>();
  const data = options.data ?? new Map<string, string>();
  if (options.paired ?? true) {
    secrets.set(PAIRING_KEY, JSON.stringify({ ...PAIRING, url: options.url ?? URL_ }));
  }
  const client = createClient({
    notifications: options.notifications,
    open(url, events) {
      const socket = fakeSocket(url, events);
      sockets.push(socket);
      return socket;
    },
    clock,
    random: options.random ?? (() => 0),
    newId: () => `00000000-0000-4000-9000-${String(++ids).padStart(12, '0')}`,
    secrets: options.secretStore ?? memoryStore(secrets),
    data: options.dataStore ?? memoryStore(data),
    dev: options.dev,
    relay: options.relay,
  });
  const socket = () => {
    const last = sockets.at(-1);
    assert.ok(last, 'no socket was opened');
    return last;
  };
  return {
    client,
    clock,
    sockets,
    secrets,
    data,
    socket,
    /** Says hello and accepts the sign-in. */
    signIn() {
      socket().receive(HELLO);
      socket().reply('sign_in');
      return socket();
    },
    /** Time passes while the computer answers every ping. */
    live(ms: number) {
      for (let passed = 0; passed < ms; passed += 5_000) {
        clock.advance(Math.min(5_000, ms - passed));
        if (socket().sent.at(-1)?.op === 'ping') socket().reply('ping');
      }
    },
    connection: () => client.getState().connection,
  };
}

export type Rig = ReturnType<typeof rig>;

/** Opens a thread on a signed-in client and gives it a snapshot. */
export function openWithSnapshot(r: Rig, thread = 'thread-1', turns: Json[] = [], seq = 10) {
  const close = r.client.openThread(thread);
  const watch = r.socket().last('watch_thread').id;
  r.socket().reply('watch_thread');
  r.socket().receive({
    type: 'snapshot',
    watch,
    cursor: { run: 'run-b41e', seq },
    turns,
    earlier: false,
  });
  r.socket().receive({ type: 'status', watch, status: STATUS });
  return { watch, close };
}

export const STATUS = {
  state: 'done',
  queue: { paused: false, prompts: [] },
  requests: [],
  settings: SETTINGS,
  unread: false,
};

export const settle = () => new Promise((resolve) => setImmediate(resolve));
