// The signed list of the devices that belong together: "The device list" in
// `docs/globe-connect.md`. An entry is checked against the state that the
// entries before it left, so each one is checked once.

import { ed25519, x25519 } from '@noble/curves/ed25519.js';
import { decode, encode, hash, join, type Random } from './bytes.ts';

export type Kind = 'phone' | 'computer' | 'server';
export type Device = { id: string; channel: string; kind: Kind; name: string };
/** The exact text that was signed, and the signature. */
export type Entry = { body: string; sig: string };
/** `remove` takes devices off in one entry, so that none can act before the next goes. */
export type Change = { add: Device } | { remove: string[] };
export type Body = {
  v: 1;
  n: number;
  prev: string | null;
  at: number;
  by: string;
} & ({ add: Device; remove?: never } | { remove: string[]; add?: never });

/** What the checks of a list leave behind. Plain JSON, to be saved with it. */
export type ListState = {
  /** The hash of every entry, at its place. The first names the list. */
  hashes: string[];
  devices: Device[];
  /** Every `id` and `channel` that was ever added. */
  ids: string[];
  channels: string[];
};

export type Problem =
  | 'malformed'
  | 'repeated_field'
  | 'unknown_field'
  | 'encoding'
  | 'newer'
  | 'too_long'
  | 'too_many_entries'
  | 'wrong_number'
  | 'wrong_prev'
  | 'not_one_change'
  | 'bad_key'
  | 'bad_name'
  | 'first_entry'
  | 'signer_not_listed'
  | 'server_signer'
  | 'used_key'
  | 'remove_not_listed'
  | 'too_many_devices'
  | 'bad_signature';

/** `entries` counts the devices too, so that there is always room to remove everybody. */
export const LIMITS = { bodyBytes: 2048, entries: 200, devices: 32, nameChars: 64 };

const LABEL = 'globe-connect list v1\n';
// Control characters, characters that change the direction of text or break a
// line, and halves of a character, which have no UTF-8.
const UNSEEMLY = /[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069\ud800-\udfff]/u;

export function isName(name: unknown): name is string {
  if (typeof name !== 'string' || name === '' || UNSEEMLY.test(name)) return false;
  return [...name].length <= LIMITS.nameChars;
}

type Fields = Record<string, unknown>;
type Found<T> = { ok: true; value: T } | { ok: false; problem: Problem };
const bad = (problem: Problem) => ({ ok: false, problem }) as const;
const good = <T>(value: T) => ({ ok: true, value }) as const;

/** `value` as an object with no field but `names`. */
function fields(value: unknown, names: string[]): Found<Fields> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return bad('malformed');
  if (Object.keys(value).some((key) => !names.includes(key))) return bad('unknown_field');
  return good(value as Fields);
}

/** A binary value of `length` bytes in its one spelling. */
function binary(value: unknown, length: number): Found<string> {
  if (typeof value !== 'string') return bad('malformed');
  return decode(value, length) ? good(value) : bad('encoding');
}

/** The devices that go: at least one, and nobody twice. */
function readIds(value: unknown): Found<string[]> {
  if (!Array.isArray(value) || value.length === 0 || value.length > LIMITS.devices) {
    return bad('malformed');
  }
  for (const item of value) {
    const id = binary(item, 32);
    if (!id.ok) return id;
  }
  return new Set(value).size === value.length ? good(value) : bad('malformed');
}

/** Whether these bytes are a point of the group that keys and signatures come from. */
function isProperPoint(bytes: Uint8Array): boolean {
  try {
    const point = ed25519.Point.fromBytes(bytes);
    return !point.is0() && point.isTorsionFree();
  } catch {
    return false;
  }
}

export function readDevice(value: unknown): Found<Device> {
  const found = fields(value, ['id', 'channel', 'kind', 'name']);
  if (!found.ok) return found;
  const { kind, name } = found.value;
  const id = binary(found.value.id, 32);
  if (!id.ok) return id;
  if (!isProperPoint(decode(id.value, 32)!)) return bad('bad_key');
  const channel = binary(found.value.channel, 32);
  if (!channel.ok) return channel;
  if (kind !== 'phone' && kind !== 'computer' && kind !== 'server') return bad('malformed');
  if (typeof name !== 'string') return bad('malformed');
  if (!isName(name)) return bad('bad_name');
  return good({ id: id.value, channel: channel.value, kind, name });
}

