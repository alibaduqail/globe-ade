// The database of the phone, sealed with a key that never leaves the phone.
// Backups and a copy to a new phone hold the file, but not its key.

import { memoryStore, type Store } from './storage.ts';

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
  // At every start, because a restored backup can bring it back.
  discard(READABLE_DATABASE);
  try {
    // This throws while the phone is locked. The database then stays as it is.
    let key = deps.secrets.get(DATABASE_KEY);
    if (key === null) {
      key = Array.from(deps.random(32), (byte) => byte.toString(16).padStart(2, '0')).join('');
      deps.secrets.set(DATABASE_KEY, key);
    }
    // One whose key is gone can't be read by anybody. A new one takes its place.
    const database = open(deps, key) ?? (discard(DATABASE), open(deps, key));
    if (database) return storeIn(database);
  } catch {}
  return memoryStore();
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
  } catch {
    database.closeSync();
    return null;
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
