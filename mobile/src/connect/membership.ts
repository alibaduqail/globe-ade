// This phone as a device on the list: its connection to the relay, its copy of
// the list, the requests of devices that want to join, and what it signs.

import { createLink, type LinkDeps, type Refusal } from '../link.ts';
import { REFUSALS, openChannel, type Pipe, type PipeEvents, type SignedList } from './channel.ts';
import { alertsMessage, type AlertsSaved } from './alerts.ts';
import { createApprover, showCode } from './join.ts';
import {
  checkEntry,
  mergeList,
  signEntry,
  type Body,
  type Change,
  type Device,
  type Entry,
  type Keys,
  type Merged,
} from './list.ts';
import { NOT_INVITED, RELAY_TIMINGS, readMessage, type Relay } from './relay.ts';
import type { SocketEvents } from '../connection.ts';

type Removal = { ids: string[]; since: number };

export type JoinedSaved = {
  step: 'joined';
  account: string;
  who: string;
  keys: Keys;
  name: string;
  list: SignedList;
  /** What this phone signed for the place after `list`. Gone once `list` has moved on. */
  signed?: Entry;
  removing?: Removal[];
  /** Somebody signed two lists. Nothing is trusted until this phone joins again. */
  forked: boolean;
  /** Which alerts this phone wants. Without it, none, and the relay knows. */
  alerts?: AlertsSaved;
};

/**
 * Why nothing goes over Globe Connect until the person acts. `not_listed` and
 * `gone` are only the relay's word, so nothing that can't be had again goes.
 */
export type CutOff = 'not_listed' | 'gone' | 'forked';

export type DeviceRow = Device & {
  self: boolean;
  removing?: boolean;
  /** `null` for a phone, because the relay names only devices that can be opened. */
  online: boolean | null;
  /** The devices still listed that it approved, or that those did, and so on. */
  approved: string[];
  /** The name of the device that signed it in. `null` for the first one. */
  approvedBy: string | null;
};

export type RequestRow = {
  id: number;
  /** For `remove`, if the person sees too late that the codes differ. */
  device: string;
  name: string;
  kind: Device['kind'];
  /** The person looks at it. False again once the connection was lost. */
  opened: boolean;
  /** Six digits, a moment after the request is opened. Before, there are none. */
  code: string | null;
  /**
   * It is on the list now. The person may still have to compare the code on
   * the new device, so this stays until they close it. Without a code it came
   * onto the list later, when nobody looked at the approval any more.
   */
  approved: boolean;
};

type Problem = Extract<Merged, { ok: false }>['problem'];

const refusal = (code: string, message: string): Refusal => ({ code, message });
export const NEWER: Refusal = {
  code: 'newer',
  message: 'Update the Globe app on your phone.',
  update: 'app',
};
const WRONG_CLOCK = refusal(
  'wrong_clock',
  'The clock of this phone is wrong. Set the right date and time, then try again.',
);

/** For an entry that is signed and saved. The relay can still take it. */
function notAppendedYet(code: string, change: Change): Refusal {
  if ('add' in change) {
    return refusal(
      code,
      "The device wasn't added now, but it may still be added later. If you don't want it, remove it from the list then.",
    );
  }
  return refusal(code, "That didn't work now. This phone tries again when it connects the next time.");
}

const isSame = (a: Change, { add, remove }: Body) =>
  'add' in a ? a.add.id === add?.id : String(a.remove) === String(remove);

function notAppended(code: string): Refusal {
  switch (code) {
    case 'offline':
      return refusal(code, 'This phone is not connected to Globe Connect.');
    case 'lost':
      return refusal(code, 'The connection was lost. Try again once it is back.');
    case 'could_not_save':
      return refusal(code, "The phone couldn't save this, so nothing was changed. Try again.");
    case 'too_many_devices':
      return refusal(code, 'There is no room for another device. Remove one first.');
    case 'too_many_entries':
      return refusal(
        code,
        'This account has seen too many devices come and go. To add another one, delete the account and sign in again on each device.',
      );
    default:
      return refusal(code, "That didn't work. Try again.");
  }
}

