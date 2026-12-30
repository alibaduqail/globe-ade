import assert from 'node:assert/strict';
import test from 'node:test';
import { ed25519, x25519 } from '@noble/curves/ed25519.js';
import { readPlace } from '../src/alert-place.ts';
import { CONNECT_KEY, createAccount } from '../src/connect/account.ts';
import type { Address, AlertsPhone } from '../src/connect/alerts.ts';
import { decode, encode, join } from '../src/connect/bytes.ts';
import { memoryStore } from '../src/storage.ts';
import { computer, member, phone, server, tablet } from './connect-fixtures.ts';
import { ACCOUNT, fakeRelay } from './fake-relay.ts';
import { fakeClock, settle, type Json } from './support.ts';

const me = member('This phone', 'phone');

/** This phone on a list with others, and an iOS that a test can change. */
async function rig(before?: { relay: ReturnType<typeof fakeRelay>; secrets: Map<string, string> }) {
  const relay = before?.relay ?? fakeRelay();
  const secrets = before?.secrets ?? new Map<string, string>();
  if (!before) {
    const { entries, state } = relay.list.add(phone, phone).add(me, phone).add(computer, phone);
    const saved = {
      step: 'joined',
      account: ACCOUNT,
      who: 'octocat',
      keys: me.keys,
      name: 'This phone',
      list: { entries, state },
      forked: false,
    };
    const write = (_: string, value: unknown) => (value instanceof Uint8Array ? encode(value) : value);
    secrets.set(CONNECT_KEY, JSON.stringify(saved, write));
  }
  const clock = fakeClock();
  relay.now = clock.now;
  const ios = {
    allows: true,
    asked: 0,
    address: { token: 'aa11', sandbox: true } as Address | null,
    kept: undefined as Json | null | undefined,
  };
  const alerts: AlertsPhone = {
    allowed: async (ask) => {
      if (ask) ios.asked += 1;
      return ios.allows;
    },
    address: () => (ios.address ? Promise.resolve(ios.address) : new Promise(() => {})),
    keep: (keys) => void (ios.kept = keys && JSON.parse(keys)),
  };
  const deps = { clock, random: () => 0, secrets: memoryStore(secrets), relay: relay.deps(), alerts };
  const account = createAccount(deps, { changed() {}, reopen() {} });
  account.start();
  await settle();
  return {
    relay,
    secrets,
    clock,
    ios,
    account,
    alerts() {
      const state = account.state();
      return state.phase === 'joined' ? state.alerts : state.phase;
    },
    async set(level: 'off' | 'needed' | 'all') {
      const refused = await account.actions.setAlerts(level);
      await settle();
      return refused;
    },
    async reconnect() {
      relay.cut();
      await settle();
      clock.advance(1_000);
      await settle();
    },
    levels: () => relay.alerts!.map((one) => one.level),
  };
}

test('nobody is asked and nothing is sent until the person turns alerts on', async () => {
  const r = await rig();
  assert.deepEqual(r.alerts(), { level: 'off', code: null });
  assert.deepEqual([r.ios.asked, r.relay.alerts, r.ios.kept], [0, [], null]);
});

test('the relay gets the address and a signed key, and the extension the other half', async () => {
  const r = await rig();
  assert.equal(await r.set('needed'), null);
  assert.deepEqual(r.alerts(), { level: 'needed', code: null });
  const [said] = r.relay.alerts!;
  const { by, level, token, sandbox, key, sig } = said!;
  assert.deepEqual([by, level, token, sandbox], [me.device.id, 'needed', 'aa11', true]);
  const signed = join('globe-connect alerts v1\n', r.relay.list.state.hashes[0]!, '\n', key);
  assert.ok(ed25519.verify(decode(sig, 64)!, signed, decode(me.device.id, 32)!));
  const { secret, ...rest } = r.ios.kept!;
  assert.equal(encode(x25519.getPublicKey(decode(secret, 32)!)), key);
  assert.notEqual(secret, encode(me.keys.channelSecret));
  assert.deepEqual(rest, { phone: me.device.id, computers: [computer.device.id] });
});

test('only the computers that are listed now can send an alert that opens', async () => {
  const r = await rig();
  await r.set('all');
  const other = r.relay.device(phone);
  other.append({ add: server.device });
  await settle();
  other.append({ add: tablet.device });
  await settle();
  assert.deepEqual(r.ios.kept!.computers, [computer.device.id, server.device.id]);
  other.append({ remove: [computer.device.id] });
  await settle();
  assert.deepEqual(r.ios.kept!.computers, [server.device.id]);
  other.append({ remove: [me.device.id] });
  await settle();
  assert.deepEqual([r.alerts(), r.ios.kept], ['signed_out', null]);
});

