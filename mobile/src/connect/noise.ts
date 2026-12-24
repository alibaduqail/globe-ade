// `Noise_XK_25519_ChaChaPoly_SHA256`, by revision 34 of the Noise specification
// (noiseprotocol.org), and nothing else of Noise. The names are those of the
// specification. The opener is here. The computer's side is in `test/`.

import { chacha20poly1305 } from '@noble/ciphers/chacha.js';
import { x25519 } from '@noble/curves/ed25519.js';
import { hkdf } from '@noble/hashes/hkdf.js';
import { sha256 } from '@noble/hashes/sha2.js';
import { hash, join } from './bytes.ts';

/** Exactly 32 bytes, so it is the first `h` as it stands. */
const NAME = 'Noise_XK_25519_ChaChaPoly_SHA256';
const NOTHING = new Uint8Array(0);

export type Cipher = {
  seal(plain: Uint8Array, bound?: Uint8Array): Uint8Array;
  /** Throws if one bit is not as it was sealed, or a message is missing. */
  open(sealed: Uint8Array, bound?: Uint8Array): Uint8Array;
};

/** One key and its counter, which is what notices a repeated or missing message. */
function cipherState(key: Uint8Array): Cipher {
  let n = 0;
  const next = (bound: Uint8Array) => {
    const nonce = new Uint8Array(12);
    const view = new DataView(nonce.buffer);
    view.setUint32(4, n >>> 0, true);
    view.setUint32(8, Math.floor(n / 2 ** 32), true);
    n += 1;
    return chacha20poly1305(key, nonce, bound);
  };
  return {
    seal: (plain, bound = NOTHING) => next(bound).encrypt(plain),
    open: (sealed, bound = NOTHING) => next(bound).decrypt(sealed),
  };
}

/** The state that both sides share: `h`, `ck` and the key of the moment. */
export function symmetricState(prologue: Uint8Array, responder: Uint8Array) {
  let h = join(NAME);
  let ck = h;
  let cipher: Cipher | null = null;
  const mixHash = (data: Uint8Array) => {
    h = hash(h, data);
  };
  // The responder's key is known before the first message.
  mixHash(prologue);
  mixHash(responder);
  return {
    mixHash,
    /** The shared secret of two keys goes in. Throws if it is all zero. */
    mixKey(secret: Uint8Array, publicKey: Uint8Array) {
      const both = hkdf(sha256, x25519.getSharedSecret(secret, publicKey), ck, undefined, 64);
      ck = both.slice(0, 32);
      cipher = cipherState(both.slice(32));
    },
    seal(plain: Uint8Array): Uint8Array {
      const sealed = cipher!.seal(plain, h);
      mixHash(sealed);
      return sealed;
    },
    open(sealed: Uint8Array): Uint8Array {
      const plain = cipher!.open(sealed, h);
      mixHash(sealed);
      return plain;
    },
    /** The two ciphers after the handshake: the opener's messages, then the other way. */
    split(): [Cipher, Cipher] {
      const both = hkdf(sha256, NOTHING, ck, undefined, 64);
      return [cipherState(both.slice(0, 32)), cipherState(both.slice(32))];
    },
    hash: () => h,
  };
}

/**
 * The opener's three steps, each to be called once. `ephemeral` is a new secret
 * key for this handshake alone.
 */
export function openerHandshake(input: {
  prologue: Uint8Array;
  secret: Uint8Array;
  ephemeral: Uint8Array;
  responder: Uint8Array;
}) {
  const { prologue, secret, ephemeral, responder } = input;
  const state = symmetricState(prologue, responder);
  let theirs: Uint8Array;
  return {
    /** `e, es` */
    first(payload: Uint8Array): Uint8Array {
      const e = x25519.getPublicKey(ephemeral);
      state.mixHash(e);
      state.mixKey(ephemeral, responder);
      return join(e, state.seal(payload));
    },
    /** `e, ee`. Returns the payload. */
    second(message: Uint8Array): Uint8Array {
      theirs = message.slice(0, 32);
      state.mixHash(theirs);
      state.mixKey(ephemeral, theirs);
      return state.open(message.slice(32));
    },
    /** `s, se`. Only now does the other side learn who opens. */
    third(payload: Uint8Array): Uint8Array {
      const s = state.seal(x25519.getPublicKey(secret));
      state.mixKey(secret, theirs);
      return join(s, state.seal(payload));
    },
    split: state.split,
    hash: state.hash,
  };
}
