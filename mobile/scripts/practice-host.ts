// A stand-in for Globe on 127.0.0.1, for the screens that the real practice
// computer can't be brought to (see README.md). It is a developer tool and not
// part of the app. All threads are invented.
//
//   node scripts/practice-host.ts            then pair with the link it prints
//   curl 127.0.0.1:8787/old                  or any command listed in `commands`

import { randomUUID } from 'node:crypto';
import { createServer } from 'node:http';
import { WebSocketServer, type WebSocket } from 'ws';
import type { Item, Settings, Space, Thread, Turn } from '../src/protocol.ts';

const PORT = Number(process.env.PORT ?? 8787);
const CODE = 'ABCD2345EFGH';

type Request = Record<string, unknown> & { id: string; kind: 'permission' | 'question' };
type State = {
  summary: Thread;
  turns: Turn[];
  settings: Settings;
  requests: Request[];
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

let run = `run-${randomUUID().slice(0, 4)}`;
let threads = new Map<string, State>();
const outcomes = new Map<string, object>();
let paired = false;
/** The protocol versions the computer says it speaks. */
let version = { min: 1, max: 1 };
let lose = false;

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
  add('t-guide', 'space-2', 'Explain how the theme works', [guide], { unread: true });
  add('t-fail', 'space-2', 'Update the planting calendar', [
    { id: '1', prompt: 'Move the calendar to the new format.', state: 'failed', errors: ['The disk on your computer is full.'], items: [tool('1-1', 'error: No space left on device')] },
  ], { state: 'failed' });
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

const status = ({ summary, settings, requests }: State) => ({
  state: summary.state,
  queue: { paused: false, prompts: [] },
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
      return reply({ kind: 'done' });
    case 'mark_unread':
    case 'mark_read':
      if (!state) return fail('not_found', 'That thread is gone.');
      reply({ kind: 'done' });
      return update(state, { unread: op === 'mark_unread' });
    case 'unpair':
      paired = false;
      reply({ kind: 'done' });
      return socket.close();
    case 'set_pinned':
      if (!state) return fail('not_found', 'That thread is gone.');
      if (typeof message.pinned !== 'boolean') return fail('invalid_message', 'Expected a boolean.');
      reply({ kind: 'done' });
      return update(state, { pinned: message.pinned });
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
  if (!state) return fail('not_found', 'That thread is gone.');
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

// ----- the computer's side -----

const drop = () => clients.forEach((_, socket) => socket.terminate());

const commands: Record<string, () => void> = {
  /** The computer is older, or newer, than the app. */
  old: () => ((version = { min: 0, max: 0 }), drop()),
  new: () => ((version = { min: 2, max: 2 }), drop()),
  /** The next prompt gets no answer, so the phone can't tell what happened. */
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
  /** The next tap on an answer arrives too late. */
  forget: () => {
    for (const state of threads.values()) state.requests = [];
  },
  /** No projects and no threads. */
  empty: () => ((threads = new Map()), (spaces.length = 0), drop()),
  reset: () => {
    version = { min: 1, max: 1 };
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
  clients.set(socket, { signedIn: false, watches: [] });
  socket.on('close', () => clients.delete(socket));
  socket.on('message', (data) => handle(socket, JSON.parse(String(data))));
  send(socket, {
    type: 'hello',
    protocol: version,
    host: { id: 'host-practice', name: 'Practice computer' },
    globe: '0.1.0',
    features: ['set_pinned', 'mark_unread'],
  });
});

server.listen(PORT, '127.0.0.1', () => {
  console.log(`practice host on 127.0.0.1:${PORT}`);
  console.log(`pair with: http://127.0.0.1:${PORT}/pair#code=${CODE}`);
});
