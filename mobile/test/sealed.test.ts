import assert from 'node:assert/strict';
import { DatabaseSync } from 'node:sqlite';
import { test } from 'node:test';
import {
  DATABASE,
  DATABASE_KEY,
  READABLE_DATABASE,
  sealedStore,
  type Database,
} from '../src/sealed.ts';
import { PAIRING_KEY, memoryStore } from '../src/storage.ts';
import { PAIRING, SETTINGS, rig } from './support.ts';

/** A phone whose files are databases in memory. SQLCipher itself is played. */
function phone({ cipher = true } = {}) {
  const files = new Map<string, { sealed: string | null; content: DatabaseSync }>();
  const secrets = new Map<string, string>();
  let seed = 0;
  const deps = {
    secrets: memoryStore(secrets),
    random: (length: number) => new Uint8Array(length).fill(++seed),
    discard(name: string) {
      if (!files.delete(name)) throw new Error('No such file');
    },
    open(name: string): Database {
      const file = files.get(name) ?? { sealed: null, content: new DatabaseSync(':memory:') };
      files.set(name, file);
      let key: string | null = null;
      const check = () => {
        if (!cipher || name === READABLE_DATABASE) return;
        file.sealed ??= key;
        if (key === null || key !== file.sealed) throw new Error('file is not a database');
      };
      return {
        execSync(sql) {
          const given = /^PRAGMA key = "x'([0-9a-f]{64})'"$/.exec(sql);
          if (given) key = given[1]!;
          else (check(), file.content.exec(sql));
        },
        getFirstSync<T>(sql: string, ...values: string[]) {
          if (cipher && sql === 'PRAGMA cipher_version') return { cipher_version: '4' } as T;
          if (cipher) check();
          return (file.content.prepare(sql).get(...values) as T | undefined) ?? null;
        },
        runSync: (sql, ...values) => (check(), file.content.prepare(sql).run(...values)),
        closeSync: () => {},
      };
    },
  };
  return { deps, files, secrets };
}

test('the database is sealed and read again after a restart', () => {
  const { deps, files, secrets } = phone();
  const store = sealedStore(deps);
  store.set('a', 'one');
  store.set('a', 'two');
  store.set('b', 'three');
  store.delete('b');
  const again = sealedStore(deps);
  assert.equal(again.get('a'), 'two');
  assert.equal(again.get('b'), null);
  assert.equal(files.get(DATABASE)?.sealed, secrets.get(DATABASE_KEY));
  assert.equal(secrets.get(DATABASE_KEY), '01'.repeat(32));
});

test('a database without its key is made anew, with another key', () => {
  const { deps, secrets } = phone();
  sealedStore(deps).set('a', 'one');
  // A backup on a new phone brings the file, not the key.
  secrets.clear();
  const store = sealedStore(deps);
  assert.equal(store.get('a'), null);
  store.set('a', 'two');
  assert.equal(sealedStore(deps).get('a'), 'two');
  assert.equal(secrets.get(DATABASE_KEY), '02'.repeat(32));
});

test('a database that its key does not open is made anew', () => {
  const { deps, secrets } = phone();
  sealedStore(deps).set('a', 'one');
  secrets.set(DATABASE_KEY, 'ab'.repeat(32));
  assert.equal(sealedStore(deps).get('a'), null);
  sealedStore(deps).set('a', 'two');
  assert.equal(sealedStore(deps).get('a'), 'two');
});

test('the readable database of an earlier version is deleted', () => {
  const { deps, files } = phone();
  files.set(READABLE_DATABASE, { sealed: null, content: new DatabaseSync(':memory:') });
  sealedStore(deps);
  assert.deepEqual([...files.keys()], [DATABASE]);
});

test('a locked phone keeps its database, and the app starts', () => {
  const { deps, files } = phone();
  sealedStore(deps).set('a', 'one');
  const locked = () => {
    throw new Error('locked');
  };
  files.set(READABLE_DATABASE, { sealed: null, content: new DatabaseSync(':memory:') });
  const store = sealedStore({ ...deps, secrets: { get: locked, set: locked, delete: locked } });
  store.set('a', 'two');
  assert.equal(store.get('a'), 'two');
  // A previous installation may still have unsent text. Wait for the key.
  assert.deepEqual([...files.keys()], [DATABASE, READABLE_DATABASE]);
  assert.equal(sealedStore(deps).get('a'), 'one');
  assert.deepEqual([...files.keys()], [DATABASE]);
});

