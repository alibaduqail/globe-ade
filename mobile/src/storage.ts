// What the phone keeps. The pairing, with its key, goes in protected storage.
// The thread cache is bounded and each entry is written in one step.

import type { Thread, Turn } from './protocol.ts';
import type { ThreadCopy, ThreadList } from './threads.ts';

export type Store = {
  get(key: string): string | null;
  set(key: string, value: string): void;
  delete(key: string): void;
};

export function memoryStore(entries = new Map<string, string>()): Store {
  return {
    get: (key) => entries.get(key) ?? null,
    set: (key, value) => void entries.set(key, value),
    delete: (key) => void entries.delete(key),
  };
}

/** A part of `store` in which every key starts with `prefix`. */
export function scoped(store: Store, prefix: string): Store {
  return {
    get: (key) => store.get(prefix + key),
    set: (key, value) => store.set(prefix + key, value),
    delete: (key) => store.delete(prefix + key),
  };
}

/** A missing or damaged entry reads as nothing. */
export function readJson<T>(store: Store, key: string): T | null {
  try {
    const text = store.get(key);
    return text === null ? null : (JSON.parse(text) as T);
  } catch {
    return null;
  }
}

export type Pairing = {
  url: string;
  hostId: string;
  hostName: string;
  device: string;
  key: string;
};

export const PAIRING_KEY = 'globe.pairing';
/** What the person said that agents should call them. */
export const USERNAME_KEY = 'username.v1';
/** The posts for the person that were on this screen, by space. */
export const SEEN_KEY = 'seen.v1';
/** The computers besides the first that have something saved. */
export const COMPUTERS_KEY = 'computers.v1';

export const CACHE_LIMITS = { threads: 20, threadChars: 500_000 };

const INDEX = 'cache.v1.index';
const LIST = 'cache.v1.list';
const entry = (id: string) => `cache.v1.thread.${id}`;

export const DRAFT_LIMIT = 50;

const DRAFTS = 'drafts.v1';

/** Text the user typed and hasn't sent, by thread id. Kept over a restart. */
export function createDrafts(store: Store) {
  // The newest last, so that the oldest is the one dropped.
  const read = () => readJson<[string, string][]>(store, DRAFTS) ?? [];
  return {
    get: (key: string) => read().find(([other]) => other === key)?.[1] ?? '',
    set(key: string, text: string) {
      const rest = read().filter(([other]) => other !== key);
      const next: [string, string][] = text ? [...rest, [key, text]] : rest;
      try {
        store.set(DRAFTS, JSON.stringify(next.slice(-DRAFT_LIMIT)));
      } catch {
        // The text is still on screen.
      }
    },
    /** Forgets the drafts that `which` says, or all. */
    clear(which: (key: string) => boolean = () => true) {
      const held = read();
      const rest = held.filter(([key]) => !which(key));
      if (rest.length === 0) store.delete(DRAFTS);
      else if (rest.length < held.length) store.set(DRAFTS, JSON.stringify(rest));
    },
  };
}

export function createCache(store: Store) {
  const index = () => readJson<string[]>(store, INDEX) ?? [];
  /** Each turn as it was last written. One that didn't change keeps its object. */
  const written = new WeakMap<Turn, string>();
  /** A cache that can't be written is only a slower start next time. */
  const attempt = (write: () => void) => {
    try {
      write();
    } catch {}
  };

  function deleteThread(id: string) {
    attempt(() => {
      store.delete(entry(id));
      store.set(INDEX, JSON.stringify(index().filter((other) => other !== id)));
    });
  }

  return {
    readList: () => readJson<ThreadList>(store, LIST),
    writeList: (list: ThreadList) => attempt(() => store.set(LIST, JSON.stringify(list))),
    readThread: (id: string) => readJson<ThreadCopy>(store, entry(id)),
    /** Turns and cursor go in one value, so they can't disagree. */
    writeThread(id: string, copy: ThreadCopy) {
      const { turns, ...rest } = copy;
      const kept: string[] = [];
      let room = CACHE_LIMITS.threadChars - JSON.stringify({ ...rest, turns: [] }).length;
      // The oldest turns are left out. They can be loaded again.
      for (const turn of [...turns].reverse()) {
        const text = written.get(turn) ?? JSON.stringify(turn);
        written.set(turn, text);
        room -= text.length + 1;
        if (room < 0) break;
        kept.unshift(text);
      }
      if (room < 0 && !kept.length) return deleteThread(id);
      const earlier = rest.earlier || kept.length < turns.length;
      const head = JSON.stringify({ ...rest, earlier });
      const text = `${head.slice(0, -1)},"turns":[${kept.join(',')}]}`;
      attempt(() => {
        const ids = [id, ...index().filter((other) => other !== id)];
        // The index first, so `clear` also finds an entry left by a crash.
        store.set(INDEX, JSON.stringify(ids.slice(0, CACHE_LIMITS.threads)));
        for (const old of ids.slice(CACHE_LIMITS.threads)) store.delete(entry(old));
        store.set(entry(id), text);
      });
    },
    deleteThread,
    /** Drops the threads that the computer no longer lists. */
    keepOnly(threads: Thread[]) {
      for (const id of index()) if (!threads.some((t) => t.id === id)) deleteThread(id);
    },
    clear() {
      for (const id of index()) store.delete(entry(id));
      store.delete(INDEX);
      store.delete(LIST);
    },
  };
}
