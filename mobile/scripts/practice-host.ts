// A stand-in for Globe on 127.0.0.1, for trying the app's screens. All threads
// are invented. It is a developer tool and not part of the app.
//
//   node scripts/practice-host.ts            then pair with the link it prints
//   curl 127.0.0.1:8787/drop                 or any command listed in `commands`
//
// A prompt that says "permission", "question" or "slow" makes the reply do that.

import { randomUUID } from 'node:crypto';
import { createServer } from 'node:http';
import { WebSocketServer, type WebSocket } from 'ws';
import type {
  Change,
  Item,
  Settings,
  Space,
  Thread,
  Turn,
  TurnHeader,
} from '../src/protocol.ts';

const PORT = Number(process.env.PORT ?? 8787);
const CODE = 'ABCD2345EFGH';
const PAGE = 20;

type Request = Record<string, unknown> & { id: string; kind: 'permission' | 'question' };
type State = {
  summary: Thread;
  turns: Turn[];
  settings: Settings;
  queue: { id: string; text: string }[];
  requests: Request[];
  seq: number;
  log: { seq: number; changes: Change[] }[];
};

const spaces: Space[] = [
  space('space-1', 'paper-planes', 'PP', ['#ffaf8c', '#bba6ff'], 'opus'),
  space('space-2', 'tides', '☾', ['#7df2d5', '#81caff'], 'sonnet'),
  space('space-3', 'seed-library', '✿', ['#b9eb91', '#7df2d5'], 'opus'),
];
function space(id: string, name: string, symbol: string, colors: string[], model: string): Space {
  return { id, name, symbol, colors, model: { provider: 'claude', id: model } };
}

const models = [
  {
    name: 'Claude',
    state: 'ready',
    models: ['opus', 'sonnet', 'haiku'].map((id) => ({
      model: { provider: 'claude', id },
      name: id[0]!.toUpperCase() + id.slice(1),
      efforts: id === 'haiku' ? [] : ['low', 'medium', 'high'],
      ...(id === 'haiku' ? {} : { effort_if_unset: 'high' }),
      older: false,
    })),
  },
  { name: 'Codex', state: 'failed', reason: 'Not installed on this computer.', models: [] },
];

const GUIDE = `## How the theme works

The theme is **two colors** and a grain. It lives in \`theme.rs\` and every space has its own.

1. A space picks a *top* and a *bottom* hue.
2. The window paints a gradient between them.
   - The darker tone carries white type.
   - The brighter one lights the controls.

\`\`\`rust
pub fn for_space(i: usize) -> Self {
    let pairs = [(Hue::Coral, Hue::Iris), (Hue::Lagoon, Hue::Ocean), (Hue::Rose, Hue::Slate)];
    let (top, bottom) = pairs[i % pairs.len()];
    Self { top, bottom, grain: Grain::default() }
}
\`\`\`

| Hue | Dark | Bright |
| --- | --- | ---: |
| Coral | \`#995349\` | \`#ffaf8c\` |
| Iris | \`#544495\` | \`#bba6ff\` |

> Grain is fixed to the window, so it does not scroll with the text.

See [the color notes](https://example.com/colors?theme=coral&grain=50) &mdash; and ![a swatch](https://example.com/swatch.png). Raw <b>HTML</b> stays as text.`;

const answerText = (prompt: string) =>
  `I looked at it. Here is what I did for “${prompt.slice(0, 60)}”.\n\n` +
  'The change is small: one function, one test. ' +
  'I kept the old behavior for saved files, so nothing you have is rewritten.\n\n' +
  '```sh\ncargo test --locked -p globe-core -- --nocapture theme::tests::every_hue_has_two_colors\n```\n\n' +
  '- The test passes.\n- Nothing else changed.\n\nTell me if you want the same for the sidebar.';

const tool = (id: string, output: string, shortened = false): Item => ({
  id,
  kind: 'tool',
  name: 'Bash',
  input: 'cargo test --locked -p globe-core',
  state: 'done',
  output,
  shortened,
});

function done(id: string, prompt: string, text: string): Turn {
  return {
    id,
    prompt,
    state: 'completed',
    items: [
      { id: `${id}-1`, kind: 'thinking', text: 'Read the file first, then change it.', state: 'done' },
      tool(`${id}-2`, 'running 12 tests\ntest theme::tests::every_hue_has_two_colors ... ok\n\ntest result: ok. 12 passed', Number(id) % 3 === 0),
      { id: `${id}-3`, kind: 'text', text, state: 'done' },
    ],
  };
}

