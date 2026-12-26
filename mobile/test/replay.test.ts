// Every recorded exchange, end to end through a fake socket.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { diffRows, fileRows } from '../src/present-changes.ts';
import { replay } from './replay.ts';
import {
  HELLO,
  HOST,
  KEY,
  STATUS,
  fixture,
  fixtureNames,
  rig,
  type Json,
  type Line,
  type Options,
  type Rig,
} from './support.ts';

const id = (n: number) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;

async function run(lines: Line[], options: Options = {}) {
  const r = rig(options);
  return { r, ...(await replay(r, lines)) };
}

const thread = (r: Rig, name = 'thread-1') => r.client.getState().open[name]!;
const turns = (r: Rig, name?: string) =>
  thread(r, name).turns.map((turn) => [turn.id, turn.state]);
const refusal = (r: Rig) => {
  const state = r.connection();
  assert.equal(state.phase, 'refused');
  return state.phase === 'refused' ? state.refusal : undefined;
};

const scenarios: Record<string, (lines: Line[]) => Promise<void>> = {
  async pair(lines) {
    const { r, results, extra } = await run(lines, { paired: false });
    assert.deepEqual(extra, []);
    assert.equal(results[0], null);
    assert.deepEqual(r.client.getState().host, { name: HOST.name });
    assert.equal(r.client.getState().threads[0]?.title, 'Add a dark mode toggle');
    assert.match([...r.secrets.values()].join(), new RegExp(KEY));
    assert.doesNotMatch([...r.data.values()].join(), new RegExp(KEY));
  },
  async 'pair-wrong-code'(lines) {
    // The app never reuses a refused connection, so the second try is a new one.
    const again = [...lines.slice(0, 3), lines[0]!, ...lines.slice(3)];
    const { r, results, extra } = await run(again, { paired: false });
    assert.deepEqual(extra, []);
    assert.deepEqual(
      results.map((result) => (result as { code: string }).code),
      ['bad_code', 'too_many_attempts'],
    );
    assert.equal(r.client.getState().host, null);
    assert.equal(r.secrets.size, 0);
  },
  async 'sign-in'(lines) {
    const { r, extra } = await run(lines);
    assert.deepEqual(extra, []);
    assert.equal(r.connection().phase, 'connected');
  },
  async 'removed-device'(lines) {
    const again = lines.findIndex((line, i) => i > 0 && line.message.type === 'hello');
    for (const part of [lines.slice(0, again), lines.slice(again)]) {
      const { r, extra } = await run(part);
      assert.deepEqual(extra, []);
      assert.equal(refusal(r)?.code, 'device_removed');
      assert.equal(r.client.getState().host, null);
      assert.deepEqual(r.client.getState().threads, []);
      assert.equal(r.secrets.size + r.data.size, 0);
      r.clock.advance(600_000);
      assert.equal(r.sockets.length, 1);
    }
  },
  async 'thread-list'(lines) {
    const { r, extra } = await run(lines);
    assert.deepEqual(extra, []);
    const { threads, spaces } = r.client.getState();
    const list = lines.find((line) => line.message.type === 'list')!.message;
    const put = lines.filter((line) => line.message.type === 'put_thread');
    const removed = lines.filter((line) => line.message.type === 'remove_thread');
    const expected = new Map<string, Json>(list.threads.map((t: Json) => [t.id, t]));
    for (const line of put) expected.set(line.message.thread.id, line.message.thread);
    for (const line of removed) expected.delete(line.message.thread);
    assert.deepEqual(threads, [...expected.values()]);
    assert.ok(spaces.length > 0);
    assert.equal(r.client.getState().listLive, false, 'it was unwatched');
  },
  async 'stream-reply'(lines) {
    const { r, extra } = await run(lines);
    assert.deepEqual(extra, []);
    assert.deepEqual(turns(r), [
      ['1', 'completed'],
      ['2', 'completed'],
    ]);
    assert.deepEqual(
      thread(r).turns[1]!.items.map((item) => [item.kind, 'text' in item ? item.text : item.name]),
      [
        ['thinking', 'The toggle belongs in settings.'],
        ['text', "I'll add the toggle to the settings page."],
        ['tool', 'Edit files'],
      ],
    );
    assert.equal(thread(r).live, true);
    assert.deepEqual(r.client.getState().outbox, []);
  },
  async 'load-earlier'(lines) {
    const { r, extra } = await run(lines);
    assert.deepEqual(extra, []);
    assert.deepEqual(turns(r), [
      ['1', 'completed'],
      ['2', 'completed'],
    ]);
    assert.equal(thread(r).earlier, false);
  },
  async 'start-thread'(lines) {
    const { r, results, extra, id: actual } = await run(lines);
    assert.deepEqual(extra, []);
    const models = results.find(
      (result) => (result as Json | undefined)?.result?.kind === 'models',
    ) as Json;
    assert.deepEqual(
      models.result.groups.map((group: Json) => [group.name, group.state]),
      [
        ['Claude', 'ready'],
        ['Codex', 'failed'],
      ],
    );
    assert.equal(thread(r, 'thread-4').turns[0]?.prompt_id, actual(id(4)));
    assert.equal(thread(r, 'thread-4').status?.state, 'running');
    assert.deepEqual(r.client.getState().outbox, [], 'the turn has the text');
  },
  async 'permission-allowed'(lines) {
    const { r, results, extra } = await run(lines);
    assert.deepEqual(extra, []);
    assert.equal((results.at(-1) as Json).kind, 'result');
    assert.deepEqual(thread(r).status?.requests, []);
  },
  async 'permission-denied'(lines) {
    const { r, extra } = await run(lines);
    assert.deepEqual(extra, []);
    const tool = thread(r).turns[1]!.items[0]!;
    assert.equal(tool.kind === 'tool' && tool.state, 'failed');
  },
  async 'permission-closed'(lines) {
    const { results, extra } = await run(lines);
    assert.deepEqual(extra, []);
    assert.equal((results.at(-1) as Json).error.code, 'request_closed');
  },
  async 'question-answered'(lines) {
    const { r, extra } = await run(lines);
    assert.deepEqual(extra, []);
    assert.deepEqual(thread(r).status?.requests, []);
  },
  async 'prompt-queued'(lines) {
    const queuedAt = lines.findIndex((line) => line.message.result?.kind === 'queued');
    const half = await run(lines.slice(0, queuedAt + 1));
    assert.deepEqual(
      half.r.client.getState().outbox.map((item) => [item.state, item.message.text]),
      [['queued', 'Then update the docs.']],
    );
    const { r, extra } = await run(lines);
    assert.deepEqual(extra, []);
    assert.deepEqual(turns(r).at(-1), ['3', 'running']);
    assert.deepEqual(r.client.getState().outbox, []);
  },
  async stop(lines) {
    const { r, results, extra } = await run(lines);
    assert.deepEqual(extra, []);
    assert.deepEqual(turns(r).at(-1), ['2', 'interrupted']);
    assert.equal((results.at(-1) as Json).error.code, 'turn_ended');
  },
  async organize(lines) {
    const { r, results, extra } = await run(lines);
    assert.deepEqual(extra, []);
    assert.deepEqual(r.client.getState().computers[0]!.features, ['organize', 'changes']);
    const [thread] = r.client.getState().threads;
    assert.deepEqual(
      [thread!.title, thread!.pinned, thread!.settled, thread!.archived],
      ['Find the theme', true, true, false],
    );
    const refused = results.filter((result) => (result as Json | undefined)?.kind === 'error');
    assert.deepEqual(refused.map((result) => (result as Json).error.code), ['archived']);
  },
  async changes(lines) {
    const { results, extra } = await run(lines);
    assert.deepEqual(extra, []);
    const [list, ...read] = results as Json[];
    assert.equal(fileRows(list!.result.files).length, 5 + 3);
    const shown = read.map((reply) => reply.result && diffRows(reply.result.diff).length);
    assert.deepEqual(shown, [5, 4, 0, undefined]);
    assert.equal(read.at(-1)!.error.code, 'not_found');
  },
  async boards(lines) {
    const { r, results, extra } = await run(lines);
    assert.deepEqual(extra.map((message) => message.op), ['watch_threads']);
    assert.deepEqual(r.client.getState().boards, []);
    assert.equal(r.client.getState().computers[0]!.username, 'sami');
    assert.ok(results.some((result) => result instanceof Map && result.get('main').kind === 'result'));
    const { r: before } = await run(lines.slice(0, -1));
    const [board] = before.client.getState().boards;
    assert.deepEqual(
      board!.tasks.map((task) => [task.by.name, task.state, task.replies]),
      [
        ['Claude builder', 'ready', 1],
        ['Codex PR tester', 'working', 1],
      ],
    );
  },
  async 'board-posts'(lines) {
    const { r, extra } = await run(lines);
    assert.deepEqual(extra, []);
    const { places } = r.client.getState();
    assert.deepEqual(
      places['space-1#main']!.posts.slice(0, 3).map((post) => [post.id, post.kind]),
      [
        [1, 'text'],
        [4, 'task'],
        [5, 'task'],
      ],
    );
    assert.equal(places['space-1#main']!.earlier, false);
    assert.equal(places['space-1#5']!.posts.at(-1)!.by.provider, 'codex');
    assert.equal(places['space-1#99']!.error?.code, 'not_found');
  },
  async 'board-post'(lines) {
    const { r, extra } = await run(lines);
    assert.deepEqual(extra, []);
    assert.equal(r.client.getState().places['space-1#5']!.posts.at(-1)!.text, 'Yes, please.');
    assert.deepEqual(r.client.getState().outbox, []);
  },
  async 'board-post-actions'(lines) {
    const { r, results, extra } = await run(lines);
    assert.deepEqual(extra, []);
    const post = r.client.getState().places['space-1#5']!.posts.at(-1)!;
    assert.equal(post.removed, true);
    assert.equal(post.text, '');
    assert.ok(results.some((result) => (result as Json)?.kind === 'result'));
  },
  async 'board-repeated-post'(lines) {
    // Here the connection ends before the phone hears that the post arrived.
    const put = lines.findIndex((line) => line.message.type === 'put_post');
    const { r, extra } = await run(lines.toSpliced(put - 1, 2));
    assert.deepEqual(extra, []);
    const { posts } = r.client.getState().places['space-1#5']!;
    assert.equal(posts.filter((post) => post.text === 'Yes, please.').length, 1);
    assert.deepEqual(r.client.getState().outbox, []);
  },
  async 'board-choice'(lines) {
    const { r, results, extra } = await run(lines);
    assert.deepEqual(extra.map((message) => message.op), ['watch_threads']);
    assert.equal((results.at(-1) as Json).kind, 'result');
    assert.deepEqual(r.client.getState().boards[0]!.questions, []);
    const { posts } = r.client.getState().places['space-1#main']!;
    assert.deepEqual(posts.flatMap((post) => ('choice' in post ? [post.choice] : [])), [0, 0]);
  },
  async 'board-choice-late'(lines) {
    const { results, extra } = await run(lines);
    assert.deepEqual(extra.map((message) => message.op), ['watch_threads']);
    assert.equal((results.at(-1) as Json).error.code, 'request_closed');
  },
  async 'paused-queue'(lines) {
    const { r, results, extra } = await run(lines);
    assert.deepEqual(extra, []);
    assert.deepEqual(turns(r).at(-1), ['3', 'running']);
    assert.deepEqual(thread(r).status?.queue, { paused: false, prompts: [] });
    assert.equal((results.at(-1) as Json).error.code, 'not_found');
  },
  async 'start-fresh'(lines) {
    const before = await run(lines.slice(0, lines.findIndex((l) => l.message.op === 'start_fresh')));
    assert.equal(thread(before.r).status?.lost_session, '2');
    const { r, extra } = await run(lines);
    assert.deepEqual(extra, []);
    assert.equal(thread(r).status?.lost_session, undefined);
  },
  async 'settings-changed'(lines) {
    const { r, extra } = await run(lines);
    assert.deepEqual(extra, []);
    assert.deepEqual(
      r.client.getState().outbox.map((item) => [item.state, item.error?.code, item.message.text]),
      [['not_sent', 'settings_changed', 'Add a toggle for it.']],
    );
  },
  async 'allowed-for-session'(lines) {
    const { r, extra } = await run(lines);
    assert.deepEqual(extra, []);
    const status = thread(r).status!;
    assert.equal(status.settings.permissions, 'manual');
    assert.equal(status.allowed_for_session, true);
    assert.deepEqual(status.requests, []);
    assert.deepEqual(r.client.getState().outbox, []);
  },
  async 'permissions-changed'(lines) {
    const { r, extra } = await run(lines);
    assert.deepEqual(extra, []);
    const status = thread(r).status!;
    assert.equal(status.settings.permissions, 'manual');
    assert.equal(status.running_permissions, 'bypass');
    assert.deepEqual(
      r.client.getState().outbox.map((item) => [item.state, item.error?.code]),
      [['not_sent', 'settings_changed']],
    );
  },
  async 'reconnect-changes'(lines) {
    const { r, extra } = await run(lines);
    assert.deepEqual(extra, []);
    assert.deepEqual(turns(r).at(-1), ['2', 'completed']);
    const item = thread(r).turns[1]!.items[0]!;
    assert.equal(item.kind === 'text' && item.text, 'Two tests failed. I fixed both.');
  },
  async 'reconnect-snapshot'(lines) {
    const { r, extra } = await run(lines);
    assert.deepEqual(extra, []);
    assert.deepEqual(turns(r).at(-1), ['2', 'abandoned']);
    assert.equal(thread(r).cursor?.run, 'run-9d02');
  },
  async 'repeated-prompt'(lines) {
    const { r, extra } = await run(lines);
    // The app asks what happened before the user sends again.
    assert.deepEqual(
      extra.map((message) => message.op),
      ['outcome'],
    );
    assert.deepEqual(turns(r), [
      ['1', 'completed'],
      ['2', 'running'],
    ]);
    assert.deepEqual(r.client.getState().outbox, []);
  },
  async outcome(lines) {
    // A prompt from an earlier run of the app, which the computer never got.
    const settings = { model: { provider: 'claude' }, permissions: 'manual' };
    const data = new Map([
      [
        'outbox.v1',
        JSON.stringify([
          {
            id: id(99),
            state: 'sending',
            message: {
              op: 'send_prompt',
              thread: 'thread-1',
              text: 'Old.',
              settings,
              seen: settings,
            },
          },
        ]),
      ],
    ]);
    const { r, extra, id: actual } = await run(lines, { data });
    assert.deepEqual(
      extra.map((message) => [message.op, message.of]),
      [['outcome', id(99)]],
    );
    assert.deepEqual(
      r.client.getState().outbox.map((item) => [item.id, item.state]),
      [
        [id(99), 'unknown'],
        [actual(id(3)), 'started'],
      ],
    );
  },
  async unpair(lines) {
    const { r, results, extra } = await run(lines);
    assert.deepEqual(extra, []);
    assert.deepEqual(results.at(-1), { confirmed: true });
    assert.equal(r.client.getState().host, null);
    assert.equal(r.secrets.size + r.data.size, 0);
    assert.equal(r.connection().phase, 'stopped');
  },
  async 'version-mismatch'(lines) {
    // The recorded app is newer than this one, so only its version differs.
    const own = lines.map((line) =>
      line.message.op === 'sign_in' ? { ...line, message: { ...line.message, protocol: 1 } } : line,
    );
    const { r, extra } = await run(own);
    assert.deepEqual(extra, []);
    assert.deepEqual(refusal(r), {
      code: 'version_mismatch',
      update: 'computer',
      message: 'Update Globe on your computer.',
    });
    r.clock.advance(600_000);
    assert.equal(r.sockets.length, 1);
  },
};

