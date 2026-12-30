// What is said to one computer, over one link: hello, pairing or signing in,
// and then messages with their replies. When to connect again is in `link.ts`.

import { createLink, type Clock, type ConnectionState, type Refusal } from './link.ts';
import {
  LIMITS,
  PROTOCOL,
  allows,
  byteLength,
  parseHostMessage,
  type Hello,
  type HostError,
  type HostMessage,
  type Op,
  type Result,
} from './protocol.ts';
import { isAllowedUrl } from './pairing-link.ts';

export { TIMINGS, type Clock, type ConnectionState, type Refusal } from './link.ts';

export type SocketEvents = {
  message(data: unknown): void;
  /** A sealed piece arrived before the full message was ready. */
  activity?(): void;
  /** `refusal` says why there is no use in trying again. */
  close(refusal?: Refusal): void;
};
export type Socket = { send(text: string): void; close(): void };
export type OpenSocket = (url: string, events: SocketEvents) => Socket;

export type Auth =
  | { kind: 'pair'; code: string; name: string }
  | { kind: 'device'; device: string; key: string };

export type Target =
  /** `hostId` is compared with the computer's before anything secret is sent. */
  | { url: string; hostId: string; auth: Auth }
  /** A channel of Globe Connect, which has proved both ends before the first word. */
  | { channel(events: SocketEvents): Socket };

export type Reply =
  | { kind: 'result'; result: Result }
  | { kind: 'error'; error: HostError }
  /** Sent, but the connection ended before the reply. */
  | { kind: 'lost' }
  | { kind: 'not_sent' };

export type Push = Exclude<HostMessage, { type: 'hello' | 'reply' | 'error' }>;

export type ConnectionEvents = {
  state(state: ConnectionState): void;
  /** What the computer says of itself, before the connection is used. */
  hello(hello: Hello): void;
  /** Sign-in worked, so watches can be opened again. */
  connected(): void;
  pong?(): void;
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

export function createConnection(deps: ConnectionDeps, events: ConnectionEvents) {
  let target: Target | null = null;
  let socket: Socket | null = null;
  let handshake: Handshake = { step: 'hello' };
  let pending = new Map<string, (reply: Reply) => void>();
  let features: readonly string[] = [];

  const auth = () => (target && 'auth' in target ? target.auth : null);

  const link = createLink<unknown>(deps, {
    open(linkEvents) {
      const to = target!;
      if ('channel' in to) return (socket = to.channel(linkEvents));
      // Checked here, where every socket opens, also for a saved address.
      if (isAllowedUrl(to.url, deps.dev)) return (socket = deps.open(to.url, linkEvents));
      linkEvents.close({
        code: 'insecure',
        message: 'Globe only connects over a secure address.',
      });
      return { close() {} };
    },
    message: receive,
    ping(answered) {
      send(deps.newId(), { op: 'ping' }, (reply) => reply.kind === 'result' && answered());
    },
    pong: events.pong,
    ended() {
      handshake = { step: 'hello' };
      features = [];
      socket = null;
      const waiting = pending;
      pending = new Map();
      return () => waiting.forEach((done) => done({ kind: 'lost' }));
    },
    state: events.state,
    retryOffline: () => auth()?.kind === 'device',
    /** A code works once, so pairing is never tried again by itself. */
    final() {
      if (auth()?.kind !== 'pair') return null;
      return handshake.step === 'auth'
        ? {
            code: 'pair_lost',
            message: 'The connection was lost while pairing. Show a new code on your computer.',
          }
        : { code: 'unreachable', message: "Couldn't reach your computer." };
    },
  });

  function onHello(hello: Hello, to: Target) {
    if ('hostId' in to && hello.host.id !== to.hostId) {
      link.refuse({
        code: 'wrong_host',
        message: 'A different computer answered at this address. Pair again.',
      });
      return;
    }
    const version = chooseVersion(hello.protocol);
    if (typeof version !== 'number') {
      link.refuse(versionRefusal(version));
      return;
    }
    const mine = socket;
    features = hello.features;
    events.hello(hello);
    // The listener may have ended the connection.
    if (!mine || mine !== socket) return;
    if ('channel' in to) return onSignedIn();
    const id = deps.newId();
    handshake = { step: 'auth', id };
    const op: Op =
      to.auth.kind === 'pair'
        ? { op: 'pair', protocol: version, code: to.auth.code, name: to.auth.name }
        : { op: 'sign_in', protocol: version, device: to.auth.device, key: to.auth.key };
    try {
      mine.send(JSON.stringify({ id, ...op }));
    } catch {
      link.lose();
    }
  }

  function onSignedIn() {
    handshake = { step: 'done' };
    link.ready();
    events.connected();
  }

  function onAuthReply(result: Result) {
    if (target && 'auth' in target && target.auth.kind === 'pair') {
      if (result.kind !== 'paired') return link.lose();
      target.auth = { kind: 'device', device: result.device, key: result.key };
      const mine = socket;
      events.paired(result.device, result.key);
      // The listener may have ended the connection, if it could not save.
      if (mine !== socket) return;
    } else if (result.kind !== 'done') return link.lose();
    onSignedIn();
  }

  /** An error about the connection itself, or a refused sign-in. */
  function onError(error: HostError) {
    const ends = error.code === 'device_removed' || error.code === 'version_mismatch';
    const signingIn = handshake.step !== 'done';
    const crowded = error.code === 'too_many_connections';
    if (!crowded && (ends || signingIn)) link.refuse(error);
    else link.lose(crowded);
  }

  function receive(data: unknown) {
    const message = parseHostMessage(data);
    if (!target) return;
    if (message === null) {
      events.invalid();
      link.lose();
      return;
    }
    link.heard();
    if (message === 'unknown') return;
    if (message.type === 'error') {
      onError(message.error);
    } else if (handshake.step === 'hello') {
      if (message.type === 'hello') onHello(message, target);
      else link.lose();
    } else if (handshake.step === 'auth') {
      if (message.type !== 'reply' || message.id !== handshake.id) return;
      if (message.error) onError(message.error);
      else onAuthReply(message.result);
    } else if (message.type === 'reply') {
      if (message.error?.code === 'device_removed') return link.refuse(message.error);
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
    if (link.state().phase !== 'connected' || !socket || !allows(features, op)) {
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
      link.lose();
    }
  }

  return {
    state: link.state,
    lastReceivedAt: link.lastReceivedAt,
    get features() {
      return link.state().phase === 'connected' ? features : [];
    },
    send,
    connect(next: Target) {
      target = next;
      link.connect();
    },
    /** Returns whether a sign-in or a pairing was with the computer. */
    disconnect(): boolean {
      const asked = handshake.step === 'auth';
      target = null;
      link.disconnect();
      return asked;
    },
    /** The user asks to try again, also after most refusals. */
    retry() {
      const state = link.state();
      if (!target || auth()?.kind === 'pair' || state.phase === 'connected') return;
      if (state.phase === 'refused' && state.refusal.code === 'device_removed') return;
      link.connect();
    },
    setForeground: link.setForeground,
    setOnline: link.setOnline,
  };
}