const COMMAND = `set -euo pipefail
# Rebuild the theme tables and check them
python3 scripts/make_palette.py --hues coral,iris,lagoon,ocean,rose,slate --out crates/globe/src/palette.rs
cargo test --locked -p globe-core -- --nocapture theme
git diff --stat`;

const permission = (): Request => ({
  id: `request-${randomUUID().slice(0, 8)}`,
  kind: 'permission',
  deny_text: 'sent',
  tool: 'Bash',
  input: { command: COMMAND, description: 'Rebuild the theme tables' },
  description: 'Rebuild the theme tables',
});

const question = (): Request => ({
  id: `request-${randomUUID().slice(0, 8)}`,
  kind: 'question',
  deny_text: 'queued',
  questions: [
    {
      text: 'Which color should the toggle use?',
      header: 'Color',
      options: [{ label: 'Coral', description: 'Matches the first space' }, { label: 'Iris' }],
      multi_select: false,
    },
    {
      text: 'Where should it appear?',
      options: [{ label: 'Settings' }, { label: 'Toolbar' }, { label: 'Command bar' }],
      multi_select: true,
    },
  ],
});

let run = `run-${randomUUID().slice(0, 4)}`;
let threads = new Map<string, State>();
const outcomes = new Map<string, object>();
/** Whether the computer still lists the phone, and the version it speaks. */
let paired = false;
let version = { min: 1, max: 1 };
let down = false;
let lose = false;

function add(id: string, spaceId: string, title: string, turns: Turn[], extra: Partial<Thread> = {}) {
  const state: State = {
    summary: {
      id,
      space: spaceId,
      title,
      branch: `globe/${title.toLowerCase().replace(/[^a-z]+/g, '-').slice(0, 24)}`,
      state: 'done',
      pinned: false,
      settled: false,
      archived: false,
      unread: false,
      needs_attention: false,
      active_ms: Date.now() - threads.size * 3_600_000,
      ...extra,
    },
    turns,
    settings: {
      model: { provider: 'claude', id: 'opus' },
      effort: 'high',
      permissions: 'manual',
    },
    queue: [],
    requests: [],
    seq: 10,
    log: [],
  };
  threads.set(id, state);
  return state;
}

function reset() {
  threads = new Map();
  const perm = add('t-perm', 'space-1', 'Add a dark mode toggle', [
    done('1', 'Where is the theme set?', 'The theme is set in `theme.rs`.'),
    { id: '2', prompt: 'Rebuild the palette and run the tests.', state: 'running', items: [{ id: '2-1', kind: 'tool', name: 'Bash', input: 'python3 scripts/make_palette.py', state: 'running' }] },
  ], { state: 'waiting', needs_attention: true });
  perm.requests = [permission()];
  const asks = add('t-question', 'space-3', 'Choose colors for the seed cards', [
    { id: '1', prompt: 'Add a toggle for the card color.', state: 'running', items: [{ id: '1-1', kind: 'text', text: 'Two choices first.', state: 'done' }] },
  ], { state: 'waiting', needs_attention: true });
  asks.requests = [question()];
  add('t-run', 'space-2', 'Chart the spring tides', [
    done('1', 'Load the tide tables.', 'Loaded 365 days of tide tables.'),
  ], { pinned: true });
  add('t-guide', 'space-1', 'Explain how the theme works', [done('1', 'How does the theme work? Show me the code and the colors.', GUIDE)], { unread: true });
  add('t-fail', 'space-3', 'Update the planting calendar', [
    { id: '1', prompt: 'Move the calendar to the new format.', state: 'failed', errors: ['The disk on your computer is full.'], items: [tool('1-1', 'error: No space left on device', false)] },
  ], { state: 'failed' });
  const bypass = add('t-bypass', 'space-2', 'Rename the moon phases', [done('1', 'Rename them.', 'Renamed all eight.')]);
  bypass.settings.permissions = 'bypass';
  add('t-long', 'space-3', 'Tidy the seed catalogue', Array.from({ length: 120 }, (_, i) =>
    done(String(i + 1), `Tidy shelf ${i + 1}.`, `Shelf ${i + 1} is tidy. I moved the older packets to the front and noted the dates.`),
  ));
  add('t-settled', 'space-1', 'An old settled thread', [], { settled: true });
}

// ----- sending -----

type Watch = { id: string; thread: string | null };
const clients = new Map<WebSocket, { signedIn: boolean; watches: Watch[] }>();

const send = (socket: WebSocket, message: object) => socket.send(JSON.stringify(message));

function watchers(thread: string | null, message: (watch: string) => object) {
  for (const [socket, client] of clients) {
    for (const watch of client.watches) {
      if (watch.thread === thread) send(socket, message(watch.id));
    }
  }
}

