// Everything the screens use: the computers, the threads of all of them, the
// account of Globe Connect, and every action, which goes to the one computer it
// is for. `subscribe` and `getState` fit React's `useSyncExternalStore`.
// Nothing here writes to a log.

import type { Act, ActReply } from './acts.ts';
import {
  LOCAL_ALERTS_KEY,
  configure,
  deviceAlerts,
  watching,
  type AlertSink,
  type LocalAlerts,
} from './alerts.ts';
import { createAccount, type ConnectState } from './connect/account.ts';
import type { AlertsPhone } from './connect/alerts.ts';
import type { Device } from './connect/list.ts';
import type { RelayDeps } from './connect/relay.ts';
import { createComputer, type Computer, type PlaceView, type ThreadView } from './computer.ts';
import {
  TIMINGS,
  chooseVersion,
  versionRefusal,
  type ConnectionDeps,
  type ConnectionState,
  type Refusal,
  type Reply,
  type Socket,
} from './connection.ts';
import type { OutboxItem } from './outbox.ts';
import { startDraftKey } from './drafts.ts';
import { isAllowedUrl } from './pairing-link.ts';
import {
  LIMITS,
  parseHostMessage,
  type Answer,
  type Board,
  type HostError,
  type Organize,
  type Settings,
  type Space,
  type Thread,
  type PostMark,
} from './protocol.ts';
import {
  COMPUTERS_KEY,
  PAIRING_KEY,
  SEEN_KEY,
  USERNAME_KEY,
  createDrafts,
  readJson,
  scoped,
  type Pairing,
  type Store,
} from './storage.ts';

export type { PlaceView, ThreadView } from './computer.ts';
export type { ConnectState, DeviceRow, RequestRow } from './connect/account.ts';

export type ClientDeps = ConnectionDeps & {
  /** Protected storage that stays on this phone. */
  secrets: Store;
  /** Storage for the thread cache and the outbox. */
  data: Store;
  /** Without it, Globe Connect is not offered. */
  relay?: RelayDeps;
  /** Without it, this phone has no alerts. */
  alerts?: AlertsPhone;
  /** Local Android notifications. These never use the iOS push service. */
  notifications?: AlertSink;
};

export type ComputerState = {
  /** Names the computer in every call here. `computerOf` finds it from an id. */
  key: string;
  name: string;
  kind: 'computer' | 'server';
  /** `connect` is over Globe Connect, `pairing` is over Tailscale. */
  via: 'pairing' | 'connect';
  /** Its id for `connect.remove`. `null` for a paired one, which `unpair` ends. */
  device: string | null;
  connection: ConnectionState;
  /** Globe is not running there, as far as the relay knows. */
  off: boolean;
  /** False while its threads may be old. */
  live: boolean;
  /** Cached board questions cannot be answered until this connection has its own list. */
  boardsLive: boolean;
  lastContact: number | null;
  /** The key of the paired computer that this one says it is. */
  sameAs: string | null;
  /** The optional parts it has, by name. An older Globe has none. */
  features: readonly string[];
  localAlerts?: LocalAlerts;
  /** What agents call the user there. Missing if it was never asked, or has no boards. */
  username?: string;
};

export type ClientState = {
  /** The first computer, or `null` before there is one. */
  host: { name: string } | null;
  /** Of the computer that is best connected. Each one's own is in `computers`. */
  connection: ConnectionState;
  computers: ComputerState[];
  /** Globe Connect, as this phone sees it. */
  connect: ConnectState;
  /** Of all computers. */
  spaces: Space[];
  threads: Thread[];
  /** One for each space that has a team. */
  boards: Board[];
  /** The places on them that are open, by `placeKey`. */
  places: Readonly<Record<string, PlaceView>>;
  /** What the person said that agents should call them. `null` before they were asked. */
  username: { name: string } | null;
  /** The mentions that were on this screen, by space. */
  seen: Readonly<Record<string, readonly number[]>>;
  /** Whether any computer keeps its threads up to date. */
  listLive: boolean;
  /** The threads that are open, by id. */
  open: Readonly<Record<string, ThreadView>>;
  outbox: readonly OutboxItem[];
  /** Answers and Stops whose result is not known yet. */
  acts: readonly Act[];
  /** When the computer of `connection` was last heard from. */
  lastContact: number | null;
};

