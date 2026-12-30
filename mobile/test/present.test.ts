// Order, labels and buttons, without a screen.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { ThreadView } from '../src/client.ts';
import type { OutboxItem } from '../src/outbox.ts';
import type { Permissions, Thread, ThreadState, Turn } from '../src/protocol.ts';
import {
  ago,
  canTryNow,
  comingLabel,
  denyLabel,
  denyText,
  effortName,
  inputFields,
  modelName,
  newThreadRows,
  nextStep,
  otherQueued,
  permissionNotes,
  promptRows,
  replyNotice,
  requestTitle,
  runningTurn,
  sawEnd,
  sections,
  spaceColors,
  stillFollowing,
  visible,
  withModel,
} from '../src/present.ts';
import { STATUS, SETTINGS } from './support.ts';

const thread = (id: string, state: ThreadState, extra: Partial<Thread> = {}): Thread => ({
  id,
  space: 'space-1',
  title: id,
  state,
  pinned: false,
  settled: false,
  archived: false,
  unread: false,
  needs_attention: false,
  active_ms: 0,
  ...extra,
});

test('threads are grouped: needs you, running, then the latest', () => {
  const list = [
    thread('old', 'done', { active_ms: 1 }),
    thread('new', 'failed', { active_ms: 3 }),
    thread('busy', 'running'),
    thread('asks', 'waiting', { needs_attention: true }),
    thread('elsewhere', 'done', { space: 'space-2' }),
    thread('settled', 'done', { settled: true }),
    thread('archived', 'running', { archived: true }),
  ];
  const shown = (space: string | null) =>
    sections(list, space).map((s) => [s.title, s.data.map((t) => t.id)]);
  assert.deepEqual(shown(null), [
    ['Needs you', ['asks']],
    ['Running', ['busy']],
    ['Recent', ['new', 'old', 'elsewhere']],
    ['Settled', ['settled']],
  ]);
  assert.deepEqual(shown('space-2'), [['Recent', ['elsewhere']]]);
  assert.deepEqual(shown('space-3'), []);
});

test('a search looks at titles and branches, in any case', () => {
  const list = [
    thread('Chart the TIDES', 'done'),
    thread('other', 'done', { branch: 'globe/tides' }),
    thread('neither', 'done'),
  ];
  const found = (find: string) => sections(list, null, find).flatMap((s) => s.data.map((t) => t.id));
  assert.deepEqual(found(' tides '), ['Chart the TIDES', 'other']);
  assert.deepEqual(found(''), ['Chart the TIDES', 'other', 'neither']);
  assert.deepEqual(found('nothing'), []);
});

test('attention takes priority over running, even with a space and branch search', () => {
  const list = [
    thread('ask', 'waiting', { needs_attention: true, branch: 'fix/ui' }),
    thread('busy', 'running', { branch: 'fix/ui' }),
    thread('other', 'running', { branch: 'fix/ui', space: 'space-2' }),
    thread('done', 'done'),
  ];
  assert.deepEqual(sections(list, 'space-1', 'ui', 'Needs you'), [
    { title: 'Needs you', data: [list[0]] },
  ]);
  assert.deepEqual(sections(list, 'space-1', 'ui', 'Running'), [
    { title: 'Running', data: [list[1]] },
  ]);
  assert.deepEqual(sections(list, null, 'busy', 'Needs you'), []);
});

test('unread and pinned filters respect space, search and settled groups', () => {
  const list = [
    thread('busy', 'running', { pinned: true, branch: 'fix/search' }),
    thread('Search results', 'done', { unread: true, settled: true }),
    thread('both', 'waiting', { unread: true, pinned: true, needs_attention: true }),
    thread('elsewhere', 'done', { space: 'space-2', unread: true, pinned: true }),
    thread('hidden', 'done', { archived: true, unread: true, pinned: true }),
  ];
  const shown = (filter: 'Unread' | 'Pinned', find = '') =>
    sections(list, 'space-1', find, filter).map((s) => [s.title, s.data.map((t) => t.id)]);
  assert.deepEqual(shown('Unread'), [['Needs you', ['both']], ['Settled', ['Search results']]]);
  assert.deepEqual(shown('Pinned'), [['Needs you', ['both']], ['Running', ['busy']]]);
  assert.deepEqual(shown('Pinned', 'Search'), [['Running', ['busy']]]);
  assert.deepEqual(shown('Unread', 'fix'), []);
  assert.deepEqual(sections(list, null, '', 'Unread')[1]?.data.map((t) => t.id), ['elsewhere']);
});

