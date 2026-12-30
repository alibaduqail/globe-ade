// What is said of several computers and of Globe Connect, without a screen.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import type {
  ClientState,
  ComputerState,
  ConnectState,
  DeviceRow,
  RequestRow,
} from '../src/client.ts';
import type { OutboxItem } from '../src/outbox.ts';
import {
  accountTrouble,
  alertRoute,
  canRetry,
  computerNames,
  computerStatus,
  connectionLine,
  deviceStatus,
  firstSpace,
  hasUnsent,
  joinText,
  joinTrouble,
  leaving,
  listLine,
  listed,
  powers,
  removal,
  requestText,
  spokenCode,
  startingRows,
} from '../src/present-connect.ts';
import { SETTINGS } from './support.ts';

const NOW = 1_798_000_000_000;

const joined = (extra: object = {}): ConnectState => ({
  phase: 'joined',
  who: 'octocat',
  connection: { phase: 'connected' },
  devices: [],
  entries: 1,
  requests: [],
  alerts: null,
  ...extra,
});
const cutOff: ConnectState = {
  phase: 'cut_off',
  who: 'octocat',
  reason: 'gone',
  notice: { code: 'gone', message: 'The account was deleted.' },
};

const computer = (name: string, extra: Partial<ComputerState> = {}): ComputerState => ({
  key: name,
  name,
  kind: 'computer',
  via: 'connect',
  device: name,
  connection: { phase: 'connected' },
  off: false,
  live: true,
  boardsLive: true,
  lastContact: null,
  sameAs: null,
  features: [],
  ...extra,
});
const waiting = { connection: { phase: 'waiting', retryAt: 0 }, live: false } as const;
const off = { connection: { phase: 'offline' }, live: false, off: true } as const;
const refused = {
  connection: { phase: 'refused', refusal: { code: 'x', message: 'Update Globe there.' } },
  live: false,
} as const;

function client(computers: ComputerState[], extra: Partial<ClientState> = {}): ClientState {
  return {
    host: { name: 'x' },
    connection: { phase: 'connected' },
    computers,
    connect: joined(),
    spaces: [],
    threads: [],
    boards: [],
    places: {},
    username: null,
    seen: {},
    listLive: computers.some((one) => one.live),
    open: {},
    outbox: [],
    acts: [],
    lastContact: null,
    ...extra,
  };
}
const said = (computers: ComputerState[], connect = joined()) => {
  const line = listLine(client(computers, { connect }), NOW);
  return line && [line.text, line.tone, line.action];
};

test('names are put together as a person would', () => {
  assert.equal(listed(['A']), 'A');
  assert.equal(listed(['A', 'B', 'C']), 'A, B and C');
  assert.equal(listed(['A', 'B'], 'or'), 'A or B');
});

test('one computer has no name beside its threads, and several do', () => {
  assert.equal(computerNames([computer('A')]).size, 0);
  const twins = [computer('A'), computer('A', { key: 'main', via: 'pairing' }), computer('B\u202e')];
  assert.deepEqual([...computerNames(twins).values()], ['A', 'A (paired by code)', 'B⟨U+202E⟩']);
});

test('no two computers are called the same', () => {
  const pairing = { via: 'pairing' } as const;
  const all = [
    computer('A', { key: 'c.1' }),
    computer('A', { key: 'c.2', kind: 'server' }),
    computer('B', { key: 'c.3' }),
    computer('A', { key: 'c.4' }),
    computer('A', { key: 'main', ...pairing }),
    computer('A', { key: 'p.2', ...pairing }),
  ];
  assert.deepEqual(
    [...computerNames(all).values()],
    ['A', 'A (2)', 'B', 'A (3)', 'A (paired by code)', 'A (paired by code) (2)'],
  );
});

test('the list says nothing while every computer is up to date', () => {
  assert.equal(said([computer('A')]), null);
  assert.equal(said([computer('A'), computer('B')]), null);
});

test('the list names each computer that is not there, and not the others', () => {
  assert.deepEqual(said([computer('A'), computer('B', off)]), [
    'Globe isn’t running on B.',
    'warning',
    null,
  ]);
  assert.deepEqual(said([computer('A', waiting), computer('B', waiting), computer('C', refused)]), [
    'Can’t reach A and B. Trying again. C: Update Globe there.',
    'warning',
    'retry',
  ]);
  const connecting = computer('B', { live: false, connection: { phase: 'connecting' } });
  assert.deepEqual(said([computer('A'), connecting]), ['Connecting to B…', 'plain', null]);
});

