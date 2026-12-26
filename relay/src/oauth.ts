// How a cloud assistant gets in: OAuth 2.1 with a code that Globe shows in
// place of an account, and the address that its tools are at. "Cloud
// assistants" in `docs/globe-connect.md`.

import { utf8ToBytes } from '@noble/hashes/utils.js';
import { decode, encode } from '../../mobile/src/connect/bytes.ts';
import { ACCESS_MS, MAKERS, type Tokens, type Wish } from './assistant.ts';
import type { Env } from './env.ts';
import type { Reply } from './mcp.ts';
import { escape, page } from './pages.ts';
import { codeDigest, readCode } from './seats.ts';
import { hash, mac, same } from './secrets.ts';
import { stop } from './sign-in.ts';
import { isLoopback, publicAddress, shortText } from './web.ts';

const SCOPE = 'board';
const RESOURCE_PAGE = '/.well-known/oauth-protected-resource';
const SERVER_PAGE = '/.well-known/oauth-authorization-server';
/** All of these are for the servers of the makers. A person sees `/authorize`. */
const MAKER_PAGES = ['/mcp', '/register', '/token', RESOURCE_PAGE, `${RESOURCE_PAGE}/mcp`, SERVER_PAGE];
export const isMakerPage = (path: string) => MAKER_PAGES.includes(path);

const FORM_CHARS = 16 * 1024;
/** A text of 16 KB, which JSON can spell six times as long. */
const CALL_CHARS = 128 * 1024;
const MOST_BATCH = 20;
const MOST_REDIRECTS = 10;
const CLIENT_CHARS = 4096;

const json = (status: number, body: object, headers: Record<string, string> = {}) =>
  Response.json(body, { status, headers: { 'cache-control': 'no-store', ...headers } });
/** A refusal in the shape of RFC 6749. */
const refuse = (status: number, error: string, error_description: string) =>
  json(status, { error, error_description });

/** The one thing that a token of this relay is good for. */
const resourceOf = (url: URL) => `${url.origin}/mcp`;
const isResource = (given: string | null, url: URL) =>
  given !== null && URL.canParse(given) && new URL(given).href === resourceOf(url);

// Who asks. The relay keeps no list of programs: the id of one is what it
// registered, under a MAC.

/** An address that a sign-in may go back to. */
function readRedirect(text: unknown): URL | null {
  const address = publicAddress(text);
  if (address) return address;
  if (typeof text !== 'string' || text.length > 512 || !URL.canParse(text)) return null;
  const url = new URL(text);
  const plain = url.protocol === 'http:' && !url.username && !url.password && !text.includes('#');
  return plain && isLoopback(url) ? url : null;
}

async function register(request: Request, env: Env): Promise<Response> {
  let given: { redirect_uris?: unknown } | null = null;
  try {
    given = JSON.parse((await shortText(request, FORM_CHARS)) ?? '');
  } catch {
    // Refused below.
  }
  const uris = given?.redirect_uris;
  if (!Array.isArray(uris) || uris.length === 0 || uris.length > MOST_REDIRECTS || !uris.every(readRedirect)) {
    return refuse(400, 'invalid_redirect_uri', 'redirect_uris: https addresses with a public name, or http to localhost or 127.0.0.1.');
  }
  const body = encode(utf8ToBytes(JSON.stringify(uris)));
  if (body.length > CLIENT_CHARS) return refuse(400, 'invalid_client_metadata', 'Those redirect_uris are too long.');
  return json(201, {
    client_id: `${body}.${mac(env, `globe-connect client v1\n${body}`)}`,
    redirect_uris: uris,
    token_endpoint_auth_method: 'none',
    grant_types: ['authorization_code', 'refresh_token'],
    response_types: ['code'],
    scope: SCOPE,
  });
}

/** The addresses that a program registered, or `null` if this relay didn't make its id. */
function readClient(env: Env, client: string): string[] | null {
  const [body = '', tag = ''] = client.split('.');
  if (client.length > CLIENT_CHARS + 64 || !same(tag, mac(env, `globe-connect client v1\n${body}`))) return null;
  const bytes = decode(body, Math.floor((body.length * 3) / 4));
  return bytes && JSON.parse(new TextDecoder().decode(bytes));
}

