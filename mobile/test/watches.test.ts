import assert from 'node:assert/strict';
import { test } from 'node:test';
import { HELLO, SETTINGS, STATUS, fixture, openWithSnapshot, rig, type FakeSocket } from './support.ts';

const list = fixture('thread-list').find(({ message }) => message.type === 'list')!.message;

function watches(socket: FakeSocket) {
  return socket.sent.filter(({ op }) => op === 'watch_thread' || op === 'watch_threads');
}

test('the list and the latest chat stay live at the host limit, then a retained chat catches up', () => {
  const r = rig();
  r.client.start();
  r.signIn();
  r.client.openList();
  const close = Array.from({ length: 16 }, (_, i) => r.client.openThread('thread-' + (i + 1)));
  r.socket().fail();
  r.clock.advance(250);
  const socket = r.signIn();
  const requested = watches(socket);
  assert.equal(requested.length, 16, 'the host has room for 16 watches including the list');
  for (const { op, id: watch } of requested) {
    socket.receive({ type: 'reply', id: watch, result: { kind: 'done' } });
    if (op === 'watch_threads') socket.receive({ ...list, watch });
    else {
      const cursor = { run: 'r', seq: 1 };
      socket.receive({ type: 'snapshot', watch, turns: [], earlier: false, cursor });
      socket.receive({ type: 'status', watch, status: STATUS });
    }
  }
  assert.equal(r.client.getState().listLive, true);
  assert.equal(r.client.getState().open['thread-16']?.live, true);
  assert.equal(r.client.getState().open['thread-1']?.live, false);
  close[15]!();
  assert.equal(socket.last('watch_thread').thread, 'thread-1');
  close.reverse().forEach((release) => release());
  assert.equal(r.client.getState().listLive, true);
  assert.deepEqual(r.client.getState().open, {});
});

for (const code of ['busy', 'not_found']) {
  test(`a thread refused as ${code} resumes when it appears in the list, without replaying writes`, () => {
    const r = rig();
    r.client.start();
    r.signIn();
    r.client.openList();
    openWithSnapshot(r);
    r.client.sendPrompt('thread-1', 'Continue.', SETTINGS, SETTINGS);
    r.client.answer('thread-1', 'ask', { kind: 'allow' });
    r.client.stopTurn('thread-1', 'turn');
    r.socket().fail();
    r.clock.advance(250);
    const socket = r.signIn();
    socket.refuse('watch_thread', code);
    const watch = socket.last('watch_threads').id;
    socket.reply('watch_threads');
    socket.receive({ ...list, watch, threads: [] });
    assert.equal(r.client.getState().open['thread-1']?.error?.code, code);
    const thread = { ...list.threads[0], state: 'running' };
    socket.receive({ type: 'put_thread', watch, thread });
    socket.receive({ type: 'put_thread', watch, thread });
    assert.equal(watches(socket).length, 3, 'one retry for the missing chat');
    const again = socket.last('watch_thread');
    assert.deepEqual(again.after, { run: 'run-b41e', seq: 10 });
    socket.reply('watch_thread');
    socket.receive({ type: 'changes', watch: again.id, cursor: again.after, changes: [] });
    socket.receive({ type: 'status', watch: again.id, status: { ...STATUS, state: 'running' } });
    r.live(60_000);
    const view = r.client.getState().open['thread-1']!;
    assert.equal(view.live, true);
    assert.equal(view.status?.state, 'running');
    assert.equal(view.error, null);
    const writes = ['send_prompt', 'start_thread', 'answer', 'stop'];
    assert.deepEqual(socket.sent.filter(({ op }) => writes.includes(op)), []);
    assert.equal(watches(socket).length, 3);
  });
}

test('a busy list retries when another watch closes, without reopening that chat', () => {
  const r = rig();
  r.client.start();
  const socket = r.signIn();
  const { close } = openWithSnapshot(r);
  r.client.openList();
  socket.refuse('watch_threads', 'busy');
  assert.equal(watches(socket).length, 2);
  close();
  socket.reply('unwatch');
  assert.equal(watches(socket).length, 3);
  socket.reply('watch_threads');
  socket.receive({ ...list, watch: socket.last('watch_threads').id });
  assert.equal(r.client.getState().listLive, true);
  assert.deepEqual(r.client.getState().open, {});
});

