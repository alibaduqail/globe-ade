// Everything the screens use: one paired computer, its thread list, the open
// threads and the prompts on their way. `subscribe` and `getState` fit React's
// `useSyncExternalStore`. Nothing here writes to a log.

import { createActs, type Act, type ActOp, type ActReply } from './acts.ts';
import {
  TIMINGS,
  chooseVersion,
  createConnection,
  versionRefusal,
  type ConnectionDeps,
  type ConnectionState,
  type Refusal,
  type Reply,
  type Socket,
} from './connection.ts';
import { createOutbox, type OutboxItem, type PromptOp } from './outbox.ts';
import { isAllowedUrl } from './pairing-link.ts';
import {
  LIMITS,
  byteLength,
  parseHostMessage,
  type Answer,
  type HostError,
  type Op,
  type Settings,
  type Space,
  type Thread,
  type Turn,
} from './protocol.ts';
import {
  PAIRING_KEY,
  createCache,
  createDrafts,
  readJson,
  type Pairing,
  type Store,
} from './storage.ts';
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

export type ClientDeps = ConnectionDeps & {
  /** Protected storage that stays on this phone. */
  secrets: Store;
  /** Storage for the thread cache and the outbox. */
  data: Store;
};

export type ThreadView = ThreadCopy & {
  /** False while what is shown may be old. */
  live: boolean;
  /** The status is up to date, which can be before the turns are. Requests can be answered. */
  statusLive: boolean;
  /** Why the computer refused to show the thread. */
  error: HostError | null;
};

export type ClientState = {
  /** The paired computer, or `null` before pairing. */
  host: { name: string } | null;
  connection: ConnectionState;
  spaces: Space[];
  threads: Thread[];
  listLive: boolean;
  /** The threads that are open, by id. */
  open: Readonly<Record<string, ThreadView>>;
  outbox: readonly OutboxItem[];
  /** Answers and Stops whose result is not known yet. */
  acts: readonly Act[];
  /** When the computer was last heard from, for text that says what may be old. */
  lastContact: number | null;
};

export type HostFound = { id: string; name: string };

type Open = { refs: number; watch: string | null; view: ThreadView; savedAt: number };

const busy = (error: HostError) => error.code === 'busy';

/** How often a streaming reply is written to the cache. */
const SAVE_EVERY = 2_000;

const CONTACT_KEY = 'contact.v1';

const unreachable: Refusal = { code: 'unreachable', message: "Couldn't reach your computer." };
const cancelled: Refusal = { code: 'cancelled', message: 'Pairing was cancelled.' };
const tooLarge: HostError = { code: 'too_large', message: 'That message is too large to send.' };

function deviceName(name: string): string {
  const clean = name.replace(/[\u0000-\u001f\u007f-\u009f]/g, '').trim();
  return [...clean].slice(0, LIMITS.deviceNameChars).join('') || 'Phone';
}

