import assert from 'node:assert/strict';
import test from 'node:test';
import { TerminalBuffer } from '../src/direct/terminal/buffer.ts';
import { TerminalController } from '../src/direct/terminal/controller.ts';
import {
  CONTROL_KEYS,
  buildAttachPayload,
  buildObservePayload,
  buildResizePayload,
  buildWritePayload,
  describeError,
  isProcessChangedError,
  isSessionMissingError,
  permissionsFor,
  type TerminalContext,
} from '../src/direct/terminal/protocol.ts';

function makeController({
  permissions = ['orchestration:read', 'terminal:read', 'terminal:operate'],
  threadId = 'thread-1',
  cwd = '/tmp/fake-workspace',
  worktreePath = undefined as string | null | undefined,
} = {}) {
  let alive = true;
  const requests: {
    tag: string;
    payload: Record<string, unknown>;
    resolve: (v: unknown) => void;
    reject: (e: unknown) => void;
  }[] = [];
  const subscriptions: {
    tag: string;
    payload: Record<string, unknown>;
    active: boolean;
    emit: (value: unknown) => void;
    fail: (reason: string) => void;
  }[] = [];
  const notices: string[] = [];

  const context: TerminalContext = {
    sessionId: 'sess-1',
    permissions,
    projectId: 'proj-1',
    threadId,
    cwd,
    ...(worktreePath !== undefined ? { worktreePath } : {}),
    current: () => alive,
    notice: (text) => notices.push(text),
    request(tag, payload) {
      return new Promise((resolve, reject) => {
        requests.push({ tag, payload, resolve, reject });
      });
    },
    subscribe(tag, payload, onChunk, onError) {
      const sub = {
        tag,
        payload,
        active: true,
        emit: (value: unknown) => {
          if (sub.active) onChunk(value);
        },
        fail: (reason: string) => {
          if (sub.active) {
            sub.active = false;
            onError(reason);
          }
        },
      };
      subscriptions.push(sub);
      return () => {
        sub.active = false;
      };
    },
  };

  const controller = new TerminalController(context);
  return {
    context,
    controller,
    requests,
    subscriptions,
    notices,
    invalidate: () => {
      alive = false;
    },
    metaSub: () => subscriptions.find((s) => s.tag === 'subscribeTerminalMetadata'),
    attachSub: (index = -1) => {
      const list = subscriptions.filter(
        (s) => s.tag === 'terminal.attach' || s.tag === 'terminal.observe',
      );
      return list.at(index);
    },
  };
}

test('permission gating blocks unauthorized sessions and separates read vs operate', () => {
  assert.deepEqual(permissionsFor({ permissions: ['orchestration:read'] }), {
    canRead: false,
    canOperate: false,
  });
  assert.deepEqual(permissionsFor({ permissions: ['terminal:read'] }), {
    canRead: true,
    canOperate: false,
  });

  const denied = makeController({ permissions: ['orchestration:read', 'orchestration:operate'] });
  denied.controller.start();
  denied.controller.openNew();
  assert.equal(denied.controller.getSnapshot().phase, 'unauthorized');
  assert.equal(denied.subscriptions.length, 0);
  assert.equal(denied.requests.length, 0);
  denied.controller.dispose();

  const readOnly = makeController({ permissions: ['terminal:read'] });
  readOnly.controller.start();
  assert.equal(readOnly.subscriptions[0]?.tag, 'subscribeTerminalMetadata');
  readOnly.controller.openNew();
  assert.equal(readOnly.attachSub(), undefined);

  readOnly.metaSub()?.emit({
    type: 'snapshot',
    terminals: [
      {
        threadId: 'thread-1',
        terminalId: 'orbit-ro',
        cwd: '/tmp/fake-workspace',
        worktreePath: null,
        status: 'running',
        pid: 333,
        label: 'sh',
      },
    ],
  });
  readOnly.controller.attachSession('orbit-ro', { resume: true });
  assert.equal(readOnly.attachSub()?.tag, 'terminal.observe');
  assert.deepEqual(readOnly.attachSub()?.payload, {
    threadId: 'thread-1',
    terminalId: 'orbit-ro',
    maxHistoryBytes: 524_288,
  });
  readOnly.controller.dispose();
});

