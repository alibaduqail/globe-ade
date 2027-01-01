// Files and Git over a direct connection, against a scripted computer.

import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { test } from 'node:test';
import { DirectError, type DirectContext } from '../src/direct/context.ts';
import {
  MAX_EDIT,
  RepositoryModel,
  encodeText,
  revision,
  shown,
  textForm,
} from '../src/direct/repository/model.ts';

type Reply = unknown | ((payload: Record<string, unknown>) => unknown);

function rig(replies: Record<string, Reply>, permissions = ['filesystem:read', 'filesystem:write', 'source-control:write']) {
  const sent: [string, Record<string, unknown>][] = [];
  const shell: ((value: unknown) => void)[] = [];
  const state = { current: true };
  const context: DirectContext = {
    sessionId: 's',
    projectId: 'p',
    threadId: 't',
    cwd: '/w',
    permissions,
    current: () => state.current,
    notice: () => {},
    async request(tag, payload) {
      sent.push([tag, payload]);
      const reply = replies[tag];
      const value = typeof reply === 'function' ? await reply(payload) : reply;
      if (value instanceof Error) throw value;
      return value;
    },
    subscribe(_tag, _payload, chunk) {
      shell.push(chunk);
      return () => {};
    },
  };
  const model = new RepositoryModel(context, () => 'action');
  const tags = () => sent.map(([tag]) => tag);
  return { model, sent, tags, shell, state };
}

const opened = (contents: string, extra = {}) => ({
  relativePath: 'a.txt',
  contents,
  byteLength: Buffer.byteLength(contents),
  truncated: false,
  readOnly: false,
  ...extra,
});
const status = (staged: string[], unstaged: string[], extra = {}) => ({
  isRepo: true,
  refName: 'work',
  headSha: 'abc',
  workingTree: {
    rootPath: '/w',
    filesDigest: 'v1',
    fileCount: staged.length + unstaged.length,
    files: [...staged, ...unstaged].map((path) => ({ path })),
  },
  orbitIndex: { revision: 'v1', staged, unstaged },
  ...extra,
});

test('the revision and the encoding match what the computer compares', () => {
  const text = 'héllo 🦀\r\n';
  assert.equal(revision(text), `${text.length}:${createHash('sha256').update(text).digest('hex')}`);
  const form = textForm(opened('\ufeffa\r\n'))!;
  assert.equal(encodeText(form, 'b\n'), '\ufeffb\r\n');
  assert.equal(textForm(opened('x'.repeat(MAX_EDIT + 1))), null);
  assert.equal(textForm(opened('a\nb\r\n')), null);
  assert.equal(shown('a\u202eb'), 'a\\u202eb');
});

test('a save is sent once, after a confirmation, and keeps the text if its result is unknown', async () => {
  const r = rig({
    'projects.readFile': opened('old'),
    'projects.writeFile': new DirectError('Lost', true),
  });
  await r.model.open('a.txt');
  r.model.edit('mine');
  const asked = r.model.save()!;
  assert.deepEqual(r.tags(), ['projects.readFile']);
  await r.model.confirm(asked);
  await r.model.confirm(asked);
  assert.deepEqual(r.sent.slice(1), [
    ['projects.writeFile', { cwd: '/w', relativePath: 'a.txt', contents: 'mine', ifRevisions: [revision('old')] }],
  ]);
  assert.equal(r.model.file?.draft, 'mine');
  assert.equal(r.model.save(), undefined);
});

test('a cancelled, replaced or outdated question does nothing', async () => {
  const r = rig({ 'projects.readFile': opened('old'), 'projects.writeFile': { relativePath: 'a.txt' } });
  await r.model.open('a.txt');
  r.model.edit('one');
  const first = r.model.save()!;
  r.model.edit('two');
  await r.model.confirm(first);
  const second = r.model.save()!;
  r.model.cancel(second);
  await r.model.confirm(second);
  const third = r.model.save()!;
  r.state.current = false;
  await r.model.confirm(third);
  assert.deepEqual(r.tags(), ['projects.readFile']);
});

