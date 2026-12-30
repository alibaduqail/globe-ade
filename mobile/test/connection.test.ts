// Every retry rule, with a fake clock.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { HELLO, SETTINGS, openWithSnapshot, rig, type Rig } from './support.ts';

function connected(options: Parameters<typeof rig>[0] = {}) {
  const r = rig(options);
  r.client.start();
  r.signIn();
  return r;
}

/** Ends the current attempt or session, and runs the clock to the next one. */
function failAndWait(r: Rig): number {
  const sockets = r.sockets.length;
  r.socket().fail();
  const state = r.connection();
  assert.equal(state.phase, 'waiting');
  const delay = state.phase === 'waiting' ? state.retryAt - r.clock.now() : 0;
  r.clock.advance(delay - 1);
  assert.equal(r.sockets.length, sockets, 'not before its time');
  r.clock.advance(1);
  assert.equal(r.sockets.length, sockets + 1);
  return delay;
}

/** Leaves the client waiting on a long retry. */
function backedOff() {
  const r = rig();
  r.client.start();
  for (let i = 0; i < 12; i += 1) failAndWait(r);
  r.socket().fail();
  assert.equal(r.connection().phase, 'waiting');
  return r;
}

test('a lost session is retried after 0.25 s', () => {
  assert.equal(failAndWait(connected()), 250);
});

test('failed attempts back off from 1 s to 15 s with a random spread', () => {
  for (const [random, expected] of [
    [0, [1_000, 2_000, 4_000, 7_500, 7_500]],
    [0.5, [1_500, 3_000, 6_000, 11_250, 11_250]],
    [1, [2_000, 4_000, 8_000, 15_000, 15_000]],
  ] as const) {
    const r = rig({ random: () => random });
    r.client.start();
    assert.deepEqual(
      expected.map(() => failAndWait(r)),
      expected,
    );
  }
});

test('a computer with no room is asked less and less often, up to 300 s', () => {
  const r = rig();
  r.client.start();
  const waits = Array.from({ length: 10 }, () => {
    r.socket().receive({ type: 'error', error: { code: 'too_many_connections', message: '' } });
    const state = r.connection();
    assert.equal(state.phase, 'waiting');
    const delay = state.phase === 'waiting' ? state.retryAt - r.clock.now() : 0;
    r.clock.advance(delay);
    return delay;
  });
  assert.deepEqual(waits.slice(0, 5), [1_000, 2_000, 4_000, 8_000, 16_000]);
  assert.deepEqual(waits.slice(-2), [150_000, 150_000]);
});

test('the backoff starts over after 5 s connected, and not before', () => {
  const r = connected();
  assert.equal(failAndWait(r), 250);
  // A computer that keeps dropping new sessions is asked less and less often.
  for (const expected of [1_000, 2_000, 4_000]) {
    r.signIn();
    r.live(4_999);
    assert.equal(failAndWait(r), expected);
  }
  r.signIn();
  r.live(5_000);
  assert.equal(failAndWait(r), 250);
  assert.equal(failAndWait(r), 1_000);
});

test('an attempt that is not signed in within 15 s is given up', () => {
  for (const hello of [false, true]) {
    const r = rig();
    r.client.start();
    if (hello) r.socket().receive(HELLO);
    r.clock.advance(14_999);
    assert.equal(r.socket().closed, false);
    r.clock.advance(1);
    assert.equal(r.socket().closed, true);
    assert.equal(r.connection().phase, 'waiting');
  }
});

test('it pings every 5 s and drops after 15 s of silence', () => {
  const r = connected();
  const pings = () => r.socket().sent.filter((m) => m.op === 'ping').length;
  r.clock.advance(4_999);
  assert.equal(pings(), 0);
  r.clock.advance(1);
  assert.equal(pings(), 1);
  r.socket().reply('ping');
  r.clock.advance(14_999);
  assert.equal(pings(), 3);
  assert.equal(r.socket().closed, false);
  r.clock.advance(1);
  assert.equal(r.socket().closed, true);
  assert.equal(r.connection().phase, 'waiting');
});

test('no timer is left to fire in the background', () => {
  for (const r of [connected(), backedOff()]) {
    const sockets = r.sockets.length;
    r.client.setForeground(false);
    assert.equal(r.clock.pending(), 0);
    r.clock.advance(3_600_000);
    assert.equal(r.sockets.length, sockets);
  }
  // A socket that closes meanwhile is replaced only when the app is back.
  const r = connected();
  r.client.setForeground(false);
  r.socket().fail();
  assert.equal(r.clock.pending(), 0);
  r.client.setForeground(true);
  assert.equal(r.sockets.length, 2);
});

