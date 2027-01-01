// The direct connection to one Globe host over T3 protocol 2. It shares
// nothing with the paired computers or Globe Connect. What belongs to a
// session, a thread or a checkout goes as soon as that ends, and a change that
// may have arrived is never sent again.

import type { Clock } from '../connection.ts';
import { readJson, type Store } from '../storage.ts';
import { OPERATE, READ } from './access.ts';
import { DirectError, STREAM_ENDED, type DirectContext } from './context.ts';
import { createLauncher, type LaunchState } from './launch.ts';
import {
  isActive, prepend, readAnswers, readDetail, supervisable, updateShell,
  type Answers, type Detail, type Request, type Row, type Shell,
} from './projection.ts';
import { createRpc, type OpenWire, type Rpc } from './rpc.ts';
import {
  AccessError, HostError, bearer, describe, earlier, exchange, isOrigin, revoke, socketUrl, whoami,
  type Ask, type Grant, type Host,
} from './session.ts';

export type DirectDeps = {
  ask: Ask;
  open: OpenWire;
  clock: Clock;
  newId(): string;
  /** Protected storage of this phone. */
  secrets: Store;
  os: string;
  dev?: boolean;
};

type Saved = Host & { token: string; scopes: string[] };

export type Change = {
  kind: 'send' | 'stop' | 'answer';
  state: 'pending' | 'accepted' | 'uncertain' | 'failed';
  problem?: string;
};
type Sent = Change & { text?: string; messageId?: string; requestKey?: string; runId?: string };

export type DirectState = {
  /**
   * `none` has no computer. `paused` has one and no connection, because nothing
   * shows it. `offline` tries again by itself.
   */
  phase: 'none' | 'connecting' | 'online' | 'offline' | 'paused';
  message: string;
  host: Host | null;
  grant: Grant | null;
  /** Whether the pairing is still there after a restart. */
  kept: boolean;
  shell: Shell | null;
  selected: string | null;
  detail: Detail | null;
  threadProblem: string;
  loadingEarlier: boolean;
  draft: string;
  change: Change | null;
  /** The thread that is being written and not yet started. */
  launch: LaunchState;
  notice: string;
  context: DirectContext | null;
};

export const SAVED_KEY = 'globe.direct.v1';
const BACKOFF = { first: 1_000, most: 30_000 };
const UNCERTAIN = 'Globe didn’t confirm this. Look at the chat before you try again.';

const permissionKey = (grant: Grant | null) => JSON.stringify([grant?.sessionId, grant?.permissions]);
/** Everything about a thread that a prompt or a panel depends on. */
const placeKey = (row: Row) =>
  JSON.stringify([row.id, row.model, row.runtimeMode, row.interactionMode, row.branch, row.worktreePath]);

export function promptProblem(text: string): string {
  if (!text.trim()) return 'Write a message first.';
  if (text.includes('\0')) return 'Remove the null character before sending.';
  return text.trimStart().startsWith('/') ? 'Run slash commands in Globe on the computer.' : '';
}

