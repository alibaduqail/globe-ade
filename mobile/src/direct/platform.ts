// The real HTTPS, socket and protected storage of the direct connection.
// Everything else is tested in Node with these passed in.

import * as Crypto from 'expo-crypto';
import * as SecureStore from 'expo-secure-store';
import { useSyncExternalStore } from 'react';
import { AppState, Platform } from 'react-native';
import { createDirectClient, type DirectState } from './client.ts';

/** Readable only on this phone while it is unlocked, and in no backup of it. */
const protection = { keychainAccessible: SecureStore.WHEN_UNLOCKED_THIS_DEVICE_ONLY };
const PATIENCE = 15_000;

/** React Native takes headers for a WebSocket, which the types leave out. */
const HeaderSocket = WebSocket as unknown as new (
  url: string,
  protocols: null,
  options: { headers: Record<string, string> },
) => WebSocket;

export const direct = createDirectClient({
  async ask(url, init) {
    const stop = new AbortController();
    const timer = setTimeout(() => stop.abort(), PATIENCE);
    try {
      const response = await fetch(url, {
        ...init,
        // A redirect could carry the code or the token to another computer.
        redirect: 'error',
        cache: 'no-store',
        credentials: 'omit',
        signal: stop.signal,
      });
      const features = response.headers.get('x-orbit-features') ?? '';
      // An error comes with no body, or with one that nobody needs.
      const body: unknown = response.ok ? await response.json() : null;
      return { status: response.status, body, features };
    } finally {
      clearTimeout(timer);
    }
  },
  open(url, headers, events) {
    const socket = new HeaderSocket(url, null, { headers });
    socket.onopen = () => events.open();
    socket.onmessage = ({ data }) => events.message(data);
    // It follows every error too.
    socket.onclose = () => events.close();
    return { send: (text) => socket.send(text), close: () => socket.close() };
  },
  clock: {
    now: () => Date.now(),
    setTimeout(run, ms) {
      const timer = setTimeout(run, ms);
      return () => clearTimeout(timer);
    },
  },
  newId: () => Crypto.randomUUID(),
  secrets: {
    get: (key) => SecureStore.getItem(key, protection) || null,
    set: (key, value) => SecureStore.setItem(key, value, protection),
    delete(key) {
      // Emptied at once, because removal finishes later.
      SecureStore.setItem(key, '', protection);
      void SecureStore.deleteItemAsync(key, protection).catch(() => {});
    },
  },
  os: Platform.OS === 'ios' ? 'iOS' : 'Android',
  dev: __DEV__,
});

// `inactive` is a passing cover, such as Control Center on iPhone.
AppState.addEventListener('change', (state) => {
  if (state === 'active' || state === 'background') direct.setForeground(state === 'active');
});
if (AppState.currentState === 'background') direct.setForeground(false);

/** Tells React of changes once per frame, however fast a reply streams. */
function subscribe(changed: () => void) {
  let frame: number | null = null;
  const stop = direct.subscribe(() => {
    frame ??= requestAnimationFrame(() => {
      frame = null;
      changed();
    });
  });
  return () => {
    stop();
    if (frame !== null) cancelAnimationFrame(frame);
  };
}

export const useDirect = (): DirectState => useSyncExternalStore(subscribe, direct.getState);