test('a row says how long ago in a few letters', () => {
  const minute = 60_000;
  const now = 1_798_000_000_000;
  assert.equal(ago(now - 20_000, now), 'now');
  assert.equal(ago(now - 59 * minute, now), '59m');
  assert.equal(ago(now - 60 * minute, now), '1h');
  assert.equal(ago(now - 47 * 60 * minute, now), '1d');
  // The computer's clock may be ahead, and zero means it doesn't know.
  assert.equal(ago(now + minute, now), 'now');
  assert.equal(ago(0, now), '');
});

const prompt = (
  state: OutboxItem['state'],
  id = 'p-1',
  extra: Partial<OutboxItem> = {},
): OutboxItem => ({
  id,
  state,
  message: {
    op: 'send_prompt',
    thread: 'thread-1',
    text: 'Then update the docs.',
    settings: SETTINGS,
    seen: SETTINGS,
  },
  ...extra,
});

const view = (queued: string[], turns: Turn[] = [], extra: Partial<ThreadView> = {}) =>
  ({
    turns,
    earlier: false,
    cursor: null,
    status: {
      ...STATUS,
      queue: { paused: false, prompts: queued.map((id) => ({ id, text: 'x' })) },
    },
    live: true,
    error: null,
    ...extra,
  }) as ThreadView;

const only = (items: OutboxItem[], seen: ThreadView | undefined, connected = true) =>
  promptRows(items, 'thread-1', seen, connected).map((r) => [r.label, r.actions]);

test('a queued prompt that is neither waiting nor run was removed on the computer', () => {
  const items = [prompt('queued')];
  assert.deepEqual(only(items, view(['p-1'])), [['Queued', []]]);
  assert.deepEqual(only(items, view([])), [
    ['Removed from the queue on your computer', ['edit', 'discard']],
  ]);
  // While what is shown may be old, nothing is claimed.
  assert.deepEqual(only(items, view([], [], { live: false })), [['Queued', []]]);
  assert.deepEqual(only(items, undefined), [['Queued', []]]);
  const ran: Turn = { id: '3', prompt_id: 'p-1', state: 'running', items: [] };
  assert.deepEqual(only(items, view([], [ran])), []);
});

test('each prompt on its way says where it is and what can be done', () => {
  assert.deepEqual(only([prompt('sending')], undefined), [['Sending…', []]]);
  assert.deepEqual(only([prompt('not_sent')], undefined), [
    ['Not sent', ['again', 'edit', 'discard']],
  ]);
  assert.deepEqual(only([prompt('unknown')], undefined), [
    ['Unknown: it may have arrived', ['again', 'edit', 'discard']],
  ]);
  // Nothing can be sent while offline, so nothing offers to.
  assert.deepEqual(only([prompt('unknown')], undefined, false), [
    ['Unknown: it may have arrived', ['discard']],
  ]);
  assert.deepEqual(promptRows([prompt('sending')], 'thread-2', undefined, true), []);
});

