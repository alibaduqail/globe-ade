// Joining, with a relay that is honest and then with one that is not. The test
// carries each message, as the relay would.

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { decode, encode } from '../src/connect/bytes.ts';
import {
  codeOf,
  commitOf,
  createApprover,
  createJoiner,
  showCode,
  ROUNDS,
  type AnswerMessage,
  type JoinMessage,
  type RevealMessage,
} from '../src/connect/join.ts';
import { signEntry, type Entry } from '../src/connect/list.ts';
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

test('the recorded rounds give the recorded codes', () => {
  const rounds = JSON.parse(readFileSync(new URL('joins.json', FOLDER), 'utf8')).rounds;
  assert.ok(rounds.length >= 4);
  for (const round of rounds) {
    const { device, approver, first, code, shown, commit, name } = round;
    const nonceN = decode(round.nonceN, 32)!;
    const nonceA = decode(round.nonceA, 32)!;
    assert.equal(commitOf(nonceN, device), commit, name);
    assert.equal(codeOf({ nonceN, nonceA, device, approver, first }), code, name);
    assert.equal(showCode(code), shown, name);
    assert.match(shown, /^\d{3} \d{3}$/);
  }
});

/** A list with a phone and a tablet on it, and the computer that joins. */
function room(label = 'room') {
  const all = list().add(phone, phone).add(tablet, phone);
  const first = all.state.hashes[0]!;
  const joiner = createJoiner(computer.device, fixedRandom(`${label} N`));
  const approver = (who: Member, random = fixedRandom(`${label} ${who.device.name}`)) => ({
    who,
    a: createApprover({ id: who.device.id, first }, random),
  });
  /** What the approver signs once the person says yes. */
  const approve = ({ who, a }: ReturnType<typeof approver>, join = 7): Entry[] => {
    const device = a.approve(join);
    assert.ok(device, 'there is something to approve');
    all.put(signEntry(all.state, { add: device }, who.keys, 0));
    return all.entries;
  };
  return { all, first, joiner, approver, approve };
}

/** The join reaches A, the person opens it, and A's answer reaches N. */
function round(
  joiner: ReturnType<typeof createJoiner>,
  side: { who: Member; a: ReturnType<typeof createApprover> },
  message: JoinMessage,
) {
  side.a.receive({ ...message, join: 7 });
  side.a.close(7);
  const answer = side.a.open(7)!;
  const [reveal, next] = joiner.receive({ ...answer, by: side.who.device.id }) as [
    RevealMessage,
    JoinMessage?,
  ];
  side.a.receive({ ...reveal, join: 7 });
  return { answer, reveal, next };
}

const compare = (joiner: ReturnType<typeof createJoiner>) => {
  const status = joiner.status;
  assert.ok(status.step === 'compare', status.step);
  return status;
};
const step = (joiner: ReturnType<typeof createJoiner>) => joiner.status.step;
const failure = (joiner: ReturnType<typeof createJoiner>) => {
  const status = joiner.status;
  return status.step === 'failed' ? status.reason : status.step;
};

test('both screens show the same code, and the person says so on both', () => {
  const { joiner, approver, approve } = room();
  const a = approver(phone);
  const [join] = joiner.start() as [JoinMessage];
  assert.equal(step(joiner), 'waiting');
  a.a.receive({ ...join, join: 7 });
  assert.deepEqual(a.a.requests, [{ join: 7, device: computer.device, opened: false, code: null }]);
  assert.equal(a.a.approve(7), null, 'nothing to approve before a code');
  round(joiner, a, join);

  const shown = compare(joiner);
  assert.equal(shown.by, phone.device.id);
  assert.equal(shown.approved, false);
  assert.equal(a.a.requests[0]!.code, shown.code);

  joiner.confirm(shown.round);
  assert.equal(step(joiner), 'confirmed');
  joiner.receive({ type: 'entries', entries: approve(a) });
  assert.equal(step(joiner), 'joined');
});

