// The direct connection against a stand-in for the T3 host: its HTTP routes
// and its RPC frames, as `crates/t3-host` writes them.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { granted, panelsFor, requested } from '../src/direct/access.ts';
import { SAVED_KEY, createDirectClient, promptProblem } from '../src/direct/client.ts';
import { DirectError } from '../src/direct/context.ts';
import { createRows } from '../src/direct/rows.ts';
import type { WireEvents } from '../src/direct/rpc.ts';
import { isOrigin, parseLink, type Ask } from '../src/direct/session.ts';
import { memoryStore, type Store } from '../src/storage.ts';
import { fakeClock, settle, type Json } from './support.ts';

const ORIGIN = 'https://studio.example:8443';
const CODE = 'c0'.repeat(32);
const TOKEN = 'a7'.repeat(32);
const ALL = ['orchestration:read', 'orchestration:operate', 'filesystem:read', 'terminal:read', 'terminal:operate'];
const MODEL = { instanceId: 'codex', model: 'default' };
const PROJECT = { id: 'project', title: 'Example', workspaceRoot: '/work/example' };
const ONE = {
  id: 'one', projectId: 'project', title: 'First', modelSelection: MODEL, runtimeMode: 'approval-required',
  interactionMode: 'default', branch: null, worktreePath: null, snoozedUntil: null,
  activeRunId: null, latestRunId: 'run-1', latestRunStopRequested: false, status: 'completed',
  updatedAt: '2027-01-01T00:00:00.000Z',
};
const TWO = { ...ONE, id: 'two', title: 'Second', worktreePath: '/work/two' };
const MARK = { kind: 'synchronized', eventLogId: 'log' };

const shell = (threads: Json[], sequence = 1) => ({
  kind: 'snapshot',
  snapshot: { schemaVersion: 2, eventLogId: 'log', projects: [PROJECT], threads, snapshotSequence: sequence },
});
const updated = (thread: Json, sequence: number) => ({ kind: 'thread.updated', location: 'active', thread, sequence });
const said = (id: string, text: string, type = 'user_message', ordinal = 1) => ({
  id: `${id}:item`, messageId: id, threadId: 'one', runId: 'run-1', ordinal, type, text,
});
const local = (item: Json) => ({ sourceThreadId: item.threadId, sourceItemId: item.id, item });
function detail(thread: Json, items: Json[] = [], more: Json = {}) {
  const { sequence = 2, cursor = null, requests = [] } = more;
  return {
    kind: 'snapshot', snapshotSequence: sequence, historyCursor: cursor, hasMoreHistory: cursor !== null,
    projection: {
      thread, runs: [{ id: thread.latestRunId, threadId: thread.id, status: thread.status }],
      turnItems: items, messages: [], runtimeRequests: requests,
      visibleTurnItems: items.filter((item) => item.type.endsWith('_message')).map(local),
    },
  };
}

type Options = { permissions?: string[]; secrets?: Map<string, string>; store?: Store; features?: string };

function rig(options: Options = {}) {
  const clock = fakeClock();
  const secrets = options.secrets ?? new Map<string, string>();
  const asked: { url: string; init: Parameters<Ask>[1] }[] = [];
  const sockets: ReturnType<typeof socket>[] = [];
  const host = {
    environment: 'env-1',
    session: 'session-1',
    permissions: options.permissions ?? ALL,
    status: {} as Record<string, number>,
    down: false,
    history: {} as Json,
  };

  function socket(url: string, headers: Record<string, string>, events: WireEvents) {
    const sent: Json[] = [];
    const self = {
      url, headers, events, sent, closed: false,
      send: (text: string) => void sent.push(JSON.parse(text)),
      close: () => void (self.closed = true),
      emit: (frame: Json) => events.message(JSON.stringify(frame)),
      last(tag: string): Json {
        const found = sent.findLast((frame) => frame.tag === tag);
        assert.ok(found, `the app sent no ${tag}`);
        return found;
      },
      chunk: (tag: string, ...values: Json[]) =>
        self.emit({ _tag: 'Chunk', requestId: self.last(tag).id, values }),
      exit: (id: number, exit: Json) => self.emit({ _tag: 'Exit', requestId: id, exit }),
      shell: (...values: Json[]) => self.chunk('orchestration.subscribeShell', ...values),
      thread: (...values: Json[]) => self.chunk('orchestration.subscribeThread', ...values),
      /** The network ends it. */
      fail() {
        self.closed = true;
        events.close();
      },
    };
    return self;
  }

  let ids = 0;
  const client = createDirectClient({
    async ask(url, init) {
      asked.push({ url, init });
      if (host.down) throw new Error('offline');
      const path = url.slice(ORIGIN.length).split('?')[0]!;
      const status = host.status[path] ?? 200;
      const bodies: Json = {
        '/.well-known/t3/environment': {
          environmentId: host.environment, label: 'Studio', orchestrationProtocolVersion: 2,
        },
        '/api/auth/logout': { authenticated: false },
        '/oauth/token': { access_token: TOKEN, token_type: 'Bearer', expires_in: 86_400 },
        '/api/auth/session': {
          authenticated: true, sessionMethod: 'bearer-access-token', sessionId: host.session,
          permissions: host.permissions, expiresAt: new Date(clock.now() + 86_400_000).toISOString(),
        },
      };
      return { status, body: status === 200 ? (bodies[path] ?? host.history) : null, features: options.features };
    },
    open(url, headers, events) {
      const next = socket(url, headers, events);
      sockets.push(next);
      return next;
    },
    clock,
    newId: () => `id-${++ids}`,
    secrets: options.store ?? memoryStore(secrets),
    os: 'iOS',
  });
  const now = () => sockets.at(-1)!;
  return {
    client, clock, secrets, asked, sockets, host,
    socket: now,
    state: client.getState,
    async pair(scopes: string[] = ALL) {
      const release = client.hold();
      const found = await client.look(ORIGIN);
      assert.ok(!('problem' in found));
      assert.equal(await client.pair(found, CODE, scopes), null);
      await settle();
      return release;
    },
    online(threads: Json[] = [ONE, TWO]) {
      now().events.open();
      now().shell(shell(threads), MARK);
      return now();
    },
    async open(thread: Json = ONE, items: Json[] = [], more: Json = {}) {
      const release = await this.pair();
      const line = this.online([thread, TWO]);
      client.select(thread.id);
      line.thread(detail(thread, items, more), MARK);
      return { line, release };
    },
  };
}