export type HostFound = { id: string; name: string };

type Member = {
  key: string;
  store: Store;
  notices?: ReturnType<typeof deviceAlerts>;
  computer: Computer;
  pairing: Pairing | null;
  device: Device | null;
  /** The id it gives itself. Only good for showing that two may be one. */
  host: string | null;
  /** It told this phone that the pairing is over. The name is for saying so. */
  removed: string | null;
  /** A computer of Globe Connect is being kept connected. */
  linked: boolean;
  /** The relay knows of no reason that it can't be reached. */
  reachable: boolean;
  scope: ReturnType<typeof createScope>;
};

/**
 * The first paired computer. Its ids and its saved data have no prefix, so that
 * what was saved before there could be several is still found.
 */
const MAIN = 'main';

const PREFIX = 'at:';

/** An id of a computer as the screens see it. Two computers never share one. */
export function scopeId(key: string, id: string): string {
  return key === MAIN && !id.startsWith(PREFIX) ? id : `${PREFIX}${key}/${id}`;
}

function readId(id: string): { key: string; id: string } {
  if (!id.startsWith(PREFIX)) return { key: MAIN, id };
  const slash = id.indexOf('/');
  return { key: id.slice(PREFIX.length, slash), id: id.slice(slash + 1) };
}

/** The `key` of the computer that a thread or a space is on, from its id. */
export const computerOf = (id: string): string => readId(id).key;

/** Puts a computer's ids into scope, and gives the same object for the same one. */
function createScope(key: string) {
  const made = new WeakMap<object, unknown>();
  function once<A extends object, B>(value: A, make: (value: A) => B): B {
    if (!made.has(value)) made.set(value, make(value));
    return made.get(value) as B;
  }
  const id = (own: string) => scopeId(key, own);
  const item = (own: OutboxItem): OutboxItem => {
    const { message } = own;
    return {
      ...own,
      message:
        'thread' in message
          ? { ...message, thread: id(message.thread) }
          : { ...message, space: id(message.space) },
      ...(own.thread !== undefined && { thread: id(own.thread) }),
    };
  };
  const each =
    <T extends object>(change: (value: T) => T) =>
    (list: readonly T[]) =>
      once(list, () => list.map((value) => once(value, change)));
  return {
    spaces: each<Space>((space) => ({ ...space, id: id(space.id) })),
    threads: each<Thread>((one) => ({ ...one, id: id(one.id), space: id(one.space) })),
    outbox: each<OutboxItem>(item),
    acts: each<Act>(({ message, ...act }) => ({
      ...act,
      message:
        'thread' in message
          ? { ...message, thread: id(message.thread) }
          : { ...message, space: id(message.space) },
    })),
    boards: each<Board>((board) => {
      const inScope = <T extends { thread?: string }>(one: T): T =>
        one.thread === undefined ? one : { ...one, thread: id(one.thread) };
      return {
        ...board,
        space: id(board.space),
        main: inScope(board.main),
        tasks: board.tasks.map(inScope),
      };
    }),
  };
}

/** One array out of several, and the same one until any of them changes. */
function createFlat<T>() {
  let parts: readonly T[][] = [];
  let all: T[] = [];
  return (next: readonly T[][]): T[] => {
    if (next.length !== parts.length || next.some((part, at) => part !== parts[at])) {
      parts = next;
      all = next.flat();
    }
    return all;
  };
}

const NO_BOARDS: readonly Board[] = [];

const unreachable: Refusal = { code: 'unreachable', message: "Couldn't reach your computer." };
const cancelled: Refusal = { code: 'cancelled', message: 'Pairing was cancelled.' };
const alreadyPaired: Refusal = {
  code: 'already_paired',
  message: 'This phone is paired with that computer. Unpair it first.',
};
const gone: HostError = {
  code: 'computer_gone',
  message: 'This phone has no access to that computer any more.',
};

