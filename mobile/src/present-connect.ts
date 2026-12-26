// What the screens say of several computers and of Globe Connect. Like
// `present.ts`, nothing here has a side effect. Every name that comes out went
// through `visible`.

import type { AlertPlace } from './alert-place.ts';
import { placeKey } from './boards.ts';
import {
  computerOf,
  scopeId,
  type ClientState,
  type ComputerState,
  type ConnectState,
  type DeviceRow,
  type RequestRow,
} from './client.ts';
import type { AlertsState } from './connect/alerts.ts';
import { newThreadRows, timeLabel, visible, type PromptRow } from './present.ts';
import type { Space } from './protocol.ts';

type Joining = Extract<ConnectState, { phase: 'joining' }>;

/** `A`, `A and B`, `A, B and C`. */
export function listed(names: string[], last = 'and'): string {
  if (names.length < 2) return names[0] ?? '';
  return `${names.slice(0, -1).join(', ')} ${last} ${names.at(-1)}`;
}

// The computers.

/** The computer that a thread or a space is on, if this phone still has it. */
export const computerFor = (state: ClientState, id: string): ComputerState | undefined =>
  state.computers.find((one) => one.key === computerOf(id));

export const isConnected = (computer: ComputerState | undefined) =>
  computer?.connection.phase === 'connected';

/**
 * What to call each computer beside its threads, by `key`. Empty while there is
 * only one, because then nothing has to say where it is. Of several with the same
 * name, the second is "Studio (2)", as in the window.
 */
export function computerNames(computers: ComputerState[]): Map<string, string> {
  if (computers.length < 2) return new Map();
  const times = new Map<string, number>();
  return new Map(
    computers.map(({ key, name, via }) => {
      const twice = computers.some((one) => one.key !== key && one.name === name);
      const called = visible(name) + (twice && via === 'pairing' ? ' (paired by code)' : '');
      const count = (times.get(called) ?? 0) + 1;
      times.set(called, count);
      return [key, count > 1 ? `${called} (${count})` : called];
    }),
  );
}

/** What stands between this phone and a computer. */
function standing({ connection, off, via }: ComputerState, connect: ConnectState) {
  if (via === 'connect' && (connect.phase === 'cut_off' || connect.phase === 'update_needed')) {
    return 'account' as const;
  }
  // What the other side last said of it is old while this phone is offline.
  const offline = connect.phase === 'joined' && connect.connection.phase === 'offline';
  return off && !offline ? ('off' as const) : connection.phase;
}

export function computerStatus(computer: ComputerState, connect: ConnectState): string {
  const { connection } = computer;
  const how = standing(computer, connect);
  return {
    connected: 'Connected',
    connecting: 'Connecting…',
    waiting: 'Can’t reach it. Trying again.',
    offline: 'This phone is offline',
    stopped: 'Not connected',
    account: 'Not connected',
    off: 'Globe isn’t running there',
    refused: connection.phase === 'refused' ? connection.refusal.message : '',
  }[how];
}

/** Whether trying at once could help. */
export function canRetry(computer: ComputerState, connect: ConnectState): boolean {
  return ['waiting', 'offline', 'stopped', 'refused'].includes(standing(computer, connect));
}

/** What a screen says above threads that may be old, and what can be done. */
export type Line = {
  text: string;
  tone: 'plain' | 'warning';
  action: 'retry' | 'account' | null;
};

const accountLine = (connect: ConnectState): Line => ({
  text: 'notice' in connect && connect.notice ? connect.notice.message : 'Not connected.',
  tone: 'warning',
  action: 'account',
});

/** For a screen that is about one computer. */
export function connectionLine(
  computer: ComputerState | undefined,
  connect: ConnectState,
  now: number,
): Line {
  if (!computer) return { text: 'Not connected.', tone: 'warning', action: null };
  const { connection, lastContact } = computer;
  const how = standing(computer, connect);
  if (how === 'account') return accountLine(connect);
  const name = visible(computer.name) || 'your computer';
  const what = {
    connecting: `Connecting to ${name}…`,
    connected: 'Catching up…',
    waiting: `Can’t reach ${name}. Trying again.`,
    offline: 'This phone is offline.',
    off: `Globe isn’t running on ${name}.`,
    stopped: 'Not connected.',
    refused: connection.phase === 'refused' ? connection.refusal.message : '',
  }[how];
  const coming = how === 'connected' || how === 'connecting';
  const since = lastContact && !coming ? ` Last contact ${timeLabel(lastContact, now)}.` : '';
  return {
    text: what + since,
    tone: coming ? 'plain' : 'warning',
    action: how === 'waiting' || how === 'offline' ? 'retry' : null,
  };
}

