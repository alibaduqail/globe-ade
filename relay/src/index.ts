// The Worker: it limits each address, finds the account a request is for, and
// hands the request on. Nothing is logged.

import { decode } from '../../mobile/src/connect/bytes.ts';
import { ticketChallenge } from '../../mobile/src/connect/relay-auth.ts';
import { JOIN_HEADER, type Joins } from './account.ts';
import { refusal, type Env } from './env.ts';
import { authorize, isMakerPage, makerPages } from './oauth.ts';
import { serves } from './secrets.ts';
import { setup } from './setup.ts';
import { signInPages } from './sign-in.ts';
import { isLoopback } from './web.ts';

export { Account } from './account.ts';
export { Assistant, AssistantCode } from './assistant.ts';
export { SignIn } from './sign-in.ts';

const DEVICE_ROUTES = /^\/v1\/(device\?serves=[01]|open\/[\w-]{43}|accept\/[\w-]{22})$/;

/**
 * What the limits count by: an IPv4 address, or the /64 of an IPv6 one. One
 * customer often has a whole /48 of those, so that is counted too.
 */
function networks(request: Request): { near: string; wide?: string } {
  const address = request.headers.get('cf-connecting-ip') ?? '';
  if (!address.includes(':')) return { near: address };
  const [head = '', tail] = address.split('::');
  const groups = head.split(':').filter(Boolean);
  if (tail !== undefined) {
    const end = tail.split(':').filter(Boolean);
    groups.push(...Array(Math.max(0, 8 - groups.length - end.length)).fill('0'), ...end);
  }
  const numbers = groups.map((group) => parseInt(group, 16));
  return { near: numbers.slice(0, 4).join(':'), wide: numbers.slice(0, 3).join(':') };
}

async function isFree(request: Request, near: RateLimit, wide: RateLimit): Promise<boolean> {
  const keys = networks(request);
  if (!(await near.limit({ key: keys.near })).success) return false;
  return keys.wide === undefined || (await wide.limit({ key: keys.wide })).success;
}

async function connect(request: Request, env: Env, url: URL): Promise<Response> {
  if (request.method !== 'GET') return refusal(405, 'invalid', 'Only GET here.');
  const authorization = request.headers.get('authorization') ?? '';
  // A new request, so that nothing a caller sent reaches the account but this.
  const headers = new Headers();
  const upgrade = request.headers.get('upgrade');
  if (upgrade) headers.set('upgrade', upgrade);

  let account: string;
  if (url.pathname === '/v1/join') {
    const ticket = decode(/^Ticket ([\w-]+)$/.exec(authorization)?.[1], 32);
    const c = ticket ? ticketChallenge(ticket) : '';
    const session = ticket && (await env.SIGN_IN.getByName(c).read());
    if (!session) return refusal(401, 'not_signed_in', 'This sign-in is not done, or has ended.');
    account = session.account;
    headers.set(JOIN_HEADER, encodeURIComponent(JSON.stringify({ ...session, c } satisfies Joins)));
  } else {
    if (!DEVICE_ROUTES.test(url.pathname + url.search)) {
      return refusal(404, 'not_found', 'There is nothing here.');
    }
    // Only the name of the account so far. The account checks the signature.
    const claimed = /^Globe ([\w-]{43})\./.exec(authorization)?.[1];
    if (!claimed) return refusal(401, 'not_listed', 'This device is not on the list.');
    account = claimed;
    headers.set('authorization', authorization);
  }
  // Also for a device from before its person was taken off the list.
  if (!serves(env, account)) {
    return refusal(403, 'not_invited', 'This account may not use this relay.');
  }
  return env.ACCOUNT.getByName(account).fetch(new Request(url, { headers }));
}

const isLocal = (url: URL) => isLoopback(url) || url.hostname === '[::1]';

async function health(request: Request, env: Env, url: URL): Promise<Response> {
  if (request.method !== 'GET') return refusal(405, 'invalid', 'Only GET here.');
  const found = await setup(env, isLocal(url));
  return Response.json(found, { status: found.ok ? 200 : 503, headers: { 'cache-control': 'no-store' } });
}

/** The part that answers for an address, and the limit it has. */
function route(request: Request, env: Env, url: URL) {
  const { pathname } = url;
  // A key, a code or a ticket must not cross the network in the open.
  if (url.protocol !== 'https:' && !isLocal(url)) return null;
  if (pathname === '/health') {
    return { near: env.CONNECT_LIMIT, wide: env.CONNECT_WIDE_LIMIT, answer: () => health(request, env, url) };
  }
  if (pathname === '/sign-in' || pathname.startsWith('/sign-in/')) {
    return { near: env.SIGN_IN_LIMIT, wide: env.SIGN_IN_WIDE_LIMIT, answer: () => signInPages(request, env, url) };
  }
  if (pathname.startsWith('/v1/')) {
    return { near: env.CONNECT_LIMIT, wide: env.CONNECT_WIDE_LIMIT, answer: () => connect(request, env, url) };
  }
  // No id of a program and no code is safe without the key of this relay.
  if (!env.ACCOUNT_KEY || env.ACCOUNT_KEY.length < 32) return null;
  if (pathname === '/authorize') {
    const mayTry = () => isFree(request, env.CODE_LIMIT, env.CODE_WIDE_LIMIT);
    const answer = () => authorize(request, env, url, mayTry);
    return { near: env.SIGN_IN_LIMIT, wide: env.SIGN_IN_WIDE_LIMIT, answer };
  }
  if (isMakerPage(pathname)) {
    return { near: env.MAKER_LIMIT, wide: env.MAKER_WIDE_LIMIT, answer: () => makerPages(request, env, url) };
  }
  return null;
}

export default {
  async fetch(request, env): Promise<Response> {
    const found = route(request, env, new URL(request.url));
    if (!found) return refusal(404, 'not_found', 'There is nothing here.');
    if (!(await isFree(request, found.near, found.wide))) {
      return refusal(429, 'too_many', 'Too many requests. Wait a minute.');
    }
    try {
      return await found.answer();
    } catch {
      // What went wrong may name a person or hold a secret, so it goes nowhere.
      return refusal(500, 'internal', 'The relay could not do that.');
    }
  },
} satisfies ExportedHandler<Env>;
