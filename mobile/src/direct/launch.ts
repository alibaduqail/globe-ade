// Starting a supervised thread, in the words of the web app. A launch goes out
// once. If no reply says what became of it, the person may send that very
// request again, which the computer carries out at most once.

import { supervisable, type Shell } from './projection.ts';
import type { Rpc } from './rpc.ts';

export type Selection = { instanceId: string; model: string };
export type ModelChoice = { selection: Selection; label: string };
/** `root` is the project's folder. `worktree` is a separate copy of it. */
export type Workspace = 'root' | 'worktree';

export type Launch = {
  /** Names this request on the buttons that retry or put it away. */
  key: string;
  state: 'pending' | 'uncertain' | 'failed';
  problem?: string;
  /** What was reviewed and sent. */
  text: string;
  model: string;
  workspace: Workspace;
};

export type LaunchState = {
  draft: string;
  workspace: Workspace;
  /** Null until the computer has said which models it has. */
  models: readonly ModelChoice[] | null;
  loading: boolean;
  modelsProblem: string;
  /** What the next thread would run, or null until one is chosen. */
  model: ModelChoice | null;
  change: Launch | null;
  /** A confirmed thread that no screen has opened yet. */
  started: string | null;
};

/** What a launch needs of a connection that is up and may operate. */
export type LaunchPlace = { key: string; shell: Shell; line: Rpc };

type Sent = Launch & {
  threadId: string;
  /** Kept whole, so that a retry is the same request. */
  body: Record<string, unknown> & { projectId: string };
  retried: boolean;
};

const UNCERTAIN = 'Globe didn’t confirm that the thread started.';

const record = (value: unknown) =>
  (typeof value === 'object' && value !== null ? value : {}) as Record<string, unknown>;
const array = (value: unknown): unknown[] => (Array.isArray(value) ? value : []);
const same = (a: Selection, b: Selection) => a.instanceId === b.instanceId && a.model === b.model;

/** The installed models that the computer runs under supervision. */
export function launchModels(providers: unknown): ModelChoice[] {
  return array(providers).map(record).flatMap((provider) => {
    const { instanceId, displayName, enabled, installed, status, availability, auth } = provider;
    if (!enabled || !installed || status === 'error' || status === 'disabled' || availability === 'unavailable' ||
        record(auth).status === 'unauthenticated' || typeof instanceId !== 'string') return [];
    return array(provider.models).map(record).flatMap(({ slug, name }) => {
      if (typeof slug !== 'string' || !supervisable({ instanceId, model: slug })) return [];
      const label = slug === 'default' ? String(displayName) : `${displayName} · ${name || slug}`;
      return [{ selection: { instanceId, model: slug }, label }];
    });
  });
}

/** The first words of the message, which the computer shows until it has a better title. */
export const launchTitle = (text: string) =>
  Array.from(text.trim().replace(/[\s\p{Cc}]+/gu, ' ')).slice(0, 80).join('');

