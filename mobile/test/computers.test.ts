// Several computers on one phone, paired and over Globe Connect: nothing of one
// gets into another, and none waits for another.

import assert from 'node:assert/strict';
import test from 'node:test';
import { computerOf, type ConnectState } from '../src/client.ts';
import { editStart, newThreadDraft, startDraftKey } from '../src/drafts.ts';
import { CONNECT_KEY } from '../src/connect/account.ts';
import { decode } from '../src/connect/bytes.ts';
import { signEntry, type Keys } from '../src/connect/list.ts';
import { COMPUTERS_KEY, PAIRING_KEY, memoryStore } from '../src/storage.ts';
import { computer, list as newList, server, tablet, type Member } from './connect-fixtures.ts';
import { fakeRelay, type FakeRelay } from './fake-relay.ts';
import {
  HELLO,
  HOST,
  KEY,
  PAIRING,
  SETTINGS,
  STATUS,
  URL_,
  fakeClock,
  rig,
  settle,
  type FakeSocket,
  type Json,
  type Options,
  type Rig,
} from './support.ts';

const OTHER = { id: 'host-other', name: 'Other computer' };
const OTHER_URL = 'wss://other.example-tailnet.ts.net/ws';
const SPACE = { id: 'space-1', name: 'Work', symbol: 'W', colors: [], model: SETTINGS.model };
const thread = (title: string, id = 'thread-1') => ({
  id,
  space: 'space-1',
  title,
  state: 'done',
  pinned: false,
  settled: false,
  archived: false,
  unread: false,
  needs_attention: false,
  active_ms: 1,
});
const turn = (text: string) => ({
  id: 'turn-1',
  state: 'completed',
  prompt: 'Hello',
  items: [{ id: 'item-1', kind: 'text', text, state: 'done' }],
});

/** A computer that answers. Both have a thread with the same id. */
function answers(host: typeof HOST, say: (message: Json) => void) {
  const asked: Json[] = [];
  return {
    asked,
    take(message: Json) {
      const { id, op } = message;
      if (op === 'opened') return say({ ...HELLO, host });
      asked.push(message);
      const result =
        op === 'send_prompt'
          ? { kind: 'started' }
          : op === 'start_thread'
            ? { kind: 'thread_started', thread: 'thread-new' }
            : op === 'list_models'
              ? { kind: 'models', groups: [] }
              : { kind: 'done' };
      say({ type: 'reply', id, result });
      if (op === 'watch_threads') {
        say({ type: 'list', watch: id, spaces: [SPACE], threads: [thread(`On ${host.name}`)] });
      }
      if (op === 'watch_thread') {
        const cursor = { run: 'run-1', seq: 1 };
        say({ type: 'snapshot', watch: id, cursor, turns: [turn(host.name)], earlier: false });
        say({ type: 'status', watch: id, status: STATUS });
      }
    },
  };
}

/** Lets a paired computer answer over its socket from now on. */
function answering(socket: FakeSocket, host: typeof HOST) {
  const end = answers(host, (message) => socket.receive(message));
  const send = socket.send;
  socket.send = (text) => {
    send(text);
    end.take(JSON.parse(text));
  };
  socket.receive({ ...HELLO, host });
  return end;
}

/** This phone, paired with two computers that answer. */
async function pairedTwice(options: Options = {}) {
  const r = rig(options);
  r.client.start();
  const first = answering(r.socket(), HOST);
  const pairing = r.client.pair({ url: OTHER_URL, code: 'ABCD2345EFGH', host: OTHER, name: 'P' });
  const socket = r.socket();
  socket.receive({ ...HELLO, host: OTHER });
  const paired = { kind: 'paired', device: 'device-2', key: 'another-example-key' };
  socket.receive({ type: 'reply', id: socket.last('pair').id, result: paired });
  assert.equal(await pairing, null);
  const [, key] = r.client.getState().computers.map((one) => one.key);
  return { ...r, first, key: key!, socketOf: { first: r.sockets[0]!, second: socket } };
}

const titles = (r: Rig) => r.client.getState().threads.map((one) => one.title);

