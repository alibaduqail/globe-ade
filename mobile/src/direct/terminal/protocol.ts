export const MAX_HISTORY_BYTES = 524_288;
export const MAX_WRITE_UNITS = 65_536;
export const DEFAULT_COLS = 80;
export const DEFAULT_ROWS = 24;

const VALID_ID = /^[A-Za-z0-9_.:-]+$/;
const CONTROL_CHARS = /[\x00-\x1f\x7f]/;

export interface TerminalContext {
  readonly sessionId: string;
  readonly permissions: readonly string[];
  readonly projectId: string;
  readonly threadId: string;
  readonly cwd: string;
  readonly worktreePath?: string | null;
  readonly thread?: { readonly worktreePath?: string | null } | null;
  request(tag: string, payload: Record<string, unknown>): Promise<unknown>;
  subscribe(
    tag: string,
    payload: Record<string, unknown>,
    onChunk: (value: unknown) => void,
    onError: (reason: string) => void,
  ): () => void;
  current(): boolean;
  notice(text: string): void;
}

export interface TerminalPermissions {
  readonly canRead: boolean;
  readonly canOperate: boolean;
}

export interface TerminalDimensions {
  readonly cols: number;
  readonly rows: number;
}

export interface TerminalSummary {
  readonly threadId: string;
  readonly terminalId: string;
  readonly cwd: string;
  readonly worktreePath: string | null;
  readonly status: 'running' | 'exited';
  readonly pid: number | null;
  readonly exitCode: number | null;
  readonly exitSignal: number | null;
  readonly label: string;
  readonly hasRunningSubprocess: boolean;
}

export interface TerminalSnapshot {
  readonly threadId: string;
  readonly terminalId: string;
  readonly cwd: string;
  readonly worktreePath: string | null;
  readonly status: 'running' | 'exited';
  readonly pid: number | null;
  readonly exitCode: number | null;
  readonly exitSignal: number | null;
  readonly label: string;
  readonly history: string;
  readonly sequence: number | null;
  readonly cols: number;
  readonly rows: number;
}

export const CONTROL_KEYS = [
  { id: 'ctrl-c', label: 'Ctrl+C', description: 'Interrupt (Ctrl+C)', data: '\x03' },
  { id: 'ctrl-d', label: 'Ctrl+D', description: 'End of input (Ctrl+D)', data: '\x04' },
  { id: 'ctrl-l', label: 'Ctrl+L', description: 'Redraw screen (Ctrl+L)', data: '\x0c' },
  { id: 'esc', label: 'Esc', description: 'Escape', data: '\x1b' },
  { id: 'tab', label: 'Tab', description: 'Tab', data: '\t' },
  { id: 'up', label: '↑', description: 'Previous command (Up arrow)', data: '\x1b[A' },
  { id: 'down', label: '↓', description: 'Next command (Down arrow)', data: '\x1b[B' },
] as const;

export const RESIZE_PRESETS: readonly { readonly label: string; readonly cols: number; readonly rows: number }[] = [
  { label: 'Compact 40×18', cols: 40, rows: 18 },
  { label: 'Standard 80×24', cols: 80, rows: 24 },
  { label: 'Wide 120×32', cols: 120, rows: 32 },
];

export function permissionsFor(context: Pick<TerminalContext, 'permissions'>): TerminalPermissions {
  const list = Array.isArray(context.permissions) ? context.permissions : [];
  return {
    canRead: list.includes('terminal:read'),
    canOperate: list.includes('terminal:operate'),
  };
}

export function isValidId(value: unknown, limit: number): value is string {
  return (
    typeof value === 'string' &&
    value.length > 0 &&
    value.length <= limit &&
    value !== '.' &&
    value !== '..' &&
    VALID_ID.test(value)
  );
}

export function isValidCwd(value: unknown): value is string {
  return (
    typeof value === 'string' &&
    value.startsWith('/') &&
    value.length <= 4096 &&
    !CONTROL_CHARS.test(value)
  );
}

export function clampDimensions(cols: number, rows: number): TerminalDimensions | null {
  const c = Math.trunc(cols);
  const r = Math.trunc(rows);
  if (!Number.isFinite(c) || !Number.isFinite(r) || c < 1 || c > 1000 || r < 1 || r > 500) {
    return null;
  }
  return { cols: c, rows: r };
}

/**
 * Returns `string` if worktree is known active, `null` if project root is known,
 * or `undefined` if the context did not supply worktree metadata.
 */
export function expectedWorktree(context: TerminalContext): string | null | undefined {
  const raw = context.worktreePath !== undefined ? context.worktreePath : context.thread?.worktreePath;
  if (raw === undefined) return undefined;
  return raw === null ? null : raw;
}

