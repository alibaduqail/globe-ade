// The Worker as it will be deployed: built from `wrangler.jsonc` in Cloudflare's
// local runtime, with the settings an owner gives it and no stand-ins. It is
// checked with the preflight and `verify` that an owner runs. Sign-in buttons
// only lead to GitHub and Apple, so nothing leaves this computer.

import assert from 'node:assert/strict';
import { generateKeyPairSync } from 'node:crypto';
import { after, before, describe, test } from 'node:test';
import { createTestHarness, unstable_readConfig } from 'wrangler';
import { preflight } from '../scripts/preflight.ts';
import { verify } from '../scripts/verify.ts';

const SETTINGS = {
  ACCOUNT_KEY: 'a made-up account key of enough length',
  GITHUB_CLIENT_ID: 'made-up-client',
  GITHUB_CLIENT_SECRET: 'made-up-secret',
  APPLE_CLIENT_ID: 'made-up-service',
  APPLE_TEAM_ID: 'made-up-team',
  APPLE_KEY_ID: 'made-up-key',
  APPLE_PRIVATE_KEY: generateKeyPairSync('ec', { namedCurve: 'P-256' })
    .privateKey.export({ type: 'pkcs8', format: 'pem' })
    .toString(),
  ALLOWED: 'github:583231',
};
const configPath = new URL('../wrangler.jsonc', import.meta.url);

describe('smoke', () => {
  let origin = '';
  let harness: ReturnType<typeof createTestHarness>;
  before(async () => {
    harness = createTestHarness({ workers: [{ configPath, vars: SETTINGS }] });
    origin = (await harness.listen()).url.origin;
  });
  after(() => harness.close());

  test('the preflight passes these settings', () => {
    const config = unstable_readConfig({ config: configPath.pathname });
    const { failures } = preflight(config, { secrets: Object.keys(SETTINGS), address: 'https://globe-relay.someone.workers.dev' });
    assert.deepEqual(failures, []);
  });

  test('health finds every binding and setting, and says no value', async () => {
    const response = await fetch(`${origin}/health`);
    const text = await response.text();
    for (const value of Object.values(SETTINGS)) assert.ok(!text.includes(value));
    assert.equal(response.headers.get('cache-control'), 'no-store');
    assert.deepEqual(
      { status: response.status, ...JSON.parse(text) },
      { status: 200, ok: true, protocol: 1, signIn: ['github', 'apple'], alerts: false, invited: true, problems: [] },
    );
  });

  test('verify passes it', async () => {
    const report = await verify(origin);
    assert.deepEqual(report, { failures: [], warnings: ['Alerts to iPhones are not set up.'], origin });
  });
});
