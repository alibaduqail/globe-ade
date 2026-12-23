// What the phone keeps. The pairing, with its key, goes in protected storage.
// The thread cache is bounded and each entry is written in one step.

import type { Thread } from './protocol.ts';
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

export const CACHE_LIMITS = { threads: 20, threadChars: 500_000 };

const INDEX = 'cache.v1.index';
const LIST = 'cache.v1.list';
const entry = (id: string) => `cache.v1.thread.${id}`;

export function createCache(store: Store) {
  const index = () => readJson<string[]>(store, INDEX) ?? [];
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
      let kept = copy;
      let text = JSON.stringify(kept);
      // The oldest turns go first. They can be loaded again.
      while (text.length > CACHE_LIMITS.threadChars && kept.turns.length > 1) {
        kept = { ...kept, turns: kept.turns.slice(1), earlier: true };
        text = JSON.stringify(kept);
      }
      if (text.length > CACHE_LIMITS.threadChars) return deleteThread(id);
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
