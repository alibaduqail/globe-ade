import assert from 'node:assert/strict';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { DirectError, type DirectContext } from '../src/direct/context.ts';
import { appDocument, delivery, INNER_FRAMES, MAX_MESSAGE, MAX_RATE, mayLoad } from '../src/direct/mcp/document.ts';
import { ARM_DELAY, describe, McpApps, readArguments, type Frame } from '../src/direct/mcp/model.ts';

const GRANTS = ['orchestration:read', 'orchestration:operate', 'mcp-apps:operate'];
const ITEM = '00000000-0000-4000-8000-000000000001';
const URI = 'ui://demo/app';
const SERVER = { name: 'demo', origin: 'http://127.0.0.1:9' };
const APP = { itemId: ITEM, name: 'draw', title: 'Draw', uri: URI, readOnly: false, inputSchema: { type: 'object' } };
const HTML = '<p>synthetic</p>';
const RESULT = { content: [{ type: 'text', text: 'done' }] };

type Payload = Record<string, any>;
type Answer = (tag: string, payload: Payload) => unknown;

const ANSWERS: Record<string, unknown> = {
  'orbit.mcpApps.servers': { servers: [SERVER] },
  'orbit.mcpApps.tools': { apps: [APP] },
  'mcpApps.callTool': RESULT,
  'mcpApps.toolInfo': { callable: true, readOnly: false, title: 'Draw', tool: {} },
  'mcpApps.readResource': { contents: [{ uri: URI, mimeType: 'text/html;profile=mcp-app', text: HTML }] },
};

function make(options: { permissions?: string[]; answer?: Answer } = {}) {
  const host = {
    sent: [] as [string, Payload][],
    posted: [] as Payload[],
    notices: [] as string[],
    live: true,
    now: 0,
    answer: options.answer as Answer | undefined,
    calls: () => host.sent.filter(([tag]) => tag === 'mcpApps.callTool').map(([, payload]) => payload),
  };
  const context: DirectContext = {
    sessionId: 's1',
    projectId: 'p1',
    threadId: 't1',
    cwd: '/synthetic',
    permissions: options.permissions ?? GRANTS,
    current: () => host.live,
    notice: (text) => void host.notices.push(text),
    async request(tag, payload) {
      host.sent.push([tag, payload]);
      return (await host.answer?.(tag, payload)) ?? ANSWERS[tag];
    },
    subscribe: () => () => {},
  };
  let secrets = 0;
  const model = new McpApps(context, {
    newSecret: () => `secret-${++secrets}`,
    post: (_frame, message) => void host.posted.push(message as Payload),
    clock: () => host.now,
  });
  return { host, model };
}

async function picked(options: Parameters<typeof make>[0] = {}) {
  const made = make(options);
  await made.model.start();
  made.model.choose(made.model.servers![0]!);
  await made.model.load();
  made.model.pick(made.model.apps![0]!);
  return made;
}

const settle = () => new Promise((resolve) => setImmediate(resolve));

/** An app that is open and initialized, with what it was sent so far put aside. */
async function opened(options: Parameters<typeof make>[0] = {}) {
  const made = await picked(options);
  made.model.review();
  await made.model.confirm(made.model.pending!);
  const frame = made.model.frame!;
  const say = async (message: unknown, secret = frame.secret) => {
    made.model.receive(frame, JSON.stringify({ secret, message }));
    await settle();
  };
  const ask = (id: number, method: string, params: unknown = {}) => say({ jsonrpc: '2.0', id, method, params });
  await ask(1, 'ui/initialize', { protocolVersion: '2026-01-26' });
  await say({ jsonrpc: '2.0', method: 'ui/notifications/initialized' });
  const greeting = made.host.posted.splice(0);
  return { ...made, frame, say, ask, greeting };
}

test('each missing grant, and a guest, sends nothing at all', async () => {
  for (const permissions of [GRANTS.slice(0, 2), [GRANTS[0]!, GRANTS[2]!], [...GRANTS, 'guest']]) {
    const { host, model } = make({ permissions });
    await model.start();
    assert.equal(model.allowed, false);
    assert.deepEqual(host.sent, []);
  }
});