test('a new thread keeps its first prompt until a turn shows it', () => {
  const started: OutboxItem = {
    id: 'p-1',
    state: 'started',
    thread: 'thread-1',
    message: { op: 'start_thread', space: 'space-1', text: 'Sketch a plane.', settings: SETTINGS },
  };
  const at = (state: ThreadState) => view([], [], { status: { ...STATUS, state } });
  assert.deepEqual(only([started], undefined), [['Starting…', []]]);
  assert.deepEqual(only([started], at('preparing')), [['Starting…', []]]);
  // The computer made the thread and then couldn't ready its folder.
  assert.deepEqual(only([started], at('error')), [['Not sent', ['edit', 'discard']]]);
  const ran: Turn = { id: '1', prompt_id: 'p-1', state: 'running', items: [] };
  assert.deepEqual(only([started], view([], [ran])), []);
  assert.deepEqual(promptRows([started], 'thread-2', at('error'), true), []);
});

test('a new thread stays listed until it starts', () => {
  const start = (state: OutboxItem['state']): OutboxItem => ({
    id: state,
    state,
    message: { op: 'start_thread', space: 'space-1', text: state, settings: SETTINGS },
  });
  const items = [start('sending'), start('not_sent'), start('started'), prompt('unknown')];
  assert.deepEqual(
    newThreadRows(items, true).map((r) => r.id),
    ['sending', 'not_sent'],
  );
});

test('the queue shows other prompts once', () => {
  assert.deepEqual(
    otherQueued([prompt('queued')], view(['p-1', 'p-2'])).map((p) => p.id),
    ['p-2'],
  );
});

test('a denial takes only text written while its request was shown', () => {
  assert.equal(denyText('Run less.', 'request-1', 'request-1'), 'Run less.');
  assert.equal(denyText('Run less.', 'request-1', 'request-2'), undefined);
  assert.equal(denyText('  ', 'request-1', 'request-1'), undefined);
  assert.equal(denyText('half a prompt', null, 'request-1'), undefined);
  assert.equal(denyLabel('sent', undefined), 'Deny');
  assert.equal(denyLabel('sent', 'x'), 'Deny and send');
  assert.equal(denyLabel('queued', 'x'), 'Deny and queue');
});

test('a request shows its whole input, with hidden characters written out', () => {
  assert.deepEqual(inputFields({ command: 'ls -la\n  rm x', timeout: 5 }), [
    { name: 'command', value: 'ls -la\n  rm x' },
    { name: 'timeout', value: '5' },
  ]);
  assert.deepEqual(inputFields('plain'), [{ name: null, value: 'plain' }]);
  assert.deepEqual(inputFields({}), [{ name: null, value: '{}' }]);
  const long = 'x'.repeat(100_000);
  assert.equal(inputFields({ command: long })[0]!.value, long);
  assert.equal(visible('a\u202eb\u200bc\r'), 'a⟨U+202E⟩b⟨U+200B⟩c⟨U+000D⟩');
  assert.equal(visible('no\u00a0break\u{e0041}'), 'no⟨U+00A0⟩break⟨U+E0041⟩');
  assert.equal(visible('héllo 🌍\tok\n'), 'héllo 🌍\tok\n');
  assert.equal(inputFields({ n: { deep: '\u2066' } })[0]!.value, '{\n  "deep": "⟨U+2066⟩"\n}');
});

test('an answer that did not count says so', () => {
  const error = (code: string) => ({ kind: 'error' as const, error: { code, message: 'Why.' } });
  assert.equal(replyNotice({ kind: 'result', result: { kind: 'done' } }, 'answer'), null);
  assert.match(replyNotice(error('request_closed'), 'answer')!, /didn’t count.*already answered/);
  assert.match(replyNotice(error('busy'), 'answer')!, /didn’t count\. Why\./);
  assert.match(replyNotice({ kind: 'lost' }, 'answer')!, /may not have arrived/);
  assert.match(replyNotice({ kind: 'not_sent' }, 'answer')!, /offline/);
  // A turn that had ended needs no message.
  assert.equal(replyNotice(error('turn_ended'), 'stop'), null);
});

test('a request is named the same way on screen and aloud', () => {
  const base = { id: 'r', deny_text: 'sent' } as const;
  const permission = { ...base, kind: 'permission', tool: 'Ba\u202esh', input: {} } as const;
  assert.equal(requestTitle(permission, 'Claude'), 'Allow Claude to use Ba⟨U+202E⟩sh?');
  assert.equal(requestTitle({ ...base, kind: 'question', questions: [] }, 'Codex'), 'Codex asks');
});