test('every recorded exchange has a replay', () => {
  assert.deepEqual(Object.keys(scenarios).sort(), fixtureNames);
});

for (const name of fixtureNames) {
  test(`replays ${name}`, () => scenarios[name]!(fixture(name)));
}

test('a drop during a reply ends with the same thread as no drop', async () => {
  const lines = fixture('stream-reply');
  const smooth = await run(lines);
  const final = thread(smooth.r);
  const reply = lines.findIndex((line) => line.message.result?.kind === 'started');
  const pushes = lines.slice(reply + 1).map((line) => line.message);
  const changes = pushes.filter((message) => message.type === 'changes');
  const status = pushes.findLast((message) => message.type === 'status')!;

  for (let got = 0; got <= pushes.length; got += 1) {
    const { r, id: actual } = await run(lines.slice(0, reply + 1 + got));
    r.socket().fail();
    r.clock.advance(250);
    r.socket().receive(HELLO);
    r.socket().reply('sign_in');
    const watch = r.socket().last('watch_thread');
    r.socket().reply('watch_thread');
    // The computer sends what came after the cursor, all in one message.
    const missed = changes.filter((message) => message.cursor.seq > watch.after.seq);
    const sent = actual(id(3));
    const rest = JSON.parse(JSON.stringify(missed).replaceAll(id(3), sent));
    r.socket().receive({
      type: 'changes',
      watch: watch.id,
      cursor: missed.at(-1)?.cursor ?? watch.after,
      changes: rest.flatMap((message: Json) => message.changes),
    });
    r.socket().receive({ ...status, watch: watch.id });

    const dropped = JSON.parse(JSON.stringify(thread(r)).replaceAll(sent, actual(id(3))));
    const expected = JSON.parse(
      JSON.stringify(final).replaceAll(smooth.id(id(3)), actual(id(3))),
    );
    assert.deepEqual(dropped, expected, `dropped after ${got} pushes`);
  }
});