const status = ({ summary, queue, settings, requests }: State) => ({
  state: summary.state,
  ...(summary.step ? { step: summary.step } : {}),
  queue: { paused: false, prompts: queue },
  requests,
  settings,
  unread: summary.unread,
});

/** Tells the list and the open thread how things stand now. */
function update(state: State, fields: Partial<Thread> = {}) {
  Object.assign(state.summary, fields, { active_ms: Date.now() });
  state.summary.needs_attention = state.requests.length > 0;
  watchers(null, (watch) => ({ type: 'put_thread', watch, thread: state.summary }));
  watchers(state.summary.id, (watch) => ({ type: 'status', watch, status: status(state) }));
}

function change(state: State, changes: Change[]) {
  for (const next of changes) {
    if (next.change === 'put_turn') {
      const old = state.turns.find((t) => t.id === next.turn.id);
      const turn = { ...(next.turn as TurnHeader), items: old?.items ?? [] } as Turn;
      if (old) state.turns[state.turns.indexOf(old)] = turn;
      else state.turns.push(turn);
      continue;
    }
    const turn = state.turns.find((t) => t.id === next.turn)!;
    if (next.change === 'put_item') {
      const at = turn.items.findIndex((i) => i.id === next.item.id);
      if (at < 0) turn.items.push({ ...next.item });
      else turn.items[at] = { ...next.item };
    } else {
      const item = turn.items.find((i) => i.id === next.item)!;
      if (item.kind !== 'tool') item.text += next.text;
    }
  }
  state.seq += changes.length;
  state.log.push({ seq: state.seq, changes: structuredClone(changes) });
  watchers(state.summary.id, (watch) => ({
    type: 'changes',
    watch,
    cursor: { run, seq: state.seq },
    changes,
  }));
}

const header = ({ items: _, ...turn }: Turn) => turn;
const running = (state: State) =>
  state.turns.find((t) => t.state === 'running' || t.state === 'stopping');

/** Streams `text` into the running turn, a few characters at a time. */
function stream(state: State, turn: Turn, text: string, every: number) {
  const id = `${turn.id}-${turn.items.length + 1}`;
  change(state, [{ change: 'put_item', turn: turn.id, item: { id, kind: 'text', text: '', state: 'streaming' } }]);
  let at = 0;
  const timer = setInterval(() => {
    const now = state.turns.find((t) => t.id === turn.id);
    if (!threads.has(state.summary.id) || now?.state !== 'running') return clearInterval(timer);
    // A request holds the reply back until it is answered.
    if (state.requests.length) return;
    if (at < text.length) {
      change(state, [{ change: 'append', turn: turn.id, item: id, text: text.slice(at, at + 6) }]);
      at += 6;
      return;
    }
    clearInterval(timer);
    change(state, [{ change: 'put_item', turn: turn.id, item: { id, kind: 'text', text, state: 'done' } }]);
    finish(state, turn.id, 'completed');
  }, every);
}

function finish(state: State, turnId: string, how: 'completed' | 'interrupted') {
  const turn = state.turns.find((t) => t.id === turnId)!;
  const items: Change[] = turn.items.flatMap((item) =>
    item.state === 'streaming' || item.state === 'running'
      ? [{ change: 'put_item' as const, turn: turnId, item: { ...item, state: 'aborted' as const } as Item }]
      : [],
  );
  change(state, [...items, { change: 'put_turn', turn: { ...header(turn), state: how } as TurnHeader }]);
  state.requests = [];
  const next = how === 'completed' ? state.queue.shift() : undefined;
  update(state, { state: how === 'completed' ? 'done' : 'stopped', unread: true });
  if (next) start(state, next.id, next.text);
}

function start(state: State, promptId: string, text: string) {
  const id = String(Math.max(0, ...state.turns.map((t) => Number(t.id))) + 1);
  change(state, [{ change: 'put_turn', turn: { id, prompt: text, prompt_id: promptId, state: 'running' } }]);
  update(state, { state: 'running', unread: false });
  change(state, [
    { change: 'put_item', turn: id, item: { id: `${id}-1`, kind: 'thinking', text: 'Looking at the files.', state: 'done' } },
    { change: 'put_item', turn: id, item: tool(`${id}-2`, 'test result: ok. 12 passed', true) },
  ]);
  if (/permission/i.test(text)) state.requests.push(permission());
  if (/question/i.test(text)) state.requests.push(question());
  if (state.requests.length) update(state, { state: 'waiting' });
  const slow = /slow/i.test(text);
  stream(state, state.turns.at(-1)!, slow ? `${GUIDE}\n\n${GUIDE}` : answerText(text), slow ? 250 : 60);
}

