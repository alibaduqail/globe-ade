// What the phone holds of the thread list and of one thread, and how the
// computer's pushes change it. No function here has a side effect.

import type {
  Change,
  Cursor,
  HostMessage,
  ModelRef,
  Settings,
  Space,
  Status,
  Thread,
  ThreadState,
  Turn,
} from './protocol.ts';

type Push<T extends HostMessage['type']> = Extract<HostMessage, { type: T }>;

export type ListPush = Push<
  'list' | 'put_space' | 'remove_space' | 'put_thread' | 'remove_thread'
>;
export type ThreadPush = Push<'early_status' | 'snapshot' | 'changes' | 'status'>;

export type ThreadList = { spaces: Space[]; threads: Thread[] };

/** A thread's turns and the cursor that says where they end, always together. */
export type ThreadCopy = {
  turns: Turn[];
  /** Whether the computer has turns older than these. */
  earlier: boolean;
  cursor: Cursor | null;
  status: Status | null;
};

export const emptyCopy: ThreadCopy = { turns: [], earlier: false, cursor: null, status: null };

function upsert<T extends { id: string }>(entries: T[], entry: T): T[] {
  return entries.some((e) => e.id === entry.id)
    ? entries.map((e) => (e.id === entry.id ? entry : e))
    : [...entries, entry];
}

/** `null` until the first `list` arrives. */
export function applyListPush(held: ThreadList | null, push: ListPush): ThreadList | null {
  if (push.type === 'list') return { spaces: push.spaces, threads: push.threads };
  if (held === null) return null;
  switch (push.type) {
    case 'put_space':
      return { ...held, spaces: upsert(held.spaces, push.space) };
    case 'remove_space':
      return { ...held, spaces: held.spaces.filter((s) => s.id !== push.space) };
    case 'put_thread':
      return { ...held, threads: upsert(held.threads, push.thread) };
    case 'remove_thread':
      return { ...held, threads: held.threads.filter((t) => t.id !== push.thread) };
  }
}

function applyChange(turns: Turn[], change: Change): Turn[] {
  if (change.change === 'put_turn') {
    const old = turns.find((t) => t.id === change.turn.id);
    return upsert(turns, { ...change.turn, items: old?.items ?? [] });
  }
  // A turn or item that isn't held is ignored.
  return turns.map((turn) => {
    if (turn.id !== change.turn) return turn;
    if (change.change === 'put_item') return { ...turn, items: upsert(turn.items, change.item) };
    return {
      ...turn,
      items: turn.items.map((item) =>
        item.id === change.item && item.kind !== 'tool'
          ? { ...item, text: item.text + change.text }
          : item,
      ),
    };
  });
}

/**
 * `rewatch` means the push doesn't follow the copy in hand. It is not applied,
 * and the thread has to be watched again from a new snapshot.
 */
export function applyPush(held: ThreadCopy, push: ThreadPush): ThreadCopy | 'rewatch' {
  if (push.type === 'status' || push.type === 'early_status') {
    return { ...held, status: push.status };
  }
  if (push.type === 'snapshot') {
    return { ...held, turns: push.turns, earlier: push.earlier, cursor: push.cursor };
  }
  const { cursor, changes } = push;
  if (
    held.cursor === null ||
    cursor.run !== held.cursor.run ||
    cursor.seq < held.cursor.seq ||
    // The same place again would add appended text twice.
    (cursor.seq === held.cursor.seq && changes.length > 0)
  ) {
    return 'rewatch';
  }
  return { ...held, turns: changes.reduce(applyChange, held.turns), cursor };
}

/** Puts loaded turns in front, unless the copy was replaced in the meantime. */
export function prependTurns(
  held: ThreadCopy,
  before: string,
  turns: Turn[],
  earlier: boolean,
): ThreadCopy {
  if (held.turns[0]?.id !== before) return held;
  return { ...held, turns: [...turns, ...held.turns], earlier };
}

const RUNNING: ThreadState[] = ['preparing', 'running', 'waiting', 'stopping'];

export const isRunning = (state: ThreadState) => RUNNING.includes(state);

/** The main list: what needs the user, then what runs, then the latest. */
export function mainThreads(threads: Thread[]): Thread[] {
  const rank = (t: Thread) => (t.needs_attention ? 0 : isRunning(t.state) ? 1 : 2);
  return threads
    .filter((t) => !t.settled && !t.archived)
    .sort((a, b) => rank(a) - rank(b) || b.active_ms - a.active_ms);
}

/** The words the computer uses. */
export function stateLabel({ state, step }: { state: ThreadState; step?: string }): string {
  if (state === 'preparing' && step) return step;
  return state.charAt(0).toUpperCase() + state.slice(1);
}

/** A new thread starts with the space's model, and always asks before it acts. */
export function newThreadSettings(model: ModelRef): Settings {
  return { model, permissions: 'manual' };
}
