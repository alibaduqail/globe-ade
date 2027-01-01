// MCP Apps for the open thread. An app is untrusted. Every tool call, including
// one that the app asks for, waits until the person has seen the exact
// arguments and approved it. Nothing is sent twice.

import { visible } from '../../present.ts';
import type { DirectContext } from '../context.ts';
import { MAX_MESSAGE } from './document.ts';

const PROTOCOL = '2026-01-26';
const MIME = 'text/html;profile=mcp-app';
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
export const MAX_ARGUMENTS = 64 * 1024;
const MAX_HTML = 512 * 1024;
const MAX_RESULT = 1024 * 1024;
const MAX_SHOWN = 50_000;
const MAX_TEXT = 8_000;
const MAX_DECLINES = 3;
const MIN_HEIGHT = 160;
const MAX_HEIGHT = 800;
/** A request from the app can appear under a finger that is already on its way down. */
export const ARM_DELAY = 700;

type Fields = Record<string, unknown>;
type Id = string | number;
export type Server = { name: string; origin: string };
export type App = {
  itemId: string;
  name: string;
  title: string;
  uri: string;
  readOnly: boolean;
  inputSchema: Fields;
};
export type Result = { content: Fields[]; structuredContent?: Fields; isError?: true };
/** One open app. A new one is made each time, so nothing late reaches the next. */
export type Frame = {
  app: App;
  arguments: Fields;
  result: Result;
  html: string;
  secret: string;
  asked: boolean;
  ready: boolean;
  checking: boolean;
  height: number;
};
/** A call to approve. `text` is exactly what is sent, with hidden characters written out. */
export type Pending = {
  server: Server;
  app: App;
  text: string;
  fromApp: boolean;
  run(): Promise<void>;
  decline(): void;
};
type Look = { theme: 'light' | 'dark'; variables: Readonly<Record<string, string>> };

const bytes = (text: string) => new TextEncoder().encode(text).length;
const isRecord = (value: unknown): value is Fields =>
  typeof value === 'object' && value !== null && !Array.isArray(value);
const word = (value: unknown, limit = 256): value is string =>
  typeof value === 'string' && value.length > 0 && value.length <= limit;

function check(ok: unknown): asserts ok {
  if (!ok) throw new Error('Globe sent an unexpected answer.');
}

/** Long text for the screen, with every hidden character written out. */
export const shown = (text: string) =>
  visible(text.length > MAX_SHOWN ? `${text.slice(0, MAX_SHOWN)}\n\nShortened.` : text);

export function readArguments(text: string): Fields {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    // The iPhone keyboard types these unless smart punctuation is off.
    const curly = /[“”„]/.test(text) ? ' Use straight quotes (") instead of curly ones.' : '';
    throw new Error(`The arguments aren’t valid JSON.${curly}`);
  }
  if (!isRecord(value)) throw new Error('The arguments must be a JSON object, such as {}.');
  if (bytes(JSON.stringify(value)) > MAX_ARGUMENTS) throw new Error('The arguments are larger than 64 KiB.');
  return value;
}

function readServers(value: unknown): Server[] {
  check(isRecord(value) && Array.isArray(value.servers) && value.servers.length <= 100);
  return value.servers.map((server: unknown) => {
    check(isRecord(server) && word(server.name) && word(server.origin, 2048));
    return { name: server.name, origin: server.origin };
  });
}

function readApps(value: unknown): App[] {
  check(isRecord(value) && Array.isArray(value.apps) && value.apps.length <= 200);
  return value.apps.map((app: unknown) => {
    check(isRecord(app) && word(app.itemId) && UUID.test(app.itemId) && word(app.name));
    check(typeof app.title === 'string' && app.title.length <= 512 && typeof app.readOnly === 'boolean');
    check(word(app.uri, 4096) && app.uri.startsWith('ui://') && isRecord(app.inputSchema));
    return {
      itemId: app.itemId,
      name: app.name,
      title: app.title || app.name,
      uri: app.uri,
      readOnly: app.readOnly,
      inputSchema: app.inputSchema,
    };
  });
}

