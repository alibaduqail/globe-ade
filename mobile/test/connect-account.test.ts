import assert from 'node:assert/strict';
import test from 'node:test';
import { CONNECT_KEY, createAccount } from '../src/connect/account.ts';
import { signEntry, type Device, type Entry, type Keys } from '../src/connect/list.ts';
import { approvals } from '../src/connect/membership.ts';
import { relayAddress } from '../src/connect/relay.ts';
import { accountTrouble } from '../src/present-connect.ts';
import { memoryStore, type Store } from '../src/storage.ts';
import { computer, list as newList, phone as other, server, signText, tablet } from './connect-fixtures.ts';
import { ACCOUNT, fakeRelay, type FakeRelay } from './fake-relay.ts';
import { fakeClock, settle } from './support.ts';

type Options = {
  relay?: FakeRelay;
  secrets?: Map<string, string>;
  store?: Store;
  clock?: ReturnType<typeof fakeClock>;
  random?: string;
};

/** This phone, on `relay`. The same `secrets` again is the app after a restart. */
function rig(options: Options = {}) {
  const relay = options.relay ?? fakeRelay();
  const secrets = options.secrets ?? new Map<string, string>();
  const clock = options.clock ?? fakeClock();
  relay.now = clock.now;
  let pauses = 0;
  let reopened = 0;
  const deps = relay.deps(options.random);
  const account = createAccount(
    {
      clock,
      random: () => 0,
      secrets: options.store ?? memoryStore(secrets),
      relay: { ...deps, pause: async () => void pauses++ },
    },
    { changed() {}, reopen: () => void reopened++ },
  );
  account.start();
  const self = {
    relay,
    secrets,
    clock,
    account,
    actions: account.actions,
    pauses: () => pauses,
    reopened: () => reopened,
    state: <P extends string>(phase: P) => {
      const state = account.state();
      assert.equal(state.phase, phase, JSON.stringify(state));
      return state as Extract<typeof state, { phase: P }>;
    },
    joining<S extends string>(step: S) {
      const state = self.state('joining');
      assert.equal(state.step, step, JSON.stringify(state));
      return state as Extract<typeof state, { step: S }>;
    },
    /** The person goes through the browser, and the phone looks again. */
    async throughBrowser() {
      const { url } = self.joining('signing_in');
      relay.signedIn.add(new URL(url).searchParams.get('c')!);
      clock.advance(2_000);
      await settle();
    },
    async signIn(name = 'This phone') {
      self.actions.signIn(name);
      await settle();
      await self.throughBrowser();
    },
    /** The connection breaks and comes back. */
    async reconnect() {
      relay.cut();
      await settle();
      clock.advance(1_000);
      await settle();
    },
    self(): Device {
      return account.state().phase === 'joined'
        ? self.state('joined').devices.find((device) => device.self)!
        : (JSON.parse(secrets.get(CONNECT_KEY)!).keys as Device);
    },
  };
  return self;
}

/** This phone on an account of its own. */
async function joined(options: Options = {}) {
  const r = rig(options);
  await r.signIn();
  r.state('joined');
  return r;
}

test('an address has to be safe, except on this computer during development', () => {
  assert.equal(relayAddress('https://relay.example'), 'https://relay.example');
  assert.equal(relayAddress('https://relay.example:8443/'), 'https://relay.example:8443');
  assert.equal(relayAddress('http://127.0.0.1:8787', true), 'http://127.0.0.1:8787');
  assert.equal(relayAddress('http://localhost:8787', true), 'http://localhost:8787');
  for (const bad of ['', 'relay.example', 'http://relay.example', 'http://127.0.0.1:8787']) {
    assert.equal(relayAddress(bad), null, bad);
  }
  for (const bad of ['http://relay.example', 'http://localhost.example', 'https://a@b/', 'https://a/b']) {
    assert.equal(relayAddress(bad, true), null, bad);
  }
});

test('without an address there is no Globe Connect', () => {
  const secrets = memoryStore();
  const deps = { ...fakeRelay().deps(), address: '' };
  const on = { changed() {}, reopen() {} };
  const account = createAccount({ clock: fakeClock(), random: () => 0, secrets, relay: deps }, on);
  account.start();
  account.actions.signIn('This phone');
  assert.deepEqual(account.state(), { phase: 'unavailable' });
  assert.equal(secrets.get(CONNECT_KEY), null);
});

