// What the screens show, worked out without a screen: order, labels and which
// buttons make sense. No function here has a side effect.

import type { Act, ActReply } from './acts.ts';
import type { ClientState, ThreadView } from './client.ts';
import type { ConnectionState, Refusal } from './connection.ts';
import type { OutboxItem } from './outbox.ts';
import type {
  Answer,
  ModelGroup,
  ModelRef,
  OpenRequest,
  Permissions,
  Settings,
  Status,
  Thread,
  ThreadState,
  Turn,
} from './protocol.ts';
import { isRunning, mainThreads } from './threads.ts';

// Characters that draw nothing, look like a space, or reorder the text around
// them. In a command they can hide what it does.
const HIDDEN =
  /[\u0000-\u0008\u000b-\u001f\u007f-\u00a0\u00ad\u034f\u061c\u115f\u1160\u1680\u17b4\u17b5\u180e\u2000-\u200f\u2028-\u202f\u205f-\u206f\u3000\u3164\ufeff\uffa0]|\udb40[\udc00-\udc7f]/g;

/** `text` with every hidden character written out, such as `⟨U+202E⟩`. */
export function visible(text: string): string {
  return text.replace(HIDDEN, (found) => {
    const code = found.codePointAt(0)!.toString(16).toUpperCase().padStart(4, '0');
    return `⟨U+${code}⟩`;
  });
}

export type Field = { name: string | null; value: string };

/** The whole input of a permission request. Text stays as it is, line by line. */
export function inputFields(input: unknown): Field[] {
  const show = (value: unknown) =>
    visible(typeof value === 'string' ? value : (JSON.stringify(value, null, 2) ?? ''));
  if (typeof input !== 'object' || input === null || Array.isArray(input)) {
    return [{ name: null, value: show(input) }];
  }
  const fields = Object.entries(input).map(([name, value]) => ({
    name: visible(name),
    value: show(value),
  }));
  return fields.length ? fields : [{ name: null, value: '{}' }];
}

export function providerName(provider: string): string {
  if (provider === 'claude') return 'Claude';
  if (provider === 'codex') return 'Codex';
  return visible(provider);
}

export type Section = { title: 'Needs you' | 'Running' | 'Recent' | 'Settled'; data: Thread[] };
export type ThreadFilter = 'All threads' | 'Unread' | 'Pinned' | 'Needs you' | 'Running';

/**
 * The main list and a folded Settled group. Older hosts can also send
 * archived threads, which the phone cannot open.
 */
export function sections(
  threads: Thread[],
  space: string | null,
  find = '',
  filter: ThreadFilter = 'All threads',
): Section[] {
  const wanted = find.trim().toLowerCase();
  const shown = threads.filter(
    (t) =>
      (!space || t.space === space) &&
      (filter !== 'Unread' || t.unread) &&
      (filter !== 'Pinned' || t.pinned) &&
      `${t.title}\n${t.branch ?? ''}`.toLowerCase().includes(wanted),
  );
  const main = mainThreads(shown);
  const latest = (a: Thread, b: Thread) => b.active_ms - a.active_ms;
  const groups: Section[] = [
    { title: 'Needs you', data: main.filter((t) => t.needs_attention) },
    { title: 'Running', data: main.filter((t) => !t.needs_attention && isRunning(t.state)) },
    { title: 'Recent', data: main.filter((t) => !t.needs_attention && !isRunning(t.state)) },
    { title: 'Settled', data: shown.filter((t) => t.settled && !t.archived).sort(latest) },
  ];
  const groupTitle = filter === 'Needs you' || filter === 'Running' ? filter : null;
  return groups.filter((group) => group.data.length > 0 && (!groupTitle || group.title === groupTitle));
}

/** The turn that Stop names: the one the agent works on now. */
export function runningTurn(turns: Turn[]): Turn | null {
  return turns.findLast((t) => t.state === 'running' || t.state === 'stopping') ?? null;
}

export type PromptAction = 'again' | 'edit' | 'discard';

export type PromptRow = {
  id: string;
  text: string;
  label: string;
  detail?: string;
  /** The label reports a problem. */
  warn: boolean;
  actions: PromptAction[];
};

