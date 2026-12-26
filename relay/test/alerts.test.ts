// Alerts: what a phone asks for, what a computer sends, and what Apple gets.

import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { after, before, describe, test } from 'node:test';
import { household, startRelay, type Device, type Json, type Relay, type Socket } from './support.ts';

let relay: Relay;
before(async () => {
  relay = await startRelay();
});
after(() => relay?.stop());

let people = 700;
const person = () => ({ id: ++people });
const hex = (length = 32) => randomBytes(length).toString('hex');
const b64 = (length: number) => randomBytes(length).toString('base64url');

/** The relay keeps the key and its signature as they are, and checks neither. */
const wish = (level: string, more: Json = {}): Json => ({
  type: 'alerts',
  id: 1,
  level,
  token: hex(),
  sandbox: false,
  key: b64(32),
  sig: b64(64),
  ...more,
});

const shown = ({ key, sig, level }: Json, phone: Device) => ({ id: phone.keys.id, key, sig, level });

async function asks(socket: Socket, message: Json) {
  socket.send(message);
  for (;;) {
    const answer = (await socket.take()) as Json;
    if (answer.id === message.id) return answer.type === 'done' ? 'done' : answer.code;
  }
}

const alert = (phone: Device, needed = true, sealed = 'sealed') => ({
  type: 'alert',
  id: 2,
  needed,
  to: [{ id: phone.keys.id, sealed }],
});

const got = (token: string) => relay.providers.pushed.filter((one) => one.token === token);

