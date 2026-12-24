// The real socket, clock, storage, app state and network. Everything else is
// tested in Node with these passed in, so this file stays thin.

import * as Crypto from 'expo-crypto';
import * as Network from 'expo-network';
import * as SecureStore from 'expo-secure-store';
import Database from 'expo-sqlite/kv-store';
import { AppState } from 'react-native';
import { createClient, type Client } from './client.ts';
import type { OpenSocket } from './connection.ts';
import type { Store } from './storage.ts';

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

const data: Store = {
  get: (key) => Database.getItemSync(key),
  set: (key, value) => Database.setItemSync(key, value),
  delete: (key) => void Database.removeItemSync(key),
};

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
