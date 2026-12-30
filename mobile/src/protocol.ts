// The messages of `docs/remote-protocol.md`. Everything the computer sends is
// read by `parseHostMessage`. A check returns a copy with only the fields it
// names, so unknown fields are dropped and types can't drift from the checks.

export type Check<T> = (value: unknown) => T;
export type Infer<C> = C extends Check<infer T> ? T : never;

type Shape = Record<string, Check<unknown>>;
type Simplify<T> = { [K in keyof T]: T[K] } & {};
type Output<S extends Shape> = Simplify<
  { [K in keyof S as undefined extends Infer<S[K]> ? never : K]: Infer<S[K]> } & {
    [K in keyof S as undefined extends Infer<S[K]> ? K : never]?: Exclude<Infer<S[K]>, undefined>;
  }
>;

/** Never says what the value was, which may be a key or a chat. */
function fail(): never {
  throw new Error('invalid message');
}

const string: Check<string> = (value) => (typeof value === 'string' ? value : fail());
const boolean: Check<boolean> = (value) => (typeof value === 'boolean' ? value : fail());
const count: Check<number> = (value) =>
  Number.isSafeInteger(value) && (value as number) >= 0 ? (value as number) : fail();
const anything: Check<unknown> = (value) => value;
const record: Check<Record<string, unknown>> = (value) =>
  typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : fail();

function oneOf<const T extends readonly string[]>(...values: T): Check<T[number]> {
  return (value) => (values.includes(value as string) ? (value as T[number]) : fail());
}

/** A word that a newer computer may add to. One that this app doesn't know is `unknown`. */
function word<const T extends readonly string[]>(...values: T): Check<T[number] | 'unknown'> {
  return (value) => (values.includes(string(value)) ? (value as T[number]) : 'unknown');
}

function optional<T>(check: Check<T>): Check<T | undefined> {
  return (value) => (value === undefined ? undefined : check(value));
}

function list<T>(check: Check<T>): Check<T[]> {
  return (value) => (Array.isArray(value) ? value.map(check) : fail());
}

function object<S extends Shape>(shape: S): Check<Output<S>> {
  return (value) => {
    const source = record(value);
    const out: Record<string, unknown> = {};
    for (const [key, check] of Object.entries(shape)) {
      const checked = check(source[key]);
      if (checked !== undefined) out[key] = checked;
    }
    return out as Output<S>;
  };
}

function both<A extends object, B extends object>(a: Check<A>, b: Check<B>): Check<A & B> {
  return (value) => ({ ...a(value), ...b(value) });
}

/** The check that `value[tag]` selects. */
function union<Tag extends string, C extends Record<string, Check<object>>>(
  tag: Tag,
  cases: C,
): Check<{ [K in keyof C & string]: Simplify<Record<Tag, K> & Infer<C[K]>> }[keyof C & string]> {
  return (value) => {
    const name = string(record(value)[tag]);
    const check = Object.hasOwn(cases, name) ? cases[name]! : fail();
    return { ...check(value), [tag]: name } as never;
  };
}

const nothing = object({});

const cursor = object({ run: string, seq: count });
const modelRef = object({ provider: string, id: optional(string), backend: optional(string) });
const settings = object({
  model: modelRef,
  effort: optional(string),
  permissions: oneOf('manual', 'auto', 'bypass'),
});
const threadState = oneOf(
  'preparing',
  'running',
  'waiting',
  'stopping',
  'error',
  'failed',
  'stopped',
  'done',
  'draft',
  'new',
);
const space = object({
  id: string,
  name: string,
  symbol: string,
  colors: list(string),
  model: modelRef,
});
const thread = object({
  id: string,
  space: string,
  title: string,
  branch: optional(string),
  state: threadState,
  step: optional(string),
  pinned: boolean,
  settled: boolean,
  archived: boolean,
  unread: boolean,
  needs_attention: boolean,
  active_ms: count,
});

const written = object({ text: string, state: oneOf('streaming', 'done', 'aborted') });
const finished = object({ output: string, shortened: boolean });
const toolState = union('state', {
  running: nothing,
  done: finished,
  failed: finished,
  aborted: nothing,
});
const item = both(
  object({ id: string }),
  union('kind', {
    text: written,
    thinking: written,
    tool: both(object({ name: string, input: string }), toolState),
  }),
);
const turnHeader = both(
  object({
    id: string,
    prompt: optional(string),
    prompt_id: optional(string),
    pictures: optional(count),
  }),
  union('state', {
    queued: nothing,
    running: nothing,
    stopping: nothing,
    completed: nothing,
    failed: object({ errors: list(string) }),
    interrupted: nothing,
    abandoned: nothing,
  }),
);
const turn = both(turnHeader, object({ items: list(item) }));

