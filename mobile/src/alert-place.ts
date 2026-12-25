/** Where an alert leads, as the extension wrote it. The ids are the computer's own. */
export type AlertPlace = { by: string; space: string; task?: number; entry: number };

/** Checks it, because a tap on any other notification ends up here too. */
export function readPlace(value: unknown): AlertPlace | null {
  if (typeof value !== 'object' || value === null) return null;
  const { by, space, task, entry } = value as Record<string, unknown>;
  if (typeof by !== 'string' || typeof space !== 'string' || !Number.isSafeInteger(entry)) return null;
  if (task !== undefined && !Number.isSafeInteger(task)) return null;
  return { by, space, entry: entry as number, ...(task !== undefined && { task: task as number }) };
}
