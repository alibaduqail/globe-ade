// The pages, both providers, and who can turn a ticket into one that works.

import assert from 'node:assert/strict';
import { createHash, createHmac, randomBytes } from 'node:crypto';
import { after, before, describe, test } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { ticketChallenge } from '../../mobile/src/connect/relay-auth.ts';
import {
  ACCOUNT_KEY,
  Device,
  accepted,
  come,
  connect,
  join,
  press,
  refused,
  signIn,
  someAddress,
  startRelay,
  type Json,
  type Relay,
} from './support.ts';

let relay: Relay;
before(async () => (relay = await startRelay()));
after(() => relay?.stop());

let people = 100;
const person = () => ({ id: ++people });
const ticket = () => new Uint8Array(randomBytes(32));

const who = async (held: Uint8Array) => {
  const socket = await accepted(join(relay, held));
  const hello = await socket.next('hello');
  await socket.close();
  return { account: hello.account as string, who: hello.who as string };
};
const notSignedIn = async (held: Uint8Array) => {
  const refusal = await refused(join(relay, held));
  assert.deepEqual([refusal.status, refusal.code], [401, 'not_signed_in']);
};

/** The sign-in cookie, as the relay makes it, with a `until` of our choosing. */
function cookie(started: Json): string {
  const body = Buffer.from(JSON.stringify(started)).toString('base64url');
  const mac = createHmac('sha256', ACCOUNT_KEY)
    .update(`globe-connect cookie v1\n${body}`)
    .digest('base64url');
  return `__Host-globe-sign-in=${body}.${mac}`;
}

/** A sign-in that was started with our own cookie, and the way back from it. */
function started(held: Uint8Array, lasts: number, changes: Json = {}) {
  const verifier = 'v'.repeat(43);
  const sealed = {
    provider: 'github',
    c: ticketChallenge(held),
    state: 'state-of-the-test',
    verifier,
    nonce: 'nonce',
    until: Date.now() + lasts,
    ...changes,
  };
  const asked = new URLSearchParams({
    redirect_uri: `${relay.origin}/sign-in/github/callback`,
    state: sealed.state,
    code_challenge: createHash('sha256').update(verifier).digest('base64url'),
  });
  const user = person();
  const back = relay.providers.approve(`${relay.providers.url}/authorize?${asked}`, user);
  return { back, cookie: cookie(sealed), user };
}

