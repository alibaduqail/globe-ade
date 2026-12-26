// The cloud assistants of one account: which there are, and the messages
// between each one and the computer that added it. All else that is known of an
// assistant is in its own object.

import { decode } from '../../mobile/src/connect/bytes.ts';
import { CODE_MS, MAKERS, isTask, readWhat, type Assistant, type Maker } from './assistant.ts';
import type { Env } from './env.ts';
import { mac, random } from './secrets.ts';
import { publicAddress } from './web.ts';

/** `name` is that of its object, made here, so that nobody can pick another's. */
type Seat = { assistant: string; maker: Maker; device: string; name: string };
type Message = Record<string, unknown>;
type Shown = { list: string; said: Map<string, number> };

const MOST_SEATS = 10;
/** No letter or digit that looks like another one. */
const LETTERS = 'ACDEFHJKMNPQRTUWXY34679';
const CODE_LENGTH = 8;

export const codeDigest = (env: Env, code: string) => mac(env, `globe-connect assistant code v1\n${code}`);

/** What a person typed, as Globe wrote it. */
export const readCode = (typed: string) => typed.toUpperCase().replace(/[\s-]/g, '');

function makeCode(): string {
  const most = 256 - (256 % LETTERS.length);
  let code = '';
  while (code.length < CODE_LENGTH) {
    const [byte] = crypto.getRandomValues(new Uint8Array(1)) as unknown as [number];
    if (byte < most) code += LETTERS[byte % LETTERS.length];
  }
  return code;
}

/** Why a message was refused, in the shape of an `error`. */
export class SeatError extends Error {
  readonly code: string;
  constructor(code: string, message: string) {
    super(message);
    this.code = code;
  }
}
const invalid = () => new SeatError('invalid', 'Not a message about an assistant.');
const unknown = () => new SeatError('not_found', 'This computer has no such assistant.');

export class Seats {
  readonly #kv: SyncKvStorage;
  readonly #env: Env;
  readonly #socketOf: (device: string) => WebSocket | undefined;
  /** What each connection was told. A new one is told everything again. */
  readonly #shown = new WeakMap<WebSocket, Shown>();
  /** One at a time, so that nothing old is told after something new. */
  #turn: Promise<void> = Promise.resolve();

  constructor(kv: SyncKvStorage, env: Env, socketOf: (device: string) => WebSocket | undefined) {
    this.#kv = kv;
    this.#env = env;
    this.#socketOf = socketOf;
  }