const STRINGS: Record<string, string[]> = {
  text: ['text'],
  image: ['data', 'mimeType'],
  audio: ['data', 'mimeType'],
  resource_link: ['uri', 'name'],
};

// An app's library rejects a whole result over one block that MCP doesn't define.
function isBlock(block: unknown): block is Fields {
  if (!isRecord(block) || typeof block.type !== 'string') return false;
  if (block.type === 'resource') {
    const { resource } = block;
    return isRecord(resource) && typeof resource.uri === 'string' &&
      (typeof resource.text === 'string' || typeof resource.blob === 'string');
  }
  return Object.hasOwn(STRINGS, block.type) &&
    STRINGS[block.type]!.every((field) => typeof block[field] === 'string');
}

function readResult(value: unknown): Result {
  check(isRecord(value) && Array.isArray(value.content));
  return {
    content: value.content.filter(isBlock),
    ...(isRecord(value.structuredContent) && { structuredContent: value.structuredContent }),
    ...(value.isError === true && { isError: true as const }),
  };
}

function readHtml(value: unknown, uri: string): string {
  check(isRecord(value) && Array.isArray(value.contents) && value.contents.length === 1);
  const [content] = value.contents as unknown[];
  check(isRecord(content) && content.uri === uri && content.mimeType === MIME && typeof content.text === 'string');
  check(bytes(content.text) <= MAX_HTML);
  return content.text;
}

/** What a result says, as text. Nothing in it is rendered, opened or fetched. */
export function describe(result: Result): string {
  const parts = result.content.map((block) => {
    if (block.type === 'text') return block.text as string;
    if (block.type === 'resource_link') return `Link, not opened: ${block.uri}`;
    if (block.type === 'resource') return ((block.resource as Fields).text as string | undefined) ?? 'A file, not shown.';
    return block.type === 'image' ? 'An image, not shown.' : 'Audio, not played.';
  });
  if (result.structuredContent) parts.push(JSON.stringify(result.structuredContent, null, 2));
  return shown(parts.join('\n\n')) || 'The tool returned nothing.';
}

const forApp = (result: Result): Result =>
  JSON.stringify(result).length <= MAX_RESULT
    ? result
    : { content: [{ type: 'text', text: 'This result is too large for the app.' }], isError: true };

/** Only what a person can read in full may be offered for copying. Joined emoji stay allowed. */
function suggested(params: Fields): string | null {
  const blocks: unknown[] = Array.isArray(params.content) ? params.content : [params.content];
  const texts = blocks.map((block) => (isRecord(block) && block.type === 'text' ? block.text : null));
  if (params.role !== 'user' || !texts.every((text) => typeof text === 'string')) return null;
  const text = texts.join('\n').trim();
  const plain = text.replace(/\u200d/g, '');
  return text && text.length <= MAX_TEXT && visible(plain) === plain ? text : null;
}

const reason = (error: unknown) =>
  visible(String((error as Error | null)?.message || 'Globe couldn’t complete this.').slice(0, 600));

export class McpApps {
  servers: Server[] | null = null;
  server: Server | null = null;
  apps: App[] | null = null;
  app: App | null = null;
  text = '{}';
  pending: Pending | null = null;
  /** What is going on now, such as "Running the tool…". */
  busy = '';
  message = '';
  result: Result | null = null;
  frame: Frame | null = null;
  /** Text that the app would like to send. Globe only offers it for copying. */
  suggestion: string | null = null;
  readonly allowed: boolean;

  #context: DirectContext;
  #newSecret: () => string;
  #changed: () => void;
  #post: (frame: Frame, message: unknown) => void;
  #clock: () => number;
  #look: Look;
  #closed = false;
  #calling = false;
  #declines = 0;
  #askedAt = 0;

