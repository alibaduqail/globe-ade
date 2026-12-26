// What the pages of the message board say, without a screen.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createBoards } from '../scripts/practice-boards.ts';
import type { Act } from '../src/acts.ts';
import type { ComputerState } from '../src/client.ts';
import type { OutboxItem } from '../src/outbox.ts';
import {
  answering,
  badgeLetter,
  closedText,
  dayName,
  initial,
  mentions,
  nameOf,
  needs,
  offeredUsername,
  pendingPosts,
  postBlocks,
  postLines,
  usernameLine,
  usernameProblem,
} from '../src/present-boards.ts';
import type { Author, Board, BoardTask, Post } from '../src/protocol.ts';

const MAIN: Author = { kind: 'main', name: 'Claude Orchestrator', provider: 'claude' };
const TESTER: Author = { kind: 'task', name: 'Codex PR tester', provider: 'codex' };
const USER: Author = { kind: 'user', name: 'sam' };
const NOON = new Date(2026, 11, 24, 12).getTime();
const MINUTE = 60_000;

const task = (extra: Partial<BoardTask> = {}): BoardTask => ({
  id: 5,
  name: 'tester',
  seat: 'tester',
  title: 'Test the toggle',
  state: 'working',
  running: true,
  thread: 'thread-2',
  needs_attention: false,
  by: TESTER,
  replies: 0,
  ...extra,
});
const board = (extra: Partial<Board> = {}): Board => ({
  space: 'space-1',
  username: 'sam',
  paused: false,
  main: { state: 'idle', thread: 'thread-1', by: MAIN },
  questions: [],
  mentions: [],
  tasks: [],
  ...extra,
});
const post = (id: number, by: Author, at_ms: number, extra: object = {}): Post =>
  ({ id, at_ms, by, kind: 'text', text: `Post ${id}`, removed: false, ...extra }) as Post;
const told = (id: number, extra: object = {}) => ({ id, by: MAIN, text: 'Hello', at_ms: id, ...extra });

test('chats that wait come first, then questions and mentions by age, without the seen ones', () => {
  const busy = board({
    main: { state: 'waiting', thread: 'thread-1', by: MAIN },
    questions: [{ ...told(9), options: ['Yes', 'No'] }],
    mentions: [told(7), told(8, { task: 5 })],
    tasks: [task({ needs_attention: true }), task({ id: 6 })],
  });
  const found = needs(busy, { 'space-1': [7], 'space-2': [8] });
  assert.deepEqual(
    found.map((need) => [need.type, need.type === 'chat' ? need.thread : need.at]),
    [
      ['chat', 'thread-1'],
      ['chat', 'thread-2'],
      ['mention', 8],
      ['question', 9],
    ],
  );
  assert.deepEqual(needs(board(), {}), []);
});

test('posts in a row by one author show it once', () => {
  const lines = postLines(
    [
      post(1, MAIN, NOON),
      post(2, MAIN, NOON + 4 * MINUTE),
      post(3, MAIN, NOON + 10 * MINUTE),
      post(4, TESTER, NOON + 11 * MINUTE),
      post(5, TESTER, NOON + 11 * MINUTE, { kind: 'state', state: 'ready' }),
      post(6, { ...TESTER, provider: 'claude' }, NOON + 12 * MINUTE),
      post(7, { kind: 'globe', name: 'Globe' }, NOON + 12 * MINUTE, { kind: 'note' }),
      post(8, { ...TESTER, provider: 'claude' }, NOON + 12 * MINUTE),
    ],
    'sam',
    undefined,
    NOON,
  );
  assert.deepEqual(
    lines.map((line) => (line.type === 'post' ? line.joined : line.type)),
    ['day', false, true, false, false, true, false, 'note', false],
  );
});

test('Main Chat shows a task progress post with its thread link and no attention marker', () => {
  const practice = createBoards(() => {}, () => {});
  const space = 'space-1';
  const current = practice.get(space)!;
  const lines = postLines(practice.page({ space }).posts, current.username, undefined, Date.now());
  const progress = lines.find((line) => line.type === 'post' && line.post.text.startsWith('It works in one space.'));
  assert.ok(progress?.type === 'post');
  assert.equal(progress.post.kind, 'text');
  assert.equal(progress.post.by.kind, 'task');
  assert.equal(progress.forYou, false);
  const task = progress.post.details?.task;
  assert.ok(task !== undefined && current.tasks.some(({ id }) => id === task));
  assert.ok(practice.page({ space, task }).posts.some(({ id }) => id === progress.post.id));
  assert.ok(!needs(current, {}).some((need) => need.at === progress.post.id));
});

test('each day starts with its name, and names the author again', () => {
  const hours = (n: number) => NOON + n * 60 * MINUTE;
  const lines = postLines([post(1, MAIN, hours(11.98)), post(2, MAIN, hours(12.01))], '', undefined, hours(13));
  assert.deepEqual(
    lines.map((line) => (line.type === 'day' ? line.label : line.type === 'post' && line.joined)),
    ['Yesterday', false, 'Today', false],
  );
  assert.match(dayName(NOON - 5 * 24 * 60 * MINUTE, NOON), /19/);
});

