// Getting this phone onto the list: "Signing in" and "Joining" in
// `docs/globe-connect.md`, over one connection to the relay that is made again
// as often as it takes. The rules about codes are in `join.ts`.

import { createLink, type LinkDeps, type Refusal } from '../link.ts';
import { decode } from './bytes.ts';
import type { Pipe } from './channel.ts';
import { createJoiner, showCode, type JoinProgress } from './join.ts';
import {
  LIMITS,
  checkEntry,
  isName,
  signEntry,
  type Body,
  type Checked,
  type Device,
  type Entry,
  type Keys,
  type ListState,
} from './list.ts';
import { NOT_INVITED, RELAY_TIMINGS, readMessage, type Relay } from './relay.ts';
import { ticketChallenge } from './relay-auth.ts';

/** A ticket ends this long after the sign-in starts, and so does the waiting. */
const TICKET_MS = 15 * 60_000;
/** How often the phone looks whether the person has signed in. */
const LOOK_EVERY = 2_000;

export type JoiningSaved = {
  step: 'joining';
  ticket: string;
  since: number;
  keys: Keys;
  name: string;
  progress: JoinProgress | null;
};

export type JoiningState =
  /** Open `url` in the browser. `signedIn` once the relay knows who it is. */
  | { step: 'signing_in'; url: string; signedIn: boolean }
  /**
   * Open Globe on one of `approvers` and look at the request there. Without
   * any, only starting again helps.
   */
  | { step: 'waiting'; who: string; approvers: string[] }
  /** Does `by` show `code` too? `approved` if it was approved there already. */
  | { step: 'compare'; who: string; round: number; code: string; by: string; approved: boolean }
  /** The person confirmed the code here. The other device has to approve. */
  | { step: 'confirmed'; who: string };

export type Joined = { account: string; who: string; entries: Entry[]; list: ListState };

const refusal = (code: string, message: string): Refusal => ({ code, message });
const ELSEWHERE = 'If you approved it there, remove this phone on the other device.';

/** `answered`: another device may have approved this phone by now. */
function whyNot(code: string, answered: boolean): Refusal {
  switch (code) {
    case 'expired':
      return refusal(code, `The sign-in took too long. Start again.${answered ? ` ${ELSEWHERE}` : ''}`);
    case 'codes_differ':
      return refusal(code, `The codes were not the same, so this phone did not join. ${ELSEWHERE}`);
    case 'refused':
      return refusal(code, 'The other device refused this phone. Sign in again to ask once more.');
    case 'too_many':
      return refusal(code, 'Too many requests to join. Try again later.');
    case 'not_approved':
      return refusal(code, `This phone was not added the way you saw it. Start again. ${ELSEWHERE}`);
    case 'newer':
      return { ...refusal(code, 'Update the Globe app on your phone.'), update: 'app' };
    case 'not_invited':
      return NOT_INVITED;
    case 'too_many_entries':
    case 'too_many_devices':
      return refusal(code, 'This account has no room for another device.');
    default:
      return refusal(code, `This phone could not join. Start again. ${ELSEWHERE}`);
  }
}

/** Every entry in turn, with a pause after each, because each takes a phone a while. */
export async function checkSlowly(entries: unknown[], pause: () => Promise<void>): Promise<Checked> {
  let checked: Checked = { ok: false, problem: 'malformed' };
  if (entries.length > LIMITS.entries) return { ok: false, problem: 'too_many_entries' };
  let state: ListState | null = null;
  for (const entry of entries) {
    checked = checkEntry(state, entry);
    if (!checked.ok) return checked;
    state = checked.state;
    await pause();
  }
  return checked;
}

/** The names on a list that nobody has checked yet, for showing. */
function namesOf(entries: unknown[]): Map<string, Device> {
  const devices = new Map<string, Device>();
  for (const entry of entries) {
    try {
      const { add, remove } = JSON.parse((entry as Entry).body) as Body;
      if (add && isName(add.name)) devices.set(add.id, add);
      for (const id of remove ?? []) devices.delete(id);
    } catch {
      // The check comes before the list is used.
    }
  }
  return devices;
}

