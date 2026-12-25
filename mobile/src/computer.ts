// One computer: its connection, its thread list, the threads that are open and
// the prompts on their way to it. Several of these are in `client.ts`, and none
// waits for another. Ids here are the computer's own.

import {
  createConnection,
  type ConnectionDeps,
  type ConnectionState,
  type Refusal,
  type Reply,
  type Target,
} from './connection.ts';
import { createActs, type ActOp, type ActReply } from './acts.ts';
import { createOutbox, type OutboxItem, type PromptOp } from './outbox.ts';
import {
  LIMITS,
  byteLength,
  type Answer,
  type HostError,
  type Op,
  type Organize,
  type Settings,
  type Turn,
} from './protocol.ts';
import { createCache, readJson, type Store } from './storage.ts';
import { createTaken, type Taken } from './taken.ts';
import {
  applyListPush,
  applyPush,
  emptyCopy,
  prependTurns,
  type ListPush,
  type ThreadCopy,
  type ThreadList,
  type ThreadPush,
} from './threads.ts';

export type ThreadView = ThreadCopy & {
  /** False while what is shown may be old. */
  live: boolean;
  /** A request can be answered once its status arrives. */
  statusLive: boolean;
  /** Why the computer refused to show the thread. */
  error: HostError | null;
};

type Open = { refs: number; watch: string | null; view: ThreadView; savedAt: number };

/** How often a streaming reply is written to the cache. */
const SAVE_EVERY = 2_000;

const CONTACT_KEY = 'contact.v1';

const tooLarge: HostError = { code: 'too_large', message: 'That message is too large to send.' };

const NO_LIST: ThreadList = { spaces: [], threads: [] };