export function createDirectClient(deps: DirectDeps) {
  const { ask, clock, secrets } = deps;
  const listeners = new Set<() => void>();
  const drafts = new Map<string, string>();
  const changes = new Map<string, Sent>();

  let saved: Saved | null = null;
  let restored = false;
  let kept = true;
  let phase: DirectState['phase'] = 'none';
  let message = '';
  let grant: Grant | null = null;
  let shell: Shell | null = null;
  let detail: Detail | null = null;
  let selected: string | null = null;
  let threadProblem = '';
  let notice = '';

  /** Only the latest attempt may go on. Anything that ends a connection adds one. */
  let attempt = 0;
  let rpc: Rpc | null = null;
  let threadStream: number | null = null;
  let page: object | null = null;
  let backoff = BACKOFF.first;
  let stopRetry = () => {};
  let stopExpiry = () => {};
  let holders = 0;
  let foreground = true;
  let panel: { key: string; context: DirectContext; end(): void } | null = null;

  const row = () => (selected === null ? undefined : shell?.threads.get(selected));
  const mayOperate = () => !!grant?.permissions.includes(OPERATE);
  const launcher = createLauncher({
    newId: deps.newId,
    changed,
    mayOperate,
    problem: promptProblem,
    place: () =>
      phase === 'online' && mayOperate() && shell && rpc
        ? { key: JSON.stringify([attempt, permissionKey(grant)]), shell, line: rpc }
        : null,
  });
  let state = read();

  function read(): DirectState {
    const change = selected === null ? undefined : changes.get(selected);
    return {
      phase, message, grant, kept, shell, selected, detail, threadProblem, notice,
      host: saved && { origin: saved.origin, environmentId: saved.environmentId, label: saved.label },
      loadingEarlier: page !== null,
      draft: (selected !== null && drafts.get(selected)) || '',
      change: change ? { kind: change.kind, state: change.state, problem: change.problem } : null,
      context: panel?.context ?? null,
      launch: launcher.read(shell),
    };
  }

  function changed() {
    syncPanel();
    state = read();
    for (const listener of [...listeners]) listener();
  }

  // ---- The panels of the open thread

  function checkout(): { key: string; cwd: string; thread: Row } | null {
    const now = row();
    if (phase !== 'online' || !grant || !shell || !now || !detail || threadProblem) return null;
    // The two streams must agree, and a thread in the making has no folder yet.
    if (placeKey(now) !== placeKey(detail.row) || now.status === 'preparing') return null;
    const cwd = now.worktreePath ?? shell.project.root;
    return { key: JSON.stringify([attempt, permissionKey(grant), shell.project.id, cwd, placeKey(now)]), cwd, thread: now };
  }

  function syncPanel() {
    const at = checkout();
    if (panel && panel.key === at?.key) return;
    const old = panel;
    panel = at && makePanel(at);
    notice = '';
    old?.end();
  }

  function makePanel({ key, cwd, thread }: NonNullable<ReturnType<typeof checkout>>) {
    const line = rpc!;
    const ends = new Set<() => void>();
    const moved = () => new DirectError('This thread changed. Open the tool again.', false);
    let live = true;
    const current = () => live && checkout()?.key === key;
    const context: DirectContext = Object.freeze({
      sessionId: grant!.sessionId,
      projectId: shell!.project.id,
      threadId: thread.id,
      cwd,
      worktreePath: thread.worktreePath,
      permissions: Object.freeze([...grant!.permissions]),
      current,
      request: (tag: string, payload: Record<string, unknown>) =>
        new Promise<unknown>((resolve, reject) => {
          if (!current()) return reject(moved());
          // The send itself can find the socket dead and end this panel.
          let call: number | null = null;
          const end = () => {
            ends.delete(end);
            line.interrupt(call);
            reject(new DirectError('This thread changed before Globe confirmed this.', true));
          };
          ends.add(end);
          call = line.send(
            tag,
            payload,
            (result) => {
              ends.delete(end);
              if ('error' in result) reject(result.error);
              else resolve(result.value);
            },
            () => {},
          );
        }),
      subscribe(tag, payload, onChunk, onError) {
        let open = true;
        let call: number | null = null;
        const stop = () => {
          if (!open) return;
          open = false;
          ends.delete(stop);
          line.interrupt(call);
        };
        const fail = (reason: string) => {
          if (!open) return;
          stop();
          onError(reason);
        };
        if (!current()) {
          void Promise.resolve().then(() => fail(moved().message));
          return stop;
        }
        ends.add(stop);
        call = line.send(
          tag,
          payload,
          (result) => fail('error' in result ? result.error.message : STREAM_ENDED),
          (value) => {
            if (!open || !current()) return;
            try {
              onChunk(value);
            } catch {
              // A panel's mistake must not end the connection that it shares.
              fail('This tool couldn’t read what Globe sent.');
            }
          },
        );
        return stop;
      },
      notice(text: string) {
        if (!current()) return;
        notice = String(text);
        changed();
      },
    } satisfies DirectContext);
    return {
      key,
      context,
      end() {
        live = false;
        for (const end of [...ends]) end();
      },
    };
  }

  // ---- The connection

  /** Ends the connection and everything that was read over it. */
  function drop(next: DirectState['phase'], text = '') {
    attempt += 1;
    stopRetry();
    const old = rpc;
    rpc = null;
    shell = detail = null;
    threadStream = page = null;
    threadProblem = '';
    launcher.disconnected();
    phase = next;
    message = text;
    // Before the calls end, so that nothing they start finds the old place.
    syncPanel();
    old?.close();
    changed();
  }

  /** What was typed and sent belongs to one session and its permissions. */
  function clearSession() {
    grant = null;
    selected = null;
    drafts.clear();
    changes.clear();
    launcher.clear();
  }

  function forget(text = '') {
    stopExpiry();
    saved = null;
    clearSession();
    backoff = BACKOFF.first;
    kept = true;
    try {
      secrets.delete(SAVED_KEY);
    } catch {
      text = 'This phone couldn’t delete its saved access. Remove the phone in Globe on the computer.';
    }
    drop('none', text);
  }

  const wanted = () => holders > 0 && foreground;

  function retry(text: string) {
    drop('offline', text);
    if (!wanted()) return drop('paused');
    stopRetry = clock.setTimeout(() => void connect(), backoff);
    backoff = Math.min(backoff * 2, BACKOFF.most);
  }

  async function connect(): Promise<void> {
    if (!saved) return;
    const from = saved;
    drop('connecting');
    const mine = attempt;
    try {
      // The token goes only to the computer that gave it.
      const host = await describe(ask, from.origin);
      if (mine !== attempt) return;
      if (host.environmentId !== from.environmentId) {
        return forget('Globe shares another project at this address now. Pair again to open it.');
      }
      from.label = host.label;
      const next = await whoami(ask, from.origin, from.token, from.scopes);
      if (mine !== attempt) return;
      const left = next.expires - clock.now();
      const expired = () => forget('This phone’s access has expired. Pair again with a new link.');
      if (left <= 0) return expired();
      stopExpiry();
      stopExpiry = clock.setTimeout(expired, left);
      if (permissionKey(next) !== permissionKey(grant)) clearSession();
      grant = next;
      const lost = () => {
        if (mine === attempt) retry('The connection was lost. Connecting again…');
      };
      const line = createRpc(clock, lost);
      rpc = line;
      let opened = false;
      const wire = deps.open(socketUrl(from.origin), bearer(from.token), {
        open() {
          if (mine !== attempt || opened) return;
          opened = true;
          watchShell(line, mine);
        },
        message: (data) => void (mine === attempt && line.receive(data)),
        close: lost,
      });
      if (mine !== attempt) return wire.close();
      line.start(wire);
      changed();
    } catch (error) {
      if (mine !== attempt) return;
      if (error instanceof AccessError) return forget(error.message);
      // Neither an address nor what the computer said is in these.
      retry(error instanceof HostError ? error.message : 'Can’t reach this computer. Trying again…');
    }
  }

  function watchShell(line: Rpc, mine: number) {
    line.send(
      'orchestration.subscribeShell',
      { requestCompletionMarker: true },
      () => {
        if (mine === attempt) retry('Globe isn’t sharing this project now. Trying again…');
      },
      (value) => {
        if (mine !== attempt) return;
        try {
          const event = value as { kind?: unknown; eventLogId?: unknown };
          if (event.kind === 'synchronized') {
            if (!shell || event.eventLogId !== shell.log) throw new Error();
            phase = 'online';
            message = '';
            backoff = BACKOFF.first;
          } else shell = updateShell(shell, value);
        } catch {
          return retry('This phone couldn’t read what Globe sent. Connecting again…');
        }
        if (phase !== 'online') return;
        launcher.seen(shell!);
        if (selected !== null && !row()) {
          leaveThread();
          threadProblem = 'This thread is no longer on the computer.';
        } else if (selected !== null && threadStream === null && !threadProblem) watchThread(selected);
        changed();
      },
    );
  }

  function leaveThread() {
    const old = threadStream;
    threadStream = null;
    detail = null;
    page = null;
    threadProblem = '';
    rpc?.interrupt(old);
  }

  function watchThread(thread: string) {
    const line = rpc!;
    const mine = attempt;
    const here = () => mine === attempt && selected === thread && threadStream === call;
    const fail = () => {
      leaveThread();
      threadProblem = 'This thread can’t be shown now.';
      changed();
    };
    const call: number | null = line.send(
      'orchestration.subscribeThread',
      { threadId: thread, requestCompletionMarker: true, acceptBoundedSnapshot: true },
      () => here() && fail(),
      (value) => {
        if (!here()) return;
        try {
          const event = value as { kind?: unknown; eventLogId?: unknown };
          if (event.kind === 'synchronized') {
            if (!detail || event.eventLogId !== shell!.log) throw new Error();
          } else detail = readDetail(detail, value, thread, shell!.project.id);
        } catch {
          return fail();
        }
        reconcile(thread);
        changed();
      },
    );
    // A socket that died on this very call has already moved on.
    if (mine === attempt) threadStream = call;
  }

  // ---- What the person does in a thread

  function supervised(): { now: Row; at: Detail } | null {
    const now = row();
    if (phase !== 'online' || !grant?.permissions.includes(OPERATE) || !now || !detail) return null;
    const same = placeKey(now) === placeKey(detail.row);
    const safe = now.runtimeMode === 'approval-required' && supervisable(now.model) && !now.snoozed;
    return same && safe ? { now, at: detail } : null;
  }

  function activeRun(): string | null {
    const open = supervised();
    const run = open?.now.activeRunId;
    return run && !open.now.stopping && isActive(open.at.runs.get(run)) ? run : null;
  }

  function request(): Request | null {
    const run = activeRun();
    if (!run || row()?.status !== 'waiting' || detail?.runs.get(run) !== 'waiting') return null;
    return detail.requests.find((one) => one.runId === run) ?? null;
  }

  /** What a button was drawn for. A press on an older one does nothing. */
  function target(): string | null {
    const open = supervised();
    return open && JSON.stringify([attempt, placeKey(open.now), open.now.latestRunId, open.now.activeRunId]);
  }

  function canSend(): boolean {
    const open = supervised();
    return (
      !!open && !changes.has(open.now.id) && open.now.activeRunId === null && !open.at.requests.length &&
      ['completed', 'interrupted', 'failed', 'idle'].includes(open.now.status) &&
      ![...open.at.runs.values()].some(isActive)
    );
  }

  /** Why there is nothing to write into, or null. */
  function sendProblem(): string | null {
    const now = row();
    if (phase !== 'online' || !now || !detail) return null;
    if (!grant?.permissions.includes(OPERATE)) return 'This phone can only read here.';
    if (now.runtimeMode !== 'approval-required') {
      return 'This chat runs steps without asking. Go on with it in Globe on the computer.';
    }
    if (!supervisable(now.model)) return 'This agent takes messages only on the computer.';
    return now.snoozed ? 'This chat is snoozed. Wake it on the computer first.' : null;
  }

  function dispatch(body: Record<string, unknown>, sent: Sent): boolean {
    const thread = selected!;
    changes.set(thread, sent);
    rpc!.send('orchestration.dispatchCommand', { commandId: deps.newId(), threadId: thread, ...body }, (result) => {
      if (changes.get(thread) !== sent) return;
      const value = 'value' in result ? (result.value as { sequence?: unknown } | null) : null;
      if (Number.isSafeInteger(value?.sequence)) confirmed(thread, sent);
      else if ('error' in result && !result.error.uncertain) {
        sent.state = 'failed';
        sent.problem = result.error.message;
      } else {
        sent.state = 'uncertain';
        sent.problem = UNCERTAIN;
      }
      reconcile(thread);
      changed();
    });
    changed();
    return true;
  }

  function confirmed(thread: string, sent: Sent) {
    if (sent.kind !== 'send') {
      sent.state = 'accepted';
      return;
    }
    // What was typed since then stays.
    if (drafts.get(thread) === sent.text) drafts.delete(thread);
    changes.delete(thread);
  }

  /** What the thread itself shows settles what no reply did. */
  function reconcile(thread: string) {
    const sent = changes.get(thread);
    if (!sent || !detail || detail.row.id !== thread || sent.state === 'pending') return;
    if (sent.kind === 'send') {
      if (detail.items.some((item) => item.messageId === sent.messageId)) confirmed(thread, sent);
    } else if (sent.kind === 'stop') {
      if (!isActive(detail.runs.get(sent.runId!))) changes.delete(thread);
    } else if (!detail.requests.some((one) => one.key === sent.requestKey)) changes.delete(thread);
  }

  return {
    getState: () => state,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },

    /** Connects while a screen shows this. The returned function lets go. */
    hold() {
      holders += 1;
      if (!restored) restore();
      if (wanted() && phase === 'paused') void connect();
      let held = true;
      return () => {
        if (!held) return;
        held = false;
        holders -= 1;
        if (!wanted() && saved) drop('paused');
      };
    },

    setForeground(front: boolean) {
      if (front === foreground) return;
      foreground = front;
      if (!saved) return;
      if (!wanted()) drop('paused');
      else if (phase === 'paused') void connect();
    },

    retry() {
      if (!wanted() || (phase !== 'offline' && phase !== 'paused')) return;
      backoff = BACKOFF.first;
      void connect();
    },

    /** Who answers there. The code stays on this phone. */
    async look(at: string): Promise<Host | { problem: string }> {
      try {
        return await describe(ask, at);
      } catch (error) {
        return { problem: error instanceof HostError ? error.message : 'Can’t reach this address over HTTPS.' };
      }
    },

    /** Trades the code for access. It works once, so a lost reply needs a new link. */
    async pair(host: Host, code: string, scopes: readonly string[]): Promise<string | null> {
      if (saved) return 'Disconnect this phone from its computer first.';
      if (!scopes.includes(READ)) return 'Reading chats is part of every pairing.';
      const mine = ++attempt;
      try {
        // Somebody else may answer there by now.
        const again = await describe(ask, host.origin);
        if (again.environmentId !== host.environmentId) return 'Another computer answered. Check the address.';
        if (mine !== attempt) return 'Pairing was cancelled.';
        const token = await exchange(ask, host.origin, code, scopes, deps.os);
        if (mine !== attempt) return 'Pairing was cancelled. Get a new link to try again.';
        clearSession();
        saved = { ...again, token, scopes: [...scopes] };
      } catch (error) {
        if (error instanceof AccessError || error instanceof HostError) return error.message;
        return 'Pairing was interrupted. Get a new pairing link and try again.';
      }
      try {
        secrets.set(SAVED_KEY, JSON.stringify(saved));
        kept = true;
      } catch {
        kept = false;
      }
      restored = true;
      if (wanted()) void connect();
      else drop('paused');
      return null;
    },

    cancelPairing() {
      if (!saved) attempt += 1;
    },

    /** Forgets the computer at once. Resolves with whether it ended the access too. */
    async disconnect(): Promise<boolean> {
      const old = saved;
      forget();
      return !old || revoke(ask, old.origin, old.token);
    },

    select(thread: string | null) {
      if (thread === selected) return;
      leaveThread();
      selected = thread;
      if (thread !== null && phase === 'online') {
        if (row()) watchThread(thread);
        else threadProblem = 'This thread is no longer on the computer.';
      }
      changed();
    },

    reloadThread() {
      if (phase !== 'online' || selected === null || !row()) return;
      leaveThread();
      watchThread(selected);
      changed();
    },

    async loadEarlier() {
      const from = detail;
      if (!saved || !from?.cursor || page) return;
      const mine = (page = {});
      changed();
      try {
        const data = await earlier(ask, saved.origin, saved.token, from.row.id, from.cursor);
        if (page === mine && detail?.cursor === from.cursor) detail = prepend(detail, data);
      } catch (error) {
        if (page !== mine) return;
        if (error instanceof AccessError) return forget(error.message);
        notice = 'Couldn’t load earlier messages. Try again.';
      } finally {
        if (page === mine) {
          page = null;
          changed();
        }
      }
    },

    write(text: string) {
      if (selected === null || !grant?.permissions.includes(OPERATE)) return;
      if (text) drafts.set(selected, text);
      else drafts.delete(selected);
      changed();
    },

    target,
    canSend,
    sendProblem,
    activeRun,
    request,
    /** Writing and starting a new thread. */
    launch: launcher.actions,

    send(from: string | null): boolean {
      const text = (selected !== null && drafts.get(selected)) || '';
      const open = supervised();
      if (!open || from !== target() || !canSend() || promptProblem(text)) return false;
      const messageId = deps.newId();
      const { model } = open.now;
      return dispatch(
        {
          type: 'message.dispatch', messageId, text, createdBy: 'user', creationSource: 'mobile', attachments: [],
          // A shared agent needs the exact model that the computer published.
          ...(model!.instanceId.startsWith('orbitAcp-') && { modelSelection: model }),
          dispatchMode: { type: 'start_immediately' }, deliveryIntent: 'auto',
        },
        { kind: 'send', state: 'pending', text, messageId },
      );
    },

    stop(from: string | null): boolean {
      const runId = activeRun();
      if (!runId || from !== target() || changes.has(selected!)) return false;
      return dispatch({ type: 'run.interrupt', runId, holdQueue: true }, { kind: 'stop', state: 'pending', runId });
    },

    /** `key` is the request that was on screen. */
    answer(key: string, given: 'accept' | 'decline' | Answers): boolean {
      const asked = request();
      if (!asked || asked.key !== key || changes.has(selected!)) return false;
      let fields: Record<string, unknown>;
      if (asked.kind === 'approval') {
        if (typeof given !== 'string' || !asked.decisions.includes(given)) return false;
        fields = { decision: given };
      } else {
        const answers = typeof given === 'string' ? null : readAnswers(asked.questions, given);
        if (!answers) return false;
        fields = { answers };
      }
      return dispatch(
        { type: 'runtime-request.respond', requestId: asked.id, ...fields },
        { kind: 'answer', state: 'pending', requestKey: key },
      );
    },

    /** Puts away a problem that was read. */
    dismiss() {
      const sent = selected === null ? undefined : changes.get(selected);
      if (sent?.problem) changes.delete(selected!);
      changed();
    },

    dismissNotice() {
      notice = '';
      changed();
    },
  };

  function restore() {
    let found: Saved | null;
    try {
      // A locked phone throws here. Then it is read the next time.
      if (secrets.get(SAVED_KEY) === null) {
        restored = true;
        return;
      }
      found = readJson<Saved>(secrets, SAVED_KEY);
    } catch {
      return;
    }
    restored = true;
    const whole =
      found && [found.origin, found.environmentId, found.label, found.token].every((one) => typeof one === 'string') &&
      Array.isArray(found.scopes) && isOrigin(found.origin, deps.dev);
    if (!whole) return;
    saved = found;
    phase = 'paused';
    state = read();
  }
}

export type DirectClient = ReturnType<typeof createDirectClient>;
