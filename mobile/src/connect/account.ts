// The account on this phone: signed out, joining, joined or cut off. All of it
// is one value in protected storage, written before anything follows from it,
// so that the app may be killed at any moment.

import type { ConnectionState, SocketEvents } from '../connection.ts';
import type { LinkDeps, Refusal } from '../link.ts';
import { readJson, type Store } from '../storage.ts';
import {
  alertKeys,
  newAlerts,
  type AlertsPhone,
  type AlertsState,
  type Level,
} from './alerts.ts';
import { decode, encode } from './bytes.ts';
import { createJoining, type Joined, type JoiningSaved, type JoiningState } from './joining.ts';
import { LIMITS, isName, makeKeys, type Device, type Keys } from './list.ts';
import {
  NEWER,
  createMembership,
  type CutOff,
  type DeviceRow,
  type JoinedSaved,
  type RequestRow,
} from './membership.ts';
import { createRelay, relayAddress, type RelayDeps } from './relay.ts';

export type { DeviceRow, RequestRow } from './membership.ts';

/** What the screens show of Globe Connect. */
export type ConnectState =
  /** This build has no relay. Show nothing about it. */
  | { phase: 'unavailable' }
  /** `notice` says how the last attempt ended, or why this phone is off the list. */
  | { phase: 'signed_out'; notice: Refusal | null }
  | ({ phase: 'joining'; connection: ConnectionState } & JoiningState)
  | {
      phase: 'joined';
      /** The name at GitHub. For showing only. */
      who: string;
      /** The connection to the relay, not to a computer. */
      connection: ConnectionState;
      devices: DeviceRow[];
      /** How long the list is. A question about `devices` takes it to `remove`. */
      entries: number;
      /** Devices that ask to join. */
      requests: RequestRow[];
      /** `null` on a phone that can't have any. */
      alerts: AlertsState | null;
    }
  /** Nothing goes over Globe Connect until the person tries again, joins again or leaves. */
  | { phase: 'cut_off'; who: string; reason: CutOff; notice: Refusal }
  /**
   * An entry on the list is of a newer Globe. Nothing is lost, and nothing goes
   * over Globe Connect. It ends with a newer app, or if the relay takes it back.
   */
  | { phase: 'update_needed'; who: string; notice: Refusal };

export const CONNECT_KEY = 'globe.connect';

/** What this phone was joined to and is cut off from. It comes back if joining fails. */
type Before = { joined: JoinedSaved; reason: CutOff };
type Saved = (JoiningSaved & { before: Before | null }) | JoinedSaved;

const refusal = (code: string, message: string): Refusal => ({ code, message });

const CUT_OFF: Record<CutOff, Refusal> = {
  not_listed: refusal('not_listed', 'Globe Connect says that this phone was removed.'),
  gone: refusal('gone', 'The account was deleted or started again on another device.'),
  forked: refusal(
    'forked',
    'Somebody made a second list of your devices. Join again, and check every device on it.',
  ),
};
const REMOVED = refusal('removed', 'This phone was removed from your devices.');
const NOT_SAVED = refusal('could_not_save', "The phone couldn't save its keys. Try again.");
const LEVEL_NOT_SAVED = refusal('could_not_save', "The phone couldn't save this. Try again.");
const NOT_ALLOWED = refusal('not_allowed', 'iOS doesn’t let Globe show alerts.');

/** The keys are bytes, which JSON has no form for. */
const write = (saved: Saved) =>
  JSON.stringify(saved, (_, value) => (value instanceof Uint8Array ? encode(value) : value));

function revive(keys: Keys) {
  for (const name of ['signSecret', 'channelSecret'] as const) {
    const bytes = decode(keys[name], 32);
    if (!bytes) throw new Error('damaged');
    keys[name] = bytes;
  }
}