function promptRow(item: OutboxItem, connected: boolean): PromptRow {
  const row = { id: item.id, text: item.message.text };
  const again: PromptAction[] = connected ? ['again'] : [];
  switch (item.state) {
    case 'sending':
      return { ...row, label: 'Sending…', warn: false, actions: [] };
    case 'queued':
      return { ...row, label: 'Queued', warn: false, actions: [] };
    case 'started':
      return { ...row, label: 'Started', warn: false, actions: ['discard'] };
    case 'not_sent':
      return {
        ...row,
        label: 'Not sent',
        detail: item.error?.message,
        warn: true,
        actions: [...again, 'edit', 'discard'],
      };
    case 'unknown':
      return {
        ...row,
        label: 'Unknown: it may have arrived',
        // The computer may never know, so there has to be a way on. Offline, it
        // may still have an answer.
        detail: 'Check the thread. Sending again can’t run it twice. Edited, it is a new prompt.',
        warn: true,
        actions: connected ? ['again', 'edit', 'discard'] : ['discard'],
      };
  }
}

/**
 * The prompt that asked for a thread with no turn yet. The computer may fail to
 * ready the folder after it has made the thread, and then this is the only copy
 * of the text.
 */
function firstPrompt(item: OutboxItem, view: ThreadView | undefined): PromptRow[] {
  if (view?.turns.length || view?.earlier) return [];
  const row = { id: item.id, text: item.message.text };
  const state = view?.live ? view.status?.state : undefined;
  if (!state || isRunning(state)) {
    return [{ ...row, label: 'Starting…', warn: false, actions: [] }];
  }
  return [{ ...row, label: 'Not sent', warn: true, actions: ['edit', 'discard'] }];
}

/** This thread's prompts on their way from this phone, oldest first. */
export function promptRows(
  outbox: ClientState['outbox'],
  thread: string,
  view: ThreadView | undefined,
  connected: boolean,
): PromptRow[] {
  return outbox.flatMap((item) => {
    const { message } = item;
    if (message.op === 'start_thread') {
      return item.thread === thread ? firstPrompt(item, view) : [];
    }
    if (message.op !== 'send_prompt' || message.thread !== thread) return [];
    if (view?.turns.some((turn) => turn.prompt_id === item.id)) return [];
    const row = promptRow(item, connected);
    if (item.state !== 'queued' || !view?.live || !view.status) return [row];
    const { paused, prompts } = view.status.queue;
    if (prompts.some((queued) => queued.id === item.id)) {
      return [{ ...row, label: paused ? 'Queued, paused on your computer' : 'Queued' }];
    }
    // Neither waiting nor run: someone took it out of the queue.
    return [
      {
        ...row,
        label: 'Removed from the queue on your computer',
        detail: view.earlier ? 'Or it ran before the turns shown here.' : undefined,
        warn: true,
        actions: ['edit', 'discard'],
      },
    ];
  });
}

/** Prompts that wait on the computer and were not sent from this phone. */
export function otherQueued(outbox: ClientState['outbox'], view: ThreadView | undefined) {
  const mine = new Set(outbox.map((item) => item.id));
  return view?.status?.queue.prompts.filter((p) => p.id === undefined || !mine.has(p.id)) ?? [];
}

/** New threads that have not started, so their text is not lost from sight. */
export function newThreadRows(outbox: ClientState['outbox'], connected: boolean): PromptRow[] {
  return outbox
    .filter((item) => item.message.op === 'start_thread' && item.state !== 'started')
    .map((item) => promptRow(item, connected));
}

/**
 * The text a denial takes with it. Only text written while this request was on
 * screen counts, so a half-typed prompt is never sent as an answer by surprise.
 */
export function denyText(draft: string, replyTo: string | null, request: string) {
  return replyTo === request && draft.trim() ? draft : undefined;
}

export function denyLabel(how: 'sent' | 'queued', text: string | undefined): string {
  if (text === undefined) return 'Deny';
  return how === 'sent' ? 'Deny and send' : 'Deny and queue';
}

/** The question a request puts to the user. */
export function requestTitle(request: OpenRequest, agent: string): string {
  return request.kind === 'permission'
    ? `Allow ${agent} to use ${visible(request.tool)}?`
    : `${agent} asks`;
}

/** Said aloud once the computer has taken an answer. */
export const TAKEN: Record<Answer['kind'], string> = {
  allow: 'Allowed',
  deny: 'Denied',
  choices: 'Answered',
};

/** What to say while nobody knows yet whether it arrived. */
export function lostNotice({ message }: Act): string {
  const what = message.op === 'stop' ? 'the turn was stopped' : 'your answer arrived';
  return `The connection dropped. Globe will check whether ${what}.`;
}

