// How the phone reaches the relay: "Requests" in `docs/globe-connect.md`. A
// phone can't read why a WebSocket failed, so it asks with a plain request.

import type { Clock } from '../link.ts';
import type { Random } from './bytes.ts';
import type { Pipe, PipeEvents } from './channel.ts';
import type { Keys } from './list.ts';
import { deviceAuthorization } from './relay-auth.ts';

/** More than this is not believed. The relay could collect signatures for later. */
const MOST_AHEAD = 24 * 60 * 60_000;

type Headers = { authorization: string };

export type RelayDeps = {
  /** `https://` and a host. Empty while Globe Connect is not offered. */
  address: string;
  open(url: string, headers: Headers, events: PipeEvents): Pipe;
  /** A plain GET: the JSON of the answer, whatever its status. */
  ask(url: string, headers: Headers): Promise<unknown>;
  /** Good enough for keys. */
  random: Random;
  /** Gives the screen a turn during long work. */
  pause(): Promise<void>;
};

/** The address without a slash at its end, or `null` if the app may not use it. */
export function relayAddress(address: string, dev = false): string | null {
  const [, scheme, host] = /^(https?):\/\/([a-z0-9.-]+(?::\d{1,5})?)\/?$/.exec(address) ?? [];
  if (!scheme || !host) return null;
  if (scheme === 'http' && !(dev && /^(localhost|127\.0\.0\.1)(:|$)/.test(host))) return null;
  return `${scheme}://${host}`;
}

export function createRelay(deps: RelayDeps, address: string, clock: Clock) {
  const host = address.slice(address.indexOf('//') + 2);
  const socketUrl = (path: string) => `${address.replace(/^http/, 'ws')}${path}`;
  /** How far the relay's clock is ahead of this phone's, once it complained. */
  let ahead = 0;

  /**
   * Why a request is refused, as the relay's `code`. `null` if it said nothing,
   * and `wrong_clock` if only the person can put this phone's clock right.
   */
  async function ask(path: string, headers: Headers): Promise<string | null> {
    try {
      const { code, now } = (await deps.ask(`${address}${path}`, headers)) as Record<string, unknown>;
      if (code === 'clock' && typeof now === 'number') {
        const difference = now - clock.now();
        if (Math.abs(difference) > MOST_AHEAD) return 'wrong_clock';
        ahead = difference;
      }
      return typeof code === 'string' ? code : null;
    } catch {
      return null;
    }
  }

  return {
    address,
    random: deps.random,
    pause: deps.pause,
    ask,
    device: (path: string, account: string, keys: Keys): Headers => {
      const at = clock.now() + ahead;
      return { authorization: deviceAuthorization({ host, path, account, device: keys, at }) };
    },
    open: (path: string, headers: Headers, events: PipeEvents) =>
      deps.open(socketUrl(path), headers, events),
  };
}

/** The relay has a list of who may use it. */
export const NOT_INVITED = {
  code: 'not_invited',
  message: 'Your account may not use this Globe Connect. Ask the person who runs it.',
};

export type Relay = ReturnType<typeof createRelay>;

/** The relay counts a device that is silent for 90 seconds as gone. */
export const RELAY_TIMINGS = { ping: 30_000, silence: 45_000 };

/** A message of the relay, or `null` for what is not one. */
export function readMessage(data: string | Uint8Array): Record<string, unknown> | null {
  try {
    const value: unknown = typeof data === 'string' ? JSON.parse(data) : null;
    return typeof value === 'object' && !Array.isArray(value)
      ? (value as Record<string, unknown> | null)
      : null;
  } catch {
    return null;
  }
}
