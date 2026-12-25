// The channel: the recorded sessions of the computer's side, byte for byte, and
// then a relay and a computer that do what they should not.

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { createConnection, type SocketEvents } from '../src/connection.ts';
import { decode, encode, join } from '../src/connect/bytes.ts';
import { openChannel, type PipeEvents, type SignedList } from '../src/connect/channel.ts';
import { checkList, mergeList, type Device, type Entry } from '../src/connect/list.ts';
import { openerHandshake } from '../src/connect/noise.ts';
import type { Refusal } from '../src/link.ts';
import {
  FOLDER,
  computer,
  fixedRandom,
  list,
  member,
  phone,
  server,
  tablet,
  type Member,
} from './connect-fixtures.ts';
import { PIECE, computerEnd } from './connect-responder.ts';
import { HELLO, fakeClock, settle } from './support.ts';

const fixture = (name: string) => JSON.parse(readFileSync(new URL(name, FOLDER), 'utf8'));
const bytesOf = (text: string) => new Uint8Array(Buffer.from(text, 'base64url'));

function signed(entries: Entry[]): SignedList {
  const checked = checkList(entries);
  assert.ok(checked.ok);
  return { entries: [...entries], state: checked.state };
}

/** This phone's end, with the relay's side in the test's hands. */
function opener(
  who: Member,
  copy: SignedList,
  to: Device,
  random = fixedRandom('opener'),
  eventsToApp?: SocketEvents,
) {
  let events!: PipeEvents;
  const self = {
    sent: [] as (string | Uint8Array)[],
    texts: [] as string[],
    pipeClosed: false,
    ended: null as { refusal?: Refusal } | null,
    copy,
    receive: (data: string | Uint8Array) => events.message(data),
    fail: () => events.close(),
    socket: null as unknown as ReturnType<typeof openChannel>,
  };
  self.socket = openChannel(
    {
      list: () => copy,
      keys: who.keys,
      computer: to,
      random,
      async merge(entries) {
        const merged = mergeList(copy.state, entries);
        if (!merged.ok) return { code: merged.problem, message: '' };
        copy.state = merged.state;
        copy.entries.push(...merged.added);
        const listed = copy.state.devices.some((device) => device.id === to.id);
        return listed ? null : { code: 'gone', message: '' };
      },
    },
    (given) => {
      events = given;
      return {
        send: (data) => void self.sent.push(data),
        close: () => void (self.pipeClosed = true),
      };
    },
    {
      ...eventsToApp,
      message(text) {
        self.texts.push(text as string);
        eventsToApp?.message(text);
      },
      close(refusal) {
        self.ended = { refusal };
        eventsToApp?.close(refusal);
      },
    },
  );
  return self;
}

type Session = {
  name: string;
  opener: string;
  computer: string;
  openerEphemeral: string;
  openerList: Entry[];
  computerList: Entry[];
  prologue: string;
  handshake: Line[];
  messages: Line[];
};
type Line = { from: string; message: string; payload?: string; first?: number; rest?: string };
const recorded = fixture('channel.json') as {
  sessions: Session[];
  bad: { name: string; part: string; after: number; message: string }[];
};

const members: Record<string, Member> = { phone, computer, server, tablet };

/** This phone in a recorded session, until `take` lines of it have passed. */
async function replayed(session: Session, take = Infinity) {
  const random = () => decode(session.openerEphemeral, 32)!;
  const who = members[session.opener]!;
  const end = opener(who, signed(session.openerList), members[session.computer]!.device, random);
  end.receive('open');
  for (const line of [...session.handshake, ...session.messages].slice(0, take)) {
    if (line.from === 'computer') end.receive(bytesOf(line.message));
    await settle();
  }
  return end;
}

test('the recorded sessions come out byte for byte', () => {
  assert.ok(recorded.sessions.length >= 5);
  for (const session of recorded.sessions) {
    const noise = openerHandshake({
      prologue: join(session.prologue),
      secret: members[session.opener]!.keys.channelSecret,
      ephemeral: decode(session.openerEphemeral, 32)!,
      responder: decode(members[session.computer]!.device.channel, 32)!,
    });
    const [one, two, three] = session.handshake as [Line, Line, Line];
    assert.equal(encode(noise.first(join(one.payload!))), one.message, session.name);
    assert.deepEqual(noise.second(bytesOf(two.message)), join(two.payload!), session.name);
    assert.equal(encode(noise.third(join(three.payload!))), three.message, session.name);
    const [sealer, unsealer] = noise.split();
    for (const { from, first, rest, message } of session.messages) {
      const plain = join(new Uint8Array([first!]), bytesOf(rest!));
      if (from === 'opener') assert.equal(encode(sealer.seal(plain)), message, session.name);
      else assert.deepEqual(unsealer.open(bytesOf(message)), plain, session.name);
    }
  }
});