test('changes that do not follow the cursor are never applied', async () => {
  const r = rig();
  r.client.start();
  r.signIn();
  r.client.openThread('thread-1');
  const first = r.socket().last('watch_thread').id;
  const turn = {
    id: '1',
    state: 'running',
    items: [{ id: '1', kind: 'text', text: 'One', state: 'streaming' }],
  };
  const append = { change: 'append', turn: '1', item: '1', text: ' two' };
  const snapshot = { type: 'snapshot', turns: [turn], earlier: false };
  r.socket().receive({ ...snapshot, watch: first, cursor: { run: 'a', seq: 5 } });

  const wrong = [
    { run: 'b', seq: 6 },
    { run: 'a', seq: 4 },
    { run: 'a', seq: 5 },
  ];
  for (const cursor of wrong) {
    const watch = r.socket().last('watch_thread').id;
    r.socket().receive({ ...snapshot, watch, cursor: { run: 'a', seq: 5 } });
    r.socket().receive({ type: 'changes', watch, cursor, changes: [append] });
    assert.equal(r.socket().last('unwatch').watch, watch);
    const again = r.socket().last('watch_thread');
    assert.notEqual(again.id, watch);
    assert.equal(again.after, undefined, 'the new watch starts from a snapshot');
    assert.deepEqual(r.client.getState().open['thread-1']!.turns, [turn]);
  }
  // A push of an ended watch changes nothing either.
  r.socket().receive({ type: 'status', watch: first, status: { ...STATUS, state: 'error' } });
  assert.equal(r.client.getState().open['thread-1']!.status, null);
});