const changeCases = {
  put_turn: object({ turn: turnHeader }),
  put_item: object({ turn: string, item }),
  append: object({ turn: string, item: string, text: string }),
};
const change = union('change', changeCases);
/** A change kind from a newer computer is left out. */
const changes: Check<Infer<typeof change>[]> = (value) =>
  list(record)(value)
    .filter((c) => typeof c.change !== 'string' || Object.hasOwn(changeCases, c.change))
    .map(change);

const question = object({
  text: string,
  header: optional(string),
  options: list(object({ label: string, description: optional(string) })),
  multi_select: boolean,
  allow_custom_answer: optional(boolean),
});
const request = both(
  object({ id: string, deny_text: oneOf('sent', 'queued') }),
  union('kind', {
    permission: object({ tool: string, input: anything, description: optional(string) }),
    question: object({ questions: list(question) }),
  }),
);
const status = object({
  state: threadState,
  step: optional(string),
  error: optional(string),
  queue: object({
    paused: boolean,
    prompts: list(object({
      id: optional(string), entry: optional(string), text: string, pictures: optional(count),
    })),
  }),
  requests: list(request),
  settings,
  running_permissions: optional(oneOf('manual', 'auto', 'bypass')),
  desktop_mode: optional(oneOf('plan', 'edits')),
  running_desktop_mode: optional(oneOf('plan', 'edits')),
  allowed_for_session: optional(boolean),
  unread: boolean,
  lost_session: optional(string),
});

const modelGroup = object({
  name: string,
  state: oneOf('loading', 'ready', 'failed'),
  reason: optional(string),
  models: list(
    object({
      model: modelRef,
      name: string,
      efforts: list(string),
      effort_if_unset: optional(string),
      older: boolean,
    }),
  ),
});

const author = object({
  kind: word('user', 'globe', 'main', 'task'),
  name: string,
  provider: optional(string),
  model: optional(string),
});
const taskState = word('assigned', 'working', 'ready', 'blocked', 'done', 'dropped');
const board = object({
  space: string,
  username: string,
  paused: boolean,
  main: object({
    state: word('idle', 'running', 'waiting'),
    thread: optional(string),
    by: author,
  }),
  questions: list(
    object({ id: count, by: author, text: string, options: list(string), at_ms: count }),
  ),
  mentions: list(
    object({ id: count, task: optional(count), in_main: optional(boolean), by: author, text: string, at_ms: count }),
  ),
  tasks: list(
    object({
      id: count,
      name: string,
      seat: string,
      title: string,
      state: taskState,
      running: boolean,
      thread: optional(string),
      branch: optional(string),
      needs_attention: boolean,
      by: author,
      replies: count,
    }),
  ),
});
const postCases = {
  text: nothing,
  question: object({ options: list(string), choice: optional(count) }),
  answer: object({ question: count, choice: count }),
  task: object({ task: count, title: string }),
  state: object({ state: taskState }),
  note: nothing,
  unknown: nothing,
};
const quotedPost = object({
  id: count, task: optional(count), by: author, text: string, removed: boolean,
});
const postDetails = object({
  task: optional(count),
  to: optional(string),
  for_you: optional(boolean),
  pinned: optional(boolean),
  reactions: optional(list(string)),
  seen: optional(list(string)),
  names: optional(list(object({ handle: string, name: string }))),
  reply: optional(quotedPost),
});
const postKind = union('kind', postCases);
const post = both(
  object({
    id: count,
    at_ms: count,
    by: author,
    post_id: optional(string),
    text: string,
    removed: boolean,
    details: optional(postDetails),
  }),
  /** A kind from a newer computer still has a text to show. */
  (value) => {
    const kind = string(record(value).kind);
    return postKind(Object.hasOwn(postCases, kind) ? value : { kind: 'unknown' });
  },
);

const hostError = object({
  code: string,
  message: string,
  update: optional(oneOf('app', 'computer')),
});

