import assert from 'node:assert/strict';
import test from 'node:test';
import { Automation, openWait, scheduledTasks } from '../src/direct/automation/model.ts';
import { DirectError, type DirectContext } from '../src/direct/context.ts';

const ALL = { read: true, control: true, start: true, drafts: true };
const OPERATOR = ['orchestration:read', 'orchestration:operate'];
const summary = { runId: 'r1', workflow: 'ship', version: 1, status: 'waiting', startedAt: 't' };
const detail = { run: summary, steps: [{ name: 'go', kind: 'wait', status: 'running' }] };

type Payload = Record<string, any>;

async function opened(
  options: {
    permissions?: string[];
    capabilities?: object;
    answer?(tag: string, payload: Payload): unknown;
  } = {},
) {
  const host = { sent: [] as [string, Payload][], live: true, stopped: 0, chunk: (_: unknown) => {} };
  const context: DirectContext = {
    sessionId: 's1',
    projectId: 'p1',
    threadId: 't1',
    cwd: '/synthetic',
    permissions: options.permissions ?? OPERATOR,
    current: () => host.live,
    notice() {},
    async request(tag, payload: Payload) {
      host.sent.push([tag, payload]);
      const own = await options.answer?.(tag, payload);
      if (own !== undefined) return own;
      if (tag === 'orbit.workflows.capabilities') return options.capabilities ?? ALL;
      const action = payload.request?.action;
      if (action === 'list') return { runs: [summary], more: false };
      if (action === 'signal') return { delivery: 'delivered' };
      return detail;
    },
    subscribe(_tag, _payload, onChunk) {
      host.chunk = onChunk;
      return () => host.stopped++;
    },
  };
  let next = 0;
  const model = new Automation(context, () => `id-${++next}`);
  await model.start();
  await model.open('r1');
  const changes = () =>
    host.sent.flatMap(([tag, payload]) =>
      tag === 'orbit.workflows.run' && !['list', 'read'].includes(payload.request.action) ? [payload.request] : []);
  return { host, model, changes };
}

test('a guest sends nothing at all', async () => {
  const { host } = await opened({ permissions: [...OPERATOR, 'guest'] });
  assert.deepEqual(host.sent, []);
});

test('a change needs both the host’s capability and the operate grant', async () => {
  for (const options of [
    { permissions: ['orchestration:read'] },
    { capabilities: { read: true, control: false, start: false, drafts: false } },
  ]) {
    const { model, changes } = await opened(options);
    assert.equal(model.askStart('ship', '{}'), null);
    assert.equal(model.askSignal('1'), null);
    assert.equal(model.askCancel(''), null);
    assert.equal(model.askDefine('source'), null);
    assert.deepEqual(changes(), []);
  }
});

test('only the shown question is carried out, and only once', async () => {
  const { model, changes } = await opened();
  const replaced = model.askCancel('');
  const asked = model.askSignal('{"ok":true}');
  await model.confirm(replaced);
  assert.deepEqual(changes(), []);
  await model.confirm(asked);
  await model.confirm(asked);
  assert.deepEqual(changes(), [{ action: 'signal', runId: 'r1', wait: 'go', value: { ok: true }, signalId: 'id-1' }]);
});

test('a lost answer is not retried, and asking again keeps the key', async () => {
  let uncertain: boolean | null = true;
  const { model, changes } = await opened({
    answer: (_tag, payload) => {
      if (payload.request?.action === 'start' && uncertain !== null) throw new DirectError('no', uncertain);
    },
  });
  await model.confirm(model.askStart(' ship ', ''));
  assert.equal(changes().length, 1);
  assert.match(model.message, /may have happened/);
  uncertain = false;
  await model.confirm(model.askStart('ship', '{}'));
  uncertain = null;
  await model.confirm(model.askStart('ship', '{}'));
  assert.deepEqual(changes().map((change) => change.idempotencyKey), ['id-1', 'id-1', 'id-2']);
});

test('a changed context drops the question and late answers', async () => {
  let release = (_: unknown) => {};
  const { host, model, changes } = await opened({
    answer: (_tag, payload) =>
      payload.request?.runId === 'r2' ? new Promise((done) => (release = done)) : undefined,
  });
  const asked = model.askCancel('stop');
  host.live = false;
  await model.confirm(asked);
  assert.deepEqual(changes(), []);
  host.live = true;
  const reading = model.open('r2');
  model.close();
  release(detail);
  await reading;
  assert.equal(model.detail, null);
  assert.equal(host.stopped, 1);
});

test('widgets offer their scheduled tasks, and one press runs one once', async () => {
  const snapshot = {
    widgets: [{ title: '\u202eboard', elements: [
      { type: 'text', text: 'x' },
      { type: 'row', items: [{ type: 'button', label: 'Nightly', action: { type: 'runTask', scheduledTaskId: 't1' } }] },
    ] }],
  };
  assert.deepEqual(scheduledTasks(snapshot), [{ id: 't1', label: 'Nightly', widget: ' board' }]);
  const { host, model } = await opened({
    answer: (tag) => (tag === 'scheduledTasks.runNow' ? { task: { id: 't1', lastRunQueued: true } } : undefined),
  });
  host.chunk(snapshot);
  const asked = model.askRunTask(model.tasks[0]!);
  await model.confirm(asked);
  await model.confirm(asked);
  assert.deepEqual(host.sent.filter(([tag]) => tag === 'scheduledTasks.runNow'), [['scheduledTasks.runNow', { id: 't1' }]]);
  assert.equal(model.message, 'Task queued.');
});

test('only the last running wait takes a signal', () => {
  assert.equal(openWait(detail), 'go');
  assert.equal(openWait({ run: { ...summary, status: 'paused' }, steps: detail.steps }), null);
});
