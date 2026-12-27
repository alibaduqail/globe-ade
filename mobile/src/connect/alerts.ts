// Alerts on this phone: which ones the person wants, what the relay is told,
// and what the extension needs to open one while the phone is locked. "Alerts"
// in `docs/globe-connect.md`, and `plugins/alerts/` for the extension.

import { ed25519, x25519 } from '@noble/curves/ed25519.js';
import { decode, encode, join, type Random } from './bytes.ts';
import type { Keys, ListState } from './list.ts';

export type Level = 'off' | 'needed' | 'all';

/** Where Apple finds this app on this phone. */
export type Address = { token: string; sandbox: boolean };

export type AlertsSaved = {
  level: Level;
  /**
   * The private key that alerts are sealed for, as text. Never the `channel`
   * key: the extension reads this one while the phone is locked.
   */
  secret: string;
  /** Missing until Apple has given one. */
  address?: Address;
};

/** What a screen shows. `code` says why none come, or is `null`. */
export type AlertsState = {
  level: Level;
  code: 'not_allowed' | 'not_offered' | 'no_address' | 'failed' | null;
};

/** What only the phone can do. Left out where there are no alerts. */
export type AlertsPhone = {
  /** Whether the person lets Globe show alerts. With `ask`, iOS may ask them. */
  allowed(ask: boolean): Promise<boolean>;
  /** Waits for Apple, which can take as long as the phone is offline. */
  address(): Promise<Address>;
  /** Leaves what the extension reads, or takes it away. */
  keep(keys: string | null): void;
};

export const newAlerts = (level: Level, random: Random): AlertsSaved => ({
  level,
  secret: encode(random(32)),
});

/** The message for the relay, or `null` while there is no address. */
export function alertsMessage({ level, secret, address }: AlertsSaved, first: string, by: Keys) {
  if (level === 'off') return { type: 'alerts', level };
  if (!address) return null;
  const key = encode(x25519.getPublicKey(decode(secret, 32)!));
  const signed = join('globe-connect alerts v1\n', first, '\n', key);
  return { type: 'alerts', level, ...address, key, sig: encode(ed25519.sign(signed, by.signSecret)) };
}

/** What the extension reads: `AlertKeys` in `plugins/alerts/Alert.swift`. */
export function alertKeys({ secret }: AlertsSaved, phone: string, { devices }: ListState): string {
  const computers = devices.filter(({ kind }) => kind !== 'phone').map(({ id }) => id);
  return JSON.stringify({ secret, phone, computers });
}
