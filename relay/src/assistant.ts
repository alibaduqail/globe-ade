// One assistant that runs on its maker's servers: its tasks, what it said and
// how it gets in. "Cloud assistants" in `docs/globe-connect.md`. It knows of
// nothing else in the account.

import { DurableObject } from 'cloudflare:workers';
import { sha256 } from '@noble/hashes/sha2.js';
import { utf8ToBytes } from '@noble/hashes/utils.js';
import { encode } from '../../mobile/src/connect/bytes.ts';
import type { Env } from './env.ts';
import { Refused, RpcError, respond, type Asked, type Reply } from './mcp.ts';
import { hash, random, same, serves } from './secrets.ts';
import { EVENT, challenge, deliver, isSecret, type Subscription, type Target } from './wake.ts';
import { isLoopback, publicAddress } from './web.ts';

/** Where the makers say that a sign-in comes back to. The others don't say. */
export const MAKERS = {
  chatgpt: { name: 'ChatGPT', sites: ['chatgpt.com'] },
  claude: { name: 'Claude', sites: ['claude.ai', 'claude.com'] },
  muse: { name: 'Muse', sites: null },
  grok: { name: 'Grok Bot', sites: null },
} as const;
export type Maker = keyof typeof MAKERS;

/** `name` is that of this object. It begins each token, and is no secret. */
export type Owner = { name: string; account: string; device: string; maker: Maker };

const WRITERS = ['user', 'main', 'globe', 'task'] as const;
type Writer = (typeof WRITERS)[number];
/** What the computer says of a task. */
export type What =
  | { type: 'assigned'; project: string; title: string; text: string }
  | { type: 'posted'; by: string; from: Writer; text: string }
  | { type: 'state'; state: 'sent_back'; text: string }
  | { type: 'state'; state: 'done' | 'dropped' }
  | { type: 'removed'; seq: number }
  | { type: 'removed'; n: number };

export type Status = { linked: boolean; looked: number | null; wakes: boolean; seq: number };
/** `what` is JSON text. */
export type Said = { n: number; at: number; task: string; what: string };
/** What a program asks for on the consent page. */
export type Wish = { client: string; redirect: string; challenge: string; resource: string };
export type Tokens = { access: string; refresh: string };

type Code = { digest: string; until: number };
type Granting = Wish & Code;
type Grant = {
  id: string;
  /** The authorization code that it came from, and the challenge of that. */
  from: string;
  challenge: string;
  client: string;
  resource: string;
  access: Code[];
  /** Refresh tokens that were given and not used yet. */
  next: string[];
  /** The one that was used last. Good until one of `next` is used. */
  before?: string;
};
type Key = { digest: string; used: boolean };
type Task = { task: string; project: string; title: string; text: string; state: string; read: number };
type Post = { id: number; seq: number | null; writer: string; by: string; text: string; at: number; seen: number };

const SECOND = 1000;
const MINUTE = 60 * SECOND;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;
export const CODE_MS = 10 * MINUTE;
const GRANTING_MS = 2 * MINUTE;
export const ACCESS_MS = HOUR;
const SUBSCRIPTION_MS = 7 * DAY;
/** A shorter wish would have the maker ask again all the time. */
const SHORTEST_SUBSCRIPTION_MS = 5 * MINUTE;
const CHECKED_MS = DAY;
const OLD_SECRET_MS = 10 * MINUTE;

const MOST_TASKS = 50;
const MOST_BYTES = 2 * 1024 * 1024;
const TEXT_BYTES = 16 * 1024;
const LINE_BYTES = 512;
const LAST_POSTS = 20;
/** How much of the new posts the list of tasks shows. */
const SHOWN_CHARS = 32_000;
const MOST_SUBSCRIPTIONS = 5;
const HOUR_DELIVERIES = 30;
/** How long things gather before one delivery, and the waits after a failure. */
const WAKE_SECONDS = 10;
const WAITS = [1, 6, 60, 360];
const TELL_AGAIN_MS = 30 * SECOND;

