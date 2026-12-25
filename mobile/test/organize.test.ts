// Organizing a thread from the phone: what is offered, and that a prompt which
// is taken back into the composer is never lost.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { Reply } from '../src/connection.ts';
import type { ThreadView } from '../src/client.ts';
import { offers, organizeNotice, queueRows, threadActs, cleanTitle } from '../src/present-organize.ts';
import type { Thread } from '../src/protocol.ts';
import { memoryStore } from '../src/storage.ts';
import {
  HELLO,
  SETTINGS,
  STATUS,
  openWithSnapshot,
  rig,
  settle,
  type Json,
  type Options,
  type Rig,
} from './support.ts';

const PAUSED = {
  ...STATUS,
  state: 'stopped',
  queue: {
    paused: true,
    prompts: [
      { entry: 'entry-1', text: 'Then update the docs.' },
      { entry: 'entry-2', text: 'And tidy the changelog.' },
    ],
  },
};

function signIn(r: Rig, features = ['organize']) {
  r.socket().receive({ ...HELLO, features });
  r.socket().reply('sign_in');
}

/** A phone that looks at a thread with a paused queue. */
function paused(options: Options = {}) {
  const r = rig(options);
  r.client.start();
  signIn(r);
  const { watch } = openWithSnapshot(r);
  r.socket().receive({ type: 'status', watch, status: PAUSED });
  return { ...r, watch };
}

const texts = (r: { client: Rig['client'] }) =>
  r.client.returned('thread-1').map((one) => one.text);
const take = (r: Rig) => r.client.takeBack('thread-1', 'entry-1', 'Then update the docs.');

test('a computer that does not offer it is never asked for it', () => {
  const r = rig();
  r.client.start();
  signIn(r, []);
  openWithSnapshot(r);
  const [old] = r.client.getState().computers;
  assert.equal(offers(old, 'organize'), false);
  assert.equal(offers(undefined, 'organize'), false);

  const newer = rig();
  newer.client.start();
  signIn(newer, ['organize', 'something-new']);
  assert.equal(offers(newer.client.getState().computers[0], 'organize'), true);
});

test('a prompt comes back once the computer has let go of it', async () => {
  const r = paused();
  const reply = take(r);
  assert.deepEqual(r.socket().last('remove_queued').entry, 'entry-1');
  assert.deepEqual(texts(r), [], 'it still waits there');
  r.socket().reply('remove_queued');
  assert.equal((await reply).kind, 'result');
  const [back] = r.client.returned('thread-1');
  assert.equal(back!.text, 'Then update the docs.');
  r.client.received('thread-1', back!.id);
  assert.deepEqual(texts(r), []);
});

test('a prompt that has left the queue does not come back', async () => {
  for (const code of ['not_found', 'busy']) {
    const r = paused();
    const reply = take(r);
    r.socket().refuse('remove_queued', code);
    assert.equal((await reply).kind, 'error');
    assert.deepEqual(texts(r), []);
  }
});

test('a lost reply is asked for, also after the app was killed', async () => {
  const answers: [Json, string[]][] = [
    [{ result: { kind: 'outcome', result: { kind: 'done' } } }, ['Then update the docs.']],
    [{ result: { kind: 'outcome', error: { code: 'not_found', message: 'Gone.' } } }, []],
    // Nobody can tell, and the text twice is better than the text lost.
    [{ error: { code: 'outcome_unknown', message: '?' } }, ['Then update the docs.']],
  ];
  for (const killed of [false, true]) {
    for (const [answer, expected] of answers) {
      const first = paused();
      const reply = take(first);
      const { id } = first.socket().last('remove_queued');
      first.socket().fail();
      assert.equal((await reply).kind, 'lost');
      assert.deepEqual(texts(first), []);
      let r: Rig = first;
      if (killed) {
        r = rig({ secrets: first.secrets, data: first.data });
        r.client.start();
      } else {
        first.clock.advance(250);
      }
      signIn(r);
      const asked = r.socket().last('outcome');
      assert.equal(asked.of, id);
      r.socket().receive({ type: 'reply', id: asked.id, ...answer });
      assert.deepEqual(texts(r), expected);
      // What came back stays until the composer has it.
      const later = rig({ secrets: r.secrets, data: r.data });
      assert.deepEqual(texts(later), expected);
    }
  }
});