export function createClient(deps: ClientDeps) {
  const { clock, secrets, data, dev = false } = deps;
  const cache = createCache(data);
  const drafts = createDrafts(data);
  let lastContact = readJson<number>(data, CONTACT_KEY);
  let pairing = readJson<Pairing>(secrets, PAIRING_KEY);
  let pairingWith: Omit<Pairing, 'device' | 'key'> | null = null;
  let pairingDone: ((refusal: Refusal | null) => void) | null = null;
  let list: ThreadList | null = cache.readList();
  let listLive = false;
  let listRefs = 0;
  let listWatch: string | null = null;
  let listError: HostError | null = null;
  const open = new Map<string, Open>();
  const listeners = new Set<() => void>();
  const outbox = createOutbox(data, changed);
  const acts = createActs(changed, ({ message }, reply) => {
    const thread = open.get(message.thread);
    if (message.op !== 'answer' || reply.kind !== 'result' || !thread?.view.status) return;
    // The computer took the answer, so the request is closed before a status says so.
    const { status } = thread.view;
    const requests = status.requests.filter((request) => request.id !== message.request);
    thread.view = { ...thread.view, status: { ...status, requests } };
  });

  function saveContact() {
    lastContact = connection.lastReceivedAt();
    try {
      data.set(CONTACT_KEY, JSON.stringify(lastContact));
    } catch {}
  }

  const connection = createConnection(deps, {
    state(next) {
      if (next.phase !== 'connected') {
        if (state.connection.phase === 'connected') saveContact();
        listLive = false;
        listWatch = null;
        listError = null;
        for (const thread of open.values()) {
          thread.watch = null;
          thread.view = { ...thread.view, live: false, statusLive: false, error: null };
        }
      }
      if (next.phase === 'refused') {
        // The computer no longer knows this phone, so the phone forgets it too.
        if (next.refusal.code === 'device_removed') wipe();
        finishPairing(next.refusal);
      }
      changed();
    },
    connected() {
      finishPairing(null);
      for (const { id, lost } of acts.all()) {
        if (!lost) continue;
        connection.send(deps.newId(), { op: 'outcome', of: id }, (reply) =>
          acts.outcome(id, reply),
        );
      }
      for (const item of outbox.items()) {
        if (item.state !== 'queued' && item.state !== 'unknown') continue;
        connection.send(deps.newId(), { op: 'outcome', of: item.id }, (reply) =>
          outbox.answered(item.id, reply),
        );
      }
      syncWatches();
    },
    pong() {
      // A busy computer may finish loading without sending a list change.
      if (syncWatches(busy)) changed();
    },
    paired(device, key) {
      if (!pairingWith) return;
      pairing = { ...pairingWith, device, key };
      try {
        secrets.set(PAIRING_KEY, JSON.stringify(pairing));
      } catch {
        pairing = null;
        connection.disconnect();
        finishPairing({
          code: 'could_not_save',
          message: "The phone couldn't save its key. Show a new code and pair again.",
        });
      }
    },
    push(push) {
      if (
        push.type === 'early_status' ||
        push.type === 'snapshot' ||
        push.type === 'changes' ||
        push.type === 'status'
      ) {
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

  let state = build();

  function build(): ClientState {
    return {
      host: pairing && { name: pairing.hostName },
      connection: connection.state(),
      spaces: list?.spaces ?? [],
      threads: list?.threads ?? [],
      listLive,
      open: Object.fromEntries([...open].map(([id, thread]) => [id, thread.view])),
      outbox: outbox.items(),
      acts: acts.all(),
      lastContact,
    };
  }

  function changed() {
    state = build();
    for (const listener of listeners) listener();
  }

  function finishPairing(refusal: Refusal | null) {
    const done = pairingDone;
    pairingDone = null;
    done?.(refusal);
  }

  /** Removes the key and every saved chat of the computer. */
  function wipe() {
    pairing = null;
    list = null;
    listLive = false;
    lastContact = null;
    for (const thread of open.values()) {
      thread.view = { ...emptyCopy, live: false, statusLive: false, error: null };
    }
    acts.clear();
    // One store that fails must not keep the others from being emptied.
    for (const erase of [
      () => secrets.delete(PAIRING_KEY),
      () => data.delete(CONTACT_KEY),
      cache.clear,
      outbox.clear,
      drafts.clear,
    ]) {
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

  /** Keep the newest chats and reserve a slot for the list. Returns whether a view changed. */
  function syncWatches(retry?: (error: HostError, id: string | null) => boolean) {
    if (connection.state().phase !== 'connected') return false;
    let updated = false;
    const room = LIMITS.watches - (listRefs > 0 ? 1 : 0);
    let remaining = open.size;
    for (const [id, thread] of open) {
      if (remaining-- > room) {
        if (!thread.watch) continue;
        unwatch(thread.watch);
        thread.watch = null;
        thread.view = { ...thread.view, live: false, statusLive: false };
        updated = true;
      } else if (!thread.watch && (!thread.view.error || retry?.(thread.view.error, id))) {
        watchThread(id, thread);
        updated = true;
      }
    }
    // The thread on screen gets its requests before the potentially long list.
    if (listRefs > 0 && !listWatch && (!listError || retry?.(listError, null))) watchList();
    return updated;
  }

  function watchList() {
    if (connection.state().phase !== 'connected') return;
    const watch = deps.newId();
    listWatch = watch;
    listError = null;
    connection.send(watch, { op: 'watch_threads' }, (reply) => {
      if (reply.kind !== 'error' || listWatch !== watch) return;
      listWatch = null;
      listError = reply.error;
    });
  }

  function watchThread(id: string, thread: Open) {
    if (connection.state().phase !== 'connected') return;
    const watch = deps.newId();
    thread.watch = watch;
    thread.view = { ...thread.view, live: false, statusLive: false, error: null };
    const after = thread.view.cursor ?? undefined;
    connection.send(watch, { op: 'watch_thread', thread: id, after }, (reply) => {
      if (reply.kind !== 'error' || thread.watch !== watch) return;
      thread.watch = null;
      thread.view = { ...thread.view, error: reply.error };
      if (reply.error.code === 'not_found') cache.deleteThread(id);
      changed();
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
    const previous = list;
    list = next;
    if (push.type === 'list') {
      listLive = true;
      cache.keepOnly(next.threads);
    }
    if (push.type === 'remove_thread') cache.deleteThread(push.thread);
    cache.writeList(next);
    if (push.type === 'list' || push.type === 'put_thread') {
      syncWatches((error, id) => {
        if (id === null || (!busy(error) && error.code !== 'not_found')) return false;
        if (push.type === 'list') return push.threads.some((thread) => thread.id === id);
        return push.thread.id === id && !previous?.threads.some((thread) => thread.id === id);
      });
    }
    changed();
  }

  function applyToThread(id: string, thread: Open, push: ThreadPush) {
    const next = applyPush(thread.view, push);
    if (next === 'rewatch') {
      unwatch(push.watch);
      thread.view = { ...thread.view, cursor: null };
      watchThread(id, thread);
      changed();
      return;
    }
    // A status ends the catching up that a new watch starts with.
    const live = thread.view.live || push.type === 'status';
    const statusLive = thread.view.statusLive || live || push.type === 'early_status';
    thread.view = { ...thread.view, ...next, live, statusLive };
    if (push.type !== 'changes' || clock.now() - thread.savedAt >= SAVE_EVERY) save(id, thread);
    seen(thread.view.turns);
    changed();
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

  return {
    getState: () => state,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },

    /** Connects, if the phone is paired. */
    start() {
      if (!pairing) return;
      const { url, hostId, device, key } = pairing;
      connection.connect({ url, hostId, auth: { kind: 'device', device, key } });
    },
    setForeground(active: boolean) {
      connection.setForeground(active);
      if (active) return;
      if (state.connection.phase === 'connected') {
        saveContact();
        changed();
      }
      for (const [id, thread] of open) save(id, thread);
    },
    setOnline: (online: boolean) => connection.setOnline(online),
    retry() {
      if (state.connection.phase !== 'connected') connection.retry();
      else if (syncWatches(() => true)) changed();
    },
    reloadThread(id: string) {
      if (syncWatches((_, thread) => thread === id)) changed();
    },

    /** Reads who answers at an address, for the user to confirm. Sends nothing. */
    readHost(url: string): Promise<{ host: HostFound } | { refusal: Refusal }> {
      return new Promise((resolve) => {
        if (!isAllowedUrl(url, dev)) return resolve({ refusal: unreachable });
        let socket: Socket | undefined;
        let settled = false;
        const finish = (found: { host: HostFound } | { refusal: Refusal }) => {
          if (settled) return;
          settled = true;
          cancel();
          socket?.close();
          resolve(found);
        };
        const cancel = clock.setTimeout(() => finish({ refusal: unreachable }), TIMINGS.open);
        socket = deps.open(url, {
          close: () => finish({ refusal: unreachable }),
          message(data) {
            const message = parseHostMessage(data);
            if (message === 'unknown') return;
            if (message?.type === 'error') return finish({ refusal: message.error });
            if (message?.type !== 'hello') return finish({ refusal: unreachable });
            const version = chooseVersion(message.protocol);
            if (typeof version === 'number') finish({ host: message.host });
            else finish({ refusal: versionRefusal(version) });
          },
        });
      });
    },
    /** `url` and `code` from the link, `host` from `readHost`. `null` when paired. */
    pair(input: {
      url: string;
      code: string;
      host: HostFound;
      name: string;
    }): Promise<Refusal | null> {
      if (pairing) {
        return Promise.resolve({ code: 'already_paired', message: 'Unpair this phone first.' });
      }
      const { url, code, host, name } = input;
      return new Promise((resolve) => {
        finishPairing(cancelled);
        pairingDone = resolve;
        pairingWith = { url, hostId: host.id, hostName: host.name };
        connection.connect({
          url,
          hostId: host.id,
          auth: { kind: 'pair', code, name: deviceName(name) },
        });
      });
    },
    /** Returns whether the computer may have paired this phone already. */
    cancelPairing(): boolean {
      if (!pairingDone) return false;
      const asked = connection.disconnect();
      finishPairing(cancelled);
      return asked;
    },
    /** `confirmed` is false when the computer still lists this phone. */
    unpair(): Promise<{ confirmed: boolean }> {
      return new Promise((resolve) => {
        connection.send(deps.newId(), { op: 'unpair' }, (reply) => {
          connection.disconnect();
          finishPairing(cancelled);
          wipe();
          changed();
          resolve({ confirmed: reply.kind === 'result' });
        });
      });
    },

    /** Watches the thread list until the returned function is called. */
    openList(): () => void {
      listRefs += 1;
      if (listRefs === 1 && syncWatches()) changed();
      let closed = false;
      return () => {
        if (closed) return;
        closed = true;
        listRefs -= 1;
        if (listRefs > 0) return;
        if (listWatch) unwatch(listWatch);
        listWatch = null;
        listError = null;
        listLive = false;
        syncWatches(busy);
        changed();
      };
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
      } else {
        // A retained screen that comes back goes to the end, with the newest chats.
        open.delete(id);
      }
      open.set(id, thread);
      const opened = thread;
      opened.refs += 1;
      syncWatches();
      if (opened.refs === 1) seen(opened.view.turns);
      changed();
      let closed = false;
      return () => {
        if (closed) return;
        closed = true;
        opened.refs -= 1;
        if (opened.refs > 0) return;
        open.delete(id);
        if (opened.watch) unwatch(opened.watch);
        opened.watch = null;
        save(id, opened);
        syncWatches(busy);
        changed();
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
      changed();
    },

    /** `seen` is what the thread showed when the user pressed send. */
    sendPrompt: (thread: string, text: string, settings: Settings, seen: Settings) =>
      submit({ op: 'send_prompt', thread, text, settings, seen }),
    startThread: (space: string, text: string, settings: Settings, replacing?: string) =>
      submit({ op: 'start_thread', space, text, settings }, undefined, replacing),
    /**
     * Only the user calls this. While the computer may have the message, it
     * goes again unchanged under the same id. A refused message is new, so it
     * takes a new id and the settings in `update`.
     */
    sendAgain(id: string, update?: { settings: Settings; seen: Settings }): string | null {
      const item = outbox.items().find((other) => other.id === id);
      if (!item || (item.state !== 'not_sent' && item.state !== 'unknown')) return null;
      if (state.connection.phase !== 'connected') return null;
      if (!item.error) return submit(item.message, item.id);
      return submit({ ...item.message, ...update }, deps.newId(), item.id);
    },
    discard: (id: string) => outbox.remove(id),
    /** Unsent text by thread id, or `new` for a new thread. */
    draft: drafts.get,
    setDraft: drafts.set,

    /** `null` while an earlier answer to this request is on its way. */
    answer(thread: string, requestId: string, answer: Answer): Promise<ActReply> | null {
      if (answer.kind === 'deny' && byteLength(answer.message ?? '') > LIMITS.textBytes) {
        return Promise.resolve({ kind: 'error', error: tooLarge });
      }
      return act({ op: 'answer', thread, request: requestId, answer });
    },
    /** `turn` is the running turn that the user sees. */
    stopTurn: (thread: string, turn: string) => act({ op: 'stop', thread, turn }),
    markRead: (thread: string) => request({ op: 'mark_read', thread }),
    listModels: () => request({ op: 'list_models' }),
  };
}

export type Client = ReturnType<typeof createClient>;
