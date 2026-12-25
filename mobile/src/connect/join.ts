// Joining: "Joining" in `docs/globe-connect.md`. N is the new device and A the
// one that approves. Each side is a state machine without a socket. Every rule
// that keeps the relay from guessing a code is here and not in a screen.

import { decode, encode, hash, join, lengthed, type Random } from './bytes.ts';
import {
  checkList,
  readDevice,
  type Body,
  type Checked,
  type Device,
  type Entry,
  type ListState,
  type Problem,
} from './list.ts';

export const ROUNDS = 20;

/** `who(N)`: what both sides saw of the new device. */
function who(device: Device): Uint8Array {
  return join(
    decode(device.id, 32)!,
    decode(device.channel, 32)!,
    lengthed(device.kind),
    lengthed(device.name),
  );
}

export function commitOf(nonceN: Uint8Array, device: Device): string {
  return encode(hash('globe-connect commit v1\n', nonceN, who(device)));
}

/** The six digits. `approver` and `first` are base64url, as in the messages. */
export function codeOf(input: {
  nonceN: Uint8Array;
  nonceA: Uint8Array;
  device: Device;
  approver: string;
  first: string;
}): string {
  const digest = hash(
    'globe-connect code v1\n',
    input.nonceN,
    input.nonceA,
    who(input.device),
    decode(input.approver, 32)!,
    decode(input.first, 32)!,
  );
  let number = 0;
  for (const byte of digest.subarray(0, 8)) number = (number * 256 + byte) % 1_000_000;
  return String(number).padStart(6, '0');
}

/** `123 456`, as both screens show it. */
export function showCode(code: string): string {
  return `${code.slice(0, 3)} ${code.slice(3)}`;
}

export type JoinMessage = { type: 'join'; round: number; device: Device; commit: string };
export type RevealMessage = { type: 'reveal'; round: number; nonce: string };
export type AnswerMessage = {
  type: 'answer';
  join: number;
  round: number;
  nonce: string;
  first: string;
};
export type RefuseMessage = { type: 'refuse'; join: number };

export type JoinerStatus =
  | { step: 'waiting' }
  /**
   * Show `code`, and say that the device `by` shows it. `approved` means that
   * the list is here and only the person's word is missing.
   */
  | { step: 'compare'; round: number; code: string; by: string; approved: boolean }
  | { step: 'confirmed' }
  /** Save the keys and the list now. */
  | { step: 'joined'; entries: Entry[]; list: ListState }
  /** Delete the keys. */
  | { step: 'failed'; reason: 'codes_differ' | 'refused' | 'not_approved' | 'too_many_rounds' | Problem };

type Round = { round: number; by: string; first: string; code: string };
/** What has to outlive the app, so that an approval it missed still counts. */
export type JoinProgress = { round: number; rounds: Round[]; confirmed: number[] };
type Failed = Extract<JoinerStatus, { step: 'failed' }>['reason'];
type Message = Record<string, unknown>;

/** The new device, N. Send what `start` and `receive` return. */
export function createJoiner(device: Device, random: Random, before?: JoinProgress) {
  let round = before?.round ?? 0;
  let nonce: Uint8Array;
  const rounds: Round[] = [...(before?.rounds ?? [])];
  /** The rounds whose code the person confirmed. */
  const confirmed: number[] = [...(before?.confirmed ?? [])];
  /** No more answers are taken. */
  let closed = false;
  /** Where the rounds of this connection start. No screen shows the older ones. */
  let current = rounds.length;
  let failed: Failed | null = null;
  /** A list that adds this device, and the rounds of the device that signed. */
  let approval: { entries: Entry[]; list: ListState; rounds: Round[] } | null = null;

  /** The last request, whose nonce nobody has seen until it is answered. */
  let asked: JoinMessage | null = null;

  const next = (): JoinMessage => {
    round += 1;
    nonce = random(32);
    asked = { type: 'join', round, device, commit: commitOf(nonce, device) };
    return asked;
  };

  function status(): JoinerStatus {
    if (failed) return { step: 'failed', reason: failed };
    if (approval) {
      const { entries, list } = approval;
      if (approval.rounds.some((one) => confirmed.includes(one.round))) {
        return { step: 'joined', entries, list };
      }
      const { round, code, by } = approval.rounds.at(-1)!;
      return { step: 'compare', round, code, by, approved: true };
    }
    if (closed) return { step: 'confirmed' };
    const last = rounds.slice(current).at(-1);
    if (!last) return { step: 'waiting' };
    return { step: 'compare', round: last.round, code: last.code, by: last.by, approved: false };
  }

  function answered(message: Message): (RevealMessage | JoinMessage)[] {
    // A confirmed code is the end of new codes, and a round is used once.
    if (closed || message.round !== round) return [];
    if (rounds.some((one) => one.round === round)) return [];
    const nonceA = decode(message.nonce, 32);
    const { first, by } = message;
    if (!nonceA || !decode(first, 32) || !decode(by, 32) || by === device.id) return [];
    const approver = by as string;
    const code = codeOf({ nonceN: nonce, nonceA, device, approver, first: first as string });
    rounds.push({ round, by: approver, first: first as string, code });
    const reveal: RevealMessage = { type: 'reveal', round, nonce: encode(nonce) };
    return round < ROUNDS ? [reveal, next()] : [reveal];
  }

  function listed(entries: unknown, checked: Checked) {
    if (!checked.ok) return void (failed = checked.problem);
    const list = checked.state;
    const mine = (entries as Entry[])
      .map((entry) => JSON.parse(entry.body) as Body)
      .find((body) => body.add?.id === device.id);
    const added = mine?.add;
    const same =
      added?.channel === device.channel &&
      added.kind === device.kind &&
      added.name === device.name &&
      list.devices.some((one) => one.id === device.id);
    const by = rounds.filter((one) => same && one.by === mine!.by && one.first === list.hashes[0]);
    if (by.length === 0) return void (failed = 'not_approved');
    approval = { entries: entries as Entry[], list, rounds: by };
  }

  return {
    get status() {
      return status();
    },
    get progress(): JoinProgress {
      return { round, rounds: [...rounds], confirmed: [...confirmed] };
    },
    /**
     * For each connection. The device that approves forgets a request whose
     * connection ends, so a code that was confirmed has to be compared again.
     */
    start(): JoinMessage[] {
      closed = false;
      current = rounds.length;
      if (asked && rounds.at(-1)?.round !== round) return [asked];
      if (round < ROUNDS) return [next()];
      failed ??= 'too_many_rounds';
      return [];
    },
    /** `checked` is for a caller that has checked the entries of this message. */
    receive(message: unknown, checked?: Checked): (RevealMessage | JoinMessage)[] {
      if (failed || approval || typeof message !== 'object' || message === null) return [];
      const { type, entries } = message as Message;
      if (type === 'answer') return answered(message as Message);
      if (type === 'refused') failed = 'refused';
      if (type === 'entries') listed(entries, checked ?? checkList(entries));
      return [];
    },
    /** The person says that the code of `round`, which they saw, matches. */
    confirm(round: number) {
      if (!rounds.some((one) => one.round === round)) return;
      confirmed.push(round);
      closed = true;
    },
    /** The person says that the codes differ. */
    differ() {
      failed = 'codes_differ';
    },
  };
}

