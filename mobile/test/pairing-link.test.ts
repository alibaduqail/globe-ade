import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  normalizeCode,
  parseAppLink,
  parsePairingLink,
  parseTypedAddress,
} from '../src/pairing-link.ts';

const HOST = 'studio.example-tailnet.ts.net';

test('reads the link in the QR code', () => {
  assert.deepEqual(parsePairingLink(`https://${HOST}/pair#code=ABCD2345EFGH`), {
    url: `wss://${HOST}/ws`,
    code: 'ABCD2345EFGH',
  });
  assert.equal(
    parsePairingLink(`https://Studio.Example-Tailnet.ts.net:8443/pair#code=ABCD2345EFGH`)?.url,
    `wss://${HOST}:8443/ws`,
  );
  assert.equal(
    parsePairingLink('http://localhost:4000/pair#code=ABCD2345EFGH', true)?.url,
    'ws://localhost:4000/ws',
  );
});

test('refuses any other shape', () => {
  for (const link of [
    `http://${HOST}/pair#code=ABCD2345EFGH`,
    `globe://${HOST}/pair#code=ABCD2345EFGH`,
    `https://${HOST}/pair?code=ABCD2345EFGH`,
    `https://${HOST}/pair?x=1#code=ABCD2345EFGH`,
    `https://${HOST}/pair#code=ABCD2345EFGH&x=1`,
    `https://${HOST}/other#code=ABCD2345EFGH`,
    `https://${HOST}/pair`,
    `https://${HOST}/pair#code=abcd2345efgh`,
    `https://${HOST}/pair#code=ABCD2345EFG`,
    `https://${HOST}/pair#code=ABCD2345EFG0`,
    `https://${HOST}:0/pair#code=ABCD2345EFGH`,
    `https://${HOST}:70000/pair#code=ABCD2345EFGH`,
    `https://user@${HOST}/pair#code=ABCD2345EFGH`,
    `https://${HOST}@evil.example/pair#code=ABCD2345EFGH`,
    `https://evil.example\\${HOST}/pair#code=ABCD2345EFGH`,
    `https://${HOST}.evil.example/pair#code=ABCD2345EFGH`,
    'https://tailnet.ts.net/pair#code=ABCD2345EFGH',
    'https://192.168.1.4/pair#code=ABCD2345EFGH',
    'http://localhost/pair#code=ABCD2345EFGH',
    'ABCD2345EFGH',
  ]) {
    assert.equal(parsePairingLink(link), null, link);
  }
  assert.equal(parsePairingLink(`http://${HOST}/pair#code=ABCD2345EFGH`, true), null);
});

test('reads a typed address', () => {
  for (const typed of [HOST, ` ${HOST}/ `, `https://${HOST}`, `wss://${HOST}/`]) {
    assert.equal(parseTypedAddress(typed), `wss://${HOST}/ws`, typed);
  }
  assert.equal(parseTypedAddress(`${HOST}:8443`), `wss://${HOST}:8443/ws`);
  assert.equal(parseTypedAddress('localhost:4000', true), 'ws://localhost:4000/ws');
  for (const typed of [`http://${HOST}`, `ws://${HOST}`, 'example.com', 'localhost', `${HOST}/x`]) {
    assert.equal(parseTypedAddress(typed), null, typed);
  }
});

test('tidies a typed code and checks it', () => {
  assert.equal(normalizeCode(' abcd-2345 efgh '), 'ABCD2345EFGH');
  for (const typed of ['abcd2345efg', 'abcd2345efghj', 'abcd2345efg1', 'abcd2345efgo']) {
    assert.equal(normalizeCode(typed), null, typed);
  }
});

test('a link may open the app as globe://, and a development build from Expo Go', () => {
  const code = 'ABCD2345EFGH';
  const real = { url: `wss://${HOST}/ws`, code };
  assert.deepEqual(parseAppLink(`https://${HOST}/pair#code=${code}`), real);
  assert.deepEqual(parseAppLink(`globe://${HOST}/pair#code=${code}`), real);
  const local = `127.0.0.1:8787/pair#code=${code}`;
  assert.equal(parseAppLink(`globe://${local}`, true)?.url, 'ws://127.0.0.1:8787/ws');
  assert.equal(parseAppLink(`exp://127.0.0.1:8081/--/${local}`, true)?.url, 'ws://127.0.0.1:8787/ws');
  assert.equal(parseAppLink(`globe://${local}`), null);
  // It only brings the app back from the browser.
  assert.equal(parseAppLink('globe://signed-in', true), null);
  assert.equal(parseAppLink(`exp://127.0.0.1:8081/--/${HOST}/pair#code=${code}`), null);
  assert.equal(parseAppLink('globe://example.com/pair#code=ABCD2345EFGH'), null);
  assert.equal(parseAppLink('exp://127.0.0.1:8081', true), null);
});