test('a phone that is offline says only that', () => {
  const offline = joined({ connection: { phase: 'offline' } });
  assert.deepEqual(said([computer('A', off), computer('B', { ...off, off: false })], offline), [
    'This phone is offline.',
    'warning',
    'retry',
  ]);
});

test('an account that needs the person is said once, with the way there', () => {
  const stopped = { live: false, connection: { phase: 'stopped' } } as const;
  const computers = [computer('A', stopped), computer('B', stopped)];
  assert.deepEqual(said(computers, cutOff), ['The account was deleted.', 'warning', 'account']);
  assert.equal(connectionLine(computers[0], cutOff, NOW).action, 'account');
  // A paired computer has nothing to do with the account.
  const paired = computer('C', { ...waiting, via: 'pairing' });
  assert.equal(connectionLine(paired, cutOff, NOW).text, 'Can’t reach C. Trying again.');
});

test('a screen about one computer goes by that one', () => {
  assert.match(connectionLine(computer('A', off), joined(), NOW).text, /^Globe isn’t running on A\.$/);
  const seen = connectionLine(computer('A', { ...waiting, lastContact: NOW }), joined(), NOW);
  assert.match(seen.text, /^Can’t reach A\. Trying again\. Last contact .+\.$/);
  assert.equal(seen.action, 'retry');
  assert.equal(connectionLine(undefined, joined(), NOW).text, 'Not connected.');
  assert.equal(computerStatus(computer('A', off), joined()), 'Globe isn’t running there');
  assert.equal(computerStatus(computer('A', refused), joined()), 'Update Globe there.');
  assert.deepEqual(
    [{}, waiting, off, refused].map((how) => canRetry(computer('A', how), joined())),
    [false, true, false, true],
  );
});

const space = (id: string) => ({ id, name: id, symbol: '', colors: [], model: SETTINGS.model });
const start = (id: string, on: string, state: OutboxItem['state']): OutboxItem => ({
  id,
  state,
  message: { op: 'start_thread', space: on, text: id, settings: SETTINGS },
});

test('a new thread starts on a computer that is there, and goes again only to its own', () => {
  const computers = [computer('a', off), computer('b')];
  const spaces = [space('at:a/s'), space('at:b/s')];
  assert.equal(firstSpace(client(computers, { spaces }))?.id, 'at:b/s');
  assert.equal(firstSpace(client([computer('a', off)], { spaces }))?.id, 'at:a/s');
  const outbox = [start('1', 'at:a/s', 'not_sent'), start('2', 'at:b/s', 'not_sent')];
  assert.deepEqual(
    startingRows(client(computers, { outbox })).map((row) => row.actions),
    [
      ['edit', 'discard'],
      ['again', 'edit', 'discard'],
    ],
  );
});

test('unsent text is a draft or a prompt that has not arrived', () => {
  const thread = { id: 'at:a/t', space: 'at:a/s' } as ClientState['threads'][number];
  const state = client([], { threads: [thread], outbox: [start('1', 'at:b/s', 'unknown')] });
  assert.equal(hasUnsent(state, ['a'], () => ' '), false);
  assert.equal(hasUnsent(state, ['a'], () => 'text'), true);
  assert.equal(hasUnsent(state, ['b'], () => ''), true);
  assert.equal(hasUnsent(client([], { outbox: [start('1', 'at:b/s', 'started')] }), ['b'], () => ''), false);
});

test('text for a board counts as unsent too', () => {
  const board = { space: 'at:a/s', tasks: [{ id: 5 }] } as unknown as ClientState['boards'][number];
  const draft = (key: string) => (key === 'at:a/s#5' ? 'text' : '');
  assert.equal(hasUnsent(client([], { boards: [board] }), ['a'], draft), true);
  assert.equal(hasUnsent(client([], { boards: [board] }), ['b'], draft), false);
});

