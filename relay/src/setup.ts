// Whether the relay is set up right, for `GET /health`. It names settings and
// never says a value. "Requests" in `docs/globe-connect.md`.

import { offersAlerts } from './alerts.ts';
import type { Env } from './env.ts';
import { BINDINGS, isCount, presence, TEST_ONLY } from './settings.ts';
import { importKey } from './token.ts';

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
  const usable = async (name: 'APPLE_PRIVATE_KEY' | 'APNS_KEY') => {
    const pem = env[name];
    if (pem) await importKey(pem).catch(() => problems.push(`${name} is not a .p8 key`));
  };

  if (!env.ACCOUNT_KEY || env.ACCOUNT_KEY.length < 32) {
    problems.push('ACCOUNT_KEY is not set or is shorter than 32 characters');
  }
  const found = presence((name) => Boolean(env[name as keyof Env]));
  problems.push(...found.problems);
  if (!local) {
    problems.push(...TEST_ONLY.filter((name) => env[name] !== undefined).map((name) => `${name} is only for tests`));
  }
  // A binding that `wrangler.jsonc` lost fails only when something uses it.
  for (const [name, kind] of Object.entries(BINDINGS)) {
    const binding = env[name as keyof typeof BINDINGS] as unknown as Record<string, unknown> | undefined;
    if (typeof binding?.[kind === 'durable' ? 'getByName' : 'limit'] !== 'function') {
      problems.push(`${name} is not bound`);
    }
  }
  await usable('APPLE_PRIVATE_KEY');
  await usable('APNS_KEY');

  const invited = env.ALLOWED?.split(',').map((who) => who.trim()).filter(Boolean);
  if (invited?.some((who) => !INVITED.test(who))) {
    problems.push('ALLOWED has an entry that is not github:NUMBER or apple:ID');
  }
  for (const name of ['DAY_BYTES', 'DAY_MESSAGES'] as const) {
    if (env[name] !== undefined && !isCount(env[name])) problems.push(`${name} is not a number`);
  }
  return {
    ok: problems.length === 0,
    protocol: 1,
    signIn: found.signIn,
    alerts: offersAlerts(env),
    invited: env.ALLOWED !== undefined,
    problems,
  };
}
