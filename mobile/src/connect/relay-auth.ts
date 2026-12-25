// How a device and a ticket prove themselves to the relay: "Requests" and
// "Signing in" in `docs/globe-connect.md`.

import { ed25519 } from '@noble/curves/ed25519.js';
import { decode, encode, hash, join } from './bytes.ts';

/** `host` as the URL has it: in small letters, with the port if it is unusual. */
function signed(host: string, path: string, account: string, at: number): Uint8Array {
  return join('globe-connect relay v1\n', `${host}\n${path}\n${account}\n${at}`);
}

/** The `Authorization` header of a device. `path` has the query. */
export function deviceAuthorization(request: {
  host: string;
  path: string;
  account: string;
  device: { id: string; signSecret: Uint8Array };
  at: number;
}): string {
  const { host, path, account, device, at } = request;
  const signature = ed25519.sign(signed(host, path, account, at), device.signSecret);
  return `Globe ${account}.${device.id}.${at}.${encode(signature)}`;
}

/**
 * Who signed this header for this request, or `null`. The caller still has to
 * check that the device is on the account's list and that `at` is near.
 */
export function readDeviceAuthorization(
  header: string | null,
  host: string,
  path: string,
): { account: string; id: string; at: number } | null {
  const shape = /^Globe ([^.]+)\.([^.]+)\.([1-9]\d{0,15})\.([^.]+)$/;
  const [, account, id, time, signature] = shape.exec(header ?? '') ?? [];
  const key = decode(id, 32);
  const bytes = decode(signature, 64);
  const at = Number(time);
  if (!decode(account, 32) || !key || !bytes || !Number.isSafeInteger(at)) return null;
  const message = signed(host, path, account!, at);
  if (!ed25519.verify(bytes, message, key, { zip215: false })) return null;
  return { account: account!, id: id!, at };
}

/** `c` for a ticket of 32 bytes, which the sign-in page is given instead of it. */
export function ticketChallenge(ticket: Uint8Array): string {
  return encode(hash(ticket));
}
