// Android follows the same signed-in list as the Threads screen. Never infer
// an event from a cached list alone, or from a snapshot of an old reply.
import type { Thread } from './protocol.ts';
import { isRunning } from './threads.ts';

export type Alerts = { attention: boolean; replies: string[] };
export const NO_ALERTS: Alerts = { attention: false, replies: [] };

export function readAlerts(saved: unknown): Alerts {
  if (!saved || typeof saved !== 'object') return NO_ALERTS;
  const value = saved as Partial<Alerts>;
  if (!Array.isArray(value.replies) || !value.replies.every((id) => typeof id === 'string')) {
    return NO_ALERTS;
  }
  return { attention: value.attention === true, replies: value.replies };
}

export function configure(alerts: Alerts, enabled: boolean, thread?: string): Alerts {
  if (thread === undefined) return { ...alerts, attention: enabled };
  const replies = new Set(alerts.replies);
  if (enabled) replies.add(thread);
  else replies.delete(thread);
  return { ...alerts, replies: [...replies] };
}

export function watching(alerts: Alerts): boolean {
  return alerts.attention || alerts.replies.length > 0;
}

export type AlertSink = {
  posted?(): { thread: string; answer: boolean }[];
  notifyThread(thread: string, needsAnswer: boolean): void;
  dismiss(thread: string): void;
};

/** One notification per thread. A request replaces a reply and takes priority. */
export function createAlerts(sink: AlertSink) {
  const shown = new Map<string, 'answer' | 'reply'>();
  for (const note of sink.posted?.() ?? []) {
    shown.set(note.thread, note.answer ? 'answer' : 'reply');
  }
  return (before: Thread[], after: Thread[], options: Alerts, viewing: string | null) => {
    const earlier = new Map(before.map((t) => [t.id, t]));
    const replies = new Set(options.replies);
    const remaining = new Set(shown.keys());
    for (const thread of after) {
      const { id, state, needs_attention, unread, active_ms } = thread;
      if (thread.archived || thread.settled || id === viewing) continue;
      const previous = earlier.get(id);
      if (needs_attention && options.attention) {
        if (!previous?.needs_attention && shown.get(id) !== 'answer') {
          sink.notifyThread(id, true);
          shown.set(id, 'answer');
        }
        if (shown.get(id) === 'answer') remaining.delete(id);
      } else if (state === 'done' && unread && replies.has(id)) {
        // Mark unread on an old result must not trigger a completion.
        if (previous && (isRunning(previous.state) || active_ms > previous.active_ms)) {
          sink.notifyThread(id, false);
          shown.set(id, 'reply');
        }
        if (shown.get(id) === 'reply') remaining.delete(id);
      }
    }
    for (const id of remaining) {
      sink.dismiss(id);
      shown.delete(id);
    }
  };
}
