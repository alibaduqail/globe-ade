// The relay really sends these requests, to a local stand-in for each callback.

import assert from 'node:assert/strict';
import { createHmac, randomBytes } from 'node:crypto';
import { after, before, test } from 'node:test';
import { CHATGPT, Program, result, rpc, seated } from './assistant-support.ts';
import { startRelay, type Relay, type Woken } from './support.ts';

let relay: Relay;
before(async () => {
  relay = await startRelay();
});
after(() => relay?.stop());

const secret = randomBytes(32);
const wish = (url: string) => ({
  name: 'task_waiting',
  delivery: { mode: 'webhook', url, secret: `whsec_${secret.toString('base64')}` },
});

function signed({ headers, text }: Woken) {
  const signedText = `${headers['webhook-id']}.${headers['webhook-timestamp']}.${text}`;
  const signature = createHmac('sha256', secret).update(signedText).digest('base64');
  assert.equal(headers['webhook-signature'], `v1,${signature}`);
}

test('a verified callback gets a single signed event for multiple tasks and retries the same event', async () => {
  const { seat } = await seated(relay, 'chatgpt');
  const program = new Program(relay, CHATGPT);
  const { access_token: token } = await program.connect(await seat.code());
  const url = 'https://events.example.com/wake';
  const subscription = await result(rpc(relay, token, 'events/subscribe', { ...wish(url), ttlMs: 100e9 }));
  assert.ok(Math.abs(Date.parse(subscription.refreshBefore) - Date.now() - 7 * 86_400_000) < 5000);
  const [verification] = relay.web.arrived(url);
  assert.ok(verification);
  signed(verification);
  assert.equal(verification.body.type, 'verification');
  assert.equal(verification.headers['x-mcp-subscription-id'], subscription.id);
  let attempts = 0;
  relay.web.answers.set(url, () => ({ status: ++attempts === 1 ? 503 : 410 }));
  await seat.assign('one', 'Private text');
  await seat.assign('two', 'More private text');
  const [, delivery, retry] = await relay.web.until(url, 3);
  assert.ok(delivery && retry);
  signed(delivery);
  signed(retry);
  assert.equal(delivery.headers['webhook-id'], retry.headers['webhook-id']);
  assert.equal(delivery.text, retry.text);
  assert.equal(delivery.body.name, 'task_waiting');
  assert.deepEqual(delivery.body.data, { tasks: ['one', 'two'] });
  assert.ok(!delivery.text.includes('private text'));
  await seat.socket.pick((answer) =>
    answer.type === 'assistants' && answer.assistants.some(
      (one: { assistant: string; wakes: boolean }) => one.assistant === seat.assistant && !one.wakes,
    ),
  );
});

test('callback checks reject redirects and IPs, with five subscriptions per assistant', async () => {
  const { seat } = await seated(relay, 'chatgpt');
  const program = new Program(relay, CHATGPT);
  const { access_token: token } = await program.connect(await seat.code());
  const redirect = 'https://events.example.com/redirect';
  const other = 'https://events.example.com/other';
  relay.web.answers.set(redirect, () => ({ status: 302, headers: { location: other } }));
  async function denied(url: string) {
    const response = await rpc(relay, token, 'events/subscribe', wish(url));
    return ((await response.json()) as { error: { code: number; data: { reason: string }; message: string } }).error;
  }
  assert.equal((await denied('https://127.0.0.1/hook')).code, -32602);
  assert.equal((await denied(redirect)).code, -32015);
  assert.equal(relay.web.arrived(redirect).length, 1);
  assert.equal(relay.web.arrived(other).length, 0);
  for (let i = 0; i < 5; i++) {
    await result(rpc(relay, token, 'events/subscribe', wish(`https://events.example.com/${i}`)));
  }
  assert.match((await denied(other)).message, /At most 5/);
  await result(rpc(relay, token, 'events/unsubscribe', wish('https://events.example.com/4')));
  await result(rpc(relay, token, 'events/subscribe', wish(other)));

  await program.connect(await seat.code());
  const reply = await seat.socket.pick((answer) => answer.type === 'assistants' && answer.assistants.some(
    (one: { assistant: string; wakes: boolean; linked: boolean }) =>
      one.assistant === seat.assistant && one.linked && !one.wakes,
  ));
  assert.equal(reply.assistants.length, 1);
  assert.equal((await rpc(relay, token, 'tools/list')).status, 401);
});

test('a routine webhook gets only task ids and uses its bearer key', async () => {
  const { seat } = await seated(relay, 'grok');
  const url = 'https://routines.example.com/hook';
  const key = 'fake-routine-key';
  await seat.done('wake', { url, key });
  await seat.assign('routine-task');
  const [delivery] = await relay.web.until(url, 1);
  assert.ok(delivery);
  assert.equal(delivery.headers.authorization, `Bearer ${key}`);
  assert.equal(delivery.headers['webhook-signature'], undefined);
  assert.deepEqual(delivery.body.data, { tasks: ['routine-task'] });
});

test('verification attempts share the hourly wake delivery allowance', async () => {
  const { seat } = await seated(relay);
  const token = await seat.key();
  const url = 'https://events.example.com/unavailable';
  relay.web.answers.set(url, () => ({ status: 503 }));
  for (let i = 0; i < 31; i++) {
    const response = await rpc(relay, token, 'events/subscribe', wish(url));
    const body = await response.json() as { error: { data: { reason: string } } };
    assert.equal(body.error.data.reason, i === 30 ? 'rate_limited' : 'http_5xx');
  }
  assert.equal(relay.web.arrived(url).length, 30);
});