const success = (value: unknown = { sequence: 9 }) => ({ _tag: 'Success', value });
const refused = (error: Json) => ({ _tag: 'Failure', cause: [{ _tag: 'Fail', error }] });
const DISPATCH = 'orchestration.dispatchCommand';

test('only an HTTPS pairing link with a whole code is accepted', () => {
  assert.deepEqual(parseLink(` ${ORIGIN}/pair#token=${CODE} `), { origin: ORIGIN, code: CODE });
  assert.equal(parseLink(`https://STUDIO.example:443/pair#token=${CODE}`)?.origin, 'https://studio.example');
  assert.equal(parseLink(`globe://studio.example/pair#token=${CODE}`)?.origin, 'https://studio.example');
  assert.equal(parseLink(`https://[fd00::1]:8443/pair#token=${CODE}`)?.origin, 'https://[fd00::1]:8443');
  for (const bad of [
    `http://studio.example/pair#token=${CODE}`, `http://127.0.0.1:8/pair#token=${CODE}`,
    `https://me@studio.example/pair#token=${CODE}`, `https://studio.example/pair?token=${CODE}`,
    `https://studio.example/other#token=${CODE}`, `https://studio.example/pair#token=short`,
    `https://studio.example/pair#code=ABCD2345EFGH`, `https://studio.example:0/pair#token=${CODE}`,
    `https://studio.example\\@evil.example/pair#token=${CODE}`, `https://a.example/pair#token=${CODE}&x=1`, '',
  ]) assert.equal(parseLink(bad), null, bad);
  assert.equal(parseLink(`http://127.0.0.1:8787/pair#token=${CODE}`, true)?.origin, 'http://127.0.0.1:8787');
  assert.equal(parseLink(`http://studio.example/pair#token=${CODE}`, true), null);
  assert.ok(isOrigin(ORIGIN) && !isOrigin('http://127.0.0.1:8787') && !isOrigin(`${ORIGIN}/`));
});

test('pairing asks only for what was chosen and keeps every secret out of addresses', async () => {
  const r = rig({ permissions: [...ALL, 'source-control:write'] });
  const scopes = requested(new Set(['files']));
  assert.deepEqual(scopes, ['orchestration:read', 'filesystem:read']);
  await r.pair(scopes);
  const exchange = r.asked.find(({ url }) => url.endsWith('/oauth/token'))!;
  const form = new URLSearchParams(exchange.init.body);
  assert.equal(form.get('scope'), 'orchestration:read filesystem:read');
  assert.equal(form.get('subject_token'), CODE);
  assert.equal(exchange.init.headers.Authorization, undefined);
  assert.equal(r.socket().url, 'wss://studio.example:8443/ws?orchestrationProtocol=2');
  assert.deepEqual(r.socket().headers, { Authorization: `Bearer ${TOKEN}` });
  for (const url of [...r.asked.map((one) => one.url), ...r.sockets.map((one) => one.url)]) {
    assert.ok(!url.includes(CODE) && !url.includes(TOKEN), url);
  }
  // The first requests go out before the computer is known, so without secrets.
  assert.deepEqual(r.asked[0]!.init, { method: 'GET', headers: {} });
  // A computer that grants more than was asked for changes nothing here.
  assert.deepEqual(r.state().grant!.permissions, scopes);
  assert.ok(!JSON.stringify(r.state()).includes(TOKEN));
  assert.ok(!r.secrets.get(SAVED_KEY)!.includes(CODE));
});

test('panels follow the grants, and a guest only reads', async () => {
  const ids = (permissions: string[]) => panelsFor(permissions).map(({ id }) => id);
  assert.deepEqual(ids(['orchestration:read']), ['automation']);
  assert.deepEqual(ids(['orchestration:read', 'terminal:read']), ['automation']);
  assert.deepEqual(ids(ALL), ['terminal', 'repository', 'automation']);
  assert.deepEqual(ids([...ALL, 'mcp-apps:operate']), ['terminal', 'repository', 'automation', 'mcp']);
  assert.deepEqual(ids([...ALL, 'mcp-apps:operate', 'guest']), []);
  assert.deepEqual(requested(new Set(['apps'])), ['orchestration:read','orchestration:operate','mcp-apps:operate']);
  assert.deepEqual(ids(['orchestration:read', 'guest']), []);
  const r = rig({ features: 'guest-v1' });
  await r.open();
  assert.deepEqual(panelsFor(r.state().grant!.permissions).map(({ id }) => id).includes('mcp'), false);
  assert.match(granted(r.state().grant!.permissions), /guest/);
  r.client.write('hello');
  assert.equal(r.state().draft, '');
  assert.equal(r.client.send(r.client.target()), false);
});

test('workflows count as granted only when asked for and offered', async () => {
  const held = async (scopes: string[], features?: string) => {
    const r = rig({ features });
    await r.pair(scopes);
    return r.state().grant!.permissions.includes('workflows:read');
  };
  const scopes = requested(new Set(['workflows']));
  assert.deepEqual(scopes, ['orchestration:read', 'workflows:read']);
  assert.deepEqual(requested(new Set(['workflows', 'operate'])), [
    'orchestration:read', 'orchestration:operate', 'workflows:read', 'workflows:operate',
  ]);
  assert.equal(await held(scopes, 'x-v1, project-workflows-v1'), true);
  assert.equal(await held(scopes), false);
  assert.equal(await held(['orchestration:read'], 'project-workflows-v1'), false);
});

test('a used code, another computer and a lost reply each end the pairing', async () => {
  const r = rig();
  const found = await r.client.look(ORIGIN);
  assert.ok(!('problem' in found));
  r.host.status['/oauth/token'] = 401;
  assert.match((await r.client.pair(found, CODE, ALL))!, /used or is too old/);
  r.host.environment = 'env-2';
  const before = r.asked.length;
  assert.match((await r.client.pair(found, CODE, ALL))!, /Another computer/);
  assert.equal(r.asked.length, before + 1, 'the code went to another computer');
  r.host.down = true;
  const problem = (await r.client.pair(found, CODE, ALL))!;
  assert.match(problem, /interrupted/);
  assert.ok(!problem.includes(CODE));
  assert.equal(r.state().host, null);
  assert.equal(r.secrets.size, 0);
});

