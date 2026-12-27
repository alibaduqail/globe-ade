// Prompts on their way from a computer's queue back into the composer. The text
// is saved here before the computer is asked to let go of the prompt, and stays
// until the composer has it. No function here sends anything.

import type { Reply } from './connection.ts';
import { readJson, type Store } from './storage.ts';

export type Taken = {
  /** The id of the `remove_queued`. */
  id: string;
  thread: string;
  /** Its name in the queue. */
  entry: string;
  text: string;
  /** The `send_prompt` it came from, if this phone sent it. */
  prompt?: string;
  /** Nothing more to wait for: the composer can have the text. */
  back: boolean;
};

const KEY = 'taken.v1';

type Fate = 'back' | 'stays' | 'wait';

/** After the first reply to the `remove_queued`, or the lack of one. */
function fate(reply: Reply): Fate {
  if (reply.kind === 'result') return 'back';
  if (reply.kind === 'lost') return 'wait';
  // Nobody knows. The text twice is better than the text lost.
  if (reply.kind === 'error' && reply.error.code === 'outcome_unknown') return 'back';
  return 'stays';
}

/** After asking the computer what became of it. */
function fateOf(outcome: Reply): Fate {
  if (outcome.kind === 'result' && outcome.result.kind === 'outcome') {
    const { error } = outcome.result;
    return error ? fate({ kind: 'error', error }) : 'back';
  }
  return outcome.kind === 'error' && outcome.error.code === 'outcome_unknown' ? 'back' : 'wait';
}

export function createTaken(store: Store, changed: () => void) {
  let items = readJson<Taken[]>(store, KEY) ?? [];

  function keep(next: Taken[]) {
    items = next;
    try {
      if (next.length) store.set(KEY, JSON.stringify(next));
      else store.delete(KEY);
    } catch {
      // The older copy on disk still has the text, and asks again next time.
    }
    changed();
  }

  /** Returns the prompt that came back, or null. */
  function settle(id: string, what: Fate): Taken | null {
    const item = items.find((one) => one.id === id);
    if (!item || what === 'wait') return null;
    if (what === 'stays') {
      keep(items.filter((one) => one !== item));
      return null;
    }
    keep(items.map((one) => (one === item ? { ...one, back: true } : one)));
    return item;
  }

  return {
    items: (): readonly Taken[] => items,
    /** Saves before anything is sent, and throws if it can't. */
    add(item: Taken) {
      const next = [...items, item];
      store.set(KEY, JSON.stringify(next));
      items = next;
    },
    replied: (id: string, reply: Reply) => settle(id, fate(reply)),
    answered: (id: string, outcome: Reply) => settle(id, fateOf(outcome)),
    /** The composer has it. */
    remove: (id: string) => keep(items.filter((one) => one.id !== id)),
    clear() {
      items = [];
      store.delete(KEY);
    },
  };
}
