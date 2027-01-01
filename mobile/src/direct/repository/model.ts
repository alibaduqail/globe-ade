// Files and Git for the open thread, without a screen. The computer owns every
// check. This only offers what its latest answer allows, and it never sends a
// change twice.

import { sha256 } from '@noble/hashes/sha2.js';
import { bytesToHex, utf8ToBytes } from '@noble/hashes/utils.js';
import { DirectError, type DirectContext } from '../context.ts';

const MAX_FILE = 512 * 1024;
/** More than this is too slow to type into on a phone. */
export const MAX_EDIT = 64 * 1024;
const MAX_PATCH = 2 * 1024 * 1024;
const MAX_ROWS = 512;
const BOM = '\ufeff';
// eslint-disable-next-line no-control-regex
const CONTROL = /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/;

export type Side = 'unstaged' | 'staged';
export type Target = { cwd: string; repository: string | null; name: string; write?: boolean };
export type Status = {
  repo: boolean;
  branch: string | null;
  head: string | null;
  paths: string[];
  complete: boolean;
  index: { revision: string; staged: string[]; unstaged: string[] } | null;
  writable: boolean;
};
export type Preview = { patch: string; lines: string[]; working: string[] };
type Form = { bom: boolean; extra: number; crlf: boolean; text: string };
export type OpenFile = {
  path: string;
  contents: string;
  truncated: boolean;
  form: Form | null;
  draft: string;
  stale: boolean;
};
export type Pending = {
  question: string;
  action: string;
  /** It drops text that isn't saved anywhere. */
  discards: boolean;
  run: () => Promise<unknown> | unknown;
};

type Fields = Record<string, unknown>;
const record = (value: unknown) =>
  (typeof value === 'object' && value !== null ? value : {}) as Fields;
const strings = (value: unknown): value is string[] =>
  Array.isArray(value) && value.every((one) => typeof one === 'string');

function check(ok: unknown): asserts ok {
  if (!ok) throw new Error('Globe sent an unexpected answer. Refresh and try again.');
}