describe('signing in', { concurrency: true }, () => {
  test('the first page names the device and says to go on only if you started', async () => {
    const c = ticketChallenge(ticket());
    const name = '<script>alert("x")</script> & \'co';
    const response = await come(`${relay.origin}/sign-in?${new URLSearchParams({ c, name })}`);
    const page = await response.text();
    assert.equal(response.status, 200);
    assert.ok(page.includes('&#60;script&#62;alert(&#34;x&#34;)&#60;/script&#62; &#38; &#39;co'));
    assert.ok(!page.includes('<script'));
    assert.ok(page.includes('Only go on if you started this yourself on that device.'));
    assert.ok(page.includes('Continue with GitHub') && page.includes('Continue with Apple'));
    assert.ok(page.includes('name="viewport"') && page.includes('light dark'));

    const policy = response.headers.get('content-security-policy')!;
    const style = /<style>([\s\S]*)<\/style>/.exec(page)![1]!;
    const hash = createHash('sha256').update(style).digest('base64');
    for (const part of [
      "default-src 'none'",
      `style-src 'sha256-${hash}'`,
      `form-action 'self' ${relay.providers.url} ${relay.providers.url}`,
      "frame-ancestors 'none'",
      "base-uri 'none'",
    ]) {
      assert.ok(policy.includes(part), part);
    }
    assert.equal(response.headers.get('cache-control'), 'no-store');
    assert.equal(response.headers.get('referrer-policy'), 'same-origin');

    const odd = await come(`${relay.origin}/sign-in?c=${c}&name=a%E2%80%AEb`);
    assert.ok((await odd.text()).includes('<strong>A new device</strong>'));
  });

  test('a link without a good c goes nowhere', async () => {
    for (const query of ['', '?c=short', `?c=${'='.repeat(43)}&name=x`]) {
      assert.equal((await come(`${relay.origin}/sign-in${query}`)).status, 400, query);
    }
    assert.equal((await come(`${relay.origin}/sign-in/nobody`)).status, 404);
    assert.equal((await come(`${relay.origin}/`)).status, 404);
  });

  test('GitHub is asked for no access, with PKCE, and gives the account', async () => {
    const me = person();
    const held = ticket();
    await notSignedIn(held);
    const { location, cookie } = await press(relay, ticketChallenge(held));
    const asked = new URL(location);
    assert.equal(asked.pathname, '/login/oauth/authorize');
    assert.equal(asked.searchParams.get('scope'), null);
    assert.equal(asked.searchParams.get('code_challenge_method'), 'S256');
    assert.equal(asked.searchParams.get('prompt'), 'select_account');
    await notSignedIn(held);

    const done = await come(relay.providers.approve(location, me), cookie);
    const page = await done.text();
    assert.equal(done.status, 200, page);
    assert.ok(page.includes('href="globe://signed-in"'));
    assert.ok(page.includes(`You signed in as <strong>person-${me.id}</strong>`));
    assert.match(done.headers.get('set-cookie')!, /^__Host-globe-sign-in=; Max-Age=0/);

    const first = await who(held);
    assert.equal(first.who, `person-${me.id}`);
    const expected = createHmac('sha256', ACCOUNT_KEY).update(`github:${me.id}`);
    assert.equal(first.account, expected.digest('base64url'));
    // The same person has the same account each time.
    assert.deepEqual(await who(await signIn(relay, me)), first);
    assert.notEqual((await who(await signIn(relay, person()))).account, first.account);
  });

  test('Apple is asked for no name and no address, and its token is checked', async () => {
    const me = person();
    const held = ticket();
    const { location, cookie } = await press(relay, ticketChallenge(held), 'apple');
    const asked = new URL(location);
    assert.equal(asked.pathname, '/auth/authorize');
    assert.equal(asked.searchParams.get('scope'), null);
    assert.equal(asked.searchParams.get('response_mode'), 'query');
    assert.equal(asked.searchParams.get('response_type'), 'code');
    assert.ok(asked.searchParams.get('nonce'));
    assert.equal((await come(relay.providers.approve(location, me), cookie)).status, 200);

    const mine = await who(held);
    const expected = createHmac('sha256', ACCOUNT_KEY).update(`apple:apple-user-${me.id}`);
    assert.equal(mine.account, expected.digest('base64url'));
    assert.equal(mine.who, `Apple account ${mine.account.slice(0, 4)}`);
    assert.notEqual((await who(await signIn(relay, me))).account, mine.account);

    for (const claims of [
      { iss: 'https://elsewhere.example' },
      { aud: 'another-app' },
      { exp: Math.floor(Date.now() / 1000) - 1 },
      { nonce: 'another' },
      { sub: '' },
    ]) {
      const other = ticket();
      const again = await press(relay, ticketChallenge(other), 'apple');
      const back = relay.providers.approve(again.location, { id: me.id, claims });
      assert.equal((await come(back, again.cookie)).status, 502, JSON.stringify(claims));
      await notSignedIn(other);
    }
  });

  test('only the button on the sign-in page starts a sign-in', async () => {
    const c = ticketChallenge(ticket());
    const post = (headers: Record<string, string>) =>
      fetch(`${relay.origin}/sign-in/github`, {
        method: 'POST',
        redirect: 'manual',
        headers: { 'cf-connecting-ip': someAddress(), ...headers },
        body: new URLSearchParams({ c }),
      });
    for (const headers of [{}, { origin: 'https://elsewhere.example' }, { origin: 'null' }]) {
      const response = await post(headers as Record<string, string>);
      assert.equal(response.status, 403);
      assert.equal(response.headers.get('set-cookie'), null);
    }
    const link = await come(`${relay.origin}/sign-in/github?c=${c}`);
    assert.equal(link.status, 404);
  });

  test('the button takes a short form and no more, however it is sent', async () => {
    const form = `c=${ticketChallenge(ticket())}&more=${'x'.repeat(2000)}`;
    // A stream has no `content-length`.
    for (const body of [form, new Blob([form]).stream()]) {
      const response = await fetch(`${relay.origin}/sign-in/github`, {
        method: 'POST',
        redirect: 'manual',
        headers: {
          origin: relay.origin,
          'cf-connecting-ip': someAddress(),
          'content-type': 'application/x-www-form-urlencoded',
        },
        body,
        duplex: 'half',
      } as RequestInit);
      assert.equal(response.status, 400);
    }
  });

  test('a way back works only in the browser that started', async () => {
    const held = ticket();
    const mine = await press(relay, ticketChallenge(held));
    const other = await press(relay, ticketChallenge(ticket()));
    const back = relay.providers.approve(mine.location, person());
    for (const [name, sent] of [
      ['no cookie', undefined],
      ['another sign-in', other.cookie],
      ['a changed cookie', `${mine.cookie}x`],
    ] as const) {
      assert.equal((await come(back, sent)).status, 400, name);
    }
    const state = back.replace(/state=[^&]+/, 'state=else');
    assert.equal((await come(state, mine.cookie)).status, 400, 'another state');
    const apple = back.replace('/github/', '/apple/');
    assert.equal((await come(apple, mine.cookie)).status, 400, 'another provider');
    await notSignedIn(held);
    // None of that used it up.
    assert.equal((await come(back, mine.cookie)).status, 200);
  });

  test('a sign-in that is cancelled or refused signs nothing in', async () => {
    const held = ticket();
    const { location, cookie } = await press(relay, ticketChallenge(held));
    const state = new URL(location).searchParams.get('state')!;
    const back = `${relay.origin}/sign-in/github/callback?state=${state}`;
    assert.equal((await come(`${back}&error=access_denied`, cookie)).status, 400);
    assert.equal((await come(`${back}&code=made-up`, cookie)).status, 502);
    await notSignedIn(held);
  });

  test('a ticket is signed in once, and the first stays', async () => {
    const [me, other] = [person(), person()];
    const held = await signIn(relay, me);
    const late = await press(relay, ticketChallenge(held));
    const done = await come(relay.providers.approve(late.location, other), late.cookie);
    assert.equal(done.status, 409);
    assert.equal((await who(held)).who, `person-${me.id}`);
  });

  test('a ticket ends, 15 minutes after the sign-in starts', async () => {
    const late = started(ticket(), -1000);
    assert.equal((await come(late.back, late.cookie)).status, 400, 'too slow');

    const held = ticket();
    // Long enough for a busy computer to get this far.
    const ends = Date.now() + 5000;
    const soon = started(held, ends - Date.now());
    assert.equal((await come(soon.back, soon.cookie)).status, 200);
    const open = await accepted(join(relay, held));
    await open.next('hello');
    await sleep(ends - Date.now() + 100);
    await notSignedIn(held);
    const device = new Device(relay, 'computer');
    open.send({ type: 'append', id: 1, entry: device.sign({ add: device.listed }) });
    assert.equal((await open.closed).code, 4401);
    // Other tests can begin a new sign-in while this ticket expires.
    assert.equal((await who(await signIn(relay, soon.user))).who, `person-${soon.user.id}`);
  });

  test('headers that the Worker adds cannot be sent from outside', async () => {
    const me = person();
    const held = await signIn(relay, me);
    const forged = encodeURIComponent(
      JSON.stringify({ account: 'x'.repeat(43), who: 'forged', until: Date.now() + 60_000 }),
    );
    const headers = { 'x-globe-session': forged, 'cf-connecting-ip': someAddress() };
    const { WebSocket } = await import('ws');
    const socket = new WebSocket(`${relay.origin.replace('http', 'ws')}/v1/join`, {
      headers: { ...headers, authorization: `Ticket ${Buffer.from(held).toString('base64url')}` },
    });
    const hello = await new Promise<Json>((done) =>
      socket.once('message', (data) => done(JSON.parse(data.toString()))),
    );
    socket.terminate();
    assert.equal(hello.who, `person-${me.id}`);

    const response = await fetch(`${relay.origin}/v1/device?serves=1`, {
      headers: { ...headers, authorization: `Globe ${hello.account}.x.1.x` },
    });
    assert.equal(response.status, 401);
    assert.equal((await refused(connect(relay, '/v1/join', 'Ticket x'))).status, 401);
    const post = await fetch(`${relay.origin}/v1/join`, { method: 'POST' });
    assert.equal(post.status, 405);
  });

  test('nothing that names or opens anything is logged', async () => {
    const me = { id: person().id, login: 'a-login-to-look-for' };
    const held = ticket();
    const c = ticketChallenge(held);
    await come(`${relay.origin}/sign-in?c=${c}&name=A+name+to+look+for`);
    await signIn(relay, me, { ticket: held });
    const device = new Device(relay, 'computer', 'A device name to look for');
    const socket = await accepted(join(relay, held));
    device.account = (await socket.next('hello')).account;
    await device.append(socket, { add: device.listed });
    await socket.close();
    const online = await device.online();
    online.send('{');
    await online.closed;

    const logged = JSON.stringify(relay.harness.getLogs());
    const header = device.authorization('/v1/device?serves=1');
    for (const secret of [
      Buffer.from(held).toString('base64url'),
      c,
      device.account,
      device.keys.id,
      header.split('.').at(-1)!,
      'to look for',
      'a-login-to-look-for',
    ]) {
      assert.ok(!logged.includes(secret), secret);
    }
  });
});