test('the pairing outlives the app, and the token goes only to the same computer', async () => {
  const first = rig();
  await first.pair();
  const again = rig({ secrets: first.secrets });
  again.client.hold();
  await settle();
  assert.equal(again.online().headers.Authorization, `Bearer ${TOKEN}`);
  assert.equal(again.state().phase, 'online');

  const moved = rig({ secrets: new Map(first.secrets) });
  moved.host.environment = 'env-2';
  moved.client.hold();
  await settle();
  assert.equal(moved.state().phase, 'none');
  assert.equal(moved.asked.length, 1);
  assert.equal(moved.secrets.size, 0);

  const ended = rig({ secrets: new Map(first.secrets) });
  ended.host.status['/api/auth/session'] = 401;
  ended.client.hold();
  await settle();
  assert.match(ended.state().message, /access ended/);
  assert.equal(ended.secrets.size, 0);
});

test('storage that fails is said, and a locked phone keeps its pairing', async () => {
  const broken = { get: () => null, set: () => assert.fail('locked'), delete() {} };
  const r = rig({ store: broken });
  await r.pair();
  assert.equal(r.state().kept, false);
  assert.equal(r.sockets.length, 1);
  let locked = true;
  const held = new Map([[SAVED_KEY, JSON.stringify({ origin: ORIGIN, environmentId: 'env-1', label: 'S', token: TOKEN, scopes: ALL })]]);
  const later = rig({ store: { ...memoryStore(held), get: (key) => (locked ? assert.fail('locked') : held.get(key) ?? null) } });
  later.client.hold()();
  assert.equal(later.state().host, null);
  locked = false;
  later.client.hold();
  assert.equal(later.state().host?.origin, ORIGIN);
});

test('access ends on time, and disconnecting forgets everything', async () => {
  const r = rig();
  const { line } = await r.open();
  r.client.write('mine');
  const context = r.state().context!;
  const left = r.client.disconnect();
  assert.ok(line.closed && !context.current());
  assert.deepEqual([r.state().phase, r.state().host, r.state().shell, r.state().detail, r.state().draft], ['none', null, null, null, '']);
  assert.equal(r.secrets.size, 0);
  assert.equal(r.clock.pending(), 0);
  assert.equal(await left, true);
  assert.deepEqual(r.asked.at(-1), {
    url: `${ORIGIN}/api/auth/logout`, init: { method: 'POST', headers: { Authorization: `Bearer ${TOKEN}` } },
  });
  // An older computer has no such address, and its session lives on.
  const older = rig();
  await older.pair();
  older.host.status['/api/auth/logout'] = 404;
  assert.equal(await older.client.disconnect(), false);
  assert.equal(older.state().host, null);

  const old = rig();
  await old.pair();
  old.client.hold()();
  old.client.setForeground(false);
  old.clock.advance(86_400_000);
  assert.match(old.state().message, /expired/);
  assert.equal(old.secrets.size, 0);
});

test('a thread shows its own stream only, and one bad snapshot leaves the connection', async () => {
  const r = rig();
  const { line } = await r.open(ONE, [said('m1', 'Hello')]);
  assert.equal(r.state().detail!.items[0]!.text, 'Hello');
  const old = line.last('orchestration.subscribeThread');
  assert.deepEqual(old.payload, { threadId: 'one', requestCompletionMarker: true, acceptBoundedSnapshot: true });
  assert.ok(line.sent.some((frame) => frame._tag === 'Ack' && frame.requestId === old.id));
  r.client.write('for one');
  r.client.select('two');
  assert.ok(line.sent.some((frame) => frame._tag === 'Interrupt' && frame.requestId === old.id));
  line.emit({ _tag: 'Chunk', requestId: old.id, values: [detail(ONE, [said('m2', 'stale')], { sequence: 5 })] });
  assert.equal(r.state().detail, null);
  assert.equal(r.state().draft, '');
  line.thread({ kind: 'snapshot', snapshotSequence: 1 });
  assert.match(r.state().threadProblem, /can’t be shown/);
  assert.equal(r.state().phase, 'online');
  r.client.select('one');
  assert.equal(r.state().draft, 'for one');
  line.shell({ kind: 'thread.removed', threadId: 'one', sequence: 7 });
  assert.match(r.state().threadProblem, /no longer/);
});

test('earlier pages join the chat and stay across the next snapshot', async () => {
  const r = rig();
  const recent = said('m2', 'Recent', 'assistant_message', 2);
  const { line } = await r.open(ONE, [recent], { cursor: 'before-m2' });
  r.host.history = { items: [local(said('m1', 'Older'))], messages: [], nextCursor: null, hasMoreHistory: false };
  await r.client.loadEarlier();
  const texts = () => r.state().detail!.items.map((item) => item.text);
  assert.deepEqual(texts(), ['Older', 'Recent']);
  const { url, init } = r.asked.at(-1)!;
  assert.equal(url, `${ORIGIN}/api/orchestration/threads/one/history?cursor=before-m2`);
  assert.equal(init.headers['x-t3-orchestration-protocol'], '2');
  line.thread(detail(ONE, [recent, said('m3', 'New', 'user_message', 3)], { cursor: 'before-m2', sequence: 6 }));
  assert.deepEqual(texts(), ['Older', 'Recent', 'New']);
  assert.equal(r.state().detail!.cursor, null);
});

test('a prompt goes out once, and what was typed since stays', async () => {
  const r = rig();
  const { line } = await r.open();
  const target = r.client.target();
  r.client.write('two\nlines');
  assert.equal(r.client.send('an older screen'), false);
  assert.equal(r.client.send(target), true);
  assert.equal(r.client.send(target), false);
  const { id, payload } = line.last(DISPATCH);
  const { commandId, messageId, ...rest } = payload;
  assert.ok(commandId && messageId && commandId !== messageId);
  assert.deepEqual(rest, {
    type: 'message.dispatch', threadId: 'one', text: 'two\nlines', createdBy: 'user', creationSource: 'mobile',
    attachments: [], dispatchMode: { type: 'start_immediately' }, deliveryIntent: 'auto',
  });
  r.client.write('next');
  line.exit(id, success());
  assert.equal(r.state().draft, 'next');
  assert.equal(r.state().change, null);
  line.shell(updated({ ...ONE, runtimeMode: 'full-access' }, 8));
  assert.equal(r.client.send(r.client.target()), false);
  assert.match(r.client.sendProblem()!, /without asking/);
  assert.match(promptProblem('/clear'), /slash/);
});