test('a tap on an alert leads to its place, also on a computer that is off', () => {
  const state = client([computer('c.laptop', { connection: { phase: 'offline' } })]);
  const place = { by: 'laptop', space: 's', task: 5 };
  assert.deepEqual(alertRoute(state, { ...place, entry: 9 }), {
    page: 'Channel',
    space: 'at:c.laptop/s',
    task: 5,
    post: 9,
  });
  assert.deepEqual(alertRoute(state, { ...place, thread: 't' }), { page: 'Thread', id: 'at:c.laptop/t' });
  assert.equal(alertRoute(state, { ...place, by: 'box', entry: 9 }), null);
});

const joining = (extra: object): Extract<ConnectState, { phase: 'joining' }> =>
  ({ phase: 'joining', connection: { phase: 'connected' }, who: 'octocat', ...extra }) as never;

test('each step of joining says where to look', () => {
  assert.equal(spokenCode('012 345'), '0, 1, 2, 3, 4, 5');
  assert.match(joinText(joining({ step: 'waiting', approvers: ['A', 'B'] })).text, /on A or B\./);
  assert.match(joinText(joining({ step: 'waiting', approvers: [] })).title, /No device/);
  const compare = { step: 'compare', round: 1, code: '012 345', by: 'A\u202e' };
  assert.equal(
    joinText(joining({ ...compare, approved: false })).text,
    'A⟨U+202E⟩ has to show this code too:',
  );
  assert.match(joinText(joining({ ...compare, approved: true })).text, /^A⟨U\+202E⟩ approved this phone/);
});

test('looking for the sign-in again and again is no trouble', () => {
  const connection = { phase: 'waiting', retryAt: 0 };
  assert.equal(joinTrouble(joining({ step: 'signing_in', connection })), null);
  assert.match(joinTrouble(joining({ step: 'waiting', connection }))!, /^Can’t reach/);
  assert.equal(accountTrouble(joined()), null);
  assert.equal(accountTrouble(joined({ connection: { phase: 'offline' } })), 'This phone is offline.');
});

const device = (name: string, extra: Partial<DeviceRow> = {}): DeviceRow => ({
  id: name,
  channel: name,
  kind: 'computer',
  name,
  self: false,
  online: true,
  approved: [],
  approvedBy: null,
  ...extra,
});

test('a request says what the device will be able to do, and when a code is gone', () => {
  assert.match(powers('phone'), /approve commands on every computer/);
  assert.doesNotMatch(powers('server'), /will be able to (read|approve)/);
  const row: RequestRow = {
    id: 1,
    device: 'd',
    name: 'Box',
    kind: 'server',
    opened: true,
    code: '012 345',
    approved: false,
  };
  assert.equal(requestText(row).text, 'Box has to show this code too:');
  assert.match(requestText({ ...row, code: null }).text, /^Waiting for the code/);
  assert.match(requestText({ ...row, code: null, opened: false }).text, /^The connection was lost/);
  assert.equal(requestText({ ...row, approved: true }).title, 'Box is in');
  assert.equal(requestText({ ...row, approved: true, code: null }).title, 'Box was added');
});

test('removing a device offers those it had let in, and never this phone', () => {
  const me = device('Me', { self: true, kind: 'phone', online: null, approvedBy: 'Laptop' });
  const tablet = device('Tablet', { kind: 'phone', online: null, approvedBy: 'Laptop' });
  const laptop = device('Laptop', { approved: ['Me', 'Tablet'] });
  const asked = removal(laptop, [laptop, me, tablet], true);
  assert.deepEqual(asked.also, ['Tablet']);
  assert.match(asked.message, /let in Tablet\. If you don’t trust it, remove that one too\.$/);
  assert.match(asked.message, /didn’t send goes too/);
  const plain = removal(tablet, [laptop, me, tablet], false);
  assert.deepEqual([plain.also, plain.message], [[], 'It can’t open your computers any more.']);
  assert.equal(deviceStatus(me), 'This phone, approved by Laptop');
  assert.equal(deviceStatus(laptop), 'Computer, on');
});

test('leaving says so when nobody is left who can approve', () => {
  const me = device('Me', { self: true, kind: 'phone' });
  const box = device('Box', { kind: 'server' });
  assert.match(leaving(joined({ devices: [me, box] }), false), /has to be started again/);
  assert.doesNotMatch(leaving(joined({ devices: [me, box, device('A')] }), false), /started again/);
  assert.doesNotMatch(leaving(joined({ devices: [me] }), false), /started again/);
});