const size = (...texts: string[]) => texts.reduce((sum, text) => sum + utf8ToBytes(text).length, 0);
const isText = (text: unknown): text is string =>
  typeof text === 'string' && text !== '' && size(text) <= TEXT_BYTES;
const isLine = (text: unknown): text is string =>
  typeof text === 'string' && text !== '' && size(text) <= LINE_BYTES;
export const isTask = (task: unknown): task is string =>
  typeof task === 'string' && /^[\w-]{1,64}$/.test(task);
const isCount = (value: unknown): value is number => Number.isSafeInteger(value) && (value as number) > 0;

/** Nothing if a computer may not say this. */
export function readWhat(value: unknown): What | null {
  if (typeof value !== 'object' || value === null) return null;
  const { type, project, title, text, by, from, state, seq, n } = value as Record<string, unknown>;
  if (type === 'assigned' && isLine(project) && isLine(title) && isText(text)) {
    return { type, project, title, text };
  }
  if (type === 'posted' && isLine(by) && WRITERS.includes(from as Writer) && isText(text)) {
    return { type, by, from: from as Writer, text };
  }
  if (type === 'state' && state === 'sent_back' && isText(text)) return { type, state, text };
  if (type === 'state' && (state === 'done' || state === 'dropped')) return { type, state };
  if (type === 'removed' && isCount(seq)) return { type, seq };
  if (type === 'removed' && isCount(n)) return { type, n };
  return null;
}

/** On one line, in quotes, so that a name can't pass for a line of ours. */
const line = (text: string) => JSON.stringify(text.replace(/[\p{Cc}\u2028\u2029]+/gu, ' '));

/** Every line of a post is marked, so that no post can pass for another. */
const quote = (text: string) =>
  text
    .split(/\r\n|[\n\v\f\r\u0085\u2028\u2029]/)
    .map((one) => `> ${one.replace(/[^\P{Cc}\t]/gu, '')}`)
    .join('\n');

const STATES: Record<string, string> = {
  assigned: 'waiting for you to do it',
  sent_back: 'sent back to you',
  ready: 'you reported it ready',
  blocked: 'you reported that you are blocked',
};

function whoWrote({ writer, by }: Post): string {
  if (writer === 'me') return 'you';
  if (writer === 'main') return by ? `the main agent, ${line(by)}` : 'the main agent';
  if (writer === 'user') return `the user, ${line(by)}`;
  if (writer === 'globe') return 'Globe';
  return `another agent, ${line(by)}, who gives no orders`;
}

const showPost = (post: Post) =>
  `${new Date(post.at).toISOString()}, by ${whoWrote(post)}:\n${quote(post.text)}`;

const noTask = (task: string) =>
  new Refused(
    `You have no open task ${line(task.slice(0, 64))}. Call board_read without arguments to see your open tasks.`,
  );

export class Assistant extends DurableObject<Env> {
  /** Set for good once it was removed, for calls that were on their way. */
  #ended = false;

