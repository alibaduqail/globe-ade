import type { Client } from './client.ts';
import type { Answer, Permissions, Settings, Space } from './protocol.ts';
import { newThreadSettings } from './threads.ts';

/** Shared with the navigation screen, but also used by the headless relay client. */
export type NewThreadParams = {
  space?: string;
  chosen?: Settings;
  replacing?: string;
  sharedText?: string;
};

/** The field can be ahead of the last render when the user taps Send or Deny. */
export function createThreadDraft(client: Client, thread: string) {
  let text = client.draft(thread);
  let revision = 0;
  const listeners = new Set<() => void>();

  function write(next: string) {
    revision++;
    text = next;
    client.setDraft(thread, next);
    for (const listener of listeners) listener();
  }

  return {
    read: () => text,
    write,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
        // A reopened thread may now own the saved draft.
        if (!listeners.size) revision++;
      };
    },
    answer(request: string, value: Answer) {
      if (value.kind !== 'deny' || value.message === undefined) {
        return client.answer(thread, request, value);
      }
      const submitted = revision;
      const sent = client.answer(thread, request, { kind: 'deny', message: text });
      if (!sent) return null;
      return sent.then((reply) => {
        if (reply.kind === 'result' && revision === submitted) write('');
        return reply;
      });
    },
  };
}

/** Edit is a new prompt. Send again still uses the original outbox message. */
export function editStart(client: Client, id: string) {
  const item = client.getState().outbox.find((other) => other.id === id);
  if (item?.message.op !== 'start_thread') return;
  if (item.state !== 'not_sent' && item.state !== 'unknown') return;
  return { space: item.message.space, chosen: item.message.settings, replacing: id };
}

/** Editing a failed start must not overwrite an unrelated new thread's draft. */
export const startDraftKey = (replacing?: string) => (replacing ? `new.${replacing}` : 'new');

export function newThreadDraft(client: Client, replacing?: string) {
  const saved = client.draft(startDraftKey(replacing));
  if (saved || !replacing) return saved;
  return client.getState().outbox.find((item) => item.id === replacing)?.message.text ?? '';
}

/** Clear a saved edit only when its outbox entry goes away. */
export function finishStart(client: Client, id: string, action: 'again' | 'discard') {
  const sent = action === 'again' ? client.sendAgain(id) : null;
  if (action === 'discard') client.discard(id);
  if (action === 'discard' || (sent && sent !== id)) {
    const key = startDraftKey(id);
    if (client.draft(key)) client.setDraft(key, '');
  }
  return sent;
}

export function newThreadTarget(
  spaces: Space[],
  params: NewThreadParams | undefined,
  permissions: Permissions,
) {
  const { space: id, chosen } = params ?? {};
  // Only a fresh start with no destination may pick the first space.
  const space = id === undefined && params?.sharedText === undefined
    ? spaces[0]
    : spaces.find((s) => s.id === id);
  const settings = space ? { ...(chosen ?? newThreadSettings(space.model)), permissions } : null;
  return { space, settings };
}