test('a lost reply is never sent again, and the chat itself settles it', async () => {
  const r = rig();
  const { line } = await r.open();
  r.client.write('keep this');
  r.client.send(r.client.target());
  const { messageId } = line.last(DISPATCH).payload;
  line.fail();
  assert.equal(r.state().phase, 'offline');
  assert.equal(r.state().detail, null);
  assert.equal(r.state().change!.state, 'uncertain');
  r.clock.advance(1_000);
  await settle();
  const next = r.online();
  next.thread(detail(ONE), MARK);
  assert.equal(r.state().draft, 'keep this');
  assert.equal(r.client.send(r.client.target()), false);
  assert.ok(!next.sent.some((frame) => frame.tag === DISPATCH));
  next.thread(detail(ONE, [said(messageId, 'keep this')], { sequence: 4 }));
  assert.equal(r.state().change, null);
  assert.equal(r.state().draft, '');
});

test('a clear refusal keeps the text and can be put away', async () => {
  const r = rig();
  const { line } = await r.open();
  r.client.write('hello');
  r.client.send(r.client.target());
  line.exit(line.last(DISPATCH).id, refused({ _tag: 'E', message: 'The engine or requested thread is busy.' }));
  assert.equal(r.state().change!.state, 'failed');
  assert.match(r.state().change!.problem!, /busy/);
  r.client.dismiss();
  assert.equal(r.state().draft, 'hello');
  assert.ok(r.client.canSend());
});

const WAITING = { ...ONE, status: 'waiting', activeRunId: 'run-1' };
const live = (kind: string) => ({
  id: 'ask', nodeId: 'node', status: 'pending', kind, responseCapability: { type: 'live' },
});
const ask = {
  id: 'ask:item', requestId: 'ask', nodeId: 'node', threadId: 'one', runId: 'run-1', ordinal: 3, status: 'waiting',
};

test('only the request on screen is answered, with what it offered', async () => {
  const r = rig();
  const approval = { ...ask, type: 'approval_request', requestKind: 'command', prompt: 'Shell\nRun tests', reason: 'Hidden', options: [{ decision: 'accept' }, { decision: 'decline' }] };
  const { line } = await r.open(WAITING, [approval], { requests: [live('command')] });
  const shown = r.client.request()!;
  const narrower = { ...approval, prompt: 'Shell\nDelete files', options: [{ decision: 'decline' }] };
  line.thread(detail(WAITING, [narrower], { requests: [live('command')], sequence: 3 }));
  assert.equal(r.client.answer(shown.key, 'accept'), false);
  const now = r.client.request()!;
  assert.equal(r.client.answer(now.key, 'accept'), false);
  assert.equal(r.client.answer(now.key, 'decline'), true);
  const { commandId, ...payload } = line.last(DISPATCH).payload;
  assert.ok(commandId);
  assert.deepEqual(payload, { type: 'runtime-request.respond', threadId: 'one', requestId: 'ask', decision: 'decline' });
  line.exit(line.last(DISPATCH).id, success());
  assert.equal(r.client.answer(now.key, 'decline'), false);
  line.thread(detail({ ...ONE, status: 'running', activeRunId: 'run-1' }, [], { sequence: 4 }));
  assert.equal(r.state().change, null);
});

test('questions take offered values or an allowed answer of one’s own', async () => {
  const r = rig();
  const question = (id: string, more: Json) => ({
    id, question: `Question ${id}`, options: [{ label: 'A', value: ' a' }, { label: 'B', value: 'b' }], ...more,
  });
  const item = { ...ask, type: 'user_input_request', questions: [question('0', { multiSelect: true }), question('1', { allowCustomAnswer: true })] };
  const { line } = await r.open(WAITING, [item], { requests: [live('user_input')] });
  const { key } = r.client.request()!;
  assert.equal(r.client.answer(key, { 0: { selected: ['b'] } }), false);
  assert.equal(r.client.answer(key, { 0: { selected: ['c'] }, 1: { selected: ['b'] } }), false);
  assert.equal(r.client.answer(key, { 0: { text: 'mine' }, 1: { selected: ['b'] } }), false);
  assert.equal(r.client.answer(key, { 0: { selected: [' a', 'b'] }, 1: { text: ' mine ' } }), true);
  assert.deepEqual(line.last(DISPATCH).payload.answers, { 0: [' a', 'b'], 1: 'mine' });
});

test('stop names the run that was on screen', async () => {
  const r = rig();
  const { line } = await r.open({ ...ONE, status: 'running', activeRunId: 'run-1' });
  const target = r.client.target();
  const next = { ...ONE, status: 'running', activeRunId: 'run-2', latestRunId: 'run-2' };
  line.shell(updated(next, 3));
  line.thread(detail(next, [], { sequence: 4 }));
  assert.equal(r.client.stop(target), false);
  assert.equal(r.client.stop(r.client.target()), true);
  const { commandId, ...payload } = line.last(DISPATCH).payload;
  assert.ok(commandId);
  assert.deepEqual(payload, { type: 'run.interrupt', threadId: 'one', runId: 'run-2', holdQueue: true });
});

test('a context lasts through streaming and ends with its thread, checkout or connection', async () => {
  const r = rig();
  const { line } = await r.open();
  const context = r.state().context!;
  assert.deepEqual([context.threadId, context.cwd, context.worktreePath], ['one', '/work/example', null]);
  line.thread(detail(ONE, [said('m', 'more')], { sequence: 3 }));
  assert.equal(r.state().context, context);

  const values: unknown[] = [];
  const reasons: string[] = [];
  context.subscribe('terminal.attach', {}, (value) => values.push(value), (why) => reasons.push(why));
  const stream = line.last('terminal.attach');
  line.emit({ _tag: 'Chunk', requestId: stream.id, values: [{ a: 1 }, { a: 2 }] });
  assert.deepEqual(values, [{ a: 1 }, { a: 2 }]);
  const write = context.request('terminal.write', { data: 'x' });
  const moved = { ...ONE, worktreePath: '/work/one' };
  line.shell(updated(moved, 9));
  assert.equal(context.current(), false);
  assert.equal(r.state().context, null, 'a panel stays while the two streams disagree');
  await assert.rejects(write, (error) => error instanceof DirectError && error.uncertain);
  await assert.rejects(context.request('terminal.write', {}), (error) => error instanceof DirectError && !error.uncertain);
  assert.ok(line.sent.some((frame) => frame._tag === 'Interrupt' && frame.requestId === stream.id));
  line.emit({ _tag: 'Chunk', requestId: stream.id, values: [{ a: 3 }] });
  assert.equal(values.length, 2);
  assert.deepEqual(reasons, []);

  line.thread(detail(moved, [], { sequence: 10 }));
  const second = r.state().context!;
  assert.equal(second.cwd, '/work/one');
  const pending = second.request('vcs.refreshStatus', {});
  line.fail();
  await assert.rejects(pending, (error) => error instanceof DirectError && error.uncertain);
  assert.equal(second.current(), false);
});