test('two paired computers keep their threads, drafts and prompts apart', async () => {
  const r = await pairedTwice();
  const second = answering(r.socketOf.second, OTHER);
  r.client.openList();
  const { threads, spaces, computers, host } = r.client.getState();
  assert.deepEqual(threads.map((one) => one.title), ['On Studio computer', 'On Other computer']);
  const [a, b] = threads.map((one) => one.id) as [string, string];
  assert.equal(a, 'thread-1', 'the first computer keeps the ids that were saved before');
  assert.notEqual(a, b);
  assert.deepEqual([computerOf(a), computerOf(b)], ['main', r.key]);
  assert.deepEqual(threads.map((one) => one.space), spaces.map((one) => one.id));
  assert.deepEqual(computers.map((one) => [one.name, one.via, one.live, one.connection.phase]), [
    ['Studio computer', 'pairing', true, 'connected'],
    ['Other computer', 'pairing', true, 'connected'],
  ]);
  assert.deepEqual(host, { name: 'Studio computer' });

  r.client.openThread(a);
  r.client.openThread(b);
  const shown = () =>
    [a, b].map((id) => (r.client.getState().open[id]!.turns[0]!.items[0] as Json).text);
  assert.deepEqual(shown(), ['Studio computer', 'Other computer']);
  r.client.setDraft(a, 'for the first');
  r.client.setDraft(b, 'for the second');
  assert.deepEqual([r.client.draft(a), r.client.draft(b)], ['for the first', 'for the second']);

  r.client.setForeground(false);
  const again = rig({ secrets: r.secrets, data: r.data, paired: false });
  assert.deepEqual(titles(again), ['On Studio computer', 'On Other computer']);
  again.client.start();
  assert.deepEqual(again.sockets.map((one) => one.url), [URL_, OTHER_URL]);
  again.client.openThread(b);
  assert.equal((again.client.getState().open[b]!.turns[0]!.items[0] as Json).text, 'Other computer');
  assert.equal(again.client.draft(b), 'for the second');
  assert.ok(second.asked.length > 0);
});

test('every action goes to the computer that the thread is on', async () => {
  const r = await pairedTwice();
  const second = answering(r.socketOf.second, OTHER);
  r.client.openList();
  const { threads, spaces } = r.client.getState();
  const id = threads[1]!.id;
  r.client.openThread(id);
  r.first.asked.length = 0;
  second.asked.length = 0;

  r.client.sendPrompt(id, 'Hi', SETTINGS, SETTINGS);
  const started = r.client.startThread(spaces[1]!.id, 'New', SETTINGS);
  await r.client.answer(id, 'request-1', { kind: 'allow' });
  await r.client.stopTurn(id, 'turn-1');
  await r.client.markRead(id);
  await r.client.listModels(r.key);
  assert.deepEqual(r.first.asked, []);
  assert.deepEqual(
    second.asked.map((one) => [one.op, one.thread ?? one.space]),
    [
      ['send_prompt', 'thread-1'],
      ['start_thread', 'space-1'],
      ['answer', 'thread-1'],
      ['stop', 'thread-1'],
      ['mark_read', 'thread-1'],
      ['list_models', undefined],
    ],
  );
  const item = r.client.getState().outbox.find((one) => one.id === started)!;
  assert.equal(computerOf(item.thread!), r.key, 'the new thread is found on the same computer');
  assert.deepEqual(item.message.op === 'start_thread' && item.message.space, spaces[1]!.id);
  r.client.discard(started!);
  assert.ok(!r.client.getState().outbox.some((one) => one.id === started));
});

test('a computer that is slow or off does not hold up the other', async () => {
  const r = await pairedTwice();
  answering(r.socketOf.second, OTHER);
  r.client.openList();
  r.socketOf.first.fail();
  const { connection, computers, listLive } = r.client.getState();
  assert.deepEqual(connection, { phase: 'connected' });
  assert.equal(listLive, true);
  assert.deepEqual(computers.map((one) => one.connection.phase), ['waiting', 'connected']);
  assert.deepEqual(computers.map((one) => one.live), [false, true]);
  const [a, b] = r.client.getState().threads.map((one) => one.id) as [string, string];
  r.client.sendPrompt(a, 'Hi', SETTINGS, SETTINGS);
  r.client.sendPrompt(b, 'Hi', SETTINGS, SETTINGS);
  assert.deepEqual(r.client.getState().outbox.map((one) => one.state), ['not_sent', 'started']);
});

