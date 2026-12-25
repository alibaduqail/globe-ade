// The opener's end of a sealed channel: "The channel" in
// `docs/globe-connect.md`. It turns a stream of the relay into a socket for
// text, like the one a paired computer gives. Whatever breaks a rule ends the
// channel, because nothing after it can be trusted.

import type { Refusal, Socket, SocketEvents } from '../connection.ts';
import { decode, join, type Random } from './bytes.ts';
import type { Device, Entry, Keys, ListState } from './list.ts';
import { openerHandshake, type Cipher } from './noise.ts';

/** A connection to the relay. */
export type Pipe = { send(data: string | Uint8Array): void; close(): void };
export type PipeEvents = {
  message(data: string | Uint8Array): void;
  close(): void;
};

export type SignedList = { entries: Entry[]; state: ListState };

/** The text in one full message: what the relay passes on, less the seal and the first byte. */
const PIECE_BYTES = 65_535 - 16 - 1;
/** How much text may be on its way before the reader has taken some of it. */
const WINDOW = 1024 * 1024;
const REPORT = 256 * 1024;
/** The longest text to take from a computer. */
const TEXT_BYTES = 16 * 1024 * 1024;

const MORE = 0;
const LAST = 1;
const TAKEN = 2;

export const REFUSALS = {
  notListed: {
    code: 'not_listed',
    message: 'This computer says that this phone was removed.',
  },
  differs: {
    code: 'lists_differ',
    message: 'This computer has another list of your devices.',
  },
  tooLarge: {
    code: 'too_large',
    message: 'The computer sent more than this phone can take.',
  },
} satisfies Record<string, Refusal>;

function readObject(bytes: Uint8Array | string): Record<string, unknown> {
  const text = typeof bytes === 'string' ? bytes : utf8(bytes);
  const value: unknown = JSON.parse(text);
  if (typeof value !== 'object' || value === null) throw new Error('not an object');
  return value as Record<string, unknown>;
}

const utf8 = (bytes: Uint8Array) => new TextDecoder('utf-8', { fatal: true }).decode(bytes);