const BEST: ConnectionState['phase'][] = [
  'connected',
  'connecting',
  'waiting',
  'offline',
  'refused',
  'stopped',
];

function deviceName(name: string): string {
  const clean = name.replace(/[\u0000-\u001f\u007f-\u009f]/g, '').trim();
  return [...clean].slice(0, LIMITS.deviceNameChars).join('') || 'Phone';
}

type SavedPairing = Pairing & { member: string };

/** One pairing is saved as it was before there could be several. */
function readPairings(secrets: Store): SavedPairing[] {
  const saved = readJson<Pairing | SavedPairing[]>(secrets, PAIRING_KEY);
  if (!saved) return [];
  return Array.isArray(saved) ? saved : [{ ...saved, member: MAIN }];
}

/** Protected storage can't be read while the phone is locked. */
function isReadable(secrets: Store): boolean {
  try {
    secrets.get(PAIRING_KEY);
    return true;
  } catch {
    return false;
  }
}

export function createClient(deps: ClientDeps) {
  const { clock, secrets, data, dev = false } = deps;
  const readable = isReadable(secrets);
  const drafts = createDrafts(data);
  const members = new Map<string, Member>();
  const listeners = new Set<() => void>();
  let attempt: {
    member: Member;
    host: Omit<Pairing, 'device' | 'key'>;
    done(refusal: Refusal | null): void;
  } | null = null;
  let listRefs = 0;
  // A retained screen, draft or confirmation can still name the first pairing
  // after unpairing. Its unprefixed ids must never address a replacement.
  let mainUsed = false;
  let foreground = true;
  let online = true;
  let wasCut = false;
  const flatSpaces = createFlat<Space>();
  const flatThreads = createFlat<Thread>();
  const flatOutbox = createFlat<OutboxItem>();
  const flatActs = createFlat<Act>();
  const flatBoards = createFlat<Board>();
  let username = readJson<{ name: string }>(data, USERNAME_KEY);
  let seen = readJson<ClientState['seen']>(data, SEEN_KEY) ?? {};

  // The computers.

  function add(key: string): Member {
    if (key !== MAIN) noteComputers([...savedComputers(), key]);
    const store = key === MAIN ? data : scoped(data, `${PREFIX}${key}/`);
    const computer = createComputer(
      { ...deps, data: store },
      {
        changed,
        listed(before, after) {
          member.notices?.list(member.scope.threads(before?.threads ?? []), member.scope.threads(after.threads));
        },
        connected: () => attempt?.member === member && endAttempt(null),
        refused(refusal) {
          // The computer no longer knows this phone, so the phone forgets it too.
          if (member.pairing && refusal.code === 'device_removed') {
            member.removed = member.pairing.hostName;
            forgetPairing(member);
          }
          if (attempt?.member === member) endAttempt(refusal);
        },
        paired(device, key) {
          if (attempt?.member !== member) return;
          member.pairing = { ...attempt.host, device, key };
          try {
            savePairings();
            if (member.key === MAIN) mainUsed = true;
            attachAlerts(member);
          } catch {
            member.pairing = null;
            computer.disconnect();
            endAttempt({
              code: 'could_not_save',
              message: "The phone couldn't save its key. Show a new code and pair again.",
            });
          }
        },
        hello(host) {
          member.host = host.id;
        },
        unnamed() {
          // Whoever skipped the question here may still be asked there.
          if (!username?.name) return;
          void computer.request({ op: 'set_username', username: username.name });
        },
      },
    );
    const member: Member = {
      key,
      store,
      computer,
      pairing: null,
      device: null,
      host: null,
      removed: null,
      linked: false,
      reachable: true,
      scope: createScope(key),
    };
    if (!foreground) computer.setForeground(false);
    if (!online) computer.setOnline(false);
    computer.setListOpen(listRefs > 0);
    members.set(key, member);
    return member;
  }

  function attachAlerts(member: Member) {
    if (!deps.notifications || member.notices) return;
    const owner = member.pairing
      ? JSON.stringify([member.pairing.hostId, member.pairing.device])
      : member.key;
    member.notices = deviceAlerts(member.store, deps.notifications, owner, deps.newId);
  }

  function updateAlerts(key: string, id: string, change: (held: LocalAlerts) => LocalAlerts) {
    const member = members.get(key);
    const notices = member?.notices;
    // The permission dialog may have stayed open through removal or re-pairing.
    if (!member || !notices || notices.options.id !== id) return false;
    try {
      notices.update(change(notices.options), member.scope.threads(member.computer.list.threads));
    } catch {
      return false;
    }
    changed();
    return true;
  }

  /** The computers that may have something saved under their prefix. */
  const savedComputers = () => readJson<string[]>(data, COMPUTERS_KEY) ?? [];
  function noteComputers(keys: string[]) {
    try {
      if (keys.length === 0) data.delete(COMPUTERS_KEY);
      else data.set(COMPUTERS_KEY, JSON.stringify([...new Set(keys)]));
    } catch {
      // Nothing else can be saved either.
    }
  }

  const isInUse = (member: Member) => member.pairing !== null || member.device !== null;
  const inUse = () => [...members.values()].filter(isInUse);

  function savePairings() {
    const kept = [...members.values()].flatMap(({ key, pairing }) =>
      pairing ? [{ ...pairing, member: key }] : [],
    );
    if (kept.length === 0) secrets.delete(PAIRING_KEY);
    else if (kept.length > 1 || !main.pairing) secrets.set(PAIRING_KEY, JSON.stringify(kept));
    else secrets.set(PAIRING_KEY, JSON.stringify(main.pairing));
  }

  /** Losing it only shows a mention again. */
  function saveSeen(next: ClientState['seen']) {
    seen = next;
    try {
      data.set(SEEN_KEY, JSON.stringify(seen));
    } catch {}
  }

  /** Removes the chats, the prompts and the drafts of a computer. */
  function wipe(member: Member) {
    const others = inUse().length > 0;
    member.notices?.clear();
    member.notices = undefined;
    try {
      member.store.delete(LOCAL_ALERTS_KEY);
    } catch {}
    const edits = new Set(member.computer.outbox.map(({ id }) => startDraftKey(id)));
    member.computer.wipe(others ? gone : null);
    try {
      // The text for a new thread belongs to no computer until it is sent.
      drafts.clear((id) => {
        if (!others) return true;
        if (id === 'new') return false;
        if (id.startsWith('new.')) return edits.has(id);
        return computerOf(id) === member.key;
      });
    } catch {}
    const kept = Object.entries(seen).filter(([space]) => computerOf(space) !== member.key);
    if (kept.length < Object.keys(seen).length) saveSeen(Object.fromEntries(kept));
    if (member.key === MAIN) return;
    noteComputers(savedComputers().filter((key) => key !== member.key));
    release(member);
  }

  /** Lets go of a computer that is gone, once no screen shows a thread of it. */
  function release(member: Member) {
    if (member.key === MAIN || isInUse(member) || member.removed || attempt?.member === member) return;
    const { open, places } = member.computer;
    if (open.length + places.length === 0) members.delete(member.key);
  }

  /** Forgets the key first, so that a phone that dies here can't connect again. */
  function forgetPairing(member: Member) {
    member.pairing = null;
    try {
      savePairings();
    } catch {}
    wipe(member);
  }

  function endAttempt(refusal: Refusal | null) {
    if (!attempt) return;
    const { member, done } = attempt;
    attempt = null;
    if (refusal && member.key !== MAIN && !isInUse(member)) {
      member.computer.disconnect();
      wipe(member);
    }
    done(refusal);
  }

  function openChannel(member: Member) {
    const { device } = member;
    if (!device) return;
    member.linked = true;
    member.computer.connect({ channel: (events) => account.openComputer(device.id, events) });
  }

  /** Does what a change of the account means for its computers. */
  function follow() {
    connect = account.state();
    const listed = account.computers();
    for (const member of [...members.values()]) {
      if (!member.device || listed.some((device) => device.id === member.device!.id)) continue;
      member.device = null;
      member.linked = false;
      member.computer.disconnect();
      wipe(member);
    }
    // The relay may be lying, so only what can be had again goes.
    const isCut = connect.phase === 'cut_off' && connect.reason !== 'forked';
    for (const device of listed) {
      const key = `c.${device.id}`;
      const member = members.get(key) ?? add(key);
      member.device = device;
      attachAlerts(member);
      if (isCut && !wasCut) member.computer.forgetChats();
      const reachable = account.reachable(device.id);
      if (reachable === null) {
        if (member.linked) member.computer.disconnect();
        member.linked = false;
        continue;
      }
      if (reachable !== member.reachable) {
        member.reachable = reachable;
        member.computer.setOnline(online && reachable);
      }
      if (!member.linked) openChannel(member);
    }
    wasCut = isCut;
    changed();
  }

  // The state.

  function show(member: Member): ComputerState {
    const { key, computer, pairing, device, removed } = member;
    const twin = device && inUse().find((one) => one.pairing?.hostId === member.host);
    return {
      key,
      name: device?.name ?? pairing?.hostName ?? removed ?? '',
      kind: device?.kind === 'server' ? 'server' : 'computer',
      via: device ? 'connect' : 'pairing',
      device: device?.id ?? null,
      connection: computer.connection,
      off: device !== null && !member.reachable,
      live: computer.listLive,
      boardsLive: computer.boardsLive,
      lastContact: computer.lastContact,
      sameAs: twin?.key ?? null,
      features: computer.features,
      localAlerts: member.notices?.options,
      username: computer.boards?.username,
    };
  }

  function best(): Member {
    const rank = ({ computer }: Member) => BEST.indexOf(computer.connection.phase);
    const [first, ...rest] = inUse();
    if (first) return rest.reduce((a, b) => (rank(b) < rank(a) ? b : a), first);
    return attempt?.member ?? [...members.values()].find((one) => one.removed) ?? main;
  }

  function build(): ClientState {
    const all = [...members.values()];
    const computers = all.filter((one) => isInUse(one) || one.removed).map(show);
    const [first] = inUse();
    const { connection, lastContact } = best().computer;
    return {
      host: first ? { name: show(first).name } : null,
      connection,
      computers,
      connect,
      spaces: flatSpaces(all.map(({ scope, computer }) => scope.spaces(computer.list.spaces))),
      threads: flatThreads(all.map(({ scope, computer }) => scope.threads(computer.list.threads))),
      boards: flatBoards(all.map(({ scope, computer }) => scope.boards(computer.boards?.boards ?? NO_BOARDS))),
      places: Object.fromEntries(
        all.flatMap(({ key, computer }) =>
          computer.places.map(([place, view]) => [scopeId(key, place), view]),
        ),
      ),
      username,
      seen,
      listLive: all.some(({ computer }) => computer.listLive),
      open: Object.fromEntries(
        all.flatMap(({ key, computer }) =>
          computer.open.map(([id, view]) => [scopeId(key, id), view]),
        ),
      ),
      outbox: flatOutbox(all.map(({ scope, computer }) => scope.outbox(computer.outbox))),
      acts: flatActs(all.map(({ scope, computer }) => scope.acts(computer.acts))),
      lastContact,
    };
  }

  function changed() {
    state = build();
    for (const listener of listeners) listener();
  }

  const account = createAccount(deps, {
    changed: follow,
    reopen() {
      // One that is opening may have sent the list as it was before.
      for (const member of members.values()) {
        const { phase } = member.computer.connection;
        if (phase === 'connected' || phase === 'connecting') openChannel(member);
      }
    },
  });
  let connect = account.state();

  const main = add(MAIN);
  for (const { member, ...pairing } of readPairings(secrets)) {
    const paired = members.get(member) ?? add(member);
    paired.pairing = pairing;
    if (member === MAIN) mainUsed = true;
    attachAlerts(paired);
  }
  let state: ClientState;
  follow();

  // Finding the computer that an action is for.

  /** The computer of a thread or a space, and its own id for it. */
  function find(scopedId: string): { member: Member | undefined; id: string } {
    const { key, id } = readId(scopedId);
    return { member: members.get(key), id };
  }

  /** The same, for text that must not get lost. The screen keeps it on a throw. */
  function mustFind(scopedId: string): { computer: Computer; id: string } {
    const { member, id } = find(scopedId);
    if (!member || !isInUse(member)) throw new Error('no such computer');
    return { computer: member.computer, id };
  }

  const holding = (item: string) =>
    [...members.values()].find(({ computer }) => computer.outbox.some((one) => one.id === item));

  /** A button hands over its event, which names no computer. */
  const named = (key: unknown) => (typeof key === 'string' ? members.get(key) : undefined);

  const notSent: Reply = { kind: 'not_sent' };

  return {
    getState: () => state,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },

    /** Connects to every computer that this phone knows. */
    start() {
      for (const { computer, pairing } of [...members.values()]) {
        if (!pairing) continue;
        const { url, hostId, device, key } = pairing;
        computer.connect({ url, hostId, auth: { kind: 'device', device, key } });
      }
      account.start();
      if (!readable) return;
      // The app was killed after a computer was forgotten and before its data was.
      if (!main.pairing) wipe(main);
      for (const key of savedComputers()) if (!members.has(key)) wipe(add(key));
      changed();
    },
    setForeground(active: boolean, backgroundAlerts = false) {
      foreground = active;
      const keep = (member: Member) =>
        backgroundAlerts && !!member.notices && watching(member.notices.options);
      account.setForeground(active || inUse().some((member) => member.device && keep(member)));
      for (const member of members.values()) member.computer.setForeground(active, keep(member));
    },
    setLocalAlerts(key: string, id: string, enabled: boolean, thread?: string) {
      if (thread !== undefined && computerOf(thread) !== key) return false;
      return updateAlerts(key, id, (held) => ({ ...configure(held, enabled, thread), id }));
    },
    stopReplyAlerts(key: string, id: string) {
      return updateAlerts(key, id, (held) => ({ ...held, replies: [] }));
    },
    viewingThread(thread: string | null) {
      for (const member of members.values()) {
        member.notices?.view(thread, member.scope.threads(member.computer.list.threads));
      }
    },
    setOnline(next: boolean) {
      online = next;
      account.setOnline(next);
      for (const { computer, reachable } of members.values()) computer.setOnline(next && reachable);
    },
    /** Tries one computer again, or without a `key` all that are not connected. */
    retry(key?: unknown) {
      const one = named(key);
      if (!one && typeof key === 'string') return;
      for (const { computer } of one ? [one] : [...members.values()]) computer.retry();
      if (!one && connect.phase === 'joined') account.actions.retry();
    },

    /** Reads who answers at an address, for the user to confirm. Sends nothing. */
    readHost(url: string): Promise<{ host: HostFound } | { refusal: Refusal }> {
      return new Promise((resolve) => {
        if (!isAllowedUrl(url, dev)) return resolve({ refusal: unreachable });
        let socket: Socket | undefined;
        let settled = false;
        const finish = (found: { host: HostFound } | { refusal: Refusal }) => {
          if (settled) return;
          settled = true;
          cancel();
          socket?.close();
          resolve(found);
        };
        const cancel = clock.setTimeout(() => finish({ refusal: unreachable }), TIMINGS.open);
        socket = deps.open(url, {
          close: () => finish({ refusal: unreachable }),
          message(data) {
            const message = parseHostMessage(data);
            if (message === 'unknown') return;
            if (message?.type === 'error') return finish({ refusal: message.error });
            if (message?.type !== 'hello') return finish({ refusal: unreachable });
            const version = chooseVersion(message.protocol);
            if (typeof version === 'number') finish({ host: message.host });
            else finish({ refusal: versionRefusal(version) });
          },
        });
      });
    },
    /** `url` and `code` from the link, `host` from `readHost`. `null` when paired. */
    pair(input: {
      url: string;
      code: string;
      host: HostFound;
      name: string;
    }): Promise<Refusal | null> {
      const { url, code, host, name } = input;
      if (inUse().some(({ pairing }) => pairing?.hostId === host.id)) {
        return Promise.resolve(alreadyPaired);
      }
      return new Promise((done) => {
        endAttempt(cancelled);
        const key = mainUsed ? `p.${deps.newId()}` : MAIN;
        const member = members.get(key) ?? add(key);
        member.removed = null;
        attempt = { member, host: { url, hostId: host.id, hostName: host.name }, done };
        member.computer.connect({
          url,
          hostId: host.id,
          auth: { kind: 'pair', code, name: deviceName(name) },
        });
      });
    },
    /** Returns whether the computer may have paired this phone already. */
    cancelPairing(): boolean {
      if (!attempt) return false;
      const asked = attempt.member.computer.disconnect();
      endAttempt(cancelled);
      return asked;
    },
    /** Ends pairing with one computer, or with the first one when no key is supplied. */
    async unpair(key?: unknown): Promise<{ confirmed: boolean }> {
      const paired = [...members.values()].find((one) => one.pairing || one.removed);
      const member = typeof key === 'string' ? named(key) : paired ?? attempt?.member ?? main;
      if (!member || member.device) return { confirmed: false };
      const reply = await member.computer.request({ op: 'unpair' });
      member.computer.disconnect();
      if (attempt?.member === member) endAttempt(cancelled);
      member.removed = null;
      forgetPairing(member);
      changed();
      return { confirmed: reply.kind === 'result' };
    },
    /** Globe Connect: signing in, joining, approving, removing and leaving. */
    connect: account.actions,

    /** Watches the thread lists until the returned function is called. */
    openList(): () => void {
      listRefs += 1;
      const tell = () => {
        for (const { computer } of members.values()) computer.setListOpen(listRefs > 0);
      };
      tell();
      let closed = false;
      return () => {
        if (closed) return;
        closed = true;
        listRefs -= 1;
        tell();
      };
    },
    /** Watches a thread until the returned function is called. */
    openThread(thread: string): () => void {
      const { member, id } = find(thread);
      if (!member) return () => {};
      const close = member.computer.openThread(id);
      return () => {
        close();
        release(member);
      };
    },
    reloadThread(thread: string) {
      const { member, id } = find(thread);
      member?.computer.reloadThread(id);
    },
    async loadEarlier(thread: string): Promise<void> {
      const { member, id } = find(thread);
      await member?.computer.loadEarlier(id);
    },

    /** Watches a place of a board until the returned function is called. */
    openPlace(space: string, task?: number): () => void {
      const { member, id } = find(space);
      if (!member) return () => {};
      const close = member.computer.openPlace(id, task);
      return () => {
        close();
        release(member);
      };
    },
    /** The person looked at a place, so what mentions them there no longer waits. */
    seePlace(space: string, task?: number) {
      const board = state.boards.find((one) => one.space === space);
      const before = seen[space] ?? [];
      // Only those that the computer still lists, so that this can't grow.
      const now = (board?.mentions ?? [])
        .filter((one) => one.task === task || (task === undefined && one.in_main) || before.includes(one.id))
        .map((one) => one.id);
      if (now.every((id) => before.includes(id))) return;
      saveSeen({ ...seen, [space]: now });
      changed();
    },
    async loadEarlierPosts(space: string, task?: number): Promise<void> {
      const { member, id } = find(space);
      await member?.computer.loadEarlierPosts(id, task);
    },
    sendPost(space: string, task: number | undefined, text: string, reply?: number): string | null {
      const { computer, id } = mustFind(space);
      return computer.sendPost(id, task, text, reply);
    },
    markPost(space: string, mark: PostMark): Promise<Reply> {
      const { member, id } = find(space);
      if (!member || !member.computer.features.includes('board_actions')) return Promise.resolve(notSent);
      return member.computer.markPost(id, mark);
    },
    choose(space: string, question: number, choice: number): Promise<ActReply> | null {
      const { member, id } = find(space);
      return member ? member.computer.choose(id, question, choice) : Promise.resolve(notSent);
    },
    /**
     * What agents call the person, kept here and told to every computer that
     * is connected. Empty is to go without. Says what the computers answered,
     * by the computer's key.
     */
    async setUsername(name: string): Promise<Map<string, Reply>> {
      username = { name };
      data.set(USERNAME_KEY, JSON.stringify(username));
      changed();
      const asked = inUse()
        .filter(({ computer }) => computer.features.includes('board'))
        .map(async ({ key, computer }): Promise<[string, Reply]> => [
          key,
          await computer.request({ op: 'set_username', username: name }),
        ]);
      return new Map(await Promise.all(asked));
    },
    /** The person was asked and goes on without telling. */
    skipUsername() {
      username = { name: '' };
      data.set(USERNAME_KEY, JSON.stringify(username));
      changed();
    },

    /** `seen` is what the thread showed when the user pressed send. */
    sendPrompt(thread: string, text: string, settings: Settings, seen: Settings): string | null {
      const { computer, id } = mustFind(thread);
      return computer.sendPrompt(id, text, settings, seen);
    },
    startThread(space: string, text: string, settings: Settings, replacing?: string): string | null {
      const { computer, id } = mustFind(space);
      const original = replacing && holding(replacing);
      const sent = computer.startThread(id, text, settings, replacing);
      // When the person chooses a space on another computer, save there first.
      if (sent && replacing && original && original.computer !== computer) {
        original.computer.discard(replacing);
      }
      return sent;
    },
    /**
     * Only the user calls this. While the computer may have the message, it
     * goes again unchanged under the same id. A refused message is new, so it
     * takes a new id and the settings in `update`.
     */
    sendAgain: (item: string, update?: { settings: Settings; seen: Settings }): string | null =>
      holding(item)?.computer.sendAgain(item, update) ?? null,
    discard: (item: string) => holding(item)?.computer.discard(item),
    /** Unsent text by thread id, or `new` for a new thread. */
    draft: drafts.get,
    setDraft: drafts.set,

    answer(thread: string, request: string, answer: Answer): Promise<ActReply> | null {
      const { member, id } = find(thread);
      return member ? member.computer.answer(id, request, answer) : Promise.resolve(notSent);
    },
    /** `turn` is the running turn that the user sees. */
    stopTurn(thread: string, turn: string): Promise<ActReply> | null {
      const { member, id } = find(thread);
      return member ? member.computer.stopTurn(id, turn) : Promise.resolve(notSent);
    },
    async markRead(thread: string): Promise<Reply> {
      const { member, id } = find(thread);
      return member?.computer.markRead(id) ?? notSent;
    },
    /** Only for a computer whose `features` have `organize`. */
    async organize(thread: string, what: Organize): Promise<Reply> {
      const { member, id } = find(thread);
      return member?.computer.organize(id, what) ?? notSent;
    },
    /** Takes a prompt out of the queue. Its text comes with `returned`. */
    async takeBack(thread: string, entry: string, text: string): Promise<Reply> {
      const { computer, id } = mustFind(thread);
      return computer.takeBack(id, entry, text);
    },
    /** Text that came back from the queue, for the composer. Call `received` after. */
    returned(thread: string): { id: string; text: string }[] {
      const { member, id } = find(thread);
      return member?.computer.taken.filter((one) => one.back && one.thread === id) ?? [];
    },
    received(thread: string, item: string) {
      find(thread).member?.computer.received(item);
    },
    /** Which files the agent changed. Only for a computer whose `features` have `changes`. */
    async listChanges(thread: string): Promise<Reply> {
      const { member, id } = find(thread);
      return member?.computer.request({ op: 'list_changes', thread: id }) ?? notSent;
    },
    /** The diff of one of them, by its id in that list. */
    async readChange(thread: string, change: string): Promise<Reply> {
      const { member, id } = find(thread);
      return member?.computer.request({ op: 'read_change', thread: id, change }) ?? notSent;
    },
    /** The models of one computer, or without a `key` of the best connected one. */
    async listModels(key?: unknown): Promise<Reply> {
      const member = typeof key === 'string' ? named(key) : best();
      return member?.computer.request({ op: 'list_models' }) ?? notSent;
    },
  };
}

export type Client = ReturnType<typeof createClient>;