test('wire payload builders enforce T3 host limits and omit cwd/worktreePath on resume', () => {
  assert.deepEqual(
    buildAttachPayload({
      threadId: 't1',
      terminalId: 'orbit-1',
      cwd: '/tmp/work',
      worktreePath: '/tmp/work',
      resume: false,
      cols: 90,
      rows: 30,
    }),
    {
      threadId: 't1',
      terminalId: 'orbit-1',
      cwd: '/tmp/work',
      worktreePath: '/tmp/work',
      cols: 90,
      rows: 30,
      maxHistoryBytes: 524_288,
      stopOnSettle: true,
    },
  );
  const resumed = buildAttachPayload({
    threadId: 't1',
    terminalId: 'orbit-1',
    cwd: '/tmp/work',
    worktreePath: '/tmp/work',
    resume: true,
    cols: 80,
    rows: 24,
  });
  assert.deepEqual(resumed, {
    threadId: 't1',
    terminalId: 'orbit-1',
    resume: true,
    cols: 80,
    rows: 24,
    maxHistoryBytes: 524_288,
    stopOnSettle: true,
  });
  assert.equal('cwd' in resumed, false);
  assert.equal('worktreePath' in resumed, false);

  assert.deepEqual(buildObservePayload({ threadId: 't1', terminalId: 'orbit-1' }), {
    threadId: 't1',
    terminalId: 'orbit-1',
    maxHistoryBytes: 524_288,
  });
  assert.throws(() => buildResizePayload({ threadId: 't1', terminalId: 'orbit-1', cols: 0, rows: 24 }));
  assert.throws(() => buildResizePayload({ threadId: 't1', terminalId: 'orbit-1', cols: 80, rows: 501 }));
  assert.throws(() =>
    buildWritePayload({ threadId: 't1', terminalId: 'orbit-1', expectedPid: 0, data: 'ls\r' }),
  );
  assert.throws(() =>
    buildWritePayload({
      threadId: 't1',
      terminalId: 'orbit-1',
      expectedPid: 5,
      data: 'a'.repeat(65_537),
    }),
  );

  const missing = Object.assign(new Error('missing'), {
    uncertain: false,
    body: { _tag: 'TerminalSessionLookupError' },
  });
  assert.equal(isSessionMissingError(missing), true);
  assert.match(describeError(missing), /not found/);

  const changed = Object.assign(new Error('changed'), {
    uncertain: false,
    body: { _tag: 'TerminalProcessChangedError' },
  });
  assert.equal(isProcessChangedError(changed), true);
  assert.match(describeError(changed), /process changed/);
});

