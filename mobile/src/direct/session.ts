// Pairing and signing in over HTTPS. Credentials go in a request body or in
// the Authorization header. They are never in an address, and no error here
// repeats what was typed or what the computer sent.

import { APPS, GUEST, READ, SUGGEST, WORKFLOWS } from './access.ts';

export type Ask = (
  url: string,
  init: { method: 'GET' | 'POST'; headers: Record<string, string>; body?: string },
) => Promise<Answer>;
/** `features` is the header in which the computer lists its own extensions. */
type Answer = { status: number; body: unknown; features?: string };

export type Host = { origin: string; environmentId: string; label: string };
export type Grant = { sessionId: string; permissions: readonly string[]; expires: number };

/** The credential is no good any more, or never was. */
export class AccessError extends Error {}
/** This is not the computer, or not the protocol, that the phone expects. */
export class HostError extends Error {}

const HEX = /^[0-9a-f]{64}$/i;
const LOCAL = /^(localhost|127\.0\.0\.1)$/;
const NAME = /^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)*$/;

/**
 * `https://host[:port]`, in the form that the computer compares with its own.
 * A development build may use plain HTTP to this device itself.
 */
function origin(scheme: string, host: string, port: string | undefined, dev: boolean) {
  const name = host.toLowerCase();
  const number = port === undefined ? null : Number(port);
  if (number !== null && !(number >= 1 && number <= 65535)) return null;
  const secure = scheme.toLowerCase() === 'https';
  if (!(NAME.test(name) || (secure && /^\[[0-9a-f:]+\]$/.test(name)))) return null;
  if (!secure && !(dev && LOCAL.test(name))) return null;
  const usual = number === null || number === (secure ? 443 : 80);
  return `${secure ? 'https' : 'http'}://${name}${usual ? '' : `:${number}`}`;
}

/** A pairing link, which may have opened the app as `globe://`. */
export function parseLink(typed: string, dev = false): { origin: string; code: string } | null {
  const shape = /^(https?|globe):\/\/([^/?#@\s\\%]+?)(?::(\d{1,5}))?\/pair#token=([^&#?]*)$/i;
  const [, scheme, host, port, code] = shape.exec(typed.trim()) ?? [];
  if (!scheme || !host || !code || !HEX.test(code)) return null;
  const at = origin(scheme.toLowerCase() === 'globe' ? 'https' : scheme, host, port, dev);
  return at ? { origin: at, code } : null;
}

/** Whether a saved address is one that this build may still connect to. */
export const isOrigin = (value: string, dev = false) => {
  const [, scheme, host, port] = /^(https?):\/\/(\[[^\]]+\]|[^/:]+)(?::(\d+))?$/.exec(value) ?? [];
  return !!scheme && !!host && origin(scheme, host, port, dev) === value;
};

export const socketUrl = (at: string) => `${at.replace(/^http/, 'ws')}/ws?orchestrationProtocol=2`;
export const bearer = (token: string) => ({ Authorization: `Bearer ${token}` });

const text = (value: unknown, max = 1024): value is string =>
  typeof value === 'string' && value.trim().length > 0 && value.length <= max;
const fields = (value: unknown) =>
  (typeof value === 'object' && value !== null ? value : {}) as Record<string, unknown>;

function good({ status, body }: Answer) {
  if (status === 401) throw new AccessError('This phone’s access ended. Pair again with a new link.');
  if (status === 403) throw new Error('Globe isn’t sharing this project now.');
  if (status !== 200) throw new Error('Globe couldn’t answer. Try again.');
  return fields(body);
}

/** Who answers at an address. Nothing secret is sent for this. */
export async function describe(ask: Ask, at: string): Promise<Host> {
  const body = good(await ask(`${at}/.well-known/t3/environment`, { method: 'GET', headers: {} }));
  if (!text(body.environmentId) || !text(body.label, 4096)) {
    throw new HostError('No Globe host answered at this address.');
  }
  if (body.orchestrationProtocolVersion !== 2) {
    throw new HostError('This computer uses another protocol version. Update Globe on both.');
  }
  return { origin: at, environmentId: body.environmentId, label: body.label };
}

/** Uses up the one-time code. */
export async function exchange(
  ask: Ask,
  at: string,
  code: string,
  scopes: readonly string[],
  os: string,
): Promise<string> {
  const form = {
    grant_type: 'urn:ietf:params:oauth:grant-type:token-exchange',
    subject_token_type: 'urn:t3:params:oauth:token-type:environment-bootstrap',
    requested_token_type: 'urn:ietf:params:oauth:token-type:access_token',
    subject_token: code,
    scope: scopes.join(' '),
    client_label: 'Globe phone app',
    client_device_type: 'mobile',
    client_os: os,
  };
  const reply = await ask(`${at}/oauth/token`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
    body: Object.entries(form)
      .map(([key, value]) => `${key}=${encodeURIComponent(value)}`)
      .join('&'),
  });
  if (reply.status === 400 || reply.status === 401) {
    throw new AccessError('This code was used or is too old. Get a new pairing link in Globe.');
  }
  const body = good(reply);
  if (body.token_type !== 'Bearer' || typeof body.access_token !== 'string' || !HEX.test(body.access_token)) {
    throw new HostError('Globe didn’t confirm the pairing. Get a new pairing link.');
  }
  return body.access_token;
}

/** What the token is good for, asked again on every connection. */
export async function whoami(
  ask: Ask,
  at: string,
  token: string,
  scopes: readonly string[],
): Promise<Grant> {
  const reply = await ask(`${at}/api/auth/session`, { method: 'GET', headers: bearer(token) });
  const body = good(reply);
  const expires = typeof body.expiresAt === 'string' ? Date.parse(body.expiresAt) : NaN;
  const { permissions } = body;
  if (
    body.authenticated !== true ||
    body.sessionMethod !== 'bearer-access-token' ||
    !text(body.sessionId) ||
    !Number.isFinite(expires) ||
    !Array.isArray(permissions) ||
    !permissions.includes(READ)
  ) {
    throw new AccessError('Globe didn’t accept this phone. Pair again with a new link.');
  }
  const features = (reply.features ?? '').split(',').map((one) => one.trim());
  const guest = body.guest === true || features.includes('guest-v1');
  // Never use more than the person agreed to on this phone.
  const offered = new Set(permissions.filter((name) => name !== WORKFLOWS && name !== APPS));
  if (features.includes('project-workflows-v1')) offered.add(WORKFLOWS);
  if (features.includes('mcp-apps-v1')) offered.add(APPS);
  // Only a guest whose link was for suggestions may make them.
  const suggests = guest && features.includes('guest-proposals-v1');
  const held = guest ? [READ, GUEST, ...(suggests ? [SUGGEST] : [])] : scopes.filter((one) => offered.has(one));
  return { sessionId: body.sessionId, permissions: held, expires };
}

/** Ends this session on the computer. False if it is still good there, as far as is known. */
export async function revoke(ask: Ask, at: string, token: string): Promise<boolean> {
  try {
    const { status } = await ask(`${at}/api/auth/logout`, { method: 'POST', headers: bearer(token) });
    return status === 200 || status === 401;
  } catch {
    return false;
  }
}

export async function earlier(ask: Ask, at: string, token: string, thread: string, cursor: string) {
  return good(
    await ask(
      `${at}/api/orchestration/threads/${encodeURIComponent(thread)}/history?cursor=${encodeURIComponent(cursor)}`,
      { method: 'GET', headers: { ...bearer(token), 'x-t3-orchestration-protocol': '2' } },
    ),
  );
}
