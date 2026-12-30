// The one owner of the socket and of every retry. The clock, the socket, the
// network and the app state are passed in. The retry rules are a small rewrite
// of T3 Code's; see THIRD_PARTY.md.
//
// No timer runs while the app is in the background: Android stops them there.
// Coming forward looks at how long the app was away and acts then.

import {
  LIMITS,
  PROTOCOL,
  byteLength,
  parseHostMessage,
  type Hello,
  type HostError,
  type HostMessage,
  type Op,
  type Result,
} from './protocol.ts';
import { isAllowedUrl } from './pairing-link.ts';

export const TIMINGS = {
  lostRetry: 250,
  backoffFirst: 1_000,
  backoffMax: 15_000,
  /** For a computer that has no room. */
  crowdedMax: 300_000,
  stableAfter: 5_000,
  offlineRetry: 30_000,
  open: 15_000,
  ping: 5_000,
  silence: 15_000,
  longBackground: 10_000,
  probe: 1_500,
};

export type Clock = {
  now(): number;
  /** Returns how to cancel it. */
  setTimeout(run: () => void, ms: number): () => void;
};

export type SocketEvents = { message(data: unknown): void; close(): void };
export type Socket = { send(text: string): void; close(): void };
export type OpenSocket = (url: string, events: SocketEvents) => Socket;

export type Auth =
  | { kind: 'pair'; code: string; name: string }
  | { kind: 'device'; device: string; key: string };

/** `hostId` is compared with the computer's before anything secret is sent. */
export type Target = { url: string; hostId: string; auth: Auth };

/** Why no retry will happen until the user acts. */
export type Refusal = { code: string; message: string; update?: 'app' | 'computer' };

export type ConnectionState =
  | { phase: 'stopped' }
  | { phase: 'connecting' }
  | { phase: 'connected' }
  | { phase: 'waiting'; retryAt: number }
  | { phase: 'offline' }
  | { phase: 'refused'; refusal: Refusal };

export type Reply =
  | { kind: 'result'; result: Result }
  | { kind: 'error'; error: HostError }
  /** Sent, but the connection ended before the reply. */
  | { kind: 'lost' }
  | { kind: 'not_sent' };

export type Push = Exclude<HostMessage, { type: 'hello' | 'reply' | 'error' }>;

export type ConnectionEvents = {
  state(state: ConnectionState): void;
  /** Sign-in worked, so watches can be opened again. */
  connected(): void;
  /** A regular ping got a reply. */
  pong(): void;
  paired(device: string, key: string): void;
  push(push: Push): void;
  /** The computer sent something this app can't read. */
  invalid(): void;
};

export type ConnectionDeps = {
  open: OpenSocket;
  clock: Clock;
  random(): number;
  newId(): string;
  /** A development build may use `ws` to this computer. */
  dev?: boolean;
};

/** Which side to update, or the version both speak. */
export function chooseVersion({ min, max }: Hello['protocol']): number | 'app' | 'computer' {
  const version = Math.min(max, PROTOCOL.max);
  if (version >= Math.max(min, PROTOCOL.min)) return version;
  return min > PROTOCOL.max ? 'app' : 'computer';
}

export function versionRefusal(update: 'app' | 'computer'): Refusal {
  const message =
    update === 'app' ? 'Update the Globe app on your phone.' : 'Update Globe on your computer.';
  return { code: 'version_mismatch', update, message };
}

type Handshake = { step: 'hello' } | { step: 'auth'; id: string } | { step: 'done' };
type Timer = 'open' | 'retry' | 'ping' | 'silence' | 'probe';