test('nothing is asked for while the text can not be saved', async () => {
  const data = new Map<string, string>();
  const store = memoryStore(data);
  const r = paused({
    dataStore: {
      ...store,
      set(key, value) {
        if (key === 'taken.v1') throw new Error('full');
        store.set(key, value);
      },
    },
  });
  await assert.rejects(take(r));
  assert.ok(!r.socket().sent.some((message) => message.op === 'remove_queued'));
});

test('offline, a prompt stays where it is', async () => {
  const r = paused();
  r.socket().fail();
  assert.equal((await take(r)).kind, 'not_sent');
  assert.deepEqual(texts(r), []);
});

test('the phone forgets its own prompt when it takes it out', async () => {
  for (const back of [false, true]) {
    const r = paused();
    const id = r.client.sendPrompt('thread-1', 'Mine.', SETTINGS, SETTINGS)!;
    r.socket().reply('send_prompt', { kind: 'queued' });
    const queue = { paused: true, prompts: [{ id, entry: 'entry-3', text: 'Mine.' }] };
    r.socket().receive({ type: 'status', watch: r.watch, status: { ...PAUSED, queue } });
    assert.equal(r.client.getState().outbox.length, 1);
    const reply = back
      ? r.client.takeBack('thread-1', 'entry-3', 'Mine.')
      : r.client.organize('thread-1', { op: 'remove_queued', entry: 'entry-3' });
    r.socket().reply('remove_queued');
    await reply;
    assert.deepEqual(r.client.getState().outbox, []);
    assert.deepEqual(texts(r), back ? ['Mine.'] : []);
  }
});

test('unpairing forgets what was on its way back', async () => {
  const r = paused();
  void take(r);
  r.socket().reply('remove_queued');
  assert.equal(texts(r).length, 1);
  void r.client.unpair();
  r.socket().reply('unpair');
  await settle();
  assert.equal(r.data.size, 0);
});

const thread = (extra: Partial<Thread> = {}): Thread => ({
  id: 'thread-1',
  space: 'space-1',
  title: 'Find the theme',
  state: 'done',
  pinned: false,
  settled: false,
  archived: false,
  unread: false,
  needs_attention: false,
  active_ms: 1,
  ...extra,
});

test('the menu has what the computer would do, and waits for the agent', () => {
  const menu = (extra: Partial<Thread>, state: Thread['state'] = 'done') =>
    threadActs(thread(extra), state).map(({ label, busy }) => (busy ? `(${label})` : label));
  assert.deepEqual(menu({}), ['Pin', 'Rename…', 'Settle', 'Archive']);
  assert.deepEqual(menu({ pinned: true }, 'running'), ['Unpin', 'Rename…', '(Settle)', '(Archive)']);
  assert.deepEqual(menu({ settled: true }), ['Reopen', 'Rename…', 'Archive']);
  assert.deepEqual(menu({ archived: true, settled: true }), ['Restore']);
});

test('a waiting prompt can be acted on only while the thread is up to date', () => {
  const view = { live: true, status: PAUSED } as unknown as ThreadView;
  const actions = (seen: ThreadView, connected: boolean, acting: string | null = null) =>
    queueRows(seen, connected, acting).map((row) => [row.id, row.actions.length]);
  assert.deepEqual(actions(view, true), [['entry-1', 2], ['entry-2', 2]]);
  assert.deepEqual(actions(view, true, 'entry-1'), [['entry-1', 0], ['entry-2', 2]]);
  assert.deepEqual(actions(view, false), [['entry-1', 0], ['entry-2', 0]]);
  assert.deepEqual(actions({ ...view, live: false }, true), [['entry-1', 0], ['entry-2', 0]]);
});

test('says why a change did not count', () => {
  const refused = (code: string): Reply => ({ kind: 'error', error: { code, message: 'No.' } });
  assert.equal(organizeNotice({ kind: 'result', result: { kind: 'done' } }, 'rename'), null);
  assert.match(organizeNotice(refused('not_found'), 'resume_queue')!, /queue has changed/);
  assert.match(organizeNotice(refused('not_found'), 'take_back')!, /no longer waiting/);
  assert.match(organizeNotice(refused('settings_changed'), 'resume_queue')!, /send it again/);
  assert.match(organizeNotice(refused('busy'), 'set_archived')!, /No\.$/);
  assert.match(organizeNotice({ kind: 'lost' }, 'take_back')!, /comes back here/);
  assert.match(organizeNotice({ kind: 'not_sent' }, 'rename')!, /offline/);
});

test('a title is one line', () => {
  assert.equal(cleanTitle('  Find\n the\ttheme '), 'Find  the theme');
});
