// A public client ID identifies the app. No client secret belongs on the phone.
export const verificationPage = 'https://github.com/login/device';

type Grant = { token: string; login: string };
type Credentials = { client: string; signal: AbortSignal };

async function post(
  endpoint: 'device/code' | 'oauth/access_token',
  fields: Record<string, string>,
  signal: AbortSignal,
) {
  const response = await fetch('https://github.com/login/' + endpoint, {
    method: 'POST',
    headers: { Accept: 'application/json', 'Content-Type': 'application/json' },
    signal,
    body: JSON.stringify(fields),
  });
  if (!response.ok)
    throw new Error('GitHub sign-in failed. Check the client ID and device flow setting.');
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

export async function pollGitHub(
  { client, signal }: Credentials,
  device: string,
): Promise<Grant | 'pending' | 'slow'> {
  const data = await post(
    'oauth/access_token',
    {
      client_id: client,
      device_code: device,
      grant_type: 'urn:ietf:params:oauth:grant-type:device_code',
    },
    signal,
  );
  if (data.error === 'authorization_pending') return 'pending';
  if (data.error === 'slow_down') return 'slow';
  if (data.error === 'access_denied') throw new Error('GitHub authorization declined.');
  if (data.error === 'expired_token') throw new Error('Code expired. Start again.');
  if (typeof data.access_token !== 'string' || !data.access_token)
    throw new Error('GitHub could not authorize this phone.');
  const token = data.access_token;
  const who = await fetch('https://api.github.com/user', {
    headers: { Authorization: 'Bearer ' + token, Accept: 'application/vnd.github+json' },
    signal,
  });
  if (!who.ok) throw new Error('Couldn’t verify the GitHub account.');
  const { login } = await who.json();
  if (typeof login !== 'string' || !login) throw new Error('GitHub didn’t return an account name.');
  return { token, login };
}
