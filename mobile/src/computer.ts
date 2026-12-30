// One computer: its connection, its thread list and message boards, what is open
// of both, and the prompts and posts on their way to it. Several of these are in `client.ts`, and none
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
import {
  NO_POSTS,
  applyBoardPush,
  applyPostPush,
  placeKey,
  prependPosts,
  type BoardList,
  type BoardPush,
  type PostPush,
  type Posts,
} from './boards.ts';
import { createOutbox, type OutboxItem, type PromptOp } from './outbox.ts';
import {
  LIMITS,
  allows,
  byteLength,
  type Answer,
  type HostError,
  type Op,
  type PostMark,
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

export type PlaceView = Posts & {
  /** False while what is shown may be old. */
  live: boolean;
  /** Why the computer refused to show it. */
  error: HostError | null;
};

type OpenPlace = {
  opened: number;
  space: string;
  task?: number;
  refs: number;
  watch: string | null;
  view: PlaceView;
};
type Open = {
  id: string;
  opened: number;
  refs: number;
  watch: string | null;
  view: ThreadView;
  savedAt: number;
};

const busy = (error: HostError) => error.code === 'busy';

/** How often a streaming reply is written to the cache. */
const SAVE_EVERY = 2_000;

const CONTACT_KEY = 'contact.v1';
const BOARDS_KEY = 'boards.v1';

const tooLarge: HostError = { code: 'too_large', message: 'That message is too large to send.' };

const neverArrived: HostError = { code: 'outcome_unknown', message: 'It never arrived.' };

const NO_LIST: ThreadList = { spaces: [], threads: [] };

export function createComputer(
  deps: ConnectionDeps & { data: Store },
  on: {
    changed(): void;
    listed(before: ThreadList | null, after: ThreadList): void;
    connected(): void;
    refused(refusal: Refusal): void;
    /** Throws if the key can't be saved. */
    paired(device: string, key: string): void;
    hello(host: { id: string; name: string }): void;
    /** It has message boards, and nobody has told it what to call the user. */
    unnamed(): void;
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
  let listError: HostError | null = null;
  let openingOrder = 0;
  const open = new Map<string, Open>();
  let boards = readJson<BoardList>(data, BOARDS_KEY);
  let boardsLive = false;
  let boardsWatch: string | null = null;
  let boardsError: HostError | null = null;
  const places = new Map<string, OpenPlace>();
  const outbox = createOutbox(data, on.changed);
  const taken = createTaken(data, on.changed);
  const acts = createActs(on.changed, ({ message }, reply) => {
    if (message.op !== 'answer' || reply.kind !== 'result') return;
    const thread = open.get(message.thread);
    if (!thread?.view.status) return;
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
        if (phase === 'connected') saveContact();
        listLive = false;
        listWatch = null;
        listError = null;
        for (const thread of open.values()) {
          thread.watch = null;
          thread.view = { ...thread.view, live: false, statusLive: false, error: null };
        }
        boardsWatch = null;
        boardsLive = false;
        boardsError = null;
        for (const place of places.values()) {
          place.watch = null;
          place.view = { ...place.view, live: false, error: null };
        }
      }
      phase = next.phase;
      if (next.phase === 'refused') on.refused(next.refusal);
      on.changed();
    },
    hello(hello) {
      on.hello(hello.host);
    },
    connected() {
      on.connected();
      for (const item of outbox.items()) {
        if (item.state !== 'queued' && item.state !== 'unknown') continue;
        // The computer can't say what became of a post. Its place shows it.
        if (item.message.op === 'post') continue;
        connection.send(deps.newId(), { op: 'outcome', of: item.id }, (reply) =>
          outbox.answered(item.id, reply),
        );
      }
      for (const { id, lost, message } of acts.all()) {
        if (lost && message.op !== 'choose') connection.send(deps.newId(), { op: 'outcome', of: id }, (reply) => acts.outcome(id, reply));
      }
      for (const { id, back } of taken.items()) {
        if (back) continue;
        connection.send(deps.newId(), { op: 'outcome', of: id }, (reply) =>
          cameBack(taken.answered(id, reply)),
        );
      }
      if (!hasBoards() && boards) {
        keepBoards(null);
        on.changed();
      }
      syncWatches();
    },
    pong() {
      // A busy computer may finish loading without sending any list change.
      if (syncWatches(busy)) on.changed();
    },
    paired: on.paired,
    push(push) {
      if (push.type === 'early_status' || push.type === 'snapshot' || push.type === 'changes' || push.type === 'status') {
        for (const [id, thread] of open) {
          if (thread.watch === push.watch) return applyToThread(id, thread, push);
        }
      } else if (push.type === 'posts' || push.type === 'put_post') {
        for (const place of places.values()) if (place.watch === push.watch) applyToPlace(place, push);
      } else if (push.type === 'boards' || push.type === 'put_board' || push.type === 'remove_board') {
        if (push.watch === boardsWatch) applyToBoards(push);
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
    boardsLive = false;
    for (const thread of open.values()) {
      thread.view = { ...emptyCopy, live: false, statusLive: false, error };
    }
    for (const place of places.values()) place.view = { ...NO_POSTS, live: false, error };
    keepBoards(null);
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

  /** Reserve the lists, then give the newest chats and board pages the remaining slots. */
  function syncWatches(retry?: (error: HostError, thread: string | null) => boolean) {
    if (phase !== 'connected') return false;
    const board = hasBoards();
    const room = LIMITS.watches - (listOpen ? (board ? 2 : 1) : 0);
    const pages = [...open.values(), ...(board ? places.values() : [])];
    pages.sort((a, b) => a.opened - b.opened);
    let updated = false;
    let remaining = pages.length;
    for (const page of pages) {
      const id = 'id' in page ? page.id : null;
      if (remaining-- > room) {
        if (!page.watch) continue;
        unwatch(page.watch);
        page.watch = null;
        if ('id' in page) page.view = { ...page.view, live: false, statusLive: false };
        else page.view = { ...page.view, live: false };
        updated = true;
      } else if (!page.watch && (!page.view.error || retry?.(page.view.error, id))) {
        if ('id' in page) watchThread(page.id, page);
        else watchPlace(page);
        updated = true;
      }
    }
    // Deliver the visible chat's requests ahead of a potentially long list.
    if (listOpen && !listWatch && (!listError || retry?.(listError, null))) watchList();
    if (board && listOpen && !boardsWatch && (!boardsError || retry?.(boardsError, null))) {
      watchBoards();
    }
    return updated;
  }

  function watchList() {
    if (phase !== 'connected') return;
    const watch = deps.newId();
    listWatch = watch;
    listError = null;
    connection.send(watch, { op: 'watch_threads' }, (reply) => {
      if (reply.kind !== 'error' || listWatch !== watch) return;
      listWatch = null;
      listError = reply.error;
    });
  }

  // The message boards.

  const hasBoards = () => connection.features.includes('board');

  function keepBoards(next: BoardList | null) {
    if (next === boards) return;
    boards = next;
    try {
      if (next) data.set(BOARDS_KEY, JSON.stringify(next));
      else data.delete(BOARDS_KEY);
    } catch {
      // Only a slower start next time.
    }
  }

  function watchBoards() {
    if (!hasBoards()) return;
    const watch = deps.newId();
    boardsWatch = watch;
    boardsError = null;
    connection.send(watch, { op: 'watch_boards' }, (reply) => {
      if (reply.kind !== 'error' || boardsWatch !== watch) return;
      boardsWatch = null;
      boardsError = reply.error;
    });
  }

  function applyToBoards(push: BoardPush) {
    if (push.type === 'boards') boardsLive = true;
    keepBoards(applyBoardPush(boards, push));
    if (push.type === 'boards') checkChoices();
    if (push.type === 'boards' && push.username === undefined) on.unnamed();
    on.changed();
  }

  /** After a lost connection, a question that is still open never got its answer. */
  function checkChoices() {
    for (const { id, lost, message } of acts.all()) {
      if (!lost || message.op !== 'choose') continue;
      const board = boards?.boards.find(({ space }) => space === message.space);
      const open = board?.questions.some((question) => question.id === message.question);
      acts.outcome(id, open ? { kind: 'error', error: neverArrived } : { kind: 'result', result: { kind: 'outcome' } });
    }
  }

  function watchPlace(place: OpenPlace) {
    if (!hasBoards()) return;
    const { space, task } = place;
    const watch = deps.newId();
    place.watch = watch;
    place.view = { ...place.view, live: false, error: null };
    connection.send(watch, { op: 'watch_posts', space, task }, (reply) => {
      if (reply.kind !== 'error' || place.watch !== watch) return;
      place.watch = null;
      place.view = { ...place.view, error: reply.error };
      on.changed();
    });
  }

  function applyToPlace(place: OpenPlace, push: PostPush) {
    place.view = { ...place.view, ...applyPostPush(place.view, push), live: true };
    // A post that names a message proves that the computer has its text.
    outbox.seen(place.view.posts.map((post) => post.post_id));
    on.changed();
  }

  /** What the computer has taken needs no more care, unless its place is about to show it. */
  function settlePosts() {
    for (const { id, state, message } of outbox.items()) {
      if (message.op !== 'post' || state !== 'started') continue;
      if (!places.has(placeKey(message.space, message.task))) outbox.remove(id);
    }
  }

  function watchThread(id: string, thread: Open) {
    if (phase !== 'connected') return;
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
    const previous = list;
    list = next;
    if (next.threads !== previous?.threads) on.listed(previous, next);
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
    if (!allows(connection.features, message)) return null;
    outbox.add({ id, message, state: 'sending' }, replacing);
    const limit = message.op === 'post' ? LIMITS.postBytes : LIMITS.textBytes;
    if (byteLength(message.text) > limit) {
      outbox.replied(id, { kind: 'error', error: tooLarge });
    } else {
      connection.send(id, message, (reply) => {
        outbox.replied(id, reply);
        settlePosts();
      });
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
    get boards() {
      return boards;
    },
    get boardsLive() {
      return boardsLive;
    },
    /** The places that are open, by `placeKey` of the computer's own ids. */
    get places(): [string, PlaceView][] {
      return [...places].map(([key, place]) => [key, place.view]);
    },
    get acts() {
      return acts.all();
    },
    get outbox(): readonly OutboxItem[] {
      return outbox.items();
    },
    get features() {
      return connection.features;
    },
    get taken() {
      return taken.items();
    },

    connect: (target: Target) => connection.connect(target),
    disconnect: () => connection.disconnect(),
    retry() {
      if (phase !== 'connected') connection.retry();
      else if (syncWatches(() => true)) on.changed();
    },
    reloadThread(id: string) {
      if (syncWatches((_, thread) => thread === id)) on.changed();
    },
    setForeground(active: boolean, keepConnected = false) {
      // A foreground service can keep the list live. Still save any open turns.
      connection.setForeground(active || keepConnected);
      if (active) return;
      if (phase === 'connected') {
        saveContact();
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
        if (syncWatches()) on.changed();
        return;
      }
      if (boardsWatch) unwatch(boardsWatch);
      boardsWatch = null;
      boardsLive = false;
      boardsError = null;
      if (listWatch) unwatch(listWatch);
      listWatch = null;
      listError = null;
      listLive = false;
      syncWatches(busy);
      on.changed();
    },
    /** Watches a thread until the returned function is called. */
    openThread(id: string): () => void {
      let thread = open.get(id);
      if (!thread) {
        const cached = cache.readThread(id) ?? emptyCopy;
        thread = {
          id,
          opened: 0,
          refs: 0,
          watch: null,
          savedAt: 0,
          view: { ...cached, live: false, statusLive: false, error: null },
        };
        open.set(id, thread);
      }
      thread.opened = ++openingOrder;
      const opened = thread;
      opened.refs += 1;
      syncWatches();
      if (opened.refs === 1) seen(opened.view.turns);
      on.changed();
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
        on.changed();
      };
    },
    /** Watches one place of a board until the returned function is called. */
    openPlace(space: string, task?: number): () => void {
      const key = placeKey(space, task);
      let place = places.get(key);
      if (!place) {
        place = { space, task, opened: 0, refs: 0, watch: null, view: { ...NO_POSTS, live: false, error: null } };
        places.set(key, place);
      }
      place.opened = ++openingOrder;
      const opened = place;
      opened.refs += 1;
      syncWatches();
      on.changed();
      let closed = false;
      return () => {
        if (closed) return;
        closed = true;
        opened.refs -= 1;
        if (opened.refs > 0) return;
        places.delete(key);
        if (opened.watch) unwatch(opened.watch);
        opened.watch = null;
        settlePosts();
        syncWatches(busy);
        on.changed();
      };
    },
    async loadEarlierPosts(space: string, task?: number): Promise<void> {
      const place = places.get(placeKey(space, task));
      const before = place?.view.posts[0]?.id;
      if (!place?.view.earlier || before === undefined) return;
      const reply = await request({ op: 'load_earlier_posts', space, task, before });
      if (reply.kind !== 'result' || reply.result.kind !== 'earlier_posts') return;
      place.view = { ...place.view, ...prependPosts(place.view, before, reply.result) };
      outbox.seen(reply.result.posts.map((post) => post.post_id));
      on.changed();
    },
    sendPost: (space: string, task: number | undefined, text: string, reply?: number) =>
      submit({ op: 'post', space, task, text, reply }),
    markPost: (space: string, mark: PostMark) => request({ ...mark, space }),
    choose: (space: string, question: number, choice: number) =>
      act({ op: 'choose', space, question, choice }),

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
      if (phase !== 'connected') return null;
      if (!item.error) return submit(item.message, item.id);
      const { message } = item;
      const next = message.op === 'post' ? message : { ...message, ...update };
      return submit(next, deps.newId(), item.id);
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
      if (!connection.features.includes('organize')) return { kind: 'not_sent' };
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
