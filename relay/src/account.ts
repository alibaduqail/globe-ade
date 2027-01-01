// One account: its device list, the devices that are connected, the ones that
// join and the streams between them. What a connection is lives in its tags and
// its attachment, so that nothing is lost when the object sleeps.

import { DurableObject } from 'cloudflare:workers';
import { decode, encode } from '../../mobile/src/connect/bytes.ts';
import { ROUNDS } from '../../mobile/src/connect/join.ts';
import {
  checkEntry,
  readDevice,
  type Device,
  type Entry,
  type Kind,
  type ListState,
} from '../../mobile/src/connect/list.ts';
import { readDeviceAuthorization } from '../../mobile/src/connect/relay-auth.ts';
import { offersAlerts, push, readSealed, readWanted, type Wanted } from './alerts.ts';
import { count, refusal, type Env } from './env.ts';
import { SeatError, Seats } from './seats.ts';

/** Set by the Worker alone, on a request that it makes itself. */
export const JOIN_HEADER = 'x-globe-session';
export type Session = { account: string; who: string; until: number };
/** The session of a ticket, and the `c` that names the ticket. */
export type Joins = Session & { c: string };

const CLOCK_MS = 10 * 60_000;
const ACCEPT_MS = 10_000;
const HOUR_MS = 3_600_000;
const DAY_MS = 86_400_000;
const MOST_JOINING = 3;
const MOST_ASKING = 20;
const MOST_ASKING_PER_TICKET = 5;
const MOST_STREAMS = 8;
const STREAM_BYTES = 65_535;
const MESSAGE_CHARS = 8192;
/**
 * What only a computer sends: an alert, sealed for each of 32 phones, and a text
 * of 16 KB for an assistant, which JSON can spell six times as long.
 */
const COMPUTER_CHARS = 128 * 1024;
const HOUR_ALERTS = 200;
const DAY_ALERTS = 500;
// What one connection has used is written down this often, not for each message.
const NOTE_MESSAGES = 500;
const NOTE_BYTES = 8 * 1024 * 1024;
/** When to try again to end an assistant that could not be reached. */
const END_AGAIN_MS = 10_000;

type Spent = { day: number; bytes: number; messages: number };
/** The alerts that Apple was asked to take, one for each phone. */
type Alerted = { hour: number; inHour: number; day: number; inDay: number };
type Role =
  | { role: 'device'; account: string; id: string; kind: Kind; serves: boolean; since: number }
  | {
      role: 'join';
      join: number;
      /** The `c` of its ticket. */
      c: string;
      /** When the ticket ends. */
      until: number;
      round: number;
      asked?: { device: Device; commit: string };
      answeredBy?: string;
      /** It is on the list now. */
      done?: true;
    }
  | { role: 'opener'; stream: string; from: string; to: string; until: number; open: boolean }
  | { role: 'accepter'; stream: string; from: string; to: string };
/** `out` marks a connection that has ended, `spent` what is not written down yet. */
type Attached = Role & { spent?: Spent; out?: true };
type Of<R extends Role['role']> = Extract<Attached, { role: R }>;
type Message = Record<string, unknown>;

const today = () => Math.floor(Date.now() / DAY_MS);

function add(total: Spent, part: Spent | undefined) {
  if (part?.day !== total.day) return;
  total.bytes += part.bytes;
  total.messages += part.messages;
}

/** A close code that may be sent, for one that may only be received. */
function sendable(code: number): number {
  if (code === 1005) return 1000;
  if (code === 1006) return 1001;
  return code === 1015 ? 1011 : code;
}

function say(socket: WebSocket, message: object | string) {
  try {
    socket.send(typeof message === 'string' ? message : JSON.stringify(message));
  } catch {
    // It is closing. Its close is on the way.
  }
}