/** For the list of every computer's threads. `null` while all of it is up to date. */
export function listLine(state: ClientState, now: number): Line | null {
  const { computers, connect } = state;
  if (computers.length < 2) {
    return state.listLive ? null : connectionLine(computers[0], connect, now);
  }
  const names = computerNames(computers);
  const old = computers.filter((one) => !one.live);
  const by = (...hows: ReturnType<typeof standing>[]) =>
    old.filter((one) => hows.includes(standing(one, connect)));
  const those = (found: ComputerState[]) => listed(found.map((one) => names.get(one.key)!));
  if (old.length === 0) return null;
  const account = by('account').length > 0;
  const away = by('waiting');
  const off = by('off');
  const coming = by('connecting', 'connected');
  const said = [
    account && accountLine(connect).text,
    by('offline').length > 0 && 'This phone is offline.',
    off.length > 0 && `Globe isn’t running on ${those(off)}.`,
    away.length > 0 && `Can’t reach ${those(away)}. Trying again.`,
    ...by('refused').map((one) => `${names.get(one.key)}: ${computerStatus(one, connect)}`),
    by('stopped').length > 0 && `Not connected to ${those(by('stopped'))}.`,
    coming.length > 0 && `Connecting to ${those(coming)}…`,
  ].filter((text) => text !== false);
  return {
    text: said.join(' '),
    tone: coming.length === old.length ? 'plain' : 'warning',
    action: account ? 'account' : away.length + by('offline').length > 0 ? 'retry' : null,
  };
}

/** Where a new thread starts if nobody chose: on a computer that can start it. */
export function firstSpace(state: ClientState): Space | undefined {
  const { spaces } = state;
  return spaces.find((space) => isConnected(computerFor(state, space.id))) ?? spaces[0];
}

/** New threads that have not started. Each can go again if its own computer is there. */
export function startingRows(state: ClientState): PromptRow[] {
  return state.outbox.flatMap((item) => {
    if (item.message.op !== 'start_thread') return [];
    return newThreadRows([item], isConnected(computerFor(state, item.message.space)));
  });
}

/** Whether text for these computers would go with them. `draft` is the client's. */
export function hasUnsent(
  state: ClientState,
  keys: string[],
  draft: (thread: string) => string,
): boolean {
  const about = (id: string) => keys.includes(computerOf(id));
  const places = state.boards.flatMap(({ space, tasks }) => [
    placeKey(space),
    ...tasks.map((task) => placeKey(space, task.id)),
  ]);
  return (
    [...state.threads.map((thread) => thread.id), ...places].some(
      (id) => about(id) && draft(id).trim() !== '',
    ) ||
    state.outbox.some(
      ({ message, state }) =>
        state !== 'started' &&
        state !== 'queued' &&
        about('thread' in message ? message.thread : message.space),
    )
  );
}

// Joining and approving.

/** `123 456` as single digits, for VoiceOver. */
export const spokenCode = (code: string) => code.replace(/\D/g, '').split('').join(', ');

export function joinText(state: Joining): { title: string; text: string } {
  switch (state.step) {
    case 'signing_in':
      return state.signedIn
        ? { title: 'You are signed in', text: 'One moment…' }
        : {
            title: 'Sign in with the browser',
            text: 'Then come back here. This phone goes on by itself.',
          };
    case 'waiting': {
      const { approvers } = state;
      if (approvers.length === 0) {
        return {
          title: 'No device can let this phone in',
          text: 'No phone or computer is left on this account. Start it again with this phone.',
        };
      }
      return {
        title: 'Approve this phone',
        text: `Open Globe on ${listed(approvers.map(visible), 'or')}. It asks whether to let this phone in.`,
      };
    }
    case 'compare':
      return {
        title: 'Is it the same code?',
        text: state.approved
          ? `${visible(state.by)} approved this phone. It has to show this code too:`
          : `${visible(state.by)} has to show this code too:`,
      };
    case 'confirmed':
      return {
        title: 'Approve it there too',
        text: 'Now approve this phone on the other device. If its screen was closed, stop here and sign in again.',
      };
  }
}

/**
 * Why joining makes no headway. While the person is in the browser, the phone
 * keeps asking, and only being offline says anything.
 */
export function joinTrouble({ connection, step }: Joining): string | null {
  if (connection.phase === 'offline') return 'This phone is offline.';
  if (connection.phase !== 'waiting' || step === 'signing_in') return null;
  return 'Can’t reach Globe Connect. Trying again.';
}