test('the first device signs in and starts the list', async () => {
  const r = rig();
  assert.deepEqual(r.account.state(), { phase: 'signed_out', notice: null });
  r.actions.signIn('My\nphone ');
  await settle();
  const { url, signedIn } = r.joining('signing_in');
  assert.match(url, /^https:\/\/relay\.example\/sign-in\?c=[\w-]{43}&name=Myphone$/);
  assert.equal(signedIn, false);
  assert.ok(!url.includes(JSON.parse(r.secrets.get(CONNECT_KEY)!).ticket), 'the ticket stays here');
  await r.throughBrowser();

  const { who, connection, devices, requests } = r.state('joined');
  assert.equal(who, 'octocat');
  assert.deepEqual(connection, { phase: 'connected' });
  assert.deepEqual(requests, []);
  assert.equal(devices.length, 1);
  assert.equal(devices[0]!.name, 'Myphone');
  assert.equal(devices[0]!.self, true);
  assert.equal(r.relay.list.state.devices[0]!.id, devices[0]!.id);

  const again = rig({ relay: r.relay, secrets: r.secrets, clock: r.clock });
  await settle();
  assert.deepEqual(again.state('joined'), r.state('joined'));
});

test('a sign-in that never happens ends, and looks every two seconds until then', async () => {
  const r = rig();
  r.actions.signIn('This phone');
  for (let at = 0; at < 5; at++) {
    await settle();
    r.clock.advance(2_000);
  }
  await settle();
  assert.deepEqual(r.relay.log, Array(6).fill('ask /v1/join'));
  r.clock.advance(15 * 60_000);
  await settle();
  r.clock.advance(2_000);
  await settle();
  assert.equal(r.state('signed_out').notice?.code, 'expired');
  assert.equal(r.secrets.size, 0);
  assert.equal(r.clock.pending(), 0);
});

/** An account with one phone, `other`, which can approve. */
async function asking(options: Options = {}) {
  const relay = fakeRelay();
  relay.list.add(other, other).add(computer, other);
  const r = rig({ relay, ...options });
  const approver = relay.device(other);
  await r.signIn();
  const { who, approvers } = r.joining('waiting');
  assert.deepEqual([who, approvers], ['octocat', ['Test phone', 'Test computer']]);
  const [request] = approver.look();
  assert.equal(request!.device.name, 'This phone');
  assert.equal(request!.code, null);
  return {
    ...r,
    approver,
    /** The person opens the request on the other device. */
    async open() {
      const latest = approver.look().at(-1)!.join;
      approver.approver.close(latest);
      approver.send(approver.approver.open(latest)!);
      await settle();
      const shown = approver.look().find((one) => one.join === latest)!;
      return { code: shown.code!, approve: () => approver.append({ add: shown.device }) };
    },
  };
}

test('joining: the same code on both, confirmed here and approved there', async () => {
  const r = await asking();
  const { code, approve } = await r.open();
  const shown = r.joining('compare');
  assert.equal(shown.code.replace(' ', ''), code);
  assert.match(shown.code, /^\d{3} \d{3}$/);
  assert.deepEqual([shown.by, shown.approved], ['Test phone', false]);
  r.actions.confirm(shown.round);
  assert.equal(r.joining('confirmed').who, 'octocat');
  approve();
  await settle();
  const { devices } = r.state('joined');
  assert.deepEqual(
    devices.map(({ name, self, online, approved }) => [name, self, online, approved.length]),
    [
      ['Test phone', false, null, 2],
      ['Test computer', false, false, 0],
      ['This phone', true, null, 0],
    ],
  );
});

test('joining: approved there first, and nothing is accepted before the word here', async () => {
  const r = await asking();
  const { approve } = await r.open();
  approve();
  await settle();
  const shown = r.joining('compare');
  assert.equal(shown.approved, true);
  assert.deepEqual(r.account.computers(), []);
  r.actions.confirm(shown.round);
  r.state('joined');
});

test('joining: codes that differ end it, and the keys go', async () => {
  const r = await asking();
  await r.open();
  r.joining('compare');
  r.actions.differ();
  const { notice } = r.state('signed_out');
  assert.equal(notice?.code, 'codes_differ');
  assert.match(notice.message, /remove this phone on the other device/);
  assert.equal(r.secrets.size, 0);
});

