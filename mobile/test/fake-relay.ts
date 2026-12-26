// The relay as `docs/globe-connect.md` describes it, in memory and with one
// account, so that a test can cut it, slow it and make it lie. `relay/test`
// runs the app against the real one.

import type { Pipe, PipeEvents, SignedList } from '../src/connect/channel.ts';
import { createApprover } from '../src/connect/join.ts';
import { checkEntry, signEntry, type Change, type Entry } from '../src/connect/list.ts';
import { readDeviceAuthorization, ticketChallenge } from '../src/connect/relay-auth.ts';
import { decode } from '../src/connect/bytes.ts';
import type { RelayDeps } from '../src/connect/relay.ts';
import { computerEnd } from './connect-responder.ts';
import { fixedRandom, list as newList, type Member } from './connect-fixtures.ts';
import type { Json } from './support.ts';

export const RELAY = 'https://relay.example';
export const ACCOUNT = 'A'.repeat(43);

type End = {
  path: string;
  id: string | null;
  events: PipeEvents;
  closed: boolean;
  join: number;
  asked: Json | null;
  answeredBy: string | null;
};
export type Served = {
  who: Member;
  list: SignedList;
  /** The channels that got through the lists. */
  open: { say(message: Json): void; close(): void }[];
};

export function fakeRelay() {
  const list = newList();
  const ends = new Set<End>();
  const serving = new Map<string, { served: Served; text: (text: string, end: number) => void }>();
  let joins = 0;
  const relay = {
    /** The list as the relay has it. */
    list,
    /** The tickets that went through the browser, by their challenge. */
    signedIn: new Set<string>(),
    /** No request gets through. */
    down: false,
    /** What the relay says in place of its true answer to a device. */
    lie: null as string | null,
    /** Every request, as `ask` or `open` and its path. */
    log: [] as string[],
    /** How far the relay's clock is ahead of the phone's. */
    ahead: 0,
    /** Holds back the entries that come after this many. */
    holdsBack: Infinity,
    /** Too many devices have asked to join. */
    full: false,
    /** What it does with an entry of this phone in place of taking it. */
    instead: null as ((entry: Entry) => 'conflict' | 'silence') | null,
    /** What each device said about alerts, in order. `null` is a relay without them. */
    alerts: [] as Json[] | null,
    now: () => 0,
    deps(random = 'phone'): RelayDeps {
      return {
        address: RELAY,
        random: fixedRandom(random),
        pause: () => Promise.resolve(),
        open: (url, headers, events) => {
          const path = url.replace('wss://relay.example', '');
          relay.log.push(`open ${path}`);
          return connect(path, headers.authorization, events);
        },
        ask: async (url, headers) => {
          const path = url.replace(RELAY, '');
          relay.log.push(`ask ${path}`);
          if (relay.down) throw new Error('no network');
          return { code: check(path, headers.authorization).code, now: relay.now() + relay.ahead };
        },
      };
    },
    /** Ends every connection of the device, or of every one. */
    cut(id?: string) {
      for (const end of [...ends]) if (!id || end.id === id) close(end);
    },
    say(id: string, message: object) {
      for (const end of ends) if (end.id === id && isDevice(end)) tell(end, message);
    },
    connected: (id: string) => [...ends].some((end) => end.id === id && isDevice(end)),
    /** Another device of the account, which says and hears what a test wants. */
    device(who: Member) {
      const heard: Json[] = [];
      const events = {
        message: (data: string | Uint8Array) => void heard.push(JSON.parse(data as string)),
        close() {},
      };
      const end = attach('/v1/device?serves=0', who.device.id, events);
      hello(end);
      const approver = createApprover(
        { id: who.device.id, first: list.state.hashes[0]! },
        fixedRandom(`approver ${who.device.name}`),
      );
      return {
        heard,
        approver,
        send: (message: Json) => receive(end, JSON.stringify(message)),
        /** Reads what came for the approver. */
        look() {
          for (const message of heard.splice(0)) approver.receive(message);
          return approver.requests;
        },
        append: (change: Change) =>
          receive(
            end,
            JSON.stringify({
              type: 'append',
              id: 1,
              entry: signEntry(list.state, change, who.keys, 1_800_000_000_000),
            }),
          ),
      };
    },
    /** A computer that is connected and can be opened. */
    serve(
      who: Member,
      text: (message: Json, say: (message: Json) => void) => void = () => {},
      copy?: SignedList,
    ): Served {
      const served: Served = {
        who,
        list: copy ?? { entries: [...list.entries], state: list.state },
        open: [],
      };
      serving.set(who.device.id, {
        served,
        text: (data, at) => text(JSON.parse(data), served.open[at]!.say),
      });
      tellOnline();
      return served;
    },
    /** The computer is switched off. */
    unserve(who: Member) {
      serving.delete(who.device.id);
      for (const end of [...ends]) if (end.path === `/v1/open/${who.device.id}`) close(end);
      tellOnline();
    },
    /** Somebody deletes the account or starts it again. */
    wipe() {
      for (const end of [...ends]) {
        tell(end, { type: 'gone' });
        close(end);
      }
      list.reset();
    },
  };

  const isDevice = (end: End) => end.path.startsWith('/v1/device');
  const entries = () => list.entries.slice(0, relay.holdsBack);
  const online = () => [...serving.keys()];
  const tellOnline = () => {
    for (const end of ends) if (isDevice(end)) tell(end, { type: 'online', online: online() });
  };

  function check(path: string, authorization: string): { code: string; id: string | null } {
    const [, ticket] = authorization.split('Ticket ');
    if (path === '/v1/join') {
      if (relay.lie === 'not_invited') return { code: relay.lie, id: null };
      const known = ticket && relay.signedIn.has(ticketChallenge(decode(ticket, 32)!));
      return { code: known ? 'upgrade_required' : 'not_signed_in', id: null };
    }
    const signed = readDeviceAuthorization(authorization, 'relay.example', path);
    const id = signed?.id ?? null;
    if (relay.lie) return { code: relay.lie, id };
    const listed = list.entries.length > 0 && list.state.devices.some((one) => one.id === id);
    if (!signed || signed.account !== ACCOUNT || !listed) return { code: 'not_listed', id };
    if (Math.abs(signed.at - relay.now() - relay.ahead) > 600_000) return { code: 'clock', id };
    if (path.startsWith('/v1/open/') && !serving.has(path.slice('/v1/open/'.length))) {
      return { code: 'offline', id };
    }
    return { code: 'upgrade_required', id };
  }

  function attach(path: string, id: string | null, events: PipeEvents): End {
    const end = { path, id, events, closed: false, join: ++joins, asked: null, answeredBy: null };
    ends.add(end);
    return end;
  }

  function tell(end: End, message: object | string | Uint8Array) {
    const plain = typeof message === 'string' || message instanceof Uint8Array;
    const data = plain ? message : JSON.stringify(message);
    queueMicrotask(() => end.closed || end.events.message(data));
  }

  function close(end: End) {
    if (!ends.delete(end)) return;
    queueMicrotask(() => {
      if (end.closed) return;
      end.closed = true;
      end.events.close();
    });
  }

  function connect(path: string, authorization: string, events: PipeEvents): Pipe {
    const { code, id } = check(path, authorization);
    const end = attach(path, id, events);
    if (relay.down || code !== 'upgrade_required') close(end);
    else if (path.startsWith('/v1/open/')) return stream(end);
    else hello(end);
    return pipe(end, (data) => receive(end, data as string));
  }

  function pipe(end: End, take: (data: string | Uint8Array) => void): Pipe {
    return {
      send(data) {
        if (!ends.has(end)) throw new Error('closed');
        take(data);
      },
      /** React Native reports this close too, a little later. */
      close() {
        if (!ends.delete(end)) return;
        end.closed = true;
        queueMicrotask(() => end.events.close());
      },
    };
  }

  function stream(end: End): Pipe {
    const { served, text } = serving.get(end.path.slice('/v1/open/'.length))!;
    let at = -1;
    const computer = computerEnd({
      who: served.who,
      list: served.list,
      random: fixedRandom(`computer ${end.join}`),
      send: (bytes) => tell(end, bytes),
      text: (data) => text(data, at),
      opened() {
        at = served.open.length;
        served.open.push({
          say: (message) => computer.say(JSON.stringify(message)),
          close: () => close(end),
        });
        queueMicrotask(() => text('{"op":"opened"}', at));
      },
    });
    tell(end, 'open');
    return pipe(end, (data) => computer.receive(data as Uint8Array));
  }

  function hello(end: End) {
    if (end.path === '/v1/join') {
      return tell(end, { type: 'hello', account: ACCOUNT, who: 'octocat', entries: entries() });
    }
    tell(end, { type: 'list', entries: entries(), online: online() });
    for (const { asked } of ends) if (asked) tell(end, asked);
  }

  function append(end: End, { id, entry }: Json) {
    const instead = relay.instead?.(entry as Entry);
    if (instead === 'silence') return;
    if (instead) return tell(end, { type: 'error', id, code: instead, message: '' });
    const checked = checkEntry(list.entries.length > 0 ? list.state : null, entry);
    if (!checked.ok) return tell(end, { type: 'error', id, code: 'conflict', message: '' });
    const before = list.entries.length > 0 ? list.state.devices : [];
    list.put(entry as Entry);
    tell(end, { type: 'done', id });
    for (const other of ends) if (other !== end && isDevice(other)) tell(other, { type: 'entry', entry });
    const ids = list.state.devices.map((one) => one.id);
    for (const { id: gone } of before) if (!ids.includes(gone)) relay.cut(gone);
    for (const joiner of ends) {
      if (!joiner.asked || !ids.includes(joiner.asked.device.id)) continue;
      tell(joiner, { type: 'entries', entries: list.entries });
      ended(joiner);
    }
  }

  function ended(joiner: End) {
    joiner.asked = null;
    const message = { type: 'join_ended', join: joiner.join };
    for (const end of ends) if (isDevice(end)) tell(end, message);
  }

  function receive(end: End, data: string) {
    if (data === 'ping') return tell(end, 'pong');
    const message = JSON.parse(data) as Json;
    const joiner = [...ends].find((one) => one.join === message.join && one.asked);
    if (message.type === 'append') return append(end, message);
    if (message.type === 'alerts') {
      const { id, ...said } = message;
      if (!relay.alerts) return tell(end, { type: 'error', id, code: 'not_offered', message: '' });
      relay.alerts.push({ by: end.id, ...said });
      return tell(end, { type: 'done', id });
    }
    if (message.type === 'join' && relay.full) {
      tell(end, { type: 'error', code: 'too_many', message: '' });
      close(end);
    } else if (message.type === 'join') {
      end.asked = { ...message, join: end.join };
      end.answeredBy = null;
      for (const other of ends) if (isDevice(other)) tell(other, end.asked);
    } else if (message.type === 'reveal') {
      relay.say(end.answeredBy!, { ...message, join: end.join });
    } else if (message.type === 'answer' && joiner && !joiner.answeredBy) {
      joiner.answeredBy = end.id;
      tell(joiner, { ...message, join: undefined, by: end.id });
    } else if (message.type === 'refuse' && joiner) {
      tell(joiner, { type: 'refused' });
      ended(joiner);
    } else if (message.type === 'start_again' || message.type === 'delete_account') {
      tell(end, { type: 'done', id: message.id });
      for (const other of [...ends]) {
        if (other === end && message.type === 'start_again') continue;
        tell(other, { type: 'gone' });
        close(other);
      }
      list.reset();
    }
  }

  return relay;
}

export type FakeRelay = ReturnType<typeof fakeRelay>;