test('a thread that is not there yet says what it waits for', () => {
  assert.equal(comingLabel('connecting'), 'Connecting…');
  assert.equal(comingLabel('connected'), 'Catching up…');
  assert.equal(comingLabel('waiting'), null);
  // An attempt gets a moment before the user is offered another.
  assert.equal(canTryNow('connecting', false), false);
  assert.equal(canTryNow('connecting', true), true);
  assert.equal(canTryNow('waiting', false), true);
  assert.equal(canTryNow('connected', true), false);
});

test('Stop names the turn that runs', () => {
  const turn = (id: string, state: Turn['state']) => ({ id, state, items: [] }) as Turn;
  assert.equal(runningTurn([turn('1', 'completed'), turn('2', 'running')])?.id, '2');
  assert.equal(runningTurn([turn('1', 'stopping'), turn('2', 'queued')])?.id, '1');
  assert.equal(runningTurn([turn('1', 'completed')]), null);
});

test('a followed list is let go by the user, not by rows that grow', () => {
  const end = { y: 500, content: 1000, height: 500 };
  // The reply grows, the keyboard comes up, the phone's own scroll catches up.
  assert.equal(stillFollowing(true, end, { ...end, content: 1300 }), true);
  assert.equal(stillFollowing(true, end, { ...end, height: 200 }), true);
  assert.equal(stillFollowing(true, { ...end, y: 100 }, { ...end, y: 300 }), true);
  // VoiceOver or the status bar moves it up.
  assert.equal(stillFollowing(true, end, { ...end, y: 100 }), false);
});

test('a list that was let go follows again only from its end', () => {
  const up = { y: 100, content: 1000, height: 500 };
  assert.equal(stillFollowing(false, up, { ...up, y: 300 }), false);
  assert.equal(stillFollowing(false, up, { ...up, y: 500 }), true);
  // Flung up from the end, and still within reach of it.
  assert.equal(stillFollowing(false, { ...up, y: 500 }, { ...up, y: 480 }), false);
});

test('the end counts as seen only when someone can be looking', () => {
  const at = { focused: true, active: true, atEnd: true, live: true, unread: true };
  assert.equal(sawEnd(at), true);
  for (const missing of Object.keys(at)) {
    assert.equal(sawEnd({ ...at, [missing]: false }), false, missing);
  }
});

test('models are named, never called default', () => {
  const groups = [
    {
      name: 'Claude',
      state: 'ready' as const,
      models: [
        {
          model: { provider: 'claude', id: 'opus' },
          name: 'Opus',
          efforts: ['low', 'high'],
          effort_if_unset: 'high',
          older: false,
        },
        { model: { provider: 'claude', id: 'haiku' }, name: 'Haiku', efforts: [], older: false },
      ],
    },
  ];
  assert.equal(modelName(groups, { provider: 'claude', id: 'opus' }), 'Opus');
  assert.equal(modelName([], { provider: 'claude', id: 'opus' }), 'opus');
  assert.equal(modelName([], { provider: 'codex' }), 'Codex');
  const opus = { model: { provider: 'claude', id: 'opus' }, permissions: 'manual' as const };
  assert.equal(effortName(groups, opus), 'High');
  assert.equal(effortName(groups, { ...opus, effort: 'low' }), 'Low');
  const haiku = { provider: 'claude', id: 'haiku' };
  assert.equal(effortName(groups, { ...opus, model: haiku }), null);
  assert.deepEqual(withModel(groups, { ...opus, effort: 'low' }, haiku), {
    model: haiku,
    permissions: 'manual',
  });
});

test('space colors are checked before they style anything', () => {
  assert.deepEqual(spaceColors(['#ffaf8c', '#bba6ff']), {
    top: '#ffaf8c',
    bottom: '#bba6ff',
  });
  assert.equal(spaceColors(['url(x)', '']).top, '#ffaf8c');
  assert.equal(spaceColors(undefined).bottom, '#bba6ff');
});