test('back within 10 s, the connection is left as it is', () => {
  const r = connected();
  r.client.setForeground(false);
  r.clock.sleep(10_000);
  r.client.setForeground(true);
  assert.equal(r.socket().sent.at(-1)?.op, 'sign_in');
  r.clock.advance(5_000);
  assert.equal(r.socket().sent.at(-1)?.op, 'ping');
  assert.equal(r.sockets.length, 1);
});

test('back after more than 15 s, it connects again at once', () => {
  const r = connected();
  openWithSnapshot(r);
  r.client.setForeground(false);
  r.clock.sleep(15_001);
  r.client.setForeground(true);
  // The computer has dropped the phone by now, so no answer may go that way.
  assert.equal(r.sockets.length, 2);
  assert.equal(r.connection().phase, 'connecting');
  assert.equal(r.client.getState().open['thread-1']?.statusLive, false);
});

test('back after more than 10 s, the socket has 1.5 s to answer', () => {
  const r = connected();
  r.client.setForeground(false);
  r.clock.sleep(15_000);
  r.client.setForeground(true);
  assert.equal(r.socket().sent.at(-1)?.op, 'ping');
  r.clock.advance(1_499);
  r.socket().reply('ping');
  r.clock.advance(3_000);
  assert.equal(r.sockets.length, 1);
  assert.equal(r.connection().phase, 'connected');
});

test('a socket that does not answer the probe is replaced at once', () => {
  const r = connected();
  r.client.setForeground(false);
  r.clock.sleep(10_001);
  r.client.setForeground(true);
  r.clock.advance(1_499);
  assert.equal(r.sockets.length, 1);
  r.clock.advance(1);
  assert.equal(r.sockets.length, 2);
  assert.equal(r.connection().phase, 'connecting');
});

test('coming forward retries at once', () => {
  const r = backedOff();
  const sockets = r.sockets.length;
  r.client.setForeground(false);
  r.client.setForeground(true);
  assert.equal(r.sockets.length, sockets + 1);
  assert.equal(failAndWait(r), 1_000, 'and the backoff starts over');
});

test('the network returning retries at once', () => {
  const r = backedOff();
  const sockets = r.sockets.length;
  r.client.setOnline(false);
  assert.equal(r.connection().phase, 'offline');
  r.clock.advance(29_999);
  assert.equal(r.sockets.length, sockets);
  r.client.setOnline(true);
  assert.equal(r.sockets.length, sockets + 1);
});

test('a report of being offline that is wrong does not end the tries', () => {
  const r = backedOff();
  r.client.setOnline(false);
  let sockets = r.sockets.length;
  for (let i = 0; i < 3; i += 1) {
    assert.equal(r.connection().phase, 'offline');
    r.clock.advance(30_000);
    assert.equal(r.sockets.length, ++sockets);
    r.socket().fail();
  }
  r.clock.advance(30_000);
  r.signIn();
  r.live(5_000);
  assert.equal(failAndWait(r), 250, 'a session proves that the phone is online');
});

test('another network starts an attempt that is under way again', () => {
  const r = rig();
  r.client.start();
  r.clock.advance(3_000);
  r.client.setOnline(true);
  assert.equal(r.sockets.length, 2);
  assert.equal(r.sockets[0]?.closed, true);
});

test('a network report probes a live connection instead of dropping it', () => {
  for (const online of [false, true]) {
    const r = connected();
    r.client.setOnline(online);
    assert.equal(r.socket().sent.at(-1)?.op, 'ping');
    r.socket().reply('ping');
    r.clock.advance(1_500);
    assert.equal(r.sockets.length, 1);
    assert.equal(r.connection().phase, 'connected');
  }
});

test('a refused sign-in is not retried', () => {
  const r = rig();
  r.client.start();
  r.socket().receive(HELLO);
  r.socket().refuse('sign_in', 'bad_code');
  assert.equal(r.connection().phase, 'refused');
  r.clock.advance(3_600_000);
  r.client.setForeground(false);
  r.client.setForeground(true);
  r.client.setOnline(false);
  r.client.setOnline(true);
  assert.equal(r.sockets.length, 1);
  r.client.retry();
  assert.equal(r.sockets.length, 2, 'unless the user asks');
});

test('a removed phone is not retried, and forgets the computer', () => {
  const r = connected();
  openWithSnapshot(r);
  r.client.sendPrompt('thread-1', 'Keep going.', SETTINGS, SETTINGS);
  assert.ok(r.data.size > 0);
  r.socket().receive({
    type: 'error',
    error: { code: 'device_removed', message: 'This phone is no longer paired.' },
  });
  assert.equal(r.connection().phase, 'refused');
  assert.equal(r.secrets.size + r.data.size, 0);
  assert.equal(r.client.getState().host, null);
  assert.deepEqual(r.client.getState().open['thread-1']?.turns, []);
  r.client.retry();
  r.client.setForeground(false);
  r.client.setForeground(true);
  r.clock.advance(3_600_000);
  assert.equal(r.sockets.length, 1);
});

