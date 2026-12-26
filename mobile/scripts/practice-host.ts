// A stand-in for Globe on 127.0.0.1, for the screens that the real practice
// computer can't be brought to (see README.md). It is a developer tool and not
// part of the app. All threads are invented.
//
//   node scripts/practice-host.ts            then pair with the link it prints
//   curl 127.0.0.1:8787/old                  or any command listed in `commands`

import { randomUUID } from 'node:crypto';
import { createServer } from 'node:http';
import { WebSocketServer, type WebSocket } from 'ws';
import type {
  ChangeDiff,
  ChangedFile,
  Item,
  Settings,
  Space,
  Thread,
  Turn,
} from '../src/protocol.ts';
import { placeKey } from '../src/boards.ts';
import type { PostMark } from '../src/protocol.ts';
import { createBoards } from './practice-boards.ts';

const PORT = Number(process.env.PORT ?? 8787);
const CODE = 'ABCD2345EFGH';

type Request = Record<string, unknown> & { id: string; kind: 'permission' | 'question' };
type State = {
  summary: Thread;
  turns: Turn[];
  settings: Settings;
  requests: Request[];
  queue: { paused: boolean; prompts: { id?: string; entry: string; text: string }[] };
  /** The turn whose session the agent can't resume. */
  lost?: string;
  /** Of a thread with a worktree. */
  changes?: [Omit<ChangedFile, 'id'>, ChangeDiff][];
};