test('the next step never says again what the refusal says', () => {
  // What the computer and the app say, with their codes.
  const refusals = [
    ['bad_code', 'That pairing code didn\'t work. Show a new code on your computer.'],
    ['too_many_attempts', 'Too many tries. Wait, then show a new code.'],
    ['too_many_connections', 'Too many devices are connected. Close one and try again.'],
    ['device_removed', 'This phone is no longer paired. Pair it again.'],
    ['version_mismatch', 'Update Globe on your computer.', 'computer'],
    ['version_mismatch', 'Update the Globe app on your phone.', 'app'],
    ['pair_lost', 'The connection was lost while pairing. Show a new code on your computer.'],
    ['wrong_host', 'A different computer answered at this address. Pair again.'],
    ['could_not_save', 'The phone couldn\'t save its key. Show a new code and pair again.'],
    ['unreachable', 'Couldn\'t reach your computer.'],
  ] as const;
  const words = (text: string) => text.toLowerCase().match(/[a-z']+/g) ?? [];
  for (const [code, message, update] of refusals) {
    const said = words(message).join(' ');
    const next = words(nextStep({ code, message, ...(update ? { update } : {}) }));
    for (let i = 0; i + 3 <= next.length; i++) {
      const phrase = next.slice(i, i + 3).join(' ');
      assert.ok(!said.includes(phrase), `${code} repeats "${phrase}"`);
    }
  }
});

test('a desktop permission change during a reply names both modes and never disguises bypass', () => {
  const settings = { ...SETTINGS, permissions: 'manual' as const };
  const status = {
    settings, desktop_mode: 'edits', running_permissions: 'manual', running_desktop_mode: 'plan',
  } as const;
  assert.deepEqual(permissionNotes(status), [
    { text: 'This reply: Plan first', bypass: false },
    { text: 'Next: Allow edits', bypass: false },
  ]);
  assert.deepEqual(permissionNotes({ ...status, running_permissions: 'bypass' })[0], {
    text: 'This reply: Bypass permissions', bypass: true,
  });
  assert.deepEqual(permissionNotes({ settings, desktop_mode: 'plan' }), [
    { text: 'Plan first', bypass: false },
  ]);
});

test('a thread never hides or renames what a reply runs on', () => {
  const modes: Permissions[] = ['manual', 'auto', 'bypass'];
  const notes = (next: Permissions, running?: Permissions) =>
    permissionNotes({
      settings: { ...SETTINGS, permissions: next },
      ...(running ? { running_permissions: running } : {}),
    }).map((note) => [note.text, note.bypass]);

  assert.deepEqual(permissionNotes(null), []);
  assert.deepEqual(
    permissionNotes({ settings: { ...SETTINGS, permissions: 'manual' }, allowed_for_session: true }),
    // Manual is named too, so that the exception has something to be one to.
    [
      { text: 'Manual', bypass: false },
      { text: 'Some steps run without asking', bypass: false },
    ],
  );
  assert.deepEqual(notes('manual'), []);
  assert.deepEqual(notes('auto'), [['Auto', false]]);
  assert.deepEqual(notes('bypass'), [['Bypass permissions', true]]);
  assert.deepEqual(notes('manual', 'bypass'), [
    ['This reply: Bypass permissions', true],
    ['Next: Manual', false],
  ]);
  assert.deepEqual(notes('bypass', 'manual'), [
    ['This reply: Manual', false],
    ['Next: Bypass permissions', true],
  ]);
  for (const next of modes) {
    for (const running of modes) {
      // The reply's own mode is the first thing said, unless it goes unsaid as Manual.
      const first = notes(next, running)[0];
      if (running !== 'manual') assert.match(String(first?.[0]), new RegExp(running, 'i'));
      assert.equal(notes(next, running).some(([, bypass]) => bypass), [next, running].includes('bypass'));
    }
  }
});
