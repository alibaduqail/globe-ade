// Workflow runs, private drafts and scheduled tasks of the open thread's
// project. The host owns every check. Each change is confirmed and sent once.

import type { DirectContext } from '../context.ts';

const PAGE = 25;
const ENDED = ['completed', 'stopped', 'skipped', 'cancelled'];
export const STATUSES = ['running', 'waiting', 'paused', ...ENDED];

export type Capabilities = { read: boolean; control: boolean; start: boolean; drafts: boolean };
export type Step = { name: string; kind: string; status: string };
export type Run = {
  runId: string;
  workflow: string;
  title?: string;
  version: number;
  status: string;
  startedAt: string;
  progress?: { step?: { name: string } };
};
export type Detail = { run: Run; steps: Step[] };
export type Draft = { name: string; version: number };
export type Task = { id: string; label: string; widget: string };
export type Pending = { question: string; action: string; destructive: boolean; send(): Promise<void> };

// Direction overrides and invisible marks can make a name read as another.
export const shown = (value: unknown) =>
  String(value ?? '').replace(/[\u0000-\u001f\u007f\u200b-\u200f\u2028-\u202e\u2060-\u2069\ufeff]/g, ' ');

const short = (text: string) => (text.length > 200 ? `${text.slice(0, 200)}…` : text);

const record = (value: unknown) =>
  (typeof value === 'object' && value !== null ? value : {}) as Record<string, any>;

function check(ok: unknown): asserts ok {
  if (!ok) throw new Error('Globe sent an unexpected answer. Refresh and try again.');
}

const isRun = (value: unknown) => {
  const run = record(value);
  return typeof run.runId === 'string' && typeof run.status === 'string';
};

function readDetail(value: unknown): Detail {
  const detail = record(value);
  check(isRun(detail.run) && Array.isArray(detail.steps));
  return detail as Detail;
}

function readDefinition(value: unknown): Draft {
  const made = record(record(value).definition);
  check(typeof made.name === 'string' && Number.isInteger(made.version));
  return made as Draft;
}

/** The wait that a signal can answer. Only the last step can still be waiting. */
export function openWait(detail: Detail | null): string | null {
  const step = detail?.steps.at(-1);
  return detail?.run.status === 'waiting' && step?.kind === 'wait' && step.status === 'running' &&
    step.name !== '[withheld]'
    ? step.name
    : null;
}

export const ended = (run: Run) => ENDED.includes(run.status);

export function scheduledTasks(snapshot: unknown): Task[] {
  const { widgets } = record(snapshot);
  check(Array.isArray(widgets));
  return widgets.map(record).flatMap((widget) =>
    ((widget.elements ?? []) as unknown[])
      .map(record)
      .flatMap((element) => (element.type === 'row' ? ((element.items ?? []) as unknown[]).map(record) : [element]))
      .filter((item) => item.type === 'button' && item.action?.type === 'runTask' &&
        typeof item.action.scheduledTaskId === 'string')
      .map((item) => ({ id: item.action.scheduledTaskId, label: shown(item.label), widget: shown(widget.title) })),
  );
}

export class Automation {
  capabilities: Capabilities | null = null;
  runs: Run[] = [];
  more = false;
  status = '';
  detail: Detail | null = null;
  drafts: Draft[] = [];
  tasks: Task[] = [];
  tasksProblem = '';
  pending: Pending | null = null;
  busy = false;
  message = '';
  readonly loading = new Set<string>();
  readonly operate: boolean;

  #context: DirectContext;
  #newId: () => string;
  #changed: () => void;
  // The ID of each change that isn't known to have landed or failed.
  #ids = new Map<string, string>();
  #asked: Record<string, number> = {};
  #stopTasks = () => {};
  #closed = false;

  constructor(context: DirectContext, newId: () => string, changed: () => void = () => {}) {
    this.#context = context;
    this.#newId = newId;
    this.#changed = changed;
    this.operate = context.permissions.includes('orchestration:operate') &&
      !context.permissions.includes('guest');
  }

  get live() {
    return !this.#closed && this.#context.current();
  }

  get allowed() {
    const { permissions } = this.#context;
    return permissions.includes('orchestration:read') && !permissions.includes('guest');
  }

  can(grant: keyof Capabilities): boolean {
    if (grant === 'read') return Boolean(this.capabilities?.read);
    return Boolean(this.operate && this.capabilities?.[grant]);
  }

