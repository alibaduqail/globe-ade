// A computer with a cloud assistant, and the assistant as its maker's server.

import assert from 'node:assert/strict';
import { createHash, randomBytes } from 'node:crypto';
import { household, someAddress, type Json, type Relay, type Socket } from './support.ts';

export const b64 = (length: number) => randomBytes(length).toString('base64url');
export const CLAUDE = 'https://claude.ai/api/mcp/auth_callback';
export const CHATGPT = 'https://chatgpt.com/connector_platform_oauth_redirect';

/** Asks the relay over a computer's connection: its `done` or `error`. */
export async function ask(socket: Socket, message: Json): Promise<Json> {
  const id = Math.floor(Math.random() * 1e9);
  socket.send({ ...message, id });
  return socket.pick((answer) => answer.id === id);
}

export type Tokens = { access_token: string; refresh_token: string };

/** The maker's server, which got as far as `client`. */
export class Program {
  readonly relay: Relay;
  readonly redirect: string;
  readonly verifier = b64(32);
  client = '';

  constructor(relay: Relay, redirect = CLAUDE) {
    this.relay = relay;
    this.redirect = redirect;
  }

  async register(more: Json = {}) {
    const response = await this.post('/register', JSON.stringify({ redirect_uris: [this.redirect], ...more }));
    assert.equal(response.status, 201, await response.clone().text());
    this.client = ((await response.json()) as Json).client_id;
    return this;
  }

  post(path: string, body: string | URLSearchParams, address = someAddress()) {
    return fetch(`${this.relay.origin}${path}`, { method: 'POST', headers: { 'cf-connecting-ip': address }, body });
  }

  fields(more: Json = {}): Record<string, string> {
    const { client, redirect, verifier, relay } = this;
    return {
      response_type: 'code',
      client_id: client,
      redirect_uri: redirect,
      code_challenge: createHash('sha256').update(verifier).digest('base64url'),
      code_challenge_method: 'S256',
      resource: `${relay.origin}/mcp`,
      state: 'its state',
      ...more,
    };
  }

  /** The consent page. */
  page(more: Json = {}) {
    return fetch(`${this.relay.origin}/authorize?${new URLSearchParams(this.fields(more))}`, {
      redirect: 'manual',
      headers: { 'cf-connecting-ip': someAddress() },
    });
  }

  /** The person types a code on it and presses a button. */
  type(code: string, more: Json = {}, address = someAddress()) {
    return fetch(`${this.relay.origin}/authorize`, {
      method: 'POST',
      redirect: 'manual',
      headers: { origin: this.relay.origin, 'cf-connecting-ip': address },
      body: new URLSearchParams({ ...this.fields(), code, answer: 'yes', ...more }),
    });
  }

  /** The authorization code that comes back for a code of Globe. */
  async allowed(code: string): Promise<string> {
    const response = await this.type(code);
    assert.equal(response.status, 303, await response.clone().text());
    const back = new URL(response.headers.get('location')!);
    assert.equal(`${back.origin}${back.pathname}`, this.redirect);
    assert.equal(back.searchParams.get('state'), 'its state');
    assert.equal(back.searchParams.get('iss'), this.relay.origin);
    return back.searchParams.get('code')!;
  }

  redeem(code: string, more: Json = {}) {
    const { client, redirect, verifier, relay } = this;
    const fields = { client_id: client, redirect_uri: redirect, code_verifier: verifier, resource: `${relay.origin}/mcp` };
    return this.post('/token', new URLSearchParams({ grant_type: 'authorization_code', code, ...fields, ...more }));
  }

  refresh(token: string, more: Json = {}) {
    const fields = { client_id: this.client, resource: `${this.relay.origin}/mcp` };
    return this.post('/token', new URLSearchParams({ grant_type: 'refresh_token', refresh_token: token, ...fields, ...more }));
  }

  async tokens(response: Promise<Response>): Promise<Tokens> {
    const answer = await response;
    assert.equal(answer.status, 200, await answer.clone().text());
    return (await answer.json()) as Tokens;
  }

  /** The whole way in with a code of Globe. */
  async connect(code: string): Promise<Tokens> {
    if (!this.client) await this.register();
    return this.tokens(this.redeem(await this.allowed(code)));
  }
}

/** One JSON-RPC request, as a program of 2025-11-25 sends it. */
export function rpc(relay: Relay, token: string | null, method: string, params: Json = {}, headers: Json = {}) {
  return fetch(`${relay.origin}/mcp`, {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json, text/event-stream',
      'cf-connecting-ip': someAddress(),
      ...(token && { authorization: `Bearer ${token}` }),
      ...headers,
    },
    body: JSON.stringify({ jsonrpc: '2.0', id: 1, method, params }),
  });
}

export async function result(response: Promise<Response>): Promise<Json> {
  const answer = await response;
  const body = (await answer.json()) as Json;
  assert.ok(body.result, `${answer.status} ${JSON.stringify(body)}`);
  return body.result;
}

/** What a tool says. It has to be right, or wrong if `isError`. */
export async function call(relay: Relay, token: string, name: string, args: Json = {}, isError = false): Promise<string> {
  const said = await result(rpc(relay, token, 'tools/call', { name, arguments: args }));
  assert.equal(said.isError, isError, said.content[0].text);
  return said.content[0].text;
}

/** An assistant that a computer has added. */
export class Seat {
  readonly assistant = b64(16);
  readonly relay: Relay;
  socket: Socket;
  #seq = 0;

  constructor(relay: Relay, socket: Socket) {
    this.relay = relay;
    this.socket = socket;
  }

  ask(type: string, more: Json = {}) {
    return ask(this.socket, { type: `assistant_${type}`, assistant: this.assistant, ...more });
  }

  async done(type: string, more: Json = {}): Promise<Json> {
    const answer = await this.ask(type, more);
    assert.equal(answer.type, 'done', JSON.stringify(answer));
    return answer;
  }

  async add(maker = 'claude') {
    await this.done('add', { maker });
    return this;
  }

  say(task: string, what: Json) {
    return this.done('say', { seq: ++this.#seq, task, what });
  }

  assign(task: string, text = 'Do it.') {
    return this.say(task, { type: 'assigned', project: 'Rocket', title: `About ${task}`, text });
  }

  async key(): Promise<string> {
    return (await this.done('key')).key;
  }

  async code(): Promise<string> {
    return (await this.done('code')).code;
  }

  /** The next thing that it said, for the computer. */
  async said(): Promise<Json> {
    return this.socket.pick('assistant_said');
  }
}

let people = 5000;
/** A computer that is on, with one assistant that has a key. */
export async function seated(relay: Relay, maker = 'claude') {
  const home = await household(relay, { id: ++people });
  const seat = await new Seat(relay, home.computerSocket).add(maker);
  return { ...home, seat };
}
