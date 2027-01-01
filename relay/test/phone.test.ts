// The phone app itself against the real relay: signing in, joining with a
// code, two computers behind sealed channels, a prompt and a removal. The
// computers are the ones of the app's tests, over real WebSockets.

import assert from 'node:assert/strict';
import { randomBytes, randomUUID } from 'node:crypto';
import { after, before, test } from 'node:test';
import WebSocket from 'ws';
import { createClient, type Client, type ConnectState } from '../../mobile/src/client.ts';
import type { RelayDeps } from '../../mobile/src/connect/relay.ts';
import { memoryStore } from '../../mobile/src/storage.ts';
import { computerEnd } from '../../mobile/test/connect-responder.ts';
import { HELLO, SETTINGS, STATUS } from '../../mobile/test/support.ts';
import {
  Device,
  accepted,
  come,
  press,
  someAddress,
  startRelay,
  type Json,
  type Relay,
  type Socket,
} from './support.ts';

const PERSON = { id: 4711, login: 'octocat' };
const random = (length: number) => new Uint8Array(randomBytes(length));

let relay: Relay;
const phones: Client[] = [];
before(async () => {
  relay = await startRelay();
});
after(async () => {
  // No timer runs in the background.
  for (const phone of phones) phone.setForeground(false);
  await relay.stop();
});

/**
 * The app on a phone, with `ws` in place of React Native's WebSocket. With
 * `from` it is started anew, and finds what that one had saved.
 */
function phone(from?: { secrets: Map<string, string>; data: Map<string, string> }) {
  const secrets = new Map(from?.secrets);
  const data = new Map(from?.data);
  const ip = someAddress();
  const deps: RelayDeps = {
    address: relay.origin,
    open(url, headers, events) {
      const ws = new WebSocket(url, {
        headers: { ...headers, 'cf-connecting-ip': ip },
        // The same as in `connect`.
        closeTimeout: 100,
      } as object);
      ws.on('message', (bytes: Buffer, binary) =>
        events.message(binary ? new Uint8Array(bytes) : bytes.toString()),
      );
      ws.on('close', () => events.close());
      ws.on('error', () => {});
      return { send: (message) => ws.send(message), close: () => ws.close() };
    },
    ask: async (url, headers) =>
      (await fetch(url, { headers: { ...headers, 'cf-connecting-ip': ip } })).json(),
    random,
    pause: () => new Promise((resume) => setImmediate(resume)),
  };
  const client = createClient({
    open: () => assert.fail('nothing is paired'),
    clock: {
      now: () => Date.now(),
      setTimeout(run, ms) {
        const timer = setTimeout(run, ms);
        return () => clearTimeout(timer);
      },
    },
    random: Math.random,
    newId: () => randomUUID(),
    dev: true,
    secrets: memoryStore(secrets),
    data: memoryStore(data),
    relay: deps,
  });
  phones.push(client);
  client.start();
  return { client, secrets, data };
}

/** Waits until `look` finds something in the state. */
function until<T>(client: Client, what: string, look: () => T | null | undefined | false): Promise<T> {
  return new Promise((done, fail) => {
    const timer = setTimeout(() => {
      stop();
      fail(new Error(`${what} never came: ${JSON.stringify(client.getState().connect)}`));
    }, 10_000);
    const check = () => {
      const found = look();
      if (!found) return;
      clearTimeout(timer);
      stop();
      done(found);
    };
    const stop = client.subscribe(check);
    check();
  });
}

function phase<P extends ConnectState['phase']>(client: Client, phase: P) {
  return until(client, phase, () => {
    const { connect } = client.getState();
    return connect.phase === phase && (connect as Extract<ConnectState, { phase: P }>);
  });
}

function connected(client: Client, count: number) {
  return until(client, 'computer connections', () => {
    const { computers } = client.getState();
    return computers.length === count && computers.every((one) => one.connection.phase === 'connected');
  });
}

function step<S extends string>(client: Client, step: S) {
  return until(client, step, () => {
    const { connect } = client.getState();
    return (
      connect.phase === 'joining' &&
      connect.step === step &&
      (connect as Extract<ConnectState, { phase: 'joining'; step: S }>)
    );
  });
}

async function signIn(client: Client, name: string) {
  client.connect.signIn(name);
  const { url } = await step(client, 'signing_in');
  assert.equal((await fetch(url)).status, 200);
  const { location, cookie } = await press(relay, new URL(url).searchParams.get('c')!);
  assert.equal((await come(relay.providers.approve(location, PERSON), cookie)).status, 200);
}

/** The person opens the one request on `client` and reads the code there. */
async function openRequest(client: Client, name: string) {
  const { id } = await until(client, 'a request', () => {
    const { connect } = client.getState();
    return connect.phase === 'joined' && connect.requests.find((one) => one.name === name);
  });
  client.connect.openRequest(id);
  const code = await until(client, 'a code', () => {
    const { connect } = client.getState();
    return connect.phase === 'joined' && connect.requests.find((one) => one.id === id)?.code;
  });
  return { id, code };
}

/** A computer that joins with a code, and then serves one thread. */
async function computer(approver: Client, kind: 'computer' | 'server', name: string) {
  const device = new Device(relay, kind, name);
  const { socket, joiner } = await device.ask(PERSON);
  const request = openRequest(approver, name);
  for (const message of joiner.receive(await socket.next('answer'))) socket.send(message);
  const { id, code } = await request;
  const { status } = joiner;
  assert.ok(status.step === 'compare');
  assert.equal(code.replace(' ', ''), status.code);
  joiner.confirm(status.round);
  assert.equal(await approver.connect.approve(id), null);
  joiner.receive(await socket.until('entries'));
  const joined = joiner.status;
  assert.ok(joined.step === 'joined');
  device.entries = joined.entries;
  device.list = joined.list;
  await socket.close();

  const prompts: string[] = [];
  const control = await device.online();
  void serve(device, control, prompts);
  return { device, control, prompts };
}