test('a list that arrives first waits for the person', () => {
  const { joiner, approver, approve } = room();
  const a = approver(phone);
  round(joiner, a, (joiner.start() as [JoinMessage])[0]);
  const entries = approve(a);
  joiner.receive({ type: 'entries', entries });
  const shown = compare(joiner);
  assert.equal(shown.approved, true);
  assert.equal(shown.code, a.a.requests[0]!.code);
  joiner.confirm(shown.round);
  const status = joiner.status;
  assert.ok(status.step === 'joined');
  assert.deepEqual(status.entries, entries);
  assert.ok(status.list.devices.some((d) => d.id === computer.device.id));
});

test('after one device answers, another can, and each code is its own', () => {
  const { joiner, approver, approve } = room();
  const a = approver(phone);
  const b = approver(tablet);
  const { next } = round(joiner, a, (joiner.start() as [JoinMessage])[0]);
  const first = compare(joiner);
  round(joiner, b, next!);
  const second = compare(joiner);
  assert.equal(second.by, tablet.device.id);
  assert.notEqual(second.code, first.code);

  // The person compared with the phone, and then approved on the tablet.
  joiner.confirm(first.round);
  joiner.receive({ type: 'entries', entries: approve(b) });
  const asked = compare(joiner);
  assert.equal(asked.by, tablet.device.id);
  assert.equal(asked.code, second.code);
  joiner.confirm(asked.round);
  assert.equal(step(joiner), 'joined');
});

test('once a code is confirmed, no more answers are taken', () => {
  const { joiner, approver } = room();
  const a = approver(phone);
  const { next } = round(joiner, a, (joiner.start() as [JoinMessage])[0]);
  const shown = compare(joiner);
  joiner.confirm(shown.round);
  const other = approver(tablet);
  other.a.receive({ ...next!, join: 7 });
  assert.deepEqual(joiner.receive({ ...other.a.open(7)!, by: tablet.device.id }), []);
  assert.equal(step(joiner), 'confirmed');
});

test('a relay that swaps the key of the new device gets no matching code', () => {
  const thief = member('Test computer', 'computer', 'thief');

  // It swaps the key and leaves the commit: A drops the request at the reveal.
  const one = room('swap, old commit');
  const a = one.approver(phone);
  const [join] = one.joiner.start() as [JoinMessage];
  a.a.receive({ ...join, device: thief.device, join: 7 });
  const [reveal] = one.joiner.receive({ ...a.a.open(7)!, by: phone.device.id });
  a.a.receive({ ...reveal, join: 7 });
  assert.deepEqual(a.a.requests, []);
  assert.equal(a.a.approve(7), null);

  // It commits to the thief's key with a nonce of its own: the codes differ.
  const two = room('swap, own commit');
  const b = two.approver(phone);
  const fake = createJoiner(thief.device, fixedRandom('relay as N'));
  const [real] = two.joiner.start() as [JoinMessage];
  const toA = round(fake, b, (fake.start() as [JoinMessage])[0]);
  two.joiner.receive({ ...toA.answer, round: real.round, by: phone.device.id });
  const onA = b.a.requests[0]!.code;
  const onN = compare(two.joiner).code;
  assert.ok(onA);
  assert.notEqual(onN, onA);
  two.joiner.differ();
  assert.equal(failure(two.joiner), 'codes_differ');
  // Had A approved all the same, the list adds the thief and not N.
  two.joiner.receive({ type: 'entries', entries: two.approve(b) });
  assert.equal(failure(two.joiner), 'codes_differ');
});

test('a relay cannot make A answer again, however many rounds it sends', () => {
  const { joiner, approver } = room();
  const a = approver(phone);
  const [join] = joiner.start() as [JoinMessage];
  for (let n = 1; n <= ROUNDS; n++) a.a.receive({ ...join, round: n, join: 7 });
  assert.equal(a.a.requests.length, 1);
  const answer = a.a.open(7)!;
  assert.equal(answer.round, ROUNDS, 'the newest');
  for (let n = 1; n <= ROUNDS; n++) {
    a.a.receive({ ...join, round: n, device: tablet.device, join: 7 });
    assert.equal(a.a.open(7), null);
  }
  assert.deepEqual(a.a.requests[0]!.device, computer.device, 'the screen does not change');
  // And the list of requests does not grow without end.
  for (let number = 100; number < 200; number++) a.a.receive({ ...join, join: number });
  assert.ok(a.a.requests.length <= 8);
});