/** Why the account's own connection is down, or `null`. */
export function accountTrouble(connect: ConnectState): string | null {
  if (connect.phase !== 'joined' || connect.connection.phase === 'connected') return null;
  const { connection } = connect;
  return {
    connecting: 'Connecting…',
    waiting: 'Can’t reach Globe Connect. Trying again.',
    offline: 'This phone is offline.',
    stopped: 'Not connected.',
    refused: connection.phase === 'refused' ? connection.refusal.message : '',
  }[connection.phase];
}

export const LEVELS = [
  { level: 'off', label: 'Off' },
  { level: 'needed', label: 'Only when an agent needs me' },
  { level: 'all', label: 'Every update' },
] as const;

/** Why no alert comes although the person wants them, or `null`. */
export function alertsTrouble({ code }: AlertsState): string | null {
  if (!code) return null;
  return {
    not_allowed: 'iOS doesn’t let Globe show alerts.',
    not_offered: 'This Globe Connect has no alerts.',
    no_address: 'Waiting for Apple. This phone has to be online.',
    failed: 'Globe Connect didn’t take this. The phone tells it again when it connects the next time.',
  }[code];
}

/** Where a tap on an alert leads, if its computer is on this phone's list. */
export function alertRoute({ computers }: ClientState, place: AlertPlace) {
  const key = `c.${place.by}`;
  if (!computers.some((one) => one.key === key)) return null;
  if ('thread' in place) return { page: 'Thread' as const, id: scopeId(key, place.thread) };
  const { task, entry } = place;
  return { page: 'Channel' as const, space: scopeId(key, place.space), task, post: entry };
}

const KINDS = { phone: 'Phone', computer: 'Computer', server: 'Server' } as const;
export const ICONS = {
  phone: 'phone-portrait-outline',
  computer: 'laptop-outline',
  server: 'server-outline',
} as const;

/** What a person lets a device do by approving it. */
export function powers(kind: DeviceRow['kind']): string {
  return kind === 'server'
    ? 'Your phones and computers will be able to open this server. It can’t open or approve anything itself.'
    : `This ${kind} will be able to read every thread and approve commands on every computer.`;
}

export function requestText({ name, opened, code, approved }: RequestRow) {
  const shown = visible(name);
  if (approved && !code) {
    return {
      title: `${shown} was added`,
      text: `${shown} was added to your devices. You approved it earlier. If you don’t want it, remove it from the list.`,
    };
  }
  if (approved) {
    return {
      title: `${shown} is in`,
      text: `Say on ${shown} that the codes match, if it still asks. Was it another code?`,
    };
  }
  return {
    title: `Let ${shown} in?`,
    text: code
      ? `${shown} has to show this code too:`
      : opened
        ? `Waiting for the code of ${shown}… If none comes, stop there and sign in again.`
        : 'The connection was lost, and that code with it.',
  };
}

/** What a device is, and how it stands. */
export function deviceStatus({ kind, self, online, approvedBy, removing }: DeviceRow): string {
  if (removing) return 'Removing';
  return [
    self ? 'This phone' : KINDS[kind],
    online === null ? '' : online ? 'on' : 'off',
    approvedBy === null ? '' : `approved by ${visible(approvedBy)}`,
  ]
    .filter(Boolean)
    .join(', ');
}

/** The question before a device goes. `also` are those that it had let in. */
export function removal(device: DeviceRow, devices: DeviceRow[], unsent: boolean) {
  const name = visible(device.name);
  const also = devices.filter((one) => device.approved.includes(one.id) && !one.self && !one.removing);
  const message = [
    device.kind === 'server'
      ? 'Your phones and computers can’t open it any more.'
      : 'It can’t open your computers any more.',
    device.kind !== 'phone' && 'This phone forgets its threads.',
    unsent && 'Text that you wrote and didn’t send goes too.',
    also.length > 0 &&
      `${name} had let in ${listed(also.map((one) => visible(one.name)))}. If you don’t trust it, remove ${also.length > 1 ? 'those' : 'that one'} too.`,
  ]
    .filter(Boolean)
    .join(' ');
  return { title: `Remove ${name}?`, message, also: also.map((one) => one.id) };
}

/** The question before this phone leaves. */
export function leaving(connect: ConnectState, unsent: boolean): string {
  const others = connect.phase === 'joined' ? connect.devices.filter((one) => !one.self) : [];
  const alone = others.length > 0 && others.every((one) => one.kind === 'server');
  return [
    'This phone forgets the computers of Globe Connect and their threads.',
    unsent && 'Text that you wrote and didn’t send goes too.',
    alone && 'No other device can approve new ones, so the account has to be started again.',
  ]
    .filter(Boolean)
    .join(' ');
}