export function createLauncher(deps: {
  newId(): string;
  changed(): void;
  place(): LaunchPlace | null;
  mayOperate(): boolean;
  problem(text: string): string;
}) {
  let draft = '';
  let workspace: Workspace = 'worktree';
  let models: ModelChoice[] | null = null;
  let chosen: Selection | null = null;
  let loading: object | null = null;
  let modelsProblem = '';
  let sent: Sent | null = null;
  let started: string | null = null;

  /** Only a choice that is still listed counts. Another is never put in its place. */
  function model(shell: Shell | null): ModelChoice | null {
    const wanted = chosen ?? shell?.project.defaultModel;
    return (wanted && models?.find(({ selection }) => same(selection, wanted))) || null;
  }

  /** Everything that a Start button was drawn for, apart from the text. */
  function target(): string | null {
    const at = deps.place();
    const pick = model(at?.shell ?? null);
    if (!at || !pick) return null;
    const { id, root } = at.shell.project;
    return JSON.stringify([at.key, id, root, pick.selection, pick.label, workspace]);
  }

  const canStart = () => target() !== null && !sent && !started;

  function confirmed(launch: Sent) {
    // What was typed since then stays.
    if (draft === launch.text) draft = '';
    started = launch.threadId;
    sent = null;
  }

  function submit(at: LaunchPlace, launch: Sent) {
    at.line.send('orchestration.launchThread', launch.body, (result) => {
      if (sent !== launch) return;
      const value = 'value' in result ? record(result.value) : null;
      if (value && Number.isSafeInteger(value.sequence) && value.threadId === launch.threadId) {
        confirmed(launch);
      } else if ('error' in result && !result.error.uncertain && !launch.retried) {
        launch.state = 'failed';
        launch.problem = result.error.message;
      } else {
        launch.state = 'uncertain';
        // A refused retry says nothing about what the first try did.
        launch.problem = 'error' in result && !result.error.uncertain
          ? `${UNCERTAIN} ${result.error.message}`
          : UNCERTAIN;
      }
      deps.changed();
    });
    deps.changed();
  }

  return {
    read(shell: Shell | null): LaunchState {
      return {
        draft, workspace, models, modelsProblem, started,
        loading: loading !== null,
        model: model(shell),
        change: sent && {
          key: sent.key, state: sent.state, problem: sent.problem, text: sent.text,
          model: sent.model, workspace: sent.workspace,
        },
      };
    },

    /** What was typed and sent belongs to one session. */
    clear() {
      draft = '';
      workspace = 'worktree';
      chosen = sent = started = null;
    },

    /** The list belongs to one connection. A launch stays, to be looked up. */
    disconnected() {
      models = loading = null;
      modelsProblem = '';
    },

    /** The computer's own list settles what no reply did. */
    seen(shell: Shell) {
      if (sent && shell.threads.has(sent.threadId)) confirmed(sent);
    },

    actions: {
      load() {
        const at = deps.place();
        if (!at || loading) return;
        const mine = (loading = {});
        models = null;
        modelsProblem = '';
        at.line.send('server.getConfig', {}, (result) => {
          if (loading !== mine) return;
          loading = null;
          if ('error' in result) modelsProblem = 'Couldn’t read the models of that computer.';
          else models = launchModels(record(result.value).providers);
          deps.changed();
        });
        deps.changed();
      },

      write(text: string) {
        if (!deps.mayOperate()) return;
        draft = text;
        deps.changed();
      },

      chooseModel(selection: Selection) {
        if (!models?.some((one) => same(one.selection, selection))) return;
        chosen = selection;
        deps.changed();
      },

      chooseWorkspace(next: Workspace) {
        workspace = next;
        deps.changed();
      },

      target,
      canStart,

      /** `from` is the target that the button was drawn for. */
      start(from: string | null): boolean {
        const at = deps.place();
        const pick = model(at?.shell ?? null);
        if (!at || !pick || !canStart() || from !== target() || deps.problem(draft)) return false;
        const threadId = deps.newId();
        const key = deps.newId();
        sent = {
          key, threadId, state: 'pending', text: draft, model: pick.label, workspace, retried: false,
          body: {
            commandId: key, threadId, projectId: at.shell.project.id, title: launchTitle(draft),
            modelSelection: pick.selection, creationSource: 'mobile', runtimeMode: 'approval-required',
            interactionMode: 'default', workspaceStrategy: { type: workspace },
            initialMessage: { text: draft, messageId: deps.newId(), attachments: [] },
          },
        };
        submit(at, sent);
        return true;
      },

      /** Sends the unconfirmed request again, unchanged. Only a person asks for this. */
      retry(key: string): boolean {
        const at = deps.place();
        if (!at || sent?.key !== key || sent.state !== 'uncertain' || at.shell.project.id !== sent.body.projectId) {
          return false;
        }
        sent.state = 'pending';
        sent.problem = undefined;
        sent.retried = true;
        submit(at, sent);
        return true;
      },

      /** Puts away a problem that was read. The text stays in the draft. */
      dismiss(key: string) {
        if (sent?.key !== key || sent.state === 'pending') return;
        sent = null;
        deps.changed();
      },

      /** A screen took the started thread. */
      opened() {
        if (started === null) return;
        started = null;
        deps.changed();
      },
    },
  };
}

export type LaunchActions = ReturnType<typeof createLauncher>['actions'];
