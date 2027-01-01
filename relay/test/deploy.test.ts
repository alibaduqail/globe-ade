// What an owner needs to put the relay on their own domain: the configuration,
// `GET /health` and `scripts/verify.ts`. The Worker's own handler runs here with
// made-up settings. Nothing goes over the network.

import assert from 'node:assert/strict';
import { generateKeyPairSync } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { describe, test } from 'node:test';
import { unstable_readConfig } from 'wrangler';
import { originOf, verify, type Fetch } from '../scripts/verify.ts';

// Only the base class of the Durable Objects comes from the runtime, and none
// of these requests reaches an object.
registerHooks({
  resolve: (specifier, context, next) =>
    specifier === 'cloudflare:workers'
      ? { url: 'data:text/javascript,export class DurableObject {}', shortCircuit: true }
      : next(specifier, context),
});

type Env = Record<string, unknown>;
type Worker = { fetch(request: Request, env: Env): Promise<Response> };
const source = (path: string) => new URL(path, import.meta.url).href;
const worker: Worker = (await import(source('../src/index.ts'))).default;
const { count } = await import(source('../src/env.ts'));

const key = generateKeyPairSync('ec', { namedCurve: 'P-256' })
  .privateKey.export({ type: 'pkcs8', format: 'pem' })
  .toString();
const free = { limit: async () => ({ success: true }) };
const SECRETS = {
  ACCOUNT_KEY: 'a made-up account key of enough length',
  GITHUB_CLIENT_ID: 'made-up-client',
  GITHUB_CLIENT_SECRET: 'made-up-secret',
  APPLE_CLIENT_ID: 'made-up-service',
  APPLE_TEAM_ID: 'made-up-team',
  APPLE_KEY_ID: 'made-up-key',
  APPLE_PRIVATE_KEY: key,
  ALLOWED: 'github:583231, apple:000000.made-up.0000',
};
const env = (changes: Env = {}): Env => ({
  SIGN_IN_LIMIT: free,
  SIGN_IN_WIDE_LIMIT: free,
  CONNECT_LIMIT: free,
  CONNECT_WIDE_LIMIT: free,
  MAKER_LIMIT: free,
  MAKER_WIDE_LIMIT: free,
  ...SECRETS,
  ...changes,
});

const ORIGIN = 'https://relay.example.com';
const relay =
  (settings: Env): Fetch =>
  (url, init) =>
    worker.fetch(new Request(url, init), settings);

async function health(changes: Env = {}, origin = ORIGIN) {
  const response = await relay(env(changes))(`${origin}/health`);
  const text = await response.text();
  for (const name of ['ACCOUNT_KEY', 'GITHUB_CLIENT_SECRET'] as const) {
    assert.ok(!text.includes(SECRETS[name]), `health says ${name}`);
  }
  assert.ok(!text.includes('PRIVATE KEY-----') && !text.includes('583231'));
  return { status: response.status, ...JSON.parse(text) };
}

describe('health', () => {
  test('a relay that is set up says what it offers', async () => {
    assert.deepEqual(await health(), {
      status: 200,
      ok: true,
      protocol: 1,
      signIn: ['github', 'apple'],
      alerts: false,
      invited: true,
      problems: [],
    });
    const open = await health({ ALLOWED: undefined });
    assert.deepEqual([open.status, open.invited], [200, false]);
  });

  test('each mistake is named, without its value', async () => {
    const mistakes: [Env, string][] = [
      [{ ACCOUNT_KEY: 'short' }, 'ACCOUNT_KEY is not set or is shorter than 32 characters'],
      [{ APPLE_KEY_ID: undefined }, 'APPLE_KEY_ID is not set'],
      [{ APPLE_PRIVATE_KEY: 'not a key' }, 'APPLE_PRIVATE_KEY is not a .p8 key'],
      [{ APNS_KEY: key }, 'APNS_TOPIC is not set'],
      [{ ALLOWED: 'github:octocat' }, 'ALLOWED has an entry that is not github:NUMBER or apple:ID'],
      [{ DAY_BYTES: '2GB' }, 'DAY_BYTES is not a number'],
      [{ GITHUB_URL: 'https://elsewhere.example' }, 'GITHUB_URL is only for tests'],
    ];
    for (const [changes, problem] of mistakes) {
      const found = await health(changes);
      assert.deepEqual([found.status, found.ok], [503, false], problem);
      assert.ok(found.problems.includes(problem), `${problem} in ${found.problems}`);
    }
    const none = await health({ GITHUB_CLIENT_ID: '', GITHUB_CLIENT_SECRET: '', APPLE_CLIENT_ID: '', APPLE_TEAM_ID: '', APPLE_KEY_ID: '', APPLE_PRIVATE_KEY: '' });
    assert.deepEqual(none.problems, ['No way to sign in is set up']);
  });

  test('a relay on this computer may use stand-ins', async () => {
    const found = await health({ GITHUB_URL: 'http://127.0.0.1:1' }, 'http://localhost:8787');
    assert.equal(found.status, 200);
  });

  test('a mistyped daily limit stays a limit', () => {
    for (const text of [undefined, '', ' ', '2GB', '-1']) assert.equal(count(text, 5), 5, `${text}`);
    assert.deepEqual([count('0', 5), count('600000', 5)], [0, 600000]);
  });

  test('nothing is served over plain http to another computer', async () => {
    const ask = relay(env());
    for (const path of ['/health', '/v1/device?serves=0', '/v1/join', '/sign-in', '/mcp']) {
      assert.equal((await ask(`http://relay.example.com${path}`)).status, 404, path);
    }
    for (const local of ['http://localhost:8787', 'http://127.0.0.1:8787', 'http://[::1]:8787']) {
      assert.equal((await ask(`${local}/v1/device?serves=0`)).status, 401, local);
    }
  });
});