type Approvals = Pick<DeviceRow, 'approved' | 'approvedBy'>;

/**
 * Who approved whom, for each device that is still listed. What this phone
 * approved was the person's own decision, so no chain goes on past it.
 */
export function approvals({ entries, state }: SignedList, self: string): Map<string, Approvals> {
  const names = new Map<string, string>();
  const signers = new Map<string, string>();
  for (const { body } of entries) {
    const { by, add } = JSON.parse(body) as Body;
    if (!add) continue;
    names.set(add.id, add.name);
    if (add.id !== by) signers.set(add.id, by);
  }
  const below = (id: string): string[] =>
    [...signers].flatMap(([other, by]) => {
      if (by !== id) return [];
      return other === self ? [other] : [other, ...below(other)];
    });
  const isListed = (id: string) => state.devices.some((device) => device.id === id);
  return new Map(
    state.devices.map(({ id }) => {
      const approvedBy = names.get(signers.get(id) ?? '') ?? null;
      return [id, { approved: below(id).filter(isListed), approvedBy }];
    }),
  );
}

/**
 * `ids` as far as they are listed, and whoever they brought in from entry
 * `since` on. So nobody stays by letting in another device at the last moment.
 */
function goingWith({ entries, state }: SignedList, ids: string[], since: number): string[] {
  const going = new Set(ids);
  for (const { body } of entries.slice(since)) {
    const { by, add } = JSON.parse(body) as Body;
    if (add && going.has(by)) going.add(add.id);
  }
  return state.devices.map(({ id }) => id).filter((id) => going.has(id));
}

