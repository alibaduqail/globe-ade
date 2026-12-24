// The handshake against the published vectors, from both sides.

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { bytesToHex, hexToBytes } from '@noble/hashes/utils.js';
import { openerHandshake } from '../src/connect/noise.ts';
import { responderHandshake } from './connect-responder.ts';

const file = new URL('noise-vectors.json', import.meta.url);
const { vectors } = JSON.parse(readFileSync(file, 'utf8')) as { vectors: Vector[] };
type Vector = Record<string, string> & { messages: { payload: string; ciphertext: string }[] };

function sides(vector: Vector, spoil: Partial<Record<string, Uint8Array>> = {}) {
  const hex = (name: string) => spoil[name] ?? hexToBytes(vector[name]!);
  return {
    opener: openerHandshake({
      prologue: hex('init_prologue'),
      secret: hex('init_static'),
      ephemeral: hex('init_ephemeral'),
      responder: hex('init_remote_static'),
    }),
    responder: responderHandshake({
      prologue: hex('resp_prologue'),
      secret: hex('resp_static'),
      ephemeral: hex('resp_ephemeral'),
    }),
  };
}

test('both sides give the published bytes', () => {
  assert.equal(vectors.length, 2);
  for (const vector of vectors) {
    const { opener, responder } = sides(vector);
    const [one, two, three, ...rest] = vector.messages.map(({ payload, ciphertext }) => ({
      payload: hexToBytes(payload),
      ciphertext,
    }));

    const first = opener.first(one!.payload);
    assert.equal(bytesToHex(first), one!.ciphertext);
    assert.deepEqual(responder.first(first), one!.payload);
    const second = responder.second(two!.payload);
    assert.equal(bytesToHex(second), two!.ciphertext);
    assert.deepEqual(opener.second(second), two!.payload);
    const third = opener.third(three!.payload);
    assert.equal(bytesToHex(third), three!.ciphertext);
    const proved = responder.third(third);
    assert.deepEqual(proved.payload, three!.payload);
    if (vector.handshake_hash) assert.equal(bytesToHex(opener.hash()), vector.handshake_hash);

    // The vectors go on with one message of each side in turn, the responder's
    // first.
    const [sendA, receiveA] = opener.split();
    const [receiveB, sendB] = responder.split();
    assert.ok(rest.length >= 2);
    rest.forEach(({ payload, ciphertext }, at) => {
      const [from, to] = at % 2 === 0 ? [sendB, receiveA] : [sendA, receiveB];
      const sealed = from.seal(payload);
      assert.equal(bytesToHex(sealed), ciphertext);
      assert.deepEqual(to.open(sealed), payload);
    });
  }
});

test('one changed byte anywhere ends the handshake', () => {
  const vector = vectors[0]!;
  // A key of 32 bytes, 16 more where it is sealed, and a sealed payload of 3.
  for (const [step, length] of [51, 51, 67].entries()) {
    for (let at = 0; at < length; at += 5) {
      const { opener, responder } = sides(vector);
      const pass = (message: Uint8Array, now: number) => {
        assert.ok(now !== step || message.length === length);
        if (now === step) message[at]! ^= 1;
        return message;
      };
      assert.throws(() => {
        responder.first(pass(opener.first(new Uint8Array(3)), 0));
        opener.second(pass(responder.second(new Uint8Array(3)), 1));
        responder.third(pass(opener.third(new Uint8Array(3)), 2));
      }, `byte ${at} of message ${step + 1}`);
    }
  }
});

test('another key or another prologue ends it at the first message', () => {
  const vector = vectors[0]!;
  const other = new Uint8Array(32).fill(7);
  for (const name of ['resp_static', 'resp_prologue', 'init_prologue']) {
    const { opener, responder } = sides(vector, { [name]: other });
    assert.throws(() => responder.first(opener.first(new Uint8Array(0))), name);
  }
});

test('a key that gives a shared secret of zero is refused', () => {
  const zero = new Uint8Array(32);
  const { opener } = sides(vectors[0]!, { init_remote_static: zero });
  assert.throws(() => opener.first(zero));
  const honest = sides(vectors[0]!);
  honest.opener.first(zero);
  assert.throws(() => honest.opener.second(new Uint8Array(48)));
});