/**
 * What `JSON.parse` hides and another reader would not: a field written twice,
 * and a number that is not written as a whole number. `text` is valid JSON.
 */
function spelling(text: string): { repeated: boolean; inexact: boolean } {
  const tokens = text.match(/"(?:[^"\\]|\\.)*"|-?\d[\d.eE+-]*|[{}[\]:]/g) ?? [];
  const open: (Set<string> | null)[] = [];
  let repeated = false;
  let inexact = false;
  tokens.forEach((token, at) => {
    if (token === '{') open.push(new Set());
    else if (token === '[') open.push(null);
    else if (token === '}' || token === ']') open.pop();
    else if (token[0] === '"') {
      const names = open.at(-1);
      if (!names || tokens[at + 1] !== ':') return;
      const name = JSON.parse(token) as string;
      repeated ||= names.has(name);
      names.add(name);
    } else if (token !== ':') inexact ||= !/^(0|[1-9]\d*)$/.test(token);
  });
  return { repeated, inexact };
}

type Read = { entry: Entry; body: Body; hash: string };

/** An entry on its own: everything but its place in a list and its signature. */
function readEntry(value: unknown): Found<Read> {
  const pair = fields(value, ['body', 'sig']);
  if (!pair.ok) return pair;
  const { body: text, sig } = pair.value;
  if (typeof text !== 'string' || typeof sig !== 'string') return bad('malformed');
  if (!decode(sig, 64)) return bad('encoding');
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    return bad('malformed');
  }
  const written = spelling(text);
  if (written.repeated) return bad('repeated_field');
  const version = (parsed as Fields | null)?.v;
  if (typeof version === 'number' && version > 1) return bad('newer');
  if (join(text).length > LIMITS.bodyBytes) return bad('too_long');

  const found = fields(parsed, ['v', 'n', 'prev', 'at', 'by', 'add', 'remove']);
  if (!found.ok) return found;
  const { v, n, at, add, remove } = found.value;
  if (written.inexact || v !== 1 || !Number.isSafeInteger(n) || !Number.isSafeInteger(at)) {
    return bad('malformed');
  }
  const prev = found.value.prev === null ? good(null) : binary(found.value.prev, 32);
  if (!prev.ok) return prev;
  const by = binary(found.value.by, 32);
  if (!by.ok) return by;
  if ((add === undefined) === (remove === undefined)) return bad('not_one_change');
  const change = add !== undefined ? readDevice(add) : readIds(remove);
  if (!change.ok) return change;

  const head = { v: 1 as const, n: n as number, prev: prev.value, at: at as number, by: by.value };
  const body: Body =
    Array.isArray(change.value)
      ? { ...head, remove: change.value }
      : { ...head, add: change.value };
  return good({ entry: { body: text, sig }, body, hash: encode(hash(text)) });
}

function isSigned({ entry, body }: Read): boolean {
  const signature = decode(entry.sig, 64)!;
  const key = decode(body.by, 32)!;
  // Every reader must agree about the same bytes, or a device could split the
  // list. RFC 8032 lets them differ about points of other groups, so none pass.
  // `readDevice` looked at the key when it was added.
  if (!isProperPoint(signature.subarray(0, 32))) return false;
  return ed25519.verify(signature, join(LABEL, entry.body), key, { zip215: false });
}

export type Checked = { ok: true; state: ListState } | { ok: false; problem: Problem };

