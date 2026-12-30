// What devices see of the relay: joining, the list, streams, and what ends them.

import assert from 'node:assert/strict';
import { createHash, randomBytes } from 'node:crypto';
import { after, before, describe, test } from 'node:test';
import { createApprover, createJoiner } from '../../mobile/src/connect/join.ts';
import { mergeList } from '../../mobile/src/connect/list.ts';
import { deviceAuthorization } from '../../mobile/src/connect/relay-auth.ts';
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

let relay: Relay;
before(async () => (relay = await startRelay()));
after(() => relay.stop());

let people = 0;
const person = () => ({ id: ++people });
const random = (length: number) => new Uint8Array(randomBytes(length));
const sha = (bytes: Buffer) => createHash('sha256').update(bytes).digest('hex');

/** A stream from `from` to `to`, whose control socket is `control`. */
async function stream(from: Device, to: Device, control: Socket) {
  const opener = await accepted(from.get(`/v1/open/${to.keys.id}`));
  const asked = await control.until('stream');
  assert.equal(asked.from, from.keys.id);
  const accepter = await accepted(to.get(`/v1/accept/${asked.stream}`));
  assert.equal(await opener.take(), 'open');
  return { opener, accepter, id: asked.stream as string };
}

const closedWith = async (socket: Socket) => (await socket.closed).code;

/** Sends `bytes` in pieces and reads them at the other end. */
async function carry(from: Socket, to: Socket, bytes: Buffer) {
  for (let at = 0; at < bytes.length; at += 65_535) from.send(bytes.subarray(at, at + 65_535));
  const pieces: Buffer[] = [];
  for (let got = 0; got < bytes.length; got += pieces.at(-1)!.length) {
    pieces.push((await to.take()) as Buffer);
  }
  assert.equal(sha(Buffer.concat(pieces)), sha(bytes));
}