/** Whether a program registered this address. A local one may take any port. */
function isRegistered(uris: string[], redirect: string): boolean {
  if (uris.includes(redirect)) return true;
  const url = readRedirect(redirect);
  if (!url || url.protocol !== 'http:') return false;
  const portless = (one: URL) => `${one.protocol}//${one.hostname}${one.pathname}${one.search}`;
  return uris.some((uri) => uri.startsWith('http:') && portless(new URL(uri)) === portless(url));
}

// The consent page. It asks for no account: the code says which assistant it is.

type Asked = Wish & { state: string | null };

/** What the page was asked for, or what is wrong with it. */
function readAsked(env: Env, url: URL, given: URLSearchParams): Asked | string {
  const client = given.get('client_id') ?? '';
  const uris = readClient(env, client);
  if (!uris) return 'It names no program that this relay knows.';
  const redirect = given.get('redirect_uri') ?? '';
  if (!isRegistered(uris, redirect)) return 'It would go back to an address that the program did not register.';
  const challenge = given.get('code_challenge') ?? '';
  if (given.get('response_type') !== 'code') return 'It asks for something else than a code.';
  if (given.get('code_challenge_method') !== 'S256' || !decode(challenge, 32)) return 'It has no S256 challenge.';
  if (!isResource(given.get('resource'), url)) return 'It is for another address than this relay’s.';
  const state = given.get('state');
  if (state !== null && state.length > 4096) return 'Its state is too long.';
  return { client, redirect, challenge, resource: resourceOf(url), state };
}

function consentPage(url: URL, asked: Asked, problem?: string): Response {
  const back = new URL(asked.redirect);
  const site = isLoopback(back) ? `a program on this computer (${back.hostname})` : back.hostname;
  const fields: Record<string, string | null> = {
    response_type: 'code',
    client_id: asked.client,
    redirect_uri: asked.redirect,
    code_challenge: asked.challenge,
    code_challenge_method: 'S256',
    resource: asked.resource,
    state: asked.state,
  };
  const hidden = Object.entries(fields).flatMap(([name, value]) =>
    value === null ? [] : [`<input type="hidden" name="${name}" value="${escape(value)}">`],
  );
  return page(
    problem ? 400 : 200,
    'Give an assistant a seat on your board?',
    `<p>This gives access to</p>
<p class="site">${escape(site)}</p>
<p>It will be able to:</p>
<ul>
<li>read the tasks that your main agent gives to this one assistant, with the name of the project, the text and the posts</li>
<li>post in those tasks and report them as ready or blocked</li>
</ul>
<p>It can’t see your chats, your files, your computers or any other task.</p>
<p class="note">Only go on if you just started this yourself at that site. If somebody sent you this link, close the page.</p>
<form method="post" action="/authorize">
${hidden.join('\n')}
<label for="code">The code that Globe shows</label>
<input id="code" name="code" maxlength="20" autocomplete="off" autocapitalize="characters" spellcheck="false" autofocus${problem ? ' aria-invalid="true" aria-describedby="problem"' : ''}>
${problem ? `<p id="problem" class="note" role="alert">${escape(problem)}</p>` : ''}
<button name="answer" value="yes">Give access</button>
<button class="no" name="answer" value="no">Cancel</button>
</form>`,
    [back.origin],
  );
}

/** Back to the program. `iss` tells it which server this came from (RFC 9207). */
function goBack(url: URL, asked: Asked, answer: Record<string, string>): Response {
  const back = new URL(asked.redirect);
  for (const [name, value] of Object.entries({ ...answer, iss: url.origin })) back.searchParams.set(name, value);
  if (asked.state !== null) back.searchParams.set('state', asked.state);
  return new Response(null, {
    status: 303,
    headers: { location: back.href, 'referrer-policy': 'no-referrer', 'cache-control': 'no-store' },
  });
}