const spaces: Space[] = [
  space('space-1', 'paper-planes', 'PP', ['#ffaf8c', '#bba6ff'], 'opus'),
  space('space-2', 'tides', '☾', ['#7df2d5', '#81caff'], 'sonnet'),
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

const tool = (id: string, output: string, shortened = false): Item => ({
  id,
  kind: 'tool',
  name: 'Bash',
  input: 'cargo test --locked -p globe-core',
  state: 'done',
  output,
  shortened,
});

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

const header = (path: string, more = '') => `diff --git a/${path} b/${path}\n${more}`;
const LARGE = Array.from(
  { length: 9000 },
  (_, i) => `+    { hue: ${(i * 7) % 360}, tone: ${i % 100} },`,
).join('\n');

/** One of each kind that the app has to show. */
const CHANGES: NonNullable<State['changes']> = [
  [
    { path: 'src/settings/page.tsx', area: 'working', kind: 'modified', added: 5, removed: 3 },
    {
      diff: `${header('src/settings/page.tsx')}@@ -12,8 +12,9 @@ export function SettingsPage() {
   const theme = useTheme();
-  const toggles = [dark, grain, sounds];
-  return <List items={toggles} />;
+  const groups = [
+    { title: 'Look', items: [dark, grain] },
+    { title: 'Sound', items: [sounds] },
+  ];
+  return groups.map((group) => <Group key={group.title} title={group.title} items={group.items} footer={group.title === 'Look' ? 'These follow the space you are in.' : undefined} />);
 }
@@ -40,4 +41,3 @@
 // The end.
-// Nothing else.
\\ No newline at end of file
`,
    },
  ],
  [
    { path: 'src/theme/tables.ts', area: 'working', kind: 'added', added: 60000, removed: 0 },
    { diff: `${header('src/theme/tables.ts')}@@ -0,0 +1,60000 @@\n${LARGE}\n`, cut: true },
  ],
  [
    { path: 'assets/moon.png', area: 'working', kind: 'added', binary: true },
    { diff: '', binary: true },
  ],
  [
    { path: 'src/settings/group.tsx', area: 'staged', kind: 'added', added: 3, removed: 0 },
    {
      diff: `${header('src/settings/group.tsx')}@@ -0,0 +1,3 @@
+export function Group({ title, items }: Props) {
+  return <Section title={title}>{items.map(row)}</Section>;
+}
`,
    },
  ],
  [
    { path: 'scripts/build.sh', area: 'staged', kind: 'modified', added: 0, removed: 0 },
    { diff: header('scripts/build.sh', 'old mode 100644\nnew mode 100755\n') },
  ],
  [
    { path: 'dist/app.min.js', area: 'committed', kind: 'modified', added: 1, removed: 1 },
    {
      diff: `${header('dist/app.min.js')}@@ -1 +1 @@\n-${'a(1);'.repeat(8000)}\n+${'b(2);'.repeat(8000)}\n`,
    },
  ],
  [
    { path: 'src/settings/old-toggles.tsx', area: 'committed', kind: 'deleted', added: 0, removed: 2 },
    { diff: `${header('src/settings/old-toggles.tsx')}@@ -1,2 +0,0 @@\n-export const toggles = [];\n-\n` },
  ],
];

let run = `run-${randomUUID().slice(0, 4)}`;
let threads = new Map<string, State>();
const outcomes = new Map<string, object>();
let paired = false;
/** The protocol versions the computer says it speaks. */
let version = { min: 1, max: 1 };
let lose = false;
/** The optional parts the computer has. */
const FEATURES = ['organize', 'changes', 'board', 'board_actions'];
let features = FEATURES;

function add(id: string, spaceId: string, title: string, turns: Turn[], extra: Partial<Thread> = {}) {
  const state: State = {
    summary: {
      id,
      space: spaceId,
      title,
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
    settings: { model: { provider: 'claude', id: 'opus' }, effort: 'high', permissions: 'manual' },
    requests: [],
    queue: { paused: false, prompts: [] },
  };
  threads.set(id, state);
  return state;
}

const said = (id: string, prompt: string, text: string): Turn => ({
  id,
  prompt,
  state: 'completed',
  items: [{ id: `${id}-1`, kind: 'text', text, state: 'done' }],
});

function reset() {
  threads = new Map();
  const asks = add('t-ask', 'space-1', 'Add a dark mode toggle', [
    { id: '1', prompt: 'Rebuild the palette.', state: 'running', items: [] },
  ], { state: 'waiting', needs_attention: true });
  asks.requests = [permission()];
  const guide = said('1', 'How does the theme work? Show me the code and the colors.', GUIDE);
  guide.items.unshift(
    { id: '1-2', kind: 'thinking', text: 'Read the file first.', state: 'done' },
    tool('1-3', 'test result: ok. 12 passed', true),
  );
  add('t-guide', 'space-2', 'Explain how the theme works', [guide], { unread: true }).changes = [];
  add('t-fail', 'space-2', 'Update the planting calendar', [
    { id: '1', prompt: 'Move the calendar to the new format.', state: 'failed', errors: ['The disk on your computer is full.'], items: [tool('1-1', 'error: No space left on device')] },
  ], { state: 'failed' });
  const queue = add('t-queue', 'space-1', 'Tidy the settings page', [
    { ...said('1', 'Move the toggles into groups.', 'Moving them now.'), state: 'interrupted' },
  ], { state: 'stopped', branch: 'globe/tidy-the-settings-page' });
  queue.changes = CHANGES;
  queue.queue = {
    paused: true,
    prompts: [
      { entry: 'entry-1', text: 'Then update the docs.' },
      { entry: 'entry-2', text: 'And tidy the changelog. Keep the newest entry at the top, one line each, and leave out what nobody outside the project would notice.' },
      { entry: 'entry-3', text: 'Run the tests again.' },
    ],
  };
  const lost = add('t-lost', 'space-1', 'Rename the color tables', [
    said('1', 'Give the tables shorter names.', 'Done. They are `warm` and `cool` now.'),
  ], { state: 'error' });
  lost.lost = '1';
  add('t-old', 'space-1', 'Sketch a paper plane', [said('1', 'Draw a plane.', 'Here it is.')], { archived: true });
  add('t-older', 'space-2', 'Compare two tide tables', [said('1', 'Which one is right?', 'The second.')], { archived: true, settled: true, pinned: true });
}

// ----- sending -----

/** `thread` is `null` for the list, and `boards` or a place for what is on them. */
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

const status = ({ summary, settings, requests, queue, lost }: State) => ({
  state: summary.state,
  ...(lost && { error: "Claude Code can't resume this session. Start fresh to go on.", lost_session: lost }),
  queue,
  requests,
  settings,
  unread: summary.unread,
});

/** Tells the list and the open thread how things stand now. */
function update(state: State, fields: Partial<Thread> = {}) {
  Object.assign(state.summary, fields);
  state.summary.needs_attention = state.requests.length > 0;
  watchers(null, (watch) => ({ type: 'put_thread', watch, thread: state.summary }));
  watchers(state.summary.id, (watch) => ({ type: 'status', watch, status: status(state) }));
}

// ----- the message boards -----

const BOARDS = 'boards';
const boards = createBoards(
  (space) => watchers(BOARDS, (watch) => ({ type: 'put_board', watch, board: boards.get(space) })),
  ({ space, task }, post) =>
    watchers(placeKey(space, task), (watch) => ({ type: 'put_post', watch, post })),
);
let username = boards.username();

// ----- operations -----

type Message = Record<string, any> & { id: string; op: string };

function handle(socket: WebSocket, message: Message) {
  const client = clients.get(socket)!;
  const reply = (result: object) => send(socket, { type: 'reply', id: message.id, result });
  const fail = (code: string, text: string) =>
    send(socket, { type: 'reply', id: message.id, error: { code, message: text } });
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
    case 'mark_read':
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
    case 'watch_thread':
      if (!state) return fail('not_found', 'That thread is gone.');
      client.watches.push({ id: message.id, thread: message.thread });
      reply({ kind: 'done' });
      send(socket, {
        type: 'snapshot',
        watch: message.id,
        cursor: { run, seq: 1 },
        turns: state.turns,
        earlier: false,
      });
      return send(socket, { type: 'status', watch: message.id, status: status(state) });
    case 'unwatch':
      client.watches = client.watches.filter((w) => w.id !== message.watch);
      return reply({ kind: 'done' });
    case 'list_models':
      return reply({ kind: 'models', groups: models });
    case 'outcome': {
      const known = outcomes.get(message.of);
      return known
        ? reply({ kind: 'outcome', ...known })
        : fail('outcome_unknown', 'Globe can’t tell whether that happened.');
    }
  }
  if (features.includes('board')) {
    const { space, task } = message;
    switch (op) {
      case 'watch_boards':
        client.watches.push({ id: message.id, thread: BOARDS });
        reply({ kind: 'done' });
        return send(socket, { type: 'boards', watch: message.id, username, boards: boards.list() });
      case 'watch_posts':
        if (!boards.get(space)) return fail('not_found', 'That space has no team any more.');
        client.watches.push({ id: message.id, thread: placeKey(space, task) });
        reply({ kind: 'done' });
        return send(socket, { type: 'posts', watch: message.id, ...boards.page({ space, task }) });
      case 'load_earlier_posts':
        return reply({ kind: 'earlier_posts', ...boards.page({ space, task }, message.before) });
      case 'post':
        if (lose) {
          lose = false;
          return socket.terminate();
        }
        reply({ kind: 'done' });
        return boards.post({ space, task }, message.text, message.id, message.reply);
      case 'react':
      case 'pin_post':
      case 'remove_post':
        return boards.mark(space, message as unknown as PostMark) ? reply({ kind: 'done' }) : fail('not_found', 'That post is gone.');
      case 'choose':
        return boards.choose(space, message.question, message.choice)
          ? reply({ kind: 'done' })
          : fail('request_closed', 'That question was already answered.');
      case 'set_username':
        if (message.username === 'builder') return fail('failed', 'An agent in paper-planes has that name.');
        username = message.username;
        reply({ kind: 'done' });
        return watchers(BOARDS, (watch) => ({ type: 'boards', watch, username, boards: boards.list() }));
    }
  }
  if (!state) return fail('not_found', 'That thread is gone.');
  if (organize[op] && features.includes('organize')) {
    const refused = organize[op](state, message);
    if (refused) return fail(...refused);
    reply({ kind: 'done' });
    return update(state);
  }
  if ((op === 'list_changes' || op === 'read_change') && features.includes('changes')) {
    const { changes } = state;
    if (!changes) {
      return fail(
        'failed',
        "This thread works in the project's own folder. Globe shows the changes of threads that have a worktree.",
      );
    }
    if (op === 'list_changes') {
      const files = changes.map(([file], i) => ({ id: `change-${i}`, ...file }));
      return reply({ kind: 'change_list', files, total: files.length });
    }
    const found = changes[Number(String(message.change).slice('change-'.length))];
    return found ? reply({ kind: 'change_diff', ...found[1] }) : fail(...GONE);
  }
  if (op === 'send_prompt') {
    if (lose) {
      lose = false;
      return socket.terminate();
    }
    const result = { kind: 'started' };
    outcomes.set(message.id, { result });
    return reply(result);
  }
  if (op === 'answer') {
    if (!state.requests.some((r) => r.id === message.request)) {
      return fail('request_closed', 'That request was already answered or withdrawn.');
    }
    state.requests = [];
    reply({ kind: 'done' });
    return update(state, { state: 'done' });
  }
  return fail('unknown_operation', 'This stand-in does not do that. Use the practice computer.');
}

/** Changes the thread, or says why not. */
const organize: Record<string, (state: State, message: Message) => [string, string] | void> = {
  resume_queue({ summary, turns, queue }, { entry }) {
    if (!queue.paused) return;
    if (queue.prompts[0]?.entry !== entry) return GONE;
    const { text } = queue.prompts.shift()!;
    queue.paused = false;
    turns.push(said(String(turns.length + 1), text, 'Done.'));
    summary.state = 'done';
    snapshot(summary.id);
  },
  remove_queued({ queue }, { entry }) {
    if (!queue.prompts.some((prompt) => prompt.entry === entry)) return GONE;
    queue.prompts = queue.prompts.filter((prompt) => prompt.entry !== entry);
    queue.paused &&= queue.prompts.length > 0;
  },
  rename: ({ summary }, { title }) => void (summary.title = title),
  set_pinned: ({ summary }, { pinned }) => void (summary.pinned = pinned),
  set_settled: ({ summary }, { settled }) => void (summary.settled = settled),
  set_archived: ({ summary }, { archived }) => void (summary.archived = archived),
  start_fresh(state) {
    delete state.lost;
    state.summary.state = 'done';
  },
};
const GONE: [string, string] = ['not_found', "Globe can't find that any more."];

/** Sends the whole thread again to whoever watches it. */
function snapshot(thread: string) {
  const { turns } = threads.get(thread)!;
  const cursor = { run, seq: 1 };
  watchers(thread, (watch) => ({ type: 'snapshot', watch, cursor, turns, earlier: false }));
}

// ----- the computer's side -----

const drop = () => clients.forEach((_, socket) => socket.terminate());

const commands: Record<string, () => void> = {
  /** The computer is older, or newer, than the app. */
  old: () => ((version = { min: 0, max: 0 }), drop()),
  new: () => ((version = { min: 2, max: 2 }), drop()),
  /** The computer has none of the optional parts, or all of them again. */
  plain: () => ((features = features.length ? [] : FEATURES), drop()),
  /** On the board of the first project: a question, a mention, a pause, and a task that ends. */
  ask: () => void boards.ask(),
  mention: () => void boards.mention(),
  pause: boards.pause,
  finish: boards.finish,
  /** The next prompt or post gets no answer, so the phone can't tell what happened. */
  lose: () => void (lose = true),
  /** Globe restarts and keeps the pairing. What it was told is forgotten. */
  restart: () => {
    run = `run-${randomUUID().slice(0, 4)}`;
    outcomes.clear();
    drop();
  },
  /** The request on screen is withdrawn and another takes its place. */
  swap: () => {
    const state = threads.get('t-ask')!;
    state.requests = [{ ...permission(), tool: 'Write', input: { path: 'palette.rs', content: 'new' } }];
    update(state, { state: 'waiting' });
  },
  /** The files in the list are gone, so the next one that is opened is too. */
  gone: () => void (threads.get('t-queue')!.changes = []),
  /** The next tap on an answer arrives too late. */
  forget: () => {
    for (const state of threads.values()) state.requests = [];
  },
  /** No projects and no threads. */
  empty: () => ((threads = new Map()), (spaces.length = 0), (features = []), drop()),
  reset: () => {
    version = { min: 1, max: 1 };
    features = FEATURES;
    lose = false;
    outcomes.clear();
    boards.reset();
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
  clients.set(socket, { signedIn: false, watches: [] });
  socket.on('close', () => clients.delete(socket));
  socket.on('message', (data) => handle(socket, JSON.parse(String(data))));
  send(socket, {
    type: 'hello',
    protocol: version,
    host: { id: 'host-practice', name: 'Practice computer' },
    globe: '0.1.0',
    features,
  });
});

server.listen(PORT, '127.0.0.1', () => {
  console.log(`practice host on 127.0.0.1:${PORT}`);
  console.log(`pair with: http://127.0.0.1:${PORT}/pair#code=${CODE}`);
});
