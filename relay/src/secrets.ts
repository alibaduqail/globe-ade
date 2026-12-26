// Random secrets, their hashes, and what this relay marks as its own.

import { hmac } from '@noble/hashes/hmac.js';
import { sha256 } from '@noble/hashes/sha2.js';
import { utf8ToBytes } from '@noble/hashes/utils.js';
import { encode } from '../../mobile/src/connect/bytes.ts';
import type { Env } from './env.ts';

export const mac = (env: Env, text: string) =>
  encode(hmac(sha256, utf8ToBytes(env.ACCOUNT_KEY), utf8ToBytes(text)));

/** Compares in constant time. */
export function same(a: string, b: string): boolean {
  const [left, right] = [utf8ToBytes(a), utf8ToBytes(b)];
  return left.length === right.length && crypto.subtle.timingSafeEqual(left, right);
}

/** Whether this relay serves the account. An empty list lets nobody in. */
export const serves = (env: Env, account: string) =>
  env.ALLOWED === undefined ||
  env.ALLOWED.split(',').some((who) => same(mac(env, who.trim()), account));

export const random = (length = 32) => encode(crypto.getRandomValues(new Uint8Array(length)));

/** What is kept of a secret. `use` keeps one kind from standing for another. */
export const hash = (use: string, secret: string) =>
  encode(sha256(utf8ToBytes(`globe-connect ${use} v1\n${secret}`)));