test('persistent busy replies wait for a heartbeat and stop when the screen closes', () => {
  const r = rig();
  r.client.start();
  const socket = r.signIn();
  const close = r.client.openThread('thread-1');
  for (let attempt = 1; attempt <= 3; attempt++) {
    socket.refuse('watch_thread', 'busy');
    assert.equal(watches(socket).length, attempt);
    r.live(5_000);
    assert.equal(watches(socket).length, attempt + 1);
  }
  socket.refuse('watch_thread', 'busy');
  close();
  r.live(60_000);
  assert.equal(watches(socket).length, 4);
});

test('Reload retries only the requested chat, once', () => {
  const r = rig();
  r.client.start();
  const socket = r.signIn();
  r.client.openThread('thread-1');
  socket.refuse('watch_thread', 'not_found');
  r.client.openThread('thread-2');
  socket.refuse('watch_thread', 'not_found');
  r.live(60_000);
  assert.equal(watches(socket).length, 2);
  r.client.reloadThread('thread-1');
  r.client.reloadThread('thread-1');
  assert.equal(watches(socket).length, 3);
  assert.equal(socket.last('watch_thread').thread, 'thread-1');
  assert.equal(r.client.getState().open['thread-2']?.error?.code, 'not_found');
});

test('a refusal from a closed screen cannot erase the reopened chat', () => {
  const r = rig();
  r.client.start();
  const socket = r.signIn();
  const close = r.client.openThread('thread-1');
  const old = socket.last('watch_thread').id;
  close();
  openWithSnapshot(r);
  socket.receive({ type: 'reply', id: old, error: { code: 'not_found', message: 'Gone' } });
  assert.equal(r.client.getState().open['thread-1']?.live, true);
  const restarted = rig({ data: r.data });
  restarted.client.openThread('thread-1');
  assert.equal(restarted.client.getState().open['thread-1']?.status?.state, 'done');
});

test('chats, posts and both lists share 16 slots and recover in order', () => {
  const r = rig();
  r.client.start();
  const socket = r.socket();
  socket.receive({ ...HELLO, features: ['board'] });
  socket.reply('sign_in');
  r.client.openList();
  const active = new Map<string, string>();
  let consumed = 0;
  function check() {
    for (const message of socket.sent.slice(consumed)) {
      if (message.op === 'unwatch') assert.ok(active.delete(message.watch));
      if (message.op.startsWith('watch_')) {
        active.set(message.id, message.thread ?? message.op);
        assert.ok(active.size <= 16);
      }
    }
    consumed = socket.sent.length;
    assert.equal(active.size, 16);
    assert.ok([...active.values()].includes('watch_threads'));
    assert.ok([...active.values()].includes('watch_boards'));
  }
  for (let i = 0; i < 15; ++i) r.client.openThread('chat-' + i);
  check();
  const close = r.client.openPlace('space-1', 2);
  check();
  assert.equal(socket.last('watch_posts').task, 2);
  assert.ok(![...active.values()].includes('chat-1'));
  close();
  check();
  assert.equal(socket.last('watch_thread').thread, 'chat-1');
  assert.ok([...active.values()].includes('chat-14'));
});

test('busy boards and posts retry on a heartbeat, then stop after the screen closes', () => {
  const r = rig();
  r.client.start();
  const socket = r.socket();
  socket.receive({ ...HELLO, features: ['board'] });
  socket.reply('sign_in');
  const closeList = r.client.openList();
  const closePage = r.client.openPlace('space-1');
  const streams = () => socket.sent.filter((m) => ['watch_boards', 'watch_posts'].includes(m.op));
  socket.refuse('watch_boards', 'busy');
  socket.refuse('watch_posts', 'busy');
  assert.equal(streams().length, 2);
  r.live(5_000);
  assert.equal(streams().length, 4);
  closePage();
  closeList();
  r.live(15_000);
  assert.equal(streams().length, 4);
});