/** Only prompts could be waiting in the old single-computer app. */
export const legacyPrompt = object({
  id: string,
  message: union('op', {
    start_thread: object({ space: string, text: string, settings }),
    send_prompt: object({ thread: string, text: string, settings, seen: settings }),
  }),
  state: oneOf('sending', 'queued', 'started', 'not_sent', 'unknown'),
  error: optional(hostError),
  thread: optional(string),
});

const changedFile = object({
  id: string,
  path: string,
  from: optional(string),
  // Words and not a fixed set, so that a new one from a newer computer can be shown.
  area: string,
  kind: string,
  added: optional(count),
  removed: optional(count),
  binary: optional(boolean),
});
const changeDiff = object({ diff: string, cut: optional(boolean), binary: optional(boolean) });

const plainCases = {
  done: nothing,
  paired: object({ device: string, key: string }),
  earlier_turns: object({ turns: list(turn), earlier: boolean }),
  models: object({ groups: list(modelGroup) }),
  thread_started: object({ thread: string }),
  started: nothing,
  queued: nothing,
};
const result = union('kind', {
  ...plainCases,
  change_list: object({ files: list(changedFile), total: count }),
  change_diff: changeDiff,
  earlier_posts: object({ posts: list(post), earlier: boolean }),
  // The first reply to a change, which is never itself an outcome.
  outcome: object({ result: optional(union('kind', plainCases)), error: optional(hostError) }),
});

const answered = object({ id: string, result });
const refused = object({ id: string, error: hostError });
const reply: Check<
  | (Infer<typeof answered> & { error?: undefined })
  | (Infer<typeof refused> & { result?: undefined })
> = (value) => ('result' in record(value) ? answered(value) : refused(value));

const hostCases = {
  hello: object({
    protocol: object({ min: count, max: count }),
    host: object({ id: string, name: string }),
    globe: string,
    features: list(string),
  }),
  reply,
  error: object({ error: hostError }),
  list: object({ watch: string, spaces: list(space), threads: list(thread) }),
  put_space: object({ watch: string, space }),
  remove_space: object({ watch: string, space: string }),
  put_thread: object({ watch: string, thread }),
  remove_thread: object({ watch: string, thread: string }),
  snapshot: object({ watch: string, cursor, turns: list(turn), earlier: boolean }),
  changes: object({ watch: string, cursor, changes }),
  early_status: object({ watch: string, status }),
  status: object({ watch: string, status }),
  boards: object({ watch: string, username: optional(string), boards: list(board) }),
  put_board: object({ watch: string, board }),
  remove_board: object({ watch: string, space: string }),
  posts: object({ watch: string, posts: list(post), earlier: boolean }),
  put_post: object({ watch: string, post }),
};
const hostMessage = union('type', hostCases);

export type HostMessage = Infer<typeof hostMessage>;
export type Hello = Extract<HostMessage, { type: 'hello' }>;
export type Result = Infer<typeof result>;
export type HostError = Infer<typeof hostError>;
export type Cursor = Infer<typeof cursor>;
export type ModelRef = Infer<typeof modelRef>;
export type Settings = Infer<typeof settings>;
export type Permissions = Settings['permissions'];
export type ThreadState = Infer<typeof threadState>;
export type Space = Infer<typeof space>;
export type Thread = Infer<typeof thread>;
export type Item = Infer<typeof item>;
export type TurnHeader = Infer<typeof turnHeader>;
export type Turn = Infer<typeof turn>;
export type Change = Infer<typeof change>;
export type Status = Infer<typeof status>;
export type OpenRequest = Infer<typeof request>;
export type Question = Infer<typeof question>;
export type ModelGroup = Infer<typeof modelGroup>;
export type ChangedFile = Infer<typeof changedFile>;
export type ChangeDiff = Infer<typeof changeDiff>;
export type Author = Infer<typeof author>;
export type Board = Infer<typeof board>;
export type BoardTask = Board['tasks'][number];
export type TaskState = Infer<typeof taskState>;
export type Post = Infer<typeof post>;

export type Answer =
  | { kind: 'allow' }
  | { kind: 'deny'; message?: string }
  | { kind: 'choices'; choices: string[][] };

export type PostMark =
  | { op: 'react'; post: number; emoji: string; on: boolean }
  | { op: 'pin_post'; post: number; on: boolean }
  | { op: 'remove_post'; post: number };

