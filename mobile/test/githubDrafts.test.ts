import assert from 'node:assert/strict';
import { test } from 'node:test';
import { draftKey, dropDraft, dropDrafts, keepDraft, readDraft } from '../src/githubDrafts.ts';

test('a comment waits for its form to open again, and only for that one', () => {
  const key = draftKey('org/app', 8);
  keepDraft(key, { body: 'Looks go' });
  assert.equal(keepDraft(key, { body: 'Looks good' }).body, 'Looks good');
  // The user disconnects, signs in and types the name in another way.
  assert.equal(readDraft(draftKey('Org/App', 8)).body, 'Looks good');
  for (const other of [draftKey('org/app', 9), draftKey('org/b', 8), draftKey('org/app', 'issue')]) {
    assert.equal(readDraft(other).body, '');
  }
  dropDraft(key);
  assert.equal(readDraft(key).body, '');
});

test('a new pull request keeps every field, and each branch has its own', () => {
  const key = draftKey('org/app', 'pull', 'feature/a');
  assert.equal(readDraft(key, 'feature/a').head, 'feature/a');
  keepDraft(key, { title: 'Chat' }, 'feature/a');
  const kept = keepDraft(key, { base: 'main', ready: true }, 'feature/a');
  assert.deepEqual(kept, {
    title: 'Chat',
    body: '',
    base: 'main',
    head: 'feature/a',
    ready: true,
  });
  assert.deepEqual(readDraft(key, 'feature/a'), kept);
  assert.equal(readDraft(draftKey('org/app', 'pull', 'feature/b'), 'feature/b').title, '');
  dropDrafts();
  assert.equal(readDraft(key).title, '');
});
