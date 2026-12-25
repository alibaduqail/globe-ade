// What the screens show of organizing a thread from here: its menu, its queue
// and what is said when something didn't work. Without a screen.

import type { ComputerState, ThreadView } from './client.ts';
import type { Reply } from './connection.ts';
import { visible, type PromptRow } from './present.ts';
import type { Feature, Organize, Thread, ThreadState } from './protocol.ts';
import { isRunning } from './threads.ts';

/** Whether a computer has an optional part. An older Globe has none. */
export const offers = (computer: ComputerState | undefined, feature: Feature): boolean =>
  computer?.features.includes(feature) ?? false;

export type ThreadAct = {
  label: string;
  /** What to ask of the computer. Without it, a new title has to come first. */
  what: Organize | null;
  /** The agent has to stop first. */
  busy: boolean;
};

/** The thread's menu, with the words and the order of the computer's own. */
export function threadActs(thread: Thread, state: ThreadState): ThreadAct[] {
  const busy = isRunning(state);
  const { archived, settled, pinned } = thread;
  if (archived) {
    return [{ label: 'Restore', what: { op: 'set_archived', archived: false }, busy: false }];
  }
  const rename: ThreadAct = { label: 'Rename…', what: null, busy: false };
  const settle: ThreadAct = {
    label: settled ? 'Reopen' : 'Settle',
    what: { op: 'set_settled', settled: !settled },
    busy,
  };
  const archive: ThreadAct = { label: 'Archive', what: { op: 'set_archived', archived: true }, busy };
  if (settled) return [settle, rename, archive];
  const pin: ThreadAct = {
    label: pinned ? 'Unpin' : 'Pin',
    what: { op: 'set_pinned', pinned: !pinned },
    busy: false,
  };
  return [pin, rename, settle, archive];
}

/**
 * The prompts that wait on the computer, in their order and by their name
 * there. `acting` is the one that is being taken out.
 */
export function queueRows(
  view: ThreadView | undefined,
  connected: boolean,
  acting: string | null,
): PromptRow[] {
  const free = connected && view?.live;
  return (view?.status?.queue.prompts ?? []).flatMap(({ entry, text }) =>
    entry === undefined
      ? []
      : [
          {
            id: entry,
            text: visible(text),
            label: entry === acting ? 'Taking it out…' : 'Queued',
            warn: false,
            actions: free && entry !== acting ? ['edit' as const, 'discard' as const] : [],
          },
        ],
  );
}

export function pausedText(count: number): string {
  return count === 1
    ? 'The queue is paused. A prompt is waiting.'
    : `The queue is paused. ${count} prompts are waiting.`;
}

/** Why a change didn't count, or `null` if it did. */
export function organizeNotice(reply: Reply, op: Organize['op'] | 'take_back'): string | null {
  if (reply.kind === 'result') return null;
  if (reply.kind === 'not_sent') return 'Nothing was changed. You’re offline.';
  if (reply.kind === 'lost') {
    return op === 'take_back'
      ? 'The connection dropped. The text comes back here once your computer answers.'
      : 'The connection dropped. Check the thread before you try again.';
  }
  const { code, message } = reply.error;
  if (code === 'outcome_unknown' && op === 'take_back') {
    return 'Your computer can’t tell whether this prompt ran. Check the thread before you send it again.';
  }
  if (code === 'not_found') {
    if (op === 'resume_queue') return 'Nothing was started. The queue has changed.';
    if (op === 'remove_queued' || op === 'take_back') {
      return 'Nothing was changed. That prompt is no longer waiting.';
    }
    return 'Nothing was changed. The thread is gone.';
  }
  if (code === 'settings_changed') {
    return 'The model, effort or permissions of this thread have changed since the prompt was written. Edit the prompt and send it again.';
  }
  return `Nothing was changed. ${message}`;
}

/** A title as the computer takes it: one line, and nothing at its ends. */
export const cleanTitle = (text: string): string =>
  text.replace(/[\u0000-\u001f\u007f-\u009f]+/g, ' ').trim();
