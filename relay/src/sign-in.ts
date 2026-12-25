// Signing in with GitHub or Apple: "Signing in" in `docs/globe-connect.md`.
// A browser starts it, and a cookie ties the way back to that browser. Only the
// account number is read, and no token is kept.

import { DurableObject } from 'cloudflare:workers';
import { hmac } from '@noble/hashes/hmac.js';
import { sha256 } from '@noble/hashes/sha2.js';
import { utf8ToBytes } from '@noble/hashes/utils.js';
import { decode, encode } from '../../mobile/src/connect/bytes.ts';
import { isName } from '../../mobile/src/connect/list.ts';
import type { Session } from './account.ts';
import type { Env } from './env.ts';
import { escape, page } from './pages.ts';

/** A sign-in that succeeded, until the ticket ends. One for each `c`. */
export class SignIn extends DurableObject<Env> {
  /** `false` if the ticket was signed in before. The first one stays. */
  async signIn(session: Session): Promise<boolean> {
    if (this.ctx.storage.kv.get('session')) return false;
    this.ctx.storage.kv.put('session', session);
    await this.ctx.storage.setAlarm(session.until);
    return true;
  }

  read(): Session | null {
    const session = this.ctx.storage.kv.get<Session>('session');
    return session && session.until > Date.now() ? session : null;
  }

  /** The device was refused, so its ticket opens nothing any more. */
  async end() {
    await this.ctx.storage.deleteAll();
  }

  async alarm() {
    await this.end();
  }
}

const TICKET_MS = 15 * 60_000;
const COOKIE = '__Host-globe-sign-in';
const DEFAULT_NAME = 'A new device';

/** What the browser holds between leaving and coming back, under a MAC. */
type Started = {
  provider: string;
  c: string;
  state: string;
  verifier: string;
  nonce: string;
  until: number;
};

type Provider = {
  label: string;
  /** Where the browser is sent, or `null` if this provider is not set up. */
  site(env: Env): string | null;
  authorize(env: Env, back: string, started: Started): string;
  /** The account's number at the provider, and what to call it. */
  identify(env: Env, back: string, code: string, started: Started): Promise<[string, string?]>;
};

async function ask(url: string, init: RequestInit = {}): Promise<Record<string, unknown>> {
  const response = await fetch(url, {
    ...init,
    redirect: 'manual',
    signal: AbortSignal.timeout(10_000),
  });
  if (!response.ok) throw new Error('the provider refused');
  return response.json();
}

const form = (fields: Record<string, string>): RequestInit => ({
  method: 'POST',
  headers: { accept: 'application/json' },
  body: new URLSearchParams(fields),
});

const github = (env: Env) => env.GITHUB_URL ?? 'https://github.com';
const apple = (env: Env) => env.APPLE_URL ?? 'https://appleid.apple.com';

/** The secret that Apple wants: a token that this relay signs for itself. */
async function appleSecret(env: Env): Promise<string> {
  const base64 = env.APPLE_PRIVATE_KEY!.replace(/-----[A-Z ]+-----|\s/g, '');
  const bytes = Uint8Array.from(atob(base64), (letter) => letter.charCodeAt(0));
  const curve = { name: 'ECDSA', namedCurve: 'P-256' };
  const key = await crypto.subtle.importKey('pkcs8', bytes, curve, false, ['sign']);
  const now = Math.floor(Date.now() / 1000);
  const part = (value: object) => encode(utf8ToBytes(JSON.stringify(value)));
  const signed = `${part({ alg: 'ES256', kid: env.APPLE_KEY_ID })}.${part({
    iss: env.APPLE_TEAM_ID,
    iat: now,
    exp: now + 300,
    aud: apple(env),
    sub: env.APPLE_CLIENT_ID,
  })}`;
  const algorithm = { name: 'ECDSA', hash: 'SHA-256' };
  const signature = await crypto.subtle.sign(algorithm, key, utf8ToBytes(signed));
  return `${signed}.${encode(new Uint8Array(signature))}`;
}

/**
 * The claims of a token that came straight from its maker over TLS, which is why
 * its signature is not checked (OpenID Connect Core 3.1.3.7).
 */
function claims(token: unknown): Record<string, unknown> {
  const part = String(token).split('.')[1] ?? '';
  const text = atob(part.replace(/-/g, '+').replace(/_/g, '/'));
  return JSON.parse(new TextDecoder().decode(Uint8Array.from(text, (c) => c.charCodeAt(0))));
}

