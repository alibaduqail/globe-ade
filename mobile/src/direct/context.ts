// What the terminal, repository, automation and MCP panels get from a direct
// T3 connection. A context belongs to one connection, one thread and one
// checkout. When any of them changes, the panel is unmounted with its context.

export type DirectContext = {
  readonly sessionId: string;
  readonly projectId: string;
  readonly threadId: string;
  /** The thread's checkout: its worktree, or the project's folder. */
  readonly cwd: string;
  /** The same folder if the thread has a worktree of its own, and otherwise null. The app always sets it. */
  readonly worktreePath?: string | null;
  /**
   * What the computer granted this session, never what was asked for. A guest's
   * also has `guest` in it, and never `orchestration:operate`.
   */
  readonly permissions: readonly string[];
  /**
   * Resolves with the value of the reply and rejects with a `DirectError`.
   * Nothing is ever sent twice.
   */
  request(tag: string, payload: Record<string, unknown>): Promise<unknown>;
  /**
   * Calls `onChunk` once for each value. `onError` is called at most once, when
   * the stream ends on its own. A stream that finished normally gives
   * `STREAM_ENDED`. After the returned function or after the context is no
   * longer current, neither is called.
   */
  subscribe(
    tag: string,
    payload: Record<string, unknown>,
    onChunk: (value: unknown) => void,
    onError: (reason: string) => void,
  ): () => void;
  /** False from the moment that the connection, thread or checkout changed. */
  current(): boolean;
  /** Shows one line over the panel. */
  notice(text: string): void;
};

/** The reason in `onError` when the computer finished the stream, as after a commit. */
export const STREAM_ENDED = 'The stream ended.';

/** Why a request failed, in words for the person. */
export class DirectError extends Error {
  /** It may have been carried out. Look at the result before trying again. */
  readonly uncertain: boolean;
  /** What the computer sent, such as `{ _tag, failure, orbitFailure }`. */
  readonly body: Readonly<Record<string, unknown>>;

  constructor(message: string, uncertain: boolean, body: Record<string, unknown> = {}) {
    super(message);
    this.name = 'DirectError';
    this.uncertain = uncertain;
    this.body = body;
  }
}