// ----- operations -----

type Message = Record<string, any> & { id: string; op: string };

function handle(socket: WebSocket, message: Message) {
  const client = clients.get(socket)!;
  const reply = (result: object) => send(socket, { type: 'reply', id: message.id, result });
  const fail = (code: string, text: string) =>
    send(socket, { type: 'reply', id: message.id, error: { code, message: text } });
  /** A change keeps its first reply, to give it again. */
  const keep = (result: object) => (outcomes.set(message.id, { result }), reply(result));
  const state = threads.get(message.thread);
  const { op } = message;

  if (op === 'pair') {
    if (message.code !== CODE) return fail('bad_code', 'That code is wrong, used or expired.');
    paired = client.signedIn = true;
    return reply({ kind: 'paired', device: 'device-1', key: 'practice-key-not-real' });
  }
  if (op === 'sign_in') {
    if (!paired) return fail('device_removed', 'This phone is no longer paired. Pair it again.');
    client.signedIn = true;
    return reply({ kind: 'done' });
  }
  if (!client.signedIn) return fail('not_signed_in', 'Sign in first.');

  switch (op) {
    case 'ping':
      return reply({ kind: 'done' });
    case 'unpair':
      paired = false;
      reply({ kind: 'done' });
      return socket.close();
    case 'watch_threads':
      client.watches.push({ id: message.id, thread: null });
      reply({ kind: 'done' });
      return send(socket, {
        type: 'list',
        watch: message.id,
        spaces,
        threads: [...threads.values()].map((t) => t.summary),
      });
    case 'watch_thread': {
      if (!state) return fail('not_found', 'That thread is gone.');
      client.watches.push({ id: message.id, thread: message.thread });
      reply({ kind: 'done' });
      const after = message.after as { run: string; seq: number } | undefined;
      const cursor = { run, seq: state.seq };
      if (after?.run === run && (after.seq === state.seq || state.log.some((e) => e.seq > after.seq))) {
        const changes = state.log.filter((e) => e.seq > after.seq).flatMap((e) => e.changes);
        send(socket, { type: 'changes', watch: message.id, cursor, changes });
      } else {
        send(socket, {
          type: 'snapshot',
          watch: message.id,
          cursor,
          turns: state.turns.slice(-PAGE),
          earlier: state.turns.length > PAGE,
        });
      }
      return send(socket, { type: 'status', watch: message.id, status: status(state) });
    }
    case 'unwatch':
      client.watches = client.watches.filter((w) => w.id !== message.watch);
      return reply({ kind: 'done' });
    case 'load_earlier': {
      const end = state?.turns.findIndex((t) => t.id === message.before) ?? -1;
      if (!state || end < 0) return fail('not_found', 'No such turn.');
      return void setTimeout(() => {
        reply({ kind: 'earlier_turns', turns: state.turns.slice(Math.max(0, end - PAGE), end), earlier: end > PAGE });
      }, 400);
    }
    case 'list_models':
      return reply({ kind: 'models', groups: models });
    case 'outcome': {
      const known = outcomes.get(message.of);
      return known
        ? reply({ kind: 'outcome', ...known })
        : fail('outcome_unknown', 'Globe can’t tell whether that happened.');
    }
  }

  // The rest changes something, and answers a repeat with its first reply.
  const known = outcomes.get(message.id) as { result: object } | undefined;
  if (known) return reply(known.result);

  if (op === 'start_thread') {
    const thread = add(`t-${randomUUID().slice(0, 6)}`, message.space, message.text.split('\n')[0].slice(0, 60), [], { state: 'preparing', step: 'Creating worktree…', active_ms: Date.now() });
    thread.settings = message.settings;
    update(thread);
    keep({ kind: 'thread_started', thread: thread.summary.id });
    return void setTimeout(() => {
      delete thread.summary.step;
      start(thread, message.id, message.text);
    }, 2_000);
  }
  if (!state) return fail('not_found', 'That thread is gone.');
  switch (op) {
    case 'send_prompt': {
      if (lose) {
        lose = false;
        return socket.terminate();
      }
      if (JSON.stringify(message.seen) !== JSON.stringify(state.settings)) {
        return fail('settings_changed', 'The thread’s settings changed on your computer.');
      }
      state.settings = message.settings;
      if (running(state) || state.summary.state === 'preparing') {
        state.queue.push({ id: message.id, text: message.text });
        keep({ kind: 'queued' });
        return update(state);
      }
      keep({ kind: 'started' });
      return start(state, message.id, message.text);
    }
    case 'answer': {
      const request = state.requests.find((r) => r.id === message.request);
      if (!request) return fail('request_closed', 'That request was already answered or withdrawn.');
      state.requests = state.requests.filter((r) => r !== request);
      keep({ kind: 'done' });
      const turn = running(state);
      if (!turn) return update(state);
      if (message.answer.kind === 'deny' && message.answer.message) {
        const id = `${turn.id}-${turn.items.length + 1}`;
        change(state, [{ change: 'put_item', turn: turn.id, item: { id, kind: 'text', text: `Understood: ${message.answer.message}`, state: 'done' } }]);
      }
      update(state, { state: state.requests.length ? 'waiting' : 'running' });
      if (!state.requests.length && !turn.items.some((i) => i.state === 'streaming')) {
        stream(state, turn, answerText(turn.prompt ?? ''), 60);
      }
      return;
    }
    case 'stop': {
      const turn = running(state);
      if (!turn || turn.id !== message.turn) return fail('turn_ended', 'That turn has ended.');
      keep({ kind: 'done' });
      change(state, [{ change: 'put_turn', turn: { ...header(turn), state: 'stopping' } as TurnHeader }]);
      update(state, { state: 'stopping' });
      return void setTimeout(() => finish(state, turn.id, 'interrupted'), 1_200);
    }
    case 'mark_read':
      reply({ kind: 'done' });
      return update(state, { unread: false });
    default:
      return fail('unknown_operation', 'Update Globe on the computer.');
  }
}