test('the app reads the recorded sessions, and starts them the same way', async () => {
  for (const session of recorded.sessions) {
    const end = await replayed(session);
    const start = [...session.handshake, ...session.messages].filter((l) => l.from === 'opener');
    assert.deepEqual(
      end.sent.slice(0, 3).map((message) => encode(message as Uint8Array)),
      start.slice(0, 3).map((line) => line.message),
      session.name,
    );
    const said: string[] = [];
    let partial = Buffer.alloc(0);
    for (const { from, first, rest } of session.messages) {
      if (from !== 'computer' || first === 2) continue;
      partial = Buffer.concat([partial, bytesOf(rest!)]);
      if (first === 0) continue;
      said.push(partial.toString());
      partial = Buffer.alloc(0);
    }
    const refused = 'refused' in JSON.parse(said[0]!);
    assert.deepEqual(end.texts, said.slice(1), session.name);
    assert.equal(end.ended?.refusal?.code, refused ? 'not_listed' : undefined, session.name);
    assert.equal(end.ended !== null, refused, session.name);
    // The phone that was behind has the whole list now.
    const longest = Math.max(session.openerList.length, session.computerList.length);
    if (!refused) assert.equal(end.copy.entries.length, longest, session.name);
  }
});

test('every recorded message that is wrong ends the channel', async () => {
  assert.ok(recorded.bad.length >= 4);
  const session = recorded.sessions[0]!;
  for (const { name, part, after, message } of recorded.bad) {
    const before = part === 'handshake' ? after : session.handshake.length + after;
    const end = await replayed(session, before);
    assert.equal(end.ended, null, `${name}: fine until then`);
    end.receive(bytesOf(message));
    await settle();
    assert.ok(end.ended, name);
    assert.equal(end.pipeClosed, true, name);
  }
});

/** A phone and a computer with one list, and a relay that carries every message. */
async function pair(options: {
  reports?: boolean;
  phoneList?: SignedList;
  who?: Member;
  events?: SocketEvents;
} = {}) {
  const both = list().add(phone, phone).add(computer, phone).add(server, phone);
  const end = opener(
    options.who ?? phone,
    options.phoneList ?? signed(both.entries),
    computer.device,
    undefined,
    options.events,
  );
  const heard: string[] = [];
  /** What the computer sent and the relay has not passed on. */
  const outbox: Uint8Array[] = [];
  const other = computerEnd({
    who: computer,
    list: signed(both.entries),
    random: fixedRandom('computer'),
    send: (bytes) => void outbox.push(bytes),
    text: (text) => void heard.push(text),
    reports: options.reports,
  });
  let passed = 0;
  /** Everything that waits goes its way, until nothing is left. */
  async function carry() {
    for (;;) {
      const before = passed + outbox.length;
      for (; passed < end.sent.length; passed += 1) other.receive(end.sent[passed] as Uint8Array);
      for (const bytes of outbox.splice(0)) end.receive(bytes);
      await settle();
      if (passed === end.sent.length && outbox.length === 0 && before === passed) return;
    }
  }
  end.receive('open');
  await carry();
  return { end, other, heard, outbox, carry };
}

test('slow pieces keep Globe Connect alive before a complete message arrives', async () => {
  const clock = fakeClock();
  let events!: SocketEvents;
  let id = 0;
  const connection = createConnection(
    { clock, random: () => 0, newId: () => String(++id), open: () => assert.fail('used Tailscale') },
    {
      state() {},
      hello() {},
      connected() {},
      paired() {},
      push() {},
      invalid: () => assert.fail('invalid message'),
    },
  );
  let socket!: Awaited<ReturnType<typeof pair>>['end']['socket'];
  connection.connect({
    channel(to) {
      events = to;
      return { send: (text) => socket.send(text), close: () => socket.close() };
    },
  });
  const { end, other, outbox, carry } = await pair({ events });
  socket = end.socket;
  other.say(JSON.stringify(HELLO));
  await carry();
  assert.equal(connection.state().phase, 'connected');

  other.say(JSON.stringify({ type: 'future_message', text: 'x'.repeat(PIECE * 2) }));
  assert.equal(outbox.length, 3);
  for (const bytes of outbox.splice(0)) {
    clock.advance(8_000);
    assert.equal(connection.state().phase, 'connected');
    end.receive(bytes);
  }
  clock.advance(15_000);
  assert.equal(connection.state().phase, 'waiting');
});