test('staging and committing carry the reviewed revision, branch and checkout', async () => {
  let staged = false;
  const r = rig({
    'vcs.refreshStatus': () => (staged ? status(['a.txt'], []) : status([], ['a.txt'])),
    'orbit.git.stage': () => {
      staged = true;
      return { applied: true };
    },
    'orbit.git.preview': {
      cwd: '/w',
      branch: 'work',
      headSha: 'abc',
      revision: 'v1',
      staged: ['a.txt'],
      unstaged: [],
      stagedPatch: '+new\n',
    },
    'orbit.git.commitStaged': { status: 'created', commitSha: '0123456789', subject: 'x' },
  });
  await r.model.refresh();
  r.model.toggle('unstaged', 'a.txt');
  await r.model.confirm(r.model.move('unstaged')!);
  r.model.write('x');
  assert.equal(r.model.commit(), undefined);
  await r.model.review();
  await r.model.confirm(r.model.commit()!);
  const common = { cwd: '/w', projectId: 'p', threadId: 't', revision: 'v1', expectedBranch: 'work', actionId: 'action' };
  const writes = r.sent.filter(([tag]) => tag === 'orbit.git.stage' || tag === 'orbit.git.commitStaged');
  assert.deepEqual(writes, [
    ['orbit.git.stage', { ...common, filePaths: ['a.txt'] }],
    ['orbit.git.commitStaged', { ...common, commitMessage: 'x' }],
  ]);
  assert.equal(r.model.message, 'Committed 01234567.');
});

test('a refused change says why, and an unknown one says to check first', async () => {
  for (const [error, says] of [
    [new DirectError('The checkout changed.', false), /checkout changed/],
    [new DirectError('Lost', true), /may have completed/],
  ] as const) {
    const r = rig({ 'vcs.refreshStatus': status([], ['a.txt']), 'orbit.git.stage': error });
    await r.model.refresh();
    r.model.toggle('unstaged', 'a.txt');
    await r.model.confirm(r.model.move('unstaged')!);
    assert.match(r.model.message, says);
    assert.equal(r.tags().filter((tag) => tag === 'orbit.git.stage').length, 1);
  }
});

test('without the grant, or on a read-only checkout, nothing can change', async () => {
  const reader = rig({ 'projects.readFile': opened('x'), 'vcs.refreshStatus': status([], ['a.txt']) }, [
    'filesystem:read',
  ]);
  await reader.model.open('a.txt');
  assert.equal(reader.model.file?.form, null);
  await reader.model.refresh();
  assert.equal(reader.model.writable, false);
  const locked = rig({ 'vcs.refreshStatus': status([], ['a.txt'], { orbitReadOnly: true }) });
  await locked.model.refresh();
  assert.equal(locked.model.writable, false);
});

test('a withdrawn repository approval drops its changes at once', async () => {
  const r = rig({
    'projects.searchEntries': { entries: [] },
    'vcs.refreshStatus': status([], ['a.txt'], {
      orbitRepositoryId: 'repo',
      workingTree: { ...status([], ['a.txt']).workingTree, rootPath: '/lib' },
    }),
  });
  r.model.start();
  const snapshot = (trackedFolders: unknown[]) => ({
    kind: 'snapshot',
    snapshot: { projects: [{ id: 'p', workspaceRoot: '/w', trackedFolders }] },
  });
  r.shell[0]!(snapshot([{ name: 'Lib', path: '/lib', orbitRepositoryId: 'repo', orbitGitWrite: true }]));
  await r.model.choose('/lib');
  assert.equal(r.model.writable, true);
  r.shell[0]!(snapshot([]));
  assert.equal(r.model.target.cwd, '/w');
  assert.equal(r.model.status, null);
});
