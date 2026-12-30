// A prompt keeps its text until its result is known, and is never sent twice
// by itself.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  editStart,
  finishStart,
  newThreadDraft,
  newThreadTarget,
  startDraftKey,
} from '../src/drafts.ts';
import { newThreadRows } from '../src/present.ts';
import { memoryStore } from '../src/storage.ts';
import { SETTINGS, openWithSnapshot, rig, type Rig, type Options } from './support.ts';

function connected(options: Options = {}) {
  const r = rig(options);
  r.client.start();
  r.signIn();
  return r;
}

const items = (r: Rig) =>
  r.client.getState().outbox.map((item) => [item.message.text, item.state]);
const send = (r: Rig, text = 'Add a toggle.') =>
  r.client.sendPrompt('thread-1', text, SETTINGS, SETTINGS)!;
const reconnect = (r: Rig) => {
  r.socket().fail();
  r.clock.advance(250);
  return r.signIn();
};
/** Every prompt message the app put on any socket. */
const prompts = (...rigs: Rig[]) =>
  rigs.flatMap((r) => r.sockets.flatMap((s) => s.sent)).filter((m) => m.op === 'send_prompt');
const outcome = (r: Rig, result: object) => r.socket().reply('outcome', { kind: 'outcome', result });

test('a disconnect leaves the result unknown until the computer says', () => {
  const r = connected();
  const id = send(r);
  assert.deepEqual(items(r), [['Add a toggle.', 'sending']]);
  r.socket().fail();
  assert.deepEqual(items(r), [['Add a toggle.', 'unknown']]);
  r.clock.advance(250);
  r.signIn();
  assert.equal(r.socket().last('outcome').of, id);
  outcome(r, { kind: 'started' });
  assert.deepEqual(items(r), [['Add a toggle.', 'started']]);
  assert.equal(prompts(r).length, 1);
});

test('send again reuses the id while the result is unknown', () => {
  const r = connected();
  send(r);
  reconnect(r);
  r.socket().refuse('outcome', 'outcome_unknown');
  assert.deepEqual(items(r), [['Add a toggle.', 'unknown']]);
  assert.equal(prompts(r).length, 1, 'never by itself');
  r.client.sendAgain(r.client.getState().outbox[0]!.id, {
    settings: { ...SETTINGS, effort: 'low' },
    seen: SETTINGS,
  });
  const [first, second] = prompts(r);
  assert.deepEqual(second, first, 'the very same message');
  assert.deepEqual(items(r), [['Add a toggle.', 'sending']]);
});

test('a refused prompt is sent again as a new one', () => {
  const r = connected();
  const id = send(r);
  r.socket().refuse('send_prompt', 'settings_changed');
  assert.deepEqual(items(r), [['Add a toggle.', 'not_sent']]);
  const settings = { ...SETTINGS, effort: 'low' };
  const again = r.client.sendAgain(id, { settings, seen: settings });
  assert.notEqual(again, id);
  assert.deepEqual(r.socket().last('send_prompt').seen, settings);
  assert.deepEqual(items(r), [['Add a toggle.', 'sending']]);
});

test('a queued prompt that the computer forgot was not sent', () => {
  const r = connected();
  const id = send(r);
  r.socket().reply('send_prompt', { kind: 'queued' });
  reconnect(r);
  // Globe restarted before the prompt ran.
  r.socket().refuse('outcome', 'outcome_unknown');
  assert.deepEqual(items(r), [['Add a toggle.', 'not_sent']]);
  assert.equal(r.client.sendAgain(id), id);
});

test('an item survives a restart of the app', () => {
  const data = new Map<string, string>();
  const before = connected({ data });
  const id = send(before);

  const after = rig({ data });
  assert.deepEqual(items(after), [['Add a toggle.', 'unknown']]);
  after.client.start();
  after.signIn();
  assert.equal(after.socket().last('outcome').of, id);
  outcome(after, { kind: 'queued' });
  assert.deepEqual(items(after), [['Add a toggle.', 'queued']]);
  assert.equal(prompts(before, after).length, 1);

  // Its turn is the proof, and then the text is let go.
  openWithSnapshot(after, 'thread-1', [
    { id: '2', prompt: 'Add a toggle.', prompt_id: id, state: 'running', items: [] },
  ]);
  assert.deepEqual(items(after), []);
});

