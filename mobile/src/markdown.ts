// Splits Markdown into blocks, so that a streaming reply redraws only the block
// that grows, and says what a link may do. Nothing here renders or loads.

import { marked, type Token } from 'marked';
import { visible } from './present.ts';

/** The source of each top-level block, with the blank lines that follow it. */
export type Blocks = { source: string; text: string; raws: string[] };

export function lex(text: string): Token[] {
  return marked.lexer(text);
}

function split(text: string): string[] {
  const raws: string[] = [];
  for (const token of lex(text)) {
    if (token.type === 'space' && raws.length) raws[raws.length - 1] += token.raw;
    else raws.push(token.raw);
  }
  return raws;
}

/**
 * The blocks of `source`. Text that only grew since `previous` is read from its
 * second to last block, because appended text can't change what is before that.
 * ponytail: a link reference defined in another block stays plain text.
 */
export function blocks(source: string, previous?: Blocks): Blocks {
  // Most of a thread is the same text as at the last streamed word.
  if (previous?.source === source) return previous;
  const text = source.replace(/\r\n?/g, '\n');
  if (previous && text.startsWith(previous.text)) {
    const kept = previous.raws.slice(0, -2);
    const head = kept.join('');
    if (kept.length && text.startsWith(head)) {
      return { source, text, raws: [...kept, ...split(text.slice(head.length))] };
    }
  }
  return { source, text, raws: split(text) };
}

// The ones agents write. Any other stays as typed.
const NAMED: Record<string, string> = {
  amp: '&',
  lt: '<',
  gt: '>',
  quot: '"',
  apos: "'",
  nbsp: ' ',
  mdash: '—',
  ndash: '–',
  hellip: '…',
  rarr: '→',
  larr: '←',
  times: '×',
  middot: '·',
  copy: '©',
};

/** The lexer leaves entities as written. Code keeps them, prose doesn't. */
export function decodeEntities(text: string): string {
  return text.replace(/&(#x[0-9a-f]{1,6}|#\d{1,7}|[a-z]{2,6});/gi, (whole, name: string) => {
    if (name[0] !== '#') return NAMED[name.toLowerCase()] ?? whole;
    const code =
      name[1]?.toLowerCase() === 'x' ? parseInt(name.slice(2), 16) : Number(name.slice(1));
    return code > 0 && code <= 0x10ffff ? String.fromCodePoint(code) : whole;
  });
}

/**
 * What to show before a link is followed. Only web and mail addresses open,
 * so that a reply can't start another app or script.
 */
export function linkTarget(href: string): { address: string; openable: boolean } {
  return {
    address: visible(decodeEntities(href)),
    openable: /^(https?:\/\/|mailto:)[^\s]+$/i.test(href),
  };
}