function safePath(path: unknown): path is string {
  return (
    typeof path === 'string' &&
    path.length > 0 &&
    path.length <= 4096 &&
    !/[\u0000-\u001f\u007f\\]/.test(path) &&
    path[1] !== ':' &&
    path.split('/').every((part) => part && part !== '.' && part !== '..' && part.toLowerCase() !== '.git')
  );
}
const stageable = (path: string) => safePath(path) && !path.startsWith(':') && !/[*?[]/.test(path);

/** Direction overrides and invisible marks can disguise a name or a line of code. */
export const shown = (text: string) =>
  text.replace(
    /[\u200b-\u200f\u202a-\u202e\u2060-\u2069\ufeff]/g,
    (mark) => `\\u${mark.charCodeAt(0).toString(16).padStart(4, '0')}`,
  );

export const revision = (text: string) => `${text.length}:${bytesToHex(sha256(utf8ToBytes(text)))}`;

/** How the text must be written back, or null if it can't be edited here. */
export function textForm(file: Fields): Form | null {
  const { contents, byteLength } = file as { contents: string; byteLength: number };
  if (file.truncated || file.readOnly !== false) return null;
  const extra = byteLength - utf8ToBytes(contents).length;
  const inText = extra === 0 && contents.startsWith(BOM);
  if ((extra !== 0 && (extra !== 3 || contents.startsWith(BOM))) || contents.startsWith(BOM + BOM)) return null;
  if (byteLength > MAX_EDIT || CONTROL.test(contents)) return null;
  const crlf = contents.includes('\r');
  if (crlf && /[\r\n]/.test(contents.replaceAll('\r\n', ''))) return null;
  const plain = inText ? contents.slice(1) : contents;
  return { bom: inText, extra, crlf, text: crlf ? plain.replaceAll('\r\n', '\n') : plain };
}

export function encodeText(form: Form, text: string): string | null {
  const contents = (form.bom ? BOM : '') + (form.crlf ? text.replaceAll('\n', '\r\n') : text);
  if (text.includes('\r') || text.startsWith(BOM)) return null;
  if (utf8ToBytes(contents).length + form.extra > MAX_FILE) return null;
  return CONTROL.test(contents) ? null : contents;
}

export function readStatus(value: unknown, target: Target): Status {
  const body = record(value);
  check(typeof body.isRepo === 'boolean');
  check((body.orbitRepositoryId ?? null) === target.repository);
  const tree = record(body.workingTree);
  check(Array.isArray(tree.files));
  const paths = tree.files.map((file) => record(file).path);
  check(paths.every(safePath));
  const all = new Set(paths as string[]);
  check(all.size === paths.length);
  const complete =
    tree.filesOmitted !== true &&
    (tree.fileCount ?? all.size) === all.size &&
    (tree.rootPath ?? target.cwd) === target.cwd;
  let index: Status['index'] = null;
  if (body.orbitIndex) {
    const { revision: at, staged, unstaged } = record(body.orbitIndex);
    check(typeof at === 'string' && at && at === tree.filesDigest);
    check(strings(staged) && strings(unstaged));
    const covered = new Set([...staged, ...unstaged]);
    check(covered.size === all.size && [...all].every((path) => covered.has(path)));
    index = { revision: at, staged: [...staged], unstaged: [...unstaged] };
  }
  const branch = typeof body.refName === 'string' && body.refName ? body.refName : null;
  return {
    repo: body.isRepo,
    branch,
    head: typeof body.headSha === 'string' ? body.headSha : null,
    paths: paths as string[],
    complete,
    index,
    writable: Boolean(body.isRepo && branch && complete && index && body.orbitReadOnly !== true),
  };
}

const same = (a: string[], b: string[]) => a.length === b.length && a.every((one) => b.includes(one));

export function readPreview(value: unknown, status: Status, target: Target): Preview {
  const body = record(value);
  check(body.cwd === target.cwd && (body.orbitRepositoryId ?? null) === target.repository && status.index);
  const moved =
    body.branch !== status.branch ||
    (body.headSha ?? null) !== status.head ||
    body.revision !== status.index.revision ||
    !strings(body.staged) ||
    !strings(body.unstaged) ||
    !same(body.staged, status.index.staged) ||
    !same(body.unstaged, status.index.unstaged);
  if (moved) throw new Error('The checkout changed during the review. Refresh and review again.');
  const patch = body.stagedPatch;
  check(
    typeof patch === 'string' &&
      patch.length <= MAX_PATCH &&
      !patch.includes('\0') &&
      (patch === '') === (status.index.staged.length === 0),
  );
  const draft = body.workingPatch;
  check(draft == null || (typeof draft === 'string' && draft.length <= MAX_PATCH && !draft.includes('\0')));
  const working = typeof draft === 'string' && draft
    ? draft.replace(/\n$/, '').split('\n')
    : draft === null ? ['Working diff unavailable.'] : draft === '' ? ['No tracked changes.'] : [];
  return { patch, lines: patch.replace(/\n$/, '').split('\n'), working };
}

const words = (error: unknown) =>
  error instanceof Error && error.message ? error.message : 'Globe couldn’t complete the request.';
/** Only the computer's own clear refusal proves that nothing changed. */
const uncertain = (error: unknown) => !(error instanceof DirectError) || error.uncertain;

type Kind = 'search' | 'file' | 'status' | 'preview';

export class RepositoryModel {
  readonly canRead: boolean;
  readonly canSave: boolean;
  readonly canGit: boolean;
  view: 'files' | 'git';
  query = '';
  list: { paths: string[]; truncated: boolean } | null = null;
  file: OpenFile | null = null;
  status: Status | null = null;
  preview: Preview | null = null;
  pending: Pending | null = null;
  chosen = new Set<string>();
  commitMessage = '';
  message = '';
  busy = false;
  loading = new Set<Kind>();
  target: Target;
  targets: Target[];

  #context: DirectContext;
  #uuid: () => string;
  #changed: () => void;
  #main: Target;
  #asked: Record<Kind, number> = { search: 0, file: 0, status: 0, preview: 0 };
  #stopShell = () => {};
  #closed = false;

  constructor(context: DirectContext, uuid: () => string, changed: () => void = () => {}) {
    const has = (grant: string) => context.permissions.includes(grant);
    this.#context = context;
    this.#uuid = uuid;
    this.#changed = changed;
    this.canRead = has('filesystem:read');
    this.canSave = this.canRead && has('filesystem:write');
    this.canGit = has('source-control:write');
    this.view = this.canRead ? 'files' : 'git';
    this.#main = { cwd: context.cwd, repository: null, name: 'Thread checkout' };
    this.target = this.#main;
    this.targets = [this.#main];
  }

  start() {
    // Approval of a shared repository can be withdrawn at any time, so follow
    // the shell instead of keeping the first answer.
    this.#stopShell = this.#context.subscribe(
      'orchestration.subscribeShell',
      { requestCompletionMarker: true },
      (value) => this.#shell(value),
      () => this.#approvals([]),
    );
    if (this.canRead) void this.search('');
    else if (this.canGit) void this.refresh();
  }

  close() {
    if (this.#closed) return;
    this.#closed = true;
    this.pending = null;
    this.#stopShell();
  }

  get live() {
    return !this.#closed && this.#context.current();
  }
  get dirty() {
    return Boolean(this.file?.form && this.file.draft !== this.file.form.text);
  }
  get writable() {
    return Boolean(this.canGit && this.status?.writable && this.target.write !== false);
  }
  get canCommit() {
    const message = this.commitMessage.trim();
    return Boolean(
      this.writable && !this.busy && this.preview?.patch && message && message.length <= 10000 && !CONTROL.test(message),
    );
  }

  #draw() {
    if (!this.#closed) this.#changed();
  }

  #say(text: string) {
    this.message = text;
    this.#draw();
  }

  #shell(value: unknown) {
    const body = record(value);
    const projects = record(body.snapshot).projects;
    const project = record(
      body.kind === 'project.updated'
        ? body.project
        : Array.isArray(projects)
          ? projects.find((one) => record(one).id === this.#context.projectId)
          : null,
    );
    if (project.id !== this.#context.projectId) return;
    // Isolated worktrees never borrow the project's shared repositories.
    const folders =
      project.workspaceRoot === this.#context.cwd && Array.isArray(project.trackedFolders)
        ? project.trackedFolders.slice(0, 128).map(record)
        : [];
    this.#approvals(
      folders.flatMap(({ path, name, orbitRepositoryId, orbitGitWrite }) =>
        typeof orbitRepositoryId === 'string' &&
        typeof path === 'string' &&
        path.startsWith('/') &&
        typeof name === 'string'
          ? [{ cwd: path, repository: orbitRepositoryId, name, write: orbitGitWrite === true }]
          : [],
      ),
    );
  }

  #approvals(repositories: Target[]) {
    this.targets = [this.#main, ...repositories];
    const now = this.targets.find((one) => one.repository === this.target.repository && one.cwd === this.target.cwd);
    if (!now || now.write !== this.target.write) {
      this.#switch(now ?? this.#main);
      this.message = 'Access to that repository changed. Refresh before you continue.';
    } else this.target = now;
    this.#draw();
  }

  #drop(kind: Kind) {
    this.#asked[kind]++;
    this.loading.delete(kind);
  }

  #forgetGit() {
    this.#drop('status');
    this.#drop('preview');
    this.status = this.preview = this.pending = null;
    this.chosen.clear();
  }

  #switch(target: Target) {
    this.target = target;
    this.#forgetGit();
  }

  choose(cwd: string) {
    const target = this.targets.find((one) => one.cwd === cwd);
    if (!target || target === this.target || this.busy) return;
    this.#switch(target);
    return this.refresh();
  }

  show(view: 'files' | 'git') {
    if (view === 'files' && !this.canRead) return;
    this.view = view;
    this.pending = null;
    this.#draw();
    if (view === 'git' && !this.status) return this.refresh();
  }

  /** Only the latest question of a kind may change the screen. */
  async #read(kind: Kind, tag: string, payload: Fields, apply: (value: unknown) => void) {
    if (!this.live) return;
    const mine = ++this.#asked[kind];
    const latest = () => this.live && mine === this.#asked[kind];
    this.loading.add(kind);
    this.#draw();
    try {
      const value = await this.#context.request(tag, payload);
      if (latest()) apply(value);
    } catch (error) {
      if (latest()) this.message = words(error);
    }
    if (latest()) {
      this.loading.delete(kind);
      this.#draw();
    }
  }

  search(query: string) {
    if (!this.canRead) return;
    this.query = query.slice(0, 256);
    const payload = { cwd: this.#context.cwd, query: this.query.trim(), limit: 200, kind: 'file' };
    return this.#read('search', 'projects.searchEntries', payload, (value) => {
      const body = record(value);
      check(Array.isArray(body.entries));
      const paths = body.entries
        .map(record)
        .flatMap((entry) => (entry.kind === 'file' && safePath(entry.path) ? [entry.path] : []))
        .slice(0, 200);
      this.list = { paths, truncated: body.truncated === true };
      this.message = '';
    });
  }

  open(path: string): Pending | Promise<void> | undefined {
    if (!this.canRead || this.busy || !safePath(path)) return;
    if (this.dirty) {
      return this.#ask(`Discard your unsaved edits to ${shown(this.file!.path)}?`, 'Discard edits', true, () => {
        this.file = null;
        return this.open(path);
      });
    }
    this.pending = null;
    this.file = null;
    return this.#read('file', 'projects.readFile', { cwd: this.#context.cwd, relativePath: path }, (value) => {
      const body = record(value);
      const { contents } = body;
      check(
        body.relativePath === path &&
          typeof contents === 'string' &&
          Number.isSafeInteger(body.byteLength) &&
          contents.length <= MAX_FILE,
      );
      const form = this.canSave ? textForm(body) : null;
      this.file = {
        path,
        contents,
        truncated: body.truncated === true,
        form,
        draft: form ? form.text : contents,
        stale: false,
      };
      this.message = '';
    });
  }

  closeFile() {
    if (this.busy) return;
    const drop = () => {
      this.#drop('file');
      this.file = null;
      this.#draw();
    };
    if (this.dirty) return this.#ask('Discard your unsaved edits?', 'Discard edits', true, drop);
    drop();
  }

  edit(text: string) {
    if (!this.file?.form || this.busy) return;
    this.file.draft = text;
    this.pending = null;
    this.#draw();
  }

  save() {
    const file = this.file;
    if (!this.canSave || !file?.form || !this.dirty || file.stale || this.busy) return;
    const contents = encodeText(file.form, file.draft);
    if (contents === null) return this.#say('This text is too large or has characters that Globe can’t save.');
    return this.#ask(`Save ${shown(file.path)} to the checkout?`, 'Save file', false, () => this.#save(file, contents));
  }

  async #save(file: OpenFile, contents: string) {
    try {
      const value = await this.#context.request('projects.writeFile', {
        cwd: this.#context.cwd,
        relativePath: file.path,
        contents,
        ifRevisions: [revision(file.contents)],
      });
      check(record(value).relativePath === file.path);
      if (!this.live) return;
      file.contents = contents;
      file.form = { ...file.form!, text: file.draft };
      this.#forgetGit();
      this.message = `Saved ${shown(file.path)}.`;
    } catch (error) {
      if (!this.live) return;
      const changed = error instanceof DirectError && error.body.failure === 'changed_on_disk';
      file.stale = changed || uncertain(error);
      this.message = uncertain(error)
        ? 'The save may have happened. Your text is still here. Reload the file and check it before saving again.'
        : changed
          ? 'The file changed on the computer. Your text is still here. Copy it, then reload.'
          : words(error);
    }
  }

  reload() {
    const file = this.file;
    if (!file || this.busy) return;
    const again = () => {
      this.file = null;
      return this.open(file.path);
    };
    return this.dirty
      ? this.#ask('Discard your edits and read the latest file?', 'Discard and reload', true, again)
      : again();
  }

  refresh() {
    if (this.busy || !(this.canRead || this.canGit)) return;
    const target = this.target;
    // A new status replaces the computer's record of the review.
    this.#forgetGit();
    const payload: Fields = { cwd: target.cwd };
    if (target.repository) Object.assign(payload, this.#identity(), { orbitRepositoryId: target.repository });
    return this.#read('status', 'vcs.refreshStatus', payload, (value) => {
      this.status = readStatus(value, target);
      this.message = '';
    });
  }

  toggle(side: Side, path: string) {
    if (!this.writable || this.busy || !this.status?.index?.[side].includes(path)) return;
    const key = `${side}\0${path}`;
    if (!this.chosen.delete(key)) this.chosen.add(key);
    this.pending = null;
    this.#draw();
  }

  picked(side: Side) {
    return this.status?.index?.[side].filter((path) => this.chosen.has(`${side}\0${path}`)) ?? [];
  }

  #identity() {
    return { projectId: this.#context.projectId, threadId: this.#context.threadId };
  }

  #mutation(status: Status, extra: Fields): Fields {
    return {
      cwd: this.target.cwd,
      ...this.#identity(),
      ...extra,
      revision: status.index!.revision,
      expectedBranch: status.branch,
      actionId: this.#uuid(),
      ...(this.target.repository && { orbitRepositoryId: this.target.repository }),
    };
  }

  /** "unstaged" files get staged, and "staged" files get unstaged. */
  move(side: Side) {
    const paths = this.picked(side);
    const status = this.status;
    if (!this.writable || this.busy || !status || !paths.length) return;
    const size = paths.reduce((sum, path) => sum + utf8ToBytes(path).length + 1, 0);
    if (paths.length > MAX_ROWS || !paths.every(stageable) || size > 96 * 1024) {
      return this.#say('Globe can’t change these files together. Choose fewer, or use Git on the computer.');
    }
    const verb = side === 'unstaged' ? 'Stage' : 'Unstage';
    const count = `${paths.length} ${paths.length === 1 ? 'file' : 'files'}`;
    return this.#ask(`${verb} ${count} on ${shown(status.branch!)}?`, `${verb} ${count}`, false, async () => {
      if (this.status !== status) return;
      await this.#git(`orbit.git.${verb.toLowerCase()}`, this.#mutation(status, { filePaths: paths }), (value) => {
        check(record(value).applied === true);
        return `${verb}d ${count}.`;
      });
    });
  }

  review() {
    const { status, target } = this;
    if (!this.writable || this.busy || !status) return;
    this.preview = this.pending = null;
    const payload = {
      cwd: target.cwd,
      ...this.#identity(),
      ...(target.repository && { orbitRepositoryId: target.repository }),
    };
    return this.#read('preview', 'orbit.git.preview', payload, (value) => {
      if (this.status !== status) return;
      this.preview = readPreview(value, status, target);
      this.message = '';
    });
  }

  write(message: string) {
    this.commitMessage = message;
    this.pending = null;
    this.#draw();
  }

  commit() {
    const { status, preview } = this;
    if (!this.canCommit || !status?.index) return;
    const message = this.commitMessage.trim();
    const count = status.index.staged.length;
    const question = `Commit ${count} staged ${count === 1 ? 'file' : 'files'} to ${shown(status.branch!)}?`;
    return this.#ask(question, 'Commit', false, async () => {
      if (this.status !== status || this.preview !== preview) return;
      await this.#git('orbit.git.commitStaged', this.#mutation(status, { commitMessage: message }), (value) => {
        const body = record(value);
        if (body.status === 'skipped_no_changes') return 'There was nothing to commit.';
        check(body.status === 'created' && typeof body.commitSha === 'string');
        this.commitMessage = '';
        const done = `Committed ${body.commitSha.slice(0, 8)}.`;
        this.#context.notice(done);
        return done;
      });
    });
  }

  async #git(tag: string, payload: Fields, done: (value: unknown) => string) {
    let message: string;
    try {
      message = done(await this.#context.request(tag, payload));
    } catch (error) {
      message = uncertain(error)
        ? 'Git may have completed this. Check the branch and staged files before trying again.'
        : words(error);
    }
    if (!this.live) return;
    // Whatever happened, the old review no longer describes the checkout.
    this.busy = false;
    await this.refresh();
    this.message = message;
  }

  #ask(question: string, action: string, discards: boolean, run: Pending['run']) {
    this.pending = { question, action, discards, run };
    this.#draw();
    return this.pending;
  }

  cancel(asked: Pending) {
    if (asked !== this.pending) return;
    this.pending = null;
    this.#draw();
  }

  /** The button holds the question that it was shown for. A replaced one does nothing. */
  async confirm(asked: Pending) {
    if (asked !== this.pending || this.busy || !this.live) return;
    this.pending = null;
    // Discarding only reads, so it must not block the read that it starts.
    this.busy = !asked.discards;
    this.#draw();
    try {
      await asked.run();
    } finally {
      this.busy = false;
      this.#draw();
    }
  }
}
