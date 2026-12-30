import assert from 'node:assert/strict';
import test from 'node:test';
import { placeKey } from '../src/boards.ts';
import { HELLO, rig, settle, type Json, type Options, type Rig } from './support.ts';

const MAIN = { kind: 'main', name: 'Claude Orchestrator', provider: 'claude' };
const USER = { kind: 'user', name: 'sam' };
const board = (extra: Json = {}): Json => ({
  space: 'space-1',
  username: 'sam',
  paused: false,
  main: { state: 'idle', thread: 'thread-1', by: MAIN },
  questions: [],
  mentions: [],
  tasks: [],
  ...extra,
});
const post = (id: number, extra: Json = {}): Json => ({
  id,
  at_ms: id * 1000,
  by: MAIN,
  kind: 'text',
  text: `Post ${id}`,
  removed: false,
  ...extra,
});
const HERE = placeKey('space-1');

function signIn(r: Rig, features = ['board']) {
  r.socket().receive({ ...HELLO, features });
  r.socket().reply('sign_in');
}

/** A computer with boards, and `#main-chat` open. */
function open(options: Options = {}, posts = [post(1)], earlier = false) {
  const r = rig(options);
  r.client.start();
  signIn(r);
  const close = r.client.openPlace('space-1');
  r.socket().receive({ type: 'posts', watch: r.socket().last('watch_posts').id, posts, earlier });
  return { ...r, close, texts: () => r.client.getState().places[HERE]?.posts.map((one) => one.text) };
}

const put = (r: Rig, one: Json) =>
  r.socket().receive({ type: 'put_post', watch: r.socket().last('watch_posts').id, post: one });

const reconnect = (r: Rig) => {
  r.socket().fail();
  r.clock.advance(1_000);
  signIn(r);
};

test('a computer without boards is asked for none', () => {
  const r = rig();
  r.client.start();
  signIn(r, ['organize']);
  r.client.openList();
  r.client.openPlace('space-1');
  assert.deepEqual(r.socket().sent.map((one) => one.op), ['sign_in', 'watch_threads']);
});

test('the boards are there after a restart, and gone with an older Globe', () => {
  const r = rig();
  r.client.start();
  signIn(r);
  r.client.openList();
  const watch = r.socket().last('watch_boards').id;
  r.socket().receive({ type: 'boards', watch, username: 'sam', boards: [board()] });
  const again = rig({ secrets: r.secrets, data: r.data });
  assert.equal(again.client.getState().boards[0]?.main.by.name, 'Claude Orchestrator');
  assert.equal(again.client.getState().computers[0]!.username, 'sam');
  again.client.start();
  signIn(again, []);
  assert.deepEqual(again.client.getState().boards, []);
});

test('words of a newer computer do no harm', () => {
  const r = open({}, [
    post(1, { kind: 'poll', of: 3 }),
    post(2, { kind: 'state', state: 'paused' }),
    post(3, { by: { kind: 'robot', name: 'Later', provider: 'later' } }),
  ]);
  const posts = r.client.getState().places[HERE]!.posts;
  assert.deepEqual(
    posts.map((one) => [one.kind, one.by.kind, 'state' in one && one.state]),
    [
      ['unknown', 'main', false],
      ['state', 'main', 'unknown'],
      ['text', 'unknown', false],
    ],
  );
});

test('posts come in their order, change in place, and older ones by page', async () => {
  const r = open({}, [post(5), post(6)], true);
  put(r, post(9));
  put(r, post(8));
  put(r, post(6, { text: '', removed: true }));
  put(r, post(2));
  assert.deepEqual(r.texts(), ['Post 5', '', 'Post 8', 'Post 9']);
  const loading = r.client.loadEarlierPosts('space-1');
  assert.equal(r.socket().last('load_earlier_posts').before, 5);
  r.socket().reply('load_earlier_posts', {
    kind: 'earlier_posts',
    posts: [post(1), post(2)],
    earlier: false,
  });
  await loading;
  assert.deepEqual(r.texts(), ['Post 1', 'Post 2', 'Post 5', '', 'Post 8', 'Post 9']);
  assert.equal(r.client.getState().places[HERE]!.earlier, false);
});

test('after a reconnect, loaded pages stay unless something is missing between', () => {
  const r = open({}, [post(1), post(2), post(3)]);
  const page = (posts: Json[]) => {
    reconnect(r);
    assert.equal(r.client.getState().places[HERE]!.live, false);
    const watch = r.socket().last('watch_posts').id;
    r.socket().receive({ type: 'posts', watch, posts, earlier: true });
  };
  page([post(3), post(4)]);
  assert.deepEqual(r.texts(), ['Post 1', 'Post 2', 'Post 3', 'Post 4']);
  page([post(7), post(8)]);
  assert.deepEqual(r.texts(), ['Post 7', 'Post 8']);
});

