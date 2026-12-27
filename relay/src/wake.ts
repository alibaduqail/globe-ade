// Waking an assistant: MCP Events for ChatGPT dots and a plain webhook for a
// Grok Bot routine. "Waking" in `docs/globe-connect.md`.

import { random, same } from './secrets.ts';
import { shortText } from './web.ts';
import type { Env } from './env.ts';

/** One event on its way. Each try sends the same `body` and `event`. */
export type Delivery = { event: string; body: string; tries: number; due: number };

type Way = { id: string; url: string; send?: Delivery };
export type Target =
  /** The address and key that the computer gave. */
  | (Way & { kind: 'hook'; key: string })
  | (Way & {
      kind: 'event';
      /** The grant or key that asked for it. It ends with that. */
      by: string;
      secret: string;
      /** The secret before a change, which signs too for a while. */
      old?: { secret: string; until: number };
      until: number;
      /** When the address last proved that it wants these. */
      checked: number;
    });
export type Subscription = Extract<Target, { kind: 'event' }>;

export const EVENT = 'task_waiting';
const PATIENCE_MS = 10_000;

/** The bytes of a Standard Webhooks secret, or `null` if it is not one. */
function keyOf(secret: string): Uint8Array<ArrayBuffer> | null {
  const text = /^whsec_([A-Za-z0-9+/]+={0,2})$/.exec(secret)?.[1];
  if (!text) return null;
  try {
    const bytes = Uint8Array.from(atob(text), (letter) => letter.charCodeAt(0));
    return bytes.length >= 24 && bytes.length <= 64 ? bytes : null;
  } catch {
    return null;
  }
}

export const isSecret = (secret: unknown): secret is string =>
  typeof secret === 'string' && keyOf(secret) !== null;

async function sign(secret: string, signed: string): Promise<string> {
  const algorithm = { name: 'HMAC', hash: 'SHA-256' };
  const key = await crypto.subtle.importKey('raw', keyOf(secret)!, algorithm, false, ['sign']);
  const bytes = await crypto.subtle.sign('HMAC', key, new TextEncoder().encode(signed));
  return `v1,${btoa(String.fromCharCode(...new Uint8Array(bytes)))}`;
}

async function headersFor(target: Target, id: string, body: string): Promise<Record<string, string>> {
  if (target.kind === 'hook') return { authorization: `Bearer ${target.key}` };
  const now = Date.now();
  const at = String(Math.floor(now / 1000));
  const secrets = [target.secret];
  if (target.old && target.old.until > now) secrets.push(target.old.secret);
  const signatures = await Promise.all(secrets.map((secret) => sign(secret, `${id}.${at}.${body}`)));
  return {
    'webhook-id': id,
    'webhook-timestamp': at,
    'webhook-signature': signatures.join(' '),
    'x-mcp-subscription-id': target.id,
  };
}

/** Sends to the address of a target, and to no other that it may point to. */
async function send(env: Env, target: Target, id: string, body: string): Promise<Response> {
  const to = env.WAKE_URL ? `${env.WAKE_URL}/${encodeURIComponent(target.url)}` : target.url;
  return fetch(to, {
    method: 'POST',
    redirect: 'manual',
    signal: AbortSignal.timeout(PATIENCE_MS),
    headers: { 'content-type': 'application/json', ...(await headersFor(target, id, body)) },
    body,
  });
}

/** `gone` ends the target, `dropped` this event, and `failed` is tried again. */
export async function deliver(
  env: Env,
  target: Target,
  { event, body }: Delivery,
): Promise<'taken' | 'gone' | 'dropped' | 'failed'> {
  try {
    const response = await send(env, target, event, body);
    await response.body?.cancel();
    if (response.ok) return 'taken';
    if (response.status === 410) return 'gone';
    const useless = response.status === 413 || (response.status >= 300 && response.status < 400);
    return useless ? 'dropped' : 'failed';
  } catch {
    return 'failed';
  }
}

/** Whether the address wants the events: what went wrong, or `null`. */
export async function challenge(env: Env, target: Subscription): Promise<string | null> {
  const wanted = random();
  try {
    const body = JSON.stringify({ type: 'verification', challenge: wanted });
    const response = await send(env, target, `msg_${random(16)}`, body);
    const text = await shortText(response, 4096);
    if (response.status >= 400) return response.status >= 500 ? 'http_5xx' : 'http_4xx';
    if (!response.ok) return 'challenge_failed';
    const answer: unknown = JSON.parse(text ?? '');
    const given = (answer as { challenge?: unknown } | null)?.challenge;
    return typeof given === 'string' && same(given, wanted) ? null : 'challenge_failed';
  } catch (error) {
    if (error instanceof SyntaxError) return 'challenge_failed';
    return (error as Error).name === 'TimeoutError' ? 'timeout' : 'connection_refused';
  }
}