test('controller full lifecycle: open, stream, write, controls, resize, clear, close confirmation, reconnect', async () => {
  const h = makeController({ worktreePath: '/tmp/fake-workspace' });
  h.controller.start();
  assert.equal(h.attachSub(), undefined);

  h.controller.openNew(80, 24);
  const sub = h.attachSub()!;
  const id = String(sub.payload.terminalId);
  assert.match(id, /^orbit-/);
  assert.equal(sub.payload.worktreePath, '/tmp/fake-workspace');

  sub.emit({
    type: 'snapshot',
    snapshot: {
      threadId: 'thread-1',
      terminalId: id,
      cwd: '/tmp/fake-workspace',
      worktreePath: '/tmp/fake-workspace',
      status: 'running',
      pid: 515,
      label: 'sh',
      history: 'ready\n',
      sequence: 10,
      cols: 80,
      rows: 24,
    },
  });
  assert.equal(h.controller.getSnapshot().phase, 'attached');
  assert.equal(h.controller.getSnapshot().output, 'ready\n');

  // Sequence deduplication & control key write
  sub.emit({ type: 'output', threadId: 'thread-1', terminalId: id, sequence: 10, data: 'stale' });
  sub.emit({ type: 'output', threadId: 'thread-1', terminalId: id, sequence: 11, data: '$ ' });
  assert.equal(h.controller.getSnapshot().output, 'ready\n$ ');

  const writePromise = h.controller.sendInput(CONTROL_KEYS[0].data);
  assert.equal(h.requests[0]?.tag, 'terminal.write');
  assert.deepEqual(h.requests[0]?.payload, {
    threadId: 'thread-1',
    terminalId: id,
    expectedPid: 515,
    data: '\x03',
  });
  h.requests[0]!.resolve(null);
  assert.equal(await writePromise, true);

  // Resize
  const resizePromise = h.controller.resize(120, 32);
  assert.equal(h.requests[1]?.tag, 'terminal.resize');
  assert.deepEqual(h.requests[1]?.payload, { threadId: 'thread-1', terminalId: id, cols: 120, rows: 32 });
  h.requests[1]!.resolve(null);
  assert.equal(await resizePromise, true);

  // Disconnect -> detached -> reconnect with resume:true
  sub.fail('Transport lost');
  assert.equal(h.controller.getSnapshot().phase, 'detached');
  assert.equal(h.controller.getSnapshot().active?.pid, null);
  assert.equal(await h.controller.sendInput('ls\r'), false);

  h.controller.reconnect(120, 32);
  const resumed = h.attachSub()!;
  assert.notEqual(resumed, sub);
  assert.equal(resumed.payload.resume, true);
  assert.equal('cwd' in resumed.payload, false);
  resumed.emit({
    type: 'snapshot',
    snapshot: {
      threadId: 'thread-1',
      terminalId: id,
      cwd: '/tmp/fake-workspace',
      worktreePath: '/tmp/fake-workspace',
      status: 'running',
      pid: 515,
      label: 'sh',
      history: 'ready\n$ ',
      sequence: 11,
      cols: 120,
      rows: 32,
    },
  });

  // Clear
  const clearPromise = h.controller.clear();
  assert.equal(h.requests[2]?.tag, 'terminal.clear');
  h.requests[2]!.resolve(null);
  assert.equal(await clearPromise, true);
  assert.equal(h.controller.getSnapshot().output, '');

  // Explicit close requires arming first
  assert.equal(await h.controller.confirmClose(), false);
  h.controller.armClose();
  assert.equal(h.controller.getSnapshot().confirmingClose, true);
  const closePromise = h.controller.confirmClose();
  assert.equal(h.requests[3]?.tag, 'terminal.close');
  h.requests[3]!.resolve(null);
  assert.equal(await closePromise, true);
  assert.equal(h.controller.getSnapshot().phase, 'idle');
  assert.equal(h.notices.at(-1), 'Terminal closed.');
  h.controller.dispose();
});

test('stale context and mismatched snapshot tear down without leaking output', async () => {
  const h = makeController();
  h.controller.start();
  h.controller.openNew();
  const sub = h.attachSub()!;
  sub.emit({
    type: 'snapshot',
    snapshot: {
      threadId: 'thread-1',
      terminalId: sub.payload.terminalId,
      cwd: '/tmp/other-thread-dir',
      worktreePath: null,
      status: 'running',
      pid: 99,
      label: 'sh',
      history: 'wrong workspace',
      sequence: 1,
    },
  });
  assert.equal(sub.active, false);
  assert.equal(h.controller.getSnapshot().phase, 'error');
  assert.equal(h.controller.getSnapshot().output, '');

  h.controller.openNew();
  const sub2 = h.attachSub()!;
  sub2.emit({
    type: 'snapshot',
    snapshot: {
      threadId: 'thread-1',
      terminalId: sub2.payload.terminalId,
      cwd: '/tmp/fake-workspace',
      worktreePath: null,
      status: 'running',
      pid: 100,
      label: 'sh',
      history: 'active data',
      sequence: 1,
    },
  });
  const pendingWrite = h.controller.sendInput('echo 1\r');
  h.invalidate();
  h.requests[0]!.resolve(null);
  assert.equal(await pendingWrite, false);
  assert.equal(sub2.active, false);
  assert.equal(h.metaSub()?.active, false);
  assert.equal(h.controller.getSnapshot().output, '');
});

test('TerminalBuffer handles split escape sequences, progress overwrites, and bounds', () => {
  const buf = new TerminalBuffer({ maxLines: 4, maxChars: 64, maxLineChars: 24 });
  buf.append('hello\x1b');
  buf.append('[31m world\x1b]0;spoof-title\x07!\u202e\n');
  buf.append('step 1\rstep 2\x1b[K\n');
  buf.append('abc\bd\n');
  buf.append('tail1\ntail2');
  assert.equal(buf.truncated, true);
  assert.equal(buf.lineCount <= 4, true);
  const text = buf.text();
  assert.equal(text.includes('spoof-title'), false);
  assert.equal(text.includes('\u202e'), false);
  assert.equal(text.includes('step 1'), false);
  assert.match(text, /step 2/);
  assert.match(text, /abd/);
  assert.match(text, /tail2/);
});
