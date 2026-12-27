import { fetchGitHub } from './githubFetch.ts';

// A public client ID identifies the app. No client secret belongs on the phone.
export const verificationPage = 'https://github.com/login/device';

type Grant = { token: string; login: string };
type Credentials = { client: string; signal: AbortSignal };

/** GitHub said no, so asking again gives the same answer. */
class Refused extends Error {}

async function post(
  endpoint: 'device/code' | 'oauth/access_token',
  body: Record<string, string>,
  signal: AbortSignal,
) {
  const url = 'https://github.com/login/' + endpoint;
  const response = await fetchGitHub(url, { signal, body, accept: 'application/json' });
  if (response.status === 429 || response.status >= 500)
    throw new Error('GitHub is busy. Try again in a moment.');
  if (!response.ok)
    throw new Refused('GitHub sign-in failed. Check the client ID and device flow setting.');
  return response.json();
}

export async function beginGitHub({ client, signal }: Credentials, privateRepos: boolean) {
  if (!/^[a-zA-Z0-9]{10,40}$/.test(client))
    throw new Error('Enter the public client ID of your GitHub app.');
  const data = await post(
    'device/code',
    {
      client_id: client,
      scope: privateRepos ? 'repo' : 'public_repo',
    },
    signal,
  );
  if (
    typeof data.device_code !== 'string' ||
    !data.device_code ||
    typeof data.user_code !== 'string' ||
    !/^[A-Z0-9]{4}-[A-Z0-9]{4}$/.test(data.user_code) ||
    data.verification_uri !== verificationPage ||
    !Number.isSafeInteger(data.expires_in) ||
    data.expires_in <= 0
  ) {
    throw new Error('Check the client ID and enable Device Flow for your GitHub app.');
  }
  return {
    code: data.user_code as string,
    device: data.device_code as string,
    expires: Date.now() + Math.min(data.expires_in, 900) * 1000,
    interval: Number.isSafeInteger(data.interval) ? Math.max(data.interval, 5) : 5,
  };
}

/** The token once the user has approved. A lost connection leaves the code valid. */
export async function pollGitHub(
  { client, signal }: Credentials,
  device: string,
): Promise<{ token: string } | 'pending' | 'slow'> {
  let data;
  try {
    data = await post(
      'oauth/access_token',
      {
        client_id: client,
        device_code: device,
        grant_type: 'urn:ietf:params:oauth:grant-type:device_code',
      },
      signal,
    );
  } catch (error) {
    if (error instanceof Refused) throw error;
    return 'pending';
  }
  if (data.error === 'authorization_pending') return 'pending';
  if (data.error === 'slow_down') return 'slow';
  if (data.error === 'access_denied') throw new Error('GitHub authorization declined.');
  if (data.error === 'expired_token') throw new Error('Code expired. Start again.');
  if (typeof data.access_token !== 'string' || !data.access_token)
    throw new Error('GitHub could not authorize this phone.');
  return { token: data.access_token };
}

/** The account of a token, or null when GitHub can't say right now. */
async function whoIs(token: string, signal: AbortSignal): Promise<string | null> {
  let login: unknown;
  try {
    const response = await fetchGitHub('https://api.github.com/user', { signal, token });
    if (response.status === 401) throw new Refused('GitHub rejected this sign-in. Start again.');
    if (!response.ok) return null;
    ({ login } = await response.json());
  } catch (error) {
    if (error instanceof Refused) throw error;
    return null;
  }
  if (typeof login !== 'string' || !login) throw new Error('GitHub didn’t return an account name.');
  return login;
}

/** Waits this long, or until the signal ends it. */
const sleep = (seconds: number, signal: AbortSignal) =>
  new Promise<void>((resolve) => {
    const wake = () => {
      clearTimeout(timer);
      signal.removeEventListener('abort', wake);
      resolve();
    };
    const timer = setTimeout(wake, seconds * 1000);
    signal.addEventListener('abort', wake);
  });

/**
 * Waits for the user to approve the code. `approved` runs once that happened: a
 * code gives its token only once, so from then on only the account is asked for,
 * until GitHub answers or the user cancels. Null when cancelled.
 */
export async function finishGitHub(
  credentials: Credentials,
  flow: { device: string; expires: number; interval: number },
  approved: () => void,
  pause = sleep,
): Promise<Grant | null> {
  const { signal } = credentials;
  let seconds = flow.interval;
  let token: string | undefined;
  while (!token) {
    await pause(seconds, signal);
    if (signal.aborted) return null;
    if (Date.now() >= flow.expires) throw new Error('The GitHub code expired. Start again.');
    const answer = await pollGitHub(credentials, flow.device);
    if (signal.aborted) return null;
    if (answer === 'slow') seconds += 5;
    else if (answer !== 'pending') token = answer.token;
  }
  approved();
  for (;;) {
    const login = await whoIs(token, signal);
    if (signal.aborted) return null;
    if (login) return { token, login };
    await pause(flow.interval, signal);
    if (signal.aborted) return null;
  }
}
