// Nothing secret goes to a computer that has not been checked, and no secret
// shows up in an error, a state or a log.

import assert from 'node:assert/strict';
import { test, mock } from 'node:test';
import { parsePairingLink } from '../src/pairing-link.ts';
import { memoryStore } from '../src/storage.ts';
import { HELLO, HOST, KEY, URL_, rig, settle } from './support.ts';

const CODE = 'ABCD2345EFGH';
const OTHER = { ...HELLO, host: { id: 'host-other', name: 'Someone else' } };
const pairing = (r: ReturnType<typeof rig>) =>
  r.client.pair({ url: URL_, code: CODE, host: HOST, name: 'Test phone' });

test('a different computer never gets the key or the code', async () => {
  const paired = rig();
  paired.client.start();
  paired.socket().receive(OTHER);
  assert.deepEqual(paired.socket().sent, []);
  assert.equal(paired.socket().closed, true);
  const state = paired.connection();
  assert.equal(state.phase === 'refused' && state.refusal.code, 'wrong_host');
  paired.clock.advance(3_600_000);
  assert.equal(paired.sockets.length, 1);
  assert.equal(paired.secrets.size, 1, 'the pairing is kept');

  const pairingNow = rig({ paired: false });
  const result = pairing(pairingNow);
  pairingNow.socket().receive(OTHER);
  assert.equal((await result)?.code, 'wrong_host');
  assert.deepEqual(pairingNow.socket().sent, []);
});

test('nothing is sent before hello', () => {
  const r = rig();
  r.client.start();
  r.socket().receive({ type: 'status', watch: 'x', status: {} });
  assert.deepEqual(r.socket().sent, []);
});

test('versions that do not overlap send nothing and say which side to update', () => {
  for (const [protocol, update] of [
    [{ min: 2, max: 3 }, 'app'],
    [{ min: 0, max: 0 }, 'computer'],
  ] as const) {
    const r = rig();
    r.client.start();
    r.socket().receive({ ...HELLO, protocol });
    assert.deepEqual(r.socket().sent, []);
    const state = r.connection();
    assert.equal(state.phase === 'refused' && state.refusal.update, update);
  }
  const newer = rig();
  newer.client.start();
  newer.socket().receive({ ...HELLO, protocol: { min: 1, max: 4 } });
  assert.equal(newer.socket().last('sign_in').protocol, 1);
});

test('only wss, and ws to this computer in a development build', () => {
  for (const [url, dev, opens] of [
    ['wss://studio.example-tailnet.ts.net:8443/ws', false, true],
    ['ws://studio.example-tailnet.ts.net/ws', false, false],
    ['ws://localhost:4000/ws', false, false],
    ['ws://localhost:4000/ws', true, true],
    ['ws://studio.example-tailnet.ts.net/ws', true, false],
    ['wss://example.com/ws', false, false],
  ] as const) {
    const r = rig({ url, dev });
    r.client.start();
    assert.equal(r.sockets.length, opens ? 1 : 0, url);
  }
});

test('the computer is named before pairing, and nothing is sent to read it', async () => {
  const r = rig({ paired: false });
  const found = r.client.readHost(URL_);
  r.socket().receive(HELLO);
  assert.deepEqual(await found, { host: HOST });
  assert.deepEqual(r.socket().sent, []);
  assert.equal(r.socket().closed, true);

  const silent = r.client.readHost(URL_);
  r.clock.advance(15_000);
  assert.equal('refusal' in (await silent), true);
});

test('a lost pairing is never retried', async () => {
  const r = rig({ paired: false });
  const result = pairing(r);
  r.socket().receive(HELLO);
  r.socket().last('pair');
  r.socket().fail();
  assert.equal((await result)?.code, 'pair_lost');
  r.clock.advance(3_600_000);
  r.client.setForeground(false);
  r.client.setForeground(true);
  r.client.retry();
  assert.equal(r.sockets.length, 1);
});

test('the name for the computer is cleaned and short', () => {
  const r = rig({ paired: false });
  void r.client.pair({ url: URL_, code: CODE, host: HOST, name: `  My\n${'x'.repeat(100)} ` });
  r.socket().receive(HELLO);
  assert.equal(r.socket().last('pair').name, `My${'x'.repeat(62)}`);
});

