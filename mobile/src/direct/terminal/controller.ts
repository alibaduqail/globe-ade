import { TerminalBuffer } from './buffer.ts';
import {
  DEFAULT_COLS,
  DEFAULT_ROWS,
  buildAttachPayload,
  buildObservePayload,
  buildResizePayload,
  buildSessionPayload,
  buildWritePayload,
  clampDimensions,
  decodeSnapshot,
  decodeSummary,
  describeError,
  expectedWorktree,
  isProcessChangedError,
  isSessionMissingError,
  isValidId,
  newTerminalId,
  permissionsFor,
  snapshotMatchesContext,
  validateContext,
  type TerminalContext,
  type TerminalPermissions,
  type TerminalSummary,
} from './protocol.ts';

export type TerminalPhase = 'unauthorized' | 'error' | 'idle' | 'attaching' | 'attached' | 'detached';

export interface ActiveTerminal {
  readonly terminalId: string;
  readonly mode: 'attach' | 'observe';
  readonly status: 'running' | 'exited';
  readonly pid: number | null;
  readonly label: string;
  readonly exitCode: number | null;
  readonly exitSignal: number | null;
  readonly sequence: number | null;
  readonly cols: number;
  readonly rows: number;
  readonly busy: boolean;
}

export interface TerminalViewState {
  readonly phase: TerminalPhase;
  readonly permissions: TerminalPermissions;
  readonly error: string | null;
  readonly output: string;
  readonly truncated: boolean;
  readonly active: ActiveTerminal | null;
  readonly sessions: readonly TerminalSummary[];
  readonly confirmingClose: boolean;
  readonly pendingWrite: boolean;
  readonly pendingClear: boolean;
  readonly pendingResize: boolean;
  readonly pendingClose: boolean;
}