export function openChannel(
  input: {
    /** This device's own copy, as it is when asked. */
    list(): SignedList;
    keys: Keys;
    /** Taken from that list, never from the relay. */
    computer: Device;
    random: Random;
    /** Checks and saves what the computer has more. A refusal ends the channel. */
    merge(entries: unknown[]): Promise<Refusal | null>;
  },
  open: (events: PipeEvents) => Pipe,
  events: SocketEvents,
): Socket {
  const { keys, computer } = input;
  const noise = openerHandshake({
    prologue: join(`globe-connect channel v1\n${input.list().state.hashes[0]}\n${computer.id}`),
    secret: keys.channelSecret,
    ephemeral: input.random(32),
    responder: decode(computer.channel, 32)!,
  });
  let step: 'waiting' | 'answer' | 'lists' | 'checking' | 'open' | 'closed' = 'waiting';
  let pipe: Pipe;
  let sealer: Cipher;
  let opener: Cipher;
  /** Pieces that wait for room, with their first byte. */
  let queue: Uint8Array[] = [];
  let room = WINDOW;
  let taken = 0;
  let partial: Uint8Array[] = [];
  let partialBytes = 0;
  /** What came while the computer's list was being checked. */
  let early: Uint8Array[] = [];
  let earlyBytes = 0;

  const isClosed = () => step === 'closed';

  function end(refusal?: Refusal) {
    if (isClosed()) return;
    close();
    events.close(refusal);
  }

  function close() {
    step = 'closed';
    queue = [];
    partial = [];
    early = [];
    pipe.close();
  }

  function flush() {
    while (queue.length > 0 && queue[0]!.length - 1 <= room) {
      const piece = queue.shift()!;
      room -= piece.length - 1;
      pipe.send(sealer.seal(piece));
    }
  }

  function write(text: string) {
    const bytes = join(text);
    for (let at = 0; at < bytes.length; at += PIECE_BYTES) {
      const last = at + PIECE_BYTES >= bytes.length;
      queue.push(join(new Uint8Array([last ? LAST : MORE]), bytes.subarray(at, at + PIECE_BYTES)));
    }
    flush();
  }

  /** The computer has proved its key. Now this device proves its own. */
  function answered(message: Uint8Array) {
    const { n, hash } = readObject(noise.second(message));
    if (!Number.isSafeInteger(n) || (n as number) < 0 || typeof hash !== 'string') throw rules();
    const { entries, state } = input.list();
    const known = state.hashes[n as number];
    if (known !== undefined && known !== hash) return end(REFUSALS.differs);
    const mine = { id: keys.id, n: state.hashes.length - 1, hash: state.hashes.at(-1) };
    pipe.send(noise.third(join(JSON.stringify(mine))));
    [sealer, opener] = noise.split();
    step = 'lists';
    write(JSON.stringify({ entries: entries.slice((n as number) + 1) }));
  }

  function listed(text: string) {
    const { entries, refused } = readObject(text);
    if (refused !== undefined) return end(REFUSALS.notListed);
    if (!Array.isArray(entries)) throw rules();
    step = 'checking';
    void input.merge(entries).then(
      (refusal) => {
        if (isClosed()) return;
        if (refusal) return end(refusal);
        step = 'open';
        const waiting = early;
        early = [];
        for (const message of waiting) receive(message);
      },
      () => end(),
    );
  }

  /** Returns the text, once all of it is here. */
  function piece(first: number, rest: Uint8Array): string | undefined {
    // An empty piece would cost the sender none of its room.
    if (rest.length === 0) throw rules();
    partialBytes += rest.length;
    if (partialBytes > TEXT_BYTES) return void end(REFUSALS.tooLarge);
    partial.push(rest);
    taken += rest.length;
    // Said before one more piece would make it too late.
    if (taken + PIECE_BYTES > REPORT) {
      const report = new Uint8Array(5);
      report[0] = TAKEN;
      new DataView(report.buffer).setUint32(1, taken);
      taken = 0;
      pipe.send(sealer.seal(report));
    }
    if (first === MORE) return;
    const text = utf8(join(...partial));
    partial = [];
    partialBytes = 0;
    if (step === 'open') return text;
    listed(text);
  }

  /** Returns a text for the app, if this message ends one. */
  function take(data: string | Uint8Array): string | undefined {
    if (step === 'waiting') {
      if (data !== 'open') throw rules();
      step = 'answer';
      pipe.send(noise.first(new Uint8Array(0)));
      return;
    }
    if (typeof data === 'string') throw rules();
    if (step === 'answer') return void answered(data);
    if (step === 'checking') {
      earlyBytes += data.length;
      if (earlyBytes > 2 * WINDOW) throw rules();
      early.push(data);
      return;
    }
    const plain = opener.open(data);
    const [first] = plain;
    const rest = plain.subarray(1);
    if (first === MORE || first === LAST) {
      const text = piece(first, rest);
      events.activity?.();
      return text;
    }
    if (first !== TAKEN || rest.length !== 4) throw rules();
    const count = new DataView(rest.buffer, rest.byteOffset).getUint32(0);
    // Nobody takes nothing, or more than was sent.
    if (count === 0 || count > WINDOW - room) throw rules();
    room += count;
    flush();
  }

  function receive(data: string | Uint8Array) {
    if (isClosed()) return;
    let text: string | undefined;
    try {
      text = take(data);
    } catch {
      return end();
    }
    if (text !== undefined) events.message(text);
  }

  pipe = open({ message: receive, close: () => end() });
  return {
    send(text) {
      if (step !== 'open') throw new Error('closed');
      write(text);
    },
    close,
  };
}

/** Says nothing about what came, which may be anything. */
const rules = () => new Error('the channel broke a rule');