/** What the phone sends, without the id that every message also has. */
export type Op =
  | { op: 'pair'; protocol: number; code: string; name: string }
  | { op: 'sign_in'; protocol: number; device: string; key: string }
  | { op: 'unpair' }
  | { op: 'watch_threads' }
  | { op: 'watch_thread'; thread: string; after?: Cursor }
  | { op: 'unwatch'; watch: string }
  | { op: 'load_earlier'; thread: string; before: string }
  | { op: 'list_models' }
  | { op: 'start_thread'; space: string; text: string; settings: Settings }
  | { op: 'send_prompt'; thread: string; text: string; settings: Settings; seen: Settings }
  | { op: 'answer'; thread: string; request: string; answer: Answer }
  | { op: 'stop'; thread: string; turn: string }
  | { op: 'mark_read'; thread: string }
  | { op: 'resume_queue'; thread: string; entry: string }
  | { op: 'remove_queued'; thread: string; entry: string }
  | { op: 'rename'; thread: string; title: string }
  | { op: 'set_pinned'; thread: string; pinned: boolean }
  | { op: 'set_settled'; thread: string; settled: boolean }
  | { op: 'start_fresh'; thread: string; turn: string }
  | { op: 'list_changes'; thread: string }
  | { op: 'read_change'; thread: string; change: string }
  | { op: 'watch_boards' }
  | { op: 'watch_posts'; space: string; task?: number }
  | { op: 'load_earlier_posts'; space: string; task?: number; before: number }
  | { op: 'post'; space: string; task?: number; text: string; reply?: number }
  | ({ space: string } & PostMark)
  | { op: 'choose'; space: string; question: number; choice: number }
  | { op: 'set_username'; username: string }
  | { op: 'outcome'; of: string }
  | { op: 'ping' };

type WithoutThread<O> = O extends { thread: string } ? Omit<O, 'thread'> : never;

/** What a computer that offers `organize` does with a thread. */
export type Organize = WithoutThread<
  Extract<
    Op,
    {
      op:
        | 'resume_queue'
        | 'remove_queued'
        | 'rename'
        | 'set_pinned'
        | 'set_settled'
        | 'start_fresh';
    }
  >
>;

/** The parts that a computer may have or not, as `hello` names them. */
export type Feature = 'organize' | 'changes' | 'board' | 'board_actions';

/** Gate optional operations on the current socket's hello, including retries. */
export function allows(features: readonly string[], message: Op): boolean {
  switch (message.op) {
    case 'resume_queue':
    case 'remove_queued':
    case 'rename':
    case 'set_pinned':
    case 'set_settled':
    case 'start_fresh':
      return features.includes('organize');
    case 'list_changes':
    case 'read_change':
      return features.includes('changes');
    case 'watch_boards':
    case 'watch_posts':
    case 'load_earlier_posts':
    case 'choose':
    case 'set_username':
      return features.includes('board');
    case 'post':
      return features.includes('board') &&
        (message.reply === undefined || features.includes('board_actions'));
    case 'react':
    case 'pin_post':
    case 'remove_post':
      return features.includes('board') && features.includes('board_actions');
    case 'watch_threads':
    case 'watch_thread':
    case 'unwatch':
    case 'load_earlier':
    case 'list_models':
    case 'start_thread':
    case 'send_prompt':
    case 'answer':
    case 'stop':
    case 'mark_read':
    case 'outcome':
    case 'ping':
    case 'unpair':
      return true;
    // The handshake writes these before normal messages can be sent.
    case 'pair':
    case 'sign_in':
      return false;
  }
}

/** The protocol versions this app speaks. */
export const PROTOCOL = { min: 1, max: 1 };

export const LIMITS = {
  messageBytes: 1024 * 1024,
  /** Thread and board lists, chats and post streams share this per connection. */
  watches: 16,
  /** A prompt, or the text that goes with a denial. */
  textBytes: 200 * 1024,
  postBytes: 16 * 1024,
  deviceNameChars: 64,
  titleChars: 120,
};

export function byteLength(text: string): number {
  return new TextEncoder().encode(text).length;
}

/**
 * One message from the computer. `unknown` is a kind of message from a newer
 * computer, to be ignored. `null` is data that breaks the protocol.
 */
export function parseHostMessage(data: unknown): HostMessage | 'unknown' | null {
  try {
    const value = record(JSON.parse(string(data)));
    if (typeof value.type === 'string' && !Object.hasOwn(hostCases, value.type)) return 'unknown';
    return hostMessage(value);
  } catch {
    return null;
  }
}