/** `mayTry` counts the codes that somebody at this address typed. */
export async function authorize(
  request: Request,
  env: Env,
  url: URL,
  mayTry: () => Promise<boolean>,
): Promise<Response> {
  const post = request.method === 'POST';
  if (!post && request.method !== 'GET') return stop(405, 'There is nothing here', 'Start again at the assistant.');
  // A page elsewhere must not press the button for somebody.
  if (post && request.headers.get('origin') !== url.origin) {
    return stop(403, 'Start again at the assistant', 'This did not come from the page of this relay.');
  }
  const given = post ? new URLSearchParams((await shortText(request, FORM_CHARS)) ?? '') : url.searchParams;
  const asked = readAsked(env, url, given);
  // The page doesn't go back by itself, or it would send people to any address
  // that somebody registered.
  if (typeof asked === 'string') return stop(400, 'This link is not right', `${asked} Start again at the assistant.`);
  if (!post) return consentPage(url, asked);
  if (given.get('answer') === 'no') return goBack(url, asked, { error: 'access_denied' });
  if (!(await mayTry())) return stop(429, 'Too many codes', 'Wait a minute, then go back and try again.');

  const digest = codeDigest(env, readCode(given.get('code') ?? ''));
  const name = await env.ASSISTANT_CODE.getByName(digest).read();
  const { client, redirect, challenge, resource } = asked;
  const wish = { client: hash('client', client), redirect, challenge, resource };
  const came = name === null ? null : await env.ASSISTANT.getByName(name).consent(digest, wish);
  if (came === null) {
    return consentPage(url, asked, 'That code is wrong, was used or has ended. Make a new one in Globe.');
  }
  if ('maker' in came) {
    const maker = MAKERS[came.maker].name;
    return consentPage(url, asked, `That code is for ${maker}, and ${new URL(redirect).hostname} is not a site of ${maker}. Don’t go on if you started at ${maker}.`);
  }
  return goBack(url, asked, { code: came.code });
}

// Tokens.

/** The object that a token, key or code begins with the name of. */
const nameIn = (secret: string) => /^([\w-]{22})\.[\w.-]{43,70}$/.exec(secret)?.[1] ?? null;

async function token(request: Request, env: Env, url: URL): Promise<Response> {
  const given = new URLSearchParams((await shortText(request, FORM_CHARS)) ?? '');
  const client = given.get('client_id') ?? '';
  if (!readClient(env, client)) return refuse(401, 'invalid_client', 'This relay did not make that client_id.');
  const resource = resourceOf(url);
  // What was granted is for one resource, so a program may leave it out here.
  if (given.has('resource') && !isResource(given.get('resource'), url)) {
    return refuse(400, 'invalid_target', `The resource is ${resource}.`);
  }
  const type = given.get('grant_type');
  if (type !== 'authorization_code' && type !== 'refresh_token') {
    return refuse(400, 'unsupported_grant_type', 'There are authorization_code and refresh_token.');
  }
  const secret = given.get(type === 'refresh_token' ? 'refresh_token' : 'code') ?? '';
  const name = nameIn(secret);
  let tokens: Tokens | null = null;
  if (name) {
    if (!(await env.CALL_LIMIT.limit({ key: name })).success) return tooMany();
    const stub = env.ASSISTANT.getByName(name);
    const by = hash('client', client);
    tokens =
      type === 'refresh_token'
        ? await stub.refresh(secret, by, resource)
        : await stub.exchange(secret, by, given.get('redirect_uri'), given.get('code_verifier') ?? '', resource);
  }
  if (!tokens) return refuse(400, 'invalid_grant', 'That is wrong, was used or has ended. The user has to connect again.');
  return json(200, {
    access_token: tokens.access,
    token_type: 'Bearer',
    expires_in: ACCESS_MS / 1000,
    refresh_token: tokens.refresh,
    scope: SCOPE,
  });
}

const tooMany = () =>
  json(429, { code: 'too_many', message: 'Too many requests. Wait a minute.' }, { 'retry-after': '60' });

// The tools.

