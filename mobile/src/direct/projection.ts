// What a T3 host says about its project and one thread, checked and in the
// shape that the screens show. The shell and the open thread have sequences of
// their own, and a stream can skip numbers.

type Json = Record<string, unknown>;

export type Row = {
  id: string;
  title: string;
  status: string;
  runtimeMode: string;
  interactionMode: string;
  branch: string | null;
  worktreePath: string | null;
  activeRunId: string | null;
  latestRunId: string | null;
  stopping: boolean;
  snoozed: boolean;
  /** When a snooze ends, if the computer set one. */
  snoozedUntil: number | null;
  pinned: boolean;
  updated: number;
  model: { instanceId: string; model: string } | null;
};

export type Shell = {
  project: { id: string; title: string; root: string; defaultModel: Row['model'] };
  threads: ReadonlyMap<string, Row>;
  log: string;
  sequence: number;
};

export type Item = {
  id: string;
  runId: string | null;
  ordinal: number;
  messageId: string | null;
  kind: 'user' | 'assistant' | 'tool' | 'answer';
  text: string;
};

export type Question = {
  id: string;
  header: string;
  text: string;
  multiple: boolean;
  custom: boolean;
  options: { label: string; value: string; detail: string }[];
};

export type ApprovalKind = 'command' | 'file-read' | 'file-change' | 'permission';
const APPROVAL_KINDS: readonly string[] = ['command', 'file-read', 'file-change', 'permission'];

export type Request = {
  /** Everything that was shown. A changed request has another key. */
  key: string;
  id: string;
  runId: string;
  prompt: string;
  reason: string;
} & (
  | {
      kind: 'approval';
      requestKind: ApprovalKind;
      decisions: ('accept' | 'decline')[];
      /** The computer passes a few words with a decline on to the agent. */
      feedback: boolean;
    }
  | { kind: 'question'; questions: Question[] }
);

export type Detail = {
  row: Row;
  sequence: number;
  items: readonly Item[];
  cursor: string | null;
  runs: ReadonlyMap<string, string>;
  requests: readonly Request[];
};

export type Answers = Record<string, { text?: string; selected?: readonly string[] }>;

function check(ok: unknown): asserts ok {
  if (!ok) throw new Error('Globe sent something this app can’t read.');
}
const json = (value: unknown): Json => {
  check(typeof value === 'object' && value !== null && !Array.isArray(value));
  return value as Json;
};
const list = (value: unknown): Json[] => {
  check(Array.isArray(value));
  return value.map(json);
};
const id = (value: unknown): string => {
  check(typeof value === 'string' && value && value !== '.' && value !== '..');
  return value;
};
const text = (value: unknown): string => {
  check(typeof value === 'string');
  return value;
};
const number = (value: unknown): number => {
  check(Number.isSafeInteger(value) && (value as number) >= 0);
  return value as number;
};
const maybe = (value: unknown): string | null => (typeof value === 'string' && value ? value : null);

function readModel(value: unknown): Row['model'] {
  if (value == null) return null;
  const model = json(value);
  return { instanceId: text(model.instanceId), model: text(model.model) };
}

function readRow(value: unknown, project: string): Row {
  const row = json(value);
  check(row.projectId === project);
  return {
    id: id(row.id),
    title: text(row.title),
    status: maybe(row.status) ?? 'idle',
    runtimeMode: text(row.runtimeMode),
    interactionMode: maybe(row.interactionMode) ?? 'default',
    branch: maybe(row.branch),
    worktreePath: maybe(row.worktreePath),
    activeRunId: maybe(row.activeRunId),
    latestRunId: maybe(row.latestRunId),
    stopping: row.latestRunStopRequested === true,
    snoozed: !!row.snoozedUntil,
    snoozedUntil: Date.parse(maybe(row.snoozedUntil) ?? '') || null,
    pinned: !!row.pinnedAt,
    updated: Date.parse(maybe(row.updatedAt) ?? '') || 0,
    model: readModel(row.modelSelection),
  };
}

function readProject(value: Json) {
  return {
    id: id(value.id), title: text(value.title), root: id(value.workspaceRoot),
    defaultModel: readModel(value.defaultModelSelection),
  };
}