export function validateContext(context: TerminalContext): string | null {
  if (!isValidId(context.threadId, 256)) {
    return 'Invalid thread identifier.';
  }
  if (!isValidCwd(context.cwd)) {
    return 'Invalid workspace path.';
  }
  const tree = expectedWorktree(context);
  if (typeof tree === 'string' && tree !== context.cwd) {
    return 'Workspace path does not match the active thread worktree.';
  }
  return null;
}

export function newTerminalId(): string {
  const uuid =
    globalThis.crypto?.randomUUID?.() ??
    'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, (ch) => {
      const rand = Math.floor(Math.random() * 16);
      return (ch === 'x' ? rand : (rand & 0x3) | 0x8).toString(16);
    });
  return `orbit-${uuid}`;
}

export function buildAttachPayload(params: {
  threadId: string;
  terminalId: string;
  cwd: string;
  worktreePath?: string | null;
  resume: boolean;
  cols: number;
  rows: number;
}): Record<string, unknown> {
  if (!isValidId(params.threadId, 256)) throw new Error('Invalid threadId.');
  if (!isValidId(params.terminalId, 128)) throw new Error('Invalid terminalId.');
  const dims = clampDimensions(params.cols, params.rows);
  if (!dims) throw new Error('Terminal size must be 1-1000 columns by 1-500 rows.');

  if (params.resume) {
    return {
      threadId: params.threadId,
      terminalId: params.terminalId,
      resume: true,
      cols: dims.cols,
      rows: dims.rows,
      maxHistoryBytes: MAX_HISTORY_BYTES,
      stopOnSettle: true,
    };
  }

  if (!isValidCwd(params.cwd)) throw new Error('Invalid cwd.');
  if (params.worktreePath !== null && params.worktreePath !== undefined) {
    if (!isValidCwd(params.worktreePath) || params.worktreePath !== params.cwd) {
      throw new Error('Worktree path mismatch.');
    }
  }

  const payload: Record<string, unknown> = {
    threadId: params.threadId,
    terminalId: params.terminalId,
    cwd: params.cwd,
    cols: dims.cols,
    rows: dims.rows,
    maxHistoryBytes: MAX_HISTORY_BYTES,
    stopOnSettle: true,
  };
  if (params.worktreePath) {
    payload.worktreePath = params.worktreePath;
  }
  return payload;
}

export function buildObservePayload(params: {
  threadId: string;
  terminalId: string;
}): Record<string, unknown> {
  if (!isValidId(params.threadId, 256)) throw new Error('Invalid threadId.');
  if (!isValidId(params.terminalId, 128)) throw new Error('Invalid terminalId.');
  return {
    threadId: params.threadId,
    terminalId: params.terminalId,
    maxHistoryBytes: MAX_HISTORY_BYTES,
  };
}

export function buildWritePayload(params: {
  threadId: string;
  terminalId: string;
  expectedPid: number;
  data: string;
}): Record<string, unknown> {
  if (!isValidId(params.threadId, 256)) throw new Error('Invalid threadId.');
  if (!isValidId(params.terminalId, 128)) throw new Error('Invalid terminalId.');
  if (!Number.isInteger(params.expectedPid) || params.expectedPid <= 0) {
    throw new Error('Terminal process is not running.');
  }
  if (params.data.length === 0) {
    throw new Error('Terminal input cannot be empty.');
  }
  if (params.data.length > MAX_WRITE_UNITS) {
    throw new Error('Terminal input exceeds the 65,536-unit write limit.');
  }
  return {
    threadId: params.threadId,
    terminalId: params.terminalId,
    expectedPid: params.expectedPid,
    data: params.data,
  };
}

export function buildResizePayload(params: {
  threadId: string;
  terminalId: string;
  cols: number;
  rows: number;
}): Record<string, unknown> {
  if (!isValidId(params.threadId, 256)) throw new Error('Invalid threadId.');
  if (!isValidId(params.terminalId, 128)) throw new Error('Invalid terminalId.');
  const dims = clampDimensions(params.cols, params.rows);
  if (!dims) throw new Error('Terminal size must be 1-1000 columns by 1-500 rows.');
  return {
    threadId: params.threadId,
    terminalId: params.terminalId,
    cols: dims.cols,
    rows: dims.rows,
  };
}

