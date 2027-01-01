// Requests and streams over one socket, in the JSON of Effect RPC. A lost
// socket ends everything on it. Nothing moves to the next one.

import type { Clock } from '../connection.ts';
import { byteLength } from '../protocol.ts';
import { DirectError } from './context.ts';

export type Wire = { send(text: string): void; close(): void };
export type WireEvents = { open(): void; message(data: unknown): void; close(): void };
export type OpenWire = (url: string, headers: Record<string, string>, events: WireEvents) => Wire;

type Call = {
  deadline: number;
  done(result: { value: unknown } | { error: DirectError }): void;
  chunk?(value: unknown): void;
};

export const TIMES = { heartbeat: 20_000, answer: 60_000 };
const MAX_FRAME = 2 * 1024 * 1024;
const UNCERTAIN = 'Delivery is uncertain. Check the thread before retrying.';

const record = (value: unknown) =>
  (typeof value === 'object' && value !== null && !Array.isArray(value) ? value : {}) as Record<string, unknown>;

/** A failure that isn't the computer's own clear "no" may have gone through. */
function failure(exit: Record<string, unknown>): DirectError {
  const causes = Array.isArray(exit.cause) ? exit.cause.map(record) : [];
  const [first] = causes;
  if (first?._tag !== 'Fail') return new DirectError('Globe didn’t confirm this.', true);
  const body = record(first.error);
  const message = [body.detail, body.message, body.cause].find((one) => typeof one === 'string' && one);
  const uncertain = body.message === UNCERTAIN || body.detail === UNCERTAIN || body.orbitFailure === 'unknown' ||
    (body._tag === 'OrbitIssuesError' && String(body.message).includes('may have applied'));
  return new DirectError(String(message ?? 'Globe declined this.'), uncertain, body);
}

export function createRpc(clock: Clock, lost: () => void) {
  const calls = new Map<number, Call>();
  let wire: Wire | null = null;
  let next = 0;
  let waitingForPong = false;
  let stopBeat = () => {};

  function write(frame: string) {
    try {
      if (!wire) throw new Error('closed');
      wire.send(frame);
    } catch {
      lost();
    }
  }

  function beat() {
    stopBeat = clock.setTimeout(() => {
      const late = [...calls.values()].some(({ deadline }) => deadline < clock.now());
      if (waitingForPong || late) return lost();
      waitingForPong = true;
      write('{"_tag":"Ping"}');
      if (wire) beat();
    }, TIMES.heartbeat);
  }

  return {
    start(opened: Wire) {
      wire = opened;
      beat();
    },

    receive(data: unknown) {
      let frame: Record<string, unknown>;
      try {
        frame = record(JSON.parse(String(data)));
      } catch {
        return lost();
      }
      if (frame._tag === 'Pong') {
        waitingForPong = false;
        return;
      }
      const id = frame.requestId as number;
      const call = calls.get(id);
      // The last words of a stream that was just left.
      if (!call) return;
      if (frame._tag === 'Chunk' && call.chunk && Array.isArray(frame.values)) {
        call.deadline = Infinity;
        write(JSON.stringify({ _tag: 'Ack', requestId: id }));
        // A value can end the stream that it came on.
        for (const value of frame.values) if (calls.get(id) === call) call.chunk(value);
      } else if (frame._tag === 'Exit') {
        calls.delete(id);
        const exit = record(frame.exit);
        call.done(exit._tag === 'Success' ? { value: exit.value } : { error: failure(exit) });
      } else lost();
    },

    /** `done` is called once, unless `interrupt` comes first. */
    send(
      tag: string,
      payload: Record<string, unknown>,
      done: Call['done'],
      chunk?: Call['chunk'],
    ): number | null {
      const id = ++next;
      const frame = JSON.stringify({ _tag: 'Request', id, tag, payload, headers: [] });
      if (byteLength(frame) > MAX_FRAME) {
        done({ error: new DirectError('This is too large to send.', false) });
        return null;
      }
      if (!wire) {
        done({ error: new DirectError('This phone isn’t connected.', false) });
        return null;
      }
      calls.set(id, { done, chunk, deadline: clock.now() + TIMES.answer });
      write(frame);
      return id;
    },

    interrupt(id: number | null) {
      if (id !== null && calls.delete(id)) write(JSON.stringify({ _tag: 'Interrupt', requestId: id }));
    },

    close() {
      stopBeat();
      const old = wire;
      wire = null;
      const open = [...calls.values()];
      calls.clear();
      old?.close();
      for (const call of open) {
        call.done({ error: new DirectError('The connection ended before Globe confirmed this.', true) });
      }
    },
  };
}

export type Rpc = ReturnType<typeof createRpc>;
