import assert from 'node:assert/strict';
import { test } from 'node:test';
import { beginGitHub, pollGitHub, verificationPage } from '../src/githubLogin.ts';

const credentials = () => ({
  client: 'FakeClient0123456789',
  signal: new AbortController().signal,
});
const device = {
  verification_uri: verificationPage,
  device_code: 'only-for-github',
  user_code: 'ABCD-1234',
  interval: 5,
  expires_in: 900,
};

test('GitHub device login respects slow-down and verifies the account before signing in', async (t) => {
  const params = credentials();
  const responses = [
    device,
    { error: 'authorization_pending' },
    { error: 'slow_down' },
    { access_token: 'test-only' },
    { login: 'octocat' },
  ];
  const seen: string[] = [];
  t.mock.method(globalThis, 'fetch', async (url: string, init: RequestInit) => {
    seen.push(url);
    assert.equal(init.signal, params.signal);
    if (url.endsWith('/user')) {
      assert.equal(new Headers(init.headers).get('Authorization'), 'Bearer test-only');
    } else {
      assert.ok(url.startsWith('https://github.com/login/'));
      const payload = JSON.parse(String(init.body));
      assert.equal(payload.client_id, params.client);
      if (url.endsWith('/device/code')) assert.equal(payload.scope, 'public_repo');
      else assert.equal(payload.device_code, device.device_code);
    }
    return Response.json(responses.shift());
  });
  const flow = await beginGitHub(params, false);
  assert.equal(flow.code, device.user_code);
  assert.equal(await pollGitHub(params, flow.device), 'pending');
  assert.equal(await pollGitHub(params, flow.device), 'slow');
  assert.deepEqual(await pollGitHub(params, flow.device), { token: 'test-only', login: 'octocat' });
  assert.equal(seen.at(-1), 'https://api.github.com/user');
});

test('a rejected or expired code cannot create a session or change the verification host', async (t) => {
  const params = credentials();
  const results = [
    { ...device, verification_uri: 'https://example.org' },
    { error: 'access_denied' },
    { error: 'expired_token' },
  ];
  t.mock.method(globalThis, 'fetch', async () => Response.json(results.shift()));
  await assert.rejects(beginGitHub(params, false), /Device Flow/);
  await assert.rejects(pollGitHub(params, 'abc'), /declined/);
  await assert.rejects(pollGitHub(params, 'abc'), /expired/);
});