test('N takes one answer for a round and gives up after twenty', () => {
  const { joiner, approver } = room();
  const a = approver(phone);
  let [join] = joiner.start() as [JoinMessage?];
  let answer: AnswerMessage | null = null;
  let rounds = 0;
  while (join) {
    const done = round(joiner, a, join);
    answer = done.answer;
    assert.deepEqual(joiner.receive({ ...answer, by: phone.device.id }), [], 'used once');
    join = done.next;
    rounds += 1;
  }
  assert.equal(rounds, ROUNDS);
  assert.deepEqual(joiner.receive({ ...answer!, round: ROUNDS + 1, by: phone.device.id }), []);
});

test('an old nonce does the relay no good', () => {
  const { joiner, approver } = room();
  const a = approver(phone);
  const [join] = joiner.start() as [JoinMessage];
  const { answer, reveal, next } = round(joiner, a, join);
  const code = compare(joiner).code;

  // A's old answer, replayed for N's next round, gives another code.
  joiner.receive({ ...answer, round: next!.round, by: phone.device.id });
  assert.notEqual(compare(joiner).code, code);

  // N's old reveal does not open a new commit.
  const b = approver(tablet);
  b.a.receive({ ...next!, join: 7 });
  b.a.open(7);
  b.a.receive({ ...reveal, round: next!.round, join: 7 });
  assert.deepEqual(b.a.requests, []);
});

test('a relay that shows N a list of its own gets no further than the code', () => {
  const { joiner, approver } = room();
  const real = approver(phone);
  const evil = member('Test phone', 'phone', 'relay as A');
  const theirs = list().add(evil, evil);
  const fake = createApprover(
    { id: evil.device.id, first: theirs.state.hashes[0]! },
    fixedRandom('relay as A'),
  );
  const [join] = joiner.start() as [JoinMessage];

  // Without an answer of its own the list is nothing to N.
  const silent = createJoiner(computer.device, fixedRandom('silent'));
  silent.start();
  theirs.add(computer, evil);
  silent.receive({ type: 'entries', entries: theirs.entries });
  assert.equal(failure(silent), 'not_approved');

  // With one, N asks the person, and the real phone shows other digits.
  real.a.receive({ ...join, join: 7 });
  real.a.open(7);
  const toN = round(joiner, { who: evil, a: fake }, join);
  real.a.receive({ ...toN.reveal, join: 7 });
  joiner.receive({ type: 'entries', entries: theirs.entries });
  const shown = compare(joiner);
  assert.equal(shown.by, evil.device.id);
  assert.notEqual(shown.code, real.a.requests[0]!.code);
});

test('N takes only a list that adds exactly what it is, signed by who it compared with', () => {
  const cases: [string, (r: ReturnType<typeof room>) => Entry[]][] = [
    [
      'another name',
      ({ all }) => all.add({ ...computer, device: { ...computer.device, name: 'x' } }, phone).entries,
    ],
    [
      'another kind',
      ({ all }) =>
        all.add({ ...computer, device: { ...computer.device, kind: 'server' } }, phone).entries,
    ],
    ['signed by the one that did not answer', ({ all }) => all.add(computer, tablet).entries],
    ['not added at all', ({ all }) => all.add(server, phone).entries],
    ['added and removed', ({ all }) => all.add(computer, phone).remove(computer, phone).entries],
  ];
  for (const [name, entries] of cases) {
    const r = room();
    round(r.joiner, r.approver(phone), (r.joiner.start() as [JoinMessage])[0]);
    r.joiner.confirm(1);
    r.joiner.receive({ type: 'entries', entries: entries(r) });
    assert.equal(failure(r.joiner), 'not_approved', name);
  }

  // A code for one list does not let another one in, whoever signed it.
  const other = room();
  const first = other.all.state.hashes[1]!;
  const a = createApprover({ id: phone.device.id, first }, fixedRandom('another first'));
  round(other.joiner, { who: phone, a }, (other.joiner.start() as [JoinMessage])[0]);
  other.joiner.confirm(1);
  other.joiner.receive({ type: 'entries', entries: other.all.add(computer, phone).entries });
  assert.equal(failure(other.joiner), 'not_approved');

  const broken = room();
  round(broken.joiner, broken.approver(phone), (broken.joiner.start() as [JoinMessage])[0]);
  broken.joiner.receive({ type: 'entries', entries: [{ body: '{}', sig: 'x' }] });
  assert.equal(failure(broken.joiner), 'encoding');
});