test('joining: the other device refuses', async () => {
  const r = await asking();
  const [request] = r.approver.look();
  r.approver.send(r.approver.approver.refuse(request!.join));
  await settle();
  const { notice } = r.state('signed_out');
  assert.equal(notice?.code, 'refused');
  assert.match(notice.message, /Sign in again/);
});

test('joining: an account that too many asked to join says when to try again', async () => {
  const relay = fakeRelay();
  relay.list.add(other, other);
  relay.full = true;
  const r = rig({ relay });
  await r.signIn();
  assert.match(r.state('signed_out').notice!.message, /Too many requests to join/);
  assert.equal(r.clock.pending(), 0);
});

test('joining: an app that was killed after the code was confirmed is on the list', async () => {
  const r = await asking();
  const { approve } = await r.open();
  r.actions.confirm(r.joining('compare').round);
  r.relay.down = true;
  r.relay.cut();
  approve();
  r.relay.down = false;
  const again = rig({ relay: r.relay, secrets: r.secrets, clock: r.clock, random: 'later' });
  await settle();
  again.state('joined');
});

/** The device that joins, as this phone saved it. */
async function deviceOf(secrets: Map<string, string>): Promise<Device> {
  const { keys, name } = JSON.parse(secrets.get(CONNECT_KEY)!);
  return { id: keys.id, channel: keys.channel, kind: 'phone', name };
}

test('joining: killed before a code was compared, it is not taken for confirmed', async () => {
  const r = await asking();
  await r.open();
  r.relay.cut();
  r.relay.list.change({ add: await deviceOf(r.secrets) }, other);
  const again = rig({ relay: r.relay, secrets: r.secrets, clock: r.clock, random: 'later' });
  await settle();
  const shown = again.joining('compare');
  assert.equal(shown.approved, true);
  assert.equal(shown.code, r.joining('compare').code);
});

test('joining: a list that adds this phone without a code of this phone is refused', async () => {
  const r = await asking();
  r.relay.list.change({ add: await deviceOf(r.secrets) }, computer);
  r.relay.cut();
  r.clock.advance(5_000);
  await settle();
  r.clock.advance(5_000);
  await settle();
  assert.equal(r.state('signed_out').notice?.code, 'not_approved');
});

test('joining: killed after the relay took the first entry', async () => {
  const relay = fakeRelay();
  const secrets = new Map<string, string>();
  const r = rig({ relay, secrets });
  r.actions.signIn('This phone');
  const before = new Map(secrets);
  await settle();
  await r.throughBrowser();
  r.state('joined');
  const again = rig({ relay, secrets: before, clock: r.clock });
  await settle();
  assert.equal(again.state('joined').devices.length, 1);
});

test('joining: an account that every device has left has nobody to approve', async () => {
  const relay = fakeRelay();
  relay.list.add(other, other).change({ remove: [other.device.id] }, other);
  const r = rig({ relay });
  await r.signIn();
  assert.deepEqual(r.joining('waiting').approvers, []);
  r.actions.startAgain();
  await settle();
  assert.deepEqual(r.state('joined').devices.map((one) => one.name), ['This phone']);
});

test('start again: this phone becomes the first device of a new list', async () => {
  const r = await asking();
  r.actions.startAgain();
  await settle();
  assert.deepEqual(r.state('joined').devices.map((one) => one.name), ['This phone']);
  assert.equal(r.relay.list.entries.length, 1);
});

test('a key that can not be saved ends the sign-in before anything is sent', async () => {
  const relay = fakeRelay();
  const full = memoryStore();
  full.set = () => {
    throw new Error('full');
  };
  const r = rig({ relay, store: full });
  r.actions.signIn('This phone');
  assert.equal(r.state('signed_out').notice?.code, 'could_not_save');
  assert.deepEqual(relay.log, []);
});

/** `who` asks to join the account that this phone is on. */
async function requestOf(r: Awaited<ReturnType<typeof joined>>) {
  const second = rig({ relay: r.relay, clock: r.clock, random: 'second' });
  await second.signIn('Second phone');
  const [request] = r.state('joined').requests;
  assert.ok(request);
  return { second, request };
}