test('the page of a task starts with what its agent was told', () => {
  const start = post(5, MAIN, NOON, { kind: 'task', task: 5, title: 'Test the toggle' });
  const [, line] = postLines([start], '', task(), NOON);
  assert.ok(line?.type === 'prompt');
  assert.match(line.heading, /^Prompt from Claude Orchestrator to Codex PR tester · /);
  assert.equal(postLines([start], '', undefined, NOON)[1]?.type, 'post');
});

test('only a whole name mentions the user, and only an agent does', () => {
  assert.ok(mentions('Look at this, @sam.', 'sam'));
  assert.ok(mentions('(@Sam)', 'sam'));
  assert.ok(!mentions('@samuel and x@sam', 'sam'));
  assert.ok(!mentions('@ nobody', ''));
  const lines = postLines([post(1, USER, NOON, { text: '@sam' }), post(2, MAIN, NOON, { text: '@sam' })], 'sam', undefined, NOON);
  assert.deepEqual(lines.map((line) => line.type === 'post' && line.forYou), [false, false, true]);
});

test('an agent without a logo here shows the letter of its provider', () => {
  assert.equal(initial({ kind: 'task', name: 'Writer', provider: 'mistral' }), 'M');
  assert.equal(initial(USER), 'S');
  assert.equal(initial({ kind: 'user', name: '' }), 'Y');
  assert.equal(nameOf({ kind: 'unknown', name: '' }), 'Agent');
  // It can't write its name backwards to look like another.
  assert.ok(!nameOf({ kind: 'task', name: 'Cl\u202eedua' }).includes('\u202e'));
});

test('a question takes one choice, and only while the board lists it', () => {
  const open = board({ questions: [{ ...told(9), options: ['Yes', 'No'] }] });
  const act = (space: string): Act => ({
    id: 'a',
    lost: false,
    message: { op: 'choose', space, question: 9, choice: 1 },
  });
  assert.deepEqual(answering(9, undefined, open, []), { state: 'open' });
  assert.deepEqual(answering(9, undefined, open, [act('space-1')]), { state: 'sending', choice: 1 });
  assert.deepEqual(answering(9, undefined, open, [act('space-2')]), { state: 'open' });
  assert.deepEqual(answering(9, 0, open, [act('space-1')]), { state: 'chosen', choice: 0 });
  assert.deepEqual(answering(9, undefined, board(), []), { state: 'skipped' });
});

test('a post on its way shows only at its own place, and is the person’s to send again', () => {
  const item = (state: OutboxItem['state'], place?: number): OutboxItem => ({
    id: `${state}-${place}`,
    state,
    message: { op: 'post', space: 'space-1', ...(place && { task: place }), text: 'Hello' },
  });
  const outbox = [item('sending'), item('unknown'), item('not_sent'), item('sending', 5)];
  const rows = (connected: boolean) => pendingPosts(outbox, 'space-1', undefined, connected);
  assert.deepEqual(rows(true).map((row) => row.actions), [
    [],
    ['again', 'edit', 'discard'],
    ['again', 'edit', 'discard'],
  ]);
  assert.deepEqual(rows(false)[1]!.actions, ['edit', 'discard']);
  assert.equal(pendingPosts(outbox, 'space-1', 5, true).length, 1);
  assert.equal(pendingPosts(outbox, 'space-2', undefined, true).length, 0);
});

test('a long post shows its start, and nothing of it is hidden', () => {
  const long = Array.from({ length: 60 }, (_, i) => `Line ${i}`).join('\n\n');
  const { raws, start } = postBlocks(MAIN, long);
  assert.ok(start > 0 && start < raws.length);
  assert.equal(postBlocks(MAIN, 'Short.').start, 1);
  const odd = 'a\u200bb\r\nc';
  assert.ok(!postBlocks(MAIN, odd).raws.join('').includes('\u200b'));
  assert.equal(postBlocks(USER, odd).raws.join('').trim(), 'a\u200bb\nc');
});

test('a closed task takes no post', () => {
  assert.equal(closedText(undefined), null);
  assert.equal(closedText(task({ state: 'ready' })), null);
  assert.match(closedText(task({ state: 'dropped' }))!, /^This task is dropped,/);
});

test('a username is one that agents can write', () => {
  assert.equal(offeredUsername('Octo-Cat'), 'octo-cat');
  assert.equal(offeredUsername('somebody@example.com'), '');
  assert.equal(offeredUsername('main'), '');
  assert.ok(usernameProblem(''));
  assert.ok(usernameProblem('a'.repeat(33)));
  assert.equal(usernameProblem('sam_2'), null);
});

test('the settings say which computer has another name', () => {
  const on = (name: string, username?: string) => ({ name, username }) as ComputerState;
  assert.equal(usernameLine([on('Old')], 'sam'), '@sam');
  assert.equal(usernameLine([on('Old'), on('Laptop', 'kim')], 'sam'), '@kim');
  assert.equal(usernameLine([on('Laptop', 'kim'), on('Box', '')], ''), '@kim on Laptop, No name on Box');
});

test('the letter of a cloud assistant is that of its name, not of its brand', () => {
  const letter = (name: string) => badgeLetter({ kind: 'task', name }).letter;
  assert.deepEqual(['ChatGPT dot Research', 'Grok Bot Editor', 'Codex PR tester'].map(letter), ['R', 'E', 'P']);
});
