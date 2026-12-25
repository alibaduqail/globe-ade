import { Alert } from 'react-native';
import Database from 'expo-sqlite/kv-store';
import { useSyncExternalStore } from 'react';

const key = 'threadRows';
const defaults = { branches: true, times: true, compact: false };
const listeners = new Set<() => void>();

function load() {
  try {
    const saved = JSON.parse(Database.getItemSync(key) ?? '{}');
    return {
      branches: saved.branches !== false,
      times: saved.times !== false,
      compact: saved.compact === true,
    };
  } catch {
    return defaults;
  }
}

let rows = load();

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function useThreadRows() {
  return useSyncExternalStore(subscribe, () => rows);
}

export function setRowPreference(name: keyof typeof defaults, value: boolean) {
  const next = { ...rows, [name]: value };
  try {
    Database.setItemSync(key, JSON.stringify(next));
  } catch {
    Alert.alert('Couldn’t save thread settings on this phone.');
    return;
  }
  rows = next;
  for (const listener of listeners) listener();
}