type Asked = { round: number; device: Device; commit: string };
type Opened = Asked & { nonce: string; code: string | null };

export type JoinRequest = { join: number; device: Device; opened: boolean; code: string | null };

/** What A keeps for one connection to the relay. `first` names A's own list. */
export function createApprover(self: { id: string; first: string }, random: Random) {
  const requests = new Map<number, { latest: Asked; open: Opened | null }>();
  /** Refused here, until the relay says that they ended. A round may still be on its way. */
  const refused = new Set<number>();
  // The relay allows 3 at once. More than this is the relay's own doing.
  const most = 8;

  function asked(message: Message) {
    const { join: number, round, commit } = message;
    const device = readDevice(message.device);
    if (!Number.isSafeInteger(number) || !device.ok || !decode(commit, 32)) return;
    if (refused.has(number as number)) return;
    if (!Number.isSafeInteger(round) || (round as number) < 1 || (round as number) > ROUNDS) return;
    const latest = { round: round as number, device: device.value, commit: commit as string };
    const request = requests.get(number as number);
    // A later round changes nothing on screen while the request is open.
    if (request) request.latest = latest;
    else if (requests.size < most) requests.set(number as number, { latest, open: null });
  }

  function revealed({ join: number, round, nonce }: Message) {
    const open = requests.get(number as number)?.open;
    if (!open || open.round !== round || open.code !== null) return;
    const nonceN = decode(nonce, 32);
    if (!nonceN || commitOf(nonceN, open.device) !== open.commit) {
      requests.delete(number as number);
      return;
    }
    const nonceA = decode(open.nonce, 32)!;
    open.code = codeOf({ nonceN, nonceA, device: open.device, approver: self.id, first: self.first });
  }

  return {
    get requests(): JoinRequest[] {
      return [...requests].map(([number, { latest, open }]) => ({
        join: number,
        device: (open ?? latest).device,
        opened: open !== null,
        code: open?.code ?? null,
      }));
    },
    receive(message: unknown) {
      if (typeof message !== 'object' || message === null) return;
      const { type, join: number } = message as Message;
      if (type === 'join') asked(message as Message);
      if (type === 'reveal') revealed(message as Message);
      if (type === 'join_ended') {
        requests.delete(number as number);
        refused.delete(number as number);
      }
    },
    /** The person opens a request: one answer each time, never on the relay's say. */
    open(number: number): AnswerMessage | null {
      const request = requests.get(number);
      if (!request || request.open) return null;
      const nonce = encode(random(32));
      request.open = { ...request.latest, nonce, code: null };
      return { type: 'answer', join: number, round: request.open.round, nonce, first: self.first };
    },
    /** The person leaves the request without deciding. */
    close(number: number) {
      const request = requests.get(number);
      if (request) request.open = null;
    },
    /** The device to add, exactly as it was seen. `null` before there is a code. */
    approve(number: number): Device | null {
      const open = requests.get(number)?.open;
      return open?.code ? open.device : null;
    },
    refuse(number: number): RefuseMessage {
      requests.delete(number);
      refused.add(number);
      return { type: 'refuse', join: number };
    },
  };
}