test('only the accounts on the list of a relay get in', async () => {
  const [mine, other] = [person(), person()];
  const invited = await startRelay({ ALLOWED: `github:${other.id + 1000}, github:${mine.id}` });
  try {
    const held = await signIn(invited, mine);
    const socket = await accepted(join(invited, held));
    await socket.next('hello');
    await socket.close();

    // The same number at Apple is somebody else.
    for (const [who, provider] of [[other, 'github'], [mine, 'apple']] as const) {
      const c = ticket();
      const { location, cookie } = await press(invited, ticketChallenge(c), provider);
      const done = await come(invited.providers.approve(location, who), cookie);
      assert.equal(done.status, 403, provider);
      assert.ok((await done.text()).includes('may not use this relay'));
      const refusal = await refused(join(invited, c));
      assert.deepEqual([refusal.status, refusal.code], [403, 'not_invited'], provider);
    }

    // A device from before the list, whose account the relay still has.
    const device = new Device(invited, 'computer');
    device.account = createHmac('sha256', ACCOUNT_KEY).update(`github:${other.id}`).digest('base64url');
    const path = '/v1/device?serves=1';
    const refusal = await refused(connect(invited, path, device.authorization(path)));
    assert.deepEqual([refusal.status, refusal.code], [403, 'not_invited']);
  } finally {
    await invited.stop();
  }

  const nobody = await startRelay({ ALLOWED: '' });
  try {
    const { location, cookie } = await press(nobody, ticketChallenge(ticket()));
    assert.equal((await come(nobody.providers.approve(location, mine), cookie)).status, 403);
  } finally {
    await nobody.stop();
  }
});

test('a provider that is not set up is not offered', async () => {
  const without = await startRelay({ APPLE_CLIENT_ID: '' });
  try {
    const c = ticketChallenge(ticket());
    const page = await (await come(`${without.origin}/sign-in?c=${c}`)).text();
    assert.ok(page.includes('Continue with GitHub') && !page.includes('Apple'));
    const response = await fetch(`${without.origin}/sign-in/apple`, {
      method: 'POST',
      headers: { origin: without.origin },
      body: new URLSearchParams({ c }),
    });
    assert.equal(response.status, 404);
  } finally {
    await without.stop();
  }
});
