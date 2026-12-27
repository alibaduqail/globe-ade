// Seals an alert as a computer does ("Alerts" in docs/globe-connect.md), and
// gives what Apple would bring. For `practice-connect.ts` and its test.

import { chacha20poly1305 } from '@noble/ciphers/chacha.js';
import { ed25519, x25519 } from '@noble/curves/ed25519.js';
import { expand, extract } from '@noble/hashes/hkdf.js';
import { sha256 } from '@noble/hashes/sha2.js';
import { decode, encode, join, type Random } from '../src/connect/bytes.ts';
import type { Keys } from '../src/connect/list.ts';

const KEM = join('KEM', Uint8Array.of(0, 0x20));
const SUITE = join('HPKE', Uint8Array.of(0, 0x20, 0, 1, 0, 3));
const NONE = new Uint8Array(0);

/** HPKE of RFC 9180 in base mode, for one message. */
function seal(to: Uint8Array, info: string, text: string, random: Random): Uint8Array {
  const pull = (salt: Uint8Array, label: string, key: Uint8Array | string, suite: Uint8Array) =>
    extract(sha256, join('HPKE-v1', suite, label, key), salt);
  const push = (key: Uint8Array, label: string, about: Uint8Array, length: number, suite: Uint8Array) =>
    expand(sha256, key, join(Uint8Array.of(0, length), 'HPKE-v1', suite, label, about), length);
  const secret = random(32);
  const mine = x25519.getPublicKey(secret);
  const both = join(mine, to);
  const shared = push(
    pull(NONE, 'eae_prk', x25519.getSharedSecret(secret, to), KEM),
    'shared_secret',
    both,
    32,
    KEM,
  );
  const about = join(
    Uint8Array.of(0),
    pull(NONE, 'psk_id_hash', NONE, SUITE),
    pull(NONE, 'info_hash', info, SUITE),
  );
  const key = pull(shared, 'secret', NONE, SUITE);
  const cipher = chacha20poly1305(push(key, 'key', about, 32, SUITE), push(key, 'base_nonce', about, 12, SUITE));
  return join(mine, cipher.encrypt(join(text)));
}

/** `key` is the one that the phone told the relay, and `to` its id. */
export function sealAlert(by: Keys, to: string, key: string, about: object, random: Random): string {
  const body = JSON.stringify({ by: by.id, to, at: Date.now(), ...about });
  const sig = encode(ed25519.sign(join('globe alert v1\n', body), by.signSecret));
  return encode(seal(decode(key, 32)!, 'globe alert v1', JSON.stringify({ body, sig }), random));
}

export const push = (sealed: string) =>
  JSON.stringify({
    aps: { alert: { title: 'Globe', body: 'An agent needs you' }, sound: 'default', 'mutable-content': 1 },
    s: sealed,
  });
