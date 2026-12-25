// Answers, choices and Stops on their way. Each goes once. When the connection ends
// before the reply, the computer is asked what became of it, never told again.

import type { Reply } from './connection.ts';
import type { Op } from './protocol.ts';

export type ActOp = Extract<Op, { op: 'answer' | 'stop' | 'choose' }>;

export type Act = {
  /** The id of the message, which the computer keeps with its first reply. */
  id: string;
  message: ActOp;
  /** The connection ended before the reply. */
  lost: boolean;
};

/** `dropped` if the reply was lost and had to be asked for. */
export type ActReply = Reply & { dropped?: true };

function target(message: ActOp): string {
  if (message.op === 'choose') return JSON.stringify([message.space, message.question]);
  return JSON.stringify([message.thread, message.op === 'answer' ? message.request : message.turn]);
}

export function createActs(changed: () => void, settled: (act: Act, reply: ActReply) => void) {
  let acts: Act[] = [];
  const waiting = new Map<string, (reply: ActReply) => void>();

  function finish(act: Act, reply: ActReply) {
    acts = acts.filter((other) => other.id !== act.id);
    settled(act, reply);
    changed();
    waiting.get(act.id)?.(reply);
    waiting.delete(act.id);
  }

  const held = (id: string) => acts.find((act) => act.id === id);

  return {
    all: (): readonly Act[] => acts,
    /** `null` while an earlier one for the same request or turn is on its way. */
    start(id: string, message: ActOp, send: () => void): Promise<ActReply> | null {
      if (acts.some((act) => target(act.message) === target(message))) return null;
      acts = [...acts, { id, message, lost: false }];
      changed();
      return new Promise((resolve) => {
        waiting.set(id, resolve);
        send();
      });
    },
    replied(id: string, reply: Reply) {
      const act = held(id);
      if (!act) return;
      if (reply.kind !== 'lost') return finish(act, reply);
      acts = acts.map((other) => (other.id === id ? { ...other, lost: true } : other));
      changed();
    },
    /** What the computer says became of a lost one. */
    outcome(id: string, reply: Reply) {
      const act = held(id);
      // Lost again. The next connection asks once more.
      if (!act || reply.kind === 'lost' || reply.kind === 'not_sent') return;
      if (reply.kind === 'error') {
        const never = reply.error.code === 'outcome_unknown';
        return finish(act, never ? { ...reply, dropped: true } : { kind: 'lost' });
      }
      const { result, error } = reply.result.kind === 'outcome' ? reply.result : {};
      if (error) finish(act, { kind: 'error', error, dropped: true });
      else if (result) finish(act, { kind: 'result', result, dropped: true });
      else finish(act, { kind: 'lost' });
    },
    clear() {
      for (const act of acts) finish(act, { kind: 'lost' });
    },
  };
}