export function createComputer(
  deps: ConnectionDeps & { data: Store },
  on: {
    changed(): void;
    connected(): void;
    refused(refusal: Refusal): void;
    /** Throws if the key can't be saved. */
    paired(device: string, key: string): void;
    hello(host: { id: string; name: string }): void;
  },
) {
  const { clock, data } = deps;
  const cache = createCache(data);
  let lastContact = readJson<number>(data, CONTACT_KEY);
  let phase: ConnectionState['phase'] = 'stopped';
  let list: ThreadList | null = cache.readList();
  let listLive = false;
  let listOpen = false;
  let listWatch: string | null = null;
  const open = new Map<string, Open>();
  const outbox = createOutbox(data, on.changed);
  const taken = createTaken(data, on.changed);
  const acts = createActs(on.changed, ({ message }, reply) => {
    const thread = open.get(message.thread);
    if (message.op !== 'answer' || reply.kind !== 'result' || !thread?.view.status) return;
    const { status } = thread.view;
    const requests = status.requests.filter((request) => request.id !== message.request);
    thread.view = { ...thread.view, status: { ...status, requests } };
  });
  /** What the computer offered when it last said hello. */
  let features: readonly string[] = [];

  /** Remembers now as the last time the computer was known to be there. */
  function touch() {
    lastContact = clock.now();
    try {
      data.set(CONTACT_KEY, JSON.stringify(lastContact));
    } catch {}
  }

  const connection = createConnection(deps, {
    state(next) {
      if (next.phase !== 'connected') {
        if (phase === 'connected') touch();
        listLive = false;
        listWatch = null;
        for (const thread of open.values()) {
          thread.watch = null;
          thread.view = { ...thread.view, live: false, statusLive: false };
        }
      }
      phase = next.phase;
      if (next.phase === 'refused') on.refused(next.refusal);
      on.changed();
    },
    hello(hello) {
      features = hello.features;
      on.hello(hello.host);
    },
    connected() {
      on.connected();
      for (const item of outbox.items()) {
        if (item.state !== 'queued' && item.state !== 'unknown') continue;
        connection.send(deps.newId(), { op: 'outcome', of: item.id }, (reply) =>
          outbox.answered(item.id, reply),
        );
      }
      for (const { id, lost } of acts.all()) {
        if (lost) connection.send(deps.newId(), { op: 'outcome', of: id }, (reply) => acts.outcome(id, reply));
      }
      for (const { id, back } of taken.items()) {
        if (back) continue;
        connection.send(deps.newId(), { op: 'outcome', of: id }, (reply) =>
          cameBack(taken.answered(id, reply)),
        );
      }
      // A listener may have opened a watch already, on hearing of the connection.
      for (const [id, thread] of open) if (!thread.watch) watchThread(id, thread);
      if (listOpen && !listWatch) watchList();
    },
    paired: on.paired,
    push(push) {
      if (push.type === 'early_status' || push.type === 'snapshot' || push.type === 'changes' || push.type === 'status') {
        for (const [id, thread] of open) {
          if (thread.watch === push.watch) return applyToThread(id, thread, push);
        }
      } else if (push.watch === listWatch) {
        applyToList(push);
      }
    },
    invalid() {
      // What can't be read may be a change that was missed, so start over.
      for (const thread of open.values()) thread.view = { ...thread.view, cursor: null };
    },
  });

  /**
   * Drops the chats, which can be had again, and keeps what the user wrote.
   * `error` is for the threads that are open.
   */
  function forgetChats(error: HostError | null = null) {
    list = null;
    listLive = false;
    for (const thread of open.values()) {
      thread.view = { ...emptyCopy, live: false, statusLive: false, error };
    }
    try {
      cache.clear();
    } catch {}
  }

  /** Removes everything that was saved of the computer. */
  function wipe(error: HostError | null) {
    lastContact = null;
    forgetChats(error);
    acts.clear();
    // One store that fails must not keep the others from being emptied.
    for (const erase of [() => data.delete(CONTACT_KEY), outbox.clear, taken.clear]) {
      try {
        erase();
      } catch {}
    }
  }

  function request(op: Op): Promise<Reply> {
    return new Promise((resolve) => connection.send(deps.newId(), op, resolve));
  }

  function act(message: ActOp): Promise<ActReply> | null {
    const id = deps.newId();
    return acts.start(id, message, () =>
      connection.send(id, message, (reply) => acts.replied(id, reply)),
    );
  }

  function unwatch(watch: string) {
    connection.send(deps.newId(), { op: 'unwatch', watch });
  }

  function watchList() {
    const watch = deps.newId();
    listWatch = watch;
    connection.send(watch, { op: 'watch_threads' });
  }

  function watchThread(id: string, thread: Open) {
    const watch = deps.newId();
    thread.watch = watch;
    thread.view = { ...thread.view, live: false, statusLive: false, error: null };
    const after = thread.view.cursor ?? undefined;
    connection.send(watch, { op: 'watch_thread', thread: id, after }, (reply) => {
      if (reply.kind !== 'error' || thread.watch !== watch) return;
      thread.watch = null;
      thread.view = { ...thread.view, error: reply.error };
      if (reply.error.code === 'not_found') cache.deleteThread(id);
      on.changed();
    });
  }

  function save(id: string, thread: Open) {
    const { turns, earlier, cursor, status } = thread.view;
    if (!cursor) return;
    cache.writeThread(id, { turns, earlier, cursor, status });
    thread.savedAt = clock.now();
  }

  /** A turn that names a prompt proves that the computer has its text. */
  function seen(turns: Turn[]) {
    outbox.seen(turns.map((turn) => turn.prompt_id));
  }

  function applyToList(push: ListPush) {
    const next = applyListPush(list, push);
    if (!next) return;
    list = next;
    if (push.type === 'list') {
      listLive = true;
      cache.keepOnly(next.threads);
    }
    if (push.type === 'remove_thread') cache.deleteThread(push.thread);
    cache.writeList(next);
    on.changed();
  }

  function applyToThread(id: string, thread: Open, push: ThreadPush) {
    const next = applyPush(thread.view, push);
    if (next === 'rewatch') {
      unwatch(push.watch);
      thread.view = { ...thread.view, cursor: null };
      watchThread(id, thread);
      on.changed();
      return;
    }
    // A status ends the catching up that a new watch starts with.
    const live = thread.view.live || push.type === 'status';
    const statusLive = thread.view.statusLive || live || push.type === 'early_status';
    thread.view = { ...thread.view, ...next, live, statusLive };
    if (push.type !== 'changes' || clock.now() - thread.savedAt >= SAVE_EVERY) save(id, thread);
    seen(thread.view.turns);
    on.changed();
  }

  /** Saves the text first, then sends it once. Returns the item's id. */
  function submit(message: PromptOp, id = deps.newId(), replacing?: string): string | null {
    if (!message.text.trim()) return null;
    outbox.add({ id, message, state: 'sending' }, replacing);
    if (byteLength(message.text) > LIMITS.textBytes) {
      outbox.replied(id, { kind: 'error', error: tooLarge });
    } else {
      connection.send(id, message, (reply) => outbox.replied(id, reply));
    }
    return id;
  }

  /** The `send_prompt` of a waiting prompt, if this phone sent it. */
  function promptOf(thread: string, entry: string): string | undefined {
    const prompts = open.get(thread)?.view.status?.queue.prompts;
    const id = prompts?.find((one) => one.entry === entry)?.id;
    return outbox.items().some((item) => item.id === id) ? id : undefined;
  }

  /** The text is kept in `taken` now, so the outbox can let go of it. */
  function cameBack(item: Taken | null) {
    if (item?.prompt !== undefined) outbox.remove(item.prompt);
  }

  return {
    get connection() {
      return connection.state();
    },
    get list() {
      return list ?? NO_LIST;
    },
    get listLive() {
      return listLive;
    },
    get lastContact() {
      return lastContact;
    },
    /** The threads that are open, with the computer's own ids. */
    get open(): [string, ThreadView][] {
      return [...open].map(([id, thread]) => [id, thread.view]);
    },
    get acts() {
      return acts.all();
    },
    get outbox(): readonly OutboxItem[] {
      return outbox.items();
    },
    get features() {
      return features;
    },
    get taken() {
      return taken.items();
    },

    connect: (target: Target) => connection.connect(target),
    disconnect: () => connection.disconnect(),
    retry: () => connection.retry(),
    setForeground(active: boolean) {
      connection.setForeground(active);
      if (active) return;
      if (phase === 'connected') {
        touch();
        on.changed();
      }
      for (const [id, thread] of open) save(id, thread);
    },
    setOnline: (online: boolean) => connection.setOnline(online),
    forgetChats,
    wipe,
    request,

    setListOpen(next: boolean) {
      if (next === listOpen) return;
      listOpen = next;
      if (next) {
        if (phase === 'connected') watchList();
        return;
      }
      if (!listWatch) return;
      unwatch(listWatch);
      listWatch = null;
      listLive = false;
      on.changed();
    },
    /** Watches a thread until the returned function is called. */
    openThread(id: string): () => void {
      let thread = open.get(id);
      if (!thread) {
        const cached = cache.readThread(id) ?? emptyCopy;
        thread = {
          refs: 0,
          watch: null,
          savedAt: 0,
          view: { ...cached, live: false, statusLive: false, error: null },
        };
        open.set(id, thread);
        if (phase === 'connected') watchThread(id, thread);
        seen(cached.turns);
      }
      const opened = thread;
      opened.refs += 1;
      on.changed();
      let closed = false;
      return () => {
        if (closed) return;
        closed = true;
        opened.refs -= 1;
        if (opened.refs > 0) return;
        open.delete(id);
        if (opened.watch) unwatch(opened.watch);
        save(id, opened);
        on.changed();
      };
    },
    async loadEarlier(id: string): Promise<void> {
      const thread = open.get(id);
      const before = thread?.view.turns[0]?.id;
      if (!thread?.view.earlier || before === undefined) return;
      const reply = await request({ op: 'load_earlier', thread: id, before });
      if (reply.kind !== 'result' || reply.result.kind !== 'earlier_turns') return;
      const { turns, earlier } = reply.result;
      thread.view = { ...thread.view, ...prependTurns(thread.view, before, turns, earlier) };
      seen(turns);
      on.changed();
    },

    sendPrompt: (thread: string, text: string, settings: Settings, seen: Settings) =>
      submit({ op: 'send_prompt', thread, text, settings, seen }),
    startThread: (space: string, text: string, settings: Settings) =>
      submit({ op: 'start_thread', space, text, settings }),
    /**
     * Only the user calls this. While the computer may have the message, it
     * goes again unchanged under the same id. A refused message is new, so it
     * takes a new id and the settings in `update`.
     */
    sendAgain(id: string, update?: { settings: Settings; seen: Settings }): string | null {
      const item = outbox.items().find((other) => other.id === id);
      if (!item || (item.state !== 'not_sent' && item.state !== 'unknown')) return null;
      if (phase !== 'connected') return null;
      if (!item.error) return submit(item.message, item.id);
      return submit({ ...item.message, ...update }, deps.newId(), item.id);
    },
    discard: (id: string) => outbox.remove(id),
    answer(thread: string, requestId: string, answer: Answer): Promise<ActReply> | null {
      if (answer.kind === 'deny' && byteLength(answer.message ?? '') > LIMITS.textBytes) {
        return Promise.resolve({ kind: 'error', error: tooLarge });
      }
      return act({ op: 'answer', thread, request: requestId, answer });
    },
    /** `turn` is the running turn that the user sees. */
    stopTurn: (thread: string, turn: string) => act({ op: 'stop', thread, turn }),
    markRead: (thread: string) => request({ op: 'mark_read', thread }),

    async organize(thread: string, what: Organize): Promise<Reply> {
      const prompt = what.op === 'remove_queued' ? promptOf(thread, what.entry) : undefined;
      const reply = await request({ ...what, thread });
      if (prompt !== undefined && reply.kind === 'result') outbox.remove(prompt);
      return reply;
    },
    /**
     * Takes a waiting prompt out of the queue to edit it. Its text is in
     * `taken` until `received`. Throws if the text can't be saved.
     */
    async takeBack(thread: string, entry: string, text: string): Promise<Reply> {
      if (phase !== 'connected') return { kind: 'not_sent' };
      const id = deps.newId();
      const prompt = promptOf(thread, entry);
      taken.add({ id, thread, entry, text, prompt, back: false });
      return new Promise((resolve) =>
        connection.send(id, { op: 'remove_queued', thread, entry }, (reply) => {
          cameBack(taken.replied(id, reply));
          resolve(reply);
        }),
      );
    },
    received: taken.remove,
  };
}

export type Computer = ReturnType<typeof createComputer>;
