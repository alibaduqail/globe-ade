// One connection that is kept up: every retry, ping and limit, and what the
// background and the network do to it. What is said over it is not here. The
// rules are a small rewrite of T3 Code's; see THIRD_PARTY.md.
//
// No timer runs while the app is in the background: Android stops them there.
// Coming forward looks at how long the app was away and acts then.

export const TIMINGS = {
  lostRetry: 250,
  backoffFirst: 1_000,
  backoffMax: 15_000,
  stableAfter: 5_000,
  crowdedMax: 300_000,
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

/** Why no retry will happen until the user acts. */
export type Refusal = { code: string; message: string; update?: 'app' | 'computer' };

export type ConnectionState =
  | { phase: 'stopped' }
  | { phase: 'connecting' }
  | { phase: 'connected' }
  | { phase: 'waiting'; retryAt: number }
  | { phase: 'offline' }
  | { phase: 'refused'; refusal: Refusal };

export type LinkDeps = { clock: Clock; random(): number };

export type LinkRules<Data> = {
  /** Opens one socket. A close with a refusal ends the retries. */
  open(events: {
    message(data: Data): void;
    activity(): void;
    close(refusal?: Refusal): void;
  }): { close(): void };
  message(data: Data): void;
  /** Asks for a sign of life. `answered` is for when it came over this socket. */
  ping(answered: () => void): void;
  /** A regular heartbeat succeeded while this link is active. */
  pong?(): void;
  /** The socket is gone. What it returns runs once the new state is known. */
  ended(): () => void;
  state(state: ConnectionState): void;
  /** Why an attempt that failed is not to be repeated by itself. */
  final?(): Refusal | null;
  /** A pause between attempts that is always the same, while it is not `null`. */
  steady?(): number | null;
  /** A direct connection may retry despite an offline report from the OS. */
  retryOffline?(): boolean;
  timings?: { ping: number; silence: number };
};

type Timer = 'open' | 'retry' | 'ping' | 'silence' | 'probe';

export function createLink<Data>({ clock, random }: LinkDeps, rules: LinkRules<Data>) {
  const timings = { ...TIMINGS, ...rules.timings };
  let state: ConnectionState = { phase: 'stopped' };
  let wanted = false;
  let socket: { close(): void } | null = null;
  /** Events from an older socket carry an older number and are ignored. */
  let generation = 0;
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

  const final = () => rules.final?.() ?? null;

  function setState(next: ConnectionState) {
    state = next;
    rules.state(next);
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
    const old = socket;
    socket = null;
    old?.close();
    return rules.ended();
  }

  function refuse(refusal: Refusal) {
    const tell = drop();
    setState({ phase: 'refused', refusal });
    tell();
  }

  function start() {
    if (!wanted) return;
    const tell = drop();
    if (!foreground) {
      setState({ phase: 'waiting', retryAt: clock.now() });
      tell();
      return;
    }
    const mine = generation;
    setState({ phase: 'connecting' });
    tell();
    if (mine !== generation) return;
    after('open', timings.open, lose);
    try {
      const opened = rules.open({
        message: (data) => mine === generation && rules.message(data),
        activity: () => {
          if (mine !== generation) return;
          if (probing) {
            probing = false;
            cancel('probe');
            if (foreground) keepAlive();
          } else {
            heard();
          }
        },
        close(refusal) {
          if (mine !== generation) return;
          if (refusal) refuse(refusal);
          else lose();
        },
      });
      // It may have been given up while it was opening.
      if (mine === generation) socket = opened;
      else opened.close();
    } catch {
      if (mine === generation) lose();
    }
  }

  /** The socket is gone, or has to go. */
  function lose(crowded = false) {
    if (!wanted) return;
    const refusal = state.phase === 'connected' ? null : final();
    if (refusal) return refuse(refusal);
    // A probe fails when the app comes back, so the next socket opens at once.
    if (probing) {
      resetBackoff();
      start();
      return;
    }
    const lostSession = state.phase === 'connected';
    if (lostSession && rules.retryOffline?.()) online = true;
    if (lostSession && clock.now() - connectedAt >= timings.stableAfter) resetBackoff();
    const tell = drop();
    if (!online) {
      goOffline();
    } else if (!foreground) {
      setState({ phase: 'waiting', retryAt: clock.now() });
    } else {
      const delay = nextDelay(lostSession && !crowded, crowded);
      after('retry', delay, start);
      setState({ phase: 'waiting', retryAt: clock.now() + delay });
    }
    tell();
  }

  function goOffline() {
    cancel('retry');
    if (foreground && rules.retryOffline?.()) after('retry', timings.offlineRetry, start);
    setState({ phase: 'offline' });
  }

  function nextDelay(lostSession: boolean, crowded: boolean): number {
    const steady = rules.steady?.() ?? null;
    if (steady !== null) return steady;
    if (lostSession && !quickRetryUsed) {
      quickRetryUsed = true;
      return timings.lostRetry;
    }
    const ceiling = Math.min(crowded ? timings.crowdedMax : timings.backoffMax, timings.backoffFirst * 2 ** (rung + 1));
    rung += 1;
    return (ceiling / 2) * (1 + random());
  }

  /** Pings, and gives up on an other side that says nothing. */
  function keepAlive() {
    after('silence', timings.silence, lose);
    after('ping', timings.ping, function ping() {
      // Scheduled first, so that a send that fails cancels it with the rest.
      after('ping', timings.ping, ping);
      const mine = generation;
      rules.ping(() => {
        if (mine === generation && foreground) rules.pong?.();
      });
    });
  }

  /** Keeps the socket only if it answers quickly. */
  function probe() {
    cancel('ping');
    cancel('silence');
    probing = true;
    after('probe', timings.probe, lose);
    const mine = generation;
    rules.ping(() => {
      if (mine !== generation || !probing) return;
      probing = false;
      cancel('probe');
      if (foreground) keepAlive();
    });
  }

  function heard() {
    if (state.phase !== 'connected') return;
    lastReceivedAt = clock.now();
    if (foreground && !probing) after('silence', timings.silence, lose);
  }

  return {
    state: () => state,
    lastReceivedAt: () => lastReceivedAt,
    /** Starts over, with whatever `open` leads to now. */
    connect() {
      wanted = true;
      resetBackoff();
      start();
    },
    disconnect() {
      wanted = false;
      const tell = drop();
      setState({ phase: 'stopped' });
      tell();
    },
    refuse,
    lose,
    /** What was said so far is enough to call this connected. */
    ready() {
      cancel('open');
      connectedAt = clock.now();
      lastReceivedAt = connectedAt;
      const mine = generation;
      setState({ phase: 'connected' });
      if (mine === generation && foreground) keepAlive();
    },
    /** Something arrived. */
    heard,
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
        if (away > timings.silence && rules.retryOffline?.()) start();
        else if (probing || away > timings.longBackground) probe();
        else keepAlive();
      } else if (state.phase === 'waiting' || state.phase === 'offline') {
        start();
      } else if (state.phase === 'connecting') {
        if (final()) after('open', timings.open, lose);
        else start();
      }
    },
    /** Also called when the network changes while staying online. */
    setOnline(next: boolean) {
      const returned = next && !online;
      online = next;
      if (!foreground) return;
      if (state.phase === 'connected') {
        // Offline reports are often wrong, so the socket gets to prove it.
        if (!probing) probe();
        return;
      }
      if (!next) {
        if (state.phase !== 'waiting') return;
        goOffline();
        return;
      }
      resetBackoff();
      if (state.phase === 'waiting' || state.phase === 'offline') start();
      else if (state.phase === 'connecting' && (returned || rules.retryOffline?.()) && !final()) start();
    },
  };
}

export type Link = ReturnType<typeof createLink>;