test('off is told until the relay has it, and then the key is gone', async () => {
  const r = await rig();
  await r.set('all');
  const { secret } = r.ios.kept!;
  r.relay.down = true;
  r.relay.cut();
  await settle();
  await r.set('off');
  assert.deepEqual([r.alerts(), r.ios.kept], [{ level: 'off', code: null }, null]);
  r.relay.down = false;
  const again = await rig(r);
  assert.deepEqual(r.levels(), ['all', 'off']);
  assert.ok(!r.secrets.get(CONNECT_KEY)!.includes(secret));
  await again.reconnect();
  assert.equal(r.relay.alerts!.length, 2);
});

test('the relay hears of a change at once, of nothing twice, and of all after a start', async () => {
  const r = await rig();
  await r.set('needed');
  await r.set('all');
  await r.reconnect();
  assert.deepEqual(r.levels(), ['needed', 'all']);
  assert.equal(r.relay.alerts![0]!.key, r.relay.alerts![1]!.key);
  const again = await rig(r);
  assert.deepEqual(r.levels(), ['needed', 'all', 'all']);
  again.ios.address = { token: 'bb22', sandbox: false };
  again.account.setForeground(true);
  await settle();
  assert.equal(r.relay.alerts!.at(-1)!.token, 'bb22');
});

test('what iOS refuses is said, and noticed when the person changes it there', async () => {
  const r = await rig();
  r.ios.allows = false;
  assert.equal((await r.set('all'))?.code, 'not_allowed');
  assert.deepEqual(r.alerts(), { level: 'off', code: null });
  assert.deepEqual(r.relay.alerts, []);
  r.ios.allows = true;
  await r.set('all');
  r.ios.allows = false;
  r.account.setForeground(true);
  await settle();
  assert.deepEqual(r.alerts(), { level: 'all', code: 'not_allowed' });
});

test('without an address from Apple the relay hears nothing yet', async () => {
  const r = await rig();
  const { address } = r.ios;
  r.ios.address = null;
  await r.set('needed');
  assert.deepEqual([r.alerts(), r.relay.alerts], [{ level: 'needed', code: 'no_address' }, []]);
  r.ios.address = address;
  r.account.setForeground(true);
  await settle();
  assert.deepEqual([r.alerts(), r.levels()], [{ level: 'needed', code: null }, ['needed']]);
});

test('a relay without alerts says so', async () => {
  const r = await rig();
  r.relay.alerts = null;
  await r.set('needed');
  assert.deepEqual(r.alerts(), { level: 'needed', code: 'not_offered' });
  await r.set('off');
  assert.deepEqual(r.alerts(), { level: 'off', code: null });
});

test('joining again keeps the choice and takes a new key', async () => {
  const r = await rig();
  await r.set('needed');
  const old = r.ios.kept!;
  r.relay.wipe();
  await settle();
  assert.deepEqual([r.alerts(), r.ios.kept], ['cut_off', old]);
  r.account.actions.signIn('This phone');
  await settle();
  const state = r.account.state();
  assert.ok(state.phase === 'joining' && state.step === 'signing_in');
  r.relay.signedIn.add(new URL(state.url).searchParams.get('c')!);
  r.clock.advance(2_000);
  await settle();
  assert.deepEqual(r.alerts(), { level: 'needed', code: null });
  assert.notEqual(r.ios.kept!.secret, old.secret);
  assert.notEqual(r.ios.kept!.phone, old.phone);
  assert.deepEqual(r.levels(), ['needed', 'needed']);
  await r.account.actions.leave();
  assert.equal(r.ios.kept, null);
});

test('a tap leads somewhere only if the extension wrote where', () => {
  const place = { by: 'c', space: 'space-1', entry: 44 };
  assert.deepEqual(readPlace({ ...place, more: 1 }), place);
  assert.deepEqual(readPlace({ ...place, task: 12 }), { ...place, task: 12 });
  const waits = { by: 'c', space: 'space-1', task: 12, thread: 'thread-2' };
  assert.deepEqual(readPlace(waits), waits);
  for (const bad of [undefined, null, 'x', {}, { ...place, entry: '44' }, { ...place, task: null }]) {
    assert.equal(readPlace(bad), null);
  }
});