const PROVIDERS: Record<string, Provider> = {
  github: {
    label: 'GitHub',
    site: (env) => (env.GITHUB_CLIENT_ID && env.GITHUB_CLIENT_SECRET ? github(env) : null),
    authorize(env, back, { state, verifier }) {
      const query = new URLSearchParams({
        client_id: env.GITHUB_CLIENT_ID!,
        redirect_uri: back,
        state,
        code_challenge: encode(sha256(utf8ToBytes(verifier))),
        code_challenge_method: 'S256',
        // So that nobody is signed in with an account that they did not see.
        prompt: 'select_account',
      });
      return `${github(env)}/login/oauth/authorize?${query}`;
    },
    async identify(env, back, code, { verifier }) {
      const token = await ask(
        `${github(env)}/login/oauth/access_token`,
        form({
          client_id: env.GITHUB_CLIENT_ID!,
          client_secret: env.GITHUB_CLIENT_SECRET!,
          code,
          redirect_uri: back,
          code_verifier: verifier,
        }),
      );
      if (typeof token.access_token !== 'string') throw new Error('no token');
      const user = await ask(`${env.GITHUB_API_URL ?? 'https://api.github.com'}/user`, {
        headers: {
          authorization: `Bearer ${token.access_token}`,
          accept: 'application/vnd.github+json',
          'user-agent': 'globe-relay',
        },
      });
      if (!Number.isSafeInteger(user.id)) throw new Error('no account number');
      return [String(user.id), isName(user.login) ? user.login : 'A GitHub account'];
    },
  },
  apple: {
    label: 'Apple',
    site: (env) =>
      env.APPLE_CLIENT_ID && env.APPLE_TEAM_ID && env.APPLE_KEY_ID && env.APPLE_PRIVATE_KEY
        ? apple(env)
        : null,
    authorize(env, back, { state, nonce }) {
      // No scope, so the answer may come back in the address.
      const query = new URLSearchParams({
        client_id: env.APPLE_CLIENT_ID!,
        redirect_uri: back,
        response_type: 'code',
        response_mode: 'query',
        state,
        nonce,
      });
      return `${apple(env)}/auth/authorize?${query}`;
    },
    async identify(env, back, code, { nonce }) {
      const token = await ask(
        `${apple(env)}/auth/token`,
        form({
          client_id: env.APPLE_CLIENT_ID!,
          client_secret: await appleSecret(env),
          code,
          grant_type: 'authorization_code',
          redirect_uri: back,
        }),
      );
      const { iss, aud, exp, sub, nonce: sent } = claims(token.id_token);
      const current = typeof exp === 'number' && exp * 1000 > Date.now();
      if (iss !== apple(env) || aud !== env.APPLE_CLIENT_ID || !current || sent !== nonce) {
        throw new Error('not a token for this sign-in');
      }
      if (typeof sub !== 'string' || sub === '') throw new Error('no account number');
      return [sub];
    },
  },
};

const mac = (env: Env, text: string) =>
  encode(hmac(sha256, utf8ToBytes(env.ACCOUNT_KEY), utf8ToBytes(text)));

const cookieFor = (value: string, seconds: number) =>
  `${COOKIE}=${value}; Max-Age=${seconds}; Path=/; Secure; HttpOnly; SameSite=Lax`;

function seal(env: Env, started: Started): string {
  const body = encode(utf8ToBytes(JSON.stringify(started)));
  return `${body}.${mac(env, `globe-connect cookie v1\n${body}`)}`;
}

function same(a: string, b: string): boolean {
  const [left, right] = [utf8ToBytes(a), utf8ToBytes(b)];
  return left.length === right.length && crypto.subtle.timingSafeEqual(left, right);
}

/** What `seal` sealed, from this browser's cookie, if it is whole and in time. */
function unseal(env: Env, request: Request): Started | null {
  const cookies = request.headers.get('cookie') ?? '';
  const value = new RegExp(`(?:^|; )${COOKIE}=([^;]*)`).exec(cookies)?.[1] ?? '';
  const [body = '', tag = ''] = value.split('.');
  if (!same(tag, mac(env, `globe-connect cookie v1\n${body}`))) return null;
  const text = atob(body.replace(/-/g, '+').replace(/_/g, '/'));
  const started: Started = JSON.parse(text);
  return started.until > Date.now() ? started : null;
}

const random = () => encode(crypto.getRandomValues(new Uint8Array(32)));

const stop = (status: number, title: string, text: string, cookie?: string) =>
  page(status, title, `<p>${escape(text)}</p>`, [], cookie);

const incomplete = () =>
  stop(400, 'This link is not complete', 'Start again in Globe.');

export async function signInPages(request: Request, env: Env, url: URL): Promise<Response> {
  if (!env.ACCOUNT_KEY || env.ACCOUNT_KEY.length < 32) {
    return stop(500, 'This relay is not set up', 'It has no account key.');
  }
  const [, , id, step, extra] = url.pathname.split('/');
  if (!id) return chooser(request, env, url);
  const provider = Object.hasOwn(PROVIDERS, id) ? PROVIDERS[id]! : null;
  if (!provider?.site(env) || extra !== undefined) {
    return stop(404, 'There is nothing here', 'Start again in Globe.');
  }
  const back = `${url.origin}/sign-in/${id}/callback`;
  if (step === undefined && request.method === 'POST') {
    return start(request, env, url, id, provider, back);
  }
  if (step === 'callback' && request.method === 'GET') {
    return finish(request, env, url, id, provider, back);
  }
  return stop(404, 'There is nothing here', 'Start again in Globe.');
}