function legacy(paired = true) {
  const r = phone();
  if (paired) r.secrets.set(PAIRING_KEY, JSON.stringify(PAIRING));
  const old = r.deps.open(READABLE_DATABASE);
  old.execSync('CREATE TABLE storage (key TEXT PRIMARY KEY NOT NULL, value TEXT)');
  const put = (key: string, value: unknown) =>
    old.runSync('INSERT OR REPLACE INTO storage VALUES (?, ?)', key, JSON.stringify(value));
  put('drafts.v1', [['new', 'Next project'], ['thread-1', 'Draft'], ['new.waiting', 'Edit']]);
  put('outbox.v1', [{
    id: 'waiting',
    message: { op: 'start_thread', space: 's', text: 'Unconfirmed', settings: SETTINGS },
    state: 'sending',
  }]);
  put('contact.v1', 123);
  put('alerts.v1', { attention: true, replies: ['thread-1'] });
  return { ...r, put };
}

test('upgrade keeps drafts, edits and unsent text for the original pairing without replaying it', () => {
  const { deps, files } = legacy();
  const dataStore = sealedStore(deps);
  assert.equal(files.has(READABLE_DATABASE), false);
  assert.equal(dataStore.get('alerts.v1'), null, 'upgrading never opts into notifications');
  const r = rig({ dataStore });
  assert.equal(r.client.draft('new'), 'Next project');
  assert.equal(r.client.draft('thread-1'), 'Draft');
  assert.equal(r.client.draft('new.waiting'), 'Edit');
  assert.equal(r.client.getState().lastContact, 123);
  assert.equal(r.client.getState().outbox[0]?.state, 'unknown');
  r.client.start();
  const socket = r.signIn();
  assert.deepEqual(socket.sent.map(({ op }) => op), ['sign_in', 'outcome']);
  assert.equal(socket.last('outcome').of, 'waiting');
  assert.equal(r.client.sendAgain('waiting'), 'waiting');
  assert.equal(socket.last('start_thread').text, 'Unconfirmed');
});

test('a restored readable copy cannot supply another phone with a draft or an operation', () => {
  const { deps, files } = legacy(false);
  const store = sealedStore(deps);
  assert.equal(store.get('drafts.v1'), null);
  assert.equal(store.get('outbox.v1'), null);
  assert.equal(files.has(READABLE_DATABASE), false);
});

test('interruption between migration and cleanup cannot bring back an old draft', () => {
  const { deps, files } = legacy();
  const store = sealedStore({ ...deps, discard: () => { throw new Error('file in use'); } });
  assert.ok(store.get('drafts.v1'));
  assert.equal(files.has(READABLE_DATABASE), true);
  store.delete('drafts.v1');
  assert.equal(sealedStore(deps).get('drafts.v1'), null);
  assert.equal(files.has(READABLE_DATABASE), false);
});

test('locked storage postpones the upgrade until the original pairing is available', () => {
  const { deps, files } = legacy();
  const locked = () => { throw new Error('locked'); };
  const store = sealedStore({ ...deps, secrets: { get: locked, set: locked, delete: locked } });
  assert.equal(store.get('drafts.v1'), null);
  assert.equal(files.has(READABLE_DATABASE), true);
  assert.ok(sealedStore(deps).get('drafts.v1'));
  assert.equal(files.has(READABLE_DATABASE), false);
});

test('nothing is written where SQLCipher is missing', () => {
  const { deps, files } = phone({ cipher: false });
  const store = sealedStore(deps);
  store.set('a', 'one');
  assert.equal(store.get('a'), 'one');
  const tables = files.get(DATABASE)?.content.prepare('SELECT name FROM sqlite_master').all();
  assert.deepEqual(tables, []);
});

test('a failed migration rolls back the whole copy and can finish next time', () => {
  const { deps, files } = legacy();
  const store = sealedStore({
    ...deps,
    open(name) {
      const db = deps.open(name);
      if (name !== DATABASE) return db;
      return {
        ...db,
        runSync(sql, ...values) {
          if (values[0] === 'outbox.v1') throw new Error('disk full');
          return db.runSync(sql, ...values);
        },
      };
    },
  });
  assert.equal(store.get('drafts.v1'), null);
  assert.equal(files.has(READABLE_DATABASE), true);
  const restored = sealedStore(deps);
  assert.ok(restored.get('drafts.v1'));
  assert.ok(restored.get('outbox.v1'));
  assert.equal(files.has(READABLE_DATABASE), false);
});

test('a build without SQLCipher cannot discard a previously usable sealed database', () => {
  const { deps, files } = phone();
  sealedStore(deps).set('drafts.v1', 'saved');
  const before = files.get(DATABASE);
  const temporary = sealedStore({ ...deps, open(name) {
    const db = deps.open(name);
    return { ...db, getFirstSync: () => null };
  } });
  assert.equal(temporary.get('drafts.v1'), null);
  assert.equal(files.get(DATABASE), before);
  assert.equal(sealedStore(deps).get('drafts.v1'), 'saved');
});
