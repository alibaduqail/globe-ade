// The device list: what passes, what is named when it does not, what a device
// does with a list that somebody else sends, and the signature for the relay.

import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { test } from 'node:test';
import {
  checkEntry,
  checkList,
  makeKeys,
  mergeList,
  signEntry,
  type ListState,
} from '../src/connect/list.ts';
import { deviceAuthorization, readDeviceAuthorization } from '../src/connect/relay-auth.ts';
import {
  FOLDER,
  computer,
  fixedRandom,
  fixtures,
  list,
  phone,
  server,
  signText,
  stranger,
  tablet,
} from './connect-fixtures.ts';

const read = (name: string) => JSON.parse(readFileSync(new URL(name, FOLDER), 'utf8'));

test('the fixture files are what the script writes', () => {
  const written = fixtures();
  // The tests in Rust write the ones for the channel and the alerts, and the relay's tests read the one for assistants.
  const here = readdirSync(FOLDER).filter((name) => !['alerts.json', 'assistants.json', 'channel.json'].includes(name));
  assert.deepEqual(here.sort(), Object.keys(written).sort());
  for (const [name, text] of Object.entries(written)) {
    assert.equal(readFileSync(new URL(name, FOLDER), 'utf8'), text, name);
  }
});

test('the good lists pass, one entry at a time and after saving the state', () => {
  for (const { name, entries, hashes, devices } of read('lists.json').good) {
    let state: ListState | null = null;
    for (const entry of entries) {
      const checked = checkEntry(state, entry);
      assert.ok(checked.ok, `${name}: ${!checked.ok && checked.problem}`);
      state = JSON.parse(JSON.stringify(checked.state));
    }
    assert.deepEqual(state!.hashes, hashes, name);
    assert.deepEqual(state!.devices, devices, name);
    assert.deepEqual(checkList(entries), { ok: true, state }, name);
  }
});

test('each bad list fails at its last entry, with the name of the problem', () => {
  const named = new Set<string>();
  for (const { name, entries, problem } of read('lists.json').bad) {
    if (entries.length > 1) assert.ok(checkList(entries.slice(0, -1)).ok, `${name}: before`);
    assert.deepEqual(checkList(entries), { ok: false, problem }, name);
    named.add(problem);
  }
  assert.equal(named.size, 19, 'every problem has a list');
});

test('what a device does with a list that somebody sends', () => {
  for (const { name, have, theirs, result, length } of read('merges.json').cases) {
    const mine = checkList(have);
    assert.ok(mine.ok, name);
    const merged = mergeList(mine.state, theirs);
    assert.equal(merged.ok ? 'ok' : merged.problem, result, name);
    if (merged.ok) {
      assert.equal(merged.state.hashes.length, length, name);
      assert.equal(merged.added.length, length - have.length, name);
    }
  }
});

test('a relay that drops the newest removal changes nothing', () => {
  const all = list().add(phone, phone).add(computer, phone);
  const before = all.entries.slice();
  all.remove(computer, phone);
  const merged = mergeList(all.state, before);
  assert.ok(merged.ok && merged.added.length === 0);
  assert.deepEqual(merged.state.devices, [phone.device]);
});

test('a removed device, a server and a stranger can add nobody', () => {
  const all = list().add(phone, phone).add(computer, phone).add(server, phone);
  all.remove(computer, phone);
  for (const [by, problem] of [
    [computer, 'signer_not_listed'],
    [server, 'server_signer'],
    [stranger, 'signer_not_listed'],
  ] as const) {
    const entry = signEntry(all.state, { add: tablet.device }, by.keys, 0);
    assert.deepEqual(mergeList(all.state, [entry]), { ok: false, problem });
    // Nor by naming somebody who may, with a signature of their own.
    const claimed = signText(entry.body.replace(by.device.id, phone.device.id), by);
    assert.deepEqual(mergeList(all.state, [claimed]), { ok: false, problem: 'bad_signature' });
  }
});

test('a server may leave, and a device that signs itself out may sign no more', () => {
  const all = list().add(phone, phone).add(server, phone);
  all.remove(server, server);
  assert.deepEqual(all.state.devices, [phone.device]);
  all.remove(phone, phone);
  assert.deepEqual(all.state.devices, []);
});

test('new keys are new, and sign an entry that passes', () => {
  const keys = makeKeys(fixedRandom('new'));
  const device = { id: keys.id, channel: keys.channel, kind: 'computer', name: 'Test' } as const;
  assert.ok(checkEntry(null, signEntry(null, { add: device }, keys, Date.now())).ok);
});

test('relay signatures', () => {
  const { good, bad } = read('relay.json');
  const devices = read('devices.json').devices;
  const secrets = new Map(Object.values<any>(devices).map((d) => [d.id, d.signSecret]));
  for (const { host, path, account, id, at, header } of good) {
    assert.deepEqual(readDeviceAuthorization(header, host, path), { account, id, at });
    const signSecret = Buffer.from(secrets.get(id)!, 'base64url');
    const made = deviceAuthorization({ host, path, account, device: { id, signSecret }, at });
    assert.equal(made, header);
  }
  for (const { name, host, path, header } of bad) {
    assert.equal(readDeviceAuthorization(header, host, path), null, name);
  }
  assert.equal(readDeviceAuthorization(null, 'relay.example', '/'), null);
});