test('text of any length goes both ways', async () => {
  const { end, other, heard, carry } = await pair();
  for (const length of [1, PIECE - 1, PIECE, PIECE + 1, 3_000_000]) {
    // Three bytes for each character, so that pieces end in the middle of one.
    const text = '€'.repeat(Math.ceil(length / 3));
    end.socket.send(text);
    other.say(text);
    await carry();
    assert.equal(heard.pop(), text);
    assert.equal(end.texts.pop(), text);
  }
  assert.equal(end.ended, null);
});

test('a relay that changes, repeats, drops or reorders a message ends the channel', async () => {
  const attacks: [string, (messages: Uint8Array[]) => Uint8Array[]][] = [
    ['changed', ([one, two]) => [one!, two!.map((byte, at) => (at === 9 ? byte ^ 1 : byte))]],
    ['repeated', ([one, two]) => [one!, one!, two!]],
    ['dropped', ([, two]) => [two!]],
    ['reordered', ([one, two]) => [two!, one!]],
    ['cut short', ([one]) => [one!.slice(0, -1)]],
    ['empty', () => [new Uint8Array(0)]],
  ];
  for (const [name, attack] of attacks) {
    const { end, other, outbox } = await pair();
    other.say('one');
    other.say('two');
    for (const bytes of attack(outbox.splice(0))) end.receive(bytes);
    assert.ok(end.ended, name);
    assert.equal(end.ended.refusal, undefined, `${name}: it is worth another try`);
    assert.ok(!end.texts.includes('two'), name);
    assert.throws(() => end.socket.send('more'));
  }
  // The relay speaks where only the computer may.
  const { end } = await pair();
  end.receive('open');
  assert.ok(end.ended);
});

test('a relay in the place of the computer gets nothing', async () => {
  const both = list().add(phone, phone).add(computer, phone);
  const end = opener(phone, signed(both.entries), computer.device);
  const thief = member('Test computer', 'computer', 'thief');
  const other = computerEnd({
    who: { device: computer.device, keys: thief.keys },
    list: signed(both.entries),
    random: fixedRandom('thief'),
    send: (bytes) => end.receive(bytes),
  });
  end.receive('open');
  assert.throws(() => other.receive(end.sent[0] as Uint8Array));
  // It can make up an answer, and it is not one.
  end.receive(new Uint8Array(96).fill(9));
  assert.ok(end.ended);
  assert.equal(end.sent.length, 1, 'the phone did not say who it is');
});

test('a phone that is behind takes what it misses, and leaves a computer that is gone', async () => {
  const both = list().add(phone, phone).add(computer, phone);
  const old = signed(both.entries);
  both.add(server, phone);
  const news = signed(both.entries);
  const removed = signed(list().add(phone, phone).add(computer, phone).entries);

  const run = async (mine: SignedList, theirs: SignedList) => {
    const end = opener(phone, mine, computer.device);
    const queue: Uint8Array[] = [];
    const other = computerEnd({
      who: computer,
      list: theirs,
      random: fixedRandom('computer'),
      send: (bytes) => void queue.push(bytes),
    });
    end.receive('open');
    for (let at = 0; at < end.sent.length || queue.length > 0; ) {
      if (at < end.sent.length) other.receive(end.sent[at++] as Uint8Array);
      for (const bytes of queue.splice(0)) end.receive(bytes);
      await settle();
    }
    return { end, other };
  };

  const behind = await run(old, news);
  assert.equal(behind.end.ended, null);
  assert.equal(behind.end.copy.state.devices.length, 3);

  // The computer's own copy says that it was removed.
  const without = list().add(phone, phone).add(computer, phone).remove(computer, phone);
  const gone = await run(removed, signed(without.entries));
  assert.equal(gone.end.ended?.refusal?.code, 'gone');
});

