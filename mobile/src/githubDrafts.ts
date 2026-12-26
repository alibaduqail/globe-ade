// What was typed for GitHub and not sent. A form closes when its repository is
// disconnected, as it is to add a token or to sign in. The text waits here until
// the same form opens again. It is never saved, so it ends with the app.

export type Draft = { title: string; body: string; base: string; head: string; ready: boolean };

const drafts = new Map<string, Draft>();

/** `what` is the number of the issue or pull request that a comment is for. */
export const draftKey = (repo: string, what: number | 'pull' | 'issue', branch = '') =>
  JSON.stringify([repo.toLowerCase(), what, branch]);

export const readDraft = (key: string, branch = ''): Draft =>
  drafts.get(key) ?? { title: '', body: '', base: '', head: branch, ready: false };

/** Returns the draft with these changes. */
export function keepDraft(key: string, changes: Partial<Draft>, branch?: string): Draft {
  const draft = { ...readDraft(key, branch), ...changes };
  drafts.set(key, draft);
  return draft;
}

/** It was sent, or the user cancelled it. */
export const dropDraft = (key: string) => void drafts.delete(key);

/** The phone was unpaired. */
export const dropDrafts = () => drafts.clear();