  async start() {
    if (!this.allowed || !this.live) return;
    this.#stopTasks = this.#context.subscribe(
      'homeWidgets.subscribe',
      {},
      (value) => this.#tasks(value),
      () => this.#tasksLost(),
    );
    const projectId = this.#context.projectId;
    await this.#read(
      'capabilities',
      () => this.#context.request('orbit.workflows.capabilities', { projectId }),
      (value) => {
        this.capabilities = record(value) as Capabilities;
      },
    );
    if (this.can('read')) await this.list();
  }

  close() {
    this.#closed = true;
    this.pending = null;
    this.#stopTasks();
  }

  #tasks(value: unknown) {
    if (!this.live) return;
    try {
      this.tasks = scheduledTasks(value);
      this.tasksProblem = '';
    } catch (error) {
      this.tasks = [];
      this.tasksProblem = (error as Error).message;
    }
    this.#changed();
  }

  #tasksLost() {
    if (!this.live) return;
    this.tasks = [];
    this.tasksProblem = 'Scheduled tasks aren’t available.';
    this.#changed();
  }

  #run(request: Record<string, unknown>) {
    return this.#context.request('orbit.workflows.run', { projectId: this.#context.projectId, request });
  }

  // Only the newest answer of each kind is kept, and none after the context ends.
  async #read(kind: string, send: () => Promise<unknown>, take: (value: unknown) => void) {
    if (!this.live) return;
    const turn = (this.#asked[kind] = (this.#asked[kind] ?? 0) + 1);
    const latest = () => this.live && turn === this.#asked[kind];
    this.loading.add(kind);
    this.#changed();
    try {
      const value = await send();
      if (latest()) take(value);
    } catch (error) {
      if (latest()) this.message = shown((error as Error).message);
    }
    if (latest()) {
      this.loading.delete(kind);
      this.#changed();
    }
  }

  async #page(before?: string) {
    if (!this.can('read')) return;
    const request: Record<string, unknown> = { action: 'list', limit: PAGE };
    if (this.status) request.status = this.status;
    if (before) request.before = before;
    await this.#read('list', () => this.#run(request), (value) => {
      const page = record(value);
      check(Array.isArray(page.runs) && page.runs.every(isRun));
      this.runs = before ? [...this.runs, ...(page.runs as Run[])] : (page.runs as Run[]);
      this.more = page.more === true;
    });
  }

  list() {
    return this.#page();
  }

  async older() {
    const last = this.runs.at(-1);
    if (this.more && last && !this.loading.has('list')) await this.#page(last.runId);
  }

  async filter(status: string) {
    this.status = STATUSES.includes(status) ? status : '';
    this.runs = [];
    this.more = false;
    await this.list();
  }

  async open(runId: string) {
    if (!this.can('read')) return;
    this.detail = this.pending = null;
    await this.#reload(runId);
  }

  #reload(runId: string) {
    return this.#read('detail', () => this.#run({ action: 'read', runId }), (value) => {
      this.detail = readDetail(value);
    });
  }

  back() {
    this.detail = this.pending = null;
    this.#asked.detail = (this.#asked.detail ?? 0) + 1;
    this.loading.delete('detail');
    this.#changed();
  }

  #say(message: string) {
    this.message = message;
    this.#changed();
    return null;
  }

  #ask(question: string, action: string, send: Pending['send'], destructive = false): Pending | null {
    if (!this.live || this.busy) return null;
    this.pending = { question, action, destructive, send };
    this.message = '';
    this.#changed();
    return this.pending;
  }

  cancel(asked: Pending | null) {
    if (!asked || asked !== this.pending) return;
    this.pending = null;
    this.#changed();
  }

  // The button holds the question it was drawn for. A replaced one does nothing.
  async confirm(asked: Pending | null) {
    if (!asked || asked !== this.pending || this.busy || !this.live) return;
    this.pending = null;
    this.busy = true;
    this.message = '';
    this.#changed();
    try {
      await asked.send();
    } finally {
      this.busy = false;
      if (this.live) this.#changed();
    }
  }

  // `idField` names the request's idempotency key. The same change, confirmed
  // again after a lost answer, keeps its key so that the host runs it once.
  async #send(
    send: (key: Record<string, string>) => Promise<unknown>,
    done: (value: unknown) => string,
    idField?: string,
    signature = '',
  ) {
    let key: Record<string, string> = {};
    if (idField) {
      const id = this.#ids.get(signature) ?? this.#newId();
      this.#ids.set(signature, id);
      key = { [idField]: id };
    }
    let message: string;
    try {
      const value = await send(key);
      if (!this.live) return;
      message = done(value);
      this.#ids.delete(signature);
    } catch (error) {
      if (!this.live) return;
      const { uncertain, message: said } = error as Error & { uncertain?: boolean };
      if (!uncertain) this.#ids.delete(signature);
      message = uncertain
        ? 'Globe couldn’t confirm this, so it may have happened. Check before you try again.'
        : shown(said);
    }
    this.message = message;
  }

  // Shows what a change to a run left behind, whether or not it was confirmed.
  async #reread(runId?: string) {
    const note = this.message;
    await Promise.all([this.list(), runId && this.detail?.run.runId === runId ? this.#reload(runId) : null]);
    if (this.live && note) this.#say(note);
  }

  askStart(workflow: string, text: string) {
    if (!this.can('start')) return null;
    const name = workflow.trim();
    let input: unknown;
    try {
      input = JSON.parse(text.trim() || '{}');
    } catch {
      return this.#say('The input isn’t valid JSON.');
    }
    if (!name) return this.#say('Name the workflow to start.');
    const sent = JSON.stringify(input);
    return this.#ask(`Start ${shown(name)} with ${short(shown(sent))}?`, 'Start run', async () => {
      await this.#send(
        (key) => this.#run({ action: 'start', workflow: name, input, ...key }),
        (value) => {
          this.detail = readDetail(value);
          return `Started ${shown(this.detail.run.workflow)}.`;
        },
        'idempotencyKey',
        JSON.stringify(['start', name, sent]),
      );
      await this.#reread();
    });
  }

  askCancel(reason: string) {
    const run = this.detail?.run;
    if (!this.can('control') || !run || ended(run)) return null;
    const { runId } = run;
    const why = reason.trim();
    return this.#ask(`Cancel the run of ${shown(run.workflow)}?`, 'Cancel run', async () => {
      await this.#send(
        () => this.#run({ action: 'cancel', runId, ...(why && { reason: why }) }),
        (value) => {
          const next = readDetail(value);
          if (this.detail?.run.runId === runId) this.detail = next;
          return 'Cancellation accepted.';
        },
      );
      await this.#reread(runId);
    }, true);
  }

  askSignal(text: string) {
    const wait = openWait(this.detail);
    if (!this.can('control') || !wait) return null;
    const { runId } = this.detail!.run;
    let value: unknown;
    try {
      value = JSON.parse(text);
    } catch {
      return this.#say('The signal value isn’t valid JSON.');
    }
    const sent = JSON.stringify(value);
    return this.#ask(`Send ${short(shown(sent))} to ${shown(wait)}?`, 'Send signal', async () => {
      await this.#send(
        (key) => this.#run({ action: 'signal', runId, wait, value, ...key }),
        (reply) => {
          const { delivery, alreadyDelivered } = record(reply);
          check(delivery === 'delivered');
          return alreadyDelivered ? 'That signal had already arrived.' : 'Signal delivered.';
        },
        'signalId',
        JSON.stringify(['signal', runId, wait, sent]),
      );
      await this.#reread(runId);
    });
  }

  #keep({ name, version }: Draft) {
    this.drafts = [...this.drafts.filter((one) => one.name !== name || one.version !== version), { name, version }];
  }

  askDefine(source: string) {
    if (!this.can('drafts') || !source.trim()) return null;
    return this.#ask('Save this source as a private draft? It isn’t published.', 'Save draft', () =>
      this.#send(
        (key) => this.#run({ action: 'define', source, ...key }),
        (value) => {
          const draft = readDefinition(value);
          this.#keep(draft);
          return `Saved draft ${shown(draft.name)} version ${draft.version}.`;
        },
        'clientRequestId',
        JSON.stringify(['define', source]),
      ));
  }

  async findDraft(name: string, version: string) {
    const number = Number(version);
    if (!this.can('drafts') || !name.trim() || !Number.isInteger(number) || number < 1) return;
    await this.#read('draft', () => this.#run({ action: 'get', workflow: name.trim(), version: number }), (value) =>
      this.#keep(readDefinition(value)));
  }

  askRunDraft({ name: workflow, version }: Draft) {
    if (!this.can('drafts') || !this.can('start')) return null;
    return this.#ask(`Run draft ${shown(workflow)} version ${version}?`, 'Run draft', () =>
      this.#send(
        (key) => this.#run({ action: 'startDraft', workflow, version, ...key }),
        (value) => {
          const { run } = record(value);
          check(isRun(run));
          const result = run.result == null ? '' : ` Result: ${short(shown(JSON.stringify(run.result)))}`;
          return `Draft run ${run.status}.${result}`;
        },
        'clientRequestId',
        JSON.stringify(['startDraft', workflow, version]),
      ));
  }

  askDeleteDraft({ name: workflow, version }: Draft) {
    if (!this.can('drafts')) return null;
    return this.#ask(`Delete draft ${shown(workflow)} version ${version}?`, 'Delete draft', () =>
      this.#send(
        () => this.#run({ action: 'delete', workflow, version }),
        (value) => {
          check(record(value).deleted === true);
          this.drafts = this.drafts.filter((one) => one.name !== workflow || one.version !== version);
          return 'Draft deleted.';
        },
      ), true);
  }

  askRunTask({ id, label, widget }: Task) {
    if (!this.operate) return null;
    return this.#ask(`Run the scheduled task “${label}” from ${widget} now?`, 'Run now', () =>
      this.#send(
        () => this.#context.request('scheduledTasks.runNow', { id }),
        (value) => {
          const task = record(record(value).task);
          check(task.id === id);
          return task.lastRunQueued ? 'Task queued.' : 'Task started.';
        },
      ));
  }
}
