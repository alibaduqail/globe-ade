// What the message boards show, worked out without a screen: who is talking,
// what waits for the user, and which posts belong together. No side effects.
// The computer's window draws the same in `crates/globe/src/shell/board/`.

import type { Act, ActReply } from './acts.ts';
import type { ComputerState } from './client.ts';
import { blocks } from './markdown.ts';
import type { OutboxItem } from './outbox.ts';
import { visible, type PromptAction, type PromptRow } from './present.ts';
import type { Author, Board, BoardTask, Post, TaskState } from './protocol.ts';

// ----- who and how -----

export const TASK_STATES: Record<TaskState, { name: string; color: string }> = {
  assigned: { name: 'Waiting to start', color: '#929298' },
  working: { name: 'Working', color: '#4ad58c' },
  ready: { name: 'Ready for review', color: '#ffb84d' },
  blocked: { name: 'Blocked', color: '#ff7a7d' },
  done: { name: 'Done', color: '#929298' },
  dropped: { name: 'Dropped', color: '#929298' },
  unknown: { name: '', color: '#929298' },
};

/** What a task does now, which is a moment ahead of its state before it has a thread. */
export function doing({ state, thread }: BoardTask): string {
  return state === 'working' && thread === undefined ? 'Starting' : TASK_STATES[state].name;
}

/** What a post says that a task became. */
export const movedTo = (state: TaskState) =>
  state === 'assigned' ? 'Sent back' : TASK_STATES[state].name;

export const isOpen = ({ state }: BoardTask) => state !== 'done' && state !== 'dropped';

/** The name of an agent, of the user or of Globe. It comes from other people. */
export const nameOf = ({ kind, name }: Author) => visible(name) || (kind === 'user' ? 'You' : 'Agent');