  #list(): Seat[] {
    return this.#kv.get<Seat[]>('assistants') ?? [];
  }

  #stub(name: string): DurableObjectStub<Assistant> {
    return this.#env.ASSISTANT.getByName(name);
  }

  /** Does what a computer asks. What its `done` says besides, or a `SeatError`. */
  async take(account: string, device: string, message: Message): Promise<object> {
    const { type, assistant } = message;
    if (typeof assistant !== 'string' || !decode(assistant, 16)) throw invalid();
    const seat = this.#list().find((one) => one.device === device && one.assistant === assistant);
    if (type === 'assistant_add') return this.#add(account, device, assistant, message.maker, seat);
    if (type === 'assistant_remove') {
      if (seat) this.drop((one) => one.name === seat.name);
      if (!(await this.end())) throw new SeatError('failed', 'The assistant is not gone yet. Try again.');
      void this.tell(device).catch(() => {});
      return {};
    }
    if (!seat) throw unknown();
    const stub = this.#stub(seat.name);
    switch (type) {
      case 'assistant_code': {
        const until = Date.now() + CODE_MS;
        let code: string;
        let digest: string;
        do {
          code = makeCode();
          digest = codeDigest(this.#env, code);
        } while (!(await this.#env.ASSISTANT_CODE.getByName(digest).hold(seat.name, until)));
        if (!(await stub.newCode({ digest, until }))) throw unknown();
        return { code, until };
      }
      case 'assistant_key': {
        const key = await stub.newKey();
        if (key === null) throw unknown();
        return { key };
      }
      case 'assistant_wake': {
        const { url, key } = message;
        const off = url === undefined && key === undefined;
        const address = publicAddress(url);
        const isKey = typeof key === 'string' && /^[\x21-\x7e]{1,512}$/.test(key);
        if (!off && (!address || !isKey)) throw invalid();
        const hook = off ? null : { url: address!.href, key: key as string };
        if (!(await stub.setHook(hook))) throw unknown();
        return {};
      }
      case 'assistant_say': {
        const what = readWhat(message.what);
        const { seq, task } = message;
        if (!Number.isSafeInteger(seq) || (seq as number) < 1 || !isTask(task) || !what) throw invalid();
        const came = await stub.say(seq as number, task, what);
        if (came === 'limit') throw new SeatError('limit', 'No more fits for this assistant.');
        if (came === 'not_found') throw new SeatError('not_found', 'That task is not open.');
        return {};
      }
      case 'assistant_heard': {
        if (!Number.isSafeInteger(message.n) || (message.n as number) < 1) throw invalid();
        await stub.heard(message.n as number);
        return {};
      }
    }
    throw invalid();
  }

  async #add(
    account: string,
    device: string,
    assistant: string,
    maker: unknown,
    seat: Seat | undefined,
  ): Promise<object> {
    if (typeof maker !== 'string' || !Object.hasOwn(MAKERS, maker)) throw invalid();
    if (seat && seat.maker !== maker) throw new SeatError('invalid', 'That assistant has another maker.');
    if (!seat) {
      const list = this.#list();
      if (list.length >= MOST_SEATS) throw new SeatError('limit', `At most ${MOST_SEATS} assistants.`);
      seat = { assistant, maker: maker as Maker, device, name: random(16) };
      this.#kv.put('assistants', [...list, seat]);
    }
    // Again too, in case it didn't get through the first time.
    await this.#stub(seat.name).start({ name: seat.name, account, device, maker: seat.maker });
    void this.tell(device).catch(() => {});
    return {};
  }

  /** Takes seats off the list. `end` then ends what they had. */
  drop(gone: (seat: Pick<Seat, 'device' | 'name'>) => boolean) {
    const list = this.#list();
    const ending = list.filter(gone).map(({ name }) => name);
    if (ending.length === 0) return;
    this.#kv.put('assistants', list.filter((seat) => !gone(seat)));
    this.#kv.put('ending', [...this.ending(), ...ending]);
  }

  ending(): string[] {
    return this.#kv.get<string[]>('ending') ?? [];
  }

  /** Ends the tokens and tasks of dropped seats. `false` if one is left. */
  async end(): Promise<boolean> {
    await Promise.all(
      this.ending().map(async (name) => {
        try {
          await this.#stub(name).end();
        } catch {
          return;
        }
        const rest = this.ending().filter((one) => one !== name);
        if (rest.length > 0) this.#kv.put('ending', rest);
        else this.#kv.delete('ending');
      }),
    );
    return this.ending().length === 0;
  }

  /** Tells a computer how its assistants stand, and what they said. */
  tell(device: string): Promise<void> {
    const turn = this.#turn.then(() => this.#tell(device));
    this.#turn = turn.catch(() => {});
    return turn;
  }

  async #tell(device: string) {
    const socket = this.#socketOf(device);
    if (!socket) return;
    const shown = this.#shown.get(socket) ?? { list: '', said: new Map<string, number>() };
    this.#shown.set(socket, shown);
    const seats = this.#list().filter((seat) => seat.device === device);
    const news = await Promise.all(
      seats.map(async (seat) => {
        const { said = [], ...status } = (await this.#stub(seat.name).news(shown.said.get(seat.name) ?? 0)) ?? {
          linked: false, looked: null, wakes: false, seq: 0,
        };
        return { seat, status, said };
      }),
    );
    const assistants = news.map(({ seat, status }) => ({ assistant: seat.assistant, ...status }));
    // The computer knows of a new `seq` itself.
    const list = JSON.stringify(assistants.map(({ seq: _, ...rest }) => rest));
    if (list !== shown.list) socket.send(JSON.stringify({ type: 'assistants', assistants }));
    shown.list = list;
    for (const { seat, said } of news) {
      for (const { n, at, task, what } of said) {
        const { assistant } = seat;
        socket.send(JSON.stringify({ type: 'assistant_said', assistant, n, at, task, what: JSON.parse(what) }));
        shown.said.set(seat.name, n);
      }
    }
  }
}
