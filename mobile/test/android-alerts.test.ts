import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  configure,
  createAlerts,
  NO_ALERTS,
  readAlerts,
  watching,
} from '../src/alerts.ts';
import type { Thread } from '../src/protocol.ts';
import { followAndroid, incomingTarget } from '../src/android-watch.ts';
import { scopeId } from '../src/client.ts';
import { newThreadTarget } from '../src/drafts.ts';
import { HELLO, PAIRING, SETTINGS, rig } from './support.ts';
import { PAIRING_KEY } from '../src/storage.ts';

const running: Thread = {
  id: 'a',
  title: 'Test',
  space: 's',
  pinned: false,
  settled: false,
  archived: false,
  unread: false,
  needs_attention: false,
  active_ms: 100,
  state: 'running',
};
const waiting: Thread = { ...running, needs_attention: true, state: 'waiting' };
const done: Thread = { ...running, state: 'done', unread: true };
const attention = configure(NO_ALERTS, true);
const both = configure(attention, true, 'a');

function monitor() {
  const events: string[] = [];
  const apply = createAlerts({
    notifyThread: (id, ask) => events.push(id + (ask ? ' asks' : ' finished')),
    dismiss: (id) => events.push(id + ' cleared'),
  });
  return { apply, events };
}

test('a request alerts once, survives duplicate lists and clears when the computer answers', () => {
  const { apply, events } = monitor();
  apply([], [running], both, null);
  apply([running], [waiting], both, null);
  apply([waiting], [{ ...waiting, pinned: true }], both, null);
  apply([waiting], [running], both, null);
  assert.deepEqual(events, ['a asks', 'a cleared']);
});

test('completion is per thread, skips old results and mark unread, and clears on read', () => {
  const { apply, events } = monitor();
  const read = { ...done, unread: false };
  apply([], [done], both, null);
  apply([read], [done], both, null);
  apply([running], [done, { ...done, id: 'b' }], both, null);
  apply([done], [read], both, null);
  assert.deepEqual(events, ['a finished', 'a cleared']);
});

test('catch-up can find a later reply, and an open thread or removed thread clears its alert', () => {
  const { apply, events } = monitor();
  const later = { ...done, active_ms: 200 };
  apply([done], [later], both, null);
  apply([later], [later], both, 'a');
  apply([running], [waiting], both, 'a');
  apply([running], [waiting], both, null);
  apply([waiting], [], both, null);
  assert.deepEqual(events, ['a finished', 'a cleared', 'a asks', 'a cleared']);
});

test('watching stops only after the last opt-in is turned off', () => {
  assert.equal(watching(NO_ALERTS), false);
  assert.equal(watching(configure(both, false, 'a')), true);
  const replies = configure(both, false);
  assert.equal(watching(replies), true);
  assert.deepEqual(configure(replies, true, 'a'), replies);
  assert.equal(watching(configure(replies, false, 'a')), false);
  assert.deepEqual(readAlerts({ attention: true, replies: 'bad' }), NO_ALERTS);
  assert.deepEqual(readAlerts(JSON.parse(JSON.stringify(both))), both);
});

test('the live watch delivers a request and unpairing clears alerts and saved choices', async () => {
  const data = new Map<string, string>();
  const events: string[] = [];
  const notifications = {
    notifyThread: (id: string) => events.push('ask ' + id),
    dismiss: (id: string) => events.push('clear ' + id),
  };
  const phone = rig({ data, notifications });
  const { id } = phone.client.getState().computers[0]!.localAlerts!;
  phone.client.setLocalAlerts('main', id, true);
  phone.client.setLocalAlerts('main', id, true, 'a');
  const r = rig({ data, notifications });
  assert.deepEqual(r.client.getState().computers[0]?.localAlerts, { ...both, id });
  r.client.start();
  r.signIn();
  r.client.openList();
  const socket = r.socket();
  const watch = socket.last('watch_threads').id;
  socket.reply('watch_threads');
  socket.receive({ type: 'list', watch, spaces: [], threads: [running] });
  socket.receive({ type: 'put_thread', watch, thread: waiting });
  assert.deepEqual(events, ['ask ' + id + '/a']);
  const leaving = r.client.unpair();
  socket.reply('unpair');
  await leaving;
  assert.deepEqual(events, ['ask ' + id + '/a', 'clear ' + id + '/a']);
  const fresh = rig({ data, notifications }).client.getState().computers[0]!.localAlerts!;
  assert.equal(watching(fresh), false);
  assert.notEqual(fresh.id, id);
});