describe('the relay', { concurrency: true }, () => {
  test('a computer first, then a phone that joins, then a server', async () => {
    const me = person();
    const computer = new Device(relay, 'computer');
    const hello = await computer.first(me);
    assert.equal(hello.who, `person-${me.id}`);
    assert.match(hello.account, /^[\w-]{43}$/);
    const computerSocket = await computer.online();

    const phone = new Device(relay, 'phone');
    await phone.joins(me, computer, computerSocket);
    const phoneSocket = await accepted(phone.get('/v1/device?serves=0'));
    const listed = await phoneSocket.next('list');
    assert.deepEqual(listed.online, [computer.keys.id]);
    assert.deepEqual(listed.entries, computer.entries);

    const server = new Device(relay, 'server');
    await server.joins(me, phone, phoneSocket);
    // The computer hears of it, and checks it like any other entry.
    computer.take([(await computerSocket.until('entry')).entry]);
    const serverSocket = await server.online();
    assert.deepEqual((await phoneSocket.until('online')).online.sort(), [
      computer.keys.id,
      server.keys.id,
    ].sort());
    assert.deepEqual(server.list.hashes, computer.list.hashes);
    assert.deepEqual(
      server.list.devices.map((d) => d.kind),
      ['computer', 'phone', 'server'],
    );

    const one = await stream(phone, server, serverSocket);
    await carry(one.opener, one.accepter, Buffer.from('hello'));
  });

  test('two devices that append at once', async () => {
    const home = await household(relay, person(), true);
    const { phone, phoneSocket, computer, computerSocket, server } = home;
    const extra = new Device(relay, 'server', 'Test server 2');
    await extra.joins(home.person, phone, phoneSocket);
    computer.take([(await computerSocket.until('entry')).entry]);

    const byPhone = phone.sign({ remove: [server.keys.id] });
    const byComputer = computer.sign({ remove: [extra.keys.id] });
    phoneSocket.send({ type: 'append', id: 1, entry: byPhone });
    computerSocket.send({ type: 'append', id: 2, entry: byComputer });
    const answer = async (socket: Socket) => {
      for (;;) {
        const message = (await socket.take()) as Json;
        if (message.type === 'done' || message.type === 'error') return message;
        if (message.type === 'entry') {
          (socket === phoneSocket ? phone : computer).take([message.entry]);
        }
      }
    };
    const [first, second] = await Promise.all([answer(phoneSocket), answer(computerSocket)]);
    assert.deepEqual([first.type, second.type].sort(), ['done', 'error']);
    assert.equal((first.type === 'error' ? first : second).code, 'conflict');

    // The loser takes the winner's entry and signs anew.
    const [loser, socket, gone, won] =
      first.type === 'error'
        ? [phone, phoneSocket, server, byComputer]
        : [computer, computerSocket, extra, byPhone];
    while (!loser.entries.some((e) => e.body === won.body)) {
      loser.take([(await socket.until('entry')).entry]);
    }
    await loser.append(socket, { remove: [gone.keys.id] }, 3);
    assert.equal(loser.list.devices.length, 2);
  });

  test('a server can open nothing and approve nothing', async () => {
    const me = person();
    const { phone, phoneSocket, computer, server } = await household(relay, me, true);
    const socket = await server.online();
    for (const to of [phone, computer]) {
      const refusal = await refused(server.get(`/v1/open/${to.keys.id}`));
      assert.deepEqual([refusal.status, refusal.code], [403, 'not_allowed']);
    }
    const asking = await new Device(relay, 'computer').ask(me);
    const request = await phoneSocket.until('join');
    const unasked = (await socket.settle()) as Json[];
    assert.ok(!unasked.some((m) => m.type === 'join'), 'servers are not asked');

    for (const message of [
      { type: 'answer', join: request.join, round: 1, nonce: 'x', first: 'x' },
      { type: 'refuse', join: request.join },
      { type: 'delete_account', id: 4 },
    ]) {
      socket.send(message);
      assert.equal((await socket.until('error')).code, 'not_allowed', message.type);
    }
    for (const change of [{ add: server.listed }, { remove: [phone.keys.id] }]) {
      socket.send({ type: 'append', id: 5, entry: server.sign(change) });
      assert.match((await socket.until('error')).code, /server_signer|used_key/);
    }
    assert.deepEqual(await asking.socket.settle(), [], 'the request is untouched');

    // It may leave, and then it is cut off.
    socket.send({ type: 'append', id: 6, entry: server.sign({ remove: [server.keys.id] }) });
    await socket.until('done');
    assert.equal(await closedWith(socket), 4401);
  });

  test('a stream carries 5 MB each way, unchanged', async () => {
    const { phone, computer, computerSocket } = await household(relay, person());
    const { opener, accepter } = await stream(phone, computer, computerSocket);
    await Promise.all([
      carry(opener, accepter, randomBytes(5 * 1024 * 1024)),
      carry(accepter, opener, randomBytes(5 * 1024 * 1024)),
    ]);
  });

  test('when one end closes, the other closes with the same code', async () => {
    const { phone, computer, computerSocket } = await household(relay, person());
    const one = await stream(phone, computer, computerSocket);
    one.opener.ws.close(4000, 'done with it');
    assert.deepEqual(await one.accepter.closed, { code: 4000, reason: 'done with it' });
    const two = await stream(phone, computer, computerSocket);
    two.accepter.ws.close(1000);
    assert.equal(await closedWith(two.opener), 1000);
    // A lost connection has no code that can be sent on.
    const three = await stream(phone, computer, computerSocket);
    three.opener.ws.terminate();
    assert.equal(await closedWith(three.accepter), 1001);
  });

  test('a stream takes binary messages of at most 65535 bytes', async () => {
    const { phone, computer, computerSocket } = await household(relay, person());
    const long = await stream(phone, computer, computerSocket);
    long.opener.send(new Uint8Array(65_536));
    assert.equal(await closedWith(long.opener), 1009);
    assert.equal(await closedWith(long.accepter), 1009);
    const text = await stream(phone, computer, computerSocket);
    text.accepter.send('words');
    assert.equal(await closedWith(text.accepter), 1003);
    assert.equal(await closedWith(text.opener), 1003);
  });

  test('a stream that is not waiting cannot be taken', async () => {
    const home = await household(relay, person(), true);
    const { phone, computer, computerSocket, server } = home;
    const opener = await accepted(phone.get(`/v1/open/${computer.keys.id}`));
    const { stream: id } = await computerSocket.until('stream');
    // Not by another device of the account.
    for (const other of [server, phone]) {
      assert.equal((await refused(other.get(`/v1/accept/${id}`))).code, 'offline');
    }
    const accepter = await accepted(computer.get(`/v1/accept/${id}`));
    assert.equal(await opener.take(), 'open');
    assert.equal((await refused(computer.get(`/v1/accept/${id}`))).code, 'offline', 'twice');
    accepter.send(new Uint8Array(1));
    await opener.take();

    // Nothing is held for an end that has not come.
    const early = await accepted(phone.get(`/v1/open/${computer.keys.id}`));
    const second = await computerSocket.until('stream');
    early.send(new Uint8Array(1));
    assert.equal(await closedWith(early), 1002);
    assert.equal((await refused(computer.get(`/v1/accept/${second.stream}`))).code, 'offline');
  });

  test('a stream that nobody accepts ends after 10 seconds', async () => {
    const { phone, computer, computerSocket } = await household(relay, person());
    const started = Date.now();
    const opener = await accepted(phone.get(`/v1/open/${computer.keys.id}`));
    const { stream: id } = await computerSocket.until('stream');
    assert.equal(await closedWith(opener), 4404);
    assert.ok(Date.now() - started >= 9_000);
    assert.equal((await refused(computer.get(`/v1/accept/${id}`))).code, 'offline');
  });

  test('only a device that serves and is connected can be opened', async () => {
    const { phone, phoneSocket, computer, computerSocket } = await household(relay, person());
    const offline = async (from: Device, to: string) => {
      const refusal = await refused(from.get(`/v1/open/${to}`));
      assert.deepEqual([refusal.status, refusal.code], [404, 'offline']);
    };
    await offline(computer, phone.keys.id);
    await offline(phone, new Device(relay, 'computer').keys.id);
    await computerSocket.close();
    assert.deepEqual((await phoneSocket.until('online')).online, []);
    await offline(phone, computer.keys.id);
  });

  test('a removal cuts the device off', async () => {
    const home = await household(relay, person(), true);
    const { phone, phoneSocket, computer, computerSocket, server } = home;
    const serverSocket = await server.online();
    const toComputer = await stream(phone, computer, computerSocket);
    const fromComputer = await stream(computer, server, serverSocket);
    const untouched = await stream(phone, server, serverSocket);

    await phone.append(phoneSocket, { remove: [computer.keys.id] });
    for (const socket of [
      computerSocket,
      toComputer.opener,
      toComputer.accepter,
      fromComputer.opener,
      fromComputer.accepter,
    ]) {
      assert.equal(await closedWith(socket), 4401);
    }
    await carry(untouched.opener, untouched.accepter, Buffer.from('still here'));
    for (const path of ['/v1/device?serves=1', `/v1/open/${server.keys.id}`]) {
      assert.equal((await refused(computer.get(path))).code, 'not_listed');
    }
    // It was told before it went.
    assert.deepEqual((await serverSocket.until('entry')).entry, phone.entries.at(-1));
  });

  test('a newer connection replaces the older', async () => {
    const { phone, phoneSocket, computer, computerSocket } = await household(relay, person());
    const newer = await computer.online();
    assert.equal(await closedWith(computerSocket), 4409);
    assert.deepEqual(await phoneSocket.settle(), [], 'the computer never seemed to go');
    await stream(phone, computer, newer);
  });

  test('a signature is for one request on one relay', async () => {
    const { phone, computer } = await household(relay, person());
    const other = await household(relay, person());
    const path = '/v1/device?serves=0';
    const stranger = new Device(relay, 'phone');
    stranger.account = phone.account;
    const from = (authorization: string, to = path) => connect(relay, to, authorization);
    const request = { path, account: phone.account, at: Date.now() };
    const broken = (header: string) => {
      const at = header.length - 20;
      return header.slice(0, at) + (header[at] === 'A' ? 'B' : 'A') + header.slice(at + 1);
    };
    for (const [name, result] of [
      ['another path', from(phone.authorization(path), '/v1/device?serves=1')],
      [
        'another relay',
        from(deviceAuthorization({ ...request, host: 'other.example', device: phone.keys })),
      ],
      // A letter in the middle of the signature, so that it spells other bytes.
      ['a broken signature', from(broken(phone.authorization(path)))],
      ['a stranger', stranger.get(path)],
      ['another account', from(phone.authorization(path).replace(phone.account, other.phone.account))],
      ['no signature', from(`Globe ${phone.account}.${phone.keys.id}`)],
      ['nothing', from('')],
      ['a ticket', from(`Ticket ${phone.keys.id}`)],
    ] as const) {
      const refusal = await refused(result);
      assert.deepEqual([refusal.status, refusal.code], [401, 'not_listed'], name);
    }
    assert.equal((await refused(from(phone.authorization(path), '/v1/other'))).status, 404);
    assert.equal((await refused(from('', `/v1/open/short`))).status, 404);

    // An app that cannot read a refusal from a WebSocket can ask without one.
    const plain = async (authorization: string) => {
      const response = await fetch(`${relay.origin}${path}`, { headers: { authorization } });
      return [response.status, ((await response.json()) as Json).code];
    };
    assert.deepEqual(await plain(computer.authorization(path)), [426, 'upgrade_required']);
    assert.deepEqual(await plain(stranger.authorization(path)), [401, 'not_listed']);
  });

  test('a wrong clock is said, with the time', async () => {
    const { phone } = await household(relay, person());
    for (const off of [-11 * 60_000, 11 * 60_000]) {
      const refusal = await refused(phone.get('/v1/device?serves=0', Date.now() + off));
      assert.deepEqual([refusal.status, refusal.code], [401, 'clock']);
      assert.ok(Math.abs(refusal.now! - Date.now()) < 5_000);
    }
    await accepted(phone.get('/v1/device?serves=0', Date.now() - 9 * 60_000));
  });

  test('one removal of two devices ends the connections of both', async () => {
    const { phone, phoneSocket, computer, computerSocket, server } = await household(
      relay,
      person(),
      true,
    );
    const serverSocket = await server.online();
    await phone.append(phoneSocket, { remove: [computer.keys.id, server.keys.id] });
    assert.equal(await closedWith(computerSocket), 4401);
    assert.equal(await closedWith(serverSocket), 4401);
    assert.equal(phone.list.devices.length, 1);
  });

  test('a refusal ends the request and its ticket, and leaving ends the request', async () => {
    const me = person();
    const { phoneSocket, computerSocket } = await household(relay, me);
    const ticket = await signIn(relay, me);
    const waiting = await accepted(join(relay, ticket));
    const first = await accepted(join(relay, ticket));
    first.send(createJoiner(new Device(relay, 'computer').listed, random).start()[0]!);
    const request = await phoneSocket.until('join');
    await computerSocket.until('join');
    phoneSocket.send({ type: 'refuse', join: request.join });
    await first.until('refused');
    assert.equal(await closedWith(first), 1000);
    assert.equal(await closedWith(waiting), 4409, 'replaced by the newer connection');
    assert.equal((await computerSocket.until('join_ended')).join, request.join);
    assert.equal((await refused(join(relay, ticket))).code, 'not_signed_in');

    const second = await new Device(relay, 'server').ask(me);
    const again = await computerSocket.until('join');
    await second.socket.close();
    assert.equal((await computerSocket.until('join_ended')).join, again.join);
  });

  test('20 requests to join in an hour, however many rounds each takes', async () => {
    const me = person();
    const { phoneSocket } = await household(relay, me);
    let ticket = await signIn(relay, me);
    // The computer of the household was the first of them.
    for (let n = 2; n <= 21; n++) {
      if (n > 2 && (n - 2) % 5 === 0) ticket = await signIn(relay, me);
      const socket = await accepted(join(relay, ticket));
      await socket.next('hello');
      const { listed } = new Device(relay, 'computer');
      const ask = (round: number) =>
        socket.send({ type: 'join', round, device: listed, commit: 'A'.repeat(43) });
      ask(1);
      if (n === 21) {
        assert.equal((await socket.next('error')).code, 'too_many');
        assert.equal(await closedWith(socket), 4429);
        break;
      }
      ask(2);
      assert.equal((await phoneSocket.until('join')).round, 1);
      assert.equal((await phoneSocket.until('join')).round, 2);
      await socket.close();
    }
    const heard = (await phoneSocket.settle()) as Json[];
    assert.ok(heard.every((one) => one.type === 'join_ended'), 'the last one reached nobody');
  });

  test('one sign-in has one connection and five requests until starting again', async () => {
    const me = person();
    const { phoneSocket } = await household(relay, me);
    const ticket = await signIn(relay, me);
    const { listed } = new Device(relay, 'computer');
    const ask = (socket: Socket) =>
      socket.send({ type: 'join', round: 1, device: listed, commit: 'A'.repeat(43) });

    let socket = await accepted(join(relay, ticket));
    for (let n = 0; n < 5; n++) {
      await socket.next('hello');
      ask(socket);
      const request = await phoneSocket.until('join');
      const old = socket;
      socket = await accepted(join(relay, ticket));
      assert.equal(await closedWith(old), 4409);
      assert.equal((await phoneSocket.until('join_ended')).join, request.join);
    }

    await socket.next('hello');
    ask(socket);
    assert.equal((await socket.next('error')).code, 'too_many');
    assert.equal(await closedWith(socket), 4429);

    const other = await new Device(relay, 'server').ask(me);
    await phoneSocket.until('join');
    socket = await accepted(join(relay, ticket));
    await socket.next('hello');
    socket.send({ type: 'start_again', id: 9 });
    assert.equal((await socket.next('done')).id, 9);
    await other.socket.until('gone');
    // The same sign-in can ask again immediately after the reset.
    ask(socket);
    socket.send({ type: 'start_again', id: 10 });
    assert.equal((await socket.next('done')).id, 10);
  });

  test('a device that connects late hears who is waiting', async () => {
    const me = person();
    const computer = new Device(relay, 'computer');
    await computer.first(me);
    const asking = await new Device(relay, 'phone').ask(me);
    assert.deepEqual(await asking.socket.settle(), []);
    const socket = await computer.online();
    const request = await socket.next('join');
    assert.equal(request.round, 1);
    assert.equal(request.device.name, 'Test phone');
  });

  test('an answer and a reveal go only where they belong', async () => {
    const me = person();
    const { phone, phoneSocket, computer, computerSocket } = await household(relay, me);
    const asking = await new Device(relay, 'server').ask(me);
    const request = await phoneSocket.until('join');
    await computerSocket.until('join');
    const approver = (device: Device) => {
      const side = createApprover({ id: device.keys.id, first: device.list.hashes[0]! }, random);
      side.receive(request);
      return side.open(request.join)!;
    };
    computer.take(phone.entries.slice(computer.entries.length));
    phoneSocket.send(approver(phone));
    const answer = await asking.socket.next('answer');
    assert.equal(answer.by, phone.keys.id);
    computerSocket.send(approver(computer));
    await computerSocket.settle();
    assert.deepEqual(await asking.socket.settle(), [], 'one answer for a round');

    const [reveal, next] = asking.joiner.receive(answer);
    asking.socket.send(reveal!);
    assert.equal((await phoneSocket.until('reveal')).join, request.join);
    const elsewhere = (await computerSocket.settle()) as Json[];
    assert.ok(!elsewhere.some((m) => m.type === 'reveal'));
    asking.socket.send(next!);
    assert.equal((await computerSocket.until('join')).round, 2);

    // One connection is one device, and its rounds only go up.
    const changed = { ...next, round: 3, device: { ...(next as Json).device, name: 'Other' } };
    for (const message of [changed, next!, { ...next, round: 21 }]) {
      asking.socket.send(message as Json);
      assert.equal((await asking.socket.next('error')).code, 'invalid');
    }
    const reused = createJoiner(phone.listed, random).start()[0]!;
    const thief = await accepted(join(relay, await signIn(relay, me)));
    await thief.next('hello');
    thief.send(reused);
    assert.equal((await thief.next('error')).code, 'used_key');
  });

  test('a joining device cannot write a list that has begun', async () => {
    const me = person();
    const { phone, computer } = await household(relay, me);
    const late = new Device(relay, 'computer');
    const socket = await accepted(join(relay, await signIn(relay, me)));
    const hello = await socket.next('hello');
    assert.equal(hello.entries.length, phone.entries.length);
    socket.send({ type: 'append', id: 1, entry: late.sign({ add: late.listed }) });
    assert.equal((await socket.next('error')).code, 'conflict');
    // Nor one that a listed device really signed, and that would follow the list.
    socket.send({ type: 'append', id: 1, entry: phone.sign({ remove: [computer.keys.id] }) });
    assert.equal((await socket.next('error')).code, 'conflict');
    for (const type of ['delete_account', 'refuse', 'answer']) {
      socket.send({ type, id: 2, join: 1 });
      assert.equal((await socket.next('error')).code, 'invalid', type);
    }
  });

  test('a list cannot begin with a server', async () => {
    const socket = await accepted(join(relay, await signIn(relay, person())));
    await socket.next('hello');
    const server = new Device(relay, 'server');
    socket.send({ type: 'append', id: 1, entry: server.sign({ add: server.listed }) });
    assert.equal((await socket.next('error')).code, 'first_entry');
  });

  test('starting again cuts the old devices off', async () => {
    const me = person();
    const { phone, phoneSocket, computer, computerSocket } = await household(relay, me);
    const { opener } = await stream(phone, computer, computerSocket);
    const fresh = new Device(relay, 'phone', 'Test phone 2');
    const socket = await accepted(join(relay, await signIn(relay, me)));
    fresh.account = (await socket.next('hello')).account;
    assert.equal(fresh.account, phone.account);

    socket.send({ type: 'start_again', id: 9 });
    assert.deepEqual(await socket.next('done'), { type: 'done', id: 9 });
    for (const old of [phoneSocket, computerSocket]) {
      await old.until('gone');
      assert.equal(await closedWith(old), 4401);
    }
    assert.equal(await closedWith(opener), 4401);
    await fresh.append(socket, { add: fresh.listed });

    assert.equal((await refused(phone.get('/v1/device?serves=0'))).code, 'not_listed');
    const merged = mergeList(phone.list, fresh.entries);
    assert.equal(!merged.ok && merged.problem, 'other_list');
  });

  test('deleting the account leaves nothing', async () => {
    const me = person();
    const { phone, phoneSocket, computer, computerSocket } = await household(relay, me);
    const asking = await new Device(relay, 'server').ask(me);
    phoneSocket.send({ type: 'delete_account', id: 3 });
    assert.deepEqual(await phoneSocket.until('done'), { type: 'done', id: 3 });
    await asking.socket.until('gone');
    await computerSocket.until('gone');
    for (const socket of [phoneSocket, computerSocket, asking.socket]) {
      assert.equal(await closedWith(socket), 4401);
    }
    for (const device of [phone, computer]) {
      assert.equal((await refused(device.get('/v1/device?serves=1'))).code, 'not_listed');
    }
    const back = await accepted(join(relay, await signIn(relay, me)));
    assert.deepEqual((await back.next('hello')).entries, []);
  });

  test('a connection stays open and answers ping while its account sleeps', async () => {
    const me = person();
    const { phone, phoneSocket, computer, computerSocket } = await household(relay, me);
    const { opener, accepter } = await stream(phone, computer, computerSocket);
    await carry(opener, accepter, randomBytes(200_000));

    await relay.evict(phone.account);
    await carry(opener, accepter, randomBytes(200_000));
    await carry(accepter, opener, randomBytes(200_000));
    await relay.evict(phone.account);
    assert.deepEqual(await phoneSocket.settle(), []);

    // A join that the account slept through, twice.
    const asking = await new Device(relay, 'server').ask(me);
    const request = await phoneSocket.until('join');
    await relay.evict(phone.account);
    const side = createApprover({ id: phone.keys.id, first: phone.list.hashes[0]! }, random);
    side.receive(request);
    phoneSocket.send(side.open(request.join)!);
    for (const message of asking.joiner.receive(await asking.socket.next('answer'))) {
      asking.socket.send(message);
    }
    side.receive(await phoneSocket.until('reveal'));
    await relay.evict(phone.account);
    const status = asking.joiner.status;
    assert.ok(status.step === 'compare');
    assert.equal(side.requests[0]!.code, status.code);
    asking.joiner.confirm(status.round);
    await phone.append(phoneSocket, { add: side.approve(request.join)! });
    asking.joiner.receive(await asking.socket.until('entries'));
    assert.equal(asking.joiner.status.step, 'joined');

    // And a stream that was waiting to be accepted.
    const waiting = await accepted(phone.get(`/v1/open/${computer.keys.id}`));
    const { stream: id } = await computerSocket.until('stream');
    await relay.evict(phone.account);
    await accepted(computer.get(`/v1/accept/${id}`));
    assert.equal(await waiting.take(), 'open');
  });

  test('messages that are not messages close the connection', async () => {
    const { phone, computer } = await household(relay, person());
    for (const [data, code] of [
      ['{', 1007],
      ['4', 1007],
      [new Uint8Array(4), 1003],
      [JSON.stringify({ type: 'append', entry: 'x'.repeat(9000) }), 1009],
    ] as const) {
      const socket = await phone.online();
      socket.send(data);
      assert.equal(await closedWith(socket), code);
    }
    const socket = await computer.online();
    socket.send({ type: 'weather', id: 2 });
    assert.deepEqual(await socket.next('error'), {
      type: 'error',
      id: 2,
      code: 'invalid',
      message: 'No such message.',
    });
  });
});
