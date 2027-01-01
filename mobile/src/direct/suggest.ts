// Suggestions from a guest. A computer that gave this phone a suggestion link
// lets it queue text for one thread. The owner reads each one in Globe and
// sends or declines it, so nothing here reaches an agent by itself. A
// suggestion goes out once. A lost reply may be repeated only as the same
// suggestion, which the computer takes at most once.

import type { Rpc } from './rpc.ts';

export type ReceiptState =
  | 'pending' | 'sending' | 'sent' | 'queued' | 'declined' | 'withdrawn' | 'failed' | 'expired' | 'revoked';
const STATES: readonly string[] = [
  'pending', 'sending', 'sent', 'queued', 'declined', 'withdrawn', 'failed', 'expired', 'revoked',
];

export type Receipt = {
  id: string;
  text: string;
  state: ReceiptState;
  created: number;
  /** Why a failed one failed: `stale`, `missing`, `busy` or `unknown`. */
  reason: string | null;
};

export type Box = {
  thread: string;
  expires: number;
  /** False once the session ended. Nothing more can be suggested. */
  active: boolean;
  limits: { pending: number; textBytes: number };
  /** Newest first. */
  receipts: readonly Receipt[];
};

export type Proposal = {
  id: string;
  /** What was reviewed and sent. A retry sends exactly this. */
  text: string;
  state: 'pending' | 'uncertain' | 'failed';
  problem?: string;
};

export type SuggestState = {
  box: Box | null;
  draft: string;
  proposal: Proposal | null;
  /** The stream of receipts ended, or a withdrawal failed. */
  problem: string;
  /** Suggestions whose withdrawal the computer hasn't answered. */
  withdrawing: readonly string[];
};

/** What suggesting needs of a connection that is up and was given the grant. */
export type SuggestPlace = { key: string; line: Rpc };

const ID = /^[A-Za-z0-9_-]{1,64}$/;
const UNCERTAIN = 'Globe didn’t confirm this suggestion. Look at the list before you send it again.';

function check(ok: unknown): asserts ok {
  if (!ok) throw new Error('Globe sent something this app can’t read.');
}
const record = (value: unknown) => {
  check(typeof value === 'object' && value !== null && !Array.isArray(value));
  return value as Record<string, unknown>;
};
const time = (value: unknown) => {
  const at = typeof value === 'string' ? Date.parse(value) : NaN;
  check(Number.isFinite(at));
  return at;
};
const count = (value: unknown) => {
  check(Number.isSafeInteger(value) && (value as number) > 0);
  return value as number;
};

export function readReceipt(value: unknown): Receipt {
  const one = record(value);
  check(typeof one.proposalId === 'string' && ID.test(one.proposalId));
  check(typeof one.text === 'string' && STATES.includes(one.state as string));
  return {
    id: one.proposalId,
    text: one.text,
    state: one.state as ReceiptState,
    created: time(one.createdAt),
    reason: one.state === 'failed' && typeof one.reason === 'string' ? one.reason : null,
  };
}

/** One whole snapshot of this session's suggestions. */
export function readBox(value: unknown): Box {
  const box = record(value);
  const limits = record(box.limits);
  check(typeof box.threadId === 'string' && box.threadId && typeof box.active === 'boolean');
  check(Array.isArray(box.proposals));
  return {
    thread: box.threadId,
    expires: time(box.expiresAt),
    active: box.active,
    limits: { pending: count(limits.pending), textBytes: count(limits.textBytes) },
    receipts: box.proposals.map(readReceipt),
  };
}

const bytes = (text: string) => new TextEncoder().encode(text).length;

/** Why the computer would refuse this text, or ''. */
export function suggestionProblem(text: string, limits: Box['limits']): string {
  const start = text.trimStart();
  if (!start) return 'Write a suggestion first.';
  // Tab, line feed and carriage return are the only control characters it takes.
  if (/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/.test(text)) return 'Remove the control characters first.';
  if (start.startsWith('/')) return 'Only the owner can run slash commands.';
  if (bytes(start) > limits.textBytes) return 'This suggestion is too long.';
  return '';
}

const WORDS: Record<ReceiptState, string> = {
  pending: 'Waiting for the owner',
  sending: 'The owner is sending it',
  sent: 'Sent to the agent',
  queued: 'Sent, after the running reply',
  declined: 'Declined',
  withdrawn: 'Withdrawn',
  failed: 'Not sent',
  expired: 'Expired',
  revoked: 'Access ended',
};
const REASONS: Record<string, string> = {
  stale: 'The thread’s settings changed',
  missing: 'The thread is gone',
  busy: 'The thread couldn’t take it',
  unknown: 'Globe isn’t sure. Look at the chat',
};