test('a server is contacted only after it is chosen and its tools are asked for', async () => {
  const { host, model } = make();
  await model.start();
  await model.load();
  model.choose(model.servers![0]!);
  assert.deepEqual(host.sent, [['orbit.mcpApps.servers', { projectId: 'p1', threadId: 't1' }]]);
  await model.load();
  assert.deepEqual(host.sent[1], ['orbit.mcpApps.tools', { projectId: 'p1', threadId: 't1', server: 'demo' }]);
});

test('a malformed list of tools shows none of them', async () => {
  for (const change of [{ itemId: 'x' }, { uri: 'https://example.com' }, { readOnly: 'yes' }, { inputSchema: [] }]) {
    const { model } = make({ answer: (tag) => (tag.endsWith('.tools') ? { apps: [{ ...APP, ...change }] } : undefined) });
    await model.start();
    model.choose(model.servers![0]!);
    await model.load();
    assert.equal(model.apps, null);
    assert.match(model.message, /unexpected/);
  }
});

test('arguments are a JSON object of bounded size', () => {
  for (const text of ['', '[]', 'null', '1', '{', JSON.stringify({ a: 'é'.repeat(33_000) })]) {
    assert.throws(() => readArguments(text));
  }
  assert.throws(() => readArguments('{“a”:1}'), /straight quotes/);
  assert.deepEqual(readArguments('{"a":[1]}'), { a: [1] });
});

test('nothing runs before the exact arguments are approved, and then once', async () => {
  const { host, model } = await picked();
  model.edit('{"path":"a\u202eb"}');
  model.review();
  const first = model.pending!;
  assert.deepEqual([first.server, first.app.name, first.fromApp], [SERVER, 'draw', false]);
  assert.equal(first.text, '{\n  "path": "a⟨U+202E⟩b"\n}');
  model.cancel(first);
  await model.confirm(first);
  assert.deepEqual(host.calls(), []);

  model.review();
  const second = model.pending!;
  await Promise.all([model.confirm(second), model.confirm(second)]);
  assert.deepEqual(host.calls(), [{ threadId: 't1', itemId: ITEM, name: 'draw', arguments: { path: 'a\u202eb' } }]);
  assert.deepEqual(host.sent.at(-1), ['mcpApps.readResource', { threadId: 't1', itemId: ITEM, uri: URI }]);
  assert.equal(model.frame!.html, HTML);
});

test('an error result is shown and its app is never read', async () => {
  const { host, model } = await picked({
    answer: (tag) => (tag === 'mcpApps.callTool' ? { ...RESULT, isError: true } : undefined),
  });
  model.review();
  await model.confirm(model.pending!);
  assert.equal(describe(model.result!), 'done');
  assert.equal(model.frame, null);
  assert.equal(host.sent.some(([tag]) => tag === 'mcpApps.readResource'), false);
});

test('a lost answer says that the tool may have run, a refusal doesn’t, and neither is sent again', async () => {
  for (const [uncertain, said] of [[true, /may have run/], [false, /^Refused$/]] as const) {
    const { host, model } = await picked({
      answer: (tag) => {
        if (tag === 'mcpApps.callTool') throw new DirectError('Refused', uncertain);
      },
    });
    model.review();
    await model.confirm(model.pending!);
    assert.match(model.message, said);
    assert.equal(host.calls().length, 1);
    assert.equal(model.busy, '');
  }
});

test('only the exact page of the app is opened', async () => {
  const good = { uri: URI, mimeType: 'text/html;profile=mcp-app', text: HTML };
  for (const contents of [
    [],
    [good, good],
    [{ ...good, uri: 'ui://demo/other' }],
    [{ ...good, mimeType: 'text/html' }],
    [{ ...good, text: 'é'.repeat(300_000) }],
  ]) {
    const { model } = await picked({ answer: (tag) => (tag === 'mcpApps.readResource' ? { contents } : undefined) });
    model.review();
    await model.confirm(model.pending!);
    assert.equal(model.frame, null);
    assert.match(model.message, /tool ran, but its app/);
    assert.equal(describe(model.result!), 'done');
  }
});

