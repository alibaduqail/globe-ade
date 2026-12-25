/** Repository-scoped requests. Never follow a URL supplied by an issue or a pull request. */
export function repository(input: string) {
  const address = /^https:\/\/github\.com\//i;
  const name = input.trim().replace(address, '').replace(/\/$/, '');
  const slug = address.test(input.trim()) ? name.replace(/\.git$/, '') : name;
  if (!/^[a-z\d-]+\/[a-z\d_.-]+$/i.test(slug) || /^\.+$/.test(slug.split('/')[1]!)) {
    throw new Error('Enter a GitHub repository as owner/name.');
  }
  return slug;
}

type Author = { login: string };
export type Entry = {
  number: number;
  title: string;
  user: Author | null;
  state: string;
  body: string | null;
  labels: { name: string }[];
  draft?: boolean;
  merged_at?: string | null;
  head?: { ref: string; sha: string };
  base?: { ref: string };
  additions?: number;
  deletions?: number;
  changed_files?: number;
  updated_at: string;
  pull_request?: object;
};

export type FileChange = {
  filename: string;
  status: string;
  additions: number;
  deletions: number;
  patch?: string;
};
export type Comment = {
  id: number;
  user: Author | null;
  body: string;
  state?: string;
  path?: string;
};
type Node = { name: string; path: string; type: string; size: number };
export type Branch = { name: string; protected: boolean; commit: { sha: string } };
export type Commit = {
  sha: string;
  commit: { message: string; author: { name: string; date: string } | null };
  files?: FileChange[];
};
export type Run = { id: number; name: string; status: string; conclusion: string | null };

export function matches(entry: Entry, search: string, draft: string, branch?: string) {
  if (branch && entry.head?.ref !== branch) return false;
  if (draft === 'Drafts' && !entry.draft) return false;
  if (draft === 'Ready' && entry.draft) return false;
  const fields = [
    entry.title,
    '#' + entry.number,
    entry.user?.login,
    entry.head?.ref,
    entry.base?.ref,
    ...entry.labels.map((label) => label.name),
  ];
  return fields.join(' ').toLowerCase().includes(search.trim().toLowerCase());
}

export function github(input: string, token: string, signal: AbortSignal) {
  const repo = repository(input);
  async function request<T>(path: string, body?: object): Promise<T> {
    const headers: Record<string, string> = { Accept: 'application/vnd.github+json' };
    if (token) headers.Authorization = 'Bearer ' + token;
    if (body) headers['Content-Type'] = 'application/json';
    const response = await fetch('https://api.github.com/repos/' + repo + '/' + path, {
      method: body ? 'POST' : 'GET',
      headers,
      body: body ? JSON.stringify(body) : undefined,
      signal,
    });
    if (!response.ok) {
      switch (response.status) {
        case 401:
          throw new Error('GitHub rejected this token. Reconnect with a valid token.');
        case 403:
        case 429:
          throw new Error('Check token permissions and the GitHub rate limit.');
        case 404:
          throw new Error('Check the repository name and your access to it.');
        case 422:
          throw new Error('Check the branch names, title or comment on GitHub.');
        default:
          throw new Error('GitHub returned HTTP ' + response.status + '.');
      }
    }
    return response.json();
  }

  return {
    async contents(path: string, ref: string) {
      const parts = path ? path.split('/') : [];
      if (parts.some((part) => !part || part === '.' || part === '..')) {
        throw new Error('Invalid repository path.');
      }
      const suffix = ref ? '?ref=' + encodeURIComponent(ref) : '';
      return request<Node[] | (Node & { content?: string; encoding?: string })>(
        'contents/' + parts.map(encodeURIComponent).join('/') + suffix,
      );
    },
    branches: (page: number) => request<Branch[]>(`branches?per_page=30&page=${page}`),
    commits: (ref: string, page: number) =>
      request<Commit[]>(
        `commits?per_page=30&page=${page}` + (ref ? '&sha=' + encodeURIComponent(ref) : ''),
      ),
    commit: (sha: string) => request<Commit>(`commits/${encodeURIComponent(sha)}`),
    async list(pulls: boolean, state: string, page: number, branch?: string) {
      const kind = pulls ? 'pulls' : 'issues';
      const head =
        pulls && branch ? '&head=' + encodeURIComponent(repo.split('/')[0] + ':' + branch) : '';
      const entries = await request<Entry[]>(
        `${kind}?state=${state}&sort=updated&direction=desc&per_page=30&page=${page}${head}`,
      );
      return { entries: entries.filter((item) => !item.pull_request), more: entries.length === 30 };
    },
    details: (number: number) => request<Entry>(`pulls/${number}`),
    files: (number: number) => request<FileChange[]>(`pulls/${number}/files?per_page=100`),
    checks: (sha: string) =>
      request<{ check_runs: Run[] }>(`commits/${encodeURIComponent(sha)}/check-runs?per_page=100`),
    comments: (number: number) => request<Comment[]>(`issues/${number}/comments?per_page=100`),
    reviews: (number: number) => request<Comment[]>(`pulls/${number}/reviews?per_page=100`),
    inline: (number: number) => request<Comment[]>(`pulls/${number}/comments?per_page=100`),
    comment: (number: number, body: string) =>
      request<Comment>(`issues/${number}/comments`, { body }),
    create: (
      title: string,
      body: string,
      branch?: { head: string; base: string; draft: boolean },
    ) => request<Entry>(branch ? 'pulls' : 'issues', { title, body, ...branch }),
  };
}