export function buildSessionPayload(params: {
  threadId: string;
  terminalId: string;
}): Record<string, unknown> {
  if (!isValidId(params.threadId, 256)) throw new Error('Invalid threadId.');
  if (!isValidId(params.terminalId, 128)) throw new Error('Invalid terminalId.');
  return {
    threadId: params.threadId,
    terminalId: params.terminalId,
  };
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

export function decodeSummary(value: unknown): TerminalSummary | null {
  const obj = asRecord(value);
  if (!obj) return null;
  if (!isValidId(obj.threadId, 256) || !isValidId(obj.terminalId, 128) || !isValidCwd(obj.cwd)) {
    return null;
  }
  const worktreePath = typeof obj.worktreePath === 'string' ? obj.worktreePath : null;
  const status = obj.status === 'exited' ? 'exited' : 'running';
  const pid =
    status === 'running' && typeof obj.pid === 'number' && Number.isInteger(obj.pid) && obj.pid > 0
      ? obj.pid
      : null;
  return {
    threadId: obj.threadId,
    terminalId: obj.terminalId,
    cwd: obj.cwd,
    worktreePath,
    status,
    pid,
    exitCode: typeof obj.exitCode === 'number' && Number.isInteger(obj.exitCode) ? obj.exitCode : null,
    exitSignal:
      typeof obj.exitSignal === 'number' && Number.isInteger(obj.exitSignal) ? obj.exitSignal : null,
    label: typeof obj.label === 'string' && obj.label ? obj.label : 'sh',
    hasRunningSubprocess: Boolean(obj.hasRunningSubprocess),
  };
}

export function decodeSnapshot(value: unknown): TerminalSnapshot | null {
  const obj = asRecord(value);
  if (!obj) return null;
  const summary = decodeSummary(obj);
  if (!summary) return null;
  return {
    ...summary,
    history: typeof obj.history === 'string' ? obj.history : '',
    sequence:
      typeof obj.sequence === 'number' && Number.isSafeInteger(obj.sequence) && obj.sequence >= 0
        ? obj.sequence
        : null,
    cols:
      typeof obj.cols === 'number' && Number.isInteger(obj.cols) && obj.cols >= 1
        ? obj.cols
        : DEFAULT_COLS,
    rows:
      typeof obj.rows === 'number' && Number.isInteger(obj.rows) && obj.rows >= 1
        ? obj.rows
        : DEFAULT_ROWS,
  };
}

export function snapshotMatchesContext(
  snapshot: TerminalSnapshot,
  context: TerminalContext,
  terminalId: string,
): boolean {
  if (snapshot.threadId !== context.threadId) return false;
  if (snapshot.terminalId !== terminalId) return false;
  if (snapshot.cwd !== context.cwd) return false;
  const expected = expectedWorktree(context);
  if (expected !== undefined) {
    return snapshot.worktreePath === expected;
  }
  return snapshot.worktreePath === null || snapshot.worktreePath === context.cwd;
}

function extractWireError(error: unknown): Record<string, unknown> | null {
  const record = asRecord(error);
  if (!record) return null;
  const body = asRecord(record.body);
  if (body && typeof body._tag === 'string') return body;
  const cause = Array.isArray(record.cause) ? asRecord(record.cause[0]) : null;
  return asRecord(cause?.error) ?? body ?? record;
}

export function describeError(error: unknown): string {
  if (!error) return 'Terminal request failed.';
  if (typeof error === 'string') return error;
  const inner = extractWireError(error);
  const tag = inner?._tag;
  if (tag === 'EnvironmentAuthorizationError') {
    const scope = typeof inner?.requiredScope === 'string' ? inner.requiredScope : 'terminal:operate';
    return typeof inner?.message === 'string' && inner.message
      ? inner.message
      : `Permission denied (${scope}).`;
  }
  if (tag === 'TerminalProcessChangedError') {
    return 'The shell process changed or exited. Reattach or open a new terminal.';
  }
  if (tag === 'TerminalNotRunningError') {
    return 'Terminal is not running or the 4-session limit was reached.';
  }
  if (tag === 'TerminalSessionLookupError') {
    return 'Terminal session was not found or its workspace changed.';
  }
  if (typeof inner?.message === 'string' && inner.message) return inner.message;
  if (error instanceof Error && error.message) return error.message;
  return 'Terminal operation failed.';
}

export function isSessionMissingError(error: unknown): boolean {
  const inner = extractWireError(error);
  return (
    inner?._tag === 'TerminalSessionLookupError' ||
    (typeof error === 'string' && error.includes('TerminalSessionLookupError'))
  );
}

export function isProcessChangedError(error: unknown): boolean {
  const inner = extractWireError(error);
  return (
    inner?._tag === 'TerminalProcessChangedError' ||
    (typeof error === 'string' && error.includes('TerminalProcessChangedError'))
  );
}