test('a full computer is tried again later', () => {
  const r = rig();
  r.client.start();
  r.socket().receive({ type: 'error', error: { code: 'too_many_connections', message: 'Full.' } });
  assert.equal(r.connection().phase, 'waiting');
  r.clock.advance(1_000);
  assert.equal(r.sockets.length, 2);
});

test('a message that cannot be read drops the connection and the cursor', () => {
  const r = connected();
  openWithSnapshot(r);
  r.socket().receive('{"type":"changes"}');
  assert.equal(r.socket().closed, true);
  r.clock.advance(250);
  r.signIn();
  assert.equal(r.socket().last('watch_thread').after, undefined);
});

test('an open thread shows as old until the computer has caught it up', () => {
  const r = connected();
  openWithSnapshot(r);
  assert.equal(r.client.getState().open['thread-1']?.live, true);
  r.socket().fail();
  assert.equal(r.client.getState().open['thread-1']?.live, false);
  r.clock.advance(250);
  r.signIn();
  assert.equal(r.client.getState().open['thread-1']?.live, false);
});

test('watches open again after a send that failed while restoring them', () => {
  const r = connected();
  r.client.openList();
  openWithSnapshot(r);
  openWithSnapshot(r, 'thread-2');
  r.socket().fail();
  r.clock.advance(250);
  // Dead without a word: the sign-in reply is the last thing it delivers.
  r.socket().receive(HELLO);
  r.socket().closed = true;
  r.socket().reply('sign_in');
  assert.equal(r.connection().phase, 'waiting');
  r.clock.advance(2_000);
  r.signIn();
  assert.deepEqual(
    r.socket().sent.map((m) => m.thread ?? m.op),
    ['sign_in', 'thread-1', 'thread-2', 'watch_threads'],
  );
});

test('a ping that cannot be sent leaves no timer behind', () => {
  const r = connected();
  r.socket().closed = true;
  r.clock.advance(5_000);
  assert.equal(r.connection().phase, 'waiting');
  assert.equal(r.clock.pending(), 1, 'only the retry');
});

test('a socket that dies on hello is retried', () => {
  const r = rig();
  r.client.start();
  r.socket().closed = true;
  r.socket().receive(HELLO);
  assert.equal(r.connection().phase, 'waiting');
});

test('a screen that opens on hearing of the connection gets one watch', () => {
  const r = rig();
  let opened = false;
  r.client.subscribe(() => {
    if (opened || r.connection().phase !== 'connected') return;
    opened = true;
    r.client.openList();
    r.client.openThread('thread-1');
  });
  r.client.start();
  r.signIn();
  assert.deepEqual(
    r.socket().sent.map((m) => m.op),
    ['sign_in', 'watch_threads', 'watch_thread'],
  );
});

test('the current signed-in hello gates changes, pinning, queue and board writes', async () => {
  const r = rig();
  r.client.start();
  const socket = r.socket();
  socket.receive({ ...HELLO, features: ['organize', 'board', 'board_actions', 'changes'] });
  assert.deepEqual(r.client.getState().computers[0]?.features, []);
  socket.reply('sign_in');
  const pin = () => r.client.organize('thread-1', { op: 'set_pinned', pinned: true });
  const sent = pin();
  assert.equal(socket.last('set_pinned').thread, 'thread-1');
  socket.reply('set_pinned');
  assert.equal((await sent).kind, 'result');

  failAndWait(r);
  assert.deepEqual(r.client.getState().computers[0]?.features, []);
  const older = r.socket();
  // Standalone names used by other branches grant no Connect operations.
  older.receive({ ...HELLO, features: ['set_pinned', 'mark_unread', 'board_actions'] });
  older.reply('sign_in');
  assert.equal((await pin()).kind, 'not_sent');
  assert.equal((await r.client.takeBack('thread-1', 'entry-1', 'draft')).kind, 'not_sent');
  assert.equal((await r.client.listChanges('thread-1')).kind, 'not_sent');
  assert.equal((await r.client.readChange('thread-1', 'file')).kind, 'not_sent');
  assert.equal((await r.client.choose('space-1', 1, 0))?.kind, 'not_sent');
  assert.equal((await r.client.markPost('space-1', { op: 'remove_post', post: 1 })).kind, 'not_sent');
  assert.equal(r.client.sendPost('space-1', undefined, 'A post'), null);
  assert.deepEqual(r.client.getState().outbox, []);
  assert.deepEqual(older.sent.map((m) => m.op), ['sign_in']);
});