function asObject(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

export class TerminalController {
  readonly #context: TerminalContext;
  readonly #permissions: TerminalPermissions;
  readonly #contextProblem: string | null;
  readonly #buffer = new TerminalBuffer();
  readonly #sessions = new Map<string, TerminalSummary>();
  readonly #listeners = new Set<() => void>();

  #disposed = false;
  #generation = 0;
  #metaUnsub: (() => void) | null = null;
  #streamUnsub: (() => void) | null = null;

  #phase: TerminalPhase;
  #error: string | null;
  #active: {
    terminalId: string;
    mode: 'attach' | 'observe';
    status: 'running' | 'exited';
    pid: number | null;
    label: string;
    exitCode: number | null;
    exitSignal: number | null;
    sequence: number | null;
    cols: number;
    rows: number;
    busy: boolean;
  } | null = null;
  #confirmingClose = false;
  #pendingWrite = false;
  #pendingClear = false;
  #pendingResize = false;
  #pendingClose = false;
  #snapshot: TerminalViewState;

  constructor(context: TerminalContext) {
    this.#context = context;
    this.#permissions = permissionsFor(context);
    this.#contextProblem = validateContext(context);

    if (!this.#permissions.canRead && !this.#permissions.canOperate) {
      this.#phase = 'unauthorized';
      this.#error = 'This session does not grant terminal access.';
    } else if (this.#contextProblem) {
      this.#phase = 'error';
      this.#error = this.#contextProblem;
    } else {
      this.#phase = 'idle';
      this.#error = null;
    }
    this.#snapshot = this.#buildSnapshot();
  }

  subscribe(listener: () => void): () => void {
    this.#listeners.add(listener);
    return () => {
      this.#listeners.delete(listener);
    };
  }

  getSnapshot(): TerminalViewState {
    return this.#snapshot;
  }

  start(): void {
    if (!this.#permissions.canRead || this.#contextProblem || !this.#isAlive()) return;
    if (this.#metaUnsub) return;
    const gen = this.#generation;
    try {
      this.#metaUnsub = this.#context.subscribe(
        'subscribeTerminalMetadata',
        {},
        (chunk) => {
          if (gen !== this.#generation || !this.#isAlive()) return;
          this.#handleMetadataChunk(chunk);
        },
        (reason) => {
          if (gen !== this.#generation || this.#disposed) return;
          this.#metaUnsub = null;
          if (!this.#error) {
            this.#error = describeError(reason);
            this.#emit();
          }
        },
      );
    } catch (error) {
      this.#error = describeError(error);
      this.#emit();
    }
  }

  dispose(reason?: string): void {
    if (this.#disposed) return;
    this.#disposed = true;
    this.#generation += 1;
    const meta = this.#metaUnsub;
    this.#metaUnsub = null;
    if (meta) {
      try {
        meta();
      } catch {
        // Ignore teardown errors from closed sockets.
      }
    }
    this.#stopStream();
    this.#buffer.clear();
    this.#sessions.clear();
    this.#active = null;
    this.#confirmingClose = false;
    this.#pendingWrite = false;
    this.#pendingClear = false;
    this.#pendingResize = false;
    this.#pendingClose = false;
    if (reason) {
      this.#phase = 'error';
      this.#error = reason;
    }
    this.#emit();
  }

  openNew(cols = DEFAULT_COLS, rows = DEFAULT_ROWS): void {
    if (!this.#permissions.canOperate || this.#contextProblem) return;
    this.attachSession(newTerminalId(), { resume: false, cols, rows });
  }

  reconnect(cols = this.#active?.cols ?? DEFAULT_COLS, rows = this.#active?.rows ?? DEFAULT_ROWS): void {
    if (!this.#active) return;
    this.attachSession(this.#active.terminalId, { resume: true, cols, rows });
  }

  attachSession(
    terminalId: string,
    options: { resume: boolean; cols?: number; rows?: number },
  ): void {
    if (!this.#isAlive()) return;
    const mode = this.#permissions.canOperate ? 'attach' : this.#permissions.canRead ? 'observe' : null;
    if (!mode) {
      this.#phase = 'unauthorized';
      this.#error = 'This session does not grant terminal access.';
      this.#emit();
      return;
    }
    if (!options.resume && !this.#permissions.canOperate) {
      this.#error = 'Opening a new shell requires terminal:operate permission.';
      this.#emit();
      return;
    }
    if (!isValidId(terminalId, 128)) {
      this.#error = 'Invalid terminal identifier.';
      this.#emit();
      return;
    }

    const dims = clampDimensions(options.cols ?? DEFAULT_COLS, options.rows ?? DEFAULT_ROWS);
    const cols = dims?.cols ?? DEFAULT_COLS;
    const rows = dims?.rows ?? DEFAULT_ROWS;

    this.#stopStream();
    const gen = ++this.#generation;

    let tag: string;
    let payload: Record<string, unknown>;
    try {
      if (mode === 'observe') {
        tag = 'terminal.observe';
        payload = buildObservePayload({ threadId: this.#context.threadId, terminalId });
      } else {
        tag = 'terminal.attach';
        const tree = expectedWorktree(this.#context);
        payload = buildAttachPayload({
          threadId: this.#context.threadId,
          terminalId,
          cwd: this.#context.cwd,
          worktreePath: tree ?? null,
          resume: options.resume,
          cols,
          rows,
        });
      }
    } catch (error) {
      this.#error = describeError(error);
      this.#emit();
      return;
    }

    this.#phase = 'attaching';
    this.#error = null;
    this.#confirmingClose = false;
    this.#active = {
      terminalId,
      mode,
      status: 'running',
      pid: null,
      label: 'sh',
      exitCode: null,
      exitSignal: null,
      sequence: null,
      cols,
      rows,
      busy: false,
    };
    if (!options.resume) {
      this.#buffer.clear();
    }
    this.#emit();

    try {
      this.#streamUnsub = this.#context.subscribe(
        tag,
        payload,
        (chunk) => {
          if (gen !== this.#generation || !this.#isAlive()) return;
          this.#handleStreamChunk(terminalId, chunk);
        },
        (reason) => {
          if (gen !== this.#generation || this.#disposed) return;
          this.#streamUnsub = null;
          if (!this.#context.current()) {
            this.dispose('Session or thread context changed.');
            return;
          }
          if (this.#active?.terminalId !== terminalId) return;
          this.#active.pid = null;
          if (isSessionMissingError(reason)) {
            this.#sessions.delete(terminalId);
            this.#active = null;
            this.#phase = 'idle';
          } else {
            this.#phase = 'detached';
          }
          this.#confirmingClose = false;
          this.#error = describeError(reason);
          this.#emit();
        },
      );
    } catch (error) {
      if (gen !== this.#generation || this.#disposed) return;
      this.#active = null;
      this.#phase = 'idle';
      this.#error = describeError(error);
      this.#emit();
    }
  }

  async sendInput(data: string): Promise<boolean> {
    if (!this.#isAlive() || !this.#permissions.canOperate) return false;
    const active = this.#active;
    if (
      !active ||
      this.#phase !== 'attached' ||
      active.status !== 'running' ||
      active.mode !== 'attach' ||
      !Number.isInteger(active.pid) ||
      active.pid === null ||
      active.pid <= 0 ||
      this.#pendingWrite
    ) {
      return false;
    }

    let payload: Record<string, unknown>;
    try {
      payload = buildWritePayload({
        threadId: this.#context.threadId,
        terminalId: active.terminalId,
        expectedPid: active.pid,
        data,
      });
    } catch (error) {
      this.#error = describeError(error);
      this.#emit();
      return false;
    }

    const gen = this.#generation;
    const pid = active.pid;
    this.#pendingWrite = true;
    this.#error = null;
    this.#emit();
    try {
      await this.#context.request('terminal.write', payload);
      if (gen !== this.#generation || !this.#isAlive()) return false;
      return true;
    } catch (error) {
      if (gen !== this.#generation || this.#disposed) return false;
      if (isProcessChangedError(error) && this.#active?.pid === pid) {
        this.#active.pid = null;
        this.#active.status = 'exited';
      }
      this.#error = describeError(error);
      return false;
    } finally {
      if (gen === this.#generation && !this.#disposed) {
        this.#pendingWrite = false;
        this.#emit();
      }
    }
  }

  async resize(cols: number, rows: number): Promise<boolean> {
    if (!this.#isAlive() || !this.#permissions.canOperate) return false;
    const active = this.#active;
    if (!active || this.#phase !== 'attached' || active.status !== 'running' || active.mode !== 'attach') {
      return false;
    }
    let payload: Record<string, unknown>;
    try {
      payload = buildResizePayload({
        threadId: this.#context.threadId,
        terminalId: active.terminalId,
        cols,
        rows,
      });
    } catch (error) {
      this.#error = describeError(error);
      this.#emit();
      return false;
    }
    const nextCols = payload.cols as number;
    const nextRows = payload.rows as number;
    if (active.cols === nextCols && active.rows === nextRows) return true;

    const gen = this.#generation;
    this.#pendingResize = true;
    this.#error = null;
    this.#emit();
    try {
      await this.#context.request('terminal.resize', payload);
      if (gen !== this.#generation || !this.#isAlive()) return false;
      if (this.#active?.terminalId === active.terminalId) {
        this.#active.cols = nextCols;
        this.#active.rows = nextRows;
      }
      return true;
    } catch (error) {
      if (gen !== this.#generation || this.#disposed) return false;
      this.#error = describeError(error);
      return false;
    } finally {
      if (gen === this.#generation && !this.#disposed) {
        this.#pendingResize = false;
        this.#emit();
      }
    }
  }

  async clear(): Promise<boolean> {
    if (!this.#isAlive() || !this.#permissions.canOperate) return false;
    const active = this.#active;
    if (!active || this.#phase !== 'attached' || active.mode !== 'attach' || this.#pendingClear) {
      return false;
    }
    const gen = this.#generation;
    const terminalId = active.terminalId;
    this.#pendingClear = true;
    this.#error = null;
    this.#emit();
    try {
      await this.#context.request(
        'terminal.clear',
        buildSessionPayload({ threadId: this.#context.threadId, terminalId }),
      );
      if (gen !== this.#generation || !this.#isAlive()) return false;
      if (this.#active?.terminalId === terminalId) {
        this.#buffer.clear();
      }
      return true;
    } catch (error) {
      if (gen !== this.#generation || this.#disposed) return false;
      this.#error = describeError(error);
      return false;
    } finally {
      if (gen === this.#generation && !this.#disposed) {
        this.#pendingClear = false;
        this.#emit();
      }
    }
  }

  armClose(): void {
    if (!this.#isAlive() || !this.#permissions.canOperate || !this.#active) return;
    this.#confirmingClose = true;
    this.#emit();
  }

  cancelClose(): void {
    if (!this.#confirmingClose) return;
    this.#confirmingClose = false;
    this.#emit();
  }

  async confirmClose(): Promise<boolean> {
    if (!this.#isAlive() || !this.#permissions.canOperate) return false;
    const active = this.#active;
    if (!active || !this.#confirmingClose || this.#pendingClose) return false;
    const gen = this.#generation;
    const terminalId = active.terminalId;
    this.#pendingClose = true;
    this.#error = null;
    this.#emit();
    try {
      await this.#context.request(
        'terminal.close',
        buildSessionPayload({ threadId: this.#context.threadId, terminalId }),
      );
      if (gen !== this.#generation || !this.#isAlive()) return false;
      if (this.#active?.terminalId === terminalId) {
        this.#stopStream();
        this.#sessions.delete(terminalId);
        this.#active = null;
        this.#phase = 'idle';
        this.#confirmingClose = false;
        this.#buffer.clear();
        this.#context.notice('Terminal closed.');
      }
      return true;
    } catch (error) {
      if (gen !== this.#generation || this.#disposed) return false;
      if (isSessionMissingError(error) && this.#active?.terminalId === terminalId) {
        this.#stopStream();
        this.#sessions.delete(terminalId);
        this.#active = null;
        this.#phase = 'idle';
        this.#confirmingClose = false;
      } else {
        this.#error = describeError(error);
      }
      return false;
    } finally {
      if (gen === this.#generation && !this.#disposed) {
        this.#pendingClose = false;
        this.#emit();
      }
    }
  }

  #isAlive(): boolean {
    if (this.#disposed) return false;
    if (!this.#context.current()) {
      this.dispose('Session or thread context changed.');
      return false;
    }
    return true;
  }

  #stopStream(): void {
    const unsub = this.#streamUnsub;
    this.#streamUnsub = null;
    if (unsub) {
      try {
        unsub();
      } catch {
        // Ignore teardown errors from closed sockets.
      }
    }
  }

  #handleMetadataChunk(chunk: unknown): void {
    const obj = asObject(chunk);
    if (!obj) return;
    if (obj.type === 'snapshot' && Array.isArray(obj.terminals)) {
      this.#sessions.clear();
      for (const raw of obj.terminals) {
        const summary = decodeSummary(raw);
        if (summary && summary.threadId === this.#context.threadId && summary.cwd === this.#context.cwd) {
          this.#sessions.set(summary.terminalId, summary);
        }
      }
      this.#emit();
    } else if (obj.type === 'upsert') {
      const summary = decodeSummary(obj.terminal);
      if (summary && summary.threadId === this.#context.threadId && summary.cwd === this.#context.cwd) {
        this.#sessions.set(summary.terminalId, summary);
        this.#emit();
      }
    } else if (
      obj.type === 'remove' &&
      obj.threadId === this.#context.threadId &&
      typeof obj.terminalId === 'string'
    ) {
      this.#sessions.delete(obj.terminalId);
      if (this.#active?.terminalId === obj.terminalId) {
        this.#stopStream();
        this.#active = null;
        this.#phase = 'idle';
        this.#confirmingClose = false;
      }
      this.#emit();
    }
  }

  #handleStreamChunk(terminalId: string, chunk: unknown): void {
    const obj = asObject(chunk);
    if (!obj) return;
    const active = this.#active;
    if (!active || active.terminalId !== terminalId) return;

    if (obj.type === 'snapshot' || obj.type === 'restarted') {
      if (
        obj.type === 'restarted' &&
        (obj.threadId !== this.#context.threadId || obj.terminalId !== terminalId)
      ) {
        return;
      }
      const snap = decodeSnapshot(obj.snapshot);
      if (!snap || !snapshotMatchesContext(snap, this.#context, terminalId)) {
        this.#stopStream();
        this.#active = null;
        this.#phase = 'error';
        this.#error = 'Terminal snapshot did not match the current thread workspace.';
        this.#emit();
        return;
      }
      this.#buffer.clear();
      if (snap.history.length > 0) {
        this.#buffer.append(snap.history);
      }
      active.status = snap.status;
      active.pid = snap.pid;
      active.label = snap.label;
      active.exitCode = snap.exitCode;
      active.exitSignal = snap.exitSignal;
      active.sequence = snap.sequence;
      active.cols = snap.cols;
      active.rows = snap.rows;
      this.#phase = 'attached';
      this.#error = null;
      this.#emit();
      return;
    }

    if (obj.threadId !== undefined && obj.threadId !== this.#context.threadId) return;
    if (obj.terminalId !== undefined && obj.terminalId !== terminalId) return;

    if (obj.type === 'output') {
      if (typeof obj.sequence === 'number' && Number.isSafeInteger(obj.sequence)) {
        if (active.sequence !== null && obj.sequence <= active.sequence) return;
        active.sequence = obj.sequence;
      }
      if (typeof obj.data === 'string' && obj.data.length > 0) {
        this.#buffer.append(obj.data);
        this.#emit();
      }
    } else if (obj.type === 'activity') {
      if (typeof obj.label === 'string' && obj.label) active.label = obj.label;
      active.busy = Boolean(obj.hasRunningSubprocess);
      this.#emit();
    } else if (obj.type === 'cleared') {
      if (typeof obj.sequence === 'number' && Number.isSafeInteger(obj.sequence)) {
        active.sequence = obj.sequence;
      }
      this.#buffer.clear();
      this.#emit();
    } else if (obj.type === 'exited') {
      active.status = 'exited';
      active.pid = null;
      active.busy = false;
      active.exitCode =
        typeof obj.exitCode === 'number' && Number.isInteger(obj.exitCode) ? obj.exitCode : null;
      active.exitSignal =
        typeof obj.exitSignal === 'number' && Number.isInteger(obj.exitSignal) ? obj.exitSignal : null;
      this.#confirmingClose = false;
      this.#emit();
    } else if (obj.type === 'closed') {
      this.#stopStream();
      this.#sessions.delete(terminalId);
      this.#active = null;
      this.#phase = 'idle';
      this.#confirmingClose = false;
      this.#buffer.clear();
      this.#context.notice('Terminal closed.');
      this.#emit();
    } else if (obj.type === 'error') {
      active.pid = null;
      this.#phase = 'detached';
      this.#error = 'Terminal stream interrupted.';
      this.#emit();
    }
  }

  #buildSnapshot(): TerminalViewState {
    return {
      phase: this.#phase,
      permissions: this.#permissions,
      error: this.#error,
      output: this.#buffer.text(),
      truncated: this.#buffer.truncated,
      active: this.#active ? { ...this.#active } : null,
      sessions: [...this.#sessions.values()].filter(
        (item) => item.terminalId !== this.#active?.terminalId,
      ),
      confirmingClose: this.#confirmingClose,
      pendingWrite: this.#pendingWrite,
      pendingClear: this.#pendingClear,
      pendingResize: this.#pendingResize,
      pendingClose: this.#pendingClose,
    };
  }

  #emit(): void {
    this.#snapshot = this.#buildSnapshot();
    for (const listener of this.#listeners) {
      listener();
    }
  }
}
