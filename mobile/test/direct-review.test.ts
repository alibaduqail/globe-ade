// What a direct request card shows, and what the menu of a thread offers.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { snoozeChoices, threadActs } from '../src/direct/manage.ts';
import { ordered, readDetail, type Row, type Shell } from '../src/direct/projection.ts';
import { HIDDEN_VALUE, answered, approvalTitle, questionHint, redact, review, writtenAnswers } from '../src/direct/review.ts';

test('each kind of permission has its own question', () => {
  assert.equal(approvalTitle('command'), 'Run a command?');
  assert.equal(approvalTitle('file-read'), 'Read files?');
  assert.equal(approvalTitle('file-change'), 'Change files?');
  assert.equal(approvalTitle('permission'), 'Use a tool?');
});

test('secret-looking values are hidden and counted, and the rest stays', () => {
  const cases: [string, string][] = [
    ['export OPENAI_API_KEY=sk-proj-abcdefghijklmnop1234', `export OPENAI_API_KEY=${HIDDEN_VALUE}`],
    ['curl -H "Authorization: Bearer abcdef0123456789xyz"', `curl -H "Authorization: Bearer ${HIDDEN_VALUE}"`],
    ['push with ghp_abcdefghijklmnopqrstuvwxyz0123', `push with ${HIDDEN_VALUE}`],
    ['git clone https://me:hunter2@example.com/repo', `git clone https://me:${HIDDEN_VALUE}@example.com/repo`],
    ['password: "correct horse"', `password: ${HIDDEN_VALUE}`],
    ['AWS key AKIAABCDEFGHIJKLMNOP here', `AWS key ${HIDDEN_VALUE} here`],
    ['-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----', HIDDEN_VALUE],
  ];
  for (const [raw, want] of cases) {
    const { text, count } = redact(raw);
    assert.equal(text, want, raw);
    assert.ok(count >= 1, raw);
  }
  assert.deepEqual(redact('Edit files\nsrc/theme.ts'), { text: 'Edit files\nsrc/theme.ts', count: 0 });
});

test('a long request keeps its start and end, and never splits a character', () => {
  const short = review('Shell\nRun the tests');
  assert.deepEqual(short, { head: 'Shell\nRun the tests', hidden: 0, tail: '', redacted: 0 });
  const long = review(`${'😀'.repeat(10)}${'x'.repeat(100)}END`, { head: 10, tail: 3 });
  assert.equal(long.head, '😀'.repeat(10));
  assert.equal(long.tail, 'END');
  assert.equal(long.hidden, 100);
  const expanded = review(`begin ${'x'.repeat(2400)} token=example \u202e finish`, null);
  assert.ok(expanded.head.includes('x'.repeat(2400)));
  assert.ok(!expanded.head.includes('example'));
  assert.ok(expanded.head.endsWith('⟨U+202E⟩ finish'));
  assert.equal(expanded.redacted, 1);
  assert.equal(expanded.hidden, 0);
  // Invisible characters show as their code, so nothing hides what is allowed.
  assert.equal(review('rm\u202e -rf').head, 'rm⟨U+202E⟩ -rf');
});

test('a question says how to answer it, and a form counts whole answers', () => {
  const question = (id: string, more: object) => ({
    id, header: '', text: 'Q', multiple: false, custom: false, options: [{ label: 'A', value: 'a', detail: '' }], ...more,
  });
  const questions = [question('0', {}), question('1', { multiple: true, custom: true }), question('2', { custom: true, options: [] })];
  assert.deepEqual(questions.map(questionHint), [
    'Choose one', 'Choose one or more, or write your own answer', 'Write your answer',
  ]);
  const given = { 0: { selected: ['a'] }, 1: { text: ' mine ' }, 2: { text: '  ' } };
  assert.equal(answered(questions, given), 2);
  assert.deepEqual(writtenAnswers(questions, given), ['mine']);
});

const ROW: Row = {
  id: 'a', title: 'A', status: 'completed', runtimeMode: 'approval-required', interactionMode: 'default', branch: null,
  worktreePath: null, activeRunId: null, latestRunId: null, stopping: false, snoozed: false, snoozedUntil: null,
  pinned: false, updated: 1, model: null,
};

test('pinned threads come after what needs you and before the rest', () => {
  const rows = [
    { ...ROW, id: 'old', updated: 1 },
    { ...ROW, id: 'pinned', pinned: true, updated: 0 },
    { ...ROW, id: 'running', status: 'running', updated: 5 },
    { ...ROW, id: 'waiting', status: 'waiting', updated: 0 },
  ];
  const shell: Shell = {
    project: { id: 'p', title: 'P', root: '/p', defaultModel: null }, log: 'log', sequence: 1,
    threads: new Map(rows.map((row) => [row.id, row])),
  };
  assert.deepEqual(ordered(shell, '').map(({ id }) => id), ['waiting', 'pinned', 'running', 'old']);
});

test('the menu follows the row: pin or unpin, snooze or wake', () => {
  const now = new Date(2027, 0, 1, 15, 0).getTime();
  const labels = (row: Row) => threadActs(row, now).map(({ label }) => label);
  assert.deepEqual(labels(ROW), ['Pin', 'Rename…', 'Snooze for an hour', 'Snooze for 4 hours', 'Snooze until tomorrow']);
  assert.deepEqual(labels({ ...ROW, pinned: true, snoozed: true, snoozedUntil: now + 60_000 }), ['Wake', 'Unpin', 'Rename…']);
  const [hour, , morning] = snoozeChoices(now);
  assert.equal(hour!.until, now + 3_600_000);
  assert.equal(morning!.until, new Date(2027, 0, 2, 8, 0).getTime());
  assert.ok(threadActs(ROW, now).every(({ change }) => change?.kind !== 'snooze' || change.until > now));
});

test('a choice Globe describes with its own label shows that label once', () => {
  const thread = {
    id: 'one', projectId: 'p', title: 'T', runtimeMode: 'approval-required', status: 'waiting',
    activeRunId: 'run', latestRunId: 'run', pinnedAt: '2027-01-01T00:00:00.000Z',
  };
  const item = {
    id: 'q:item', requestId: 'q', nodeId: 'q:node', threadId: 'one', runId: 'run', ordinal: 1, status: 'waiting',
    type: 'user_input_request', questions: [{
      id: '0', header: 'Question', question: 'Which?', multiSelect: false, allowCustomAnswer: false,
      options: [{ label: 'Blue', value: 'Blue', description: 'Blue' }, { label: 'Green', value: 'Green', description: 'Like grass' }],
    }],
  };
  const detail = readDetail(null, {
    kind: 'snapshot', snapshotSequence: 1, historyCursor: null, hasMoreHistory: false,
    projection: {
      thread, runs: [{ id: 'run', status: 'waiting' }], turnItems: [item], messages: [], visibleTurnItems: [],
      runtimeRequests: [{ id: 'q', nodeId: 'q:node', status: 'pending', kind: 'user_input', responseCapability: { type: 'live' } }],
    },
  }, 'one', 'p');
  assert.equal(detail.row.pinned, true);
  const request = detail.requests[0]!;
  assert.ok(request.kind === 'question');
  assert.deepEqual(request.questions[0]!.options.map(({ detail: text }) => text), ['', 'Like grass']);
});