test('a panel’s streams and failures stay its own', async () => {
  const r = rig();
  const { line } = await r.open();
  const context = r.state().context!;
  const reasons: string[] = [];
  const failed = (why: string) => void reasons.push(why);
  context.subscribe('bad.reader', {}, () => assert.fail('a bug'), failed);
  line.chunk('bad.reader', {});
  context.subscribe('done.stream', {}, () => {}, failed);
  line.exit(line.last('done.stream').id, success(null));
  const stop = context.subscribe('left.stream', {}, () => {}, failed);
  stop();
  line.exit(line.last('left.stream').id, success(null));
  assert.equal(reasons.length, 2);
  const save = context.request('projects.writeFile', {});
  line.exit(line.last('projects.writeFile').id, refused({ _tag: 'ProjectWriteFileError', failure: 'changed_on_disk', message: 'Read it again.' }));
  await assert.rejects(save, (error) =>
    error instanceof DirectError && !error.uncertain && error.body.failure === 'changed_on_disk' && error.message === 'Read it again.');
  const commit = context.request('orbit.git.stage', {});
  line.exit(line.last('orbit.git.stage').id, refused({ _tag: 'GitCommandError', detail: 'Git may have completed.', orbitFailure: 'unknown' }));
  await assert.rejects(commit, (error) => error instanceof DirectError && error.uncertain);
  await assert.rejects(context.request('big', { text: 'x'.repeat(2 * 1024 * 1024) }), /too large/);
  context.notice('Saved');
  assert.equal(r.state().notice, 'Saved');
  assert.equal(r.state().phase, 'online');
});

test('a silent connection is replaced, and nothing connects behind a closed page', async () => {
  const r = rig();
  const release = await r.pair();
  const line = r.online();
  r.clock.advance(20_000);
  assert.equal(line.sent.at(-1)!._tag, 'Ping');
  line.emit({ _tag: 'Pong' });
  r.clock.advance(40_000);
  assert.ok(line.closed);
  assert.equal(r.state().phase, 'offline');
  r.host.down = true;
  r.clock.advance(1_000);
  await settle();
  assert.equal(r.state().phase, 'offline');
  assert.ok(r.secrets.has(SAVED_KEY));
  r.host.down = false;
  r.client.retry();
  await settle();
  r.online();
  r.client.setForeground(false);
  assert.ok(r.socket().closed);
  const count = r.sockets.length;
  r.clock.advance(120_000);
  await settle();
  assert.equal(r.sockets.length, count);
  r.client.setForeground(true);
  await settle();
  assert.equal(r.sockets.length, count + 1);
  r.online();
  release();
  assert.equal(r.state().phase, 'paused');
  assert.ok(r.socket().closed);
});

test('another session on the same computer inherits no text', async () => {
  const r = rig();
  const { line } = await r.open();
  r.client.write('private');
  r.host.permissions = ['orchestration:read'];
  line.fail();
  r.clock.advance(1_000);
  await settle();
  assert.equal(r.state().selected, null);
  r.online();
  r.client.select('one');
  assert.equal(r.state().draft, '');
});

test('a reply that grows keeps the rows that are done', () => {
  const rows = createRows();
  const item = (text: string) => [
    { id: 'a', runId: null, ordinal: 1, messageId: 'a', kind: 'assistant' as const, text },
  ];
  const before = rows(item('# One\n\nTwo\n\nThr'));
  const after = rows(item('# One\n\nTwo\n\nThree\n\nFour'));
  assert.deepEqual(before.map((row) => row.key), ['a:2', 'a:1', 'a:0']);
  assert.equal(after[0]!.text, 'Four');
  assert.deepEqual(after.slice(2).map((row) => row.text), before.slice(1).map((row) => row.text));
});

const LAUNCH = 'orchestration.launchThread';
const provider = (instanceId: string, displayName: string, slugs: string[], more: Json = {}) => ({
  instanceId, displayName, enabled: true, installed: true, status: 'ready', auth: { status: 'unknown' },
  models: slugs.map((slug) => ({ slug, name: slug.toUpperCase() })), ...more,
});
const PROVIDERS = [
  provider('codex', 'Codex', ['default', 'fast']),
  provider('claudeAgent', 'Claude', ['default'], { installed: false }),
  provider('orbitAcp-1', 'Agent', ['default'], { availability: 'unavailable' }),
  provider('orbitExternal', 'Other', ['external']),
];

/** A paired phone with no threads yet, on the page of a new one. */
async function writing(defaultModel: Json | undefined = MODEL) {
  const r = rig();
  await r.pair();
  const connect = (threads: Json[] = []) => {
    r.socket().events.open();
    const snapshot = shell(threads);
    snapshot.snapshot.projects = [{ ...PROJECT, defaultModelSelection: defaultModel } as typeof PROJECT];
    r.socket().shell(snapshot, MARK);
    r.client.launch.load();
    const config = r.socket().last('server.getConfig');
    r.socket().exit(config.id, success({ providers: PROVIDERS }));
    return r.socket();
  };
  const line = connect();
  const launch = () => r.state().launch;
  const send = (text = 'Fix the\n  build') => {
    r.client.launch.write(text);
    assert.equal(r.client.launch.start(r.client.launch.target()), true);
    return r.socket().last(LAUNCH);
  };
  return { ...r, r, line, connect, launch, send };
}
const launches = (line: { sent: Json[] }) => line.sent.filter((frame) => frame.tag === LAUNCH);
const born = (id: string) => ({ ...ONE, id, status: 'running' });