test('a post is kept until its place shows it', () => {
  const r = open();
  const id = r.client.sendPost('space-1', undefined, 'Go on.')!;
  assert.deepEqual(r.socket().last('post'), { id, op: 'post', space: 'space-1', text: 'Go on.' });
  r.socket().reply('post');
  assert.equal(r.client.getState().outbox[0]?.state, 'started');
  put(r, post(2, { by: USER, text: 'Go on.', post_id: id }));
  assert.deepEqual(r.client.getState().outbox, []);
});

test('a post whose reply was lost goes again only if the person says so', () => {
  const r = open();
  const id = r.client.sendPost('space-1', 12, 'Go on.')!;
  reconnect(r);
  assert.equal(r.client.getState().outbox[0]?.state, 'unknown');
  assert.ok(!r.socket().sent.some((one) => one.op === 'post' || one.op === 'outcome'));
  assert.equal(r.client.sendAgain(id), id);
  assert.deepEqual(r.socket().last('post'), { id, op: 'post', space: 'space-1', task: 12, text: 'Go on.' });
  // Nobody looks at the task, so there is nothing to wait for.
  r.socket().reply('post');
  assert.deepEqual(r.client.getState().outbox, []);
});

test('a post whose reply was lost is settled when its place shows it', () => {
  const r = open();
  const id = r.client.sendPost('space-1', undefined, 'Go on.')!;
  reconnect(r);
  const watch = r.socket().last('watch_posts').id;
  const posts = [post(1), post(2, { by: USER, text: 'Go on.', post_id: id })];
  r.socket().receive({ type: 'posts', watch, posts, earlier: false });
  assert.deepEqual(r.client.getState().outbox, []);
});

test('a post that is too long stays here with the reason', () => {
  const r = open();
  r.client.sendPost('space-1', undefined, 'é'.repeat(8193));
  assert.equal(r.client.getState().outbox[0]?.error?.code, 'too_large');
  assert.ok(!r.socket().sent.some((one) => one.op === 'post'));
});

test('replies and marks use the board actions advertised by the computer', async () => {
  const r = open();
  assert.equal(r.client.sendPost('space-1', undefined, 'Before support', 1), null);
  assert.equal(r.client.getState().outbox.length, 0);
  assert.deepEqual(await r.client.markPost('space-1', { op: 'pin_post', post: 1, on: true }), { kind: 'not_sent' });

  r.socket().fail();
  r.clock.advance(1_000);
  signIn(r, ['board', 'board_actions']);
  const id = r.client.sendPost('space-1', undefined, 'A reply', 1);
  assert.deepEqual(r.socket().last('post'), { id, op: 'post', space: 'space-1', text: 'A reply', reply: 1 });
  const pinned = r.client.markPost('space-1', { op: 'pin_post', post: 1, on: true });
  assert.equal(r.socket().last('pin_post').post, 1);
  r.socket().reply('pin_post');
  assert.equal((await pinned).kind, 'result');
  put(r, post(1, { details: { pinned: true, seen: ['Claude Builder'], reactions: ['👍'] } }));
  assert.deepEqual(r.client.getState().places[HERE]?.posts[0]?.details?.seen, ['Claude Builder']);
});

test('a question is answered once', async () => {
  const r = open();
  const answer = r.client.choose('space-1', 41, 1);
  assert.equal(r.client.choose('space-1', 41, 0), null);
  const { op, question, choice } = r.socket().last('choose');
  assert.deepEqual([op, question, choice], ['choose', 41, 1]);
  r.socket().refuse('choose', 'request_closed');
  const reply = await answer;
  assert.ok(reply?.kind === 'error' && reply.error.code === 'request_closed');
  assert.deepEqual(r.client.getState().acts, []);
});

test('a lost answer didn’t count if its question is still open', async () => {
  for (const open of [true, false]) {
    const r = rig();
    r.client.start();
    signIn(r);
    r.client.openList();
    const answer = r.client.choose('space-1', 41, 1);
    reconnect(r);
    const questions = open ? [{ id: 41, by: MAIN, text: 'Merge it?', options: ['Yes', 'No'], at_ms: 1 }] : [];
    const watch = r.socket().last('watch_boards').id;
    r.socket().receive({ type: 'boards', watch, username: 'sam', boards: [board({ questions })] });
    assert.equal((await answer)?.kind, open ? 'error' : 'lost');
    assert.deepEqual(r.client.getState().acts, []);
    assert.ok(!r.socket().sent.some((one) => one.op === 'choose' || one.op === 'outcome'));
  }
});