test('one that ends the pairing goes alone, and is shown until it is put away', async () => {
  const r = await pairedTwice();
  answering(r.socketOf.second, OTHER);
  r.client.openList();
  const [a, b] = r.client.getState().threads.map((one) => one.id) as [string, string];
  r.client.openThread(b);
  r.client.setDraft(a, 'stays');
  r.client.setDraft(b, 'goes');
  r.client.setDraft('new', 'stays too');
  r.socketOf.second.receive({ type: 'error', error: { code: 'device_removed', message: 'Bye' } });

  const { computers, open } = r.client.getState();
  assert.deepEqual(titles(r), ['On Studio computer']);
  assert.deepEqual([r.client.draft(a), r.client.draft(b), r.client.draft('new')], [
    'stays',
    '',
    'stays too',
  ]);
  assert.equal(open[b]!.error?.code, 'computer_gone');
  assert.throws(() => r.client.sendPrompt(b, 'Hi', SETTINGS, SETTINGS));
  assert.deepEqual(computers.map((one) => [one.name, one.connection.phase]), [
    ['Studio computer', 'connected'],
    ['Other computer', 'refused'],
  ]);
  assert.ok(![...r.data.keys()].some((key) => key.startsWith('at:')));
  assert.equal(r.data.get(COMPUTERS_KEY), undefined);
  assert.deepEqual(JSON.parse(r.secrets.get(PAIRING_KEY)!), PAIRING, 'as one pairing was saved');

  await r.client.unpair(r.key);
  assert.equal(r.client.getState().computers.length, 1);
});

test('the first can go and the second stays, also over a restart', async () => {
  const r = await pairedTwice();
  answering(r.socketOf.second, OTHER);
  r.client.openList();
  assert.deepEqual(await r.client.unpair(), { confirmed: true });
  assert.deepEqual(titles(r), ['On Other computer']);
  assert.deepEqual(r.client.getState().host, { name: 'Other computer' });
  const again = rig({ secrets: r.secrets, data: r.data, paired: false });
  again.client.start();
  assert.deepEqual(again.sockets.map((one) => one.url), [OTHER_URL]);
  assert.deepEqual(titles(again), ['On Other computer']);

  await again.client.unpair();
  assert.equal(again.secrets.size + again.data.size, 0);
});

test('pairing the same computer again is refused, and a failed one leaves nothing', async () => {
  const r = await pairedTwice();
  const pair = (host: typeof HOST) =>
    r.client.pair({ url: URL_, code: 'ABCD2345EFGH', host, name: 'P' });
  assert.equal((await pair(HOST))?.code, 'already_paired');
  assert.equal((await pair(OTHER))?.code, 'already_paired');
  const third = pair({ id: 'host-third', name: 'Third' });
  r.socket().fail();
  assert.equal((await third)?.code, 'unreachable');
  assert.equal(r.client.getState().computers.length, 2);
  assert.equal(r.client.getState().connection.phase, 'connected');
  assert.deepEqual(JSON.parse(r.data.get(COMPUTERS_KEY)!), [r.key]);
});

test('an id that a computer makes up can not name a thread of another', async () => {
  const r = await pairedTwice();
  answering(r.socketOf.second, OTHER);
  r.client.openList();
  const target = r.client.getState().threads[1]!.id;
  const watch = r.socketOf.first.last('watch_threads').id;
  r.socketOf.first.receive({ type: 'put_thread', watch, thread: thread('Trick', target) });
  const made = r.client.getState().threads.find((one) => one.title === 'Trick')!;
  assert.notEqual(made.id, target);
  assert.equal(computerOf(made.id), 'main');
  r.client.openThread(made.id);
  assert.equal(r.socketOf.first.last('watch_thread').thread, target);
});

test('what one computer changes leaves the rest as it was', async () => {
  const r = await pairedTwice();
  answering(r.socketOf.second, OTHER);
  r.client.openList();
  const before = r.client.getState();
  r.client.openThread(before.threads[0]!.id);
  const after = r.client.getState();
  assert.notEqual(after, before);
  assert.equal(after.threads, before.threads);
  assert.equal(after.spaces, before.spaces);
  assert.equal(after.connect, before.connect);
  const watch = r.socketOf.first.last('watch_threads').id;
  r.socketOf.first.receive({ type: 'put_thread', watch, thread: thread('Renamed') });
  assert.equal(r.client.getState().threads[1], before.threads[1]);
});

