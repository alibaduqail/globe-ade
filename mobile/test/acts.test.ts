// An answer and a Stop, from the tap to what the user is told.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createThreadDraft } from '../src/drafts.ts';
import { lostNotice, replyNotice } from '../src/present.ts';
import { STATUS, openWithSnapshot, rig, type Rig } from './support.ts';

const REQUEST = {
  id: 'request-1',
  deny_text: 'sent',
  kind: 'permission',
  tool: 'Bash',
  input: { command: 'ls' },
};
const WAITING = { ...STATUS, state: 'waiting', requests: [REQUEST] };
const allow = { kind: 'allow' } as const;

/** A phone that shows a thread with an open request. */
function asked() {
  const r = rig();
  r.client.start();
  r.signIn();
  const { watch } = openWithSnapshot(r);
  r.socket().receive({ type: 'status', watch, status: WAITING });
  return r;
}

const view = (r: Rig) => r.client.getState().open['thread-1']!;
const answers = (r: Rig) =>
  r.sockets.flatMap((socket) => socket.sent).filter((message) => message.op === 'answer');

function reconnect(r: Rig) {
  r.clock.advance(1_000);
  return r.signIn();
}

for (const { outcome, edits, expected } of [
  { outcome: 'success', edits: [], expected: '' },
  { outcome: 'success', edits: ['Next prompt'], expected: 'Next prompt' },
  { outcome: 'success', edits: ['', 'Wait'], expected: 'Wait' },
  { outcome: 'refused', edits: [], expected: 'Wait' },
  { outcome: 'refused', edits: ['Next prompt'], expected: 'Next prompt' },
  { outcome: 'reconnect', edits: [], expected: '' },
  { outcome: 'reconnect', edits: ['Next prompt'], expected: 'Next prompt' },
]) {
  const change = edits.length === 0 ? 'no edits' : edits.length === 1 ? 'new text' : 'retyped text';
  test(`a denial clears only the sent draft (${outcome}, ${change})`, async () => {
    const r = asked();
    const draft = createThreadDraft(r.client, 'thread-1');
    draft.write('Wait');
    const sent = draft.answer(REQUEST.id, { kind: 'deny', message: 'Wai' });
    assert.equal(r.socket().last('answer').answer.message, 'Wait');
    if (outcome === 'reconnect') r.socket().fail();
    for (const edit of edits) draft.write(edit);
    if (outcome === 'reconnect') {
      reconnect(r).reply('outcome', { kind: 'outcome', result: { kind: 'done' } });
    } else if (outcome === 'refused') r.socket().refuse('answer', 'busy');
    else r.socket().reply('answer');
    await sent;
    assert.equal(answers(r).length, 1);
    assert.equal(draft.read(), expected);
    assert.equal(rig({ data: r.data }).client.draft('thread-1'), expected);
  });
}

test('a denial from a closed screen cannot erase the reopened thread’s draft', async () => {
  const r = asked();
  const first = createThreadDraft(r.client, 'thread-1');
  const close = first.subscribe(() => {});
  first.write('Wait');
  const sent = first.answer(REQUEST.id, { kind: 'deny', message: 'Wait' });
  close();
  const second = createThreadDraft(r.client, 'thread-1');
  second.write('New prompt');
  r.socket().reply('answer');
  await sent;
  assert.equal(r.client.draft('thread-1'), 'New prompt');
});

test('an offline denial leaves its reason in the field and on the phone', async () => {
  const r = asked();
  const draft = createThreadDraft(r.client, 'thread-1');
  draft.write('Wait');
  r.socket().fail();
  const reply = await draft.answer(REQUEST.id, { kind: 'deny', message: 'Wait' });
  assert.equal(reply?.kind, 'not_sent');
  assert.equal(draft.read(), 'Wait');
  assert.equal(r.client.draft('thread-1'), 'Wait');
  assert.equal(answers(r).length, 0);
});

test('a second tap sends nothing while the first is on its way', async () => {
  const r = asked();
  const first = r.client.answer('thread-1', 'request-1', allow);
  assert.equal(r.client.getState().acts.length, 1);
  assert.equal(r.client.answer('thread-1', 'request-1', allow), null);
  assert.equal(r.client.answer('thread-1', 'request-1', { kind: 'deny' }), null);
  assert.equal(answers(r).length, 1);
  r.socket().reply('answer');
  assert.equal(replyNotice((await first)!, 'answer'), null);
  assert.deepEqual(r.client.getState().acts, []);
  // The status that says so comes later, and until then there is nothing to tap.
  assert.deepEqual(view(r).status?.requests, []);
});

