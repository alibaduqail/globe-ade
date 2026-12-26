import assert from 'node:assert/strict';
import { test, type TestContext } from 'node:test';
import { beginGitHub, finishGitHub, pollGitHub, verificationPage } from '../src/githubLogin.ts';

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
  const grant = await finishGitHub(params, flow, () => {}, async () => {});
  assert.deepEqual(grant, { token: 'test-only', login: 'octocat' });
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

/** Plays these answers of GitHub. An error is a lost connection. */
function answers(t: TestContext, script: [path: string, answer: object | number | Error][]) {
  const left = [...script];
  t.mock.method(globalThis, 'fetch', async (url: string) => {
    const [path, answer] = left.shift() ?? assert.fail('no request was expected');
    assert.ok(url.endsWith(path), `${url} in place of ${path}`);
    if (answer instanceof Error) throw answer;
    return typeof answer === 'number'
      ? new Response('<html>', { status: answer })
      : Response.json(answer);
  });
  return left;
}

const lost = new TypeError('Network request failed');
const waiting = () => ({ device: 'device', interval: 5, expires: Date.now() + 900_000 });

test('a lost connection leaves the code valid', async (t) => {
  const left = answers(t, [
    ['/access_token', lost],
    ['/access_token', 502],
    // Cut off, or a page of the network in between.
    ['/access_token', 200],
    ['/access_token', 429],
    ['/access_token', { error: 'authorization_pending' }],
    ['/access_token', { access_token: 'test-only' }],
    ['/user', { login: 'octocat' }],
  ]);
  const pauses: number[] = [];
  const grant = await finishGitHub(credentials(), waiting(), () => {}, async (seconds) => {
    pauses.push(seconds);
  });
  assert.deepEqual(grant, { token: 'test-only', login: 'octocat' });
  assert.deepEqual(left, []);
  assert.equal(pauses[0], 5);
});

test('after the approval only the account is asked for again', async (t) => {
  const left = answers(t, [
    ['/access_token', { access_token: 'test-only' }],
    ['/user', lost],
    ['/user', 503],
    ['/user', { login: 'octocat' }],
  ]);
  const flow = waiting();
  let approvals = 0;
  const approved = () => {
    approvals += 1;
    // The code can run out now. It has done its work.
    flow.expires = 0;
  };
  const grant = await finishGitHub(credentials(), flow, approved, async () => {});
  assert.deepEqual(grant, { token: 'test-only', login: 'octocat' });
  assert.deepEqual([left.length, approvals], [0, 1]);
});

test('a code that ran out, a refusal and a cancelled sign-in still end it', async (t) => {
  const pause = async () => {};
  const never = () => assert.fail('nobody approved');
  answers(t, [
    ['/access_token', lost],
    ['/access_token', 404],
    ['/access_token', { access_token: 'test-only' }],
    ['/user', 401],
  ]);
  const flow = waiting();
  const expire = async () => {
    if (expired) flow.expires = 0;
    expired = true;
  };
  let expired = false;
  await assert.rejects(finishGitHub(credentials(), flow, never, expire), /expired/);
  await assert.rejects(finishGitHub(credentials(), waiting(), never, pause), /client ID/);
  await assert.rejects(finishGitHub(credentials(), waiting(), () => {}, pause), /rejected/);

  const cancel = new AbortController();
  const signingIn = finishGitHub({ ...credentials(), signal: cancel.signal }, waiting(), never);
  cancel.abort();
  assert.equal(await signingIn, null, 'without waiting for the next try');
});
