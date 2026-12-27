import assert from 'node:assert/strict';
import { test } from 'node:test';
import { github, matches, repository, type Entry } from '../src/github.ts';

test('only GitHub.com repository paths can receive authenticated requests', () => {
  assert.equal(repository(' https://github.com/org/app.git '), 'org/app');
  assert.equal(repository('user/app-name.test/'), 'user/app-name.test');
  for (const name of [
    'org/..',
    'org/.',
    'org/app/issues',
    'org/%2e%2e',
    'https://github.com.evil/a/b',
    'org/app?token',
    'a/b#1',
    'a/b\\c',
  ]) {
    assert.throws(() => repository(name));
  }
});

const pull: Entry = {
  number: 8,
  title: 'Fix menu',
  user: { login: 'Ada' },
  body: null,
  labels: [{ name: 'mobile' }],
  state: 'open',
  draft: true,
  head: { ref: 'fix/ui', sha: 'abc' },
  base: { ref: 'main' },
  updated_at: '',
};

test('search combines thread branch, draft state, author, label and PR number', () => {
  for (const query of ['menu', '#8', 'ADA', 'mobile', 'main', 'fix/ui']) {
    assert.ok(matches(pull, query, 'Drafts', 'fix/ui'));
  }
  assert.equal(matches(pull, '', 'Ready'), false);
  assert.equal(matches(pull, '', 'Drafts', 'fix/other'), false);
  assert.equal(matches(pull, 'unrelated', 'All PRs'), false);
});

test('public reads omit credentials and the issues page excludes pull requests', async (t) => {
  t.mock.method(globalThis, 'fetch', async (url: string, init: RequestInit) => {
    assert.equal(
      url,
      'https://api.github.com/repos/org/app/issues?state=open&sort=updated&direction=desc&per_page=30&page=2',
    );
    assert.equal(new Headers(init.headers).has('Authorization'), false);
    assert.equal(init.method, 'GET');
    return Response.json([{ number: 1 }, ...Array(29).fill({ pull_request: {} })]);
  });
  const api = github('org/app', '', new AbortController().signal);
  assert.deepEqual(await api.list(false, 'open', 2), { entries: [{ number: 1 }], more: true });
});

test('PR creation, issue creation and comments use different routes and preserve the draft', async (t) => {
  const requests: [string, object][] = [];
  const controller = new AbortController();
  t.mock.method(globalThis, 'fetch', async (url: string, init: RequestInit) => {
    assert.equal(init.signal, controller.signal);
    assert.equal(init.method, 'POST');
    assert.equal(new Headers(init.headers).get('Authorization'), 'Bearer test-only');
    requests.push([url, JSON.parse(String(init.body))]);
    return Response.json(pull);
  });
  const api = github('org/app', 'test-only', controller.signal);
  const branch = { head: 'feature/chat', base: 'main', draft: true };
  await api.create('Chat', 'First draft', branch);
  await api.create('Bug', 'Details');
  await api.comment(8, 'Looks good');
  const root = 'https://api.github.com/repos/org/app/';
  assert.deepEqual(requests, [
    [root + 'pulls', { title: 'Chat', body: 'First draft', ...branch }],
    [root + 'issues', { title: 'Bug', body: 'Details' }],
    [root + 'issues/8/comments', { body: 'Looks good' }],
  ]);
});

test('a failed write is never retried or echoed', async (t) => {
  const mock = t.mock.method(
    globalThis,
    'fetch',
    async () => new Response('private text', { status: 403 }),
  );
  const api = github('org/app', 'test-only', new AbortController().signal);
  await assert.rejects(
    api.comment(8, 'private text'),
    /^Error: Check token permissions and the GitHub rate limit\.$/,
  );
  assert.equal(mock.mock.callCount(), 1);
});

test('a branch with slashes is scoped on the server across pages and file requests', async (t) => {
  const urls: string[] = [];
  t.mock.method(globalThis, 'fetch', async (url: string) => {
    urls.push(url);
    return Response.json([]);
  });
  const api = github('org/app', '', new AbortController().signal);
  const branch = 'feature/api&v2';
  await api.list(true, 'all', 3, branch);
  await api.commits(branch, 1);
  await api.contents('docs/a file#1.md', branch);
  assert.deepEqual(
    urls.map((url) => url.split('/app/')[1]),
    [
      'pulls?state=all&sort=updated&direction=desc&per_page=30&page=3&head=org%3Afeature%2Fapi%26v2',
      'commits?per_page=30&page=1&sha=feature%2Fapi%26v2',
      'contents/docs/a%20file%231.md?ref=feature%2Fapi%26v2',
    ],
  );
  await assert.rejects(api.contents('../other', ''));
  assert.equal(urls.length, 3);
});