test('a phone with no threads starts a supervised one with an installed model', async () => {
  const w = await writing();
  assert.deepEqual(w.launch().models!.map(({ label }) => label), ['Codex', 'Codex · FAST']);
  assert.deepEqual(w.launch().model!.selection, MODEL);
  assert.equal(w.launch().workspace, 'worktree');
  assert.equal(w.client.launch.start(w.client.launch.target()), false, 'an empty message');
  w.client.launch.write('/clear');
  assert.equal(w.client.launch.start(w.client.launch.target()), false);

  const { id, payload } = w.send();
  const { commandId, threadId, initialMessage, ...rest } = payload;
  assert.equal(new Set([commandId, threadId, initialMessage.messageId]).size, 3);
  assert.deepEqual([initialMessage.text, initialMessage.attachments], ['Fix the\n  build', []]);
  assert.deepEqual(rest, {
    projectId: 'project', title: 'Fix the build', modelSelection: MODEL, creationSource: 'mobile',
    runtimeMode: 'approval-required', interactionMode: 'default', workspaceStrategy: { type: 'worktree' },
  });
  assert.equal(w.client.launch.canStart(), false);
  w.line.exit(id, success({ sequence: 3, threadId, resumed: false }));
  assert.deepEqual([w.launch().change, w.launch().draft, w.launch().started], [null, '', threadId]);
  w.client.launch.opened();
  assert.equal(w.launch().started, null);
});

test('a start drawn for another model, folder or connection does nothing', async () => {
  const w = await writing();
  w.client.launch.write('go');
  const old = w.client.launch.target();
  w.client.launch.chooseModel({ instanceId: 'codex', model: 'fast' });
  assert.equal(w.client.launch.start(old), false);
  const fast = w.client.launch.target();
  w.client.launch.chooseWorkspace('root');
  assert.equal(w.client.launch.start(fast), false);
  const root = w.client.launch.target();
  w.line.fail();
  assert.deepEqual([w.launch().models, w.client.launch.target(), w.launch().draft], [null, null, 'go']);
  w.clock.advance(1_000);
  await settle();
  const next = w.connect();
  assert.equal(w.client.launch.start(root), false);
  assert.equal(launches(next).length, 0);
  assert.equal(w.client.launch.start(w.client.launch.target()), true);
  assert.deepEqual(launches(next)[0]!.payload.workspaceStrategy, { type: 'root' });

  const missing = await writing({ instanceId: 'claudeAgent', model: 'default' });
  assert.equal(missing.launch().model, null, 'another model was put in its place');
  missing.client.launch.write('go');
  assert.equal(missing.client.launch.canStart(), false);
});

test('an unconfirmed start is repeated only when asked, and unchanged', async () => {
  const w = await writing();
  const first = w.send();
  w.line.fail();
  assert.equal(w.launch().change!.state, 'uncertain');
  w.clock.advance(1_000);
  await settle();
  const next = w.connect();
  assert.equal(launches(next).length, 0);
  w.client.launch.write('something else');
  w.client.launch.chooseWorkspace('root');
  assert.equal(w.client.launch.canStart(), false);
  const { key } = w.launch().change!;
  assert.equal(w.client.launch.retry('another'), false);
  assert.equal(w.client.launch.retry(key), true);
  assert.equal(w.client.launch.retry(key), false);
  assert.deepEqual(next.last(LAUNCH).payload, first.payload);
  // A refused retry leaves it open what the first one did.
  next.exit(next.last(LAUNCH).id, refused({ message: 'The engine or requested thread is busy.' }));
  assert.equal(w.launch().change!.state, 'uncertain');
  assert.match(w.launch().change!.problem!, /busy/);
  next.shell(updated(born(first.payload.threadId), 5));
  assert.deepEqual([w.launch().change, w.launch().started], [null, first.payload.threadId]);
  assert.equal(w.launch().draft, 'something else');
});

test('a refused start keeps its text, and a new attempt is a new request', async () => {
  const w = await writing();
  const first = w.send('go');
  w.line.exit(first.id, refused({ message: 'The requested operation is unavailable.' }));
  assert.equal(w.launch().change!.state, 'failed');
  assert.equal(w.client.launch.retry(w.launch().change!.key), false);
  w.client.launch.dismiss(w.launch().change!.key);
  assert.equal(w.launch().draft, 'go');
  const second = w.send('go');
  for (const field of ['commandId', 'threadId']) assert.notEqual(second.payload[field], first.payload[field]);
  // A reply about some other thread confirms nothing.
  w.line.exit(second.id, success({ sequence: 4, threadId: 'one' }));
  assert.equal(w.launch().change!.state, 'uncertain');
});

test('reading access starts nothing, and a new session inherits no draft', async () => {
  const w = await writing();
  w.send('private');
  w.host.session = 'session-2';
  w.line.fail();
  w.clock.advance(1_000);
  await settle();
  w.connect();
  assert.deepEqual([w.launch().draft, w.launch().change, w.launch().started], ['', null, null]);

  const read = rig({ permissions: ['orchestration:read'] });
  await read.pair();
  read.online([]);
  read.client.launch.write('no');
  read.client.launch.load();
  assert.equal(read.state().launch.draft, '');
  assert.equal(read.client.launch.target(), null);
  assert.ok(!read.socket().sent.some((frame) => frame.tag === 'server.getConfig'));
});

const approvalItem = (id: string, prompt: string, ordinal = 3) => ({
  ...ask, id: `${id}:item`, requestId: id, nodeId: `${id}:node`, ordinal, type: 'approval_request',
  requestKind: 'file-change', prompt, reason: 'Arguments are hidden.',
  options: [{ decision: 'accept' }, { decision: 'decline' }],
});
const liveFor = (id: string, kind = 'file-change') => ({ ...live(kind), id, nodeId: `${id}:node` });

test('every waiting request is counted, and the first is answered by its own kind', async () => {
  const r = rig();
  const items = [approvalItem('first', 'Edit files\nsrc/a.ts'), approvalItem('second', 'Edit files\nsrc/b.ts', 4)];
  await r.open(WAITING, items, { requests: [liveFor('first'), liveFor('second')] });
  const asked = r.client.asked()!;
  assert.equal(asked.count, 2);
  assert.equal(asked.problem, null);
  assert.equal(asked.request.id, 'first');
  assert.equal(asked.request.kind === 'approval' && asked.request.requestKind, 'file-change');
});