  get #name(): string {
    return this.#owner()!.name;
  }

  #get<T>(key: string): T | undefined {
    return this.ctx.storage.kv.get<T>(key);
  }

  #put(key: string, value: unknown) {
    this.ctx.storage.kv.put(key, value);
  }

  #rows<T>(query: string, ...values: (string | number | null)[]): T[] {
    return this.ctx.storage.sql.exec(query, ...values).toArray() as T[];
  }

  #owner(): Owner | undefined {
    return this.#ended ? undefined : this.#get<Owner>('owner');
  }

  /** The owner, unless the relay no longer serves them. Nothing is lost then. */
  #served(): Owner | undefined {
    const owner = this.#owner();
    return owner && serves(this.env, owner.account) ? owner : undefined;
  }

  // For the account.

  start(owner: Owner) {
    if (this.#ended || this.#owner()) return;
    this.#rows(
      'CREATE TABLE tasks (task TEXT PRIMARY KEY, project TEXT, title TEXT, text TEXT, state TEXT, read INTEGER)',
    );
    this.#rows(
      'CREATE TABLE posts (id INTEGER PRIMARY KEY, task TEXT, seq INTEGER, n INTEGER, writer TEXT, by TEXT, text TEXT, at INTEGER, seen INTEGER)',
    );
    this.#rows('CREATE TABLE said (n INTEGER PRIMARY KEY, at INTEGER, task TEXT, what TEXT)');
    this.#put('owner', owner);
  }

  async end() {
    this.#ended = true;
    await this.ctx.storage.deleteAll();
  }

  /** A new code ends the old one. `false` if there is no such assistant. */
  newCode(code: Code): boolean {
    if (!this.#owner()) return false;
    this.#put('code', code);
    return true;
  }

  /** A new key ends the old one, and what was asked for with it. */
  newKey(): string | null {
    if (!this.#owner()) return null;
    const key = `${this.#name}.${random()}`;
    this.#put('key', { digest: hash('key', key), used: false } satisfies Key);
    this.#put('targets', this.#targets());
    this.#changed();
    return key;
  }

  async setHook(hook: { url: string; key: string } | null): Promise<boolean> {
    if (!this.#owner()) return false;
    const others = this.#targets().filter((target) => target.kind !== 'hook');
    this.#put('targets', hook ? [...others, { kind: 'hook', id: 'hook', ...hook }] : others);
    this.#changed();
    await this.#wakeSoon();
    return true;
  }

  /** Takes what the computer says, once for each `seq`. */
  async say(seq: number, task: string, what: What): Promise<'done' | 'limit' | 'not_found'> {
    if (!this.#owner()) return 'not_found';
    if (seq <= (this.#get<number>('seq') ?? 0)) return 'done';
    const open = this.#task(task) !== undefined;
    if (what.type === 'assigned') {
      const count = this.#rows<{ count: number }>('SELECT count(*) AS count FROM tasks')[0]!.count;
      if (!open && count >= MOST_TASKS) return 'limit';
      if (!this.#fits(size(what.project, what.title, what.text))) return 'limit';
      this.#close(task);
      const { project, title, text } = what;
      this.#rows('INSERT INTO tasks VALUES (?, ?, ?, ?, ?, 0)', task, project, title, text, 'assigned');
    } else if (what.type === 'state' && what.state !== 'sent_back') {
      this.#close(task);
    } else if (what.type === 'removed') {
      const [column, number] = 'seq' in what ? ['seq', what.seq] : ['n', what.n];
      this.#rows(`DELETE FROM posts WHERE task = ? AND ${column} = ?`, task, number);
    } else {
      if (!open) return 'not_found';
      if (!this.#fits(size(what.text))) return 'limit';
      if (what.type === 'state') {
        this.#rows('UPDATE tasks SET state = ? WHERE task = ?', what.state, task);
        this.#addPost(task, { seq, writer: 'main', by: '', text: what.text });
      } else {
        this.#addPost(task, { seq, writer: what.from, by: what.by, text: what.text });
      }
    }
    this.#put('seq', seq);
    const orders = what.type === 'posted' ? what.from === 'main' || what.from === 'user' : what.type !== 'removed';
    if (orders) await this.#wakeSoon();
    return 'done';
  }

  /** How it stands, and what it said after `n` that the computer hasn't heard. */
  news(after: number): (Status & { said: Said[] }) | null {
    if (!this.#owner()) return null;
    const said = this.#rows<Said>('SELECT n, at, task, what FROM said WHERE n > ? ORDER BY n', after);
    return { ...this.#status(), said };
  }

  heard(n: number) {
    if (this.#owner()) this.#rows('DELETE FROM said WHERE n <= ?', n);
  }

  #status(): Status {
    const looked = this.#get<number>('looked') ?? null;
    return {
      linked: this.#grant() !== undefined || this.#get<Key>('key')?.used === true,
      looked,
      wakes: this.#targets().length > 0,
      seq: this.#get<number>('seq') ?? 0,
    };
  }

  /** Has the account ask for the news, and tries again if it doesn't. */
  #changed() {
    const owner = this.#owner();
    if (!owner) return;
    this.ctx.waitUntil(
      this.env.ACCOUNT.getByName(owner.account)
        .assistantNews(owner.device)
        .then(
          () => {
            if (this.#owner()) this.ctx.storage.kv.delete('tell');
          },
          async () => {
            if (!this.#owner()) return;
            this.#put('tell', Date.now() + TELL_AGAIN_MS);
            await this.#schedule();
          },
        ),
    );
  }

  // Getting in.

  #grant(): Grant | undefined {
    return this.#get<Grant>('grant');
  }

  /**
   * Takes the code that the person typed, once. The code belongs to a maker, so
   * the site of another one doesn't get in with it: its name comes back.
   */
  consent(digest: string, wish: Wish): { code: string } | { maker: Maker } | null {
    const owner = this.#served();
    const code = this.#get<Code>('code');
    if (!owner || !code || code.until <= Date.now() || !same(code.digest, digest)) return null;
    const { sites } = MAKERS[owner.maker];
    const back = new URL(wish.redirect);
    const known = sites?.some((site) => back.hostname === site || back.hostname.endsWith(`.${site}`));
    if (known === false && !isLoopback(back)) return { maker: owner.maker };
    this.ctx.storage.kv.delete('code');
    const given = `${this.#name}.${random()}`;
    this.#put('granting', {
      ...wish,
      digest: hash('authorization', given),
      until: Date.now() + GRANTING_MS,
    } satisfies Granting);
    return { code: given };
  }

  /** The tokens for an authorization code, or nothing. Ends an earlier grant. */
  exchange(code: string, client: string, redirect: string | null, verifier: string, resource: string): Tokens | null {
    if (!this.#served()) return null;
    const digest = hash('authorization', code);
    const proof = encode(sha256(utf8ToBytes(verifier)));
    const grant = this.#grant();
    if (grant && same(grant.from, digest)) {
      // Whoever comes with it a second time knows all that the first one knew.
      if (grant.client === client && same(grant.challenge, proof)) this.#endGrant();
      return null;
    }
    const granting = this.#get<Granting>('granting');
    if (!granting || granting.until <= Date.now() || !same(granting.digest, digest)) return null;
    if (granting.client !== client || !same(granting.challenge, proof)) return null;
    if (granting.resource !== resource || (redirect !== null && granting.redirect !== redirect)) return null;
    this.ctx.storage.kv.delete('granting');
    const { challenge } = granting;
    return this.#issue({ id: random(16), from: digest, challenge, client, resource, access: [], next: [] });
  }

  /**
   * New tokens for a refresh token. The one that was used last still works until
   * a newer one is used, because an answer can get lost. Any other one that this
   * grant gave out was used before, so somebody has a copy: the grant ends.
   */
  refresh(token: string, client: string, resource: string): Tokens | null {
    const grant = this.#served() && this.#grant();
    if (!grant || !same(grant.id, token.split('.')[1] ?? '')) return null;
    if (grant.client !== client || grant.resource !== resource) return null;
    const digest = hash('refresh', token);
    if (grant.next.some((one) => same(one, digest))) {
      return this.#issue({ ...grant, before: digest, next: [] });
    }
    if (grant.before && same(grant.before, digest)) return this.#issue(grant);
    this.#endGrant();
    return null;
  }

  #issue(grant: Grant): Tokens {
    const access = `${this.#name}.${random()}`;
    const refresh = `${this.#name}.${grant.id}.${random()}`;
    const now = Date.now();
    const good = grant.access.filter(({ until }) => until > now);
    this.#put('grant', {
      ...grant,
      access: [...good, { digest: hash('access', access), until: now + ACCESS_MS }].slice(-10),
      next: [...grant.next, hash('refresh', refresh)].slice(-5),
    } satisfies Grant);
    this.#put('targets', this.#targets());
    this.#changed();
    return { access, refresh };
  }

  #endGrant() {
    this.ctx.storage.kv.delete('grant');
    this.#put('targets', this.#targets());
    this.#changed();
  }

  /** What a token or key belongs to: a grant or a key that is good now. */
  #holder(token: string, resource: string): string | null {
    if (!this.#served()) return null;
    const grant = this.#grant();
    const digest = hash('access', token);
    const now = Date.now();
    if (grant?.resource === resource && grant.access.some((one) => one.until > now && same(one.digest, digest))) {
      return grant.id;
    }
    const key = this.#get<Key>('key');
    if (!key || !same(key.digest, hash('key', token))) return null;
    if (!key.used) {
      this.#put('key', { ...key, used: true } satisfies Key);
      this.#changed();
    }
    return key.digest;
  }

  /** The answer to one message of the assistant, or `null` if it may not come in. */
  async answer(token: string, resource: string, message: string, asked: Asked): Promise<Reply | null> {
    const holder = this.#holder(token, resource);
    if (!holder) return null;
    return respond(JSON.parse(message), asked, {
      read: (task) => this.#read(task),
      post: (task, text) => this.#speak(task, 'posted', text),
      report: (task, state, text) => this.#speak(task, state, text),
      subscribe: (params) => this.#subscribe(params, holder, () => this.#holder(token, resource) === holder),
      unsubscribe: (params) => this.#unsubscribe(params),
    });
  }

  // The tasks.

  #task(task: string): Task | undefined {
    return this.#rows<Task>('SELECT * FROM tasks WHERE task = ?', task)[0];
  }

  /** The last posts of a task, the oldest first. */
  #posts(task: string): Post[] {
    return this.#rows<Post>('SELECT * FROM posts WHERE task = ? ORDER BY id', task);
  }

  #close(task: string) {
    this.#rows('DELETE FROM posts WHERE task = ?', task);
    this.#rows('DELETE FROM tasks WHERE task = ?', task);
  }

  #addPost(task: string, post: { seq?: number; n?: number; writer: string; by: string; text: string }) {
    const { seq = null, n = null, writer, by, text } = post;
    this.#rows(
      'INSERT INTO posts (task, seq, n, writer, by, text, at, seen) VALUES (?, ?, ?, ?, ?, ?, ?, ?)',
      task, seq, n, writer, by, text, Date.now(), writer === 'me' ? 1 : 0,
    );
    // Nobody can read older ones here. The computer has them all.
    this.#rows(
      'DELETE FROM posts WHERE task = ?1 AND id NOT IN (SELECT id FROM posts WHERE task = ?1 ORDER BY id DESC LIMIT ?2)',
      task, LAST_POSTS,
    );
  }

  #fits(bytes: number): boolean {
    const [{ used }] = this.#rows<{ used: number }>(
      `SELECT (SELECT total(length(CAST(project || title || text AS BLOB))) FROM tasks)
        + (SELECT total(length(CAST(by || text AS BLOB))) FROM posts)
        + (SELECT total(length(CAST(what AS BLOB))) FROM said) AS used`,
    ) as [{ used: number }];
    return used + bytes <= MOST_BYTES;
  }

  /** The tasks that somebody who gives orders wrote in since it last looked. */
  #waiting(): string[] {
    return this.#rows<{ task: string }>(
      `SELECT task FROM tasks WHERE read = 0 OR EXISTS (SELECT 1 FROM posts
        WHERE posts.task = tasks.task AND seen = 0 AND writer IN ('main', 'user')) ORDER BY rowid`,
    ).map(({ task }) => task);
  }

  #read(name?: string): string {
    const looked = Math.floor(Date.now() / MINUTE) * MINUTE;
    if (this.#get<number>('looked') !== looked) {
      this.#put('looked', looked);
      this.#changed();
    }
    if (name !== undefined) {
      const task = this.#task(name);
      if (!task) throw noTask(name);
      const posts = this.#posts(name);
      this.#rows('UPDATE tasks SET read = 1 WHERE task = ?', name);
      this.#rows('UPDATE posts SET seen = 1 WHERE task = ?', name);
      return [
        `${this.#headline(task)}\nThe main agent wrote this task:\n${quote(task.text)}`,
        posts.length > 0 ? `Its last ${posts.length} posts, the oldest first:` : 'It has no posts yet.',
        ...posts.map(showPost),
        `When you have finished, or can’t go on, call task_report with task ${line(name)}.`,
      ].join('\n\n');
    }
    const tasks = this.#rows<Task>('SELECT * FROM tasks ORDER BY rowid');
    if (tasks.length === 0) return 'You have no open tasks. There is nothing to do until the main agent gives you one.';
    let room = SHOWN_CHARS;
    const parts = tasks.map((task) => {
      const call = `board_read with task ${line(task.task)}`;
      if (!task.read) return `${this.#headline(task)}\nNew. Call ${call} for its text.`;
      const fresh = this.#posts(task.task).filter(({ seen }) => !seen);
      if (fresh.length === 0) return `${this.#headline(task)}\nNothing new.`;
      const shown: string[] = [];
      for (const post of fresh) {
        const text = showPost(post);
        if (text.length > room) break;
        room -= text.length;
        shown.push(text);
        this.#rows('UPDATE posts SET seen = 1 WHERE id = ?', post.id);
      }
      const rest = fresh.length - shown.length;
      return [
        `${this.#headline(task)}\nNew posts: ${fresh.length}.`,
        ...shown,
        ...(rest > 0 ? [`${rest} more did not fit here. Call ${call}.`] : []),
      ].join('\n\n');
    });
    return [`Your open tasks: ${tasks.length}.`, ...parts].join('\n\n');
  }

  #headline({ task, project, title, state }: Task): string {
    return `Task ${task}: ${line(title)}, in the project ${line(project)}. State: ${STATES[state]}.`;
  }

  /** A post or a report, for the computer to hear. */
  #speak(name: string, kind: 'posted' | 'ready' | 'blocked', given: string): string {
    const task = this.#task(name);
    if (!task) throw noTask(name);
    // Half of a surrogate pair is no text, and the computer could not read it.
    const text = given.toWellFormed();
    if (size(text) > TEXT_BYTES) {
      throw new Refused(`That text has ${size(text)} bytes, and at most ${TEXT_BYTES} fit. Send a shorter one, or several posts.`);
    }
    const what = JSON.stringify(
      kind === 'posted' ? { type: 'posted', text } : { type: 'report', state: kind, text },
    );
    const done = kind === 'posted' ? 'Posted.' : 'Reported. The main agent closes the task or sends it back.';
    // An answer can get lost, and then the same call comes again.
    const last = this.#posts(name).at(-1);
    const again = last?.writer === 'me' && last.by === kind && last.text === text;
    if (again) return done;
    if (!this.#fits(size(what, text))) {
      throw new Refused('Nothing more fits until the user’s computer is on and has fetched what you said. Try again later.');
    }
    const n = (this.#get<number>('n') ?? 0) + 1;
    this.#put('n', n);
    this.#rows('INSERT INTO said VALUES (?, ?, ?, ?)', n, Date.now(), name, what);
    this.#addPost(name, { n, writer: 'me', by: kind, text });
    if (kind !== 'posted') this.#rows('UPDATE tasks SET state = ? WHERE task = ?', kind, name);
    this.#changed();
    return done;
  }

  // Waking.

  /** Those that are still good. A subscription ends with what asked for it. */
  #targets(): Target[] {
    const holders = [this.#grant()?.id, this.#get<Key>('key')?.digest];
    const now = Date.now();
    return (this.#get<Target[]>('targets') ?? []).filter(
      (target) => target.kind === 'hook' || (target.until > now && holders.includes(target.by)),
    );
  }

  #unit(): number {
    return Number(this.env.WAKE_SECONDS ?? WAKE_SECONDS) * SECOND;
  }

  /** Several things in a short while are one delivery. */
  async #wakeSoon() {
    const wake = this.#get<number>('wake') === undefined;
    if (wake && this.#targets().length > 0 && this.#waiting().length > 0) {
      this.#put('wake', Date.now() + this.#unit());
    }
    await this.#schedule();
  }

  async #schedule() {
    const times = [this.#get<number>('wake'), this.#get<number>('tell')];
    for (const target of this.#targets()) {
      times.push(target.send?.due, target.kind === 'event' ? target.until : undefined);
    }
    const due = times.filter((time) => time !== undefined);
    if (due.length > 0) await this.ctx.storage.setAlarm(Math.min(...due));
    else await this.ctx.storage.deleteAlarm();
  }

  /** Counts a delivery. If the hour is used up, when the next one begins. */
  #used(): number | null {
    const hour = Math.floor(Date.now() / HOUR);
    const had = this.#get<{ hour: number; count: number }>('deliveries');
    const count = had?.hour === hour ? had.count : 0;
    if (count >= HOUR_DELIVERIES) return (hour + 1) * HOUR;
    this.#put('deliveries', { hour, count: count + 1 });
    return null;
  }

  #update(id: string, change: (target: Target) => Target | null) {
    const targets = this.#targets().flatMap((target) => (target.id === id ? change(target) ?? [] : target));
    this.#put('targets', targets);
  }

  async alarm() {
    if (!this.#served()) return;
    const now = Date.now();
    const had = this.#get<Target[]>('targets')?.length ?? 0;
    const waiting = this.#waiting();
    const wake = this.#get<number>('wake');
    const wakes = wake !== undefined && wake <= now;
    if (wakes) this.ctx.storage.kv.delete('wake');
    const targets = this.#targets().map((target): Target => {
      // It has looked by itself meanwhile, so there is nothing to wake it for.
      if (waiting.length === 0) return { ...target, send: undefined };
      if (!wakes) return target;
      const event = `evt_${random(16)}`;
      const timestamp = new Date(now).toISOString();
      const body = JSON.stringify({ eventId: event, name: EVENT, timestamp, data: { tasks: waiting }, cursor: null });
      return { ...target, send: { event, body, tries: 0, due: now } };
    });
    this.#put('targets', targets);
    const tell = this.#get<number>('tell');
    if (tell !== undefined && tell <= now) this.ctx.storage.kv.delete('tell');
    if (targets.length < had || (tell !== undefined && tell <= now)) this.#changed();
    await Promise.all(targets.filter(({ send }) => send && send.due <= now).map((target) => this.#deliver(target)));
    if (this.#owner()) await this.#schedule();
  }

  async #deliver(target: Target) {
    const sent = target.send!;
    const later = this.#used();
    const came = later === null ? await deliver(this.env, target, sent) : null;
    if (!this.#owner()) return;
    this.#update(target.id, (current) => {
      // Something newer took its place, or the address changed, while this was out.
      if (current.send?.event !== sent.event || current.url !== target.url) return current;
      if (later !== null) return { ...current, send: { ...sent, due: later } };
      if (came === 'gone') return null;
      const wait = WAITS[sent.tries];
      if (came !== 'failed' || wait === undefined) return { ...current, send: undefined };
      return { ...current, send: { ...sent, tries: sent.tries + 1, due: Date.now() + wait * this.#unit() } };
    });
    if (came === 'gone') this.#changed();
  }

  /** The address in a wish for events, and the name of the subscription. */
  #readWish(params: Record<string, unknown>) {
    const { name, arguments: args, delivery } = params;
    const wrong = (text: string) => new RpcError(-32602, text);
    if (name !== EVENT) throw wrong(`There is one event, ${EVENT}.`);
    if (args !== undefined && args !== null && (typeof args !== 'object' || Object.keys(args).length > 0)) {
      throw wrong(`${EVENT} takes no arguments.`);
    }
    const { mode, url, secret } = (delivery ?? {}) as Record<string, unknown>;
    const address = publicAddress(url);
    if (mode !== 'webhook') throw wrong('Events come by webhook only.');
    if (!address) throw wrong('delivery.url has to be an https address with a public host name.');
    const id = `sub_${hash('subscription', [this.#name, address.href, name, '{}'].join('\n')).slice(0, 22)}`;
    return { id, url: address.href, secret };
  }

  async #subscribe(params: Record<string, unknown>, by: string, stillGood: () => boolean) {
    const { id, url, secret } = this.#readWish(params);
    if (!isSecret(secret)) throw new RpcError(-32602, 'delivery.secret has to be whsec_ and 24 to 64 bytes in Base64.');
    const { ttlMs } = params;
    if (ttlMs !== undefined && ttlMs !== null && !(typeof ttlMs === 'number' && ttlMs > 0)) {
      throw new RpcError(-32602, 'ttlMs has to be a number above 0.');
    }
    const find = () =>
      this.#targets().find((target): target is Subscription => target.kind === 'event' && target.id === id);
    const room = () => this.#targets().filter((target) => target.kind === 'event').length < MOST_SUBSCRIPTIONS;
    const failed = (reason: string) => new RpcError(-32015, 'CallbackEndpointError', { reason });
    const full = () => new RpcError(-32602, `At most ${MOST_SUBSCRIPTIONS} subscriptions. End one first.`);

    let checked = find()?.checked ?? 0;
    if (checked < Date.now() - CHECKED_MS) {
      if (!find() && !room()) throw full();
      // This too is a request to an address that somebody else chose.
      if (this.#used() !== null) throw failed('rate_limited');
      const target: Subscription = { kind: 'event', id, url, by, secret, until: 0, checked: 0 };
      const problem = await challenge(this.env, target);
      if (problem) throw failed(problem);
      if (!stillGood()) throw new RpcError(-32602, 'You were signed out meanwhile.');
      checked = Date.now();
    }
    const before = find();
    if (!before && !room()) throw full();
    const now = Date.now();
    const wanted = typeof ttlMs === 'number' ? ttlMs : SUBSCRIPTION_MS;
    const until = now + Math.min(Math.max(wanted, SHORTEST_SUBSCRIPTION_MS), SUBSCRIPTION_MS);
    const old = before && before.secret !== secret ? { secret: before.secret, until: now + OLD_SECRET_MS } : before?.old;
    const target: Subscription = { kind: 'event', id, url, by, secret, old, until, checked, send: before?.send };
    this.#put('targets', [...this.#targets().filter((one) => one.id !== id), target]);
    this.#changed();
    await this.#wakeSoon();
    return { id, refreshBefore: new Date(until).toISOString(), cursor: null, truncated: false };
  }

  #unsubscribe(params: Record<string, unknown>) {
    const { id } = this.#readWish(params);
    this.#update(id, () => null);
    this.#changed();
    return {};
  }
}

/** Which assistant a code is for, until it ends. One for each code. */
export class AssistantCode extends DurableObject<Env> {
  /** `false` if the code is taken. */
  async hold(name: string, until: number): Promise<boolean> {
    if (this.read() !== null) return false;
    this.ctx.storage.kv.put('for', { name, until });
    await this.ctx.storage.setAlarm(until);
    return true;
  }

  read(): string | null {
    const held = this.ctx.storage.kv.get<{ name: string; until: number }>('for');
    return held && held.until > Date.now() ? held.name : null;
  }

  async alarm() {
    await this.ctx.storage.deleteAll();
  }
}
