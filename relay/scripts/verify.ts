// Checks a relay from outside, without an account: `pnpm run verify <address>`.
// It signs nobody in and changes nothing.

import { fileURLToPath } from 'node:url';

export type Fetch = (url: string, init?: RequestInit) => Promise<Response>;
export type Report = { failures: string[]; warnings: string[]; origin: string | null };

const PROVIDERS = {
  github: { label: 'GitHub', page: 'https://github.com/login/oauth/authorize' },
  apple: { label: 'Apple', page: 'https://appleid.apple.com/auth/authorize' },
};

/** `https://host[:port]` and nothing more, or `http` to this computer. */
export function originOf(address: string): string | null {
  if (!URL.canParse(address)) return null;
  const url = new URL(address);
  const local = ['localhost', '127.0.0.1', '[::1]'].includes(url.hostname);
  const scheme = url.protocol === 'https:' || (url.protocol === 'http:' && local);
  const bare = url.pathname === '/' && !url.search && !url.hash && !url.username && !url.password;
  return scheme && bare ? url.origin : null;
}

export async function verify(address: string, ask: Fetch = fetch): Promise<Report> {
  const origin = originOf(address);
  const failures: string[] = [];
  const warnings: string[] = [];
  if (!origin) {
    failures.push('The address must be https://host, with no path. http is only for this computer.');
    return { failures, warnings, origin };
  }

  /** Runs one check. What it says went wrong is kept, and the others still run. */
  const check = async (what: string, run: () => Promise<string | undefined>) => {
    try {
      const problem = await run();
      if (problem) failures.push(`${what}: ${problem}`);
    } catch (error) {
      failures.push(`${what}: ${(error as Error).message}`);
    }
  };
  const get = (path: string, init: RequestInit = {}) =>
    ask(`${origin}${path}`, { redirect: 'manual', signal: AbortSignal.timeout(15_000), ...init });

  let offered: (keyof typeof PROVIDERS)[] = [];
  await check('Health', async () => {
    const response = await get('/health');
    const health = (await response.json()) as Record<string, unknown>;
    if (health.protocol !== 1 || !Array.isArray(health.problems)) {
      return `HTTP ${response.status}, and not the answer of a Globe relay`;
    }
    offered = (health.signIn as string[]).filter((id): id is keyof typeof PROVIDERS => Object.hasOwn(PROVIDERS, id));
    if (!health.invited) warnings.push('ALLOWED is not set, so anyone with a GitHub or Apple account can sign in.');
    if (!health.alerts) warnings.push('Alerts to iPhones are not set up.');
    return health.problems.join('; ') || (response.status === 200 ? undefined : `HTTP ${response.status}`);
  });

  await check('Devices', async () => {
    const response = await get('/v1/device?serves=0');
    const { code } = (await response.json()) as { code?: string };
    if (response.status !== 401 || code !== 'not_listed') {
      return `a request with no device got HTTP ${response.status} ${code}, not 401 not_listed`;
    }
    return undefined;
  });

  const ticket = Buffer.from(crypto.getRandomValues(new Uint8Array(32))).toString('base64url');
  for (const id of offered) {
    const { label, page } = PROVIDERS[id];
    await check(`${label} sign-in`, async () => {
      const chooser = await get(`/sign-in?c=${ticket}&name=Check`);
      if (chooser.status !== 200 || !(await chooser.text()).includes(`Continue with ${label}`)) {
        return `the sign-in page does not offer it (HTTP ${chooser.status})`;
      }
      // Presses the button and reads where it leads, without going there.
      const pressed = await get(`/sign-in/${id}`, {
        method: 'POST',
        headers: { origin },
        body: new URLSearchParams({ c: ticket }),
      });
      const location = new URL(pressed.headers.get('location') ?? 'about:blank');
      if (pressed.status !== 303 || `${location.origin}${location.pathname}` !== page) {
        return `the button does not lead to ${label} (HTTP ${pressed.status})`;
      }
      const back = `${origin}/sign-in/${id}/callback`;
      const sent = location.searchParams.get('redirect_uri');
      return sent === back ? undefined : `the way back is ${sent}, not ${back}`;
    });
  }

  await check('Cloud assistants', async () => {
    const response = await get('/.well-known/oauth-authorization-server');
    const { issuer } = (await response.json()) as { issuer?: string };
    return issuer === origin ? undefined : `the relay calls itself ${issuer}, not ${origin}`;
  });

  if (origin.startsWith('https:')) {
    await check('Plain http', async () => {
      const response = await ask(`${origin.replace('https:', 'http:')}/v1/device?serves=0`, {
        redirect: 'manual',
        signal: AbortSignal.timeout(15_000),
      });
      await response.body?.cancel();
      const refused = [301, 308, 403, 404].includes(response.status);
      return refused ? undefined : `HTTP ${response.status}. It must be refused or sent on to https`;
    });
  }
  return { failures, warnings, origin };
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const { failures, warnings, origin } = await verify(process.argv[2] ?? '');
  for (const warning of warnings) console.log(`Note: ${warning}`);
  if (failures.length > 0) {
    for (const failure of failures) console.error(`Failed: ${failure}`);
    process.exitCode = 1;
  } else {
    console.log(`The relay answers as expected. A sign-in of your own is the next check.

For computers and servers:  GLOBE_RELAY=${origin}
For phone builds:           EXPO_PUBLIC_GLOBE_RELAY=${origin}`);
  }
}