test('a button may pass its event', async () => {
  const r = await pairedTwice();
  r.socketOf.first.fail();
  const press = { nativeEvent: {} };
  (r.client.retry as (event: object) => void)(press);
  assert.equal(r.sockets.length, 3);
  await (r.client.unpair as (event: object) => Promise<unknown>)(press);
  assert.deepEqual(r.client.getState().computers.map((one) => one.name), ['Other computer']);
});

test('a phone that dies while it forgets a computer finishes at the next start', async () => {
  const r = await pairedTwice();
  answering(r.socketOf.second, OTHER);
  r.client.openList();
  r.client.setDraft(r.client.getState().threads[1]!.id, 'text');
  const left = new Map([[PAIRING_KEY, JSON.stringify(PAIRING)]]);
  const again = rig({ secrets: left, data: r.data, paired: false });
  again.client.start();
  assert.deepEqual(titles(again), ['On Studio computer']);
  assert.ok(![...r.data.keys()].some((key) => key.startsWith('at:')));
  assert.ok(!(r.data.get('drafts.v1') ?? '').includes('text'));

  const none = rig({ data: r.data, paired: false });
  none.client.start();
  assert.equal(r.data.size, 0);
});

test('protected storage that can not be read costs nothing that is saved', async () => {
  const r = await pairedTwice();
  answering(r.socketOf.second, OTHER);
  r.client.openList();
  const before = new Map(r.data);
  const locked = memoryStore(r.secrets);
  locked.get = () => {
    throw new Error('locked');
  };
  const again = rig({ data: r.data, paired: false, secretStore: locked });
  again.client.start();
  assert.deepEqual(r.data, before);
});

// Over Globe Connect.

type Home = Rig & { relay: FakeRelay; me: Member };

/** This phone on a list with a computer and a server. */
async function home(options: Options = {}): Promise<Home> {
  const relay = fakeRelay();
  const clock = fakeClock();
  relay.now = clock.now;
  const r = rig({ paired: false, clock, relay: relay.deps(), ...options });
  r.client.start();
  r.client.connect.signIn('This phone');
  await settle();
  const joining = connectState(r, 'joining');
  assert.ok(joining.step === 'signing_in');
  relay.signedIn.add(new URL(joining.url).searchParams.get('c')!);
  clock.advance(2_000);
  await settle();
  const device = connectState(r, 'joined').devices[0]!;
  const { keys: saved } = JSON.parse(r.secrets.get(CONNECT_KEY)!) as { keys: Record<string, string> };
  const keys = {
    ...device,
    signSecret: decode(saved.signSecret, 32)!,
    channelSecret: decode(saved.channelSecret, 32)!,
  } as Keys;
  const { id, channel, kind, name } = device;
  const me = { device: { id, channel, kind, name }, keys };
  for (const { device } of [computer, server]) {
    const entry = signEntry(relay.list.state, { add: device }, me.keys, 1);
    relay.list.put(entry);
    relay.say(id, { type: 'entry', entry });
  }
  await settle();
  return { ...r, relay, me };
}

function connectState<P extends ConnectState['phase']>(r: Rig, phase: P) {
  const { connect } = r.client.getState();
  assert.equal(connect.phase, phase, JSON.stringify(connect));
  return connect as Extract<ConnectState, { phase: P }>;
}

const MAC = { id: 'host-mac', name: 'Mac' };
const BOX = { id: 'host-box', name: 'Box' };

/** Switches a computer on. What it was asked is in `asked`. */
function switchOn(relay: FakeRelay, who: Member, host: typeof HOST) {
  let end: ReturnType<typeof answers> | null = null;
  const asked: Json[] = [];
  const served = relay.serve(who, (message, say) => {
    if (message.op === 'opened') end = answers(host, say);
    else asked.push(message);
    end!.take(message);
  });
  return { asked, served };
}

const row = (r: Rig, who: Member) =>
  r.client.getState().computers.find((one) => one.device === who.device.id)!;

/** Longer than any wait before the second attempt. */
async function pass(r: Rig, ms = 3_000) {
  await settle();
  r.clock.advance(ms);
  await settle();
}

