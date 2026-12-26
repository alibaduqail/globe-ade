// Runs the real relay for `connect.rs` and `board.rs`, with the stand-ins for
// GitHub and Apple from the relay's own tests. Each line on standard input is a command, and each answer
// is a line. It ends, and the relay with it, when the input does.

import assert from 'node:assert/strict';
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { connect, createServer, type AddressInfo } from 'node:net';
import { randomBytes, randomUUID } from 'node:crypto';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { createServer as createTlsServer } from 'node:tls';
import { fileURLToPath } from 'node:url';
import { createClient, type Client, type ClientState } from '../../../mobile/src/client.ts';
import { memoryStore } from '../../../mobile/src/storage.ts';
import { come, press, pushVars, startRelay, type Relay } from '../../../relay/test/support.ts';

import { CHATGPT, Program, call, rpc } from '../../../relay/test/assistant-support.ts';

const assistants = new Map<string, string>();

const folder = fileURLToPath(new URL('../../../relay', import.meta.url));
const data = mkdtempSync(join(tmpdir(), 'globe-relay-'));
// Its own Worker is not used. That one keeps nothing when it stops.
const { providers, harness } = await startRelay();
await harness.close();

const port = await new Promise<number>((done) => {
  const server = createServer().listen(0, '127.0.0.1', () => {
    const { port } = server.address() as AddressInfo;
    server.close(() => done(port));
  });
});
const origin = `http://127.0.0.1:${port}`;
let running: ChildProcess | null = null;
// Also when a command failed.
process.on('exit', () => {
  if (running) process.kill(-running.pid!, 'SIGKILL');
  rmSync(data, { recursive: true, force: true });
});

async function start() {
  const vars = {
    ACCOUNT_KEY: 'an account key that only these tests use',
    GITHUB_CLIENT_ID: 'github-client',
    GITHUB_CLIENT_SECRET: 'github-secret',
    GITHUB_URL: providers.url,
    GITHUB_API_URL: providers.url,
    ...pushVars(providers),
  };
  const wrangler = join(folder, 'node_modules/wrangler/bin/wrangler.js');
  const options = ['--ip=127.0.0.1', `--port=${port}`, '--inspector-port=0', `--persist-to=${data}`];
  const given = Object.entries(vars).flatMap(([name, value]) => ['--var', `${name}:${value}`]);
  running = spawn(
    process.execPath,
    [wrangler, 'dev', ...options, '--show-interactive-dev-session=false', ...given],
    {
      cwd: folder,
      // A group of its own, so that the runtime below it ends with it.
      detached: true,
      stdio: ['ignore', 'ignore', process.env.GLOBE_TEST_RELAY_LOG ? 'inherit' : 'ignore'],
      env: { ...process.env, CI: '1', WRANGLER_SEND_METRICS: 'false', WRANGLER_HIDE_BANNER: 'true' },
    },
  );
  for (const until = Date.now() + 40_000; ; ) {
    const answer = await fetch(`${origin}/v1/join`).catch(() => null);
    if (answer?.status === 401) return;
    assert.ok(Date.now() < until, 'the relay did not start');
    await new Promise((wake) => setTimeout(wake, 50));
  }
}

async function kill() {
  const ended = new Promise((done) => running!.once('exit', done));
  process.kill(-running!.pid!, 'SIGKILL');
  await ended;
  running = null;
}

/** The relay over TLS too, with the certificate and key in this file. */
async function overTls(file: string) {
  const pem = readFileSync(file);
  const server = createTlsServer({ cert: pem, key: pem }, (socket) => {
    const relay = connect(port, '127.0.0.1');
    socket.pipe(relay).pipe(socket);
    socket.on('error', () => relay.destroy());
    relay.on('error', () => socket.destroy());
  });
  await new Promise<void>((done) => server.listen(0, '127.0.0.1', done));
  return `https://localhost:${(server.address() as AddressInfo).port}`;
}

/** The person opens the link of a device and signs in there. */
async function signIn(link: string, person: number) {
  const relay = { origin, providers } as unknown as Relay;
  const { location, cookie } = await press(relay, new URL(link).searchParams.get('c')!);
  const done = await come(providers.approve(location, { id: person }), cookie);
  assert.equal(done.status, 200);
}

// The phone app without its screens.

let phone: Client;

