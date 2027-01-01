// Whether the relay is set up right, for `GET /health`. It names settings and
// never says a value. "Requests" in `docs/globe-connect.md`.

import { offersAlerts } from './alerts.ts';
import { isCount, type Env } from './env.ts';
import { importKey } from './token.ts';

const GITHUB = ['GITHUB_CLIENT_ID', 'GITHUB_CLIENT_SECRET'] as const;
const APPLE = ['APPLE_CLIENT_ID', 'APPLE_TEAM_ID', 'APPLE_KEY_ID', 'APPLE_PRIVATE_KEY'] as const;
const APNS = ['APNS_KEY', 'APNS_KEY_ID', 'APNS_TEAM_ID', 'APNS_TOPIC'] as const;
/** Where the tests put their stand-ins. Each one is sent secrets or sign-ins. */
const TEST_ONLY = ['GITHUB_URL', 'GITHUB_API_URL', 'APPLE_URL', 'APNS_URL', 'WAKE_URL', 'GONE_SECONDS', 'WAKE_SECONDS'] as const;
const INVITED = /^(github:[1-9]\d*|apple:[\w.-]+)$/;

export type Setup = {
  ok: boolean;
  protocol: 1;
  signIn: ('github' | 'apple')[];
  alerts: boolean;
  /** Whether `ALLOWED` is set. Without it anyone can sign in. */
  invited: boolean;
  problems: string[];
};

/** `local` is a relay on this computer, which may use stand-ins. */
export async function setup(env: Env, local: boolean): Promise<Setup> {
  const problems: string[] = [];
  /** Whether all of the settings are there. Only some of them is a mistake. */
  const all = (names: readonly (keyof Env)[]) => {
    const missing = names.filter((name) => !env[name]);
    if (missing.length > 0 && missing.length < names.length) {
      problems.push(...missing.map((name) => `${name} is not set`));
    }
    return missing.length === 0;
  };
  const usable = async (name: 'APPLE_PRIVATE_KEY' | 'APNS_KEY') => {
    const pem = env[name];
    if (pem) await importKey(pem).catch(() => problems.push(`${name} is not a .p8 key`));
  };

  if (!env.ACCOUNT_KEY || env.ACCOUNT_KEY.length < 32) {
    problems.push('ACCOUNT_KEY is not set or is shorter than 32 characters');
  }
  const signIn: Setup['signIn'] = [];
  if (all(GITHUB)) signIn.push('github');
  if (all(APPLE)) signIn.push('apple');
  if (signIn.length === 0) problems.push('No way to sign in is set up');
  all(APNS);
  await usable('APPLE_PRIVATE_KEY');
  await usable('APNS_KEY');

  const invited = env.ALLOWED?.split(',').map((who) => who.trim()).filter(Boolean);
  if (invited?.some((who) => !INVITED.test(who))) {
    problems.push('ALLOWED has an entry that is not github:NUMBER or apple:ID');
  }
  for (const name of ['DAY_BYTES', 'DAY_MESSAGES'] as const) {
    if (env[name] !== undefined && !isCount(env[name])) problems.push(`${name} is not a number`);
  }
  if (!local) {
    problems.push(...TEST_ONLY.filter((name) => env[name] !== undefined).map((name) => `${name} is only for tests`));
  }
  return {
    ok: problems.length === 0,
    protocol: 1,
    signIn,
    alerts: offersAlerts(env),
    invited: env.ALLOWED !== undefined,
    problems,
  };
}