test('the key and the code never appear in an error, a state or a log', async () => {
  const logged: unknown[] = [];
  const spies = (['log', 'info', 'warn', 'error', 'debug'] as const).map((level) =>
    mock.method(console, level, (...args: unknown[]) => logged.push(args)),
  );
  const seen: unknown[] = [];
  const watch = (r: ReturnType<typeof rig>) => {
    r.client.subscribe(() => seen.push(r.client.getState()));
    return r;
  };
  const paired = { type: 'reply', result: { kind: 'paired', device: 'device-1', key: KEY } };
  try {
    for (const spoil of [
      (r: ReturnType<typeof rig>) => r.socket().refuse('pair', 'bad_code'),
      (r: ReturnType<typeof rig>) => r.socket().fail(),
      // Broken data that holds the key.
      (r: ReturnType<typeof rig>) => r.socket().receive(`{"key":"${KEY}"`),
      (r: ReturnType<typeof rig>) =>
        r.socket().receive({ ...paired, id: r.socket().last('pair').id, result: { key: KEY } }),
    ]) {
      const r = watch(rig({ paired: false }));
      const result = pairing(r);
      r.socket().receive(HELLO);
      spoil(r);
      seen.push(await result, r.connection());
      assert.ok(r.sockets.every((s) => !s.url.includes(CODE) && !s.url.includes(KEY)));
    }

    // A phone that can't save the key is not paired.
    const full = memoryStore();
    const r = watch(
      rig({
        paired: false,
        secretStore: {
          ...full,
          set: (key) => {
            throw new Error(`no room for ${key}`);
          },
        },
      }),
    );
    const result = pairing(r);
    r.socket().receive(HELLO);
    r.socket().receive({ ...paired, id: r.socket().last('pair').id });
    const refusal = await result;
    assert.equal(refusal?.code, 'could_not_save');
    assert.equal(r.client.getState().host, null);
    seen.push(refusal);

    const signedIn = watch(rig());
    signedIn.client.start();
    signedIn.signIn();
    signedIn.socket().fail();
    seen.push(parsePairingLink(`http://nowhere/pair#code=${CODE}`));
    await settle();
  } finally {
    spies.forEach((spy) => spy.mock.restore());
  }
  const everything = JSON.stringify([logged, seen]);
  assert.ok(seen.length > 5);
  assert.doesNotMatch(everything, new RegExp(`${KEY}|${CODE}`));
});

test('a pairing that is cancelled never takes effect', async () => {
  const r = rig({ paired: false });
  const early = pairing(r);
  assert.equal(r.client.cancelPairing(), false, 'the code has not gone out');
  assert.equal((await early)?.code, 'cancelled');

  const result = pairing(r);
  r.socket().receive(HELLO);
  const { id } = r.socket().last('pair');
  assert.equal(r.client.cancelPairing(), true, 'the computer may list the phone');
  assert.equal((await result)?.code, 'cancelled');
  assert.equal(r.socket().closed, true);
  r.socket().receive({
    type: 'reply',
    id,
    result: { kind: 'paired', device: 'device-1', key: KEY },
  });
  assert.equal(r.client.getState().host, null);
  assert.equal(r.secrets.size, 0);
  assert.equal(r.connection().phase, 'stopped');
});

test('forgetting the computer ends a pairing that is under way', async () => {
  const r = rig({ paired: false });
  const result = pairing(r);
  await r.client.unpair();
  assert.equal((await result)?.code, 'cancelled');
});

test('a reply to another kind of request cannot complete sign-in or grant optional features', () => {
  const r = rig();
  r.client.openList();
  r.client.start();
  const socket = r.socket();
  socket.receive({ ...HELLO, features: ['board', 'organize', 'changes'] });
  socket.reply('sign_in', { kind: 'thread_started', thread: 'thread-1' });
  assert.equal(socket.closed, true);
  assert.deepEqual(socket.sent.map((message) => message.op), ['sign_in']);
  assert.deepEqual(r.client.getState().computers[0]?.features, []);
});