test('a refusal ends it, and junk from the relay does nothing', () => {
  const { joiner, approver } = room();
  const a = approver(phone);
  const [join] = joiner.start() as [JoinMessage];
  for (const junk of [null, 'x', {}, { type: 'answer', round: 1 }, { type: 'join', round: 1 }]) {
    assert.deepEqual(joiner.receive(junk), []);
    a.a.receive(junk);
  }
  for (const spoiled of [
    { join: 'seven' },
    { round: 0 },
    { round: ROUNDS + 1 },
    { commit: 'x' },
    { device: { ...computer.device, name: 'Test\u202ecomputer' } },
  ]) {
    a.a.receive({ ...join, join: 7, ...spoiled });
  }
  assert.deepEqual(a.a.requests, []);
  assert.equal(a.a.open(7), null);
  assert.deepEqual(a.a.refuse(7), { type: 'refuse', join: 7 });
  joiner.receive({ type: 'refused' });
  assert.equal(failure(joiner), 'refused');
  assert.deepEqual(joiner.receive({ type: 'answer', round: 1 }), []);

  a.a.receive({ ...join, join: 7 });
  a.a.receive({ type: 'join_ended', join: 7 });
  assert.deepEqual(a.a.requests, []);
});

test('a connection that breaks asks again: the same round until it is answered, 20 in all', () => {
  const answer = (joiner: ReturnType<typeof createJoiner>) => {
    const { round } = joiner.progress;
    const nonce = encode(new Uint8Array(32).fill(round));
    joiner.receive({ type: 'answer', round, nonce, first: phone.device.id, by: phone.device.id });
    return round;
  };
  const joiner = createJoiner(tablet.device, fixedRandom('N'));
  assert.deepEqual(joiner.start(), joiner.start(), 'nobody has seen its nonce');
  joiner.confirm(answer(joiner));
  assert.equal(joiner.status.step, 'confirmed');
  assert.equal(joiner.start().length, 1);
  assert.equal(joiner.status.step, 'waiting', 'the other device forgot the request');

  // After a restart nobody knows the nonce, so that round is spent.
  const later = createJoiner(tablet.device, fixedRandom('later'), joiner.progress);
  assert.deepEqual(later.start().map((message) => (message as JoinMessage).round), [3]);
  while (answer(later) < ROUNDS) assert.equal(later.start().length, 1);
  assert.deepEqual(later.start(), []);
  assert.deepEqual(later.status, { step: 'failed', reason: 'too_many_rounds' });
});

test('a refused request does not come back with a round that was on its way', () => {
  const { joiner, approver } = room();
  const { a } = approver(phone);
  const [asked] = joiner.start();
  a.receive({ ...asked, join: 7 });
  assert.deepEqual(a.refuse(7), { type: 'refuse', join: 7 });
  a.receive({ ...asked, join: 7, round: 2 });
  assert.equal(a.requests.length, 0);
  // The relay may give the number to somebody else after that.
  a.receive({ type: 'join_ended', join: 7 });
  a.receive({ ...asked, join: 7 });
  assert.equal(a.requests.length, 1);
});