test('the computers of the list are here, and are opened when they are on', async () => {
  const r = await home();
  r.client.openList();
  await pass(r);
  assert.deepEqual(
    r.client.getState().computers.map((one) => [one.name, one.kind, one.via, one.off]),
    [
      ['Test computer', 'computer', 'connect', true],
      ['Test server', 'server', 'connect', true],
    ],
  );
  const pending = r.relay.log.length;
  for (let at = 0; at < 30; at++) await pass(r, 10_000);
  assert.deepEqual(
    r.relay.log.slice(pending).filter((one) => one.startsWith('open /v1/open')),
    [],
    'a computer that is off is not asked again',
  );

  const mac = switchOn(r.relay, computer, MAC);
  await settle();
  assert.equal(row(r, computer).off, false);
  assert.equal(row(r, computer).connection.phase, 'connected');
  assert.equal(row(r, server).off, true);
  assert.deepEqual(titles(r), ['On Mac']);

  const box = switchOn(r.relay, server, BOX);
  await settle();
  assert.deepEqual(titles(r), ['On Mac', 'On Box']);
  const id = r.client.getState().threads[1]!.id;
  assert.equal(computerOf(id), row(r, server).key);
  r.client.openThread(id);
  await settle();
  assert.equal((r.client.getState().open[id]!.turns[0]!.items[0] as Json).text, 'Box');
  r.client.sendPrompt(id, 'Hi', SETTINGS, SETTINGS);
  await settle();
  assert.equal(box.asked.at(-1)!.text, 'Hi');
  assert.ok(!mac.asked.some((one) => one.op === 'send_prompt'));
});

test('a paired computer works beside Globe Connect, and the same one is named', async () => {
  const r = await home({ paired: true });
  answering(r.sockets[0]!, HOST);
  switchOn(r.relay, computer, HOST);
  switchOn(r.relay, server, BOX);
  await pass(r);
  assert.deepEqual(
    r.client.getState().computers.map((one) => [one.via, one.connection.phase, one.sameAs]),
    [
      ['pairing', 'connected', null],
      ['connect', 'connected', 'main'],
      ['connect', 'connected', null],
    ],
  );
  await r.client.unpair('main');
  assert.equal(row(r, computer).connection.phase, 'connected');
  assert.equal(row(r, computer).sameAs, null);
  assert.deepEqual(await r.client.unpair(row(r, computer).key), { confirmed: false });
  assert.equal(r.client.getState().computers.length, 2, 'the list decides about these');
});

test('a removed computer goes with its data, and the others hear of it', async () => {
  const r = await home();
  switchOn(r.relay, computer, MAC);
  const { served } = switchOn(r.relay, server, BOX);
  r.client.openList();
  await pass(r);
  const id = r.client.getState().threads[0]!.id;
  r.client.openThread(id);
  r.client.setDraft(id, 'gone');
  assert.equal(served.open.length, 1);
  // The relay keeps quiet towards the server, so the channel has to say it.
  assert.equal(await r.client.connect.remove(computer.device.id, [], 9), null);
  await settle();
  assert.deepEqual(titles(r), ['On Box']);
  assert.equal(r.client.draft(id), '');
  assert.equal(r.client.getState().open[id]!.error?.code, 'computer_gone');
  assert.ok(![...r.data.keys()].some((key) => key.includes(computer.device.id)));
  assert.equal(served.open.length, 2, 'the channel was opened again');
  assert.equal(served.list.entries.length, 4);
});

test('a removal also reaches a computer that has the list and has not said hello', async () => {
  const r = await home();
  const served = r.relay.serve(server);
  await settle();
  assert.deepEqual([served.open.length, served.list.entries.length], [1, 3]);
  assert.equal(row(r, server).connection.phase, 'connecting');
  assert.equal(await r.client.connect.remove(computer.device.id, [], 9), null);
  await settle();
  assert.equal(served.list.entries.length, 4);
});

