import * as SecureStore from 'expo-secure-store';
import type { Store } from './storage.ts';

// The credential never follows an iCloud backup to a different phone.
const protection = { keychainAccessible: SecureStore.WHEN_UNLOCKED_THIS_DEVICE_ONLY };

export const secrets: Store = {
  get: (key) => SecureStore.getItem(key, protection) || null,
  set: (key, value) => SecureStore.setItem(key, value, protection),
  // Overwrite synchronously. A later deleteItemAsync could erase a new login
  // saved under the same key while the old account was disconnecting.
  delete: (key) => SecureStore.setItem(key, '', protection),
};
