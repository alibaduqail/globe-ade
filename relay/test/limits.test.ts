// Every limit: connections, streams, the day's use and each address's rate.

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, describe, test } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import {
  Device,
  Socket,
  accepted,
  connect,
  household,
  join,
  refused,
  signIn,
  startRelay,
  type Json,
  type Relay,
} from './support.ts';

const DAY_BYTES = 600_000;
const DAY_MESSAGES = 700;

let relay: Relay;
before(async () => {
  relay = await startRelay({
    DAY_BYTES: String(DAY_BYTES),
    DAY_MESSAGES: String(DAY_MESSAGES),
  });
});
after(() => relay?.stop());

let people = 200;
const person = () => ({ id: ++people });

async function stream(from: Device, to: Device, control: Socket) {
  const opener = await accepted(from.get(`/v1/open/${to.keys.id}`));
  const asked = await control.until('stream');
  const accepter = await accepted(to.get(`/v1/accept/${asked.stream}`));
  assert.equal(await opener.take(), 'open');
  return { opener, accepter };
}

/** Sends one piece at a time until the relay ends the stream: how many passed. */
async function until_closed(from: Socket, to: Socket, size: number): Promise<number> {
  for (let passed = 0; ; passed++) {
    from.send(new Uint8Array(size));
    const piece = await to.take().catch(() => null);
    if (piece === null) return passed;
  }
}

/**
 * What `household` sends before a stream: the first device's entry, then the
 * other's join, its answer, its reveal, the next round's join and its entry.
 */
const SETUP = 6;

/**
 * The local rate limiter counts in whole minutes of the clock. A count that
 * crossed into the next minute starts again, once, from another address.
 */
async function inOneMinute(count: (attempt: number) => Promise<void>) {
  const minute = () => Math.floor(Date.now() / 60_000);
  for (let attempt = 0; ; attempt++) {
    const started = minute();
    try {
      return await count(attempt);
    } catch (error) {
      if (attempt > 0 || minute() === started) throw error;
    }
  }
}

