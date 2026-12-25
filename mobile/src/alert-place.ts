/**
 * What an alert is about, as the extension wrote it: a post, or a thread that
 * waits. The ids are the computer's own.
 */
export type AlertPlace = { by: string; space: string; task?: number } & (
  | { entry: number }
  | { thread: string }
);

const isId = (value: unknown): value is number => Number.isSafeInteger(value);

/** Checks it, because a tap on any other notification ends up here too. */
export function readPlace(value: unknown): AlertPlace | null {
  if (typeof value !== 'object' || value === null) return null;
  const { by, space, task, entry, thread } = value as Record<string, unknown>;
  if (typeof by !== 'string' || typeof space !== 'string') return null;
  if (task !== undefined && !isId(task)) return null;
  const place = { by, space, ...(task !== undefined && { task }) };
  if (typeof thread === 'string') return { ...place, thread };
  return isId(entry) ? { ...place, entry } : null;
}