describe('alerts', { concurrency: true }, () => {
  test('an alert reaches Apple as it should, and only the phone that wants it', async () => {
    const { phone, phoneSocket, computer, computerSocket } = await household(relay, person());
    const wanted = wish('needed');
    assert.equal(await asks(computerSocket, alert(phone)), 'done');
    assert.equal(await asks(phoneSocket, wanted), 'done');
    assert.deepEqual((await computerSocket.next('alerts')).phones, [shown(wanted, phone)]);

    assert.equal(await asks(computerSocket, alert(phone)), 'done');
    const [push, ...more] = got(wanted.token);
    assert.deepEqual(more, []);
    assert.deepEqual(push!.body, {
      aps: {
        alert: { title: 'Globe', body: 'An agent needs you' },
        sound: 'default',
        'mutable-content': 1,
      },
      s: 'sealed',
    });
    const { headers } = push!;
    assert.equal(headers['apns-topic'], 'com.example.globe');
    assert.equal(headers['apns-push-type'], 'alert');
    assert.equal(headers['apns-priority'], '10');
    const ahead = Number(headers['apns-expiration']) - Date.now() / 1000;
    assert.ok(Math.abs(ahead - 86_400) < 60);

    // Nobody hears of a mere update who asked for less, whatever a computer says.
    assert.equal(await asks(computerSocket, alert(phone, false)), 'done');
    assert.equal(got(wanted.token).length, 1);
    assert.equal(await asks(phoneSocket, { ...wanted, level: 'all' }), 'done');
    assert.equal(await asks(computerSocket, alert(phone, false)), 'done');
    const update = got(wanted.token)[1]!.body.aps;
    assert.deepEqual(update, {
      alert: { title: 'Globe', body: 'An agent has an update' },
      'mutable-content': 1,
    });

    // It holds after a sleep, and a computer that connects hears of it.
    await relay.evict(phone.account);
    const again = await computer.get('/v1/device?serves=1');
    assert.ok('next' in again);
    await again.next('list');
    assert.deepEqual((await again.next('alerts')).phones, [shown({ ...wanted, level: 'all' }, phone)]);

    assert.equal(await asks(phoneSocket, { type: 'alerts', id: 1, level: 'off' }), 'done');
    assert.deepEqual((await again.until('alerts')).phones, []);
    assert.equal(await asks(again, alert(phone)), 'done');
    assert.equal(got(wanted.token).length, 2);
  });

  test('a phone that is removed gets nothing more', async () => {
    const { phone, phoneSocket, computer, computerSocket } = await household(relay, person());
    const wanted = wish('all');
    await asks(phoneSocket, wanted);
    await computer.append(computerSocket, { remove: [phone.keys.id] });
    assert.deepEqual((await computerSocket.until('alerts')).phones, []);
    assert.equal(await asks(computerSocket, alert(phone)), 'done');
    assert.deepEqual(got(wanted.token), []);
  });

  test('an address that Apple calls dead is forgotten, and other trouble is said', async () => {
    const { phone, phoneSocket, computerSocket } = await household(relay, person());
    for (const [status, reason] of [
      [410, 'Unregistered'],
      [400, 'BadDeviceToken'],
    ] as const) {
      const wanted = wish('needed');
      relay.providers.answers.set(wanted.token, { status, reason });
      await asks(phoneSocket, wanted);
      assert.equal((await computerSocket.until('alerts')).phones.length, 1);
      computerSocket.send(alert(phone));
      assert.deepEqual((await computerSocket.next('alerts')).phones, []);
      await computerSocket.next('done');
    }
    const wanted = wish('needed');
    relay.providers.answers.set(wanted.token, { status: 503, reason: 'Shutdown' });
    await asks(phoneSocket, wanted);
    assert.equal(await asks(computerSocket, alert(phone)), 'failed');
    relay.providers.answers.delete(wanted.token);
    assert.equal(await asks(computerSocket, alert(phone)), 'done');
    assert.equal(got(wanted.token).length, 1);
  });

  test('whoever sends the wrong thing is refused', async () => {
    const { phone, phoneSocket, computerSocket } = await household(relay, person());
    for (const wrong of [
      { level: 'some' },
      { token: 'zz'.repeat(32) },
      { token: '../../other' },
      { token: hex(200) },
      { sandbox: 'no' },
      { key: b64(31) },
      { sig: null },
    ]) {
      assert.equal(await asks(phoneSocket, wish('all', wrong)), 'invalid', JSON.stringify(wrong));
    }
    const [one] = alert(phone).to;
    for (const wrong of [
      { needed: 1 },
      { to: 'all' },
      { to: [null] },
      { to: [one, one] },
      { to: [{ ...one, sealed: 'x'.repeat(3601) }] },
      { to: [{ ...one, sealed: '"}' }] },
      { to: Array.from({ length: 33 }, (_, n) => ({ id: `${n}`, sealed: 'x' })) },
    ]) {
      const sent = { ...alert(phone), ...wrong };
      assert.equal(await asks(computerSocket, sent), 'invalid', JSON.stringify(wrong).slice(0, 80));
    }
    assert.equal(await asks(phoneSocket, alert(phone)), 'invalid');
    assert.equal(await asks(computerSocket, wish('all')), 'invalid');
  });

  test('200 alerts go out in an hour', async () => {
    const { phone, phoneSocket, computerSocket } = await household(relay, person());
    const wanted = wish('needed');
    await asks(phoneSocket, wanted);
    // Those that nobody wants don't count.
    for (let n = 0; n < 5; n++) await asks(computerSocket, alert(phone, false));
    for (let n = 0; n < 200; n++) {
      assert.equal(await asks(computerSocket, alert(phone)), 'done', `${n}`);
    }
    assert.equal(await asks(computerSocket, alert(phone)), 'limit');
    assert.equal(got(wanted.token).length, 200);
  });

  test('without a key for Apple the relay says so', async () => {
    const without = await startRelay({ APNS_KEY: '' });
    try {
      const { phone, phoneSocket, computerSocket } = await household(without, person());
      assert.equal(await asks(phoneSocket, wish('all')), 'not_offered');
      assert.equal(await asks(computerSocket, alert(phone)), 'not_offered');
      assert.equal(await asks(phoneSocket, { type: 'alerts', id: 1, level: 'off' }), 'done');
    } finally {
      await without.stop();
    }
  });
});