export function updateShell(previous: Shell | null, value: unknown): Shell {
  const event = json(value);
  const snapshot = event.kind === 'snapshot' ? json(event.snapshot) : null;
  const sequence = number(snapshot ? snapshot.snapshotSequence : event.sequence);
  if (previous && sequence <= previous.sequence) return previous;
  if (snapshot) {
    const projects = list(snapshot.projects);
    check(snapshot.schemaVersion === 2 && projects.length === 1);
    const project = readProject(projects[0]!);
    const rows = list(snapshot.threads).map((row) => readRow(row, project.id));
    return { project, threads: new Map(rows.map((row) => [row.id, row])), log: id(snapshot.eventLogId), sequence };
  }
  check(previous);
  if (event.kind === 'project.updated') {
    const project = readProject(json(event.project));
    check(project.id === previous.project.id);
    return { ...previous, project, sequence };
  }
  const threads = new Map(previous.threads);
  if (event.kind === 'thread.updated') {
    const row = readRow(event.thread, previous.project.id);
    if (event.location === 'active') threads.set(row.id, row);
    else threads.delete(row.id);
  } else {
    check(event.kind === 'thread.removed');
    threads.delete(id(event.threadId));
  }
  return { ...previous, threads, sequence };
}

function readItems(thread: string, rows: unknown, messages: unknown): Item[] {
  const items: Item[] = [];
  const seen = new Set<string>();
  for (const { item: raw } of list(rows)) {
    const item = json(raw);
    check(item.threadId === thread);
    const base = { id: id(item.id), runId: maybe(item.runId), ordinal: number(item.ordinal), messageId: null };
    if (item.type === 'user_message' || item.type === 'assistant_message') {
      const messageId = id(item.messageId);
      seen.add(messageId);
      const kind = item.type === 'user_message' ? 'user' : 'assistant';
      items.push({ ...base, messageId, kind, text: text(item.text) });
    } else if (item.type === 'dynamic_tool' && typeof item.toolName === 'string') {
      items.push({ ...base, kind: 'tool', text: item.toolName });
    } else if (item.type === 'user_input_request' && item.questionAnswer) {
      const answers = Object.values(json(json(item.questionAnswer).answers)).flat();
      items.push({ ...base, kind: 'answer', text: answers.filter((one) => typeof one === 'string').join('\n') });
    }
  }
  // A queued prompt is only among the messages.
  for (const message of list(messages)) {
    check(message.threadId === thread);
    const messageId = id(message.id);
    if (seen.has(messageId)) continue;
    check(message.role === 'assistant' || message.role === 'user');
    items.push({
      id: messageId, messageId, kind: message.role, text: text(message.text),
      runId: maybe(message.runId), ordinal: Number.MAX_SAFE_INTEGER,
    });
  }
  return items;
}

function readCursor(cursor: unknown, more: unknown): string | null {
  if (more === true) return id(cursor);
  check(more === false && cursor == null);
  return null;
}

function readQuestion(value: Json, at: number): Question {
  check(value.id === String(at));
  return {
    id: value.id,
    header: maybe(value.header) ?? '',
    text: text(value.question),
    multiple: value.multiSelect === true,
    custom: value.allowCustomAnswer === true,
    options: list(value.options).map((option) => {
      const label = text(option.label);
      const detail = maybe(option.description) ?? '';
      // Globe repeats the label where a choice has no description.
      return { label, value: text(option.value), detail: detail.trim() === label.trim() ? '' : detail };
    }),
  };
}

/** A request that this app can't show in full is left for the computer. */
function readRequest(live: Json, items: Json[], thread: string): Request | null {
  const capability = live.responseCapability as Json | null;
  if (live.status !== 'pending' || capability?.type !== 'live') return null;
  const feedback = capability.supportsFeedback === true;
  const item = items.find((one) => one.requestId === live.id && one.status === 'waiting');
  if (!item || item.threadId !== thread || item.nodeId !== live.nodeId) return null;
  const base = {
    key: JSON.stringify([item.runId, item.requestId, item.nodeId, item.type, item.requestKind, item.prompt,
      item.reason, item.options, item.questions, feedback]),
    id: id(live.id),
    runId: id(item.runId),
    prompt: maybe(item.prompt) ?? '',
    reason: maybe(item.reason) ?? '',
  };
  try {
    if (item.type === 'approval_request' && live.kind === item.requestKind && base.prompt &&
        APPROVAL_KINDS.includes(live.kind as string)) {
      const offered = list(item.options).map(({ decision }) => decision);
      const decisions = (['decline', 'accept'] as const).filter((one) => offered.includes(one));
      const requestKind = live.kind as ApprovalKind;
      return decisions.length ? { ...base, kind: 'approval', requestKind, decisions, feedback } : null;
    }
    if (item.type === 'user_input_request' && live.kind === 'user_input') {
      const questions = list(item.questions).map(readQuestion);
      return questions.length ? { ...base, kind: 'question', questions } : null;
    }
  } catch {}
  return null;
}

