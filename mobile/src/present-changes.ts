// What the screens show of the files that an agent changed: the list, and one
// diff line by line. Without a screen.

import type { Reply } from './connection.ts';
import { visible } from './present.ts';
import type { ChangeDiff, ChangedFile } from './protocol.ts';

/** The words for a kind of change. A newer computer can have others. */
const KINDS: Record<string, string> = {
  added: 'New',
  modified: 'Edited',
  deleted: 'Deleted',
  renamed: 'Renamed',
  type_changed: 'Type changed',
  conflicted: 'Conflict',
};

const AREAS: Record<string, string> = {
  working: 'Not staged',
  staged: 'Staged',
  committed: 'Committed',
};

const lines = (count: number) => (count === 1 ? '1 line' : `${count} lines`);

/** What there is to say about one file, for the eye and for VoiceOver. */
export function describe(file: ChangedFile) {
  const path = visible(file.path);
  const cut = path.lastIndexOf('/') + 1;
  const kind = KINDS[file.kind] ?? 'Changed';
  const { added, removed } = file;
  const counted = added !== undefined && removed !== undefined;
  return {
    name: path.slice(cut) || path,
    folder: path.slice(0, cut),
    kind,
    added: counted ? `+${added}` : null,
    // A minus sign, which is as wide as the plus.
    removed: counted ? `−${removed}` : null,
    binary: file.binary ?? false,
    spoken: [
      path,
      kind,
      file.from && `was ${visible(file.from)}`,
      file.binary && 'binary file',
      counted && `${lines(added)} added, ${lines(removed)} removed`,
    ]
      .filter(Boolean)
      .join(', '),
  };
}

export type FileRow =
  | { type: 'heading'; key: string; title: string; count: number }
  | { type: 'file'; key: string; file: ChangedFile };

/** The list under a heading for each area, in the computer's order. */
export function fileRows(files: ChangedFile[]): FileRow[] {
  const groups = new Map<string, ChangedFile[]>();
  for (const file of files) {
    const title = AREAS[file.area] ?? 'Other';
    const group = groups.get(title);
    if (group) group.push(file);
    else groups.set(title, [file]);
  }
  return [...groups].flatMap(([title, group]): FileRow[] => [
    { type: 'heading', key: title, title, count: group.length },
    ...group.map((file): FileRow => ({ type: 'file', key: file.id, file })),
  ]);
}

export type DiffRow = {
  key: number;
  /** `place` says where in the file the next lines are. */
  kind: 'same' | 'added' | 'removed' | 'place' | 'note';
  text: string;
  /** It goes on with the line above, which is too long for one row. */
  more: boolean;
};

/** The most of one line that is drawn at once. A minified file is one line. */
const PIECE = 400;

/** The parts of a line, never in the middle of a character. */
function pieces(line: string): string[] {
  if (line.length <= PIECE) return [line];
  const out: string[] = [];
  for (let from = 0; from < line.length; ) {
    let to = Math.min(from + PIECE, line.length);
    const last = line.charCodeAt(to - 1);
    if (to < line.length && last >= 0xd800 && last <= 0xdbff) to += 1;
    out.push(line.slice(from, to));
    from = to;
  }
  return out;
}

const HUNK = /^(@@+) (?:-\S+ )+\+(\d+)\S* @@+ ?(.*)$/;

/**
 * A unified diff as rows that are each short enough to draw. What is before
 * its first change says only what the screen says already.
 */
export function diffRows(diff: string): DiffRow[] {
  const rows: DiffRow[] = [];
  const add = (kind: DiffRow['kind'], text: string) =>
    pieces(text).forEach((piece, i) => rows.push({ key: rows.length, kind, text: piece, more: i > 0 }));
  /** How many signs are before a line. A conflict has one for each side. */
  let signs = 0;
  const all = diff.split('\n');
  if (all.at(-1) === '') all.pop();
  for (const line of all) {
    const hunk = line.startsWith('@@') ? HUNK.exec(line) : null;
    if (hunk) {
      signs = hunk[1]!.length - 1;
      add('place', hunk[3] ? `Line ${hunk[2]} · ${hunk[3]}` : `Line ${hunk[2]}`);
    } else if (signs && line.startsWith('\\')) {
      add('note', 'No new line at the end of the file');
    } else if (signs) {
      const sign = line.slice(0, signs);
      const kind = sign.includes('+') ? 'added' : sign.includes('-') ? 'removed' : 'same';
      add(kind, line.slice(signs).replace(/\r$/, ''));
    }
  }
  return rows;
}

const SPOKEN = { same: '', added: 'Added: ', removed: 'Removed: ', place: '', note: '' };

/** What VoiceOver says for a row. */
export const spokenRow = ({ kind, text, more }: DiffRow): string =>
  `${more ? '' : SPOKEN[kind]}${visible(text).trim() || 'Empty line'}`;

/** Why there are no lines to show. */
export function nothingToShow(diff: ChangeDiff, file: ChangedFile): string {
  if (diff.binary) return 'This is a binary file. It has no text to show.';
  if (/^(old|new) mode /m.test(diff.diff)) return 'Only the file’s permissions changed.';
  if (file.kind === 'added') return 'This file is empty.';
  return 'No line of this file changed.';
}

/** Why the list or a diff didn't come, or `null` if it did. */
export function changesNotice(reply: Reply, what: 'list' | 'file'): string | null {
  if (reply.kind === 'result') return null;
  if (reply.kind === 'not_sent') return 'Your computer isn’t connected.';
  if (reply.kind === 'lost') return 'The connection dropped. Try again.';
  const { code, message } = reply.error;
  if (code === 'not_found') {
    return what === 'file'
      ? 'This change is gone, or it is another one by now. Go back to see the new list.'
      : 'This thread is gone.';
  }
  if (code === 'busy') return 'Your computer is busy with other changes. Try again in a moment.';
  return visible(message);
}