describe('verify', () => {
  test('passes a relay that is set up', async () => {
    const report = await verify(`${ORIGIN}/`, relay(env()));
    assert.deepEqual(report.failures, []);
    assert.equal(report.origin, ORIGIN);
    assert.deepEqual(report.warnings, ['Alerts to iPhones are not set up.']);
  });

  test('says what is wrong with one that is not', async () => {
    const { failures } = await verify(ORIGIN, relay(env({ GITHUB_CLIENT_SECRET: undefined })));
    assert.deepEqual(failures, ['Health: GITHUB_CLIENT_SECRET is not set']);
  });

  test('fails on an address that answers with something else', async () => {
    const other: Fetch = async () => new Response('<h1>parked</h1>');
    const { failures } = await verify(ORIGIN, other);
    assert.deepEqual(
      failures.map((failure) => failure.split(':')[0]),
      ['Health', 'Devices', 'Cloud assistants', 'Plain http'],
    );
  });

  test('notices a relay that answers under another name', async () => {
    const moved: Fetch = (url, init) =>
      relay(env())(url.replace('relay.example.com', 'globe-relay.example.workers.dev'), init);
    const { failures } = await verify(ORIGIN, moved);
    assert.ok(failures.some((failure) => failure.startsWith('Cloud assistants: the relay calls itself')));
    assert.ok(failures.some((failure) => failure.startsWith('GitHub sign-in:')));
  });

  test('takes only an address that the apps take', () => {
    assert.equal(originOf('HTTPS://Relay.Example.com/'), ORIGIN);
    assert.equal(originOf('http://localhost:8787'), 'http://localhost:8787');
    for (const bad of ['', 'relay.example.com', 'http://relay.example.com', `${ORIGIN}/v1`, `${ORIGIN}?a=1`]) {
      assert.equal(originOf(bad), null, bad);
    }
  });
});

// `wrangler.jsonc` is the owner's to edit for a domain. These hold before and
// after that edit.
describe('wrangler.jsonc', () => {
  const config = unstable_readConfig({ config: new URL('../wrangler.jsonc', import.meta.url).pathname });

  test('keeps no logs and no second way to the relay', () => {
    assert.equal(config.observability?.enabled, false);
    assert.equal(config.preview_urls, false);
    assert.ok(!config.logpush);
    const domain = config.routes?.some((route) => typeof route === 'object' && 'custom_domain' in route);
    if (domain) assert.equal(config.workers_dev, false, 'with your own domain, set workers_dev to false');
  });

  test('carries no secret and no test setting', () => {
    const allowed = ['ALLOWED', 'DAY_BYTES', 'DAY_MESSAGES'];
    assert.deepEqual(Object.keys(config.vars).filter((name) => !allowed.includes(name)), []);
  });

  test('has every binding that the Worker asks for', () => {
    const asked = [...readFileSync(new URL('../src/env.ts', import.meta.url), 'utf8').matchAll(/^ {2}(\w+): (?:RateLimit|DurableObjectNamespace)/gm)].map((found) => found[1]!);
    const bound = [
      ...config.durable_objects.bindings.map(({ name }) => name),
      ...config.ratelimits.map(({ name }) => name),
    ];
    assert.equal(asked.length, 13);
    assert.deepEqual(asked.sort(), bound.sort());
  });
});