test('approving: a request that was open has to be opened again after the connection was lost', async () => {
  const r = await joined();
  const { request } = await requestOf(r);
  assert.equal(request.opened, false);
  r.actions.openRequest(request.id);
  await settle();
  const [open] = r.state('joined').requests;
  assert.deepEqual([open!.opened, open!.code === null], [true, false]);
  await r.reconnect();
  const [again] = r.state('joined').requests;
  assert.deepEqual([again!.device, again!.opened, again!.code], [request.device, false, null]);
});

test('approving: the code comes when the request is opened, and both see the same', async () => {
  const r = await joined();
  const { second, request } = await requestOf(r);
  assert.deepEqual([request.name, request.kind, request.code], ['Second phone', 'phone', null]);
  assert.equal((await r.actions.approve(request.id))?.code, 'gone', 'no code was compared');
  r.actions.openRequest(request.id);
  await settle();
  const { code } = r.state('joined').requests[0]!;
  const shown = second.joining('compare');
  assert.equal(shown.code, code);
  second.actions.confirm(shown.round);
  assert.equal(await r.actions.approve(request.id), null);
  await settle();
  second.state('joined');
  assert.deepEqual(
    r.state('joined').devices.map((one) => [one.name, one.approvedBy]),
    [
      ['This phone', null],
      ['Second phone', 'This phone'],
    ],
  );
});

test('approving: the code stays to be compared until the person closes it', async () => {
  const r = await joined();
  const { second, request } = await requestOf(r);
  r.actions.openRequest(request.id);
  await settle();
  const { code } = r.state('joined').requests[0]!;
  assert.equal(await r.actions.approve(request.id), null);
  await settle();
  const shown = second.joining('compare');
  assert.deepEqual([shown.approved, shown.by, shown.code], [true, 'This phone', code]);
  await r.reconnect();
  const { requests } = r.state('joined');
  assert.deepEqual(requests.map((one) => [one.code, one.approved]), [[code, true]]);
  assert.equal(await r.actions.remove(requests[0]!.device, [], 2), null, 'the codes were not the same');
  r.actions.closeRequest(request.id);
  assert.deepEqual(r.state('joined').requests, []);
});

test('approving: a request can be refused', async () => {
  const r = await joined();
  const { second, request } = await requestOf(r);
  r.actions.refuse(request.id);
  await settle();
  assert.equal(second.state('signed_out').notice?.code, 'refused');
  assert.deepEqual(r.state('joined').requests, []);
  assert.equal(r.relay.list.entries.length, 1);
});

/** This phone on a list with a computer and a server, that it added. */
async function household() {
  const r = await joined();
  assert.equal(r.relay.list.entries.length, 1);
  const me = { device: r.self(), keys: membersKeys(r.secrets) };
  r.relay.list.change({ add: computer.device }, me).change({ add: server.device }, me);
  await r.reconnect();
  assert.equal(r.state('joined').devices.length, 3);
  return { ...r, me };
}

function membersKeys(secrets: Map<string, string>): Keys {
  const { keys } = JSON.parse(secrets.get(CONNECT_KEY)!);
  const bytes = (text: string) => new Uint8Array(Buffer.from(text, 'base64url'));
  return {
    ...keys,
    signSecret: bytes(keys.signSecret),
    channelSecret: bytes(keys.channelSecret),
  };
}

test('removing: whoever the device lets in at the last moment goes in the same entry', async () => {
  const r = await household();
  const { entries } = r.state('joined');
  // The computer adds a tablet, and the relay is slow to say so.
  const entry = signEntry(r.relay.list.state, { add: tablet.device }, computer.keys, 5);
  r.relay.list.put(entry);
  const removing = r.actions.remove(computer.device.id, [], entries);
  r.relay.say(r.self().id, { type: 'entry', entry });
  assert.equal(await removing, null);
  assert.deepEqual(r.state('joined').devices.map((one) => one.name), ['This phone', 'Test server']);
  assert.equal(r.reopened(), 1);
  assert.equal(r.relay.list.entries.length, 5);
});

