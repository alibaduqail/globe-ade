// The real socket, clock, storage, app state and network. Everything else is
// tested in Node with these passed in, so this file stays thin.

import * as Crypto from 'expo-crypto';
import * as Network from 'expo-network';
import * as SecureStore from 'expo-secure-store';
import Database from 'expo-sqlite/kv-store';
import { AppState } from 'react-native';
import { watching } from './alerts.ts';
import { android } from './android.ts';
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
  const scheduled = new Map<number, () => void>();
  let nextTimer = 0;
  android?.addListener('timer', ({ id }) => {
    const run = scheduled.get(id);
    scheduled.delete(id);
    run?.();
  });
  const client = createClient({
    notifications: android ?? undefined,
    open,
    clock: {
      now: () => Date.now(),
      setTimeout(run, ms) {
        if (android) {
          // React Native suspends JS timers when Android stops the activity.
          const id = ++nextTimer;
          scheduled.set(id, run);
          android.schedule(id, ms);
          return () => {
            scheduled.delete(id);
            android?.cancel(id);
          };
        }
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
  let active = AppState.currentState !== 'background';
  let watchingHost = false;
  let release: (() => void) | undefined;

  function syncWatch() {
    if (!android) return;
    const { host, alerts } = client.getState();
    const wanted = !!host && watching(alerts);
    if (watchingHost === wanted || (wanted && !active)) return;
    watchingHost = wanted;
    if (wanted) {
      try {
        android.watch(true);
        release = client.openList();
      } catch {
        watchingHost = false;
        return;
      }
    } else {
      android.watch(false);
      android.clear();
      release?.();
      release = undefined;
    }
    client.setForeground(active, watchingHost);
  }
  client.subscribe(syncWatch);
  AppState.addEventListener('change', (state) => {
    // `inactive` is a passing cover, such as Control Center on iPhone.
    if (state !== 'active' && state !== 'background') return;
    active = state === 'active';
    if (active) syncWatch();
    else client.viewingThread(null);
    client.setForeground(active, watchingHost);
  });
  let network = '';
  Network.addNetworkStateListener(({ type, isConnected }) => {
    // Android repeats a report when only the signal changes. Those would probe.
    const next = `${type} ${isConnected}`;
    if (next === network) return;
    network = next;
    client.setOnline(isConnected !== false);
  });
  syncWatch();
  client.start();
  return client;
}