test('a phone that only reads sees the request and why it can’t answer', async () => {
  const r = rig({ permissions: ['orchestration:read'] });
  await r.pair();
  const line = r.online([WAITING, TWO]);
  r.client.select('one');
  line.thread(detail(WAITING, [approvalItem('ask', 'Edit files\nsrc/a.ts')], { requests: [liveFor('ask')] }), MARK);
  const asked = r.client.asked()!;
  assert.equal(asked.request.id, 'ask');
  assert.equal(asked.problem, 'This phone can only read here.');
  assert.equal(r.client.request(), null);
  assert.equal(r.client.answer(asked.request.key, 'accept'), false);
  assert.ok(!line.sent.some((frame) => frame.tag === DISPATCH));
});

test('a request that closes unanswered leaves what was typed in the message box', async () => {
  const r = rig();
  const question = { id: '0', question: 'Which name?', options: [{ label: 'A', value: 'a' }], allowCustomAnswer: true };
  const item = { ...ask, type: 'user_input_request', questions: [question] };
  const { line } = await r.open(WAITING, [item], { requests: [live('user_input')] });
  r.client.write('earlier text');
  const { key } = r.client.request()!;
  r.client.holdAnswers(key, { 0: { text: ' call it Orbit ' } });
  assert.deepEqual(r.client.heldAnswers(key), { 0: { text: ' call it Orbit ' } });
  // The agent went on without an answer.
  line.thread(detail({ ...ONE, status: 'running', activeRunId: 'run-1' }, [], { sequence: 3 }));
  assert.equal(r.state().draft, 'earlier text\n\ncall it Orbit');
  assert.match(r.state().notice, /message box/);
  assert.deepEqual(r.client.heldAnswers(key), {});
});

test('an answer that went out keeps nothing back for the message box', async () => {
  const r = rig();
  const question = { id: '0', question: 'Which name?', options: [], allowCustomAnswer: true };
  const item = { ...ask, type: 'user_input_request', questions: [question] };
  const { line } = await r.open(WAITING, [item], { requests: [live('user_input')] });
  const { key } = r.client.request()!;
  r.client.holdAnswers(key, { 0: { text: 'Orbit' } });
  assert.equal(r.client.answer(key, { 0: { text: 'Orbit' } }), true);
  line.exit(line.last(DISPATCH).id, success());
  line.thread(detail({ ...ONE, status: 'running', activeRunId: 'run-1' }, [], { sequence: 3 }));
  assert.equal(r.state().draft, '');
  assert.equal(r.state().notice, '');
});

test('a thread is pinned, renamed and snoozed once, from what its row showed', async () => {
  const r = rig();
  const { line } = await r.open();
  const sent = () => line.sent.filter((frame) => frame.tag === DISPATCH);
  assert.equal(r.client.manage('one', { kind: 'unpin' }), false);
  assert.equal(r.client.manage('one', { kind: 'wake' }), false);
  assert.equal(r.client.manage('one', { kind: 'pin' }), true);
  assert.equal(r.client.manage('one', { kind: 'rename', title: 'Later' }), false, 'one change at a time');
  const { commandId, ...payload } = line.last(DISPATCH).payload;
  assert.ok(commandId);
  assert.deepEqual(payload, { type: 'thread.pin', threadId: 'one' });
  assert.equal(r.state().managing.get('one')!.state, 'pending');
  line.exit(line.last(DISPATCH).id, success());
  assert.equal(r.state().managing.get('one'), undefined);

  for (const bad of ['', '   ', 'First', 'bell\u0007', 'x'.repeat(121)]) {
    assert.equal(r.client.manage('one', { kind: 'rename', title: bad }), false, JSON.stringify(bad));
  }
  assert.equal(r.client.manage('one', { kind: 'rename', title: '  Tidy the theme  ' }), true);
  assert.deepEqual(line.last(DISPATCH).payload.title, 'Tidy the theme');
  line.exit(line.last(DISPATCH).id, refused({ _tag: 'E', message: 'The engine or requested thread is busy.' }));
  assert.deepEqual(r.state().managing.get('one'), { kind: 'rename', state: 'failed', problem: 'The engine or requested thread is busy.' });
  r.client.dismissManage('one');

  assert.equal(r.client.manage('one', { kind: 'snooze', until: r.clock.now() }), false);
  const until = r.clock.now() + 3_600_000;
  assert.equal(r.client.manage('one', { kind: 'snooze', until }), true);
  assert.equal(line.last(DISPATCH).payload.snoozedUntil, new Date(until).toISOString());
  line.exit(line.last(DISPATCH).id, refused({ _tag: 'E', message: 'Delivery is uncertain. Check the thread before retrying.' }));
  assert.equal(r.state().managing.get('one')!.state, 'uncertain');
  assert.equal(sent().length, 3, 'nothing is sent again by itself');

  line.shell(updated({ ...ONE, snoozedUntil: new Date(until).toISOString(), pinnedAt: ONE.updatedAt }, 3));
  r.client.dismissManage('one');
  assert.equal(r.client.manage('one', { kind: 'pin' }), false);
  assert.equal(r.client.manage('one', { kind: 'wake' }), true);
  assert.deepEqual(line.last(DISPATCH).payload.reason, 'user');
  assert.match(r.client.sendProblem()!, /snoozed/);
});

test('a phone that only reads, or is offline, changes no thread', async () => {
  const r = rig({ permissions: ['orchestration:read'] });
  await r.pair();
  const line = r.online();
  assert.equal(r.client.manage('one', { kind: 'pin' }), false);
  const w = rig();
  const { line: other } = await w.open();
  other.fail();
  assert.equal(w.client.manage('one', { kind: 'pin' }), false);
  assert.ok(![...line.sent, ...other.sent].some((frame) => frame.tag === DISPATCH));
});

test('a decline carries words only where the computer takes them', async () => {
  const r = rig();
  const item = approvalItem('ask', 'Edit files\nsrc/a.ts');
  const takes = { ...liveFor('ask'), responseCapability: { type: 'live', supportsFeedback: true } };
  const { line } = await r.open(WAITING, [item], { requests: [takes] });
  const { key } = r.client.request()!;
  assert.equal(r.client.answer(key, 'accept', 'not this'), false);
  assert.equal(r.client.answer(key, 'decline', 'x'.repeat(4_097)), false);
  assert.equal(r.client.answer(key, 'decline', 'nul\0'), false);
  assert.equal(r.client.answer(key, 'decline', '  Run only the theme tests.  '), true);
  const { commandId, ...payload } = line.last(DISPATCH).payload;
  assert.ok(commandId);
  assert.deepEqual(payload, {
    type: 'runtime-request.respond', threadId: 'one', requestId: 'ask', decision: 'decline',
    feedback: 'Run only the theme tests.',
  });

  const old = rig();
  const opened = await old.open(WAITING, [item], { requests: [liveFor('ask')] });
  const shown = old.client.request()!;
  assert.equal(old.client.answer(shown.key, 'decline', 'words'), false, 'an older computer gets no words');
  assert.equal(old.client.answer(shown.key, 'decline', '   '), true);
  assert.equal(opened.line.last(DISPATCH).payload.feedback, undefined);
});

