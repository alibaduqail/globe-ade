// What an agent changed, on the phone: what is asked, and how a diff becomes
// rows that a phone can draw.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  changesNotice,
  describe,
  diffRows,
  fileRows,
  nothingToShow,
  spokenRow,
} from '../src/present-changes.ts';
import { offers } from '../src/present-organize.ts';
import type { ChangedFile } from '../src/protocol.ts';
import { HELLO, rig } from './support.ts';

const FILE: ChangedFile = {
  id: '1',
  path: 'src/theme.rs',
  area: 'working',
  kind: 'modified',
  added: 1,
  removed: 2,
};
const shown = (diff: string) => diffRows(diff).map((row) => [row.kind, row.text]);

test('only a computer that offers it is asked, and by the id of the file', async () => {
  for (const features of [[], ['organize'], ['organize', 'changes', 'something-new']]) {
    const r = rig();
    r.client.start();
    r.socket().receive({ ...HELLO, features });
    r.socket().reply('sign_in');
    const [computer] = r.client.getState().computers;
    assert.equal(offers(computer, 'changes'), features.includes('changes'));
  }
  const r = rig();
  assert.equal((await r.client.listChanges('thread-1')).kind, 'not_sent');
  r.client.start();
  r.socket().receive({ ...HELLO, features: ['changes'] });
  r.socket().reply('sign_in');
  const list = r.client.listChanges('thread-1');
  // The old name of a rename is kept, along with an unfamiliar area.
  const file = { ...FILE, area: 'stashed', kind: 'renamed', from: 'old.rs' };
  r.socket().reply('list_changes', { kind: 'change_list', files: [file], total: 7 });
  const reply = await list;
  assert.ok(reply.kind === 'result' && reply.result.kind === 'change_list');
  const { files, total } = reply.result;
  assert.deepEqual([files, total], [[file], 7]);
  assert.equal(describe(files[0]!).kind, 'Renamed');
  assert.match(describe(files[0]!).spoken, /was old\.rs/);
  assert.deepEqual(fileRows(files).map((row) => row.key), ['Other', '1']);

  const diff = r.client.readChange('thread-1', '1');
  const { thread, change } = r.socket().last('read_change');
  assert.deepEqual([thread, change], ['thread-1', '1']);
  r.socket().fail();
  assert.match(changesNotice(await diff, 'file')!, /connection dropped/);
});

test('a file says its name, its kind and its lines', () => {
  const about = describe(FILE);
  assert.deepEqual([about.folder, about.name], ['src/', 'theme.rs']);
  assert.equal(about.spoken, 'src/theme.rs, Edited, 1 line added, 2 lines removed');
  const icon = describe({ id: '2', path: 'moon.png', area: 'working', kind: 'added', binary: true });
  assert.deepEqual([icon.added, icon.spoken], [null, 'moon.png, New, binary file']);
  assert.equal(describe({ ...FILE, path: 'x\u202ecod.exe' }).name, 'x⟨U+202E⟩cod.exe');
  const two = [FILE, { ...FILE, id: '2', area: 'staged' }, { ...FILE, id: '3' }];
  assert.deepEqual(
    fileRows(two).map((row) => (row.type === 'heading' ? [row.title, row.count] : row.key)),
    [['Not staged', 2], '1', '3', ['Staged', 1], '2'],
  );
});

test('a diff becomes lines that say what they are without color', () => {
  const diff = `diff --git a/a b/a
index 1..2 100644
--- a/a
+++ b/a
@@ -3,4 +5,4 @@ fn theme() {
 same\r
--- a comment
+++ more
+
@@ -9 +11 @@
-end
\\ No newline at end of file
`;
  assert.deepEqual(shown(diff), [
    ['place', 'Line 5 · fn theme() {'],
    ['same', 'same'],
    ['removed', '-- a comment'],
    ['added', '++ more'],
    ['added', ''],
    ['place', 'Line 11'],
    ['removed', 'end'],
    ['note', 'No new line at the end of the file'],
  ]);
  const spoken = diffRows(diff).map(spokenRow);
  assert.deepEqual(spoken.slice(1, 5), [
    'same',
    'Removed: -- a comment',
    'Added: ++ more',
    'Added: Empty line',
  ]);
  // Both sides of a conflict have a sign of their own.
  const conflict = 'diff --cc a\n@@@ -1,1 -1,1 +1,5 @@@\n++<<<<<<< ours\n +one\n+ two\n  both\n';
  assert.deepEqual(shown(conflict).map(([kind]) => kind), ['place', 'added', 'added', 'added', 'same']);
});

test('no row is too long to draw, and none of the text is lost', () => {
  const long = `${'x'.repeat(399)}🌍${'y'.repeat(200_000)}`;
  const rows = diffRows(`@@ -0,0 +1 @@\n+${long}\n`).slice(1);
  assert.ok(rows.every((row) => row.text.length <= 401 && row.kind === 'added'));
  assert.equal(rows.map((row) => row.text).join(''), long);
  assert.deepEqual(rows.slice(0, 2).map((row) => row.more), [false, true]);
  assert.ok(rows[0]!.text.endsWith('🌍'));
  // As many lines as fit into the largest diff.
  assert.equal(diffRows(`@@ -0,0 +1 @@\n${'+\n'.repeat(131_000)}`).length, 131_001);
});

test('a file without lines says why', () => {
  const say = (diff: string, more = {}, file: Partial<ChangedFile> = {}) =>
    nothingToShow({ diff, ...more }, { ...FILE, ...file });
  assert.match(say('', { binary: true }), /binary/);
  assert.match(say('diff --git a/a b/a\nold mode 100644\nnew mode 100755\n'), /permissions/);
  assert.match(say('', {}, { kind: 'added' }), /empty/);
  assert.match(say(''), /No line/);
});

test('what went wrong is said in plain words', () => {
  const refused = (code: string, message = 'Why.') =>
    changesNotice({ kind: 'error', error: { code, message } }, 'file');
  assert.match(refused('not_found')!, /new list/);
  assert.match(refused('busy')!, /in a moment/);
  assert.equal(refused('failed', 'Git took too long.'), 'Git took too long.');
  assert.match(changesNotice({ kind: 'not_sent' }, 'list')!, /isn’t connected/);
  assert.equal(changesNotice({ kind: 'result', result: { kind: 'done' } }, 'list'), null);
});
