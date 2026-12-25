// A thread as a flat list of small rows. A row that didn't change keeps its
// object, so a streamed word redraws one row and not the whole list.

import { blocks, type Blocks } from './markdown.ts';
import type { Item, Turn } from './protocol.ts';

export type Row =
  | { key: string; type: 'prompt'; turn: string; text: string; pictures: number }
  /** One Markdown block of a reply. */
  | { key: string; type: 'block'; turn: string; item: string; raw: string }
  /** Thinking or a tool call, folded until the user opens it. */
  | { key: string; type: 'fold'; turn: string; item: Item }
  | { key: string; type: 'end'; turn: string; state: Turn['state']; errors?: string };

function same(a: Row, b: Row): boolean {
  const fields = Object.keys(a) as (keyof Row)[];
  return fields.length === Object.keys(b).length && fields.every((field) => a[field] === b[field]);
}

/** Holds what the last call made, for one thread on screen. */
export function createRows() {
  let rows = new Map<string, Row>();
  let parsed = new Map<string, Blocks>();

  return (turns: Turn[]): Row[] => {
    const nextRows = new Map<string, Row>();
    const nextParsed = new Map<string, Blocks>();
    const add = (row: Row) => {
      const old = rows.get(row.key);
      nextRows.set(row.key, old && same(old, row) ? old : row);
    };
    for (const turn of turns) {
      const id = turn.id;
      if (turn.prompt !== undefined) {
        const pictures = turn.pictures ?? 0;
        add({ key: `${id}/prompt`, type: 'prompt', turn: id, text: turn.prompt, pictures });
      }
      for (const item of turn.items) {
        const key = `${id}/${item.id}`;
        if (item.kind !== 'text') {
          add({ key, type: 'fold', turn: id, item });
          continue;
        }
        const read = blocks(item.text, parsed.get(key));
        nextParsed.set(key, read);
        read.raws.forEach((raw, index) => {
          add({ key: `${key}/${index}`, type: 'block', turn: id, item: item.id, raw });
        });
      }
      const errors = turn.state === 'failed' ? turn.errors.join('\n') : undefined;
      add({
        key: `${id}/end`,
        type: 'end',
        turn: id,
        state: turn.state,
        ...(errors === undefined ? {} : { errors }),
      });
    }
    rows = nextRows;
    parsed = nextParsed;
    return [...rows.values()];
  };
}

/** The whole reply of a turn, to copy. */
export function replyText(turn: Turn): string {
  return turn.items
    .flatMap((item) => (item.kind === 'text' ? [item.text] : []))
    .join('\n\n');
}
