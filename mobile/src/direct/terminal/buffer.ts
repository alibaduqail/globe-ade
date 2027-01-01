const MAX_DISPLAY_LINES = 1000;
const MAX_DISPLAY_CHARS = 131_072;
const MAX_LINE_CHARS = 4096;
const TAB_SIZE = 8;

const BIDI_CONTROLS = /[\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/g;

type ParserState =
  | 'ground'
  | 'escape'
  | 'escape_intermediate'
  | 'csi'
  | 'osc'
  | 'osc_escape'
  | 'control_string'
  | 'control_escape';

export interface TerminalBufferOptions {
  readonly maxLines?: number;
  readonly maxChars?: number;
  readonly maxLineChars?: number;
}

/**
 * Bounded, escape-safe VT stream buffer.
 * Handles CR/LF, backspace, tab, basic erase CSI (J/K) and cursor moves (C/D/G),
 * while stripping SGR, OSC (clipboard/title), DCS/APC/PM/SOS, C0/C1, and bidi controls
 * across arbitrary chunk boundaries.
 */
export class TerminalBuffer {
  #lines: string[] = [''];
  #cursorLine = 0;
  #cursorCol = 0;
  #state: ParserState = 'ground';
  #csi = '';
  #truncated = false;
  readonly #maxLines: number;
  readonly #maxChars: number;
  readonly #maxLineChars: number;

  constructor(options: TerminalBufferOptions = {}) {
    this.#maxLines = options.maxLines ?? MAX_DISPLAY_LINES;
    this.#maxChars = options.maxChars ?? MAX_DISPLAY_CHARS;
    this.#maxLineChars = options.maxLineChars ?? MAX_LINE_CHARS;
  }

  clear(): void {
    this.#lines = [''];
    this.#cursorLine = 0;
    this.#cursorCol = 0;
    this.#state = 'ground';
    this.#csi = '';
    this.#truncated = false;
  }

  get truncated(): boolean {
    return this.#truncated;
  }

  get lineCount(): number {
    return this.#lines.length;
  }

  text(): string {
    return this.#lines.join('\n');
  }

  append(chunk: string): void {
    if (chunk.length === 0) return;
    const clean = chunk.replace(BIDI_CONTROLS, '');
    let run = '';
    const flushRun = () => {
      if (!run) return;
      this.#writeText(run);
      run = '';
    };

    for (let i = 0; i < clean.length; i += 1) {
      const ch = clean.charAt(i);
      const code = clean.charCodeAt(i);

      if (this.#state === 'osc') {
        if (code === 0x07 || code === 0x9c || code === 0x18 || code === 0x1a) {
          this.#state = 'ground';
        } else if (code === 0x1b) {
          this.#state = 'osc_escape';
        }
        continue;
      }
      if (this.#state === 'osc_escape') {
        if (ch === '\\') {
          this.#state = 'ground';
          continue;
        }
        if (code === 0x1b) continue;
        this.#state = 'escape';
      }

      if (this.#state === 'control_string') {
        if (code === 0x9c || code === 0x18 || code === 0x1a) {
          this.#state = 'ground';
        } else if (code === 0x1b) {
          this.#state = 'control_escape';
        }
        continue;
      }
      if (this.#state === 'control_escape') {
        if (ch === '\\') {
          this.#state = 'ground';
          continue;
        }
        if (code === 0x1b) continue;
        this.#state = 'escape';
      }

      if (this.#state === 'escape') {
        if (code === 0x1b) continue;
        if (ch === '[') {
          this.#state = 'csi';
          this.#csi = '';
        } else if (ch === ']') {
          this.#state = 'osc';
        } else if (ch === 'P' || ch === 'X' || ch === '^' || ch === '_') {
          this.#state = 'control_string';
        } else if (ch === 'c') {
          this.clear();
        } else if (code >= 0x20 && code <= 0x2f) {
          this.#state = 'escape_intermediate';
        } else if ((code >= 0x30 && code <= 0x7e) || code === 0x18 || code === 0x1a) {
          this.#state = 'ground';
        }
        continue;
      }

      if (this.#state === 'escape_intermediate') {
        if (code === 0x1b) this.#state = 'escape';
        else if (code === 0x18 || code === 0x1a || (code >= 0x30 && code !== 0x7f)) {
          this.#state = 'ground';
        }
        continue;
      }

      if (this.#state === 'csi') {
        if (code === 0x1b) {
          this.#state = 'escape';
          this.#csi = '';
          continue;
        }
        if (code === 0x18 || code === 0x1a) {
          this.#state = 'ground';
          this.#csi = '';
          continue;
        }
        if (code === 0x08 || code === 0x09 || code === 0x0a || code === 0x0d) {
          this.#applyControl(code);
          continue;
        }
        if (code >= 0x40 && code <= 0x7e) {
          this.#applyCsi(this.#csi, ch);
          this.#state = 'ground';
          this.#csi = '';
          continue;
        }
        if (code >= 0x20 && code <= 0x3f && this.#csi.length < 64) {
          this.#csi += ch;
        }
        continue;
      }

      if (code === 0x1b) {
        flushRun();
        this.#state = 'escape';
      } else if (code === 0x9b) {
        flushRun();
        this.#state = 'csi';
        this.#csi = '';
      } else if (code === 0x9d) {
        flushRun();
        this.#state = 'osc';
      } else if (code === 0x90 || code === 0x98 || code === 0x9e || code === 0x9f) {
        flushRun();
        this.#state = 'control_string';
      } else if (code === 0x08 || code === 0x09 || code === 0x0a || code === 0x0d) {
        flushRun();
        this.#applyControl(code);
      } else if (code < 0x20 || code === 0x7f || (code >= 0x80 && code <= 0x9f)) {
        flushRun();
      } else {
        run += ch;
      }
    }

    flushRun();
    this.#enforceBounds();
  }

  #applyControl(code: number): void {
    if (code === 0x0a) {
      this.#cursorLine += 1;
      if (this.#cursorLine >= this.#lines.length) {
        this.#lines.push('');
      }
      this.#cursorCol = 0;
    } else if (code === 0x0d) {
      this.#cursorCol = 0;
    } else if (code === 0x08) {
      if (this.#cursorCol > 0) this.#cursorCol -= 1;
    } else if (code === 0x09) {
      const spaces = TAB_SIZE - (this.#cursorCol % TAB_SIZE);
      this.#writeText(' '.repeat(spaces));
    }
  }

  #applyCsi(params: string, final: string): void {
    if (params.startsWith('?') || params.startsWith('>') || params.startsWith('!')) return;
    const rawFirst = params.split(';')[0] ?? '';
    const first = Number.parseInt(rawFirst || '0', 10);
    const count = Number.isFinite(first) ? first : 0;

    if (final === 'J') {
      if (count === 2 || count === 3) {
        this.#lines = [''];
        this.#cursorLine = 0;
        this.#cursorCol = 0;
      } else if (count === 0) {
        const line = this.#lines[this.#cursorLine] ?? '';
        this.#lines[this.#cursorLine] = line.slice(0, this.#cursorCol);
        this.#lines.length = this.#cursorLine + 1;
      }
    } else if (final === 'K') {
      const line = this.#lines[this.#cursorLine] ?? '';
      if (count === 0) {
        this.#lines[this.#cursorLine] = line.slice(0, this.#cursorCol);
      } else if (count === 1) {
        const prefix = ' '.repeat(Math.min(this.#cursorCol, line.length));
        this.#lines[this.#cursorLine] = prefix + line.slice(this.#cursorCol);
      } else if (count === 2) {
        this.#lines[this.#cursorLine] = '';
        this.#cursorCol = 0;
      }
    } else if (final === 'G') {
      const target = Math.max(0, (count || 1) - 1);
      this.#cursorCol = Math.min(target, this.#maxLineChars);
    } else if (final === 'C') {
      this.#cursorCol = Math.min(this.#maxLineChars, this.#cursorCol + Math.max(1, count || 1));
    } else if (final === 'D') {
      this.#cursorCol = Math.max(0, this.#cursorCol - Math.max(1, count || 1));
    }
  }

  #writeText(text: string): void {
    const line = this.#lines[this.#cursorLine] ?? '';
    if (this.#cursorCol >= this.#maxLineChars) return;
    const room = this.#maxLineChars - this.#cursorCol;
    const clipped = text.length > room ? text.slice(0, room) : text;
    if (this.#cursorCol >= line.length) {
      const pad = this.#cursorCol > line.length ? ' '.repeat(this.#cursorCol - line.length) : '';
      this.#lines[this.#cursorLine] = line + pad + clipped;
    } else {
      const before = line.slice(0, this.#cursorCol);
      const after = line.slice(this.#cursorCol + clipped.length);
      this.#lines[this.#cursorLine] = before + clipped + after;
    }
    this.#cursorCol += clipped.length;
  }

  #enforceBounds(): void {
    if (this.#lines.length > this.#maxLines) {
      const excess = this.#lines.length - this.#maxLines;
      this.#lines.splice(0, excess);
      this.#cursorLine = Math.max(0, this.#cursorLine - excess);
      this.#truncated = true;
    }
    let total = 0;
    for (let i = 0; i < this.#lines.length; i += 1) {
      const line = this.#lines[i] ?? '';
      total += line.length + (i > 0 ? 1 : 0);
    }
    while (total > this.#maxChars && this.#lines.length > 1) {
      const removed = this.#lines.shift() ?? '';
      total -= removed.length + 1;
      this.#cursorLine = Math.max(0, this.#cursorLine - 1);
      this.#truncated = true;
    }
    if (this.#lines.length === 1) {
      const only = this.#lines[0] ?? '';
      if (only.length > this.#maxChars) {
        const cut = only.length - this.#maxChars;
        this.#lines[0] = only.slice(cut);
        this.#cursorCol = Math.max(0, this.#cursorCol - cut);
        this.#truncated = true;
      }
    }
  }
}