function read(store: Store): Saved | null {
  const saved = readJson<Saved>(store, CONNECT_KEY);
  try {
    if (saved) revive(saved.keys);
    if (saved?.step === 'joining' && saved.before) revive(saved.before.joined.keys);
    return saved;
  } catch {
    return null;
  }
}

/** What the person typed, as a name that a list takes. */
function deviceName(name: string): string {
  const clean = [...name.trim()].filter((char) => isName(char)).slice(0, LIMITS.nameChars);
  return clean.join('').trim() || 'Phone';
}

export type AccountDeps = LinkDeps & { secrets: Store; dev?: boolean; relay?: RelayDeps; alerts?: AlertsPhone };

export function createAccount(
  deps: AccountDeps,
  on: {
    changed(): void;
    /** A device was removed here. Every computer has to hear of it. */
    reopen(): void;
  },
) {
  const address = deps.relay ? relayAddress(deps.relay.address, deps.dev) : null;
  const relay = deps.relay && address ? createRelay(deps.relay, address, deps.clock) : null;
  let saved = relay ? read(deps.secrets) : null;
  let notice: Refusal | null = null;
  let stopped: CutOff | null = null;
  let joining: ReturnType<typeof createJoining> | null = null;
  let membership: ReturnType<typeof createMembership> | null = null;
  let foreground = true;
  let online = true;
  /** The person hasn't forbidden alerts in the settings of iOS. */
  let allowed = true;
  /** What the extension can read. Not known before the first time. */
  let kept: string | null | undefined;

  /** Throws if it can't be written. */
  function store(next: Saved) {
    deps.secrets.set(CONNECT_KEY, write(next));
    saved = next;
    keepAlertKeys();
  }

  /**
   * The extension opens what comes from a computer on the list as it is now.
   * `not_listed` and `gone` are only the relay's word, so then it goes on.
   */
  function keepAlertKeys() {
    const joined = saved?.step === 'joining' ? saved.before?.joined : saved;
    const wanted = joined?.alerts && joined.alerts.level !== 'off' && !joined.forked;
    const next = wanted ? alertKeys(joined.alerts!, joined.keys.id, joined.list.state) : null;
    if (!deps.alerts || next === kept) return;
    try {
      deps.alerts.keep(next);
      kept = next;
    } catch {
      // The next change or start tries again. Until then the general text shows.
    }
  }

  /** Looks whether alerts are still allowed, and whether Apple moved this phone. */
  async function checkAlerts() {
    const mine = membership;
    if (!deps.alerts || !mine?.saved.alerts || mine.saved.alerts.level === 'off') return;
    const before = allowed;
    allowed = await deps.alerts.allowed(false).catch(() => false);
    if (allowed !== before) on.changed();
    const address = await deps.alerts.address().catch(() => null);
    const { alerts } = mine.saved;
    if (!address || mine !== membership || !alerts || alerts.level === 'off') return;
    const { token, sandbox } = alerts.address ?? {};
    if (token === address.token && sandbox === address.sandbox) return;
    try {
      mine.setAlerts({ ...alerts, address });
    } catch {
      // The next look finds it again.
    }
    on.changed();
  }

  function alertsState(): AlertsState | null {
    if (!deps.alerts || !membership) return null;
    const { level, address } = membership.saved.alerts ?? { level: 'off' };
    if (level === 'off') return { level, code: null };
    const { alertsCode } = membership;
    if (!allowed) return { level, code: 'not_allowed' };
    if (alertsCode === 'not_offered') return { level, code: 'not_offered' };
    if (!address) return { level, code: 'no_address' };
    // Without a connection it goes the next time, as the screen already says.
    const failed = alertsCode && !['done', 'lost', 'offline'].includes(alertsCode);
    return { level, code: failed ? 'failed' : null };
  }

  function end() {
    joining?.stop();
    membership?.stop();
    joining = null;
    membership = null;
    stopped = null;
  }

  /** Forgets the account and its keys. The client then forgets the computers. */
  function forget(why: Refusal | null) {
    end();
    saved = null;
    notice = why;
    keepAlertKeys();
    try {
      deps.secrets.delete(CONNECT_KEY);
    } catch {
      // Then the next start finds the account again, and the person can leave again.
    }
    on.changed();
  }

  /** Back to what was there before joining. */
  function giveUp(why: Refusal | null) {
    const before = saved?.step === 'joining' ? saved.before : null;
    if (!before) return forget(why);
    end();
    try {
      store(before.joined);
    } catch {
      saved = before.joined;
    }
    stopped = before.reason;
    notice = why;
    on.changed();
  }

  function follow(one: { setForeground(next: boolean): void; setOnline(next: boolean): void }) {
    one.setForeground(foreground);
    if (!online) one.setOnline(false);
  }

  function join(from: Saved & { step: 'joining' }) {
    const { before } = from;
    joining = createJoining(deps, relay!, from, {
      changed: on.changed,
      save(next) {
        try {
          store({ ...next, before });
        } catch {
          // Then a restart asks to compare a new code.
        }
      },
      joined({ account, who, entries, list: state }: Joined) {
        const { keys, name } = from;
        const list = { entries, state };
        const level = before?.joined.alerts?.level;
        const alerts = level && level !== 'off' ? newAlerts(level, relay!.random) : undefined;
        end();
        try {
          store({ step: 'joined', account, who, keys, name, list, forked: false, alerts });
        } catch {
          return giveUp(NOT_SAVED);
        }
        notice = null;
        begin();
        on.changed();
      },
      failed: giveUp,
    });
    follow(joining);
    joining.start();
  }

  function begin() {
    if (!saved || !relay) return;
    if (saved.step === 'joining') return join(saved);
    if (saved.forked) {
      stopped = 'forked';
      return;
    }
    membership = createMembership(deps, relay, saved, {
      changed: on.changed,
      save: store,
      reopen: on.reopen,
      removed: () => forget(REMOVED),
      cutOff(why) {
        stopped = why;
        notice = null;
        on.changed();
      },
    });
    follow(membership);
    membership.start();
    void checkAlerts();
  }

  function state(): ConnectState {
    if (!relay) return { phase: 'unavailable' };
    if (!saved) return { phase: 'signed_out', notice };
    if (joining) {
      return { phase: 'joining', connection: joining.connection(), ...joining.state };
    }
    const { who } = saved as JoinedSaved;
    if (stopped) {
      return { phase: 'cut_off', who, reason: stopped, notice: notice ?? CUT_OFF[stopped] };
    }
    if (membership?.newer) return { phase: 'update_needed', who, notice: NEWER };
    const { devices, requests } = membership ?? { devices: [], requests: [] };
    const connection = membership?.connection() ?? { phase: 'stopped' };
    const entries = (saved as JoinedSaved).list.entries.length;
    const alerts = alertsState();
    return { phase: 'joined', who, connection, devices, entries, requests, alerts };
  }

  return {
    state,
    /** The computers and servers to show, also while they can't be opened. */
    computers(): Device[] {
      const joined = saved?.step === 'joining' ? saved.before?.joined : saved;
      if (!joined) return [];
      return joined.list.state.devices.filter(
        ({ id, kind }) => kind !== 'phone' && id !== joined.keys.id,
      );
    },
    /** `null` while no computer can be opened. */
    reachable: (id: string): boolean | null =>
      membership && !stopped && !membership.newer ? membership.reachable(id) : null,
    openComputer(id: string, events: SocketEvents) {
      if (!membership || stopped) throw new Error('not joined');
      return membership.openComputer(id, events);
    },
    start() {
      keepAlertKeys();
      if (saved?.step === 'joined') {
        const { list, keys } = saved;
        // The app was killed after it saved its own removal.
        if (!list.state.devices.some((one) => one.id === keys.id)) return forget(REMOVED);
      }
      begin();
    },
    setForeground(next: boolean) {
      foreground = next;
      joining?.setForeground(next);
      membership?.setForeground(next);
      // The person may come back from the settings of iOS.
      if (next) void checkAlerts();
    },
    setOnline(next: boolean) {
      online = next;
      joining?.setOnline(next);
      membership?.setOnline(next);
    },

    /** What the screens call. */
    actions: {
      /** Starts to join, or to join again. Then open `url` of the new state. */
      signIn(name: string) {
        if (!relay || joining || (saved && !stopped)) return;
        const before =
          saved?.step === 'joined' && stopped ? { joined: saved, reason: stopped } : null;
        const next: Saved = {
          step: 'joining',
          ticket: encode(relay.random(32)),
          since: deps.clock.now(),
          keys: makeKeys(relay.random),
          name: deviceName(name),
          progress: null,
          before,
        };
        try {
          store(next);
        } catch {
          notice = NOT_SAVED;
          return on.changed();
        }
        end();
        notice = null;
        begin();
        on.changed();
      },
      /** Stops joining. */
      cancel() {
        if (joining) giveUp(null);
      },
      /** The codes are the same. `round` is the one that was on screen. */
      confirm: (round: number) => joining?.confirm(round),
      /** The codes differ. This attempt is over. */
      differ: () => joining?.differ(),
      /** No other device is left. Cuts off every one that there still is. */
      startAgain: () => joining?.startAgain(),

      /** The person looks at a request, and only then a code is made. */
      openRequest: (id: number) => membership?.openRequest(id),
      closeRequest: (id: number) => membership?.closeRequest(id),
      /** The person says that the new device shows the same code. */
      approve: (id: number): Promise<Refusal | null> =>
        membership?.approve(id) ?? Promise.resolve(CUT_OFF.not_listed),
      refuse: (id: number) => membership?.refuse(id),

      /**
       * `also` are devices that the first had approved, and `entries` is that of
       * the state that the person was asked about. All go in one step, with
       * whoever they let in since.
       */
      async remove(id: string, also: string[], entries: number): Promise<Refusal | null> {
        if (!membership || stopped) return CUT_OFF.not_listed;
        return membership.remove([id, ...also], entries);
      },
      /** `confirmed` is false when the other devices may still list this phone. */
      async leave(): Promise<{ confirmed: boolean }> {
        const mine = membership;
        const id = mine?.saved.keys.id;
        // Whoever this phone approved stays.
        const refused =
          mine && id && !stopped ? await mine.remove([id], Infinity) : CUT_OFF.not_listed;
        forget(null);
        return { confirmed: refused === null };
      },
      /** Which alerts come. Asks iOS for permission if there wasn't any. */
      async setAlerts(level: Level): Promise<Refusal | null> {
        if (level !== 'off') {
          allowed = (await deps.alerts?.allowed(true).catch(() => false)) ?? false;
          on.changed();
          if (!allowed) return NOT_ALLOWED;
        }
        if (!membership || !relay) return CUT_OFF.not_listed;
        const { alerts } = membership.saved;
        if (!alerts && level === 'off') return null;
        try {
          membership.setAlerts({ ...(alerts ?? newAlerts(level, relay.random)), level });
        } catch {
          return LEVEL_NOT_SAVED;
        }
        on.changed();
        void checkAlerts();
        return null;
      },
      /** Deletes the account at the relay, for every device. */
      async deleteAccount(): Promise<Refusal | null> {
        const refused = membership ? await membership.deleteAccount() : CUT_OFF.not_listed;
        if (!refused) forget(null);
        return refused;
      },
      /** Tries again at once. */
      retry() {
        if (joining) return joining.start();
        if (!saved || stopped === 'forked') return;
        if (membership?.connection().phase === 'connected' && !membership.newer) return;
        end();
        notice = null;
        begin();
        on.changed();
      },
    },
  };
}

export type Account = ReturnType<typeof createAccount>;
export type ConnectActions = Account['actions'];