export function createJoining(
  deps: LinkDeps,
  relay: Relay,
  saved: JoiningSaved,
  on: {
    changed(): void;
    save(saved: JoiningSaved): void;
    joined(joined: Joined): void;
    failed(why: Refusal): void;
  },
) {
  const { keys } = saved;
  const device: Device = { id: keys.id, channel: keys.channel, kind: 'phone', name: saved.name };
  const ticket = decode(saved.ticket, 32)!;
  const headers = { authorization: `Ticket ${saved.ticket}` };
  const joiner = createJoiner(device, relay.random, saved.progress ?? undefined);
  let pipe: Pipe | null = null;
  let answered: (() => void) | null = null;
  let hello: { account: string; who: string; names: Map<string, Device>; begun: boolean } | null =
    null;
  let signedIn = false;
  let over = false;
  /** The entry that starts a list, while the relay has not taken it. */
  let first: { entry: Entry; list: ListState } | null = null;

  const link = createLink<string | Uint8Array>(deps, {
    timings: RELAY_TIMINGS,
    steady: () => (hello ? null : LOOK_EVERY),
    open(events) {
      let closed = false;
      let opened: Pipe | null = null;
      void relay.ask('/v1/join', headers).then((code) => {
        if (closed || over) return;
        if (code === 'upgrade_required') {
          if (!signedIn) {
            signedIn = true;
            on.changed();
          }
          opened = relay.open('/v1/join', headers, events);
          pipe = opened;
          return;
        }
        if (code === 'not_invited') return fail(code);
        // Until the person is through in the browser, the relay says this too.
        const late = deps.clock.now() - saved.since > TICKET_MS;
        if (code === 'not_signed_in' && (signedIn || late)) return fail('expired');
        events.close();
      });
      return {
        close() {
          closed = true;
          opened?.close();
        },
      };
    },
    message: receive,
    ping(done) {
      answered = done;
      send('ping');
    },
    ended() {
      pipe = null;
      answered = null;
      first = null;
      return () => {};
    },
    state: () => on.changed(),
  });

  function send(message: object | string) {
    try {
      pipe?.send(typeof message === 'string' ? message : JSON.stringify(message));
    } catch {
      link.lose();
    }
  }

  function stop() {
    over = true;
    link.disconnect();
  }

  function fail(code: string) {
    if (over) return;
    stop();
    on.failed(whyNot(code, joiner.progress.rounds.length > 0));
  }

  function finish(entries: Entry[], list: ListState) {
    if (over || !hello) return;
    const { account, who } = hello;
    stop();
    on.joined({ account, who, entries, list });
  }

  /** Does what the codes have come to, and keeps it. */
  function settle() {
    const status = joiner.status;
    if (status.step === 'failed') return fail(status.reason);
    if (status.step === 'joined') return finish(status.entries, status.list);
    saved = { ...saved, progress: joiner.progress };
    on.save(saved);
    on.changed();
  }

  function begin() {
    // The same time makes it the same entry, however often it has to be sent.
    const entry = signEntry(null, { add: device }, keys, saved.since);
    const checked = checkEntry(null, entry);
    if (!checked.ok) return fail(checked.problem);
    first = { entry, list: checked.state };
    send({ type: 'append', id: 1, entry });
  }

  /** The whole list, with this phone on it. */
  async function listed(entries: unknown[]) {
    const checked = await checkSlowly(entries, relay.pause);
    if (over) return;
    if (checked.ok) {
      // From here on the names are what was signed, and not the relay's word.
      if (hello) hello.names = new Map(checked.state.devices.map((one) => [one.id, one]));
      const { by } = JSON.parse((entries[0] as Entry).body) as Body;
      const isListed = checked.state.devices.some((one) => one.id === device.id);
      // It started this list itself, and stopped before it could write that down.
      if (by === device.id && isListed) return finish(entries as Entry[], checked.state);
    }
    joiner.receive({ type: 'entries', entries }, checked);
    settle();
  }

  function greeted({ account, who, entries }: Record<string, unknown>) {
    if (!decode(account, 32) || !Array.isArray(entries)) return link.lose();
    const names = namesOf(entries);
    const shown = isName(who) ? who : 'your account';
    hello = { account: account as string, who: shown, names, begun: entries.length > 0 };
    link.ready();
    if (entries.length === 0) return begin();
    if (names.has(device.id)) return void listed(entries);
    for (const message of joiner.start()) send(message);
    settle();
  }

  function receive(data: string | Uint8Array) {
    link.heard();
    if (data === 'pong') return answered?.();
    const message = readMessage(data);
    if (!message || over) return;
    if (message.type === 'hello') return greeted(message);
    if (message.type === 'entries' && Array.isArray(message.entries)) {
      return void listed(message.entries);
    }
    if (message.type === 'done') {
      if (message.id === 1 && first) return finish([first.entry], first.list);
      if (message.id === 2) return begin();
    }
    if (message.type === 'error') {
      // Another device was first. The next hello has its list.
      if (message.code === 'conflict') return link.lose();
      return fail(String(message.code));
    }
    if (message.type === 'answer' || message.type === 'refused') {
      for (const reply of joiner.receive(message)) send(reply);
      settle();
    }
  }

  return {
    get state(): JoiningState {
      const status = joiner.status;
      const { who = '', names = new Map<string, Device>(), begun = false } = hello ?? {};
      if (hello && status.step === 'compare') {
        const { round, code, by, approved } = status;
        const name = names.get(by)?.name ?? 'the other device';
        return { step: 'compare', who, round, code: showCode(code), by: name, approved };
      }
      if (hello && status.step === 'confirmed') return { step: 'confirmed', who };
      if (begun) {
        const able = [...names.values()].filter((one) => one.kind !== 'server');
        return { step: 'waiting', who, approvers: able.map((one) => one.name) };
      }
      const query = `c=${ticketChallenge(ticket)}&name=${encodeURIComponent(saved.name)}`;
      return { step: 'signing_in', url: `${relay.address}/sign-in?${query}`, signedIn };
    },
    connection: link.state,
    start: link.connect,
    stop,
    setForeground: link.setForeground,
    setOnline: link.setOnline,
    confirm(round: number) {
      joiner.confirm(round);
      settle();
    },
    differ() {
      joiner.differ();
      settle();
    },
    /** Deletes the list of every other device. Does nothing without a connection. */
    startAgain: () => send({ type: 'start_again', id: 2 }),
  };
}