  constructor(
    context: DirectContext,
    options: {
      newSecret: () => string;
      changed?: () => void;
      post?: (frame: Frame, message: unknown) => void;
      clock?: () => number;
      look?: Look;
    },
  ) {
    this.#context = context;
    this.#newSecret = options.newSecret;
    this.#changed = options.changed ?? (() => {});
    this.#post = options.post ?? (() => {});
    this.#clock = options.clock ?? Date.now;
    this.#look = options.look ?? { theme: 'dark', variables: {} };
    const { permissions } = context;
    this.allowed = permissions.includes('mcp-apps:operate') && permissions.includes('orchestration:operate') &&
      !permissions.includes('guest');
  }

  get live() {
    return this.allowed && !this.#closed && this.#context.current();
  }

  get #idle() {
    return this.live && !this.busy && !this.pending;
  }

  #draw() {
    if (!this.#closed) this.#changed();
  }

  #say(message: string) {
    this.message = message;
    this.#draw();
  }

  async #request(tag: string, payload: Fields): Promise<unknown> {
    if (!this.live) throw new Error('This thread changed. Open the tool again.');
    const value = await this.#context.request(tag, payload);
    if (!this.live) throw new Error('This thread changed. Open the tool again.');
    return value;
  }

  async #run(label: string, work: () => Promise<void>) {
    if (!this.#idle) return;
    this.busy = label;
    this.message = '';
    this.#draw();
    try {
      await work();
    } catch (error) {
      this.message = reason(error);
    }
    this.busy = '';
    this.#draw();
  }

  /** Lists what is set up on the computer. It contacts none of the servers. */
  start() {
    const { projectId, threadId } = this.#context;
    return this.#run('Loading servers…', async () => {
      this.servers = readServers(await this.#request('orbit.mcpApps.servers', { projectId, threadId }));
    });
  }

  choose(server: Server) {
    if (!this.#idle || server === this.server || !this.servers?.includes(server)) return;
    this.closeApp();
    this.server = server;
    this.apps = this.app = this.result = null;
    this.#say('');
  }

  /** The first time that Globe contacts the chosen server. */
  load() {
    const { projectId, threadId } = this.#context;
    const { server } = this;
    if (!server || !this.#idle) return;
    this.closeApp();
    this.apps = this.app = this.result = null;
    return this.#run('Loading tools…', async () => {
      this.apps = readApps(await this.#request('orbit.mcpApps.tools', { projectId, threadId, server: server.name }));
    });
  }

  pick(app: App | null) {
    if (!this.#idle || (app && !this.apps?.includes(app))) return;
    this.closeApp();
    this.app = app;
    this.text = '{}';
    this.result = null;
    this.#say('');
  }

  edit(text: string) {
    if (!this.#idle) return;
    this.text = text;
    this.#say('');
  }

  review() {
    const { app, server } = this;
    if (!app || !server || !this.#idle) return;
    let args: Fields;
    try {
      args = readArguments(this.text);
    } catch (error) {
      return this.#say(reason(error));
    }
    this.#ask(server, app, args, false, () => this.#open(app, args), () => {});
  }

  #ask(server: Server, app: App, args: Fields, fromApp: boolean, run: Pending['run'], decline: Pending['decline']) {
    this.pending = { server, app, text: visible(JSON.stringify(args, null, 2)), fromApp, run, decline };
    this.#askedAt = this.#clock();
    this.#say('');
  }

  // The button holds the question it was drawn for. A replaced one does nothing.
  async confirm(asked: Pending) {
    if (asked !== this.pending || this.busy || !this.live) return;
    if (asked.fromApp && this.#clock() - this.#askedAt < ARM_DELAY) return;
    this.pending = null;
    await asked.run();
  }

  cancel(asked: Pending) {
    if (asked !== this.pending) return;
    this.pending = null;
    asked.decline();
    this.#say('Nothing ran.');
  }

  async #call(app: App, args: Fields): Promise<Result> {
    const { threadId } = this.#context;
    this.#calling = true;
    try {
      return readResult(
        await this.#request('mcpApps.callTool', { threadId, itemId: app.itemId, name: app.name, arguments: args }),
      );
    } catch (error) {
      // Only an error that says the call was refused proves that nothing ran.
      if ((error as { uncertain?: unknown } | null)?.uncertain === false) throw error;
      throw new Error(`The tool may have run. Check before you run it again. ${reason(error)}`);
    } finally {
      this.#calling = false;
    }
  }

  #open(app: App, args: Fields) {
    this.closeApp();
    this.result = null;
    return this.#run('Running the tool…', async () => {
      const result = await this.#call(app, args);
      this.result = result;
      if (result.isError) {
        this.message = 'The tool reported an error, so its app stays closed.';
        return;
      }
      this.busy = 'Opening the app…';
      this.#draw();
      let html: string;
      try {
        const { threadId } = this.#context;
        html = readHtml(
          await this.#request('mcpApps.readResource', { threadId, itemId: app.itemId, uri: app.uri }),
          app.uri,
        );
      } catch (error) {
        throw new Error(`The tool ran, but its app couldn’t be opened. ${reason(error)}`);
      }
      this.#declines = 0;
      this.frame = {
        app, arguments: args, result, html, secret: this.#newSecret(),
        asked: false, ready: false, checking: false, height: 320,
      };
    });
  }

  closeApp(message?: string) {
    if (!this.frame) return;
    this.frame = null;
    this.suggestion = null;
    if (this.pending?.fromApp) this.pending = null;
    if (message !== undefined) this.message = message;
    this.#draw();
  }

  /** For the page of `frame`, which can still report after another one opened. */
  stop(frame: Frame, message: string) {
    if (frame === this.frame) this.closeApp(message);
  }

  dismissSuggestion() {
    this.suggestion = null;
    this.#draw();
  }

  /** Text from the WebView. The app can also write here, but without the secret. */
  receive(frame: Frame, data: unknown) {
    if (frame !== this.frame || typeof data !== 'string' || data.length > MAX_MESSAGE) return;
    let envelope: unknown;
    try {
      envelope = JSON.parse(data);
    } catch {
      return;
    }
    if (!isRecord(envelope) || envelope.secret !== frame.secret) return;
    if (!this.live) return this.closeApp();
    if (envelope.stopped !== undefined) {
      return this.closeApp(
        envelope.stopped === 'flood'
          ? 'The app sent too many messages, so Globe closed it.'
          : 'The app tried to leave its page, so Globe closed it.',
      );
    }
    const { message } = envelope;
    if (!isRecord(message) || message.jsonrpc !== '2.0' || typeof message.method !== 'string') return;
    const { id, method } = message;
    const params = isRecord(message.params) ? message.params : {};
    if (id === undefined) return this.#notified(frame, method, params);
    if (!word(id, 128) && !Number.isFinite(id)) return;
    this.#requested(frame, id as Id, method, params);
  }

  #send(frame: Frame, message: Fields) {
    if (frame === this.frame && this.live) this.#post(frame, { jsonrpc: '2.0', ...message });
  }

  #fail(frame: Frame, id: Id, code: number, message: string) {
    this.#send(frame, { id, error: { code, message } });
  }

  #requested(frame: Frame, id: Id, method: string, params: Fields) {
    if (method === 'ping') return this.#send(frame, { id, result: {} });
    if (method === 'ui/initialize') return this.#initialize(frame, id);
    if (!frame.ready) return this.#fail(frame, id, -32600, 'Initialize first.');
    if (method === 'tools/call') return void this.#appCall(frame, id, params);
    if (method === 'resources/read') {
      const { uri } = frame.app;
      if (params.uri !== uri) return this.#fail(frame, id, -32602, 'An app can only read its own page.');
      // From the copy that is already here. An app can't make Globe fetch.
      return this.#send(frame, { id, result: { contents: [{ uri, mimeType: MIME, text: frame.html }] } });
    }
    if (method === 'ui/message') return this.#suggest(frame, id, params);
    this.#fail(frame, id, -32601, 'Globe doesn’t support this method.');
  }

  #initialize(frame: Frame, id: Id) {
    if (frame.asked) return this.#fail(frame, id, -32600, 'Already initialized.');
    frame.asked = true;
    this.#send(frame, {
      id,
      result: {
        protocolVersion: PROTOCOL,
        hostInfo: { name: 'globe', version: '1' },
        hostCapabilities: { serverTools: {}, serverResources: {}, message: { text: {} } },
        hostContext: {
          theme: this.#look.theme,
          styles: { variables: this.#look.variables },
          platform: 'mobile',
          displayMode: 'inline',
          availableDisplayModes: ['inline'],
          containerDimensions: { maxHeight: MAX_HEIGHT },
          deviceCapabilities: { touch: true, hover: false },
          toolInfo: { tool: { name: frame.app.name, inputSchema: frame.app.inputSchema } },
        },
      },
    });
  }

  #notified(frame: Frame, method: string, params: Fields) {
    if (method === 'ui/notifications/initialized' && frame.asked && !frame.ready) {
      frame.ready = true;
      this.#send(frame, { method: 'ui/notifications/tool-input', params: { arguments: frame.arguments } });
      this.#send(frame, { method: 'ui/notifications/tool-result', params: forApp(frame.result) });
      this.#draw();
    } else if (method === 'ui/notifications/size-changed' && Number.isFinite(params.height)) {
      const height = Math.round(Math.min(MAX_HEIGHT, Math.max(MIN_HEIGHT, params.height as number)));
      if (height === frame.height) return;
      frame.height = height;
      this.#draw();
    }
  }

  // One at a time. A second request is refused and never waits behind the first.
  async #appCall(frame: Frame, id: Id, params: Fields) {
    const { app } = frame;
    const { server } = this;
    if (!server || params.name !== app.name) return this.#fail(frame, id, -32602, 'An app can only call its own tool.');
    let args: Fields;
    try {
      args = readArguments(JSON.stringify(params.arguments ?? {}));
    } catch (error) {
      return this.#fail(frame, id, -32602, reason(error));
    }
    if (this.#declines >= MAX_DECLINES) return this.#fail(frame, id, -32000, 'The person declined. Stop asking.');
    if (!this.#idle || frame.checking) return this.#fail(frame, id, -32000, 'Another request is waiting.');
    frame.checking = true;
    let info: unknown;
    try {
      const { threadId } = this.#context;
      info = await this.#request('mcpApps.toolInfo', { threadId, itemId: app.itemId, name: app.name });
    } catch {
      return this.#fail(frame, id, -32000, 'This tool can’t be called now.');
    } finally {
      frame.checking = false;
    }
    if (frame !== this.frame) return;
    if (!isRecord(info) || info.callable !== true || !this.#idle) {
      return this.#fail(frame, id, -32000, 'This tool can’t be called now.');
    }
    const run = async () => {
      this.#declines = 0;
      await this.#run('Running the tool…', async () => {
        try {
          const result = await this.#call(app, args);
          // A closed app's result belongs to nothing on screen any more.
          if (frame !== this.frame) return;
          this.result = result;
          this.#send(frame, { id, result: forApp(result) });
        } catch (error) {
          // The person sees why. It can name things on the computer, so the app doesn't.
          this.#fail(frame, id, -32000, 'The call failed.');
          throw error;
        }
      });
    };
    this.#ask(server, { ...app, readOnly: info.readOnly === true }, args, true, run, () => {
      this.#declines += 1;
      this.#fail(frame, id, -32000, 'The person declined this call.');
    });
  }

  #suggest(frame: Frame, id: Id, params: Fields) {
    const text = suggested(params);
    if (text === null) return this.#fail(frame, id, -32602, 'Only short, readable text from the user role is accepted.');
    if (this.suggestion !== null) return this.#fail(frame, id, -32000, 'Earlier text is still waiting.');
    this.suggestion = text;
    this.#draw();
    // It wasn't sent, and the app mustn't say that it was.
    this.#send(frame, { id, result: { isError: true } });
  }

  close() {
    if (this.#closed) return;
    if (this.#calling) this.#context.notice('An MCP tool was still running when its panel closed. It may have finished.');
    this.#closed = true;
    this.frame = this.pending = this.suggestion = null;
  }
}
