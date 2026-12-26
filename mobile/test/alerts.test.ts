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
import { rig } from './support.ts';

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
  phone.client.setAlerts(true);
  phone.client.setAlerts(true, 'a');
  const r = rig({ data, notifications });
  assert.deepEqual(r.client.getState().alerts, both);
  r.client.start();
  r.signIn();
  r.client.openList();
  const socket = r.socket();
  const watch = socket.last('watch_threads').id;
  socket.reply('watch_threads');
  socket.receive({ type: 'list', watch, spaces: [], threads: [running] });
  socket.receive({ type: 'put_thread', watch, thread: waiting });
  assert.deepEqual(events, ['ask a']);
  const leaving = r.client.unpair();
  socket.reply('unpair');
  await leaving;
  assert.deepEqual(events, ['ask a', 'clear a']);
  assert.deepEqual(rig({ data, notifications }).client.getState().alerts, NO_ALERTS);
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