async function mcp(request: Request, env: Env, url: URL): Promise<Response> {
  const origin = request.headers.get('origin');
  if (origin !== null && origin !== url.origin && !origin.startsWith('https://')) {
    return json(403, { code: 'not_allowed', message: 'Not from there.' });
  }
  const bearer = /^Bearer +(\S+)$/i.exec(request.headers.get('authorization') ?? '')?.[1];
  const signIn = () => {
    const words = [`resource_metadata="${url.origin}${RESOURCE_PAGE}/mcp"`, `scope="${SCOPE}"`];
    if (bearer) words.unshift('error="invalid_token"');
    return json(
      401,
      { code: 'not_signed_in', message: 'Connect this assistant again.' },
      { 'www-authenticate': `Bearer ${words.join(', ')}` },
    );
  };
  const name = nameIn(bearer ?? '');
  if (!bearer || !name) return signIn();
  if (request.method !== 'POST') {
    return json(405, { code: 'invalid', message: 'Only POST here.' }, { allow: 'POST' });
  }
  const wrong = (status: number, code: number, message: string) =>
    json(status, { jsonrpc: '2.0', error: { code, message } });
  const body = await shortText(request, CALL_CHARS);
  if (body === null) return wrong(413, -32600, 'That is too long.');
  let message: unknown;
  try {
    message = JSON.parse(body);
  } catch {
    return wrong(400, -32700, 'That is not JSON.');
  }
  // Version 2025-03-26 may send several at once.
  const batch = Array.isArray(message);
  const messages: unknown[] = Array.isArray(message) ? message : [message];
  if (messages.length === 0 || messages.length > MOST_BATCH) return wrong(400, -32600, 'Not a JSON-RPC message.');
  const asked = {
    version: request.headers.get('mcp-protocol-version'),
    method: request.headers.get('mcp-method'),
    name: request.headers.get('mcp-name'),
  };
  const stub = env.ASSISTANT.getByName(name);
  const replies: Reply[] = [];
  for (const one of messages) {
    if (!(await env.CALL_LIMIT.limit({ key: name })).success) return tooMany();
    const reply = await stub.answer(bearer, resourceOf(url), JSON.stringify(one), asked);
    if (!reply) return signIn();
    replies.push(reply);
  }
  const bodies = replies.flatMap(({ body }) => (body === null ? [] : [body]));
  const headers = { 'content-type': 'application/json', 'cache-control': 'no-store' };
  if (bodies.length === 0) return new Response(null, { status: 202 });
  return new Response(batch ? `[${bodies.join(',')}]` : bodies[0], { status: batch ? 200 : replies[0]!.status, headers });
}

/** The pages for programs. The caller has looked that there is one. */
export async function makerPages(request: Request, env: Env, url: URL): Promise<Response> {
  const { pathname } = url;
  if (pathname === '/mcp') return mcp(request, env, url);
  if (pathname === '/register' || pathname === '/token') {
    if (request.method !== 'POST') return refuse(405, 'invalid_request', 'Only POST here.');
    return pathname === '/token' ? token(request, env, url) : register(request, env);
  }
  if (request.method !== 'GET') return refuse(405, 'invalid_request', 'Only GET here.');
  if (pathname === SERVER_PAGE) {
    return json(200, {
      issuer: url.origin,
      authorization_endpoint: `${url.origin}/authorize`,
      token_endpoint: `${url.origin}/token`,
      registration_endpoint: `${url.origin}/register`,
      response_types_supported: ['code'],
      response_modes_supported: ['query'],
      grant_types_supported: ['authorization_code', 'refresh_token'],
      token_endpoint_auth_methods_supported: ['none'],
      code_challenge_methods_supported: ['S256'],
      authorization_response_iss_parameter_supported: true,
      scopes_supported: [SCOPE],
    });
  }
  return json(200, {
    resource: resourceOf(url),
    authorization_servers: [url.origin],
    scopes_supported: [SCOPE],
    bearer_methods_supported: ['header'],
    resource_name: 'Globe message board',
  });
}