/** The state after `entry`, or why it can't follow `state`. `null` is no list yet. */
export function checkEntry(state: ListState | null, entry: unknown): Checked {
  const read = readEntry(entry);
  if (!read.ok) return read;
  const { body } = read.value;
  const before = state ?? { hashes: [], devices: [], ids: [], channels: [] };
  const n = before.hashes.length;
  if (body.n !== n) return bad('wrong_number');
  if (body.prev !== (before.hashes[n - 1] ?? null)) return bad('wrong_prev');

  if (n === 0) {
    if (body.add?.id !== body.by || body.add.kind === 'server') return bad('first_entry');
  } else {
    const signer = before.devices.find((device) => device.id === body.by);
    if (!signer) return bad('signer_not_listed');
    const leaves = body.remove?.length === 1 && body.remove[0] === signer.id;
    if (signer.kind === 'server' && !leaves) return bad('server_signer');
  }
  const { add, remove } = body;
  if (add) {
    if (before.ids.includes(add.id) || before.channels.includes(add.channel)) return bad('used_key');
    if (before.devices.length >= LIMITS.devices) return bad('too_many_devices');
    if (n + 1 + before.devices.length + 1 > LIMITS.entries) return bad('too_many_entries');
  } else if (!remove.every((id) => before.devices.some((device) => device.id === id))) {
    return bad('remove_not_listed');
  }
  if (!isSigned(read.value)) return bad('bad_signature');

  return {
    ok: true,
    state: {
      hashes: [...before.hashes, read.value.hash],
      devices: add
        ? [...before.devices, add]
        : before.devices.filter((device) => !remove.includes(device.id)),
      ids: add ? [...before.ids, add.id] : before.ids,
      channels: add ? [...before.channels, add.channel] : before.channels,
    },
  };
}

/** A whole list, from its first entry. */
export function checkList(entries: unknown): Checked {
  if (!Array.isArray(entries) || entries.length === 0) return bad('malformed');
  let state: ListState | null = null;
  for (const entry of entries) {
    const checked: Checked = checkEntry(state, entry);
    if (!checked.ok) return checked;
    state = checked.state;
  }
  return { ok: true, state: state! };
}

export type Merged =
  | { ok: true; state: ListState; added: Entry[] }
  /**
   * `forked`: a key of this list signed two lists. Stop, and offer to join again.
   * `other_list`: another first entry, as after a start again. Refuse it.
   */
  | { ok: false; problem: Problem | 'forked' | 'other_list' };

/**
 * What the relay or another device sent, on top of what this device holds: the
 * whole list, or the entries from some place on. A shorter list adds nothing.
 */
export function mergeList(state: ListState, theirs: unknown): Merged {
  if (!Array.isArray(theirs)) return bad('malformed');
  let next = state;
  const added: Entry[] = [];
  for (const value of theirs) {
    const read = readEntry(value);
    if (!read.ok) return read;
    const { body } = read.value;
    const known = next.hashes[body.n];
    if (known === read.value.hash) continue;
    if (known !== undefined) {
      // Junk from the relay must not end Globe Connect for good. Only an entry
      // that somebody really signed shows that there is a second list.
      if (!isSigned(read.value)) return bad('bad_signature');
      if (body.n === 0) return { ok: false, problem: 'other_list' };
      if (!next.ids.includes(body.by)) return bad('signer_not_listed');
      return { ok: false, problem: 'forked' };
    }
    const checked = checkEntry(next, value);
    if (!checked.ok) return checked;
    next = checked.state;
    added.push(read.value.entry);
  }
  return { ok: true, state: next, added };
}

/** The two key pairs of a device. New ones each time it joins. */
export type Keys = { id: string; channel: string; signSecret: Uint8Array; channelSecret: Uint8Array };

export function makeKeys(random: Random): Keys {
  const signSecret = random(32);
  const channelSecret = random(32);
  return {
    id: encode(ed25519.getPublicKey(signSecret)),
    channel: encode(x25519.getPublicKey(channelSecret)),
    signSecret,
    channelSecret,
  };
}

/** The entry that makes `change` after `state`, signed by `by`. Check it before use. */
export function signEntry(
  state: ListState | null,
  change: Change,
  by: { id: string; signSecret: Uint8Array },
  at: number,
): Entry {
  const added = 'add' in change ? change.add : undefined;
  const body = JSON.stringify({
    v: 1,
    n: state?.hashes.length ?? 0,
    prev: state?.hashes.at(-1) ?? null,
    at,
    by: by.id,
    ...(added
      ? { add: { id: added.id, channel: added.channel, kind: added.kind, name: added.name } }
      : { remove: (change as { remove: string[] }).remove }),
  });
  return { body, sig: encode(ed25519.sign(join(LABEL, body), by.signSecret)) };
}