test('the name goes to each computer that has none, and not where it was skipped', async () => {
  const r = rig();
  r.client.start();
  signIn(r);
  r.client.openList();
  const boards = (username?: string) =>
    r.socket().receive({
      type: 'boards',
      watch: r.socket().last('watch_boards').id,
      username,
      boards: [board()],
    });
  const named = () => r.socket().sent.filter((one) => one.op === 'set_username');
  boards();
  assert.equal(r.client.getState().username, null);
  r.client.skipUsername();
  boards();
  assert.deepEqual(named(), []);
  const told = r.client.setUsername('sam');
  await settle();
  r.socket().reply('set_username');
  assert.deepEqual([...(await told).values()].map((reply) => reply.kind), ['result']);
  boards();
  assert.deepEqual(named().map((one) => one.username), ['sam', 'sam']);
  boards('sam');
  assert.equal(named().length, 2);
});

test('a mention waits until its place was on the screen, also over a restart', () => {
  const r = rig();
  r.client.start();
  signIn(r);
  r.client.openList();
  const watch = r.socket().last('watch_boards').id;
  const told = (id: number, task?: number) => ({ id, task, by: MAIN, text: '@sam', at_ms: id });
  const show = (mentions: Json[]) =>
    r.socket().receive({ type: 'put_board', watch, board: board({ mentions }) });
  r.socket().receive({ type: 'boards', watch, username: 'sam', boards: [board()] });
  show([told(3), told(4, 2)]);
  r.client.seePlace('space-1');
  assert.deepEqual(r.client.getState().seen, { 'space-1': [3] });
  // The one that the computer no longer lists is forgotten.
  show([told(4, 2), told(6)]);
  r.client.seePlace('space-1', 2);
  assert.deepEqual(r.client.getState().seen, { 'space-1': [4] });
  const again = rig({ secrets: r.secrets, data: r.data });
  assert.deepEqual(again.client.getState().seen, { 'space-1': [4] });
});

test('two computers never share a board or a place', () => {
  const pairings = ['main', 'p.two'].map((member, n) => ({
    member,
    url: `wss://computer-${n}.example-tailnet.ts.net/ws`,
    hostId: `host-${n}`,
    hostName: member,
    device: 'device-1',
    key: 'example-device-key-not-real',
  }));
  const secrets = new Map([['globe.pairing', JSON.stringify(pairings)]]);
  const r = rig({ secrets, paired: false });
  r.client.start();
  r.client.openList();
  const [one, two] = r.sockets;
  [one!, two!].forEach((socket, n) => {
    socket.receive({ ...HELLO, features: ['board'], host: { id: `host-${n}`, name: 'x' } });
    socket.reply('sign_in');
    const watch = socket.last('watch_boards').id;
    const tasks = [{ id: 1, name: 'a', seat: 'a', title: 'A', state: 'working', running: true, thread: 'thread-2', needs_attention: false, by: MAIN, replies: 0 }];
    socket.receive({ type: 'boards', watch, username: 'sam', boards: [board({ tasks })] });
  });
  const { boards } = r.client.getState();
  assert.deepEqual(boards.map((b) => b.space), ['space-1', 'at:p.two/space-1']);
  assert.equal(boards[1]!.tasks[0]!.thread, 'at:p.two/thread-2');
  r.client.openPlace('at:p.two/space-1', 1);
  assert.equal(two!.last('watch_posts').space, 'space-1');
  assert.ok(placeKey('at:p.two/space-1', 1) in r.client.getState().places);
});

test('a cached question stays read-only until the new connection sends its own board list', () => {
  const r = rig();
  r.client.start();
  signIn(r);
  r.client.openList();
  const watch = r.socket().last('watch_boards').id;
  const questions = [{ id: 41, by: MAIN, text: 'Continue?', options: ['Yes', 'No'], at_ms: 1 }];
  const first = { type: 'boards', watch, username: 'sam', boards: [board({ questions })] };
  r.socket().receive(first);
  const live = () => r.client.getState().computers[0]?.boardsLive;
  assert.equal(live(), true);
  reconnect(r);
  assert.equal(r.client.getState().boards[0]?.questions.length, 1);
  assert.equal(live(), false);
  r.socket().receive(first);
  assert.equal(live(), false, 'an old watch cannot re-enable a choice');
  r.socket().receive({ ...first, watch: r.socket().last('watch_boards').id, boards: [board()] });
  assert.equal(live(), true);
  assert.equal(r.client.getState().boards[0]?.questions.length, 0);
});
