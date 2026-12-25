// Bytes and text as `docs/globe-connect.md` writes them. No React Native here:
// the relay imports these files too.

import { sha256 } from '@noble/hashes/sha2.js';
import { concatBytes, utf8ToBytes } from '@noble/hashes/utils.js';

/** Randomness is passed in, so that tests and fixtures can fix it. */
export type Random = (length: number) => Uint8Array;

const ABC = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_';

/** Base64url without padding. */
export function encode(bytes: Uint8Array): string {
  let text = '';
  let value = 0;
  let bits = 0;
  for (const byte of bytes) {
    value = ((value & 63) << 8) | byte;
    bits += 8;
    while (bits >= 6) {
      bits -= 6;
      text += ABC[(value >> bits) & 63];
    }
  }
  if (bits > 0) text += ABC[(value << (6 - bits)) & 63];
  return text;
}

/** The `length` bytes that `text` spells, or `null`. Each value has one spelling. */
export function decode(text: unknown, length: number): Uint8Array | null {
  if (typeof text !== 'string' || text.length !== Math.ceil((length * 4) / 3)) return null;
  const bytes = new Uint8Array(length);
  let value = 0;
  let bits = 0;
  let at = 0;
  for (const letter of text) {
    const six = ABC.indexOf(letter);
    if (six < 0) return null;
    value = ((value & 255) << 6) | six;
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      bytes[at++] = (value >> bits) & 255;
    }
  }
  // The bits that are left over must be zero.
  return (value & ((1 << bits) - 1)) === 0 ? bytes : null;
}

/** The parts joined. A string stands for its UTF-8 bytes, as a signing label does. */
export function join(...parts: (Uint8Array | string)[]): Uint8Array {
  return concatBytes(...parts.map((part) => (typeof part === 'string' ? utf8ToBytes(part) : part)));
}

/** `text(x)`: the UTF-8 length in 2 bytes, big end first, then the bytes. */
export function lengthed(text: string): Uint8Array {
  const bytes = utf8ToBytes(text);
  return join(new Uint8Array([bytes.length >> 8, bytes.length & 255]), bytes);
}

export function hash(...parts: (Uint8Array | string)[]): Uint8Array {
  return sha256(join(...parts));
}
