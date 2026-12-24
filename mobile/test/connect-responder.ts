// The computer's side of the channel, for tests only: the other half of the
// handshake, and a channel that can also be told to break the rules.

import { x25519 } from '@noble/curves/ed25519.js';
import { join } from '../src/connect/bytes.ts';
import { symmetricState } from '../src/connect/noise.ts';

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
