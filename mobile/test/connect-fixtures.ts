// Writes `fixtures/globe-connect/`, which the Rust side is tested against too:
//
//   node test/connect-fixtures.ts
//
// Every key comes from a fixed label and is made for these files only.

import { mkdirSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { ed25519 } from '@noble/curves/ed25519.js';
import { sha512 } from '@noble/hashes/sha2.js';
import { decode, encode, hash, join, type Random } from '../src/connect/bytes.ts';
import { codeOf, commitOf, showCode } from '../src/connect/join.ts';
import {
  checkEntry,
  makeKeys,
  signEntry,
  type Change,
  type Device,
  type Entry,
  type Keys,
  type Kind,
  type ListState,
  type Problem,
} from '../src/connect/list.ts';
import { deviceAuthorization } from '../src/connect/relay-auth.ts';

export const FOLDER = new URL('../../fixtures/globe-connect/', import.meta.url);

/** The same bytes for the same label, every time. */
export function fixedRandom(label: string): Random {
  let count = 0;
  return (length) => {
    const bytes = new Uint8Array(length);
    for (let at = 0; at < length; at += 32) {
      const block = hash(`globe-connect fixture\n${label}\n${count++}`);
      bytes.set(block.subarray(0, length - at), at);
    }
    return bytes;
  };
}

export type Member = { device: Device; keys: Keys };

export function member(name: string, kind: Kind, label = name): Member {
  const keys = makeKeys(fixedRandom(label));
  return { device: { id: keys.id, channel: keys.channel, kind, name }, keys };
}

const AT = 1_800_000_000_000;

/** A list as it grows. `by` signs the next entry. */
export function list() {
  let state: ListState | null = null;
  const entries: Entry[] = [];
  const self = {
    entries,
    get state() {
      return state!;
    },
    reset() {
      state = null;
      entries.length = 0;
    },
    put(entry: Entry) {
      const checked = checkEntry(state, entry);
      if (!checked.ok) throw new Error(`fixture entry refused: ${checked.problem}`);
      state = checked.state;
      entries.push(entry);
      return self;
    },
    change(change: Change, by: Member) {
      return self.put(signEntry(state, change, by.keys, AT + entries.length));
    },
    add: (who: Member, by: Member) => self.change({ add: who.device }, by),
    remove: (who: Member | Member[], by: Member) =>
      self.change({ remove: [who].flat().map((one) => one.device.id) }, by),
  };
  return self;
}

export const phone = member('Test phone', 'phone');
export const computer = member('Test computer', 'computer');
export const server = member('Test server', 'server');
export const tablet = member('Test tablet', 'phone');
export const stranger = member('Stranger', 'phone');

/** `body` signed by `by`, whatever it says. */
export function signText(body: string, by: Member): Entry {
  const signature = ed25519.sign(join('globe-connect list v1\n', body), by.keys.signSecret);
  return { body, sig: encode(signature) };
}

/** The other spelling of the same bytes: a bit that nothing uses is set. */
function respelled(text: string): string {
  const abc = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_';
  return text.slice(0, -1) + abc[abc.indexOf(text.at(-1)!) | 1];
}

/** The same signature with the group order added to `s`, which strict readers refuse. */
function malleable(sig: string): string {
  const order = 2n ** 252n + 27742317777372353535851937790883648493n;
  const bytes = decode(sig, 64)!;
  let s = 0n;
  for (let at = 63; at >= 32; at--) s = (s << 8n) | BigInt(bytes[at]!);
  s += order;
  for (let at = 32; at < 64; at++, s >>= 8n) bytes[at] = Number(s & 255n);
  return encode(bytes);
}

/**
 * A signature with a point of order 8 in the key or in its first half. Some
 * libraries take it and some don't. `at` moves until the strictest check that
 * leaves the group open takes it too, so that only a check of the group refuses.
 */
function outsideGroup(part: 'key' | 'signature', body: (by: string, at: number) => string, by: Member) {
  const { Point, utils } = ed25519;
  const order = Point.Fn.ORDER;
  const odd = Point.fromHex('c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac037a');
  const number = (bytes: Uint8Array) => bytes.reduceRight((sum, byte) => sum * 256n + BigInt(byte), 0n);
  const { scalar, point } = utils.getExtendedPublicKey(by.keys.signSecret);
  const key = (part === 'key' ? point.add(odd) : point).toBytes();
  const once = number(hash(part, by.keys.signSecret)) % order;
  const plain = Point.BASE.multiply(once);
  const first = (part === 'signature' ? plain.add(odd) : plain).toBytes();
  for (let at = AT; ; at++) {
    const text = body(encode(key), at);
    const challenge = number(sha512(join(first, key, 'globe-connect list v1\n', text))) % order;
    if (part === 'key' && challenge % 8n !== 0n) continue;
    let s = (once + challenge * scalar) % order;
    const last = new Uint8Array(32).map(() => {
      const byte = Number(s & 255n);
      s >>= 8n;
      return byte;
    });
    return { body: text, sig: encode(join(first, last)) };
  }
}

type Bad = { name: string; problem: Problem; entries: unknown[] };

function lists() {
  const one = list().add(phone, phone);
  const three = list().add(phone, phone).add(computer, phone).add(server, computer);
  const gone = list().add(computer, computer).add(phone, computer).add(server, phone);
  gone.remove(computer, phone).remove(server, server);
  const several = list().add(phone, phone).add(computer, phone).add(server, computer);
  several.add(tablet, computer).remove([computer, tablet], phone);
  // 197 entries and one device, then the last add that fits, and all that go.
  const packed = list().add(phone, phone);
  while (packed.entries.length < 197) {
    const passing = member(`Test server ${packed.entries.length}`, 'server');
    packed.add(passing, phone).remove(passing, phone);
  }
  packed.add(tablet, phone);
  const emptied = [
    ...packed.entries,
    signEntry(packed.state, { remove: [phone.device.id, tablet.device.id] }, phone.keys, AT),
  ];
  const crowd = list().add(phone, phone);
  for (let n = 1; n < 32; n++) crowd.add(member(`Test computer ${n}`, 'computer'), phone);
  const everybody = { remove: crowd.state.devices.map((device) => device.id) };
  crowd.change(everybody, phone);
  const good = [
    { name: 'the first phone', entries: one.entries },
    { name: 'a phone, a computer and a server', entries: three.entries },
    { name: 'a computer first, and two that leave again', entries: gone.entries },
    { name: 'a removal of two at once', entries: several.entries },
    { name: 'the last add that leaves room to remove all', entries: emptied },
    { name: 'a removal of all 32', entries: crowd.entries },
  ].map(({ name, entries }) => {
    const state = entries.reduce<ListState | null>((state, entry) => {
      const checked = checkEntry(state, entry);
      return checked.ok ? checked.state : null;
    }, null)!;
    return { name, entries, hashes: state.hashes, devices: state.devices };
  });

  // Every bad list is good up to its last entry.
  const base = () => list().add(phone, phone).add(computer, phone).add(server, phone);
  const bad: Bad[] = [];
  const next = base();
  const fields = {
    v: 1,
    n: 3,
    prev: next.state.hashes[2],
    at: AT,
    by: phone.device.id,
    add: tablet.device,
  };
  const spoil = (
    name: string,
    problem: Problem,
    change: Record<string, unknown> | ((text: string) => string),
    by = phone,
  ) => {
    const text =
      typeof change === 'function'
        ? change(JSON.stringify(fields))
        : JSON.stringify({ ...fields, ...change });
    bad.push({ name, problem, entries: [...next.entries, signText(text, by)] });
  };
  const last = (name: string, problem: Problem, entry: unknown) =>
    bad.push({ name, problem, entries: [...next.entries, entry] });
  const sound = signText(JSON.stringify(fields), phone);

  last('not an entry', 'malformed', 'entry');
  spoil('a body that is not JSON', 'malformed', () => '{"v":1');
  spoil('no time', 'malformed', { at: undefined });
  spoil('a time that is text', 'malformed', { at: '0' });
  spoil('a place written as 3.0', 'malformed', (text) => text.replace('"n":3', '"n":3.0'));
  spoil('a kind that does not exist', 'malformed', { add: { ...tablet.device, kind: 'watch' } });
  spoil('a field written twice', 'repeated_field', (text) => text.replace('"n":3', '"n":3,"n":3'));
  spoil('a field written twice, once escaped', 'repeated_field', (text) =>
    text.replace('"kind":"phone"', '"kind":"phone","kin\\u0064":"phone"'),
  );
  spoil('an unknown field', 'unknown_field', { admin: true });
  spoil('an unknown field in add', 'unknown_field', { add: { ...tablet.device, admin: true } });
  last('an unknown field beside body and sig', 'unknown_field', { ...sound, by: phone.device.id });
  spoil('another spelling of an id', 'encoding', {
    add: { ...tablet.device, id: respelled(tablet.device.id) },
  });
  spoil('a hash with padding', 'encoding', { prev: `${fields.prev}=` });
  last('another spelling of a signature', 'encoding', { ...sound, sig: respelled(sound.sig) });
  spoil('a newer version', 'newer', { v: 2, shape: 'unknown' });
  spoil('a body over 2048 bytes', 'too_long', (text) => text + ' '.repeat(2049 - text.length));
  spoil('the wrong place', 'wrong_number', { n: 4 });
  spoil('the hash of another entry', 'wrong_prev', { prev: next.state.hashes[1] });
  spoil('both add and remove', 'not_one_change', { remove: [computer.device.id] });
  spoil('neither add nor remove', 'not_one_change', { add: undefined });
  spoil('a name that turns text around', 'bad_name', {
    add: { ...tablet.device, name: 'Test \u202etablet' },
  });
  spoil('a name with a new line', 'bad_name', { add: { ...tablet.device, name: 'Test\ntablet' } });
  spoil('a name of 65 characters', 'bad_name', { add: { ...tablet.device, name: 'x'.repeat(65) } });
  spoil('an empty name', 'bad_name', { add: { ...tablet.device, name: '' } });
  spoil('signed by nobody on the list', 'signer_not_listed', { by: stranger.device.id }, stranger);
  spoil('a server that adds', 'server_signer', { by: server.device.id }, server);
  spoil(
    'a server that removes another',
    'server_signer',
    { by: server.device.id, add: undefined, remove: [computer.device.id] },
    server,
  );
  spoil(
    'a server that removes itself and another',
    'server_signer',
    { by: server.device.id, add: undefined, remove: [server.device.id, computer.device.id] },
    server,
  );
  spoil('an id that was used', 'used_key', { add: { ...tablet.device, id: computer.device.id } });
  spoil('a channel key that was used', 'used_key', {
    add: { ...tablet.device, channel: computer.device.channel },
  });
  const removes = (name: string, problem: Problem, remove: unknown) =>
    spoil(name, problem, { add: undefined, remove });
  removes('removes a stranger', 'remove_not_listed', [stranger.device.id]);
  removes('removes a device and a stranger', 'remove_not_listed', [
    computer.device.id,
    stranger.device.id,
  ]);
  removes('removes a device twice', 'malformed', [computer.device.id, computer.device.id]);
  removes('removes nobody', 'malformed', []);
  removes('removes with a text and no list', 'malformed', computer.device.id);
  removes('removes a number', 'malformed', [7]);
  removes('removes another spelling of an id', 'encoding', [respelled(computer.device.id)]);
  removes(
    'removes more than 32',
    'malformed',
    Array.from({ length: 33 }, (_, n) => member(`Test computer ${n}`, 'computer').device.id),
  );
  spoil('signed by another key than `by`', 'bad_signature', {}, computer);
  last('a signature with s not reduced', 'bad_signature', { ...sound, sig: malleable(sound.sig) });
  last(
    'a signature outside the group',
    'bad_signature',
    outsideGroup('signature', (by, at) => JSON.stringify({ ...fields, by, at }), phone),
  );
  const crooked = outsideGroup(
    'key',
    (by, at) => JSON.stringify({ ...fields, n: 0, prev: null, at, by, add: { ...phone.device, id: by } }),
    phone,
  );
  bad.push({ name: 'a key outside the group', problem: 'bad_key', entries: [crooked] });

  const left = base().remove(computer, phone);
  bad.push({
    name: 'signed by a removed device',
    problem: 'signer_not_listed',
    entries: [...left.entries, signEntry(left.state, { add: tablet.device }, computer.keys, AT)],
  });
  bad.push({
    name: 'a removed device that comes back with its keys',
    problem: 'used_key',
    entries: [...left.entries, signEntry(left.state, { add: computer.device }, phone.keys, AT)],
  });
  const firstBy = (name: string, who: Member, by: Member) =>
    bad.push({
      name,
      problem: 'first_entry',
      entries: [signEntry(null, { add: who.device }, by.keys, AT)],
    });
  firstBy('a server first', server, server);
  firstBy('a first entry that adds another', computer, phone);

  const full = list().add(phone, phone);
  for (let n = 1; n < 32; n++) full.add(member(`Test computer ${n}`, 'computer'), phone);
  bad.push({
    name: 'a 33rd device',
    problem: 'too_many_devices',
    entries: [...full.entries, signEntry(full.state, { add: tablet.device }, phone.keys, AT)],
  });
  // 197 entries and two devices after a removal of two: one more would make 201.
  const long = list().add(phone, phone).add(tablet, phone).add(stranger, phone);
  long.remove([tablet, stranger], phone);
  while (long.entries.length < 196) {
    const passing = member(`Test server ${long.entries.length}`, 'server');
    long.add(passing, phone).remove(passing, phone);
  }
  long.add(computer, phone);
  bad.push({
    name: 'an add that leaves no room to remove all',
    problem: 'too_many_entries',
    entries: [...long.entries, signEntry(long.state, { add: server.device }, phone.keys, AT)],
  });
  return { good, bad };
}

function merges() {
  const start = () => list().add(phone, phone).add(computer, phone);
  const have = start().add(server, phone).remove(computer, phone);
  const all = have.entries;
  const twin = start().add(tablet, computer);
  const other = list().add(stranger, stranger);
  const junk = signText(twin.entries[2]!.body, stranger);
  const after = start().add(server, phone).remove(computer, phone).add(tablet, phone);
  const next = after.entries[4]!;
  const cases: [string, Entry[], Entry[], string][] = [
    ['the same list', all, all, 'ok'],
    ['a shorter list without the newest removal', all, all.slice(0, 3), 'ok'],
    ['a longer list', all.slice(0, 2), all, 'ok'],
    ['only what is new', all, [next], 'ok'],
    ['nothing', all, [], 'ok'],
    ['another entry at a known place, signed by a key of the list', all, twin.entries, 'forked'],
    ['another entry at a known place that nobody signed well', all, [junk], 'bad_signature'],
    ['another first entry', all, other.entries, 'other_list'],
    ['a gap', all.slice(0, 2), [next], 'wrong_number'],
  ];
  return cases.map(([name, have, theirs, result]) => ({
    name,
    have,
    theirs,
    result,
    // How long the list is afterwards.
    ...(result === 'ok' ? { length: have.length + added(have, theirs) } : {}),
  }));
}

/** How many of `theirs` are past the end of `have`, when both are one list. */
function added(have: Entry[], theirs: Entry[]): number {
  return theirs.filter((entry) => !have.some((mine) => mine.body === entry.body)).length;
}

function joins() {
  const first = list().add(phone, phone).state.hashes[0]!;
  const named = (name: string, kind: Kind) => member(name, kind, `join ${kind} ${name}`).device;
  const cases: [string, Device, string][] = [
    ['a computer', computer.device, phone.device.id],
    ['a server, approved by a computer', server.device, computer.device.id],
    ['a name with accents', named('T\u00e9l\u00e9phone de test \u{1f4f1}', 'phone'), phone.device.id],
    ['a name of 256 bytes', named('\u{1f4bb}'.repeat(64), 'computer'), phone.device.id],
  ];
  return cases.map(([name, device, approver]) => {
    const random = fixedRandom(`nonces ${name}`);
    const nonceN = random(32);
    const nonceA = random(32);
    const code = codeOf({ nonceN, nonceA, device, approver, first });
    return {
      name,
      device,
      approver,
      first,
      nonceN: encode(nonceN),
      nonceA: encode(nonceA),
      commit: commitOf(nonceN, device),
      code,
      shown: showCode(code),
    };
  });
}

function relay() {
  const account = encode(hash('fixture account'));
  const host = 'relay.example';
  const open = `/v1/open/${computer.device.id}`;
  const signed = (path: string, who: Member, host_ = host) => ({
    host: host_,
    path,
    account,
    id: who.device.id,
    at: AT,
    header: deviceAuthorization({ host: host_, path, account, device: who.keys, at: AT }),
  });
  const good = [
    signed('/v1/device?serves=1', computer),
    signed(open, phone),
    signed('/v1/accept/c3RyZWFtLWZpeHR1cmU', computer, '127.0.0.1:8787'),
  ];
  const sound = good[1]!;
  const bad = [
    { name: 'another host', ...sound, host: 'other.example' },
    { name: 'another path', ...sound, path: '/v1/device?serves=0' },
    { name: 'another time', ...sound, header: sound.header.replace(`.${AT}.`, `.${AT + 1}.`) },
    { name: 'another account', ...sound, header: sound.header.replace(account, respelled(account)) },
    { name: 'another device', ...sound, header: sound.header.replace(sound.id, server.device.id) },
    { name: 'no signature', ...sound, header: `Globe ${account}.${sound.id}.${AT}` },
  ];
  return { good, bad };
}

/** Every file, by name. */
export function fixtures(): Record<string, string> {
  const about = 'Written by mobile/test/connect-fixtures.ts. Every key here is made up.';
  const file = (value: object) => `${JSON.stringify({ about, ...value }, null, 2)}\n`;
  const devices = Object.fromEntries(
    Object.entries({ phone, computer, server, tablet, stranger }).map(
      ([name, { device, keys }]) => [
        name,
        {
          ...device,
          signSecret: encode(keys.signSecret),
          channelSecret: encode(keys.channelSecret),
        },
      ],
    ),
  );
  return {
    'devices.json': file({ devices }),
    'lists.json': file(lists()),
    'merges.json': file({ cases: merges() }),
    'joins.json': file({ rounds: joins() }),
    'relay.json': file(relay()),
  };
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  mkdirSync(FOLDER, { recursive: true });
  for (const [name, text] of Object.entries(fixtures())) writeFileSync(new URL(name, FOLDER), text);
}