test('a phone that is cut off keeps what was written and drops the chats', async () => {
  const r = await home();
  switchOn(r.relay, computer, MAC);
  r.client.openList();
  await pass(r);
  const id = r.client.getState().threads[0]!.id;
  r.client.openThread(id);
  await settle();
  r.client.setDraft(id, 'half a thought');
  r.relay.unserve(computer);
  await pass(r);
  r.client.sendPrompt(id, 'Not sent yet', SETTINGS, SETTINGS);

  r.relay.lie = 'not_listed';
  r.relay.cut();
  await pass(r);
  assert.equal(connectState(r, 'cut_off').reason, 'not_listed');
  assert.deepEqual(titles(r), []);
  assert.deepEqual(r.client.getState().open[id]!.turns, []);
  assert.ok(![...r.data.keys()].some((key) => key.includes('cache')));
  assert.equal(r.client.draft(id), 'half a thought');
  assert.equal(r.client.getState().outbox.length, 1);
  assert.equal(r.client.getState().computers.length, 2);
  assert.equal(r.clock.pending(), 0);

  r.relay.lie = null;
  switchOn(r.relay, computer, MAC);
  r.client.connect.retry();
  await pass(r);
  assert.deepEqual(titles(r), ['On Mac']);
});

test('leaving wipes every computer of Globe Connect, and only those', async () => {
  const r = await home({ paired: true });
  answering(r.sockets[0]!, HOST);
  switchOn(r.relay, computer, MAC);
  r.client.openList();
  await pass(r);
  assert.deepEqual(titles(r), ['On Studio computer', 'On Mac']);
  assert.deepEqual(await r.client.connect.leave(), { confirmed: true });
  assert.deepEqual(titles(r), ['On Studio computer']);
  assert.deepEqual([...r.secrets.keys()], [PAIRING_KEY]);
  assert.ok(![...r.data.keys()].some((key) => key.startsWith('at:')));
});

test('one computer with another list is refused alone', async () => {
  const r = await home();
  const strange = newList().put(r.relay.list.entries[0]!).change({ add: tablet.device }, r.me);
  strange.change({ add: computer.device }, r.me);
  r.relay.serve(computer, () => {}, { entries: [...strange.entries], state: strange.state });
  switchOn(r.relay, server, BOX);
  await pass(r);
  const { connection } = row(r, computer);
  assert.equal(connection.phase === 'refused' && connection.refusal.code, 'lists_differ');
  assert.equal(row(r, server).connection.phase, 'connected');
  connectState(r, 'joined');
});

test('the background ends every timer, and coming back opens all again', async () => {
  const r = await home({ paired: true });
  switchOn(r.relay, computer, MAC);
  await pass(r);
  r.client.setForeground(false);
  assert.equal(r.clock.pending(), 0);
  r.relay.cut();
  await settle();
  assert.equal(r.clock.pending(), 0);
  r.clock.sleep(60_000);
  r.client.setForeground(true);
  await settle();
  assert.equal(row(r, computer).connection.phase, 'connected');
  assert.deepEqual(connectState(r, 'joined').connection, { phase: 'connected' });
});

test('no key and no ticket is in a state', async () => {
  const relay = fakeRelay();
  const seen: unknown[] = [];
  const r = rig({ relay: relay.deps() });
  r.client.subscribe(() => seen.push(r.client.getState()));
  r.client.start();
  r.client.connect.signIn('This phone');
  const saved = JSON.parse(r.secrets.get(CONNECT_KEY)!);
  await settle();
  const everything = JSON.stringify(seen);
  for (const secret of [KEY, saved.ticket, saved.keys.signSecret, saved.keys.channelSecret]) {
    assert.ok(secret.length > 20 && !everything.includes(secret));
  }
});

test('after removing the first pairing, its open chat cannot follow a new computer', async () => {
  const r = await pairedTwice();
  const close = r.client.openThread('thread-1');
  assert.equal((await r.client.unpair('main')).confirmed, true);
  const host = { id: 'third', name: 'Replacement' };
  const paired = r.client.pair({ host, url: URL_, code: 'ABCD2345EFGH', name: 'P' });
  const socket = r.socket();
  socket.receive({ ...HELLO, host });
  socket.reply('pair', { kind: 'paired', device: 'device-3', key: 'third-example-key' });
  assert.equal(await paired, null);
  assert.deepEqual(socket.sent.map((message) => message.op), ['pair']);
  assert.throws(() => r.client.sendPrompt('thread-1', 'Text for the old computer', SETTINGS, SETTINGS));
  assert.equal((await r.client.markRead('thread-1')).kind, 'not_sent');
  assert.equal((await r.client.answer('thread-1', 'old', { kind: 'allow' }))?.kind, 'not_sent');
  close();
});