function startPhone() {
  phone = createClient({
    open: () => assert.fail('nothing is paired'),
    clock: {
      now: () => Date.now(),
      setTimeout(run, ms) {
        const timer = setTimeout(run, ms);
        return () => clearTimeout(timer);
      },
    },
    random: Math.random,
    newId: () => randomUUID(),
    dev: true,
    secrets: memoryStore(new Map()),
    data: memoryStore(new Map()),
    relay: {
      address: origin,
      open(url, headers, events) {
        // Node's own takes headers too, which its types don't say.
        const ws = new WebSocket(url, { headers } as never);
        ws.binaryType = 'arraybuffer';
        ws.onmessage = ({ data }) =>
          events.message(typeof data === 'string' ? data : new Uint8Array(data));
        ws.onclose = () => events.close();
        return { send: (message) => ws.send(message as never), close: () => ws.close() };
      },
      ask: async (url, headers) => (await fetch(url, { headers })).json() as never,
      random: (length) => new Uint8Array(randomBytes(length)),
      pause: () => new Promise((resume) => setImmediate(resume)),
    },
  });
  phone.start();
}

/** Waits until the phone shows what `look` finds. */
function shown<T>(look: (state: ClientState) => T | null | undefined | false): Promise<T> {
  return new Promise((done, fail) => {
    const late = () => fail(new Error(JSON.stringify(phone.getState(), null, 1)));
    const timer = setTimeout(late, 20_000);
    const check = () => {
      const found = look(phone.getState());
      if (!found) return;
      clearTimeout(timer);
      stop();
      done(found);
    };
    const stop = phone.subscribe(check);
    check();
  });
}

/** The next alert that Apple got for this address and that nobody took yet. */
async function pushed(token: string): Promise<string> {
  for (const until = Date.now() + 20_000; Date.now() < until; ) {
    const at = providers.pushed.findIndex((one) => one.token === token);
    if (at >= 0) return JSON.stringify(providers.pushed.splice(at, 1)[0]!.body);
    await new Promise((wake) => setTimeout(wake, 20));
  }
  return 'nothing';
}

const joining = ({ connect }: ClientState) => (connect.phase === 'joining' ? connect : null);

async function onPhone(command: string, thing: string): Promise<string> {
  if (command === 'phone-join') {
    startPhone();
    phone.connect.signIn('Test phone');
    const { url } = await shown((state) => {
      const at = joining(state);
      return at?.step === 'signing_in' && at;
    });
    await signIn(url, Number(thing));
  }
  if (command === 'phone-code') {
    const { code, by, round } = await shown((state) => {
      const at = joining(state);
      return at?.step === 'compare' && at;
    });
    phone.connect.confirm(round);
    return `${code.replace(' ', '')} ${by}`;
  }
  if (command === 'phone-joined') {
    await shown((state) => state.connect.phase === 'joined');
    phone.openList();
  }
  if (command === 'phone-prompt') {
    // A thread without a prompt is on no list. Its id here names the computer too.
    const { id: space } = await shown((state) => state.spaces[0]);
    const id = `${space.slice(0, space.indexOf('/'))}/${thing}`;
    phone.openThread(id);
    await shown((state) => state.open[id]?.live);
    const settings = { model: { provider: 'claude' }, permissions: 'manual' as const };
    phone.sendPrompt(id, 'What is a git worktree?', settings, settings);
    const [turn] = await shown((state) => {
      const turns = state.open[id]?.turns;
      return turns?.[0]?.state === 'completed' && turns;
    });
    return JSON.stringify(turn);
  }
  if (command === 'phone-gone') {
    return await shown(({ connect }) => connect.phase === 'signed_out' && connect.notice?.code);
  }
  return 'done';
}

await start();
console.log(origin);
for await (const line of createInterface({ input: process.stdin })) {
  const [command, link, person] = line.split(' ');
  if (command!.startsWith('phone-')) {
    console.log(await onPhone(command!, link!));
    continue;
  }
  if (command === 'pushed') {
    console.log(await pushed(link!));
    continue;
  }
  if (command === 'waiting') {
    console.log(providers.pushed.filter((one) => one.token === link).length);
    continue;
  }
  if (command === 'tls') {
    console.log(await overTls(link!));
    continue;
  }
  if (command === 'assistant-connect') {
    const relay = { origin } as Relay;
    const program = new Program(relay, CHATGPT);
    const tokens = await program.connect(link!);
    assistants.set(person!, tokens.access_token);
  }
  if (command === 'assistant-read') {
    const text = await call({ origin } as Relay, assistants.get(link!)!, 'board_read', person ? { task: person } : {});
    console.log(JSON.stringify(text));
    continue;
  }
  if (command === 'assistant-report') {
    const text = await call({ origin } as Relay, assistants.get(link!)!, 'task_report', {
      task: person, state: 'ready', text: 'Here is the research.',
    });
    console.log(JSON.stringify(text));
    continue;
  }
  if (command === 'assistant-status') {
    const response = await rpc({ origin } as Relay, assistants.get(link!)!, 'tools/list');
    console.log(response.status);
    continue;
  }
  if (command === 'sign-in') await signIn(link!, Number(person));
  if (command === 'kill') await kill();
  if (command === 'start') await start();
  console.log('done');
}
process.exit(0);
