// What an owner needs to put the relay on their own domain: the configuration,
// `scripts/preflight.ts`, `GET /health` and `scripts/verify.ts`. The Worker's own handler runs here with
// made-up settings. Nothing goes over the network.

import assert from 'node:assert/strict';
import { generateKeyPairSync } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { describe, test } from 'node:test';
import { unstable_readConfig } from 'wrangler';
import { preflight, secretNames, type Config, type Options } from '../scripts/preflight.ts';
import { originOf, verify, type Fetch } from '../scripts/verify.ts';
import { BINDINGS } from '../src/settings.ts';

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
// No request here reaches an object, so a namespace only has to look like one.
const unused = { getByName: () => assert.fail('a request reached a Durable Object') };
const BOUND = Object.fromEntries(Object.entries(BINDINGS).map(([name, kind]) => [name, kind === 'durable' ? unused : free]));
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
  ...BOUND,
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
      [{ DAY_MESSAGES: 'Infinity' }, 'DAY_MESSAGES is not a number'],
      [{ GITHUB_URL: 'https://elsewhere.example' }, 'GITHUB_URL is only for tests'],
      [{ GITHUB_URL: '' }, 'GITHUB_URL is only for tests'],
      [{ ASSISTANT_CODE: undefined }, 'ASSISTANT_CODE is not bound'],
      [{ CALL_LIMIT: {} }, 'CALL_LIMIT is not bound'],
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
    for (const text of [undefined, '', ' ', '2GB', '-1', 'Infinity', '1e309', '0.5', '9007199254740992']) {
      assert.equal(count(text, 5), 5, `${text}`);
    }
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
describe('preflight', () => {
  const path = new URL('../wrangler.jsonc', import.meta.url).pathname;
  const config = unstable_readConfig({ config: path });
  const SECRET_NAMES = Object.keys(SECRETS);
  const ADDRESS = 'https://globe-relay.someone.workers.dev';
  const check = (change: (config: Config) => void = () => {}, options: Options = {}) => {
    const changed = structuredClone(config);
    change(changed);
    return preflight(changed, { secrets: SECRET_NAMES, address: ADDRESS, ...options });
  };
  const domain = (config: Config) => {
    config.workers_dev = false;
    config.routes = [{ pattern: 'relay.example.com', custom_domain: true }];
  };

  test('passes the configuration in this folder', () => {
    assert.deepEqual(check(), {
      failures: [],
      warnings: ['Alerts to iPhones are not set up.'],
      hosts: ['globe-relay.<subdomain>.workers.dev'],
      region: 'public',
    });
    const blind = preflight(config);
    assert.deepEqual(blind.failures, []);
    assert.equal(blind.warnings.length, 2);
  });

  test('lists every binding that the Worker asks for', () => {
    const asked = [...readFileSync(new URL('../src/env.ts', import.meta.url), 'utf8').matchAll(/^ {2}(\w+): (?:RateLimit|DurableObjectNamespace)/gm)].map((found) => found[1]!);
    assert.equal(asked.length, 13);
    assert.deepEqual(asked.sort(), Object.keys(BINDINGS).sort());
  });

  test('names each mistake in the configuration', () => {
    const mistakes: [(config: Config) => void, string][] = [
      [(c) => c.durable_objects.bindings.pop(), 'ASSISTANT_CODE is not bound in durable_objects'],
      [(c) => (c.durable_objects.bindings[0]!.class_name = 'Acount'), 'ACCOUNT names Acount, which src/index.ts does not export'],
      [(c) => (c.durable_objects.bindings[0]!.script_name = 'elsewhere'), 'ACCOUNT points at another Worker, elsewhere'],
      [(c) => (c.migrations[0]!.new_classes = c.migrations[0]!.new_sqlite_classes!.splice(0)), 'Account has no SQLite migration'],
      [(c) => c.migrations.push({ tag: 'v3', deleted_classes: ['SignIn'] }), 'SignIn has no SQLite migration'],
      [(c) => c.migrations.push({ tag: 'v1' }), 'Two migrations share a tag'],
      [(c) => c.ratelimits.splice(8, 1), 'CALL_LIMIT is not bound in ratelimits'],
      [(c) => (c.ratelimits[1]!.namespace_id = '1001'), 'Two rate limits share a namespace_id'],
      [(c) => (c.observability = { enabled: true }), 'observability must be off'],
      [(c) => (c.observability = { enabled: false, logs: { enabled: true } }), 'observability must be off'],
      [(c) => (c.preview_urls = true), 'preview_urls must be false, or every older version has an address'],
      [(c) => (c.logpush = true), 'logpush must be off'],
      [(c) => (c.tail_consumers = [{ service: 'logger' }]), 'tail consumers would see every request'],
      [(c) => (c.vars = { ACCOUNT_KEY: 'x' }), 'ACCOUNT_KEY is in vars, where anyone with the repository reads it. Use wrangler secret put'],
      [(c) => (c.vars = { GITHUB_URL: 'x' }), 'GITHUB_URL is only for tests'],
      [(c) => (c.vars = { COLOR: 'x' }), 'COLOR in vars is not a setting of the relay'],
      [(c) => (c.vars = { DAY_BYTES: '2GB' }), 'DAY_BYTES is not a number'],
      [(c) => (c.vars = { DAY_MESSAGES: '1e309' }), 'DAY_MESSAGES is not a number'],
    ];
    for (const [change, failure] of mistakes) {
      const { failures } = check(change);
      assert.ok(failures.includes(failure), `${failure} in ${failures}`);
    }
  });

  test('names each missing secret, and never needs a value', () => {
    const without = (...names: string[]) => check(undefined, { secrets: SECRET_NAMES.filter((name) => !names.includes(name)) });
    assert.deepEqual(without('ACCOUNT_KEY').failures, ['ACCOUNT_KEY is not set']);
    assert.deepEqual(without('APPLE_KEY_ID').failures, ['APPLE_KEY_ID is not set']);
    const none = without('GITHUB_CLIENT_ID', 'GITHUB_CLIENT_SECRET', 'APPLE_CLIENT_ID', 'APPLE_TEAM_ID', 'APPLE_KEY_ID', 'APPLE_PRIVATE_KEY');
    assert.deepEqual(none.failures, ['No way to sign in is set up']);
    const open = without('ALLOWED');
    assert.ok(open.warnings.includes('ALLOWED is not set, so anyone with a GitHub or Apple account can sign in.'));
    const stray = check(undefined, { secrets: [...SECRET_NAMES, 'WAKE_URL', 'OLD_TOKEN'] });
    assert.deepEqual(stray.failures, ['WAKE_URL is only for tests']);
    assert.ok(stray.warnings.includes('The secret OLD_TOKEN is not a setting of the relay.'));
    const alerts = check(undefined, { secrets: [...SECRET_NAMES, 'APNS_KEY'] });
    assert.deepEqual(alerts.failures, ['APNS_KEY_ID is not set', 'APNS_TEAM_ID is not set', 'APNS_TOPIC is not set']);
  });

  test('reads only names from the secret list', () => {
    const listed = JSON.stringify([{ name: 'ACCOUNT_KEY', type: 'secret_text' }, { name: 'ALLOWED', type: 'secret_text' }]);
    assert.deepEqual(secretNames(listed), ['ACCOUNT_KEY', 'ALLOWED']);
    assert.deepEqual(secretNames('[]'), []);
    // A file of values is refused whole, so nothing in it is repeated.
    for (const other of ['ACCOUNT_KEY=a made-up value', '{"ACCOUNT_KEY":"a made-up value"}', '[{"name":"a made-up value"}]', '[null]']) {
      assert.equal(secretNames(other), null, other);
    }
  });

  test('checks the address against the domain', () => {
    assert.deepEqual(check(domain, { address: 'https://relay.example.com' }).failures, []);
    assert.deepEqual(check(domain, { address: 'https://relay.example.com' }).hosts, ['relay.example.com']);
    const elsewhere = check(domain, { address: ADDRESS });
    assert.deepEqual(elsewhere.failures, ['globe-relay.someone.workers.dev is not an address that wrangler.jsonc gives the relay (relay.example.com)']);
    const renamed = check(undefined, { address: 'https://other.someone.workers.dev' });
    assert.equal(renamed.failures.length, 1);
    for (const bad of ['http://relay.example.com', 'https://relay.example.com:8443', 'https://relay.example.com/v1', 'relay.example.com']) {
      assert.deepEqual(check(domain, { address: bad }).failures, ['The address must be https://host, with no port or path'], bad);
    }
  });

  test('refuses a second way to the relay, or none', () => {
    const both = check((c) => {
      domain(c);
      c.workers_dev = true;
    });
    assert.ok(both.failures.some((failure) => failure.startsWith('With a domain of your own, set workers_dev to false')));
    const none = check((c) => (c.workers_dev = false), { address: undefined });
    assert.deepEqual(none.failures, ['The relay has no address: set workers_dev or add a custom domain']);
    const paths: [string, boolean, string][] = [
      ['relay.example.com', false, 'The route relay.example.com must be HOST/*, so that every path reaches the relay'],
      ['relay.example.com/v1/*', false, 'The route relay.example.com/v1/* must be HOST/*, so that every path reaches the relay'],
      ['*.example.com', true, 'The custom domain *.example.com must be a host name, with no path, port or *'],
      ['relay.example.com/', true, 'The custom domain relay.example.com/ must be a host name, with no path, port or *'],
    ];
    for (const [pattern, custom_domain, failure] of paths) {
      const { failures } = check((c) => {
        c.workers_dev = false;
        c.routes = [custom_domain ? { pattern, custom_domain } : { pattern, zone_name: 'example.com' }];
      }, { address: undefined });
      assert.deepEqual(failures, [failure], pattern);
    }
    const zone = check((c) => {
      c.workers_dev = false;
      c.routes = [{ pattern: 'relay.example.com/*', zone_name: 'example.com' }];
    }, { address: 'https://relay.example.com' });
    assert.deepEqual(zone.failures, []);
    assert.ok(zone.warnings.some((warning) => warning.includes('needs a proxied DNS record for relay.example.com')));
  });

  test('checks the compliance region', () => {
    assert.deepEqual(check(undefined, { region: 'public' }).failures, []);
    assert.deepEqual(check(undefined, { region: 'fedramp_high' }).failures, ['The deploy goes to the public compliance region, not fedramp_high']);
    const fedramp = check((c) => (c.compliance_region = 'fedramp_high'), { region: 'fedramp_high' });
    assert.deepEqual([fedramp.failures, fedramp.region], [[], 'fedramp_high']);
    const split = check((c) => (c.compliance_region = 'public'), { regionFromEnv: 'fedramp_high' });
    assert.ok(split.failures.includes('compliance_region is public but CLOUDFLARE_COMPLIANCE_REGION is fedramp_high'));
    const placed = check((c) => (c.placement = { mode: 'smart' }));
    assert.ok(placed.warnings.some((warning) => warning.startsWith('placement moves only the Worker')));
  });
});
