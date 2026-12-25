// Prompts and posts that the user sent, kept with their text until the result is known.
// Nothing here sends anything, so nothing is ever sent twice by itself.

import type { Reply } from './connection.ts';
import type { HostError, Op } from './protocol.ts';
import { readJson, type Store } from './storage.ts';

export type PromptOp = Extract<Op, { op: 'send_prompt' | 'start_thread' | 'post' }>;

export type OutboxState = 'sending' | 'queued' | 'started' | 'not_sent' | 'unknown';

export type OutboxItem = {
  /** The id of the message, and so the computer's idempotency id. */
  id: string;
  /** The message itself, so that sending again is the same message. */
  message: PromptOp;
  state: OutboxState;
  /** Why the computer refused it, or why it could not leave the phone. */
  error?: HostError;
  /** The thread that `start_thread` made. */
  thread?: string;
};

/** After the first reply to a change, or the lack of one. */
export function settle(item: OutboxItem, reply: Reply): OutboxItem {
  const { id, message } = item;
  if (reply.kind === 'lost') return { id, message, state: 'unknown' };
  if (reply.kind === 'not_sent') return { id, message, state: 'not_sent' };
  // The computer wrote it down and can't say whether it ran. It must keep its id.
  if (reply.kind === 'error' && reply.error.code === 'outcome_unknown') {
    return { id, message, state: 'unknown' };
  }
  if (reply.kind === 'error') return { id, message, state: 'not_sent', error: reply.error };
  const { result } = reply;
  if (result.kind === 'queued') return { id, message, state: 'queued' };
  // A post stays until its place shows it, like a prompt that started.
  if (result.kind === 'started' || (message.op === 'post' && result.kind === 'done')) {
    return { id, message, state: 'started' };
  }
  if (result.kind === 'thread_started') {
    return { id, message, state: 'started', thread: result.thread };
  }
  return { id, message, state: 'unknown' };
}

/** After asking the computer what became of it. */
export function settleOutcome(item: OutboxItem, reply: Reply): OutboxItem {
  // The user has sent it again since asking, and that reply decides.
  if (item.state === 'sending') return item;
  if (reply.kind === 'result' && reply.result.kind === 'outcome') {
    const { result, error } = reply.result;
    if (error) return settle(item, { kind: 'error', error });
    return result ? settle(item, { kind: 'result', result }) : item;
  }
  if (reply.kind !== 'error' || reply.error.code !== 'outcome_unknown') return item;
  const { id, message } = item;
  // A queued prompt that the computer forgot never ran: the user
  // removed it there, or the computer stopped before it was saved.
  return { id, message, state: item.state === 'queued' ? 'not_sent' : 'unknown' };
}

const KEY = 'outbox.v1';

export function createOutbox(store: Store, changed: () => void) {
  // After a restart, a prompt that was on its way has an unknown result, and
  // one that started needs no more care. A new thread's first prompt is kept
  // until a turn shows it, because the thread may have failed to start.
  let items: OutboxItem[] = (readJson<OutboxItem[]>(store, KEY) ?? [])
    .filter((item) => item.state !== 'started' || item.thread)
    .map((item) => (item.state === 'sending' ? { ...item, state: 'unknown' } : item));

  function keep(next: OutboxItem[]) {
    items = next;
    try {
      store.set(KEY, JSON.stringify(items));
    } catch {
      // The older copy on disk still has the text, and asks again next time.
    }
    changed();
  }

  function update(id: string, change: (item: OutboxItem) => OutboxItem) {
    if (items.some((item) => item.id === id)) {
      keep(items.map((item) => (item.id === id ? change(item) : item)));
    }
  }

  return {
    items: () => items,
    /**
     * Saves before anything is sent. It throws if it can't, and then the
     * caller still has the text.
     */
    add(item: OutboxItem, replacing?: string) {
      const rest = items.filter((other) => other.id !== item.id && other.id !== replacing);
      const next = [...rest, item];
      store.set(KEY, JSON.stringify(next));
      items = next;
      changed();
    },
    replied: (id: string, reply: Reply) => update(id, (item) => settle(item, reply)),
    answered: (id: string, reply: Reply) => update(id, (item) => settleOutcome(item, reply)),
    /** A turn shows these ids, so the computer has their text. */
    seen(ids: (string | undefined)[]) {
      const rest = items.filter((item) => !ids.includes(item.id));
      if (rest.length !== items.length) keep(rest);
    },
    remove(id: string) {
      keep(items.filter((item) => item.id !== id));
    },
    clear() {
      items = [];
      store.delete(KEY);
      changed();
    },
  };
}