// ----- the computer's side -----

const drop = () => clients.forEach((_, socket) => socket.terminate());

const commands: Record<string, () => void> = {
  /** The connection is lost once. */
  drop,
  /** And stays lost until `up`. */
  down: () => ((down = true), drop()),
  up: () => void (down = false),
  /** The next prompt gets no answer, so the phone can't tell what happened. */
  lose: () => void (lose = true),
  /** Globe restarts: queued prompts are forgotten and cursors are old. */
  restart: () => {
    run = `run-${randomUUID().slice(0, 4)}`;
    for (const state of threads.values()) {
      state.queue = [];
      state.log = [];
    }
    outcomes.clear();
    drop();
  },
  /** Something happens while the phone is away, to be caught up. */
  change: () => {
    const state = threads.get('t-run')!;
    start(state, randomUUID(), 'A prompt typed on the computer.');
  },
  /** The computer answers the oldest request of each thread. */
  answer: () => {
    for (const state of threads.values()) {
      if (!state.requests.length) continue;
      state.requests.shift();
      update(state, { state: 'running' });
    }
  },
  /** The request on screen is withdrawn and another takes its place. */
  swap: () => {
    const state = threads.get('t-perm')!;
    state.requests = [{ ...permission(), tool: 'Write', input: { path: 'palette.rs', content: 'new' } }];
    update(state, { state: 'waiting' });
  },
  /** The next tap on an answer arrives too late. */
  forget: () => {
    for (const state of threads.values()) state.requests = [];
  },
  /** A prompt is taken out of the queue on the computer. */
  dequeue: () => {
    for (const state of threads.values()) {
      if (state.queue.shift()) update(state);
    }
  },
  remove: () => {
    paired = false;
    for (const socket of clients.keys()) {
      send(socket, { type: 'error', error: { code: 'device_removed', message: 'This phone is no longer paired. Pair it again.' } });
      socket.close();
    }
  },
  old: () => ((version = { min: 0, max: 0 }), drop()),
  new: () => ((version = { min: 2, max: 2 }), drop()),
  empty: () => ((threads = new Map()), drop()),
  reset: () => {
    version = { min: 1, max: 1 };
    down = false;
    lose = false;
    outcomes.clear();
    reset();
    drop();
  },
};

reset();

const server = createServer((request, response) => {
  const command = commands[request.url?.slice(1) ?? ''];
  command?.();
  response.writeHead(command ? 200 : 404);
  response.end(command ? 'ok\n' : `commands: ${Object.keys(commands).join(' ')}\n`);
});

new WebSocketServer({ server, path: '/ws' }).on('connection', (socket) => {
  if (down) return socket.terminate();
  clients.set(socket, { signedIn: false, watches: [] });
  socket.on('close', () => clients.delete(socket));
  socket.on('message', (data) => handle(socket, JSON.parse(String(data))));
  send(socket, {
    type: 'hello',
    protocol: version,
    host: { id: 'host-practice', name: 'Practice computer' },
    globe: '0.1.0',
    features: [],
  });
});

server.listen(PORT, '127.0.0.1', () => {
  console.log(`practice host on 127.0.0.1:${PORT}`);
  console.log(`pair with: http://127.0.0.1:${PORT}/pair#code=${CODE}`);
});