/**
 * Why an answer or a stop didn't count, or `null` if it did. After a dropped
 * connection the user can't know, so then it says that it did, too.
 */
export function replyNotice(reply: ActReply, what: 'answer' | 'stop'): string | null {
  if (reply.kind === 'result') {
    if (!reply.dropped) return null;
    return what === 'answer' ? 'Your answer arrived.' : 'The turn was stopped.';
  }
  const lead = what === 'answer' ? 'Your answer didn’t count.' : 'The turn wasn’t stopped.';
  if (reply.kind === 'not_sent') return `${lead} You’re offline.`;
  if (reply.kind === 'lost') {
    return what === 'answer'
      ? 'The connection dropped. Your answer may not have arrived.'
      : 'The connection dropped. Stop may not have arrived.';
  }
  if (reply.dropped && reply.error.code === 'outcome_unknown') {
    return what === 'answer'
      ? 'Your answer didn’t arrive. Answer again.'
      : 'Stop didn’t arrive. Press it again.';
  }
  if (reply.error.code === 'turn_ended') return null;
  if (reply.error.code === 'request_closed') {
    return `${lead} The request was already answered or withdrawn.`;
  }
  return `${lead} ${reply.error.message}`;
}

/**
 * What the user can do about a refusal, after its own message has been read.
 * It never says again what the message says, and is empty if that was enough.
 */
export function nextStep({ code, update }: Refusal): string {
  switch (code) {
    case 'version_mismatch':
      return update === 'app' ? 'Then open it again.' : 'Then try again here.';
    case 'bad_code':
    case 'pair_lost':
      return 'Then scan it, or type it here.';
    case 'too_many_attempts':
    case 'too_many_connections':
      return '';
    case 'unreachable':
      return 'Check that Tailscale is on for this phone and that Globe is open on your computer.';
    case 'wrong_host':
      return 'If you moved to another computer, unpair in Settings first.';
    case 'device_removed':
      return 'Show a new code on your computer.';
    case 'insecure':
      return 'Unpair, then pair with the link your computer shows.';
    case 'could_not_save':
      return 'Free some space on this phone first.';
    default:
      return 'Try again. If it keeps happening, restart Globe on your computer.';
  }
}

/** What a thread's heading says until the thread is up to date, if it is on its way. */
export function comingLabel(phase: ConnectionState['phase']): string | null {
  if (phase === 'connecting') return 'Connecting…';
  return phase === 'connected' ? 'Catching up…' : null;
}

/** Whether **Try now** can help. `late` once the wait has lasted a few seconds. */
export function canTryNow(phase: ConnectionState['phase'], late: boolean): boolean {
  return phase === 'waiting' || phase === 'offline' || (phase === 'connecting' && late);
}

/** Where a list stands: how far down, how tall its rows are, how tall it is. */
export type Place = { y: number; content: number; height: number };

/** How close to the last line counts as being at the end. */
const END = 40;

export const isAtEnd = ({ y, content, height }: Place) => content - y - height < END;

/**
 * Whether a list goes on following its end after a scroll that no finger is
 * holding. Rows that grow don't scroll, so they never change the answer. A
 * scroll up while nothing changed size is the user's: VoiceOver, or a tap on
 * the status bar.
 */
export function stillFollowing(following: boolean, before: Place, now: Place): boolean {
  if (isAtEnd(now)) return following || now.y > before.y;
  const resized = now.content !== before.content || now.height !== before.height;
  return following && (resized || now.y >= before.y);
}

/** The end of the thread counts as seen only while someone can be looking. */
export function sawEnd(at: {
  focused: boolean;
  active: boolean;
  atEnd: boolean;
  live: boolean;
  unread: boolean;
}): boolean {
  return at.focused && at.active && at.atEnd && at.live && at.unread;
}

export const sameModel = (a: ModelRef, b: ModelRef) =>
  a.provider === b.provider && a.id === b.id && a.backend === b.backend;

export function findModel(groups: ModelGroup[], ref: ModelRef) {
  return groups.flatMap((group) => group.models).find((m) => sameModel(m.model, ref));
}

/** The model's real name. Never "Default". */
export function modelName(groups: ModelGroup[], ref: ModelRef): string {
  return findModel(groups, ref)?.name ?? (ref.id ? visible(ref.id) : providerName(ref.provider));
}

