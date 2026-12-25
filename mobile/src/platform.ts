// The real socket, clock, storage, app state and network. Everything else is
// tested in Node with these passed in, so this file stays thin.

import * as Crypto from 'expo-crypto';
import * as Network from 'expo-network';
import * as SecureStore from 'expo-secure-store';
import { deleteDatabaseSync, openDatabaseSync } from 'expo-sqlite';
import { AppState, Platform } from 'react-native';
import { createClient, type Client } from './client.ts';
import type { RelayDeps } from './connect/relay.ts';
import type { OpenSocket } from './connection.ts';
import { sealedStore } from './sealed.ts';
import type { Store } from './storage.ts';

/**
 * The relay of Globe Connect, as `https://` and a host. While it is empty,
 * Globe Connect is not offered. A development build takes the one in
 * `EXPO_PUBLIC_GLOBE_RELAY`, such as `http://localhost:8787`.
 */
const RELAY_ADDRESS = '';

/** React Native takes headers for a WebSocket, which the types leave out. */
const HeaderSocket = WebSocket as unknown as new (
  url: string,
  protocols: null,
  options: { headers: Record<string, string> },
) => WebSocket;

const relay: RelayDeps = {
  address: (__DEV__ && process.env.EXPO_PUBLIC_GLOBE_RELAY) || RELAY_ADDRESS,
  open(url, headers, events) {
    const socket = new HeaderSocket(url, null, { headers });
    socket.binaryType = 'arraybuffer';
    socket.onmessage = ({ data }) =>
      events.message(typeof data === 'string' ? data : new Uint8Array(data));
    // It follows every error too.
    socket.onclose = () => events.close();
    return { send: (data) => socket.send(data), close: () => socket.close() };
  },
  async ask(url, headers) {
    const response = await fetch(url, { headers, cache: 'no-store', credentials: 'omit' });
    return response.json();
  },
  // Not `getRandomBytes`, which may use `Math.random` in a development build.
  random: (length) => Crypto.getRandomValues(new Uint8Array(length)),
  pause: () => new Promise((resume) => setTimeout(resume, 0)),
};

const open: OpenSocket = (url, events) => {
  const socket = new WebSocket(url);
  socket.onmessage = (event) => events.message(event.data);
  socket.onclose = () => events.close();
  socket.onerror = () => events.close();
  return { send: (text) => socket.send(text), close: () => socket.close() };
};

/** Readable only on this phone while it is unlocked, and in no backup of it. */
const protection = { keychainAccessible: SecureStore.WHEN_UNLOCKED_THIS_DEVICE_ONLY };

const secrets: Store = {
  get: (key) => SecureStore.getItem(key, protection) || null,
  set: (key, value) => SecureStore.setItem(key, value, protection),
  delete(key) {
    // Emptied at once, because removal finishes later.
    SecureStore.setItem(key, '', protection);
    void SecureStore.deleteItemAsync(key, protection).catch(() => {});
  },
};

const data = sealedStore({
  secrets,
  random: relay.random,
  open: (name) => openDatabaseSync(name),
  discard: (name) => deleteDatabaseSync(name),
});

/** Loaded only on an iPhone: an Android build has no alerts and no code for them. */
export const notifications =
  Platform.OS === 'ios'
    ? (require('./notifications.ts') as typeof import('./notifications.ts'))
    : null;

/** The one client of the app, connected and following the phone. */
export function createPhoneClient(): Client {
  const client = createClient({
    open,
    clock: {
      now: () => Date.now(),
      setTimeout(run, ms) {
        const timer = setTimeout(run, ms);
        return () => clearTimeout(timer);
      },
    },
    random: Math.random,
    newId: () => Crypto.randomUUID(),
    dev: __DEV__,
    secrets,
    data,
    relay,
    alerts: notifications?.alertsPhone,
  });
  AppState.addEventListener('change', (state) => {
    // `inactive` is a passing cover, such as Control Center on iPhone.
    if (state === 'active' || state === 'background') client.setForeground(state === 'active');
  });
  let network = '';
  Network.addNetworkStateListener(({ type, isConnected }) => {
    // Android repeats a report when only the signal changes. Those would probe.
    const next = `${type} ${isConnected}`;
    if (next === network) return;
    network = next;
    client.setOnline(isConnected !== false);
  });
  client.start();
  return client;
}