export function createConnection(deps: ConnectionDeps, events: ConnectionEvents) {
  const { clock } = deps;
  let state: ConnectionState = { phase: 'stopped' };
  let target: Target | null = null;
  let socket: Socket | null = null;
  let handshake: Handshake = { step: 'hello' };
  /** Events from an older socket carry an older number and are ignored. */
  let generation = 0;
  let pending = new Map<string, (reply: Reply) => void>();
  const timers = new Map<Timer, () => void>();

  let foreground = true;
  let online = true;
  let leftAt = 0;
  let connectedAt = 0;
  let lastReceivedAt = 0;
  let probing = false;
  /** How far up the backoff ladder the next delay is. */
  let rung = 0;
  let quickRetryUsed = false;

  function setState(next: ConnectionState) {
    state = next;
    events.state(next);
  }

  function cancel(timer: Timer) {
    timers.get(timer)?.();
    timers.delete(timer);
  }

  function after(timer: Timer, ms: number, run: () => void) {
    cancel(timer);
    timers.set(timer, clock.setTimeout(run, ms));
  }

  function cancelAll() {
    for (const timer of [...timers.keys()]) cancel(timer);
  }

  function resetBackoff() {
    rung = 0;
    quickRetryUsed = false;
  }

  /** Closes the socket. The caller sets the state and then tells the waiters. */
  function drop(): () => void {
    generation += 1;
    cancelAll();
    probing = false;
    handshake = { step: 'hello' };
    socket?.close();
    socket = null;
    const waiting = pending;
    pending = new Map();
    return () => waiting.forEach((done) => done({ kind: 'lost' }));
  }

  function refuse(refusal: Refusal) {
    const tell = drop();
    setState({ phase: 'refused', refusal });
    tell();
  }

  function start() {
    if (!target) return;
    const tell = drop();
    if (!foreground) {
      setState({ phase: 'waiting', retryAt: clock.now() });
      tell();
      return;
    }
    // Checked here, where every socket opens, also for a saved address.
    if (!isAllowedUrl(target.url, deps.dev)) {
      setState({
        phase: 'refused',
        refusal: { code: 'insecure', message: 'Globe only connects over a secure address.' },
      });
      tell();
      return;
    }
    setState({ phase: 'connecting' });
    tell();
    const mine = generation;
    after('open', TIMINGS.open, () => lose());
    try {
      socket = deps.open(target.url, {
        message: (data) => mine === generation && receive(data),
        close: () => mine === generation && lose(),
      });
    } catch {
      lose();
    }
  }

  /** The socket is gone, or has to go. `crowded` if the computer has no room. */
  function lose(crowded = false) {
    if (!target) return;
    // A code works once, so pairing is never tried again by itself.
    if (target.auth.kind === 'pair' && state.phase !== 'connected') {
      refuse(
        handshake.step === 'auth'
          ? {
              code: 'pair_lost',
              message: 'The connection was lost while pairing. Show a new code on your computer.',
            }
          : { code: 'unreachable', message: "Couldn't reach your computer." },
      );
      return;
    }
    // A probe fails when the app comes back, so the next socket opens at once.
    if (probing) {
      resetBackoff();
      start();
      return;
    }
    const lostSession = state.phase === 'connected';
    // A session that outlived a report of being offline proved it wrong.
    if (lostSession) online = true;
    if (lostSession && clock.now() - connectedAt >= TIMINGS.stableAfter) resetBackoff();
    const tell = drop();
    if (!foreground) {
      setState(online ? { phase: 'waiting', retryAt: clock.now() } : { phase: 'offline' });
    } else if (!online) {
      goOffline();
    } else {
      let delay = TIMINGS.lostRetry;
      if (lostSession && !quickRetryUsed) {
        quickRetryUsed = true;
      } else {
        const ceiling = Math.min(
          crowded ? TIMINGS.crowdedMax : TIMINGS.backoffMax,
          TIMINGS.backoffFirst * 2 ** (rung + 1),
        );
        rung += 1;
        delay = (ceiling / 2) * (1 + deps.random());
      }
      after('retry', delay, start);
      setState({ phase: 'waiting', retryAt: clock.now() + delay });
    }
    tell();
  }

  /** Offline reports are often wrong and may never be taken back, so it still tries. */
  function goOffline() {
    after('retry', TIMINGS.offlineRetry, start);
    setState({ phase: 'offline' });
  }

  /** Pings, and gives up on a computer that says nothing. */
  function keepAlive() {
    after('silence', TIMINGS.silence, () => lose());
    after('ping', TIMINGS.ping, function ping() {
      // Scheduled first, so that a send that fails cancels it with the rest.
      after('ping', TIMINGS.ping, ping);
      send(deps.newId(), { op: 'ping' }, (reply) => {
        if (reply.kind === 'result' && foreground) events.pong();
      });
    });
  }

  /** Keeps the socket only if it answers quickly. */
  function probe() {
    cancel('ping');
    cancel('silence');
    probing = true;
    after('probe', TIMINGS.probe, () => lose());
    send(deps.newId(), { op: 'ping' }, (reply) => {
      if (reply.kind !== 'result') return;
      probing = false;
      cancel('probe');
      keepAlive();
    });
  }

  function onHello(hello: Hello, to: Target) {
    if (hello.host.id !== to.hostId) {
      refuse({
        code: 'wrong_host',
        message: 'A different computer answered at this address. Pair again.',
      });
      return;
    }
    const version = chooseVersion(hello.protocol);
    if (typeof version !== 'number') {
      refuse(versionRefusal(version));
      return;
    }
    const id = deps.newId();
    handshake = { step: 'auth', id };
    const op: Op =
      to.auth.kind === 'pair'
        ? { op: 'pair', protocol: version, code: to.auth.code, name: to.auth.name }
        : { op: 'sign_in', protocol: version, device: to.auth.device, key: to.auth.key };
    try {
      socket?.send(JSON.stringify({ id, ...op }));
    } catch {
      lose();
    }
  }

  function onSignedIn(result: Result, to: Target) {
    if (to.auth.kind === 'pair') {
      if (result.kind !== 'paired') return lose();
      to.auth = { kind: 'device', device: result.device, key: result.key };
      const mine = generation;
      events.paired(result.device, result.key);
      // The listener may have ended the connection, if it could not save.
      if (mine !== generation) return;
    }
    handshake = { step: 'done' };
    cancel('open');
    connectedAt = clock.now();
    lastReceivedAt = connectedAt;
    setState({ phase: 'connected' });
    if (foreground) keepAlive();
    events.connected();
  }

  /** An error about the connection itself, or a refused sign-in. */
  function onError(error: HostError) {
    const ends = error.code === 'device_removed' || error.code === 'version_mismatch';
    const signingIn = handshake.step !== 'done';
    const crowded = error.code === 'too_many_connections';
    if (!crowded && (ends || signingIn)) refuse(error);
    else lose(crowded);
  }

  function receive(data: unknown) {
    const message = parseHostMessage(data);
    if (!target) return;
    if (message === null) {
      events.invalid();
      lose();
      return;
    }
    if (handshake.step === 'done') {
      lastReceivedAt = clock.now();
      if (foreground && !probing) after('silence', TIMINGS.silence, () => lose());
    }
    if (message === 'unknown') return;
    if (message.type === 'error') {
      onError(message.error);
    } else if (handshake.step === 'hello') {
      if (message.type === 'hello') onHello(message, target);
      else lose();
    } else if (handshake.step === 'auth') {
      if (message.type !== 'reply' || message.id !== handshake.id) return;
      if (message.error) onError(message.error);
      else onSignedIn(message.result, target);
    } else if (message.type === 'reply') {
      if (message.error?.code === 'device_removed') return refuse(message.error);
      const done = pending.get(message.id);
      pending.delete(message.id);
      done?.(
        message.error
          ? { kind: 'error', error: message.error }
          : { kind: 'result', result: message.result },
      );
    } else if (message.type !== 'hello') {
      events.push(message);
    }
  }

  /** Sends now or not at all. Nothing is held for a later connection. */
  function send(id: string, op: Op, done: (reply: Reply) => void = () => {}) {
    if (state.phase !== 'connected' || !socket) {
      done({ kind: 'not_sent' });
      return;
    }
    const text = JSON.stringify({ id, ...op });
    if (byteLength(text) > LIMITS.messageBytes) {
      done({
        kind: 'error',
        error: { code: 'too_large', message: 'That message is too large to send.' },
      });
      return;
    }
    pending.set(id, done);
    try {
      socket.send(text);
    } catch {
      lose();
    }
  }

  return {
    state: () => state,
    lastReceivedAt: () => lastReceivedAt,
    send,
    connect(next: Target) {
      target = next;
      resetBackoff();
      start();
    },
    /** Returns whether a sign-in or a pairing was with the computer. */
    disconnect(): boolean {
      const asked = handshake.step === 'auth';
      target = null;
      const tell = drop();
      setState({ phase: 'stopped' });
      tell();
      return asked;
    },
    /** The user asks to try again, also after most refusals. */
    retry() {
      if (target?.auth.kind !== 'device' || state.phase === 'connected') return;
      if (state.phase === 'refused' && state.refusal.code === 'device_removed') return;
      resetBackoff();
      start();
    },
    setForeground(next: boolean) {
      if (next === foreground) return;
      foreground = next;
      if (!next) {
        leftAt = clock.now();
        cancelAll();
        return;
      }
      resetBackoff();
      if (state.phase === 'connected') {
        const away = clock.now() - leftAt;
        // The computer drops a phone that says nothing for this long.
        if (away > TIMINGS.silence) start();
        else if (probing || away > TIMINGS.longBackground) probe();
        else keepAlive();
      } else if (state.phase === 'waiting' || state.phase === 'offline') {
        start();
      } else if (state.phase === 'connecting') {
        if (target?.auth.kind === 'device') start();
        else after('open', TIMINGS.open, () => lose());
      }
    },
    /** Also called when the network changes while staying online. */
    setOnline(next: boolean) {
      online = next;
      if (!foreground) return;
      if (state.phase === 'connected') {
        // Offline reports are often wrong, so the socket gets to prove it.
        if (!probing) probe();
        return;
      }
      if (!next) {
        if (state.phase === 'waiting') goOffline();
        return;
      }
      resetBackoff();
      if (state.phase === 'waiting' || state.phase === 'offline') start();
      // An attempt over the network that was there before can only time out.
      else if (state.phase === 'connecting' && target?.auth.kind === 'device') start();
    },
  };
}