test('the app gets its input and result once, after it is initialized', async () => {
  const { host, greeting, ask, say } = await opened();
  assert.equal(greeting[0]!.result.protocolVersion, '2026-01-26');
  assert.deepEqual(greeting.slice(1), [
    { jsonrpc: '2.0', method: 'ui/notifications/tool-input', params: { arguments: {} } },
    { jsonrpc: '2.0', method: 'ui/notifications/tool-result', params: RESULT },
  ]);
  await say({ jsonrpc: '2.0', method: 'ui/notifications/initialized' });
  assert.deepEqual(host.posted, []);
  await ask(2, 'ping');
  assert.deepEqual(host.posted, [{ jsonrpc: '2.0', id: 2, result: {} }]);
});

test('before it is initialized an app can’t ask for anything', async () => {
  const { host, model } = await picked();
  model.review();
  await model.confirm(model.pending!);
  const { secret } = model.frame!;
  const message = { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'draw' } };
  model.receive(model.frame!, JSON.stringify({ secret, message }));
  await settle();
  assert.equal(host.posted[0]!.error.code, -32600);
  assert.equal(model.pending, null);
});

test('a message without the secret, for another app or of another shape does nothing', async () => {
  const { host, model, frame, say } = await opened();
  const call = { jsonrpc: '2.0', id: 2, method: 'tools/call', params: { name: 'draw' } };
  await say(call, 'guessed');
  model.receive({ ...frame } as Frame, JSON.stringify({ secret: frame.secret, message: call }));
  for (const data of [{}, null, 'no json', '[]', JSON.stringify({ secret: frame.secret })]) model.receive(frame, data);
  model.receive(frame, JSON.stringify({ secret: frame.secret, message: call, pad: 'x'.repeat(MAX_MESSAGE) }));
  await settle();
  assert.deepEqual([host.posted, model.pending], [[], null]);
});

test('a call from the app waits for the person and can’t be tapped through', async () => {
  const { host, model, ask } = await opened();
  await ask(2, 'tools/call', { name: 'draw', arguments: { x: 1 } });
  const asked = model.pending!;
  assert.deepEqual([asked.fromApp, asked.text], [true, '{\n  "x": 1\n}']);
  await model.confirm(asked);
  assert.equal(host.calls().length, 1);
  await ask(3, 'tools/call', { name: 'draw' });
  assert.equal(host.posted.pop()!.error.message, 'Another request is waiting.');
  assert.equal(model.pending, asked);

  host.now += ARM_DELAY;
  await model.confirm(asked);
  assert.deepEqual(host.calls()[1]!.arguments, { x: 1 });
  assert.deepEqual(host.posted, [{ jsonrpc: '2.0', id: 2, result: RESULT }]);
});

test('an app can’t call another tool, read another page or use another method', async () => {
  const { host, model, ask } = await opened();
  const before = host.sent.length;
  await ask(2, 'tools/call', { name: 'delete' });
  await ask(3, 'tools/call', { name: 'draw', arguments: [] });
  await ask(4, 'resources/read', { uri: 'file:///etc/passwd' });
  await ask(5, 'ui/open-link', { url: 'https://example.com' });
  await ask(6, 'ui/update-model-context', {});
  assert.deepEqual(host.posted.splice(0).map(({ error }) => error.code), [-32602, -32602, -32602, -32601, -32601]);
  await ask(7, 'resources/read', { uri: URI });
  assert.equal(host.posted[0]!.result.contents[0].text, HTML);
  assert.equal(host.sent.length, before);
  assert.equal(model.pending, null);
});

test('a tool that the computer no longer allows is not offered', async () => {
  const { model, ask, host } = await opened({
    answer: (tag) => (tag === 'mcpApps.toolInfo' ? { callable: false, readOnly: true, title: '', tool: {} } : undefined),
  });
  await ask(2, 'tools/call', { name: 'draw' });
  assert.equal(model.pending, null);
  assert.equal(host.posted[0]!.error.code, -32000);
});

test('after three refusals the app can’t ask again', async () => {
  const { host, model, ask } = await opened();
  for (const id of [2, 3, 4]) {
    await ask(id, 'tools/call', { name: 'draw' });
    model.cancel(model.pending!);
  }
  await ask(5, 'tools/call', { name: 'draw' });
  assert.equal(model.pending, null);
  assert.equal(host.posted.filter(({ error }) => error.code === -32000).length, 4);
  assert.equal(host.calls().length, 1);
});