export const capitalize = (word: string) => word.charAt(0).toUpperCase() + word.slice(1);

/** The effort that will run, by name, or `null` if the model has none. */
export function effortName(groups: ModelGroup[], settings: Settings): string | null {
  const effort = settings.effort ?? findModel(groups, settings.model)?.effort_if_unset;
  return effort ? capitalize(effort) : null;
}

/** Another model keeps the effort only if it has that level. */
export function withModel(groups: ModelGroup[], settings: Settings, model: ModelRef): Settings {
  const { effort, ...rest } = settings;
  const keeps = effort && findModel(groups, model)?.efforts.includes(effort);
  return { ...rest, model, ...(keeps ? { effort } : {}) };
}

export const PERMISSIONS = {
  manual: { label: 'Manual', meaning: 'You answer each request.' },
  auto: { label: 'Auto', meaning: 'The provider’s own reviewer answers.' },
  bypass: {
    label: 'Bypass permissions',
    meaning: 'Never asks, and can do anything you can, even merge and push.',
  },
} as const;

/**
 * What a thread's screen says about permissions. A reply that runs on other ones
 * than the next prompt gets both named, Manual too. Otherwise Manual, the mode a
 * thread starts on, goes unsaid. What was allowed on the computer is said
 * whatever the mode, since the mode alone would no longer be true.
 */
export function permissionNotes(
  status: Pick<Status,
    'settings' | 'running_permissions' | 'desktop_mode' | 'running_desktop_mode' | 'allowed_for_session'
  > | null,
) {
  if (!status) return [];
  const display = (mode: Permissions, detail: Status['desktop_mode']) =>
    mode === 'manual' && detail ? detail : mode;
  const note = (prefix: string, mode: ReturnType<typeof display>) => ({
    text: prefix + (mode === 'plan' ? 'Plan first' : mode === 'edits' ? 'Allow edits' : PERMISSIONS[mode].label),
    bypass: mode === 'bypass',
  });
  const next = display(status.settings.permissions, status.desktop_mode);
  const running = status.running_permissions &&
    display(status.running_permissions, status.running_desktop_mode);
  const notes =
    running && running !== next
      ? [note('This reply: ', running), note('Next: ', next)]
      : next === 'manual' && !status.allowed_for_session
        ? []
        : [note('', next)];
  if (status.allowed_for_session) {
    notes.push({ text: 'Some steps run without asking', bypass: false });
  }
  return notes;
}

/** The colors of the computer's states. */
export const STATE_COLORS: Record<ThreadState, string> = {
  preparing: '#c8bafb',
  running: '#9ed6ff',
  waiting: '#ffcc81',
  stopping: '#f4c779',
  error: '#ffaca9',
  failed: '#ffaca9',
  stopped: '#c7c3d1',
  done: '#a9e3c1',
  draft: '#ff9d4d',
  new: '#cecad9',
};

const HEX = /^#[0-9a-f]{6}$/i;

/** A space's two colors, checked. */
export function spaceColors(colors: string[] | undefined) {
  const [first, second] = colors ?? [];
  return {
    // Globe's first space, for a space that is gone or has colors this can't read.
    top: first && HEX.test(first) ? first : '#ffaf8c',
    bottom: second && HEX.test(second) ? second : '#bba6ff',
  };
}

/** How long ago, as short as a list row needs: `now`, `5m`, `2h`, `3d`. */
export function ago(at: number, now: number): string {
  if (at === 0) return '';
  const minutes = Math.floor(Math.max(0, now - at) / 60_000);
  if (minutes < 1) return 'now';
  if (minutes < 60) return `${minutes}m`;
  if (minutes < 24 * 60) return `${Math.floor(minutes / 60)}h`;
  return `${Math.floor(minutes / (24 * 60))}d`;
}

/** `3:42 PM` for today, and the date with it for any other day. */
export function timeLabel(at: number, now: number): string {
  const date = new Date(at);
  const time = date.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });
  if (date.toDateString() === new Date(now).toDateString()) return time;
  return `${date.toLocaleDateString([], { month: 'short', day: 'numeric' })}, ${time}`;
}

/** The computer keeps the pictures of a prompt and says only how many there are. */
export function picturesNote(count: number): string {
  if (count === 0) return '';
  return count === 1 ? '1 picture, on your computer' : `${count} pictures, on your computer`;
}