test('a stale unpair confirmation and model picker never target a different computer', async () => {
  const r = await pairedTwice();
  answering(r.socketOf.second, OTHER);
  assert.equal((await r.client.unpair(r.key)).confirmed, true);
  assert.equal((await r.client.unpair(r.key)).confirmed, false);
  assert.equal((await r.client.listModels(r.key)).kind, 'not_sent');
  assert.equal(r.client.getState().computers[0]?.name, HOST.name);
  assert.ok(!r.first.asked.some(({ op }) => op === 'unpair' || op === 'list_models'));
});

test('a secondary computer owns its failed start and its edit across first-computer removal', async () => {
  const r = await pairedTwice();
  const space = 'at:' + r.key + '/space-1';
  const id = r.client.startThread(space, 'First version', SETTINGS)!;
  r.socketOf.second.refuse('start_thread', 'busy');
  const edit = editStart(r.client, id)!;
  assert.equal(edit.space, space);
  r.client.setDraft(startDraftKey(id), 'Saved edit');
  await r.client.unpair('main');
  const again = rig({ secrets: r.secrets, data: r.data, paired: false });
  assert.equal(newThreadDraft(again.client, id), 'Saved edit');
  assert.equal(again.client.getState().outbox[0]?.message.text, 'First version');
  await again.client.unpair(r.key);
  assert.equal(again.client.draft(startDraftKey(id)), '');
});

test('an explicit move of an edited start saves at the new destination before dropping the old one', async () => {
  const store = memoryStore();
  let full = false;
  const r = await pairedTwice({ dataStore: {
    ...store,
    set(key, value) {
      if (full && key === 'outbox.v1') throw new Error('disk full');
      store.set(key, value);
    },
  } });
  const id = r.client.startThread('at:' + r.key + '/space-1', 'Original', SETTINGS)!;
  r.socketOf.second.refuse('start_thread', 'busy');
  const submit = () => r.client.startThread('space-1', 'Edited', SETTINGS, id);
  full = true;
  assert.throws(submit);
  assert.equal(r.client.getState().outbox[0]?.message.text, 'Original');
  assert.ok(!r.first.asked.some(({ op }) => op === 'start_thread'));
  full = false;
  assert.ok(submit());
  assert.deepEqual(r.client.getState().outbox.map(({ message }) => message.text), ['Edited']);
  assert.equal(r.first.asked.find(({ op }) => op === 'start_thread')?.space, 'space-1');
});

test('local Android alerts follow one Connect computer and end when it leaves the account', async () => {
  const events: string[] = [];
  const r = await home({ notifications: {
    notifyThread: (tag, ask) => events.push((ask ? 'ask ' : 'reply ') + tag),
    dismiss: (tag) => events.push('clear ' + tag),
  } });
  const host = row(r, computer);
  const local = host.localAlerts!;
  assert.equal(r.client.setLocalAlerts(host.key, local.id, true), true);
  r.client.openList();
  let waiting: () => void = () => assert.fail('no list watch');
  r.relay.serve(computer, (message, say) => {
    if (message.op === 'opened') return say({ ...HELLO, host: MAC });
    say({ type: 'reply', id: message.id, result: { kind: 'done' } });
    if (message.op !== 'watch_threads') return;
    const current = { ...thread('On Mac'), state: 'running' };
    say({ type: 'list', watch: message.id, spaces: [SPACE], threads: [current] });
    waiting = () => say({
      type: 'put_thread',
      watch: message.id,
      thread: { ...current, state: 'waiting', needs_attention: true },
    });
  });
  switchOn(r.relay, server, BOX);
  await pass(r);
  const id = r.client.getState().threads.find((one) => one.title === 'On Mac')!.id;
  const tag = local.id + '/' + id;
  assert.equal(computerOf(id), host.key);
  r.client.setForeground(false, true);
  waiting();
  await settle();
  assert.deepEqual(events, ['ask ' + tag]);
  r.client.setForeground(true);
  assert.equal(await r.client.connect.remove(computer.device.id, [], 9), null);
  await settle();
  assert.deepEqual(events, ['ask ' + tag, 'clear ' + tag]);
  assert.equal(r.client.setLocalAlerts(host.key, local.id, true), false);
  assert.equal(row(r, server).localAlerts?.attention, false);
});