test('removing: both go at once, and one that was there before the question can stay', async () => {
  const both = await household();
  both.relay.device(computer).append({ add: tablet.device });
  await settle();
  const { entries } = both.state('joined');
  assert.equal(await both.actions.remove(computer.device.id, [tablet.device.id], entries), null);
  assert.equal(both.relay.list.entries.length, entries + 1);
  assert.deepEqual(both.relay.list.state.devices.map((one) => one.name), ['This phone', 'Test server']);

  const one = await household();
  one.relay.device(computer).append({ add: tablet.device });
  await settle();
  await one.actions.remove(computer.device.id, [], one.state('joined').entries);
  assert.deepEqual(
    one.relay.list.state.devices.map((each) => each.name),
    ['This phone', 'Test server', 'Test tablet'],
  );
});

test('a relay that says no or nothing never gets two entries for one place', async () => {
  const r = await household();
  const got: Entry[] = [];
  const answer = (what: 'conflict' | 'silence') => (entry: Entry) => {
    got.push(entry);
    return what;
  };
  r.relay.instead = answer('conflict');
  const refused = await r.actions.remove(computer.device.id, [], 3);
  assert.equal(refused?.code, 'conflict');
  assert.match(refused.message, /tries again/);
  assert.equal(got.length, 1, 'its word alone is no reason to try again');
  // The person tries something else, and the connection breaks before the answer.
  r.clock.advance(1_000);
  r.relay.instead = answer('silence');
  const second = r.actions.remove(server.device.id, [], 3);
  await settle();
  await r.reconnect();
  // Both wishes are kept, and show.
  assert.deepEqual([(await second)?.code, /tries again/.test((await second)!.message)], ['lost', true]);
  assert.deepEqual(r.state('joined').devices.map((one) => one.removing), [false, true, true]);
  assert.equal(got.length, 3);
  assert.deepEqual(new Set(got.map((entry) => entry.body)).size, 1);

  // The same after a restart. Both are done once the relay takes entries again.
  r.relay.instead = null;
  const again = rig({ relay: r.relay, secrets: r.secrets, clock: r.clock });
  await settle();
  assert.deepEqual(again.state('joined').devices.map((one) => one.name), ['This phone']);
  assert.equal(again.reopened(), 2);
  assert.equal(r.relay.list.entries[3]!.body, got[0]!.body);
  const kept = JSON.parse(r.secrets.get(CONNECT_KEY)!);
  assert.deepEqual([kept.signed, kept.removing], [undefined, []]);
});

test('a removal whose place somebody else took goes out again, also after a restart', async () => {
  const r = await household();
  const { entries } = r.state('joined');
  r.relay.instead = () => 'silence';
  const removing = r.actions.remove(computer.device.id, [], entries);
  await settle();
  // The answer never comes. Meanwhile the computer lets somebody in.
  r.relay.instead = null;
  r.relay.list.put(signEntry(r.relay.list.state, { add: tablet.device }, computer.keys, 5));
  r.relay.down = true;
  r.relay.cut();
  await settle();
  assert.match((await removing)!.message, /tries again/);
  r.account.setOnline(false);
  r.relay.down = false;

  const again = rig({ relay: r.relay, secrets: r.secrets, clock: r.clock });
  await settle();
  assert.deepEqual(r.relay.list.state.devices.map((one) => one.name), ['This phone', 'Test server']);
  assert.deepEqual(again.state('joined').devices.map((one) => one.removing), [false, false]);
  assert.equal(r.relay.list.entries.length, entries + 2);
});

test('what this phone let in is not named with the device that let this phone in', () => {
  const all = newList().add(computer, computer).add(other, computer).add(server, other);
  const letIn = (self: string) => approvals(all, self).get(computer.device.id)!.approved;
  assert.deepEqual(letIn(other.device.id), [other.device.id]);
  assert.deepEqual(letIn(computer.device.id), [other.device.id, server.device.id]);
});

test('approving: a device that is added later than the approval is said', async () => {
  for (const instead of ['conflict', 'silence'] as const) {
    const r = await joined();
    const { request } = await requestOf(r);
    r.actions.openRequest(request.id);
    await settle();
    r.relay.instead = () => instead;
    const approval = r.actions.approve(request.id);
    await settle();
    r.relay.instead = null;
    await r.reconnect();
    assert.match((await approval)!.message, /may still be added later/);
    await settle();
    const { requests, devices } = r.state('joined');
    assert.deepEqual(devices.map((one) => one.name), ['This phone', 'Second phone']);
    assert.deepEqual(
      requests.map((one) => [one.device, one.code, one.approved]),
      [[request.device, null, true]],
    );
    r.actions.closeRequest(requests[0]!.id);
    assert.deepEqual(r.state('joined').requests, []);
  }
});