export function readDetail(previous: Detail | null, value: unknown, thread: string, project: string): Detail {
  const event = json(value);
  check(event.kind === 'snapshot');
  const sequence = number(event.snapshotSequence);
  const projection = json(event.projection);
  const row = readRow(projection.thread, project);
  check(row.id === thread);
  if (previous && previous.sequence >= sequence) return previous;
  let items = readItems(thread, projection.visibleTurnItems, projection.messages);
  let cursor = readCursor(event.historyCursor, event.hasMoreHistory);
  const first = items[0];
  // Earlier pages stay only across a proven overlap. A rewind can reuse an ordinal.
  if (cursor && first && previous) {
    const at = previous.items.findIndex(
      (item) => item.id === first.id && item.runId === first.runId && item.ordinal === first.ordinal,
    );
    if (at > 0) {
      items = [...previous.items.slice(0, at), ...items];
      cursor = previous.cursor;
    }
  }
  const turnItems = list(projection.turnItems);
  return {
    row, sequence, items, cursor,
    runs: new Map(list(projection.runs).map((run) => [id(run.id), text(run.status)])),
    requests: list(projection.runtimeRequests)
      .map((live) => readRequest(live, turnItems, thread))
      .filter((one) => one !== null),
  };
}

export function prepend(detail: Detail, page: Json): Detail {
  const items = readItems(detail.row.id, page.items, page.messages);
  const cursor = readCursor(page.nextCursor, page.hasMoreHistory);
  check(items.length && cursor !== detail.cursor);
  const held = new Set(detail.items.map((item) => item.id));
  return { ...detail, cursor, items: [...items.filter((item) => !held.has(item.id)), ...detail.items] };
}

/** The choices of the person, or null unless each was offered and all are made. */
export function readAnswers(questions: readonly Question[], given: Answers) {
  const answers: Record<string, string | string[]> = {};
  for (const question of questions) {
    const own = given[question.id]?.text?.trim();
    const selected = [...(given[question.id]?.selected ?? [])];
    if (own) {
      if (!question.custom || own.includes('\0')) return null;
      answers[question.id] = own;
      continue;
    }
    const offered = selected.every((value) => question.options.some((option) => option.value === value));
    if (!selected.length || !offered || new Set(selected).size !== selected.length) return null;
    if (!question.multiple && selected.length > 1) return null;
    answers[question.id] = question.multiple ? selected : selected[0]!;
  }
  return answers;
}

const RUNNING = ['waiting', 'running', 'preparing', 'queued', 'starting'];
export const isActive = (status: string | undefined) => !!status && RUNNING.includes(status);

export function statusLabel(row: Row): string {
  if (row.stopping) return 'Stopping';
  const names: Record<string, string> = {
    waiting: 'Needs you', running: 'Running', preparing: 'Preparing', queued: 'Queued', starting: 'Starting',
    failed: 'Failed', interrupted: 'Stopped', completed: 'Done', idle: 'New',
  };
  return names[row.status] ?? 'Unknown state';
}

/** What needs the person first, then what they pinned, then what runs, then the newest. */
export function ordered(shell: Shell, query: string): Row[] {
  const wanted = query.trim().toLowerCase();
  const rank = (row: Row) => (row.status === 'waiting' ? 0 : row.pinned ? 1 : isActive(row.status) ? 2 : 3);
  return [...shell.threads.values()]
    .filter((row) => !wanted || `${row.title}\n${row.branch ?? ''}`.toLowerCase().includes(wanted))
    .sort((a, b) => rank(a) - rank(b) || b.updated - a.updated || a.id.localeCompare(b.id));
}

/** The model is one that the computer runs under supervision. */
export const supervisable = (model: Row['model']) =>
  !!model?.model && (['claudeAgent', 'codex'].includes(model.instanceId) || model.instanceId.startsWith('orbitAcp-'));