describe('limits', { concurrency: true }, () => {
  test('3 devices join at once', async () => {
    const me = person();
    const sockets = [];
    for (let n = 0; n < 3; n++) sockets.push(await accepted(join(relay, await signIn(relay, me))));
    const held = await signIn(relay, me);
    const refusal = await refused(join(relay, held));
    assert.deepEqual([refusal.status, refusal.code], [429, 'too_many']);
    await sockets[0]!.close();
    await accepted(join(relay, held));
  });

  test('8 streams to one device', async () => {
    const { phone, computer, computerSocket } = await household(relay, person());
    const open = [];
    for (let n = 0; n < 8; n++) open.push(await stream(phone, computer, computerSocket));
    const refusal = await refused(phone.get(`/v1/open/${computer.keys.id}`));
    assert.deepEqual([refusal.status, refusal.code], [429, 'too_many']);
    await open[0]!.opener.close();
    await open[0]!.accepter.closed;
    await stream(phone, computer, computerSocket);
  });

  test("the day's messages are counted across sleep, and across closed streams", async () => {
    const home = await household(relay, person(), true);
    const { phone, phoneSocket, computer, computerSocket, server } = home;
    // The server's join sent as much as the computer's did.
    const setup = SETUP + 5;
    const send = async (one: { opener: Socket; accepter: Socket }, count: number) => {
      for (let n = 0; n < count; n++) one.opener.send(new Uint8Array(1));
      for (let n = 0; n < count; n++) await one.accepter.take();
    };
    // Past the point where a connection writes down what it has used.
    const first = await stream(phone, computer, computerSocket);
    await send(first, 550);
    await relay.evict(phone.account);
    await send(first, 50);
    await first.opener.close();
    await first.accepter.closed;
    await relay.evict(phone.account);

    const second = await stream(phone, computer, computerSocket);
    await send(second, 40);
    await relay.evict(phone.account);
    assert.equal(await until_closed(second.opener, second.accepter, 1), DAY_MESSAGES - setup - 640);
    assert.equal((await second.opener.closed).code, 4429);
    assert.equal((await second.accepter.closed).code, 4429);
    const refusal = await refused(phone.get(`/v1/open/${computer.keys.id}`));
    assert.deepEqual([refusal.status, refusal.code], [429, 'too_many']);

    // Anything else now ends the connection, a removal that fails too.
    phoneSocket.send({ type: 'refuse', join: 1 });
    assert.equal((await phoneSocket.closed).code, 4429);
    const bad = await phone.online();
    bad.send({ type: 'append', id: 1, entry: { body: '{"remove":["x"]}', sig: 'x' } });
    assert.equal((await bad.closed).code, 4429);
    // An approval saved before the limit does not hold up the removal behind it.
    const newcomer = new Device(relay, 'phone');
    const again = await phone.online();
    await phone.append(again, { add: newcomer.listed });
    await phone.append(again, { remove: [server.keys.id, newcomer.keys.id] }, 2);
    again.send({ type: 'delete_account', id: 3 });
    assert.deepEqual(await again.until('done'), { type: 'done', id: 3 });
    assert.equal((await computerSocket.closed).code, 4401);
  });

  test("the day's bytes are counted across sleep", async () => {
    const { phone, computer, computerSocket } = await household(relay, person());
    const one = await stream(phone, computer, computerSocket);
    for (let n = 0; n < 5; n++) one.opener.send(new Uint8Array(60_000));
    for (let n = 0; n < 5; n++) await one.accepter.take();
    await relay.evict(phone.account);
    const passed = 5 + (await until_closed(one.opener, one.accepter, 60_000));
    assert.equal(passed, Math.floor(DAY_BYTES / 60_000) - 1);
    assert.equal((await one.opener.closed).code, 4429);
  });

  test('30 sign-in pages and 120 connections a minute for each address', async () => {
    const ask = async (path: string, address: string) =>
      (await fetch(`${relay.origin}${path}`, { headers: { 'cf-connecting-ip': address } })).status;
    for (const [path, most, under] of [
      ['/sign-in', 30, 400],
      ['/v1/nothing', 120, 404],
    ] as const) {
      await inOneMinute(async (attempt) => {
        const address = `192.0.${attempt}.${most}`;
        for (let n = 0; n < most; n++) assert.equal(await ask(path, address), under, `${path} ${n}`);
        assert.equal(await ask(path, address), 429, path);
        assert.equal(await ask(path, '192.0.2.200'), under, 'another address is free');
      });
    }
    // All of an IPv6 /64 is one address.
    await inOneMinute(async (attempt) => {
      const net = `2001:db8:${attempt + 1}`;
      for (let n = 0; n < 30; n++) await ask('/sign-in', `${net}:2::${n + 1}`);
      assert.equal(await ask('/sign-in', `${net}:2:ffff::1`), 429);
      assert.equal(await ask('/sign-in', `${net}:3::1`), 400);
      // And a /48 is one that may do four times as much.
      for (let n = 0; n < 89; n++) await ask('/sign-in', `${net}:${10 + (n % 9)}::1`);
      assert.equal(await ask('/sign-in', `${net}:4::1`), 429);
      assert.equal(await ask('/sign-in', `2001:db9:${attempt + 1}:4::1`), 400);
    });
  });

  test('one address cannot open more sockets than that either', async () => {
    await inOneMinute(async (attempt) => {
      const address = `198.51.${100 + attempt}.9`;
      for (let n = 0; n < 120; n++) await connect(relay, '/v1/other', '', address);
      const refusal = await refused(connect(relay, '/v1/join', 'Ticket x', address));
      assert.deepEqual([refusal.status, refusal.code], [429, 'too_many']);
    });
  });
});

test('a device that stops pinging counts as gone', async () => {
  const quick = await startRelay({ GONE_SECONDS: '4' });
  try {
    const { phone, phoneSocket, computer, computerSocket } = await household(quick, { id: 1 });
    await sleep(2500);
    computerSocket.send('ping');
    assert.equal(await computerSocket.take(), 'pong');
    await sleep(2500);
    // The phone has been silent for 5 s, the computer for 2.5 s.
    const stillThere = await accepted(phone.get(`/v1/open/${computer.keys.id}`));
    assert.equal((await phoneSocket.closed).code, 4408);
    await stillThere.close();
    await sleep(4200);
    const refusal = await refused(phone.get(`/v1/open/${computer.keys.id}`));
    assert.equal(refusal.code, 'offline');
    assert.equal((await computerSocket.closed).code, 4408);
  } finally {
    await quick.stop();
  }
});

test('the relay and the app use the same cryptography', () => {
  const versions = (path: string) => {
    const { dependencies } = JSON.parse(
      readFileSync(new URL(path, import.meta.url), 'utf8'),
    ) as Json;
    return [dependencies['@noble/curves'], dependencies['@noble/hashes']];
  };
  assert.deepEqual(versions('../package.json'), versions('../../mobile/package.json'));
});