test('a signed-in list clears stale notifications after a process restart', () => {
  const dismissed: string[] = [];
  const apply = createAlerts({
    posted: () => [{ thread: 'a', answer: true }],
    notifyThread: () => assert.fail('the request is already posted'),
    dismiss: (id) => dismissed.push(id),
  });
  apply([], [waiting], both, null);
  assert.deepEqual(dismissed, []);
  apply([waiting], [running], both, null);
  assert.deepEqual(dismissed, ['a']);
});

function native() {
  const events: string[] = [];
  const service = {
    notifyThread: (tag: string, answer: boolean) => events.push((answer ? 'ask ' : 'reply ') + tag),
    dismiss: (tag: string) => events.push('clear ' + tag),
    allowed: () => true,
    watch: (enabled: boolean) => events.push(enabled ? 'start' : 'stop'),
    clear: () => events.push('clear all'),
  };
  return { service, events };
}

test('Android watches only the opted-in computer and a tap waits for its own live list', () => {
  const { service, events } = native();
  const other = { id: 'second', name: 'Second computer' };
  const pairings = [
    { ...PAIRING, member: 'main' },
    { ...PAIRING, member: 'p.other', hostId: other.id, device: 'device-2' },
  ];
  const secrets = new Map([[PAIRING_KEY, JSON.stringify(pairings)]]);
  const r = rig({ paired: false, secrets, notifications: service });
  const { client } = r;
  const app = followAndroid(client, service, true);
  const state = client.getState;
  const [a, b] = state().computers;
  const first = a!.localAlerts!.id;
  const second = b!.localAlerts!.id;
  assert.notEqual(first, second);
  client.start();
  const one = r.sockets[0]!;
  const two = r.sockets[1]!;
  one.receive(HELLO);
  one.reply('sign_in');
  two.receive({ ...HELLO, host: other });
  two.reply('sign_in');
  const target = scopeId('p.other', 'a');
  const tag = second + '/' + target;
  assert.deepEqual(events, []);
  assert.equal(client.setLocalAlerts('main', first, true, target), false);
  assert.equal(client.setLocalAlerts('p.other', first, true), false);
  assert.equal(client.setLocalAlerts('p.other', second, true), true);
  assert.deepEqual(events, ['start']);
  const owned = one.last('watch_threads').id;
  const watch = two.last('watch_threads').id;
  one.receive({ type: 'list', watch: owned, threads: [waiting], spaces: [] });
  assert.deepEqual(events, ['start'], 'the other computer is quiet');
  assert.equal(incomingTarget(state(), { thread: tag }), 'wait');
  two.receive({ type: 'list', watch, threads: [running], spaces: [] });
  two.receive({ type: 'put_thread', watch, thread: waiting });
  assert.deepEqual(events, ['start', 'ask ' + tag]);
  assert.deepEqual(incomingTarget(state(), { thread: tag }), { page: 'Thread', id: target });
  assert.notDeepEqual(incomingTarget(state(), { thread: second + '/a' }), { page: 'Thread', id: 'a' });
  client.viewingThread(target);
  assert.equal(events.at(-1), 'clear ' + tag);
  app.foreground(false);
  r.clock.advance(5_000);
  assert.equal(one.sent.some((line) => line.op === 'ping'), false);
  assert.equal(two.sent.at(-1)?.op, 'ping');
  app.foreground(true);
  client.setLocalAlerts('p.other', second, true, target);
  client.setLocalAlerts('p.other', second, false);
  assert.equal(events.filter((line) => line === 'stop').length, 0);
  client.stopReplyAlerts('p.other', second);
  assert.deepEqual(events.slice(-2), ['stop', 'clear all']);
  app.stop();
});