export function createMembership(
  deps: LinkDeps,
  relay: Relay,
  saved: JoinedSaved,
  on: {
    changed(): void;
    /** Throws if it can't be written. */
    save(saved: JoinedSaved): void;
    /** A device was removed here. Every computer has to hear of it. */
    reopen(): void;
    /** A signed entry took this phone off the list. */
    removed(): void;
    cutOff(why: CutOff): void;
  },
) {
  const { keys, account } = saved;
  const PATH = '/v1/device?serves=0';
  let pipe: Pipe | null = null;
  let answered: (() => void) | null = null;
  let approver = newApprover();
  let online: string[] | null = null;
  let over = false;
  /**
   * The relay sent an entry of a newer Globe. Anybody can write one, so this
   * is not saved, and is forgotten when the connection ends.
   */
  let newer = false;
  /** What was approved here, until the person has seen enough of it. */
  let approved: RequestRow[] = [];
  /** The device whose approval waits for its answer now. */
  let approving: string | null = null;
  /** What the relay was told on this connection or an earlier one. */
  let told: AlertsSaved | null = null;
  /** Its answer to that, `done` or a code. */
  let alertsCode: string | null = null;
  let ids = 0;
  const replies = new Map<number, (code: string) => void>();
  /** One merge at a time, each on top of the one before. */
  let merging: Promise<unknown> = Promise.resolve();
  let appending: Promise<Refusal | null> = Promise.resolve(null);
  let leaving = false;
  let rows: { list: SignedList; approvals: Map<string, Approvals> } | null = null;

  function newApprover() {
    return createApprover({ id: keys.id, first: saved.list.state.hashes[0]! }, relay.random);
  }

  const link = createLink<string | Uint8Array>(deps, {
    timings: RELAY_TIMINGS,
    open(events) {
      let heard = false;
      let closed = false;
      const headers = relay.device(PATH, account, keys);
      const opened = relay.open(PATH, headers, {
        message(data) {
          heard = true;
          events.message(data);
        },
        close() {
          // React Native also reports a close that came from here.
          if (closed) return;
          if (heard) return events.close();
          void relay.ask(PATH, relay.device(PATH, account, keys)).then((code) => {
            if (closed) return;
            if (code === 'not_listed') cut('not_listed');
            else if (code === 'not_invited') events.close(NOT_INVITED);
            else events.close(code === 'wrong_clock' ? WRONG_CLOCK : undefined);
          });
        },
      });
      pipe = opened;
      return {
        close() {
          closed = true;
          opened.close();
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
      newer = false;
      approver = newApprover();
      const waiting = [...replies.values()];
      replies.clear();
      return () => waiting.forEach((done) => done('lost'));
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

  /** The relay's reply: `done`, or the code of its refusal. */
  function request(message: object): Promise<string> {
    if (link.state().phase !== 'connected') return Promise.resolve('offline');
    return new Promise((resolve) => {
      const id = ++ids;
      replies.set(id, resolve);
      send({ ...message, id });
    });
  }

  function stop() {
    over = true;
    link.disconnect();
  }

  function cut(why: CutOff) {
    if (over) return;
    stop();
    on.cutOff(why);
  }

  function keep(next: JoinedSaved) {
    saved = next;
    try {
      on.save(saved);
    } catch {
      // The relay and the computers have the same entries, and send them again.
    }
  }

  /**
   * Adds what is new, one entry at a time with a pause after each, and keeps
   * what was good before a bad one. An entry that is here is not looked at.
   */
  function merge(entries: unknown[]): Promise<Problem | null> {
    const merged = merging.then(async () => {
      const known = new Set(saved.list.entries.map((entry) => entry.body));
      let { list } = saved;
      let problem: Problem | null = null;
      for (const entry of entries) {
        if (over) return null;
        if (known.has((entry as Entry | null)?.body as string)) continue;
        const next = mergeList(list.state, [entry]);
        if (!next.ok) {
          problem = next.problem;
          break;
        }
        list = { entries: [...list.entries, ...next.added], state: next.state };
        await relay.pause();
      }
      if (over) return null;
      if (list !== saved.list) {
        const added = saved.signed && (JSON.parse(saved.signed.body) as Body).add;
        const removing = saved.removing?.filter(({ ids, since }) => goingWith(list, ids, since).length);
        keep({ ...saved, list, signed: undefined, removing });
        if (!isListed(keys.id)) {
          stop();
          on.removed();
          return null;
        }
        if (added && added.id !== approving && isListed(added.id)) approved = [...approved, late(added)];
        on.changed();
      }
      return problem;
    });
    merging = merged;
    return merged;
  }

  /** A device that came onto the list after its approval had failed or was lost. */
  const late = ({ id, name, kind }: Device): RequestRow => ({
    id: -++ids,
    device: id,
    name,
    kind,
    opened: false,
    code: null,
    approved: true,
  });

  async function fromRelay(entries: unknown[]) {
    const problem = await merge(entries);
    if (over || !problem) return;
    if (problem === 'forked') return fork();
    // What follows an entry that can't be read can't be read either.
    if (problem !== 'newer' && !newer) return link.lose();
    newer = true;
    on.changed();
  }

  function fork() {
    if (over) return;
    keep({ ...saved, forked: true });
    cut('forked');
  }

  /**
   * One computer's word ends only the connection to it. Only a list that a
   * phone or a computer of this account signed twice stops everything: a server
   * may be in other hands.
   */
  async function fromComputer(computer: Device, entries: unknown[]): Promise<Refusal | null> {
    const problem = await merge(entries);
    if (!problem) return null;
    if (problem === 'newer') return NEWER;
    if (problem === 'forked' && computer.kind === 'computer') fork();
    return REFUSALS.differs;
  }

  function receive(data: string | Uint8Array) {
    link.heard();
    if (data === 'pong') return answered?.();
    const message = readMessage(data);
    if (!message) return;
    const { type, id, code } = message;
    if (type === 'list') {
      if (!Array.isArray(message.entries)) return link.lose();
      readOnline(message.online);
      link.ready();
      // What was on its way when the connection was lost.
      void fromRelay(message.entries).then(() => append());
      void tellAlerts();
    } else if (type === 'entry') {
      const before = saved.list;
      void fromRelay([message.entry]).then(() => {
        if (saved.list !== before && saved.removing?.length) void append();
      });
    } else if (type === 'online') {
      readOnline(message.online);
      on.changed();
    } else if (type === 'gone') {
      cut('gone');
    } else if (type === 'done' || type === 'error') {
      const done = replies.get(id as number);
      replies.delete(id as number);
      done?.(type === 'done' ? 'done' : String(code));
    } else if (type === 'join' || type === 'reveal' || type === 'join_ended') {
      approver.receive(message);
      on.changed();
    }
  }

  function readOnline(value: unknown) {
    if (Array.isArray(value)) online = value.filter((id) => typeof id === 'string');
  }

  /**
   * The entry to send for `change`. This phone never signs two for the same
   * place, because the relay could give each of them to half of the devices.
   * What it signed before goes first, and is forgotten once the list moves on.
   */
  function nextEntry(change: Change | null): Entry | Refusal | null {
    if (saved.signed || !change) return saved.signed ?? null;
    const entry = signEntry(saved.list.state, change, keys, deps.clock.now());
    const checked = checkEntry(saved.list.state, entry);
    if (!checked.ok) return notAppended(checked.problem);
    const next = { ...saved, signed: entry };
    try {
      on.save(next);
    } catch {
      return notAppended('could_not_save');
    }
    saved = next;
    return entry;
  }

  function pending() {
    return [...new Set(saved.removing?.flatMap(({ ids, since }) => goingWith(saved.list, ids, since)))];
  }

  function append(wanted?: () => Change | null) {
    appending = appending.then(() => sendEntries(wanted));
    return appending;
  }

  async function sendEntries(wanted?: () => Change | null): Promise<Refusal | null> {
    for (;;) {
      await merging;
      const remove = pending();
      const change = remove.length ? { remove } : (!leaving && wanted?.()) || null;
      if (over) return isListed(keys.id) ? notAppended('offline') : null;
      if (!change && !saved.signed) return null;
      if (link.state().phase !== 'connected') return notAppended('offline');
      const entry = nextEntry(change);
      if (!entry) return null;
      if ('code' in entry) return entry;
      const { length } = saved.list.entries;
      const code = await request({ type: 'append', entry });
      if (code === 'done') {
        await merge([entry]);
        if (!over && 'remove' in JSON.parse(entry.body)) on.reopen();
      }
      await merging;
      // Somebody else was first, so it is signed anew after theirs. But the
      // relay's word alone, without their entry, is no reason to try again.
      const moved = saved.list.entries.length > length;
      if (!isListed(keys.id)) return null;
      if (moved && (code === 'done' || code === 'conflict')) continue;
      const kept = saved.signed && change && isSame(change, JSON.parse(saved.signed.body) as Body);
      return kept ? notAppendedYet(code, change) : notAppended(code);
    }
  }

  async function remove(ids: string[], since: number): Promise<Refusal | null> {
    if (over) return notAppended('offline');
    if (!goingWith(saved.list, ids, since).length) return null;
    const next = { ...saved, removing: [...(saved.removing ?? []), { ids, since }] };
    try {
      on.save(next);
    } catch {
      return notAppended('could_not_save');
    }
    saved = next;
    on.changed();
    const refused = await append();
    return refused && saved.removing?.length
      ? notAppendedYet(refused.code, { remove: ids })
      : refused;
  }

  /**
   * Tells the relay what it doesn't know yet, and once after each start,
   * because it may have forgotten an address that Apple refused.
   */
  async function tellAlerts() {
    const { alerts } = saved;
    if (!alerts || alerts === told || link.state().phase !== 'connected') return;
    const message = alertsMessage(alerts, saved.list.state.hashes[0]!, keys);
    if (!message) return;
    told = alerts;
    const code = await request(message);
    if (over || told !== alerts) return;
    alertsCode = code;
    // A relay without alerts has none to stop.
    const settled = code === 'done' || code === 'not_offered';
    if (!settled) told = null;
    else if (alerts.level === 'off' && saved.alerts === alerts) keep({ ...saved, alerts: undefined });
    on.changed();
  }

  const isListed = (id: string) => saved.list.state.devices.some((device) => device.id === id);

  function isOnline({ id, kind }: Device): boolean | null {
    return kind === 'phone' ? null : (online?.includes(id) ?? false);
  }

  /** The requests as the relay has them. */
  function live(): RequestRow[] {
    return approver.requests.map(({ join: id, device, opened, code }) => ({
      id,
      device: device.id,
      name: device.name,
      kind: device.kind,
      opened,
      code: code && showCode(code),
      approved: false,
    }));
  }

  return {
    get newer() {
      return newer;
    },
    get saved() {
      return saved;
    },
    get devices(): DeviceRow[] {
      const { list } = saved;
      if (rows?.list !== list) rows = { list, approvals: approvals(list, keys.id) };
      const { approvals: found } = rows;
      const removing = pending();
      return list.state.devices.map((device) => ({
        ...device,
        self: device.id === keys.id,
        removing: removing.includes(device.id),
        online: device.id === keys.id ? null : isOnline(device),
        ...found.get(device.id)!,
      }));
    },
    get requests(): RequestRow[] {
      const isNew = ({ id }: RequestRow) => !approved.some((one) => one.id === id);
      return [...approved, ...live().filter(isNew)];
    },
    /** Whether to try a computer. Until the relay has said it, it may be there. */
    reachable: (id: string) => online?.includes(id) ?? true,
    /** Throws if it can't be saved, and then nothing has changed. */
    setAlerts(alerts: AlertsSaved) {
      const next = { ...saved, alerts };
      on.save(next);
      saved = next;
      alertsCode = null;
      void tellAlerts();
    },
    get alertsCode() {
      return alertsCode;
    },
    connection: link.state,
    start: link.connect,
    stop,
    setForeground: link.setForeground,
    setOnline: link.setOnline,

    openRequest(id: number) {
      const answer = approver.open(id);
      if (answer) send(answer);
      on.changed();
    },
    closeRequest(id: number) {
      approver.close(id);
      approved = approved.filter((one) => one.id !== id);
      on.changed();
    },
    async approve(id: number): Promise<Refusal | null> {
      const device = approver.approve(id);
      const row = live().find((one) => one.id === id);
      if (!device || !row) return notAppended('gone');
      approving = device.id;
      const refused = await append(() => (isListed(device.id) ? null : { add: device }));
      approving = null;
      if (refused) return refused;
      approved = [...approved, { ...row, approved: true }];
      on.changed();
      return null;
    },
    refuse(id: number) {
      send(approver.refuse(id));
      on.changed();
    },
    /** `since` is how many entries there were when the person was asked. */
    remove,
    leave() {
      leaving = true;
      const added = saved.signed && (JSON.parse(saved.signed.body) as Body).add;
      return remove(added ? [keys.id, added.id] : [keys.id], Number.MAX_SAFE_INTEGER);
    },
    async deleteAccount(): Promise<Refusal | null> {
      const code = await request({ type: 'delete_account' });
      if (code === 'lost') {
        return refusal(code, 'The connection was lost. Look at your devices before you try again.');
      }
      return code === 'done' ? null : notAppended(code);
    },

    /** A sealed channel to a computer that is on the list. */
    openComputer(id: string, events: SocketEvents) {
      const computer = saved.list.state.devices.find((device) => device.id === id);
      if (over || leaving || !computer) throw new Error('not on the list');
      if (link.state().phase === 'refused') throw new Error('the clock is wrong');
      return openChannel(
        {
          list: () => saved.list,
          keys,
          computer,
          random: relay.random,
          merge: (entries) => fromComputer(computer, entries),
        },
        (pipeEvents: PipeEvents) => {
          const path = `/v1/open/${id}`;
          return relay.open(path, relay.device(path, account, keys), pipeEvents);
        },
        events,
      );
    },
  };
}

export type Membership = ReturnType<typeof createMembership>;