/** A post where Markdown is not drawn. */
export const plain = (text: string) => visible(text).replace(/\*\*|`/g, '');

export const REACTIONS = ['👍', '✅', '❤️', '😂', '🎉', '👎'] as const;

export function badgeLetter(by: Author): { letter: string; color: string } {
  const name = nameOf(by);
  const title = name.replace(/^(ChatGPT dot|Grok Bot|\S+)\s+/, '');
  const handle = name.toLowerCase().replace(/\s+\(\d+\)$/, '')
    .split(/[^a-z0-9_]+/).filter(Boolean).join('-');
  const colors = ['#246a4d', '#9b461f', '#3955a7', '#85427d', '#22666b', '#9a3646'];
  let index = 0;
  for (const char of handle) index = (index * 31 + char.charCodeAt(0)) % colors.length;
  return { letter: (/[\p{L}\p{N}]/u.exec(title)?.[0] ?? '?').toUpperCase(), color: colors[index]! };
}

/** For an agent without a logo here, the letter is its provider's. */
export function initial(by: Author): string {
  const word = (by.kind !== 'user' && by.provider) || nameOf(by);
  return (/[\p{L}\p{N}]/u.exec(word)?.[0] ?? '?').toUpperCase();
}

export function replies(count: number): string {
  if (count === 0) return 'No replies';
  return count === 1 ? '1 reply' : `${count} replies`;
}

export function mainState({ main, paused }: Board): string {
  if (paused) return 'Paused';
  return { idle: 'Idle', running: 'Working', waiting: 'Waits for you', unknown: '' }[main.state];
}

// ----- what waits for the user -----

/** The mentions that were on this phone's screen, by space. */
export type Seen = Readonly<Record<string, readonly number[]>>;

export type Need =
  | { type: 'question'; at: number; question: Board['questions'][number] }
  | { type: 'mention'; at: number; mention: Board['mentions'][number] }
  /** The agent's own chat asks for a permission or an answer. */
  | { type: 'chat'; at: null; by: Author; thread: string; title: string | null };

/** Oldest first, and the chats before the posts, because an agent stands still there. */
export function needs(board: Board, seen: Seen): Need[] {
  const { main, tasks, questions, mentions, space } = board;
  const posts: (Need & { at: number })[] = [
    ...questions.map((question) => ({ type: 'question' as const, at: question.id, question })),
    ...mentions
      .filter(({ id }) => !seen[space]?.includes(id))
      .map((mention) => ({ type: 'mention' as const, at: mention.id, mention })),
  ];
  const chats: Need[] = tasks.flatMap(({ needs_attention, thread, by, title }) =>
    needs_attention && thread ? [{ type: 'chat', at: null, by, thread, title: visible(title) }] : [],
  );
  if (main.state === 'waiting' && main.thread) {
    chats.unshift({ type: 'chat', at: null, by: main.by, thread: main.thread, title: null });
  }
  return [...chats, ...posts.sort((a, b) => a.at - b.at)];
}

export const badge = (count: number) => (count > 99 ? '99+' : String(count));

/** Whether a text is too long for a card, so that its own place has to show the rest. */
export const isLong = (text: string) =>
  text.endsWith('…') || text.length > 300 || text.split('\n').length > 6;

// ----- the posts of a place -----

export type PostLine =
  | { type: 'day'; key: string; label: string }
  | { type: 'note'; key: string; text: string }
  /** What the agent of this task was told. */
  | { type: 'prompt'; key: string; heading: string; post: Post }
  | {
      type: 'post';
      key: string;
      post: Post;
      /** It follows something by the same author, whose picture and name are enough. */
      joined: boolean;
      time: string;
      /** It mentions the user. */
      forYou: boolean;
    };

const JOIN_MS = 5 * 60_000;

const clock = (at: number) =>
  new Date(at).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });

const postTime = (at: number) =>
  `${new Date(at).toLocaleDateString('en-US', { month: 'numeric', day: 'numeric', year: '2-digit' })}, ${clock(at)}`;

export function dayName(at: number, now: number): string {
  const day = new Date(at).toDateString();
  if (day === new Date(now).toDateString()) return 'Today';
  const before = new Date(now);
  before.setDate(before.getDate() - 1);
  if (day === before.toDateString()) return 'Yesterday';
  return new Date(at).toLocaleDateString([], { weekday: 'long', month: 'long', day: 'numeric' });
}

/** `3:42 PM`, and the day with it if it wasn't today. */
export const whenLabel = (at: number, now: number) =>
  dayName(at, now) === 'Today' ? clock(at) : `${dayName(at, now)}, ${clock(at)}`;

const sameAuthor = (a: Author, b: Author) =>
  a.kind === b.kind && a.name === b.name && a.provider === b.provider && a.model === b.model;

export function mentions(text: string, username: string): boolean {
  if (!username) return false;
  // A name has only letters, digits, `-` and `_`, so it needs no escaping.
  return new RegExp(`(^|[^a-z0-9_-])@${username}(?![a-z0-9_-])`, 'i').test(text);
}

/** The lines of a place, oldest first. `task` is the one that it belongs to. */
export function postLines(
  posts: Post[],
  username: string,
  task: BoardTask | undefined,
  now: number,
): PostLine[] {
  const lines: PostLine[] = [];
  let before: Post | null = null;
  let day = '';
  for (const post of posts) {
    if (post.kind === 'answer') continue;
    const { id, at_ms: at, by, kind, text } = post;
    const today = new Date(at).toDateString();
    if (today !== day) {
      day = today;
      before = null;
      lines.push({ type: 'day', key: `day-${id}`, label: dayName(at, now) });
    }
    if (kind === 'note' || kind === 'unknown' || (kind === 'state' && !text)) {
      before = null;
      lines.push({ type: 'note', key: `${id}`, text: `${kind === 'state' ? movedTo(post.state) : visible(text)} · ${clock(at)}` });
    } else if (kind === 'task' && task) {
      before = null;
      const to = nameOf(task.by);
      const heading = `Prompt from ${nameOf(by)} to ${to} · ${clock(at)}`;
      lines.push({ type: 'prompt', key: `${id}`, heading, post });
    } else {
      // What a task became stands beside the name.
      const joined: boolean =
        before !== null && !post.details?.reply && sameAuthor(before.by, by) && at - before.at_ms < JOIN_MS;
      const forYou = !post.removed && (kind === 'question' || (by.kind !== 'user' &&
        (post.details ? !!post.details.for_you : mentions(text, username))));
      lines.push({ type: 'post', key: `${id}`, post, joined, time: postTime(at), forYou });
      before = post;
    }
  }
  return lines;
}

const START = { chars: 2200, lines: 26 };

/** A post as Markdown blocks, and how many of them a long one shows at first. */
export function postBlocks(by: Author, text: string): { raws: string[]; start: number } {
  const plain = text.trim().replace(/\r\n?/g, '\n');
  // Nobody else's words can hide some of themselves.
  const { raws } = blocks(by.kind === 'user' ? plain : visible(plain));
  let chars = 0;
  let lines = 0;
  let start = 0;
  while (start < raws.length && (start === 0 || (chars < START.chars && lines < START.lines))) {
    chars += raws[start]!.length;
    lines += raws[start]!.split('\n').length;
    start += 1;
  }
  return { raws, start };
}

/** How a question stands. Only one that the board lists can still be answered. */
export type Answering =
  | { state: 'open' | 'skipped' }
  /** On its way from this phone. */
  | { state: 'sending' | 'chosen'; choice: number };

export function answering(
  id: number,
  choice: number | undefined,
  board: Board | undefined,
  acts: readonly Act[],
): Answering {
  if (choice !== undefined) return { state: 'chosen', choice };
  for (const { message } of acts) {
    if (message.op === 'choose' && message.space === board?.space && message.question === id) {
      return { state: 'sending', choice: message.choice };
    }
  }
  return { state: board?.questions.some((one) => one.id === id) ? 'open' : 'skipped' };
}

/** What to say after a choice, or `null` if the button says enough. */
export function chooseNotice(reply: ActReply): string | null {
  const lead = 'Your choice didn’t count.';
  if (reply.kind === 'result') return null;
  if (reply.kind === 'not_sent') return `${lead} You’re offline.`;
  if (reply.kind === 'lost') return 'The connection dropped. Your choice may not have arrived.';
  if (reply.error.code === 'outcome_unknown') return 'Your choice didn’t arrive. Choose again.';
  return `${lead} ${visible(reply.error.message)}`;
}

/** This place's posts on their way from this phone, oldest first. */
export function pendingPosts(
  outbox: readonly OutboxItem[],
  space: string,
  task: number | undefined,
  connected: boolean,
): PromptRow[] {
  return outbox.flatMap(({ id, message, state, error }): PromptRow[] => {
    if (message.op !== 'post' || message.space !== space || message.task !== task) return [];
    const again: PromptAction[] = connected ? ['again'] : [];
    const row = { id, text: message.text, warn: true, actions: [...again, 'edit', 'discard'] as PromptAction[] };
    if (state === 'not_sent') return [{ ...row, label: 'Not sent', detail: error?.message }];
    if (state === 'unknown') {
      return [
        {
          ...row,
          label: 'Unknown: it may have arrived',
          detail: 'Sending again can’t post it twice. Edited, it is a new post.',
        },
      ];
    }
    return [{ ...row, label: 'Sending…', warn: false, actions: [] }];
  });
}

/** Why a task's place takes no more posts, or `null`. */
export function closedText(task: BoardTask | undefined): string | null {
  if (!task || isOpen(task)) return null;
  const how = TASK_STATES[task.state].name.toLowerCase();
  return `This task is ${how}, so nobody reads it any more. Write in Main Chat instead.`;
}

// ----- the username -----

/** What the person typed, as agents write it. */
export const cleanUsername = (text: string) => text.trim().replace(/^@/, '').toLowerCase();

const TAKEN = ['main', 'globe', 'user', 'all'];

/** Why the computer won't take a name, or `null`. A seat's name only it knows. */
export function usernameProblem(name: string): string | null {
  if (!/^[a-z0-9_-]{1,32}$/.test(name)) return 'Use 1 to 32 characters: a to z, 0 to 9, - and _.';
  return TAKEN.includes(name) ? `Agents use @${name} for something else. Choose another name.` : null;
}

/** The name at GitHub, if agents can use it. The one from Apple is an address. */
export function offeredUsername(who: string): string {
  const name = cleanUsername(who);
  return usernameProblem(name) ? '' : name;
}

/**
 * What agents call the person, as the computers say it, which are the ones that
 * use it. They can differ, because each window can change its own.
 */
export function usernameLine(computers: ComputerState[], own: string): string {
  const told = computers.filter((one) => one.username !== undefined);
  const names = new Set(told.map((one) => one.username!));
  const shown = (name: string) => (name ? `@${name}` : 'No name');
  if (names.size < 2) return shown([...names][0] ?? own);
  return told.map((one) => `${shown(one.username!)} on ${visible(one.name)}`).join(', ');
}

/** What a name does, or what is missing without one. */
export const usernameHint = (name: string) =>
  name
    ? `When something needs you, an agent writes @${name} in a post, and the post shows under Needs you.`
    : 'Without a name, agents can’t mention you. Their questions and permission requests still reach you under Needs you.';