test('a refusal that the computer remembers is reported after a reconnect', () => {
  const r = connected();
  send(r);
  reconnect(r);
  r.socket().reply('outcome', {
    kind: 'outcome',
    error: { code: 'busy', message: 'The thread is busy.' },
  });
  assert.equal(r.client.getState().outbox[0]?.error?.code, 'busy');
  assert.deepEqual(items(r), [['Add a toggle.', 'not_sent']]);
});

test('without a connection a prompt is not sent, and not later either', () => {
  const r = rig();
  r.client.start();
  const id = send(r);
  assert.deepEqual(items(r), [['Add a toggle.', 'not_sent']]);
  assert.equal(r.client.sendAgain(id), null);
  r.signIn();
  r.clock.advance(5_000);
  assert.equal(prompts(r).length, 0);
  assert.equal(r.client.sendAgain(id), id);
  assert.equal(prompts(r).length, 1);
});

test('text over the limit is kept and not sent', () => {
  const r = connected();
  send(r, 'é'.repeat(102_401));
  assert.equal(r.client.getState().outbox[0]?.error?.code, 'too_large');
  assert.equal(prompts(r).length, 0);
  send(r, 'é'.repeat(102_400));
  assert.equal(prompts(r).length, 1);
  assert.equal(send(r, '   '), null);
});

test('if the phone cannot save the text, it is not sent', () => {
  const store = memoryStore();
  const r = connected({
    dataStore: {
      ...store,
      set: () => {
        throw new Error('disk full');
      },
    },
  });
  assert.throws(() => send(r));
  assert.equal(prompts(r).length, 0);
});

test('a new thread knows its id once the computer replies', () => {
  const r = connected();
  r.client.startThread('space-1', 'Sketch a plane.', SETTINGS);
  r.socket().reply('start_thread', { kind: 'thread_started', thread: 'thread-4' });
  assert.equal(r.client.getState().outbox[0]?.thread, 'thread-4');
  assert.equal(r.client.getState().outbox[0]?.state, 'started');
});

const spaces = ['alpha', 'beta'].map((id) => ({
  id,
  name: id,
  symbol: 'star',
  colors: [],
  model: { provider: 'codex' },
}));

function failedStart(r: Rig) {
  const id = r.client.startThread('beta', 'Check the build', SETTINGS)!;
  r.socket().refuse('start_thread', 'busy');
  const [row] = newThreadRows(r.client.getState().outbox, true);
  assert.ok(row && row.actions.includes('edit'));
  const edit = editStart(r.client, row.id);
  assert.ok(edit);
  assert.equal(edit.replacing, id);
  return edit;
}

test('Edit restores the failed start’s space and model and keeps other drafts separate', () => {
  const r = connected();
  r.client.setDraft('new', 'A different project');
  const edit = failedStart(r);
  const { space, settings } = newThreadTarget(spaces, edit, 'manual');
  assert.equal(space?.id, 'beta');
  assert.deepEqual(settings, SETTINGS);
  assert.equal(newThreadDraft(r.client, edit.replacing), 'Check the build');
  r.client.setDraft(startDraftKey(edit.replacing), 'Check the tests');
  const restored = rig({ data: r.data });
  assert.equal(newThreadDraft(restored.client, edit.replacing), 'Check the tests');
  assert.equal(restored.client.draft('new'), 'A different project');
  assert.deepEqual(items(restored), [['Check the build', 'not_sent']]);
  assert.equal(r.socket().sent.filter((m) => m.op === 'start_thread').length, 1);
});

test('Send again uses the original start even after an edit was saved', () => {
  const r = connected();
  const { replacing } = failedStart(r);
  r.client.setDraft(startDraftKey(replacing), 'Changed text');
  const sent = finishStart(r.client, replacing, 'again');
  assert.ok(sent && sent !== replacing);
  assert.equal(r.socket().last('start_thread').text, 'Check the build');
  assert.equal(r.client.draft(startDraftKey(replacing)), '');
});

