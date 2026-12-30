// The Swift that opens an alert on an iPhone, run on a Mac against the alert
// that the Rust side sealed. Elsewhere there is no CryptoKit to run it with.

import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { alertKeys, alertsMessage } from '../src/connect/alerts.ts';
import { FOLDER, computer, phone, server } from './connect-fixtures.ts';

const example = JSON.parse(readFileSync(new URL('alerts.json', FOLDER), 'utf8'));
const body = JSON.parse(example.body);
const keys = (devices = [phone, computer, server], to = phone) =>
  alertKeys({ level: 'all', secret: example.alertSecret }, to.device.id, {
    hashes: [],
    devices: devices.map(({ device }) => device),
    ids: [],
    channels: [],
  });

const MAIN = `import Foundation
let cases = try JSONDecoder().decode([[String]].self, from: FileHandle.standardInput.readDataToEndOfFile())
for one in cases {
  let keys = try JSONDecoder().decode(AlertKeys.self, from: Data(one[1].utf8))
  guard let alert = openAlert(one[0], with: keys) else { print("null"); continue }
  let shown: [String: Any?] = [
    "by": alert.by, "space": alert.space, "task": alert.task, "entry": alert.entry,
    "title": alert.title, "text": alert.text,
  ]
  let data = try JSONSerialization.data(withJSONObject: shown.compactMapValues { $0 })
  print(String(decoding: data, as: UTF8.self))
}
`;

test('the phone tells the relay what the Rust side checks', () => {
  const { token, sandbox, level } = example.alerts;
  const saved = { level, secret: example.alertSecret, address: { token, sandbox } };
  const { id, ...message } = example.alerts;
  assert.deepEqual(alertsMessage(saved, example.first, phone.keys), message);
});

test('only an alert from a listed computer to this phone opens', { skip: process.platform !== 'darwin' }, () => {
  const folder = mkdtempSync(join(tmpdir(), 'globe-alert-'));
  try {
    writeFileSync(join(folder, 'main.swift'), MAIN);
    const source = fileURLToPath(new URL('../plugins/alerts/Alert.swift', import.meta.url));
    const program = join(folder, 'open');
    execFileSync('swiftc', [source, join(folder, 'main.swift'), '-o', program], { stdio: 'pipe' });
    const { sealed } = example;
    const flipped = sealed.slice(0, 80) + (sealed[80] === 'A' ? 'B' : 'A') + sealed.slice(81);
    const cases = [
      [sealed, keys()],
      [sealed, keys([phone, server])],
      [sealed, keys(undefined, server)],
      [flipped, keys()],
      [sealed.slice(0, 40), keys()],
      [`${sealed}=`, keys()],
      ['', keys()],
    ];
    const out = execFileSync(program, { input: JSON.stringify(cases), encoding: 'utf8' });
    const [first, ...rest] = out.trim().split('\n').map((line) => JSON.parse(line));
    const { by, space, task, entry, title, text } = body;
    assert.deepEqual(first, { by, space, task, entry, title, text });
    assert.deepEqual(rest, Array(6).fill(null));
  } finally {
    rmSync(folder, { recursive: true });
  }
});