export function receiptLabel(receipt: Receipt): string {
  const why = receipt.reason ? REASONS[receipt.reason] : undefined;
  return why ? `${WORDS[receipt.state]}. ${why}` : WORDS[receipt.state];
}

const refusal = (body: unknown) => {
  const reason = typeof body === 'object' && body !== null ? (body as Record<string, unknown>).reason : undefined;
  return typeof reason === 'string' ? reason : '';
};

export function createSuggester(deps: {
  newId(): string;
  changed(): void;
  place(): SuggestPlace | null;
}) {
  let box: Box | null = null;
  let draft = '';
  let proposal: Proposal | null = null;
  let problem = '';
  let stream: { key: string; call: number | null } | null = null;

  const withdrawing = new Set<string>();
  const pending = () => box?.receipts.filter((one) => one.state === 'pending').length ?? 0;
  const canPropose = () =>
    !!deps.place() && !!box?.active && proposal === null && pending() < box.limits.pending &&
    !suggestionProblem(draft, box.limits);

  /** The receipt list settles a proposal that no reply did. */
  function settle() {
    if (proposal && proposal.state !== 'pending' && box?.receipts.some((one) => one.id === proposal!.id)) {
      if (draft === proposal.text) draft = '';
      proposal = null;
    }
  }

  function propose(text: string, id: string) {
    const place = deps.place();
    if (!place || !box) return false;
    const mine: Proposal = { id, text, state: 'pending' };
    proposal = mine;
    problem = '';
    place.line.send('orbit.guest.propose', { threadId: box.thread, proposalId: id, text }, (result) => {
      if (proposal !== mine) return;
      if ('value' in result) {
        if (draft === mine.text) draft = '';
        proposal = null;
      } else if (result.error.uncertain || refusal(result.error.body) === 'unknown') {
        mine.state = 'uncertain';
        mine.problem = UNCERTAIN;
      } else {
        mine.state = 'failed';
        mine.problem = result.error.message;
      }
      settle();
      deps.changed();
    });
    deps.changed();
    return true;
  }

  return {
    read(): SuggestState {
      return { box, draft, proposal: proposal && { ...proposal }, problem, withdrawing: [...withdrawing] };
    },

    /** Follows the receipts while a connection with the grant is up. */
    sync() {
      const place = deps.place();
      if (!place) {
        stream = null;
        return;
      }
      if (stream?.key === place.key) return;
      const mine = { key: place.key, call: null as number | null };
      stream = mine;
      mine.call = place.line.send(
        'orbit.guest.proposals',
        {},
        () => {
          if (stream !== mine) return;
          if (box?.active) problem = 'Suggestions stopped. Connect again to see what became of them.';
          deps.changed();
        },
        (value) => {
          if (stream !== mine) return;
          try {
            box = readBox(value);
          } catch {
            problem = 'This phone couldn’t read the suggestions.';
            return deps.changed();
          }
          settle();
          deps.changed();
        },
      );
    },

    write(text: string) {
      if (!box) return;
      draft = text;
      if (proposal?.state === 'failed') proposal = null;
      deps.changed();
    },

    /** Whether a new suggestion can go out now. */
    canPropose,

    /** A new suggestion of what was written, under a new id. */
    send(): boolean {
      if (!canPropose()) return false;
      return propose(draft, `s-${deps.newId()}`.replace(/[^A-Za-z0-9_-]/g, '').slice(0, 64));
    },

    /** The same suggestion again, only when asked. The computer takes it at most once. */
    again(id: string): boolean {
      const lost = proposal;
      if (!lost || lost.id !== id || lost.state !== 'uncertain' || !box?.active) return false;
      return propose(lost.text, lost.id);
    },

    /** Forgets a failed or unconfirmed suggestion. What was written stays. */
    dismiss() {
      if (proposal?.state === 'pending') return;
      proposal = null;
      problem = '';
      deps.changed();
    },

    withdraw(id: string): boolean {
      const place = deps.place();
      const shown = box?.receipts.find((one) => one.id === id);
      if (!place || shown?.state !== 'pending' || withdrawing.has(id)) return false;
      withdrawing.add(id);
      place.line.send('orbit.guest.withdraw', { proposalId: id }, (result) => {
        withdrawing.delete(id);
        if ('error' in result) problem = result.error.message;
        deps.changed();
      });
      deps.changed();
      return true;
    },

    /** The connection ended. The list comes again with the next one. */
    disconnected() {
      stream = null;
    },

    /** A new session inherits nothing. */
    clear() {
      withdrawing.clear();
      box = null;
      draft = '';
      proposal = null;
      problem = '';
      stream = null;
    },
  };
}

export type Suggester = ReturnType<typeof createSuggester>;
