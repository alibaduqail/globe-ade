// Markdown blocks, link checks and the rows of a thread.

import assert from 'node:assert/strict';
import { mock, test } from 'node:test';
import { blocks, decodeEntities, linkTarget } from '../src/markdown.ts';
import type { Turn } from '../src/protocol.ts';
import { createRows, matchingRows, matchExcerpt, replyText } from '../src/rows.ts';

const REPLY = [
  '# Plan',
  '',
  'First a paragraph',
  'on two lines.',
  '',
  '- one',
  '- two',
  '',
  '  with more',
  '',
  '```rust',
  'fn main() {',
  '',
  '}',
  '```',
  '',
  '| a | b |',
  '|---|---|',
  '| 1 | 2 |',
  '',
  'Title',
  '-----',
  '> quoted',
  'still quoted',
  '',
  '1. last',
].join('\r\n');

test('text that grows chunk by chunk splits as the whole text does', () => {
  for (const size of [1, 3, 17]) {
    let held = blocks('');
    for (let end = 0; end <= REPLY.length + size; end += size) {
      const text = REPLY.slice(0, end);
      held = blocks(text, held);
      assert.deepEqual(held.raws, blocks(text).raws, `chunks of ${size}, at ${end}`);
    }
    assert.equal(held.raws.join(''), REPLY.replaceAll('\r\n', '\n'));
  }
});

test('text that stayed the same is not read again', () => {
  const source = 'One\r\n\r\nTwo';
  const before = blocks(source);
  const read = mock.method(String.prototype, 'replace');
  try {
    assert.equal(blocks(source, before), before);
    assert.equal(read.mock.callCount(), 0);
  } finally {
    read.mock.restore();
  }
});

test('replaced text is read again', () => {
  const held = blocks('One.\n\nTwo.\n\nThree.');
  assert.deepEqual(blocks('Other.', held).raws, ['Other.']);
  assert.equal(blocks('One.\n\nTwo.\n\nThree.', held), held);
});

test('a link shows its whole address, and only web and mail links open', () => {
  assert.deepEqual(linkTarget('https://example.com/a?b=1&amp;c=2'), {
    address: 'https://example.com/a?b=1&c=2',
    openable: true,
  });
  assert.equal(linkTarget('mailto:someone@example.com').openable, true);
  for (const href of ['javascript:alert(1)', 'globe://x/pair', 'file:///etc', 'relative/path']) {
    assert.equal(linkTarget(href).openable, false, href);
  }
  assert.equal(linkTarget('https://ex\u202ample.com').address, 'https://ex⟨U+202A⟩mple.com');
});

test('entities read as the characters they name', () => {
  assert.equal(
    decodeEntities('a &amp; &lt;b&gt; &#39;&#x1F30D;&#39; &mdash; &hellip; &nope; &'),
    "a & <b> '🌍' — … &nope; &",
  );
});

const turn = (id: string, text: string, state: Turn['state'] = 'completed'): Turn =>
  ({
    id,
    prompt: `Prompt ${id}`,
    state,
    items: [
      { id: 't', kind: 'thinking', text: 'Hm.', state: 'done' },
      { id: 'a', kind: 'text', text, state: 'done' },
    ],
  }) as Turn;

test('a turn is a prompt, its items block by block, and how it ended', () => {
  const rows = createRows()([turn('1', 'One.\n\nTwo.')]);
  assert.deepEqual(
    rows.map((r) => [r.type, r.key]),
    [
      ['prompt', '1/prompt'],
      ['fold', '1/t'],
      ['block', '1/a/0'],
      ['block', '1/a/1'],
      ['end', '1/end'],
    ],
  );
});

test('a prompt says how many pictures it came with', () => {
  const plain = turn('1', 'Done.');
  const rows = createRows()([plain, { ...turn('2', 'Done.'), pictures: 2 } as Turn]);
  const counts = rows.flatMap((r) => (r.type === 'prompt' ? [r.pictures] : []));
  assert.deepEqual(counts, [0, 2]);
});

test('a streamed word changes one row and keeps the others', () => {
  const build = createRows();
  const done = turn('1', 'Done.');
  const running = turn('2', 'One.\n\nTwo.\n\nThr', 'running');
  const before = build([done, running]);
  const [thinking, text] = running.items;
  const grown = {
    ...running,
    items: [thinking!, { ...text!, text: 'One.\n\nTwo.\n\nThree.' }],
  } as Turn;
  const after = build([done, grown]);
  const redrawn = after.filter((row, index) => row !== before[index]).map((row) => row.key);
  assert.deepEqual(redrawn, ['2/a/2']);
});

test('earlier turns in front keep the rows that were there', () => {
  const build = createRows();
  const late = turn('2', 'Late.');
  const [first] = build([late]);
  const rows = build([turn('1', 'Early.'), late]);
  assert.equal(rows.find((row) => row.key === first!.key), first);
});

test('a failed turn lists its errors, and copying takes the reply text', () => {
  const failed = { ...turn('1', 'Half.'), state: 'failed', errors: ['No space.', 'Gave up.'] };
  const rows = createRows()([failed as Turn]);
  assert.deepEqual(rows.at(-1), {
    key: '1/end',
    type: 'end',
    turn: '1',
    state: 'failed',
    errors: 'No space.\nGave up.',
  });
  assert.equal(replyText(failed as Turn), 'Half.');
});

test('find walks prompts, Markdown and folded tools in display order, once per row', () => {
  const first = turn('1', 'First paragraph.\n\n**Prompt** result.');
  const rows = createRows()([
    {
      ...first,
      items: [
        ...first.items,
        {
          id: 'tool',
          kind: 'tool',
          name: 'Shell',
          input: 'git status',
          state: 'done',
          output: 'Prompt twice: prompt',
          shortened: false,
        },
      ],
    },
  ]);
  const keys = (query: string) => matchingRows(rows, query).map((i) => rows[i]?.key);
  assert.deepEqual(keys(' PROMPT '), ['1/prompt', '1/a/1', '1/tool']);
  assert.deepEqual(keys('status'), ['1/tool']);
  assert.deepEqual(keys('   '), []);
  assert.deepEqual(keys('missing'), []);
  assert.equal(matchExcerpt(rows[4]!, 'twice'), 'Prompt twice: prompt');
});