/**
 * The body, or `null` if it is longer than `most`. It is counted as it arrives,
 * because a sender need not say how long it is.
 */
async function shortText(request: Request, most: number): Promise<string | null> {
  let text = '';
  for await (const piece of request.body?.pipeThrough(new TextDecoderStream()) ?? []) {
    text += piece;
    if (text.length > most) return null;
  }
  return text;
}

/** The first page: which device asks, and the ways to sign in. */
function chooser(request: Request, env: Env, url: URL): Response {
  const c = url.searchParams.get('c') ?? '';
  if (request.method !== 'GET' || !decode(c, 32)) return incomplete();
  const given = url.searchParams.get('name');
  const name = isName(given) ? given : DEFAULT_NAME;
  const offered = Object.entries(PROVIDERS).flatMap(([id, provider]) => {
    const site = provider.site(env);
    return site ? [{ id, label: provider.label, origin: new URL(site).origin }] : [];
  });
  if (offered.length === 0) {
    return stop(500, 'This relay is not set up', 'It has no way to sign in.');
  }
  const forms = offered.map(
    ({ id, label }) => `<form method="post" action="/sign-in/${id}">
<input type="hidden" name="c" value="${escape(c)}">
<button>Continue with ${label}</button>
</form>`,
  );
  return page(
    200,
    'Sign in to Globe',
    `<p><strong>${escape(name)}</strong> asks to sign in to your Globe account.</p>
<p class="note">Only go on if you started this yourself on that device. If somebody sent you this link, close the page. They would see the names of your devices, could ask to join them, and could sign them all out.</p>
${forms.join('\n')}`,
    offered.map(({ origin }) => origin),
  );
}

async function start(
  request: Request,
  env: Env,
  url: URL,
  id: string,
  provider: Provider,
  back: string,
): Promise<Response> {
  // Only the button on the page above starts a sign-in. A link from elsewhere
  // could otherwise sign a stranger's ticket in without a word.
  if (request.headers.get('origin') !== url.origin) {
    return stop(403, 'Start on the sign-in page', 'Open the link that Globe gave you.');
  }
  const form = await shortText(request, 1024);
  const c = new URLSearchParams(form ?? '').get('c') ?? '';
  if (!decode(c, 32)) return incomplete();
  const started: Started = {
    provider: id,
    c,
    state: random(),
    verifier: random(),
    nonce: random(),
    until: Date.now() + TICKET_MS,
  };
  return new Response(null, {
    status: 303,
    headers: {
      location: provider.authorize(env, back, started),
      'set-cookie': cookieFor(seal(env, started), TICKET_MS / 1000),
      'referrer-policy': 'same-origin',
      'cache-control': 'no-store',
    },
  });
}

async function finish(
  request: Request,
  env: Env,
  url: URL,
  id: string,
  provider: Provider,
  back: string,
): Promise<Response> {
  const started = unseal(env, request);
  const state = url.searchParams.get('state') ?? '';
  if (!started || started.provider !== id || !same(started.state, state)) {
    // The cookie stays: somebody else's link must not end this browser's sign-in.
    return stop(
      400,
      'Start again in Globe',
      'This sign-in did not start in this browser, or it took too long.',
    );
  }
  const spent = cookieFor('', 0);
  const code = url.searchParams.get('code');
  if (!code) return stop(400, 'You are not signed in', 'Start again in Globe.', spent);
  let subject: string;
  let who: string | undefined;
  try {
    [subject, who] = await provider.identify(env, back, code, started);
  } catch {
    const text = `${provider.label} did not confirm the sign-in. Start again in Globe.`;
    return stop(502, 'You are not signed in', text, spent);
  }
  const account = mac(env, `${id}:${subject}`);
  // Apple gives no name without a scope. A few letters of the account let a
  // person see whether two devices are in the same one.
  who ??= `${provider.label} account ${account.slice(0, 4)}`;
  const session: Session = { account, who, until: started.until };
  if (!(await env.SIGN_IN.getByName(started.c).signIn(session))) {
    return stop(409, 'This link was already used', 'Start again in Globe.', spent);
  }
  return page(
    200,
    'Go back to Globe',
    `<p>You signed in as <strong>${escape(who)}</strong>.</p>
<a class="go" href="globe://signed-in">Open Globe</a>
<p>A computer or a server goes on by itself. You can close this page.</p>`,
    [],
    spent,
  );
}
