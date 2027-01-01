// Which settings and bindings the Worker takes. It imports nothing, so that
// `scripts/preflight.ts` can use it outside the Worker.

/**
 * What `wrangler.jsonc` must give the Worker, as `Env` in `env.ts` asks for it.
 * `GET /health` looks for each one, and `scripts/preflight.ts` looks in the
 * configuration.
 */
export const BINDINGS = {
  ACCOUNT: 'durable',
  SIGN_IN: 'durable',
  ASSISTANT: 'durable',
  ASSISTANT_CODE: 'durable',
  SIGN_IN_LIMIT: 'limit',
  CONNECT_LIMIT: 'limit',
  SIGN_IN_WIDE_LIMIT: 'limit',
  CONNECT_WIDE_LIMIT: 'limit',
  MAKER_LIMIT: 'limit',
  MAKER_WIDE_LIMIT: 'limit',
  CODE_LIMIT: 'limit',
  CODE_WIDE_LIMIT: 'limit',
  CALL_LIMIT: 'limit',
} as const;

const GITHUB = ['GITHUB_CLIENT_ID', 'GITHUB_CLIENT_SECRET'] as const;
const APPLE = ['APPLE_CLIENT_ID', 'APPLE_TEAM_ID', 'APPLE_KEY_ID', 'APPLE_PRIVATE_KEY'] as const;
const APNS = ['APNS_KEY', 'APNS_KEY_ID', 'APNS_TEAM_ID', 'APNS_TOPIC'] as const;
/** Where the tests put their stand-ins. Each one is sent secrets or sign-ins. */
export const TEST_ONLY = ['GITHUB_URL', 'GITHUB_API_URL', 'APPLE_URL', 'APNS_URL', 'WAKE_URL', 'GONE_SECONDS', 'WAKE_SECONDS'] as const;
/** Every setting an owner may give, as a secret or, for the last three, a variable. */
export const SETTINGS = ['ACCOUNT_KEY', ...GITHUB, ...APPLE, ...APNS, 'ALLOWED', 'DAY_BYTES', 'DAY_MESSAGES'] as const;

/**
 * What is wrong with which settings there are, whatever their values: only
 * some of a provider's, or no provider.
 */
export function presence(has: (name: string) => boolean) {
  const problems: string[] = [];
  /** Whether all of the settings are there. Only some of them is a mistake. */
  const all = (names: readonly string[]) => {
    const missing = names.filter((name) => !has(name));
    if (missing.length > 0 && missing.length < names.length) {
      problems.push(...missing.map((name) => `${name} is not set`));
    }
    return missing.length === 0;
  };
  const signIn: ('github' | 'apple')[] = [];
  if (all(GITHUB)) signIn.push('github');
  if (all(APPLE)) signIn.push('apple');
  if (signIn.length === 0) problems.push('No way to sign in is set up');
  return { problems, signIn, alerts: all(APNS) };
}

/** Daily limits count whole messages or bytes. Never turn an overflow into an unlimited quota. */
export function isCount(text: string) {
  const value = Number(text);
  return text.trim() !== '' && Number.isSafeInteger(value) && value >= 0;
}