test('without opt-in, a permission, or a foreground activity Android starts no service', () => {
  const { service, events } = native();
  let allowed = false;
  service.allowed = () => allowed;
  const r = rig({ notifications: service });
  const app = followAndroid(r.client, service, false);
  const local = r.client.getState().computers[0]!.localAlerts!;
  r.client.setLocalAlerts('main', local.id, true);
  app.foreground(true);
  assert.deepEqual(events, []);
  app.foreground(false);
  allowed = true;
  assert.deepEqual(events, []);
  app.foreground(true);
  app.foreground(true);
  assert.deepEqual(events, ['start']);
  r.client.start();
  const socket = r.signIn();
  socket.receive({ type: 'error', error: { code: 'device_removed', message: 'Removed.' } });
  assert.deepEqual(events, ['start', 'stop', 'clear all']);
  assert.equal(r.client.setLocalAlerts('main', local.id, true), false);
  app.stop();
});

test('a share starts a separate, unsent draft and needs a space chosen by the reader', () => {
  const r = rig();
  const text = 'Look at this\nhttps://example.test/document';
  r.client.setDraft('new', 'Work in progress');
  r.client.start();
  const socket = r.signIn();
  const state = r.client.getState();
  const space = { id: 's', name: 'Work', model: SETTINGS.model, symbol: 'W', colors: [] };
  const target = incomingTarget(state, { text });
  assert.deepEqual(target, { page: 'NewThread', text });
  const shared = { sharedText: text };
  assert.equal(newThreadTarget([space], shared, 'manual').settings, null);
  assert.equal(newThreadTarget([space], { ...shared, space: 's' }, 'manual').settings?.permissions, 'manual');
  assert.equal(r.client.draft('new'), 'Work in progress');
  assert.deepEqual(socket.sent.map((m) => m.op), ['sign_in']);
  for (const text of ['  ', '\0', 'é'.repeat(102_401)]) {
    const target = incomingTarget(state, { text });
    assert.ok(target !== 'wait' && 'problem' in target);
  }
  const unpaired = incomingTarget(rig({ paired: false }).client.getState(), { text });
  assert.ok(unpaired !== 'wait' && 'problem' in unpaired);
});

test('a notification service failure cannot block the signed-in list or forgetting a phone', async () => {
  const broken = () => { throw new Error('Android notifications unavailable'); };
  const r = rig({ notifications: { posted: broken, notifyThread: broken, dismiss: broken } });
  const current = () => r.client.getState().computers[0]!;
  r.client.setLocalAlerts('main', current().localAlerts!.id, true);
  r.client.start();
  const socket = r.signIn();
  r.client.openList();
  const watch = socket.last('watch_threads').id;
  socket.receive({ type: 'list', watch, spaces: [], threads: [waiting] });
  assert.equal(current().live, true);
  assert.equal(r.client.getState().threads[0]?.needs_attention, true);
  const unpair = r.client.unpair();
  socket.reply('unpair');
  assert.equal((await unpair).confirmed, true);
  assert.equal(r.client.getState().host, null);
});

test('failure to start the foreground service leaves background timers off', () => {
  const { service } = native();
  service.watch = () => { throw new Error('background start refused'); };
  const r = rig({ notifications: service });
  const app = followAndroid(r.client, service, true);
  const local = r.client.getState().computers[0]!.localAlerts!;
  r.client.start();
  const socket = r.signIn();
  r.client.setLocalAlerts('main', local.id, true);
  app.foreground(false);
  r.clock.advance(60_000);
  assert.deepEqual(socket.sent.map(({ op }) => op), ['sign_in']);
  app.stop();
});
