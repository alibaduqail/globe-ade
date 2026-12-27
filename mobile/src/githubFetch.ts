// The one way to GitHub. The phone's network layer keeps answers on its disk and
// serves a list again for a minute, so each request has to forbid both. An answer
// can hold the sign-in token or private code. A test rejects any other `fetch`.

type Request = {
  signal: AbortSignal;
  token?: string;
  /** Makes it a POST. */
  body?: object;
  accept?: string;
};

export function fetchGitHub(url: string, { signal, token, body, accept }: Request) {
  const headers: Record<string, string> = {
    Accept: accept ?? 'application/vnd.github+json',
    'Cache-Control': 'no-store',
  };
  if (token) headers.Authorization = 'Bearer ' + token;
  if (body) headers['Content-Type'] = 'application/json';
  return fetch(url, {
    method: body ? 'POST' : 'GET',
    headers,
    body: body ? JSON.stringify(body) : undefined,
    signal,
  });
}