test('what was wanted next follows after the entry that was signed before', async () => {
  const r = await household();
  r.relay.instead = () => 'conflict';
  await r.actions.remove(computer.device.id, [], 3);
  r.relay.instead = null;
  assert.equal(await r.actions.remove(server.device.id, [], 3), null);
  assert.deepEqual(r.relay.list.state.devices.map((one) => one.name), ['This phone']);
});

test('nothing is sent that could not be saved first', async () => {
  const secrets = new Map<string, string>();
  const store = memoryStore(secrets);
  const r = await joined({ store });
  const me = { device: r.self(), keys: membersKeys(secrets) };
  r.relay.list.change({ add: computer.device }, me);
  await r.reconnect();
  store.set = () => {
    throw new Error('full');
  };
  r.relay.instead = () => assert.fail('sent');
  assert.equal((await r.actions.remove(computer.device.id, [], 2))?.code, 'could_not_save');
});

test('removing without a connection says so, and is done once there is one', async () => {
  const r = await household();
  r.relay.down = true;
  r.relay.cut();
  await settle();
  const refused = await r.actions.remove(computer.device.id, [], 3);
  assert.deepEqual([refused?.code, /tries again/.test(refused!.message)], ['offline', true]);
  assert.deepEqual(r.state('joined').devices.map((one) => one.removing), [false, true, false]);
  assert.equal(r.reopened(), 0);
  r.relay.down = false;
  r.clock.advance(60_000);
  await settle();
  assert.deepEqual(r.relay.list.state.devices.map((one) => one.name), ['This phone', 'Test server']);
});

test('a signed removal of this phone signs it out for good', async () => {
  const r = await household();
  r.relay.device(computer).append({ remove: [r.me.device.id] });
  await settle();
  assert.equal(r.state('signed_out').notice?.code, 'removed');
  assert.equal(r.secrets.size, 0);
  assert.deepEqual(r.account.computers(), []);
  assert.equal(r.clock.pending(), 0);
});

test('killed after its removal was saved, it is signed out at the next start', async () => {
  const r = await household();
  const saved = JSON.parse(r.secrets.get(CONNECT_KEY)!);
  const entry = signEntry(r.relay.list.state, { remove: [r.me.device.id] }, computer.keys, 5);
  r.relay.list.put(entry);
  saved.list = { entries: r.relay.list.entries, state: r.relay.list.state };
  const again = rig({
    relay: r.relay,
    secrets: new Map([[CONNECT_KEY, JSON.stringify(saved)]]),
  });
  assert.equal(again.state('signed_out').notice?.code, 'removed');
  assert.equal(again.secrets.size, 0);
});

test("the relay's word alone deletes nothing, and trying again is enough", async () => {
  const r = await household();
  r.relay.lie = 'not_listed';
  await r.reconnect();
  const { reason, who } = r.state('cut_off');
  assert.deepEqual([reason, who], ['not_listed', 'octocat']);
  assert.equal(r.clock.pending(), 0);
  assert.equal(r.account.computers().length, 2);
  assert.equal(r.account.reachable(computer.device.id), null);
  r.relay.lie = null;
  r.actions.retry();
  await settle();
  assert.deepEqual(r.state('joined').connection, { phase: 'connected' });
});

test('a relay that is for others is said, before and after joining', async () => {
  const r = await household();
  r.relay.lie = 'not_invited';
  await r.reconnect();
  const { connection } = r.state('joined');
  assert.equal(connection.phase === 'refused' && connection.refusal.code, 'not_invited');
  assert.equal(r.account.computers().length, 2);
  r.relay.lie = null;
  r.actions.retry();
  await settle();
  assert.deepEqual(r.state('joined').connection, { phase: 'connected' });
  r.relay.wipe();
  await settle();
  r.relay.lie = 'not_invited';
  r.actions.signIn('This phone');
  await settle();
  assert.equal(r.state('cut_off').notice.code, 'not_invited');
});