test('a refused answer can be given again', async () => {
  const r = asked();
  const first = r.client.answer('thread-1', 'request-1', allow);
  r.socket().refuse('answer', 'busy');
  assert.equal((await first)?.kind, 'error');
  assert.equal(view(r).status?.requests.length, 1);
  assert.notEqual(r.client.answer('thread-1', 'request-1', allow), null);
});

test('an answer whose reply was lost is asked for, and the user hears that it arrived', async () => {
  const r = asked();
  const sent = r.client.answer('thread-1', 'request-1', allow);
  const { id } = r.socket().last('answer');
  r.socket().fail();
  const [act] = r.client.getState().acts;
  assert.equal(act?.lost, true);
  assert.match(lostNotice(act), /will check whether your answer arrived/);

  // A second drop before the outcome changes nothing.
  reconnect(r);
  assert.equal(r.socket().last('outcome').of, id);
  r.socket().fail();
  reconnect(r);
  assert.deepEqual(
    r.socket().sent.map((message) => message.op),
    ['sign_in', 'outcome', 'watch_thread'],
  );
  r.socket().reply('outcome', { kind: 'outcome', result: { kind: 'done' } });
  assert.equal(replyNotice((await sent)!, 'answer'), 'Your answer arrived.');
  assert.deepEqual(r.client.getState().acts, []);
  assert.deepEqual(view(r).status?.requests, []);
  assert.equal(answers(r).length, 1, 'it is never sent again by itself');
});

test('an answer that never arrived can be given again', async () => {
  const r = asked();
  const sent = r.client.answer('thread-1', 'request-1', allow);
  r.socket().fail();
  reconnect(r);
  r.socket().refuse('outcome', 'outcome_unknown');
  assert.equal(replyNotice((await sent)!, 'answer'), 'Your answer didn’t arrive. Answer again.');
  assert.equal(view(r).status?.requests.length, 1);
  assert.notEqual(r.client.answer('thread-1', 'request-1', allow), null);
});

test('a lost Stop is asked for too', async () => {
  const r = asked();
  const sent = r.client.stopTurn('thread-1', '2');
  assert.equal(r.client.stopTurn('thread-1', '2'), null);
  r.socket().fail();
  assert.match(lostNotice(r.client.getState().acts[0]!), /whether the turn was stopped/);
  reconnect(r);
  r.socket().reply('outcome', { kind: 'outcome', result: { kind: 'done' } });
  assert.equal(replyNotice((await sent)!, 'stop'), 'The turn was stopped.');
});

test('an answer without a connection is not kept for later', async () => {
  const r = asked();
  r.socket().fail();
  const sent = await r.client.answer('thread-1', 'request-1', allow);
  assert.equal(replyNotice(sent!, 'answer'), 'Your answer didn’t count. You’re offline.');
  assert.deepEqual(r.client.getState().acts, []);
});

test('forgetting the computer forgets what was on its way', async () => {
  const r = asked();
  const sent = r.client.answer('thread-1', 'request-1', allow);
  r.socket().receive({ type: 'error', error: { code: 'device_removed', message: 'Removed.' } });
  assert.equal((await sent)?.kind, 'lost');
  assert.deepEqual(r.client.getState().acts, []);
});

test('a request can be answered before the transcript is in', () => {
  const r = rig();
  r.client.start();
  r.client.openThread('thread-1');
  r.signIn();
  const watch = r.socket().last('watch_thread').id;
  r.socket().reply('watch_thread');
  assert.equal(view(r).statusLive, false);
  r.socket().receive({ type: 'early_status', watch, status: WAITING });
  assert.equal(view(r).status?.requests[0]?.id, 'request-1');
  assert.equal(view(r).statusLive, true);
  assert.equal(view(r).live, false, 'or the thread would count as read before it is shown');
  assert.notEqual(r.client.answer('thread-1', 'request-1', allow), null);
  r.socket().fail();
  assert.equal(view(r).statusLive, false);
});