const GUEST_FEATURES = 'guest-v1, guest-proposals-v1';
const receipt = (id: string, text: string, state = 'pending') => ({
  proposalId: id, text, state, createdAt: '2027-01-01T10:31:02.115Z', decidedAt: null, reason: null,
});
const box = (proposals: Json[], more: Json = {}) => ({
  threadId: 'one', expiresAt: '2027-01-01T10:45:00.000Z', active: true,
  limits: { pending: 2, textBytes: 64 }, proposals, ...more,
});

async function guest(features = GUEST_FEATURES) {
  const r = rig({ permissions: ['orchestration:read'], features });
  await r.pair(['orchestration:read']);
  const line = r.online();
  r.client.select('one');
  line.thread(detail(ONE), MARK);
  return { ...r, line };
}

test('suggesting is off unless a guest’s link was for suggestions', async () => {
  const plain = await guest('guest-v1');
  assert.equal(plain.state().suggest, null);
  assert.ok(!plain.line.sent.some((frame) => String(frame.tag).startsWith('orbit.guest.')));
  assert.equal(plain.client.suggest.send(), false);
  assert.deepEqual(plain.state().grant!.permissions, ['orchestration:read', 'guest']);

  const member = rig({ features: 'guest-proposals-v1' });
  await member.pair();
  member.online();
  assert.equal(member.state().suggest, null, 'a session that isn’t a guest’s never suggests');
});

test('a suggestion goes out once, and a lost one is repeated only as itself', async () => {
  const g = await guest();
  assert.deepEqual(g.line.last('orbit.guest.proposals').payload, {});
  assert.match(g.state().grant!.permissions.join(), /guest-proposals/);
  g.line.chunk('orbit.guest.proposals', box([]));
  g.client.suggest.write('/deploy');
  assert.equal(g.client.suggest.canPropose(), false);
  g.client.suggest.write('tab\tis fine, bell\u0007 is not');
  assert.equal(g.client.suggest.canPropose(), false);
  g.client.suggest.write('x'.repeat(65));
  assert.equal(g.client.suggest.canPropose(), false);
  g.client.suggest.write('Please also run the Linux tests.');
  assert.equal(g.client.suggest.send(), true);
  assert.equal(g.client.suggest.send(), false, 'one at a time');
  const first = g.line.last('orbit.guest.propose');
  assert.equal(first.payload.threadId, 'one');
  assert.match(first.payload.proposalId, /^[A-Za-z0-9_-]{1,64}$/);
  assert.equal(first.payload.text, 'Please also run the Linux tests.');
  g.line.exit(first.id, refused({ _tag: 'OrbitGuestProposalError', reason: 'unknown', message: 'Unknown.' }));
  assert.equal(g.state().suggest!.proposal!.state, 'uncertain');
  assert.equal(g.client.suggest.send(), false, 'no new id after an unsure reply');
  assert.equal(g.client.suggest.again('other'), false);
  assert.equal(g.client.suggest.again(first.payload.proposalId), true);
  const again = g.line.last('orbit.guest.propose');
  assert.deepEqual(again.payload, first.payload);
  g.line.exit(again.id, refused({ _tag: 'OrbitGuestProposalError', reason: 'unknown', message: 'Unknown.' }));
  // The list settles it.
  g.line.chunk('orbit.guest.proposals', box([receipt(first.payload.proposalId, first.payload.text)]));
  assert.equal(g.state().suggest!.proposal, null);
  assert.equal(g.state().suggest!.draft, '');
  assert.equal(g.line.sent.filter((frame) => frame.tag === 'orbit.guest.propose').length, 2);
});

test('a refused suggestion keeps its text, and the owner’s limit holds new ones back', async () => {
  const g = await guest();
  g.line.chunk('orbit.guest.proposals', box([receipt('a', 'one')]));
  g.client.suggest.write('two');
  assert.equal(g.client.suggest.send(), true);
  g.line.exit(g.line.last('orbit.guest.propose').id, refused({ _tag: 'OrbitGuestProposalError', reason: 'busy', message: 'Too many.' }));
  assert.deepEqual([g.state().suggest!.proposal!.state, g.state().suggest!.draft], ['failed', 'two']);
  g.client.suggest.dismiss();
  g.line.chunk('orbit.guest.proposals', box([receipt('b', 'two'), receipt('a', 'one')]));
  assert.equal(g.client.suggest.canPropose(), false);
  assert.equal(g.client.suggest.withdraw('missing'), false);
  assert.equal(g.client.suggest.withdraw('a'), true);
  assert.equal(g.client.suggest.withdraw('a'), false, 'a second press sends nothing');
  assert.deepEqual(g.line.last('orbit.guest.withdraw').payload, { proposalId: 'a' });
  g.line.exit(g.line.last('orbit.guest.withdraw').id, success({ proposal: receipt('a', 'one', 'withdrawn') }));
  g.line.chunk('orbit.guest.proposals', box([receipt('b', 'two', 'sent'), receipt('a', 'one', 'withdrawn')]));
  assert.equal(g.client.suggest.canPropose(), true);
  g.line.chunk('orbit.guest.proposals', box([receipt('b', 'two', 'sent')], { active: false }));
  assert.equal(g.client.suggest.canPropose(), false, 'nothing after the session ends');
  assert.equal(g.client.suggest.withdraw('b'), false);
});

test('a new session inherits no suggestion', async () => {
  const g = await guest();
  g.line.chunk('orbit.guest.proposals', box([]));
  g.client.suggest.write('private');
  g.host.session = 'session-2';
  g.line.fail();
  g.clock.advance(1_000);
  await settle();
  assert.deepEqual(g.state().suggest, { box: null, draft: '', proposal: null, problem: '', withdrawing: [] });
});
