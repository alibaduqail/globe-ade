// The phone must keep no answer of GitHub on its disk.

import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { test } from 'node:test';
import { github } from '../src/github.ts';
import { beginGitHub, finishGitHub, verificationPage } from '../src/githubLogin.ts';

test('no request to GitHub may be stored or answered from the disk', async (t) => {
  const { signal } = new AbortController();
  // Checked at the end: a check that throws in here would look like a lost connection.
  const seen: [url: string, cache: string | null, signal: unknown][] = [];
  t.mock.method(globalThis, 'fetch', async (url: string, init: RequestInit) => {
    seen.push([url, new Headers(init?.headers).get('Cache-Control'), init?.signal]);
    if (url.endsWith('/device/code')) {
      return Response.json({
        device_code: 'device',
        user_code: 'ABCD-1234',
        verification_uri: verificationPage,
        expires_in: 900,
      });
    }
    if (url.endsWith('/access_token')) return Response.json({ access_token: 'test-only' });
    if (url.endsWith('/user')) return Response.json({ login: 'octocat' });
    return Response.json([]);
  });
  const credentials = { client: 'FakeClient0123456789', signal };
  const flow = await beginGitHub(credentials, false);
  await finishGitHub(credentials, flow, () => {}, async () => {});
  assert.equal(seen.length, 3);

  const api = github('org/app', 'test-only', signal);
  const calls: Record<keyof typeof api, () => Promise<unknown>> = {
    contents: () => api.contents('docs', 'main'),
    branches: () => api.branches(1),
    commits: () => api.commits('main', 1),
    commit: () => api.commit('abc'),
    list: () => api.list(true, 'open', 1),
    details: () => api.details(8),
    files: () => api.files(8),
    checks: () => api.checks('abc'),
    comments: () => api.comments(8),
    reviews: () => api.reviews(8),
    inline: () => api.inline(8),
    comment: () => api.comment(8, 'Looks good'),
    create: () => api.create('Bug', 'Details'),
  };
  for (const call of Object.values(calls)) await call();
  assert.equal(seen.length, 3 + Object.keys(api).length);
  assert.deepEqual(
    seen,
    seen.map(([url]) => [url, 'no-store', signal]),
  );
});

test('nothing in the app asks GitHub another way', () => {
  const app = new URL('../', import.meta.url);
  const files = readdirSync(new URL('src/', app), { recursive: true, encoding: 'utf8' })
    .filter((name) => /\.tsx?$/.test(name))
    .map((name) => 'src/' + name);
  assert.ok(files.length > 20);
  const others = [...files, 'App.tsx', 'index.ts'].filter((name) =>
    /\bfetch\b\s*[(,;)]|XMLHttpRequest|expo\/fetch/.test(
      readFileSync(new URL(name, app), 'utf8').replace(/\/\/.*|\/\*[^]*?\*\//g, ''),
    ),
  );
  assert.deepEqual(others, ['src/githubFetch.ts']);
});