test('lists that differ end the channel, and so does a computer that refuses', async () => {
  const mine = list().add(phone, phone).add(computer, phone).add(server, phone);
  const theirs = list().add(phone, phone).add(computer, phone).add(tablet, phone);
  const end = opener(phone, signed(mine.entries), computer.device);
  const other = computerEnd({
    who: computer,
    list: signed(theirs.entries),
    random: fixedRandom('computer'),
    send: (bytes) => end.receive(bytes),
  });
  end.receive('open');
  other.receive(end.sent[0] as Uint8Array);
  assert.equal(end.ended?.refusal?.code, 'lists_differ');
  assert.equal(end.sent.length, 1);

  // A phone with the right list and a key that is not on it.
  const stranger = member('Test tablet', 'phone', 'stranger');
  const refused = await pair({ who: stranger });
  assert.equal(refused.end.ended?.refusal?.code, 'not_listed');
});

test('100 MB in one text are cut off at 16 MiB', async () => {
  // It ignores the window too: nothing of what the phone says is read here.
  const { end, other, outbox } = await pair();
  let sent = 0;
  while (!end.ended && sent < 100_000_000) {
    other.raw(0, new Uint8Array(PIECE));
    for (const bytes of outbox.splice(0)) end.receive(bytes);
    sent += PIECE;
  }
  assert.equal(end.ended?.refusal?.code, 'too_large');
  assert.equal(end.pipeClosed, true);
  assert.ok(sent <= 16 * 1024 * 1024 + PIECE, `${sent} bytes were taken`);
});

test('no more than 1 MiB is on the way to a computer that does not read', async () => {
  const { end, carry, heard } = await pair({ reports: false });
  const before = end.sent.length;
  end.socket.send('x'.repeat(1_000_000));
  end.socket.send('y'.repeat(1_000_000));
  await carry();
  const onTheWay = () =>
    end.sent.slice(before).reduce((sum, one) => sum + (one as Uint8Array).length - 17, 0);
  assert.ok(onTheWay() <= 1024 * 1024 && onTheWay() > 1024 * 1024 - PIECE, `${onTheWay()}`);
  assert.equal(heard.length, 1);
  assert.equal(end.ended, null, 'it waits');
});

test('what breaks a rule inside the seal ends the channel', async () => {
  const count = (n: number) => {
    const bytes = new Uint8Array(4);
    new DataView(bytes.buffer).setUint32(0, n);
    return bytes;
  };
  const cases: [string, number, Uint8Array][] = [
    ['room for more than was sent', 2, count(1024 * 1024 + 1)],
    ['a report of three bytes', 2, new Uint8Array(3)],
    ['a report of nothing', 2, new Uint8Array(4)],
    ['a first byte that nobody knows', 3, new Uint8Array(1)],
    ['an empty piece', 0, new Uint8Array(0)],
    ['an empty last piece', 1, new Uint8Array(0)],
    ['text that is not UTF-8', 1, new Uint8Array([0xff, 0xfe])],
  ];
  for (const [name, first, rest] of cases) {
    const { end, other, outbox } = await pair();
    other.raw(first, rest);
    for (const bytes of outbox.splice(0)) end.receive(bytes);
    assert.ok(end.ended, name);
    assert.deepEqual(end.texts, [], name);
  }
});

test('a computer that floods the phone while its list is checked is cut off', async () => {
  const both = list().add(phone, phone).add(computer, phone);
  const end = opener(phone, signed(both.entries), computer.device);
  const other = computerEnd({
    who: computer,
    list: signed(both.entries),
    random: fixedRandom('computer'),
    send: (bytes) => end.receive(bytes),
  });
  end.receive('open');
  for (let at = 0; at < 3; at += 1) other.receive(end.sent[at] as Uint8Array);
  // The check has not come back yet, because nothing was awaited.
  let sent = 0;
  while (!end.ended && sent < 10_000_000) {
    other.raw(0, new Uint8Array(PIECE));
    sent += PIECE;
  }
  assert.ok(end.ended);
  assert.ok(sent < 3 * 1024 * 1024);
});

test('the connection ending ends the channel once', async () => {
  const { end } = await pair();
  end.fail();
  assert.ok(end.ended);
  assert.throws(() => end.socket.send('x'));
  const closed = await pair();
  closed.end.socket.close();
  assert.equal(closed.end.pipeClosed, true);
  assert.equal(closed.end.ended, null, 'the app closed it, and knows');
});