test('the app doesn’t learn why its call failed, and the person does', async () => {
  const { host, model, ask } = await opened();
  host.answer = (tag) => {
    if (tag === 'mcpApps.callTool') throw new DirectError('No file at /private/place', false);
  };
  await ask(2, 'tools/call', { name: 'draw' });
  host.now += ARM_DELAY;
  await model.confirm(model.pending!);
  assert.match(model.message, /private/);
  assert.equal(JSON.stringify(host.posted).includes('private'), false);
});

test('a suggested message is only ever offered for copying', async () => {
  const { host, model, ask } = await opened();
  const before = host.sent.length;
  const text = (value: string) => ({ role: 'user', content: [{ type: 'text', text: value }] });
  await ask(2, 'ui/message', text('a\u202eb'));
  await ask(3, 'ui/message', text('x'.repeat(8_001)));
  await ask(4, 'ui/message', { ...text('hello'), role: 'assistant' });
  assert.equal(model.suggestion, null);
  await ask(5, 'ui/message', text('hello 👩‍💻'));
  await ask(6, 'ui/message', text('again'));
  assert.equal(model.suggestion, 'hello 👩‍💻');
  assert.deepEqual(host.posted.map(({ error, result }) => error?.code ?? result), [
    -32602, -32602, -32602, { isError: true }, -32000,
  ]);
  assert.equal(host.sent.length, before);
});

test('the height that an app asks for is bounded', async () => {
  const { frame, say } = await opened();
  const sized = async (height: unknown) => {
    await say({ jsonrpc: '2.0', method: 'ui/notifications/size-changed', params: { height } });
    return frame.height;
  };
  assert.deepEqual([await sized(1e9), await sized(-5), await sized('900'), await sized(300.4)], [800, 160, 160, 300]);
});

test('closing the app takes its question along, and its late answer goes nowhere', async () => {
  const { host, model, ask } = await opened();
  await ask(2, 'tools/call', { name: 'draw' });
  const asked = model.pending!;
  model.closeApp();
  host.now += ARM_DELAY;
  await model.confirm(asked);
  assert.deepEqual([model.pending, host.calls().length, host.posted], [null, 1, []]);
});

test('an app that leaves its page or sends too much is closed', async () => {
  for (const [stopped, said] of [['left', /leave/], ['flood', /too many/]] as const) {
    const { model, frame } = await opened();
    model.receive(frame, JSON.stringify({ secret: frame.secret, stopped }));
    assert.equal(model.frame, null);
    assert.match(model.message, said);
  }
});

test('a changed thread stops the app and sends nothing more', async () => {
  const { host, model, ask } = await opened();
  await ask(2, 'tools/call', { name: 'draw' });
  const asked = model.pending!;
  const before = host.sent.length;
  host.live = false;
  host.now += ARM_DELAY;
  await model.confirm(asked);
  await ask(3, 'ping');
  assert.deepEqual([model.frame, host.sent.length, host.posted], [null, before, []]);
});

test('closing the panel during a call says so and opens nothing later', async () => {
  let answer = (_: unknown) => {};
  const { host, model } = await picked({
    answer: (tag) => (tag === 'mcpApps.callTool' ? new Promise((resolve) => (answer = resolve)) : undefined),
  });
  model.review();
  const running = model.confirm(model.pending!);
  model.close();
  answer(RESULT);
  await running;
  assert.equal(host.notices.length, 1);
  assert.equal(model.frame, null);
  assert.equal(host.sent.at(-1)![0], 'mcpApps.callTool');
});

