// The rows of a transcript, the newest first, as its upside-down list wants
// them. A reply is one row for each Markdown block, so a word that arrives
// redraws only the block that it is in.

import { blocks, type Blocks } from '../markdown.ts';
import type { Item } from './projection.ts';

export type TranscriptRow = {
  key: string;
  kind: 'prompt' | 'block' | 'tool';
  text: string;
  /** The whole message, for copying. */
  whole: string;
};

export function createRows() {
  let held = new Map<string, Blocks>();
  return (items: readonly Item[]): TranscriptRow[] => {
    const next = new Map<string, Blocks>();
    const rows: TranscriptRow[] = [];
    for (const item of items) {
      if (item.kind !== 'assistant') {
        const kind = item.kind === 'tool' ? 'tool' : 'prompt';
        rows.push({ key: item.id, kind, text: item.text, whole: item.text });
        continue;
      }
      const split = blocks(item.text, held.get(item.id));
      next.set(item.id, split);
      split.raws.forEach((text, at) => {
        rows.push({ key: `${item.id}:${at}`, kind: 'block', text, whole: item.text });
      });
    }
    held = next;
    return rows.reverse();
  };
}
