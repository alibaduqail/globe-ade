// Alerts for phones that are asleep: "Alerts" in `docs/globe-connect.md`. The
// relay passes them to Apple and can read none of them.

import { decode } from '../../mobile/src/connect/bytes.ts';
import type { Env } from './env.ts';
import { signToken } from './token.ts';

/** What a phone wants, and where Apple reaches it. */
export type Wanted = {
  level: 'all' | 'needed';
  /** The address that Apple gave the phone. Only Apple gets it. */
  token: string;
  sandbox: boolean;
  key: string;
  sig: string;
};

export type Sealed = { id: string; sealed: string };

const MOST_DEVICES = 32;
const SEALED_CHARS = 3600;
const REMAKE_MS = 40 * 60_000;
const DAY_SECONDS = 86_400;

type Message = Record<string, unknown>;

/** Nothing if it is not what a phone may ask for. */
export function readWanted(message: Message): Wanted | 'off' | null {
  const { level, token, sandbox, key, sig } = message;
  if (level === 'off') return 'off';
  if (level !== 'all' && level !== 'needed') return null;
  if (typeof token !== 'string' || !/^([0-9a-f]{2}){16,100}$/i.test(token)) return null;
  if (typeof sandbox !== 'boolean' || !decode(key, 32) || !decode(sig, 64)) return null;
  return { level, token, sandbox, key: key as string, sig: sig as string };
}

/** The alert for each phone. Nothing if it is not one. */
export function readSealed(to: unknown): Sealed[] | null {
  if (!Array.isArray(to) || to.length > MOST_DEVICES) return null;
  const good = to.every(
    (one) =>
      typeof one?.id === 'string' &&
      typeof one.sealed === 'string' &&
      one.sealed.length <= SEALED_CHARS &&
      /^[\w-]+$/.test(one.sealed),
  );
  return good && new Set(to.map((one) => one.id)).size === to.length ? to : null;
}

/** Whether this relay has the key that Apple asks for. */
export function offersAlerts(env: Env): boolean {
  return Boolean(env.APNS_KEY && env.APNS_KEY_ID && env.APNS_TEAM_ID && env.APNS_TOPIC);
}

/** Apple wants the same one for a while, and none that is an hour old. */
let made: { at: number; token: string } | null = null;

async function providerToken(env: Env): Promise<string> {
  const now = Date.now();
  if (!made || now - made.at > REMAKE_MS) {
    const claims = { iss: env.APNS_TEAM_ID, iat: Math.floor(now / 1000) };
    made = { at: now, token: await signToken(env.APNS_KEY!, env.APNS_KEY_ID!, claims) };
  }
  return made.token;
}

/** Hands one alert to Apple. `dead` means that the phone's address is no more. */
export async function push(
  env: Env,
  { token, sandbox }: Wanted,
  needed: boolean,
  sealed: string,
): Promise<'taken' | 'dead' | 'failed'> {
  const host = env.APNS_URL ?? `https://api.${sandbox ? 'sandbox.' : ''}push.apple.com`;
  const body = needed ? 'An agent needs you' : 'An agent has an update';
  const aps = {
    alert: { title: 'Globe', body },
    ...(needed && { sound: 'default' }),
    'mutable-content': 1,
  };
  try {
    const response = await fetch(`${host}/3/device/${token}`, {
      method: 'POST',
      headers: {
        authorization: `bearer ${await providerToken(env)}`,
        'apns-topic': env.APNS_TOPIC!,
        'apns-push-type': 'alert',
        'apns-priority': '10',
        'apns-expiration': String(Math.floor(Date.now() / 1000) + DAY_SECONDS),
      },
      body: JSON.stringify({ aps, s: sealed }),
      signal: AbortSignal.timeout(10_000),
    });
    const answer = await response.text();
    if (response.ok) return 'taken';
    if (response.status === 410) return 'dead';
    if (response.status === 400 && JSON.parse(answer).reason === 'BadDeviceToken') return 'dead';
    // Perhaps Apple took this relay's token for too old.
    if (response.status === 403) made = null;
  } catch {
    // Apple could not be reached, or its answer made no sense.
  }
  return 'failed';
}