// The outer page exists only as text, so this runs that text with stand-ins.
function page(html = HTML, secret = 'secret') {
  const source = appDocument(html, secret);
  const script = /<body><script>([\s\S]*)<\/script><\/body>/.exec(source)![1]!;
  const native: Payload[] = [];
  const toApp: unknown[] = [];
  const listeners: Record<string, (event: any) => void> = {};
  const inner = { postMessage: (message: unknown, target: string) => toApp.push([message, target]) };
  const frame = {
    contentWindow: inner as unknown,
    srcdoc: '',
    attributes: {} as Record<string, string>,
    setAttribute: (name: string, value: string) => (frame.attributes[name] = value),
    addEventListener: (_: string, run: () => void) => (listeners.load = run),
    remove: () => (frame.contentWindow = null),
  };
  const window: Record<string, any> = {
    ReactNativeWebView: { postMessage: (text: string) => native.push(JSON.parse(text)) },
    addEventListener: (_: string, run: () => void) => (listeners.message = run),
  };
  runInNewContext(script, { window, document: { createElement: () => frame, body: { appendChild() {} } } });
  const say = (data: unknown, event = {}) => listeners.message!({ source: inner, origin: 'null', data, ...event });
  return { source, frame, native, toApp, window, say, load: () => listeners.load!({}) };
}

test('the app runs in an opaque frame, and no text in it ends the script around it', () => {
  const html = '<!doctype html></script><script>alert("</body>")</script>\u2028';
  const { source, frame } = page(html);
  assert.equal(frame.attributes.sandbox, 'allow-scripts');
  assert.equal(frame.attributes.allow, '');
  assert.equal(frame.attributes.referrerpolicy, 'no-referrer');
  assert.ok(frame.srcdoc.startsWith('<meta http-equiv="Content-Security-Policy"'));
  assert.ok(frame.srcdoc.endsWith(html));
  assert.equal(frame.srcdoc.includes('secret'), false);
  assert.equal(source.split('</script>').length, 2);
});

test('the policy comes before any script and names no address', () => {
  const { source } = page();
  const policy = /Content-Security-Policy" content="([^"]*)"/.exec(source)![1]!;
  assert.ok(source.indexOf('Content-Security-Policy') < source.indexOf('<script>'));
  assert.ok(policy.includes("default-src 'none'"));
  assert.ok(policy.includes("connect-src 'none'"));
  assert.ok(policy.includes("frame-src 'none'"));
  assert.doesNotMatch(policy, /https?:|wss?:|\*|'self'|unsafe-eval/);
});

test('the outer page passes on only what its own frame says, within limits', () => {
  const { native, say } = page();
  say({ id: 1 }, { source: {} });
  say({ id: 2 }, { origin: 'https://example.com' });
  say('x'.repeat(MAX_MESSAGE));
  assert.deepEqual(native, []);
  say({ id: 3 });
  assert.deepEqual(native, [{ secret: 'secret', message: { id: 3 } }]);
  for (let index = 0; index <= MAX_RATE; index += 1) say({ id: index });
  assert.deepEqual(native.at(-1), { secret: 'secret', stopped: 'flood' });
  const count = native.length;
  say({ id: 4 });
  assert.equal(native.length, count);
});

test('a second page in the frame ends it, and nothing reaches that page', () => {
  const { native, toApp, window, load } = page();
  load();
  assert.deepEqual(native, []);
  load();
  assert.deepEqual(native, [{ secret: 'secret', stopped: 'left' }]);
  runInNewContext(delivery({ id: 1 }), { window });
  assert.deepEqual(toApp, []);
});

test('a message is delivered as data, whatever its keys and text are', () => {
  const { toApp, window } = page();
  const text = '{"__proto__":{"a":1},"b":"</script>\u2028`${1}"}';
  runInNewContext(delivery(JSON.parse(text)), { window });
  assert.equal(JSON.stringify(toApp), `[[${text},"*"]]`);
});

test('inner frames lose the native bridge and peer connections, and the outer page keeps its own', () => {
  const run = (outer: boolean) => {
    const window: Record<string, unknown> = { ReactNativeWebView: 1, webkit: 1, RTCPeerConnection: 1 };
    window.top = outer ? window : {};
    runInNewContext(INNER_FRAMES, { window });
    return [window.ReactNativeWebView, window.webkit, window.RTCPeerConnection];
  };
  assert.deepEqual(run(false), [undefined, undefined, undefined]);
  assert.deepEqual(run(true), [1, 1, 1]);
});

test('the WebView loads its own page and no other address', () => {
  assert.deepEqual(['about:blank', 'about:srcdoc'].map(mayLoad), [true, true]);
  for (const url of ['https://example.com', 'file:///a', 'data:text/html,a', 'tel:1', 'globe://pair', 'about:blank#a', '']) {
    assert.equal(mayLoad(url), false);
  }
});