test('an account that is gone can be joined again, and giving up goes back', async () => {
  const r = await household();
  r.relay.wipe();
  await settle();
  assert.equal(r.state('cut_off').reason, 'gone');
  r.actions.signIn('This phone');
  await settle();
  r.joining('signing_in');
  assert.equal(r.account.computers().length, 2, 'what is saved for them is kept meanwhile');
  r.actions.cancel();
  assert.equal(r.state('cut_off').reason, 'gone');
  await r.signIn();
  assert.equal(r.state('joined').devices.length, 1);
  assert.notEqual(r.self().id, r.me.device.id, 'new keys');
});

test('killed while it joins again, it can still give up and go back', async () => {
  const r = await household();
  r.relay.wipe();
  await settle();
  r.actions.signIn('This phone');
  await settle();
  const again = rig({ relay: r.relay, secrets: r.secrets, clock: r.clock, random: 'later' });
  await settle();
  again.joining('signing_in');
  again.actions.cancel();
  const { reason, who } = again.state('cut_off');
  assert.deepEqual([reason, who], ['gone', 'octocat']);
  assert.equal(again.account.computers().length, 2);
});

test('a connection that the app itself gave up is not asked about', async () => {
  const r = await joined();
  const before = r.relay.log.length;
  const again = rig({ relay: r.relay, secrets: r.secrets, clock: r.clock });
  again.actions.retry();
  await settle();
  again.state('joined');
  assert.deepEqual(r.relay.log.slice(before), Array(2).fill('open /v1/device?serves=0'));
});

test('two signed lists stop everything, also after a restart', async () => {
  const r = await household();
  const fork = newList();
  fork.put(r.relay.list.entries[0]!).change({ add: tablet.device }, r.me);
  r.relay.say(r.me.device.id, { type: 'entry', entry: fork.entries[1] });
  await settle();
  assert.equal(r.state('cut_off').reason, 'forked');
  const again = rig({ relay: r.relay, secrets: r.secrets, clock: r.clock });
  assert.equal(again.state('cut_off').reason, 'forked');
  again.actions.retry();
  assert.equal(again.state('cut_off').reason, 'forked');
});

test('junk from the relay changes nothing and ends nothing', async () => {
  const r = await household();
  const { devices } = r.state('joined');
  const forged = signText(r.relay.list.entries[1]!.body.replace('Test', 'Fake'), tablet);
  for (const entry of [forged, { body: '{}', sig: '' }, null, 7]) {
    r.relay.say(r.me.device.id, { type: 'entry', entry });
    await settle();
    r.clock.advance(4_000);
    await settle();
    assert.deepEqual(r.state('joined').devices, devices);
  }
  const strangers = newList().add(tablet, tablet);
  r.relay.say(r.me.device.id, { type: 'list', entries: strangers.entries, online: [] });
  await settle();
  assert.deepEqual(r.state('joined').devices, devices);
});

test('an entry of a newer Globe asks for an update and keeps everything', async () => {
  const r = await household();
  const body = r.relay.list.entries[2]!.body.replace('"v":1', '"v":2').replace('"n":2', '"n":3');
  r.relay.say(r.me.device.id, { type: 'entry', entry: signText(body, computer) });
  await settle();
  assert.equal(r.state('update_needed').notice.update, 'app');
  assert.equal(r.account.reachable(computer.device.id), null);
  assert.doesNotMatch(r.secrets.get(CONNECT_KEY)!, /\\"v\\":2/);
  // Nobody signed that. It may have been the relay's own.
  await r.reconnect();
  assert.equal(r.state('joined').devices.length, 3);
  assert.equal(r.account.reachable(computer.device.id), false);
});

test('an old list from the relay takes nothing back', async () => {
  const r = await household();
  r.relay.holdsBack = 1;
  await r.reconnect();
  assert.deepEqual(r.state('joined').connection, { phase: 'connected' });
  assert.equal(r.state('joined').devices.length, 3);
});

test('a wrong clock is put right with the time of the relay', async () => {
  const r = await joined();
  r.relay.ahead = 3_600_000;
  await r.reconnect();
  r.clock.advance(5_000);
  await settle();
  assert.deepEqual(r.state('joined').connection, { phase: 'connected' });
});

