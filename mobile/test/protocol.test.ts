import assert from 'node:assert/strict';
import { test } from 'node:test';
import { parseHostMessage } from '../src/protocol.ts';
import { HELLO, STATUS, fixture, fixtureNames } from './support.ts';

const parse = (message: unknown) => parseHostMessage(JSON.stringify(message));

test('reads every recorded message from the computer, losing nothing', () => {
  let read = 0;
  for (const name of fixtureNames) {
    for (const { from, message } of fixture(name)) {
      if (from !== 'host') continue;
      assert.deepEqual(parse(message), message, `${name}: ${JSON.stringify(message)}`);
      read += 1;
    }
  }
  assert.ok(read > 100);
});

test('ignores what a newer computer adds', () => {
  assert.deepEqual(
    parse({ ...HELLO, added: true, host: { ...HELLO.host, added: 1 } }),
    HELLO,
  );
  assert.equal(parse({ type: 'weather', watch: 'w' }), 'unknown');
  assert.equal(parse({ type: 'constructor' }), 'unknown');
  const changes = { type: 'changes', watch: 'w', cursor: { run: 'r', seq: 1 } };
  assert.deepEqual(parse({ ...changes, changes: [{ change: 'put_mood', mood: 'calm' }] }), {
    ...changes,
    changes: [],
  });
  const error = { type: 'error', error: { code: 'brand_new', message: 'No.' } };
  assert.deepEqual(parse(error), error);
});

test('refuses data that breaks the protocol', () => {
  const status = { type: 'status', watch: 'w', status: STATUS };
  assert.deepEqual(parse(status), status);
  for (const broken of [
    'not json',
    '[]',
    'null',
    '{}',
    JSON.stringify({ ...status, watch: 1 }),
    JSON.stringify({ ...status, status: { ...STATUS, state: 'sleeping' } }),
    JSON.stringify({ ...status, status: { ...STATUS, requests: [{ id: 'r' }] } }),
    JSON.stringify({ type: 'reply', id: 'x', result: { kind: 'toString' } }),
    JSON.stringify({ type: 'reply', id: 'x' }),
    JSON.stringify({ type: 'changes', watch: 'w', cursor: { run: 'r', seq: -1 }, changes: [] }),
    JSON.stringify({ type: 'changes', watch: 'w', cursor: { run: 'r', seq: 1 }, changes: [{}] }),
  ]) {
    assert.equal(parseHostMessage(broken), null, broken);
  }
  assert.equal(parseHostMessage(new ArrayBuffer(4)), null);
});
