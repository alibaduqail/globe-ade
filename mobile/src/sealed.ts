// The database of the phone, sealed with a key that never leaves the phone.
// Backups and a copy to a new phone hold the file, but not its key.

import { legacyPrompt } from './protocol.ts';
import { PAIRING_KEY, memoryStore, type Store } from './storage.ts';

/** What this needs of a database of `expo-sqlite`. */
export type Database = {
  execSync(sql: string): void;
  getFirstSync<T>(sql: string, ...values: string[]): T | null;
  runSync(sql: string, ...values: string[]): unknown;
  closeSync(): void;
};

export type SealedDeps = {
  /** Protected storage, for this phone only. */
  secrets: Store;
  random(length: number): Uint8Array;
  open(name: string): Database;
  /** Deletes the files of a database. It may throw if there are none. */
  discard(name: string): void;
};

export const DATABASE = 'globe.db';
export const DATABASE_KEY = 'globe.database';
/** Where earlier versions kept the same, readable by anybody with a backup. */
export const READABLE_DATABASE = 'ExpoSQLiteStorage';

/** Without a sealed database it keeps everything in memory, never readable. */
export function sealedStore(deps: SealedDeps): Store {
  const discard = (name: string) => {
    try {
      deps.discard(name);
    } catch {}
  };
  try {
    // This throws while the phone is locked. The database then stays as it is.
    let key = deps.secrets.get(DATABASE_KEY);
    if (key === null) {
      key = Array.from(deps.random(32), (byte) => byte.toString(16).padStart(2, '0')).join('');
      deps.secrets.set(DATABASE_KEY, key);
    }
    // One whose key is gone can't be read by anybody. A new one takes its place.
    const database = open(deps, key) ?? (discard(DATABASE), open(deps, key));
    if (database) {
      const store = storeIn(database);
      try {
        migrate(deps, database, store);
        // A restored backup can bring this file back after a successful upgrade.
        discard(READABLE_DATABASE);
      } catch {
        // Keep the original until the sealed copy has committed.
      }
      return store;
    }
  } catch {}
  return memoryStore();
}

/** Keep unsent work only with its original, device-only pairing. Never copy cached chats or preferences. */
function migrate(deps: SealedDeps, database: Database, store: Store) {
  const marker = 'migrated.v1';
  if (store.get(marker)) return;
  const pairing = deps.secrets.get(PAIRING_KEY);
  if (!pairing || Array.isArray(JSON.parse(pairing))) {
    store.set(marker, 'done');
    return;
  }
  const old = deps.open(READABLE_DATABASE);
  try {
    const hasTable = old.getFirstSync("SELECT name FROM sqlite_master WHERE type='table' AND name='storage'");
    const before = storeIn(old);
    database.execSync('BEGIN IMMEDIATE');
    try {
      if (hasTable) {
        for (const key of ['drafts.v1', 'outbox.v1', 'contact.v1']) {
          const text = before.get(key);
          if (!text || store.get(key) !== null) continue;
          const value: unknown = JSON.parse(text);
          if (key === 'contact.v1') {
            if (Number.isSafeInteger(value)) store.set(key, text);
          } else if (key === 'drafts.v1' && Array.isArray(value)) {
            const drafts = value.filter((pair) =>
              Array.isArray(pair) && pair.length === 2 && pair.every((item) => typeof item === 'string'),
            );
            store.set(key, JSON.stringify(drafts));
          } else if (key === 'outbox.v1' && Array.isArray(value)) {
            store.set(key, JSON.stringify(value.map(legacyPrompt)));
          }
        }
      }
      store.set(marker, 'done');
      database.execSync('COMMIT');
    } catch (error) {
      database.execSync('ROLLBACK');
      throw error;
    }
  } finally {
    old.closeSync();
  }
}

/** Null for a file that the key doesn't open, or that is damaged. */
function open(deps: SealedDeps, key: string): Database | null {
  const database = deps.open(DATABASE);
  try {
    // A build without SQLCipher ignores the key and would write readable text.
    if (database.getFirstSync('PRAGMA cipher_version') === null) throw new Error('No SQLCipher');
    database.execSync(`PRAGMA key = "x'${key}'"`);
    database.execSync('PRAGMA journal_mode = WAL');
    database.execSync(
      'CREATE TABLE IF NOT EXISTS storage (key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL)',
    );
    return database;
  } catch (error) {
    database.closeSync();
    // Missing SQLCipher or a temporary write failure must never erase a good database.
    if (error instanceof Error && error.message.includes('file is not a database')) return null;
    throw error;
  }
}

const storeIn = (database: Database): Store => ({
  get: (key) =>
    database.getFirstSync<{ value: string }>('SELECT value FROM storage WHERE key = ?', key)
      ?.value ?? null,
  set: (key, value) =>
    void database.runSync('INSERT OR REPLACE INTO storage (key, value) VALUES (?, ?)', key, value),
  delete: (key) => void database.runSync('DELETE FROM storage WHERE key = ?', key),
});
