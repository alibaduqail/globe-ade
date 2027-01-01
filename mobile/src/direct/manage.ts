// What a phone may do to a whole thread of a direct project, in the words of
// its menus. Globe takes a new title, a pin and a snooze from a session that
// may send and approve.

import { timeLabel } from '../present.ts';
import type { Manage, Managing } from './client.ts';
import type { Row } from './projection.ts';

export type Act = {
  label: string;
  detail?: string;
  /** Null opens the field for a new title. */
  change: Manage | null;
};

const HOUR = 3_600_000;

/** Later today, and tomorrow at eight, in the phone's own time. */
export function snoozeChoices(now: number): { label: string; until: number }[] {
  const morning = new Date(now);
  morning.setDate(morning.getDate() + 1);
  morning.setHours(8, 0, 0, 0);
  return [
    { label: 'Snooze for an hour', until: now + HOUR },
    { label: 'Snooze for 4 hours', until: now + 4 * HOUR },
    { label: 'Snooze until tomorrow', until: morning.getTime() },
  ];
}

/** What the menu of a thread offers, from what its row shows now. */
export function threadActs(row: Row, now: number): Act[] {
  const pin: Act = row.pinned ? { label: 'Unpin', change: { kind: 'unpin' } } : { label: 'Pin', change: { kind: 'pin' } };
  const rename: Act = { label: 'Rename…', change: null };
  if (row.snoozed) {
    const until = row.snoozedUntil ? `Snoozed until ${timeLabel(row.snoozedUntil, now)}` : 'Snoozed';
    return [{ label: 'Wake', detail: until, change: { kind: 'wake' } }, pin, rename];
  }
  const snooze = snoozeChoices(now).map(({ label, until }) => ({
    label, detail: timeLabel(until, now), change: { kind: 'snooze', until } as const,
  }));
  return [pin, rename, ...snooze];
}

const DOING: Record<Managing['kind'], string> = {
  rename: 'Renaming…', pin: 'Pinning…', unpin: 'Unpinning…', snooze: 'Snoozing…', wake: 'Waking…',
};

/** What a change to the thread says until it is settled, or put away. */
export const managingText = (managing: Managing) =>
  managing.state === 'pending' ? DOING[managing.kind] : (managing.problem ?? 'Globe didn’t take this change.');