test('the relay is not believed about a clock that is a day wrong', async () => {
  const r = await household();
  for (const [ahead, { device }] of [
    [25 * 3_600_000, computer],
    [-25 * 3_600_000, server],
  ] as const) {
    r.relay.ahead = ahead;
    await r.reconnect();
    r.clock.advance(5_000);
    await settle();
    const state = r.state('joined');
    assert.equal(state.connection.phase, 'refused');
    assert.match(accountTrouble(state)!, /clock of this phone is wrong/);
    assert.equal((await r.actions.remove(device.id, [], 3))?.code, 'offline');
    r.relay.log.length = 0;
    r.clock.advance(3_600_000);
    await settle();
    assert.deepEqual(r.relay.log, [], 'it signs nothing more');
    r.relay.ahead = 0;
    r.actions.retry();
    await settle();
    assert.equal(r.state('joined').connection.phase, 'connected');
    assert.ok(!r.state('joined').devices.some((one) => one.id === device.id), 'now it is');
  }
});

test('each new entry is checked in a turn of its own, and never again', async () => {
  const r = await household();
  assert.equal(r.pauses(), 2);
  await r.reconnect();
  assert.deepEqual(r.state('joined').connection, { phase: 'connected' });
  assert.equal(r.pauses(), 2);
});

test('who is connected follows the relay, and is kept while it can not be reached', async () => {
  const r = await household();
  const online = () => r.state('joined').devices.map((one) => one.online);
  r.relay.serve(computer);
  await settle();
  assert.deepEqual(online(), [null, true, false]);
  assert.equal(r.account.reachable(computer.device.id), true);
  assert.equal(r.account.reachable(server.device.id), false);
  r.relay.down = true;
  r.relay.cut();
  await settle();
  assert.deepEqual(online(), [null, true, false]);
});

test('no timer runs in the background, and coming back looks at once', async () => {
  const r = await joined();
  r.account.setForeground(false);
  assert.equal(r.clock.pending(), 0);
  r.relay.cut();
  await settle();
  r.clock.sleep(3_600_000);
  r.account.setForeground(true);
  await settle();
  assert.deepEqual(r.state('joined').connection, { phase: 'connected' });

  const signing = rig();
  signing.actions.signIn('This phone');
  signing.account.setForeground(false);
  await settle();
  assert.equal(signing.clock.pending(), 0);
  signing.relay.signedIn.add(
    new URL(signing.joining('signing_in').url).searchParams.get('c')!,
  );
  signing.account.setForeground(true);
  await settle();
  signing.state('joined');
});

test('leaving takes this phone off the list, or says that it could not', async () => {
  const r = await household();
  assert.deepEqual(await r.actions.leave(), { confirmed: true });
  assert.deepEqual(r.account.state(), { phase: 'signed_out', notice: null });
  assert.equal(r.secrets.size, 0);
  assert.equal(r.relay.list.state.devices.length, 2);

  // An approval that got no answer goes out first, and is taken back.
  const late = await joined();
  const { request } = await requestOf(late);
  late.actions.openRequest(request.id);
  await settle();
  late.relay.instead = () => 'conflict';
  await late.actions.approve(request.id);
  late.relay.instead = null;
  assert.deepEqual(await late.actions.leave(), { confirmed: true });
  assert.equal(late.relay.list.entries.length, 3);
  assert.deepEqual(late.relay.list.state.devices, []);

  const offline = await household();
  offline.relay.down = true;
  offline.relay.cut();
  await settle();
  assert.deepEqual(await offline.actions.leave(), { confirmed: false });
  assert.equal(offline.secrets.size, 0);
  assert.equal(offline.clock.pending(), 0);
});

test('deleting the account is for every device, and needs the relay', async () => {
  const r = await household();
  r.relay.down = true;
  r.relay.cut();
  await settle();
  assert.equal((await r.actions.deleteAccount())?.code, 'offline');
  assert.equal(r.state('joined').devices.length, 3);
  r.relay.down = false;
  r.actions.retry();
  await settle();
  assert.equal(await r.actions.deleteAccount(), null);
  await settle();
  assert.deepEqual(r.account.state(), { phase: 'signed_out', notice: null });
  assert.equal(r.relay.list.entries.length, 0);
});

test('it asks the relay for nothing else', async () => {
  const r = await joined();
  assert.equal(JSON.parse(r.secrets.get(CONNECT_KEY)!).account, ACCOUNT);
  assert.deepEqual([...new Set(r.relay.log)], [
    'ask /v1/join',
    'open /v1/join',
    'open /v1/device?serves=0',
  ]);
});
