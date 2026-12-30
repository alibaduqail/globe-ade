// Android keeps the socket alive with an ongoing notification only after opt-in.
// Native calls live behind this interface so lifecycle tests need no device.
import { watching } from './alerts.ts';
import { computerOf, type Client, type ClientState } from './client.ts';
import { byteLength, LIMITS } from './protocol.ts';

export type Incoming = { thread: string } | { text: string };
type Target =
  | { page: 'NewThread'; text: string }
  | { page: 'Thread'; id: string }
  | { problem: string }
  | 'wait';

/** A share never becomes a send, and a tap must match the original computer's live list. */
export function incomingTarget(state: ClientState, input: Incoming): Target {
  if ('text' in input) {
    if (!state.host) return { problem: 'Pair with a computer, then share the text again.' };
    if (!input.text.trim() || input.text.includes('\0')) return { problem: 'Share plain text with Globe.' };
    if (byteLength(input.text) > LIMITS.textBytes) return { problem: 'Share a shorter selection with Globe.' };
    return { page: 'NewThread', text: input.text };
  }
  const unavailable = { problem: 'This thread is no longer available.' };
  const computer = state.computers.find(({ localAlerts }) =>
    localAlerts && input.thread.startsWith(localAlerts.id + '/'),
  );
  if (!computer?.localAlerts || !watching(computer.localAlerts)) return unavailable;
  const id = input.thread.slice(computer.localAlerts.id.length + 1);
  if (computerOf(id) !== computer.key) return unavailable;
  if (!computer.live) return computer.connection.phase === 'refused' ? unavailable : 'wait';
  const thread = state.threads.find((one) => one.id === id);
  if (!thread || thread.archived || thread.settled) return unavailable;
  return { page: 'Thread', id };
}

export type WatchService = {
  allowed(): boolean;
  watch(enabled: boolean): void;
  clear(): void;
};

export function followAndroid(
  client: Client,
  service: WatchService,
  active: boolean,
  unavailable?: () => void,
) {
  let release: (() => void) | undefined;
  let started = false;
  let observed = '';
  function stop() {
    if (!started) return;
    started = false;
    try {
      service.watch(false);
      service.clear();
    } catch {}
    release?.();
    release = undefined;
  }
  function sync(force = false) {
    const wanted = client.getState().computers.flatMap(({ localAlerts }) =>
      localAlerts && watching(localAlerts) ? [localAlerts.id] : [],
    ).join(',');
    if (!force && observed === wanted) return;
    observed = wanted;
    // Android may refuse to start a service after the activity went away.
    if (wanted && !started && !active) return;
    try {
      if (wanted && service.allowed()) {
        if (!started) {
          service.watch(true);
          started = true;
          release = client.openList();
        }
      } else stop();
    } catch {
      stop();
      if (active) unavailable?.();
    }
    if (!active) client.setForeground(false, started);
  }
  const unsubscribe = client.subscribe(sync);
  sync();
  return {
    foreground(next: boolean) {
      active = next;
      if (active) sync(true);
      else client.viewingThread(null);
      client.setForeground(active, started);
    },
    stop() {
      unsubscribe();
      stop();
    },
  };
}