export class Account extends DurableObject<Env> {
  /** Today's use: what is written down and what the connections still hold. */
  #used: Spent | null = null;
  /** The `c` of tickets that were refused, for a request that was on its way. */
  #refused = new Set<string>();
  readonly #seats: Seats;

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    this.#seats = new Seats(ctx.storage.kv, env, (device) => this.#live(`id:${device}`)[0]?.[0]);
    ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair('ping', 'pong'));
  }

  async fetch(request: Request): Promise<Response> {
    const session = request.headers.get(JOIN_HEADER);
    if (session !== null) return this.#join(request, JSON.parse(decodeURIComponent(session)));

    const url = new URL(request.url);
    const header = request.headers.get('authorization');
    const signed = readDeviceAuthorization(header, url.host, url.pathname + url.search);
    const device = signed && this.#state()?.devices.find((one) => one.id === signed.id);
    if (!signed || !device) return refusal(401, 'not_listed', 'This device is not on the list.');
    if (Math.abs(Date.now() - signed.at) > CLOCK_MS) {
      return refusal(401, 'clock', 'The clock of this device is wrong.', { now: Date.now() });
    }
    this.#sweep();
    const [, , route, target = ''] = url.pathname.split('/');
    if (route === 'open') return this.#open(request, device, target);
    if (route === 'accept') return this.#acceptStream(request, device, target);
    return this.#connect(request, signed.account, device, url.searchParams.get('serves') === '1');
  }

  // The list.

  #state(): ListState | null {
    return this.ctx.storage.kv.get<ListState>('state') ?? null;
  }

  #entries(): Entry[] {
    const hashes = this.#state()?.hashes ?? [];
    return hashes.map((_, n) => this.ctx.storage.kv.get<Entry>(`entry:${n}`)!);
  }

  /** Adds an entry that passes every rule, and does what it means. */
  #append(socket: WebSocket, id: unknown, entry: unknown): boolean {
    const before = this.#state();
    const checked = checkEntry(before, entry);
    if (!checked.ok) {
      // It was made for a shorter list: somebody else was first.
      const late = checked.problem === 'wrong_number' || checked.problem === 'wrong_prev';
      this.#fail(socket, id, late ? 'conflict' : checked.problem, 'The entry was not added.');
      return false;
    }
    const { body, sig } = entry as Entry;
    const { state } = checked;
    this.ctx.storage.kv.put(`entry:${state.hashes.length - 1}`, { body, sig });
    this.ctx.storage.kv.put('state', state);
    say(socket, { type: 'done', id });
    this.#tellDevices({ type: 'entry', entry: { body, sig } }, socket);

    const had = before?.devices ?? [];
    for (const { id: gone } of had.filter((old) => !state.devices.some((d) => d.id === old.id))) {
      this.#want(gone, null);
      for (const tag of [`id:${gone}`, `of:${gone}`, `to:${gone}`]) {
        for (const [other] of this.#live(tag)) this.#close(other, 4401, 'removed');
      }
      this.#endSeats((seat) => seat.device === gone);
    }
    for (const { id: added } of state.devices.filter((d) => !had.some((old) => old.id === d.id))) {
      for (const [joiner, at] of this.#joining()) {
        if (at.asked?.device.id !== added) continue;
        say(joiner, { type: 'entries', entries: this.#entries() });
        this.#update(joiner, { done: true });
        this.#tellDevices({ type: 'join_ended', join: at.join });
      }
    }
    return true;
  }

  /** Forgets the list, and ends every connection but `keep`. */
  async #wipe(keep?: WebSocket) {
    for (const [socket, at] of this.#live()) {
      if (socket === keep) continue;
      if (at.role === 'device' || at.role === 'join') say(socket, { type: 'gone' });
      this.#retire(socket, 4401, 'gone');
    }
    for (const { id } of this.#state()?.devices ?? []) this.ctx.storage.kv.delete(`alerts:${id}`);
    const length = this.#state()?.hashes.length ?? 0;
    for (let n = 0; n < length; n++) this.ctx.storage.kv.delete(`entry:${n}`);
    this.ctx.storage.kv.delete('state');
    this.ctx.storage.kv.delete('asks');
    this.#seats.drop(() => true);
    await this.#seats.end();
    await this.#schedule();
  }

  // Cloud assistants.

  /** An assistant has something new for the computer that added it. */
  async assistantNews(device: string) {
    await this.#seats.tell(device);
  }

  /** Ends the assistants of a device. If one can't be reached, the alarm goes on. */
  #endSeats(gone: Parameters<Seats['drop']>[0]) {
    this.#seats.drop(gone);
    this.ctx.waitUntil(this.#seats.end().then((all) => (all ? undefined : this.#schedule())));
  }

  async #assistant(socket: WebSocket, at: Of<'device'>, message: Message): Promise<boolean> {
    const { id } = message;
    if (at.kind === 'phone') {
      return this.#fail(socket, id, 'not_allowed', 'Only a computer has cloud assistants.');
    }
    try {
      say(socket, { type: 'done', id, ...(await this.#seats.take(at.account, at.id, message)) });
      return true;
    } catch (error) {
      if (error instanceof SeatError) return this.#fail(socket, id, error.code, error.message);
      return this.#fail(socket, id, 'failed', 'The relay could not do that. Try again.');
    } finally {
      if (this.#seats.ending().length > 0) await this.#schedule();
    }
  }

  // Alerts.

  #wanted(id: string): Wanted | undefined {
    return this.ctx.storage.kv.get<Wanted>(`alerts:${id}`);
  }

  /** Keeps what a phone wants, or forgets it, and tells the computers. */
  #want(id: string, wanted: Wanted | null) {
    const was = this.#wanted(id);
    if (wanted) this.ctx.storage.kv.put(`alerts:${id}`, wanted);
    else this.ctx.storage.kv.delete(`alerts:${id}`);
    const shown = (one?: Wanted | null) => one && [one.level, one.key, one.sig].join();
    if (shown(was) === shown(wanted)) return;
    for (const [socket, at] of this.#devices()) if (at.kind !== 'phone') this.#tellWanted(socket);
  }

  /** Says which phones want alerts. Their address at Apple stays here. */
  #tellWanted(socket: WebSocket) {
    const phones = (this.#state()?.devices ?? []).flatMap(({ id }) => {
      const wanted = this.#wanted(id);
      return wanted ? [{ id, key: wanted.key, sig: wanted.sig, level: wanted.level }] : [];
    });
    say(socket, { type: 'alerts', phones });
  }

  /** Counts alerts. `false` if they are more than the hour or the day allows. */
  #mayAlert(count: number): boolean {
    const [hour, day] = [Math.floor(Date.now() / HOUR_MS), today()];
    const had = this.ctx.storage.kv.get<Alerted>('alerted');
    const inHour = (had?.hour === hour ? had.inHour : 0) + count;
    const inDay = (had?.day === day ? had.inDay : 0) + count;
    if (inHour > HOUR_ALERTS || inDay > DAY_ALERTS) return false;
    if (count > 0) this.ctx.storage.kv.put<Alerted>('alerted', { hour, inHour, day, inDay });
    return true;
  }

  /** Passes an alert to every phone in it that still wants it. */
  async #alert(socket: WebSocket, id: unknown, message: Message): Promise<boolean> {
    const { needed } = message;
    const to = readSealed(message.to);
    if (typeof needed !== 'boolean' || !to) return this.#fail(socket, id, 'invalid', 'Not an alert.');
    if (!offersAlerts(this.env)) {
      return this.#fail(socket, id, 'not_offered', 'This relay sends no alerts.');
    }
    const going = to.flatMap(({ id, sealed }) => {
      const wanted = this.#wanted(id);
      return wanted && (needed || wanted.level === 'all') ? [{ id, wanted, sealed }] : [];
    });
    if (!this.#mayAlert(going.length)) {
      return this.#fail(socket, id, 'limit', 'This account has sent too many alerts.');
    }
    const results = await Promise.all(
      going.map(async (one) => ({
        ...one,
        came: await push(this.env, one.wanted, needed, one.sealed),
      })),
    );
    for (const { id, wanted, came } of results) {
      // The phone may have given another address meanwhile.
      if (came === 'dead' && this.#wanted(id)?.token === wanted.token) this.#want(id, null);
    }
    if (results.some(({ came }) => came === 'failed')) {
      return this.#fail(socket, id, 'failed', 'Apple did not take the alert.');
    }
    say(socket, { type: 'done', id });
    return true;
  }

  // Connections.

  /** The connections with `tag` that have not ended. */
  #live(tag?: string): [WebSocket, Attached][] {
    return this.ctx.getWebSockets(tag).flatMap((socket): [WebSocket, Attached][] => {
      const at = socket.deserializeAttachment() as Attached;
      return socket.readyState === WebSocket.READY_STATE_OPEN && !at.out ? [[socket, at]] : [];
    });
  }

  #devices(): [WebSocket, Of<'device'>][] {
    return this.#live('device') as [WebSocket, Of<'device'>][];
  }

  #joining(): [WebSocket, Of<'join'>][] {
    return (this.#live('join') as [WebSocket, Of<'join'>][]).filter(([, at]) => !at.done);
  }

  #update(socket: WebSocket, changes: Partial<Attached> | Record<string, unknown>) {
    socket.serializeAttachment({ ...socket.deserializeAttachment(), ...changes });
  }

  #accept(role: Role, tags: string[]): { socket: WebSocket; response: Response } {
    const { 0: client, 1: socket } = new WebSocketPair();
    this.ctx.acceptWebSocket(socket, tags);
    socket.serializeAttachment(role);
    return { socket, response: new Response(null, { status: 101, webSocket: client }) };
  }

  /** Ends a connection from this side, without what follows from its going. */
  #retire(socket: WebSocket, code: number, reason: string) {
    const at = socket.deserializeAttachment() as Attached;
    this.#note(at.spent);
    socket.serializeAttachment({ ...at, spent: undefined, out: true });
    try {
      socket.close(code, reason);
    } catch {
      // It is closed already.
    }
  }

  /** Ends a connection, and tells whoever that concerns. */
  #close(socket: WebSocket, code: number, reason: string) {
    const at = socket.deserializeAttachment() as Attached;
    if (at.out) return;
    this.#retire(socket, code, reason);
    if (at.role === 'device') {
      if (at.serves) this.#tellOnline();
    } else if (at.role === 'join') {
      if (at.asked && !at.done) this.#tellDevices({ type: 'join_ended', join: at.join });
    } else {
      // The other end of the stream goes the same way.
      for (const [other] of this.#live(`stream:${at.stream}`)) this.#close(other, code, reason);
    }
  }

  /** Closes the devices that went silent and the joiners whose ticket ended. */
  #sweep() {
    const now = Date.now();
    const gone = Number(this.env.GONE_SECONDS ?? 90) * 1000;
    for (const [socket, at] of this.#devices()) {
      const pinged = this.ctx.getWebSocketAutoResponseTimestamp(socket)?.getTime() ?? 0;
      if (now - Math.max(pinged, at.since) > gone) this.#close(socket, 4408, 'gone');
    }
    for (const [socket, at] of this.#joining()) {
      if (at.until <= now) this.#close(socket, 4401, 'ticket ended');
    }
  }

  #online(): string[] {
    return this.#devices().flatMap(([, at]) => (at.serves ? [at.id] : []));
  }

  #tellOnline(except?: WebSocket) {
    this.#tellDevices({ type: 'online', online: this.#online() }, except);
  }

  #tellDevices(message: object, except?: WebSocket) {
    for (const [socket] of this.#devices()) if (socket !== except) say(socket, message);
  }

  /** The request to join, for every phone and computer. */
  #asking(at: Of<'join'>) {
    return { type: 'join', join: at.join, round: at.round, ...at.asked };
  }

  async #join(request: Request, { account, who, until, c }: Joins): Promise<Response> {
    if (until <= Date.now() || this.#refused.has(c)) return refusal(401, 'not_signed_in', 'This sign-in has ended.');
    this.#sweep();
    if (request.headers.get('upgrade') !== 'websocket') return upgradeNeeded();
    for (const [old, at] of this.#live('join') as [WebSocket, Of<'join'>][]) {
      if (at.c === c) this.#close(old, 4409, 'replaced');
    }
    if (this.#joining().length >= MOST_JOINING) {
      return refusal(429, 'too_many', 'Too many devices are joining. Try again soon.');
    }
    const join = crypto.getRandomValues(new Uint32Array(1))[0]!;
    const { socket, response } = this.#accept(
      { role: 'join', join, c, until, round: 0 },
      ['join', `join:${join}`],
    );
    say(socket, { type: 'hello', account, who, entries: this.#entries() });
    return response;
  }

  #connect(request: Request, account: string, device: Device, serves: boolean): Response {
    if (request.headers.get('upgrade') !== 'websocket') return upgradeNeeded();
    const before = this.#online().join();
    // A newer connection replaces the older.
    for (const [old] of this.#live(`id:${device.id}`)) this.#retire(old, 4409, 'replaced');
    const { id, kind } = device;
    const { socket, response } = this.#accept(
      { role: 'device', account, id, kind, serves, since: Date.now() },
      ['device', `id:${id}`],
    );
    say(socket, { type: 'list', entries: this.#entries(), online: this.#online() });
    if (kind !== 'phone') {
      this.#tellWanted(socket);
      this.ctx.waitUntil(this.#seats.tell(id).catch(() => {}));
    }
    if (kind !== 'server') {
      for (const [, at] of this.#joining()) if (at.asked) say(socket, this.#asking(at));
    }
    if (this.#online().join() !== before) this.#tellOnline(socket);
    return response;
  }

  async #open(request: Request, device: Device, to: string): Promise<Response> {
    if (device.kind === 'server') return refusal(403, 'not_allowed', 'A server opens nothing.');
    const target = this.#devices().find(([, at]) => at.id === to && at.serves);
    if (!target) return refusal(404, 'offline', 'That device is not connected.');
    const open = this.#live(`to:${to}`).filter(([, at]) => at.role === 'opener').length;
    if (open >= MOST_STREAMS) return refusal(429, 'too_many', 'That device has too many open.');
    if (this.#over()) return refusal(429, 'too_many', 'The limit for today is used up.');
    if (request.headers.get('upgrade') !== 'websocket') return upgradeNeeded();

    const stream = encode(crypto.getRandomValues(new Uint8Array(16)));
    const from = device.id;
    const until = Date.now() + ACCEPT_MS;
    const { response } = this.#accept(
      { role: 'opener', stream, from, to, until, open: false },
      ['stream', `stream:${stream}`, `of:${from}`, `to:${to}`],
    );
    await this.#schedule();
    say(target[0], { type: 'stream', stream, from });
    return response;
  }

  #acceptStream(request: Request, device: Device, stream: string): Response {
    const [opener, at] =
      (this.#live(`stream:${stream}`) as [WebSocket, Of<'opener'>][]).find(
        ([, at]) => at.role === 'opener',
      ) ?? [];
    if (!opener || !at || at.open || at.to !== device.id || at.until <= Date.now()) {
      return refusal(404, 'offline', 'That stream is not waiting.');
    }
    if (request.headers.get('upgrade') !== 'websocket') return upgradeNeeded();
    const { from, to } = at;
    const { response } = this.#accept(
      { role: 'accepter', stream, from, to },
      ['stream', `stream:${stream}`, `of:${from}`, `to:${to}`],
    );
    this.#update(opener, { open: true });
    say(opener, 'open');
    return response;
  }

  // Messages.

  async webSocketMessage(socket: WebSocket, data: string | ArrayBuffer) {
    const at = socket.deserializeAttachment() as Attached;
    if (at.out) return;
    if (at.role === 'opener' || at.role === 'accepter') return this.#forward(socket, at, data);
    if (typeof data !== 'string') return this.#close(socket, 1003, 'text only');
    const most = at.role === 'device' && at.kind !== 'phone' ? COMPUTER_CHARS : MESSAGE_CHARS;
    if (data.length > most) return this.#close(socket, 1009, 'too long');
    let message: Message | null = null;
    try {
      message = JSON.parse(data);
    } catch {
      // Refused below.
    }
    if (typeof message !== 'object' || message === null) {
      return this.#close(socket, 1007, 'not a message');
    }
    const within = this.#charge(socket, data.length);
    // A saved approval must be able to go through before a removal.
    const spared = ['append', 'delete_account', 'assistant_remove'].includes(String(message.type));
    if (!within && !spared) return this.#close(socket, 4429, 'too_many');
    const done =
      at.role === 'device'
        ? await this.#fromDevice(socket, at, message)
        : await this.#fromJoiner(socket, at, message);
    if (!within && !done) this.#close(socket, 4429, 'too_many');
  }

  /** `false` if the message was refused. */
  async #fromDevice(socket: WebSocket, at: Of<'device'>, message: Message): Promise<boolean> {
    const { type, id } = message;
    if (type === 'append') return this.#append(socket, id, message.entry);
    if (type === 'alert' && at.kind !== 'phone') return this.#alert(socket, id, message);
    if (typeof type === 'string' && type.startsWith('assistant_')) {
      return this.#assistant(socket, at, message);
    }
    if (type === 'alerts' && at.kind === 'phone') {
      const wanted = readWanted(message);
      if (!wanted) return this.#fail(socket, id, 'invalid', 'Not a wish for alerts.');
      if (wanted !== 'off' && !offersAlerts(this.env)) {
        return this.#fail(socket, id, 'not_offered', 'This relay sends no alerts.');
      }
      this.#want(at.id, wanted === 'off' ? null : wanted);
      say(socket, { type: 'done', id });
      return true;
    }
    if (type !== 'answer' && type !== 'refuse' && type !== 'delete_account') {
      return this.#fail(socket, id, 'invalid', 'No such message.');
    }
    if (at.kind === 'server') {
      return this.#fail(socket, id, 'not_allowed', 'A server can approve and delete nothing.');
    }
    if (type === 'delete_account') {
      say(socket, { type: 'done', id });
      await this.#wipe();
      return true;
    }
    const joiner = this.#joining().find(([, other]) => other.join === message.join);
    if (!joiner) return true;
    const [other, asked] = joiner;
    if (type === 'refuse') {
      // It would ask again at once. So its ticket ends, and the person behind it
      // has to go through the browser again.
      const { c } = asked;
      this.#refused.add(c);
      for (const [one, its] of this.#joining()) {
        if (its.c !== c) continue;
        say(one, { type: 'refused' });
        this.#close(one, 1000, 'refused');
      }
      await this.env.SIGN_IN.getByName(c).end();
      return true;
    }
    const { round, nonce, first } = message;
    if (!decode(nonce, 32) || !decode(first, 32)) {
      return this.#fail(socket, id, 'invalid', 'Not an answer.');
    }
    // The first answer to a round is the only one that goes on.
    if (!asked.asked || asked.round !== round || asked.answeredBy) return true;
    this.#update(other, { answeredBy: at.id });
    say(other, { type: 'answer', round, nonce, first, by: at.id });
    return true;
  }

  async #fromJoiner(socket: WebSocket, at: Of<'join'>, message: Message): Promise<boolean> {
    const { type, id, round } = message;
    if (at.until <= Date.now()) {
      this.#close(socket, 4401, 'ticket ended');
      return false;
    }
    if (type === 'join') {
      const device = readDevice(message.device);
      const { commit } = message;
      const later = Number.isInteger(round) && (round as number) > at.round;
      // One connection is one device, however many rounds it takes.
      const same =
        device.ok && (!at.asked || JSON.stringify(at.asked.device) === JSON.stringify(device.value));
      if (!device.ok || !same || at.done || !later || (round as number) > ROUNDS) {
        return this.#fail(socket, id, 'invalid', 'Not a request to join.');
      }
      if (!decode(commit, 32)) return this.#fail(socket, id, 'invalid', 'Not a request to join.');
      const list = this.#state();
      if (list?.ids.includes(device.value.id) || list?.channels.includes(device.value.channel)) {
        return this.#fail(socket, id, 'used_key', 'Those keys were on the list before.');
      }
      if (!at.asked && !this.#mayAsk(at.c)) {
        this.#fail(socket, id, 'too_many', 'Too many requests to join. Try again later.');
        this.#close(socket, 4429, 'too_many');
        return false;
      }
      const asked = { device: device.value, commit: commit as string };
      this.#update(socket, { round, asked, answeredBy: undefined });
      const request = this.#asking({ ...at, round: round as number, asked });
      for (const [other, to] of this.#devices()) if (to.kind !== 'server') say(other, request);
      return true;
    }
    if (type === 'reveal') {
      const { nonce } = message;
      if (round !== at.round || !at.answeredBy || !decode(nonce, 32)) return true;
      for (const [other] of this.#live(`id:${at.answeredBy}`)) {
        say(other, { type: 'reveal', join: at.join, round, nonce });
      }
      return true;
    }
    if (type === 'append') {
      // A device that joins may only start an empty list.
      if (this.#state()) return this.#fail(socket, id, 'conflict', 'The list has begun.');
      return this.#append(socket, id, message.entry);
    }
    if (type === 'start_again') {
      await this.#wipe(socket);
      this.#update(socket, { asked: undefined, answeredBy: undefined, done: undefined });
      say(socket, { type: 'done', id });
      return true;
    }
    return this.#fail(socket, id, 'invalid', 'No such message.');
  }

  /** Counts a request to join. `false` if there were too many in the last hour. */
  #mayAsk(c: string): boolean {
    const now = Date.now();
    const asks = this.ctx.storage.kv.get<{ at: number; c: string }[]>('asks') ?? [];
    const recent = asks.filter((ask) => ask.at > now - HOUR_MS);
    if (recent.length >= MOST_ASKING) return false;
    const mine = recent.filter((ask) => ask.c === c);
    if (mine.length >= MOST_ASKING_PER_TICKET) return false;
    this.ctx.storage.kv.put('asks', [...recent, { at: now, c }]);
    return true;
  }

  #fail(socket: WebSocket, id: unknown, code: string, message: string): false {
    say(socket, { type: 'error', id: Number.isSafeInteger(id) ? id : undefined, code, message });
    return false;
  }

  /** A piece of a stream, passed on as it is. */
  #forward(socket: WebSocket, at: Of<'opener' | 'accepter'>, data: string | ArrayBuffer) {
    if (typeof data === 'string') return this.#close(socket, 1003, 'binary only');
    if (data.byteLength > STREAM_BYTES) return this.#close(socket, 1009, 'too long');
    if (!this.#charge(socket, data.byteLength)) return this.#close(socket, 4429, 'too_many');
    const other = this.#live(`stream:${at.stream}`).find(([one]) => one !== socket);
    // Nothing is held for an end that has not come.
    if (!other) return this.#close(socket, 1002, 'not open');
    try {
      other[0].send(data);
    } catch {
      this.#close(socket, 1011, 'lost');
    }
  }

  async webSocketClose(socket: WebSocket, code: number, reason: string) {
    this.#close(socket, sendable(code), reason);
  }

  async webSocketError(socket: WebSocket) {
    this.#close(socket, 1011, 'lost');
  }

  // What a day may use.

  #spent(): Spent {
    const day = today();
    if (this.#used?.day !== day) {
      const used = { day, bytes: 0, messages: 0 };
      add(used, this.ctx.storage.kv.get<Spent>('day'));
      for (const socket of this.ctx.getWebSockets()) {
        add(used, (socket.deserializeAttachment() as Attached).spent);
      }
      this.#used = used;
    }
    return this.#used;
  }

  #limits() {
    return {
      bytes: count(this.env.DAY_BYTES, 2 * 1024 ** 3),
      messages: count(this.env.DAY_MESSAGES, 1_000_000),
    };
  }

  #over(): boolean {
    const used = this.#spent();
    const most = this.#limits();
    return used.bytes >= most.bytes || used.messages >= most.messages;
  }

  /** Counts a message that came in. `false` if it is more than the day allows. */
  #charge(socket: WebSocket, bytes: number): boolean {
    const used = this.#spent();
    const most = this.#limits();
    if (used.bytes + bytes > most.bytes || used.messages + 1 > most.messages) return false;
    used.bytes += bytes;
    used.messages += 1;
    const held = (socket.deserializeAttachment() as Attached).spent;
    const spent = held?.day === used.day ? held : { day: used.day, bytes: 0, messages: 0 };
    spent.bytes += bytes;
    spent.messages += 1;
    const full = spent.messages >= NOTE_MESSAGES || spent.bytes >= NOTE_BYTES;
    if (full) this.#note(spent);
    this.#update(socket, { spent: full ? undefined : spent });
    return true;
  }

  /** Writes down what a connection has used. */
  #note(spent: Spent | undefined) {
    if (spent?.day !== today()) return;
    const noted = { day: spent.day, bytes: 0, messages: 0 };
    add(noted, this.ctx.storage.kv.get<Spent>('day'));
    add(noted, spent);
    this.ctx.storage.kv.put('day', noted);
  }

  // The one alarm: streams that nobody accepted, assistants that could not be
  // ended, and the last of a deleted account, which is the count of the day.

  async #schedule() {
    const times = this.#live('stream').flatMap(([, at]) =>
      at.role === 'opener' && !at.open ? [at.until] : [],
    );
    const listed = this.#state() !== null;
    const noted = this.ctx.storage.kv.get<Spent>('day');
    if (!listed && noted) times.push((noted.day + 1) * DAY_MS);
    if (this.#seats.ending().length > 0) times.push(Date.now() + END_AGAIN_MS);
    if (times.length > 0) await this.ctx.storage.setAlarm(Math.min(...times));
    else if (!listed && this.#live().length === 0) await this.ctx.storage.deleteAll();
  }

  async alarm() {
    for (const [socket, at] of this.#live('stream')) {
      if (at.role === 'opener' && !at.open && at.until <= Date.now()) {
        this.#close(socket, 4404, 'not accepted');
      }
    }
    const noted = this.ctx.storage.kv.get<Spent>('day');
    if (!this.#state() && noted && noted.day < today()) this.ctx.storage.kv.delete('day');
    await this.#seats.end();
    await this.#schedule();
  }
}

/** The request is in order, and only has to come as a WebSocket. */
function upgradeNeeded(): Response {
  return refusal(426, 'upgrade_required', 'Connect with a WebSocket.');
}
