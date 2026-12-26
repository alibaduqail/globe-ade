// The computer's side of the channel, for tests only: the other half of the
// handshake, and an end that can also be told to break the rules.

import { x25519 } from '@noble/curves/ed25519.js';
import { encode, join, type Random } from '../src/connect/bytes.ts';
import type { SignedList } from '../src/connect/channel.ts';
import { mergeList } from '../src/connect/list.ts';
import { symmetricState, type Cipher } from '../src/connect/noise.ts';
import type { Member } from './connect-fixtures.ts';

export function responderHandshake(input: {
  prologue: Uint8Array;
  secret: Uint8Array;
  ephemeral: Uint8Array;
}) {
  const { prologue, secret, ephemeral } = input;
  const state = symmetricState(prologue, x25519.getPublicKey(secret));
  let theirs: Uint8Array;
  return {
    first(message: Uint8Array): Uint8Array {
      theirs = message.slice(0, 32);
      state.mixHash(theirs);
      state.mixKey(secret, theirs);
      return state.open(message.slice(32));
    },
    second(payload: Uint8Array): Uint8Array {
      const e = x25519.getPublicKey(ephemeral);
      state.mixHash(e);
      state.mixKey(ephemeral, theirs);
      return join(e, state.seal(payload));
    },
    /** The payload, and the key that the opener has proved. */
    third(message: Uint8Array): { payload: Uint8Array; key: Uint8Array } {
      const key = state.open(message.slice(0, 48));
      state.mixKey(ephemeral, key);
      return { payload: state.open(message.slice(48)), key };
    },
    split: state.split,
    hash: state.hash,
  };
}

export const PIECE = 65_518;
const WINDOW = 1024 * 1024;
const read = (bytes: Uint8Array) => JSON.parse(new TextDecoder().decode(bytes));

/**
 * A computer that follows `docs/globe-connect.md`. `send` puts one binary
 * message on the stream, and `text` gets every text after the lists.
 */
export function computerEnd(input: {
  who: Member;
  /** Its own copy, which it adds to. */
  list: SignedList;
  random: Random;
  send(bytes: Uint8Array): void;
  text?(text: string): void;
  /** The opener is proved and both lists are the same. */
  opened?(id: string): void;
  /** Says when it takes what it reads. Without it the opener runs out of room. */
  reports?: boolean;
}) {
  const { who, list, send, reports = true } = input;
  const noise = responderHandshake({
    prologue: join(`globe-connect channel v1\n${list.state.hashes[0]}\n${who.device.id}`),
    secret: who.keys.channelSecret,
    ephemeral: input.random(32),
  });
  let step: 'first' | 'third' | 'lists' | 'open' = 'first';
  let opener: { id: string; n: number; hash: string };
  let proved: string;
  let inbound: Cipher;
  let outbound: Cipher;
  let partial: Uint8Array[] = [];
  let taken = 0;
  let room = WINDOW;
  let queue: Uint8Array[] = [];

  const raw = (first: number, rest: Uint8Array) =>
    send(outbound.seal(join(new Uint8Array([first]), rest)));

  function flush() {
    while (queue.length > 0 && queue[0]!.length <= room) {
      const piece = queue.shift()!;
      room -= piece.length;
      raw(queue.length === 0 ? 1 : 0, piece);
    }
  }

  function say(text: string) {
    if (queue.length > 0) throw new Error('one text at a time in this test');
    const bytes = join(text);
    for (let at = 0; at < bytes.length; at += PIECE) queue.push(bytes.subarray(at, at + PIECE));
    flush();
  }

  function lists(text: string) {
    const merged = mergeList(list.state, JSON.parse(text).entries);
    if (!merged.ok) throw new Error(merged.problem);
    list.state = merged.state;
    list.entries = [...list.entries, ...merged.added];
    const device = list.state.devices.find((one) => one.id === opener.id);
    if (!device || device.channel !== proved || device.kind === 'server') {
      return say('{"refused":"not_listed"}');
    }
    step = 'open';
    say(JSON.stringify({ entries: list.entries.slice(opener.n + 1) }));
    input.opened?.(opener.id);
  }

  return {
    say,
    raw,
    /** What the opener has not made room for. */
    waiting: () => queue.length,
    room: () => room,
    receive(message: Uint8Array) {
      if (step === 'first') {
        noise.first(message);
        step = 'third';
        const n = list.state.hashes.length - 1;
        return send(noise.second(join(JSON.stringify({ n, hash: list.state.hashes[n] }))));
      }
      if (step === 'third') {
        const { payload, key } = noise.third(message);
        opener = read(payload);
        proved = encode(key);
        [inbound, outbound] = noise.split();
        step = 'lists';
        return;
      }
      const plain = inbound.open(message);
      const rest = plain.subarray(1);
      if (plain[0] === 2) {
        room += new DataView(rest.buffer, rest.byteOffset).getUint32(0);
        return flush();
      }
      partial.push(rest);
      taken += rest.length;
      if (reports && taken + PIECE > 256 * 1024) {
        const count = new Uint8Array(4);
        new DataView(count.buffer).setUint32(0, taken);
        taken = 0;
        raw(2, count);
      }
      if (plain[0] !== 1) return;
      const text = new TextDecoder().decode(join(...partial));
      partial = [];
      if (step === 'lists') lists(text);
      else input.text?.(text);
    },
  };
}