test('a removed space requires an explicit choice before starting the edited thread', () => {
  const edit = failedStart(connected());
  const remaining = spaces.slice(0, 1);
  const missing = newThreadTarget(remaining, edit, 'manual');
  assert.equal(missing.space, undefined);
  assert.equal(missing.settings, null);
  const chosen = newThreadTarget(remaining, { space: 'alpha' }, 'manual');
  assert.equal(chosen.space?.id, 'alpha');
  assert.deepEqual(chosen.settings?.model, { provider: 'codex' });
  assert.equal(newThreadTarget(remaining, undefined, 'manual').space?.id, 'alpha');
});

test('an edited start replaces the original only when the phone saves it', () => {
  const data = new Map<string, string>();
  const store = memoryStore(data);
  let full = false;
  const r = connected({
    dataStore: {
      ...store,
      set(key, value) {
        if (full) throw new Error('disk full');
        store.set(key, value);
      },
    },
  });
  const edit = failedStart(r);
  const start = () => r.client.startThread(edit.space, 'Run tests', edit.chosen, edit.replacing);
  full = true;
  assert.throws(start);
  assert.deepEqual(items(r), [['Check the build', 'not_sent']]);
  assert.deepEqual(items(rig({ data })), items(r));
  assert.equal(r.socket().last('start_thread').id, edit.replacing);
  full = false;
  assert.notEqual(start(), edit.replacing);
  assert.deepEqual(items(r), [['Run tests', 'sending']]);
  assert.deepEqual(items(rig({ data })), [['Run tests', 'unknown']]);
  assert.equal(r.socket().last('start_thread').space, 'beta');
  assert.deepEqual(r.socket().last('start_thread').settings, SETTINGS);
});

test('a new thread\'s first prompt survives a restart until a turn shows it', () => {
  const data = new Map<string, string>();
  const before = connected({ data });
  const id = before.client.startThread('space-1', 'Sketch a plane.', SETTINGS)!;
  before.socket().reply('start_thread', { kind: 'thread_started', thread: 'thread-4' });

  const after = rig({ data });
  assert.deepEqual(items(after), [['Sketch a plane.', 'started']]);
  after.client.start();
  after.signIn();
  openWithSnapshot(after, 'thread-4', [
    { id: '1', prompt: 'Sketch a plane.', prompt_id: id, state: 'running', items: [] },
  ]);
  assert.deepEqual(items(after), []);
});

test('the user can throw an item away', () => {
  const r = connected();
  r.client.discard(send(r));
  assert.deepEqual(items(r), []);
});

test('unpairing removes the key, the cache and every kept prompt', async () => {
  const r = connected();
  openWithSnapshot(r);
  send(r);
  const done = r.client.unpair();
  r.socket().reply('unpair');
  assert.deepEqual(await done, { confirmed: true });
  assert.equal(r.secrets.size + r.data.size, 0);
  assert.equal(r.socket().closed, true);
});

test('unpairing without a connection still forgets, and says so', async () => {
  const r = rig();
  r.client.start();
  assert.deepEqual(await r.client.unpair(), { confirmed: false });
  assert.equal(r.secrets.size + r.data.size, 0);
  assert.equal(r.connection().phase, 'stopped');
});

test('a prompt the computer cannot vouch for keeps its id', () => {
  const r = connected();
  const id = send(r);
  // Globe saved the id, then crashed before the agent confirmed the prompt.
  reconnect(r);
  const error = { code: 'outcome_unknown', message: "Globe can't tell." };
  r.socket().reply('outcome', { kind: 'outcome', error });
  assert.deepEqual(items(r), [['Add a toggle.', 'unknown']]);
  assert.equal(r.client.sendAgain(id), id);
  // The same id gets the same answer.
  r.socket().refuse('send_prompt', 'outcome_unknown');
  assert.deepEqual(items(r), [['Add a toggle.', 'unknown']]);
});

test('a late answer about an item does not undo sending it again', () => {
  const r = connected();
  const id = send(r);
  reconnect(r);
  r.client.sendAgain(id);
  r.socket().refuse('outcome', 'outcome_unknown');
  assert.deepEqual(items(r), [['Add a toggle.', 'sending']]);
});
