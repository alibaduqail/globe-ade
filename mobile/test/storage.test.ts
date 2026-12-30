import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  CACHE_LIMITS,
  DRAFT_LIMIT,
  createCache,
  createDrafts,
  memoryStore,
} from '../src/storage.ts';
import { mainThreads, newThreadSettings, stateLabel } from '../src/threads.ts';
import type { Thread } from '../src/protocol.ts';
import { openWithSnapshot, rig } from './support.ts';

const turn = (id: string, size = 1) => ({
  id,
  state: 'completed' as const,
  items: [{ id, kind: 'text' as const, text: 'x'.repeat(size), state: 'done' as const }],
});
const copy = (turns: ReturnType<typeof turn>[]) => ({
  turns,
  earlier: false,
  cursor: { run: 'r', seq: 1 },
  status: null,
});

test('a thread and its cursor are written in one step', () => {
  const entries = new Map<string, string>();
  const writes: string[] = [];
  const store = memoryStore(entries);
  createCache({ ...store, set: (k, v) => (writes.push(v), store.set(k, v)) }).writeThread(
    't',
    copy([turn('1')]),
  );
  const holding = writes.filter((value) => value.includes('"turns"'));
  assert.equal(holding.length, 1);
  assert.match(holding[0]!, /"cursor"/);
});

test('the cache is bounded', () => {
  const entries = new Map<string, string>();
  const cache = createCache(memoryStore(entries));
  const big = CACHE_LIMITS.threadChars / 2;
  cache.writeThread('t', copy([turn('1', big), turn('2', big), turn('3', 10)]));
  assert.deepEqual(
    cache.readThread('t')?.turns.map((t) => t.id),
    ['2', '3'],
  );
  assert.equal(cache.readThread('t')?.earlier, true, 'the rest can be loaded again');

  cache.writeThread('huge', copy([turn('1', CACHE_LIMITS.threadChars)]));
  assert.equal(cache.readThread('huge'), null);

  for (let i = 0; i < CACHE_LIMITS.threads + 5; i += 1) {
    cache.writeThread(`n${i}`, copy([turn('1')]));
  }
  assert.equal(cache.readThread('t'), null, 'the longest unread go first');
  assert.equal(cache.readThread('n4'), null);
  assert.ok(cache.readThread('n5'));
  cache.clear();
  assert.equal(entries.size, 0);
});

test('saving again writes out only the turns that changed', () => {
  const cache = createCache(memoryStore());
  let read = 0;
  const counted = (id: string, size: number) => ({
    ...turn(id, size),
    get state() {
      read += 1;
      return 'completed' as const;
    },
  });
  // Far more than fits, as after scrolling back through a long thread.
  const old = Array.from({ length: 60 }, (_, i) => counted(`${i}`, 30_000));
  const turns = [...old, counted('last', 10)];
  cache.writeThread('t', copy(turns));
  assert.ok(read < 20, `${read}, and the turns that don't fit are left alone`);
  read = 0;
  const grown = [...old, counted('last', 20)];
  cache.writeThread('t', copy(grown));
  assert.equal(read, 1);
  const kept = cache.readThread('t')!;
  assert.deepEqual(kept.turns, JSON.parse(JSON.stringify(grown.slice(-kept.turns.length))));
  assert.equal(kept.earlier, true);
  assert.deepEqual(kept.cursor, { run: 'r', seq: 1 });
});

test('a damaged entry reads as nothing', () => {
  const cache = createCache(memoryStore(new Map([['cache.v1.thread.t', '{"turns":']])));
  assert.equal(cache.readThread('t'), null);
});

test('after a restart an opened thread shows as old and catches up from its cursor', () => {
  const data = new Map<string, string>();
  const first = rig({ data });
  first.client.start();
  first.signIn();
  openWithSnapshot(first, 'thread-1', [turn('1')], 42);

  const second = rig({ data });
  second.client.openThread('thread-1');
  const view = second.client.getState().open['thread-1'];
  assert.deepEqual(view?.turns, [turn('1')]);
  assert.equal(view?.live, false);
  second.client.start();
  second.signIn();
  assert.deepEqual(second.socket().last('watch_thread').after, { run: 'run-b41e', seq: 42 });
});