async function serve(device: Device, control: Socket, prompts: string[]) {
  control.ws.on('message', (bytes: Buffer) => {
    const message = JSON.parse(bytes.toString()) as Json;
    if (message.type === 'entry') device.take([message.entry]);
    if (message.type === 'stream') void accept(device, message.stream, prompts);
  });
}

async function accept(device: Device, stream: string, prompts: string[]) {
  const socket = await accepted(device.get(`/v1/accept/${stream}`));
  const { name } = device.listed;
  const say = (message: Json) => end.say(JSON.stringify(message));
  const end = computerEnd({
    who: { device: device.listed, keys: device.keys },
    list: { entries: device.entries, state: device.list },
    random,
    send: (bytes) => socket.ws.send(bytes),
    opened: () => setImmediate(() => say({ ...HELLO, host: { id: `host ${name}`, name } })),
    text(text) {
      const { id, op, text: prompt } = JSON.parse(text) as Json;
      if (op === 'send_prompt') prompts.push(prompt);
      say({ type: 'reply', id, result: { kind: op === 'send_prompt' ? 'started' : 'done' } });
      if (op === 'watch_threads') {
        const space = { id: 's', name: 'Work', symbol: 'W', colors: [], model: SETTINGS.model };
        const flags = { pinned: false, settled: false, archived: false, unread: false };
        const thread = { id: 't', space: 's', title: `On ${name}`, state: 'done', ...flags };
        const threads = [{ ...thread, needs_attention: false, active_ms: 1 }];
        say({ type: 'list', watch: id, spaces: [space], threads });
      }
      if (op === 'watch_thread') {
        // More than one piece, and more than the reader takes without a word.
        const item = { id: 'i', kind: 'text', text: `${name} `.repeat(40_000), state: 'done' };
        const turns = [{ id: 'turn', state: 'completed', items: [item] }];
        const cursor = { run: 'r', seq: 1 };
        say({ type: 'snapshot', watch: id, cursor, turns, earlier: false });
        say({ type: 'status', watch: id, status: STATUS });
      }
    },
  });
  socket.ws.on('message', (bytes: Buffer, binary) => {
    if (binary) end.receive(new Uint8Array(bytes));
  });
}

test('the whole way, from signing in to removing a device', async () => {
  const first = phone().client;
  await signIn(first, 'First phone');
  assert.equal((await phase(first, 'joined')).who, 'octocat');
  const laptop = await computer(first, 'computer', 'Laptop');
  const box = await computer(first, 'server', 'Box');

  // A second phone joins. Both people compare the same digits.
  const second = phone();
  const { client } = second;
  await signIn(client, 'Second phone');
  const { approvers } = await step(client, 'waiting');
  assert.deepEqual(approvers, ['First phone', 'Laptop']);
  const { id, code } = await openRequest(first, 'Second phone');
  const shown = await step(client, 'compare');
  assert.deepEqual([shown.code, shown.by], [code, 'First phone']);
  client.connect.confirm(shown.round);
  assert.equal(await first.connect.approve(id), null);
  await phase(client, 'joined');

  // It sees both computers, and the thread of each.
  client.openList();
  const threads = await until(client, 'two threads', () => {
    const { threads } = client.getState();
    return threads.length === 2 && threads;
  });
  assert.deepEqual(threads.map((one) => one.title).sort(), ['On Box', 'On Laptop']);
  const thread = threads.find((one) => one.title === 'On Box')!.id;
  client.openThread(thread);
  const view = await until(client, 'the thread', () => {
    const view = client.getState().open[thread];
    return view?.live && view;
  });
  const [item] = view.turns[0]!.items;
  assert.ok(item?.kind === 'text' && item.text === 'Box '.repeat(40_000));

  // A prompt goes to the one it is for.
  client.sendPrompt(thread, 'Hello from the phone', SETTINGS, SETTINGS);
  await until(client, 'the reply', () => client.getState().outbox[0]?.state === 'started');
  assert.deepEqual([box.prompts, laptop.prompts], [['Hello from the phone'], []]);

  // The app is started anew, and needs no sign-in.
  client.setForeground(false);
  const third = phone(second);
  const again = third.client;
  await connected(again, 2);

  // The server is removed. The relay ends it, and the other phone hears of it.
  assert.equal(await again.connect.remove(box.device.keys.id, [], 9), null);
  assert.equal((await box.control.closed).code, 4401);
  // Removing a device reopens the remaining channels. Let the laptop finish
  // accepting each new connection before removing its phone or account.
  await connected(again, 1);
  assert.deepEqual(again.getState().computers.map((one) => one.name), ['Laptop']);
  await connected(first, 1);

  // Then the second phone itself. It has nothing left.
  const listed = (await phase(first, 'joined')).devices;
  const other = listed.find((one) => one.name === 'Second phone')!;
  assert.equal(await first.connect.remove(other.id, [], 9), null);
  assert.equal((await phase(again, 'signed_out')).notice?.code, 'removed');
  assert.deepEqual([third.secrets.size, third.data.size], [0, 0]);
  await connected(first, 1);
  assert.deepEqual(first.getState().computers.map((one) => one.name), ['Laptop']);

  // And the account, with everything the relay has.
  assert.equal(await first.connect.deleteAccount(), null);
  assert.equal((await phase(first, 'signed_out')).notice, null);
  assert.equal((await laptop.control.closed).code, 4401);
});