test('a streaming reply is saved when the app leaves', () => {
  const r = rig();
  r.client.start();
  r.signIn();
  const { watch } = openWithSnapshot(r, 'thread-1', [{ ...turn('1'), state: 'running' }]);
  const stored = () => createCache(memoryStore(r.data)).readThread('thread-1');
  r.socket().receive({
    type: 'changes',
    watch,
    cursor: { run: 'run-b41e', seq: 11 },
    changes: [{ change: 'append', turn: '1', item: '1', text: ' more' }],
  });
  assert.equal(stored()?.cursor?.seq, 10, 'not on every piece of a reply');
  r.client.setForeground(false);
  assert.equal(stored()?.cursor?.seq, 11);
});

test('typed text survives a restart and goes with the pairing', async () => {
  const data = new Map<string, string>();
  const first = rig({ data });
  first.client.setDraft('thread-1', 'half a prompt');
  first.client.setDraft('new', 'an idea');
  first.client.setDraft('new', '');

  const second = rig({ data });
  assert.equal(second.client.draft('thread-1'), 'half a prompt');
  assert.equal(second.client.draft('new'), '');
  second.client.start();
  second.signIn();
  const done = second.client.unpair();
  second.socket().reply('unpair');
  await done;
  assert.equal(second.client.draft('thread-1'), '');
  assert.equal(data.size, 0, 'nothing of the computer is left');
});

test('the oldest drafts make room', () => {
  const store = memoryStore();
  const drafts = createDrafts(store);
  for (let i = 0; i <= DRAFT_LIMIT; i += 1) drafts.set(`t${i}`, 'x');
  assert.equal(drafts.get('t0'), '');
  assert.equal(drafts.get('t1'), 'x');
});

test('the time of the last contact is kept', () => {
  const data = new Map<string, string>();
  const r = rig({ data });
  r.client.start();
  r.signIn();
  assert.equal(r.client.getState().lastContact, null);
  r.live(20_000);
  r.socket().fail();
  const lost = r.clock.now();
  assert.equal(r.client.getState().lastContact, lost);
  r.clock.advance(60_000);
  assert.equal(r.client.getState().lastContact, lost, 'failed retries are no contact');
  assert.equal(rig({ data }).client.getState().lastContact, lost);
});

test('a failed reconnect after an hour away keeps the last reply time across restarts', () => {
  const r = rig();
  r.client.start();
  r.signIn();
  r.live(5_000);
  const heard = r.clock.now();
  r.clock.advance(1_750);
  r.client.setForeground(false);
  assert.equal(rig({ data: r.data }).client.getState().lastContact, heard);
  r.clock.sleep(3_600_000);
  r.client.setForeground(true);
  r.clock.advance(15_000);
  assert.equal(r.connection().phase, 'waiting');
  assert.equal(rig({ data: r.data }).client.getState().lastContact, heard);
  assert.equal(r.client.getState().lastContact, heard);
});

test('silence after a status update is not contact', () => {
  const r = rig();
  r.client.start();
  r.signIn();
  r.clock.advance(2_000);
  openWithSnapshot(r);
  const heard = r.clock.now();
  r.clock.advance(15_000);
  assert.equal(r.connection().phase, 'waiting');
  assert.equal(rig({ data: r.data }).client.getState().lastContact, heard);
});

test('the main list puts what needs the user first', () => {
  const thread = (id: string, fields: Partial<Thread>): Thread => ({
    id,
    space: 's',
    title: id,
    state: 'done',
    pinned: false,
    settled: false,
    archived: false,
    unread: false,
    needs_attention: false,
    active_ms: 0,
    ...fields,
  });
  const list = [
    thread('old', { active_ms: 1 }),
    thread('new', { active_ms: 2 }),
    thread('running', { state: 'running' }),
    thread('asking', { state: 'waiting', needs_attention: true }),
    thread('settled', { settled: true }),
    thread('archived', { archived: true, needs_attention: true }),
  ];
  assert.deepEqual(
    mainThreads(list).map((t) => t.id),
    ['asking', 'running', 'new', 'old'],
  );
  assert.equal(stateLabel({ state: 'preparing', step: 'Creating worktree…' }), 'Creating worktree…');
  assert.equal(stateLabel({ state: 'waiting' }), 'Waiting');
  assert.equal(newThreadSettings({ provider: 'claude', id: 'opus' }).permissions, 'manual');
});
