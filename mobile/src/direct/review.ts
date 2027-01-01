// Permission titles, redacted previews and progress on a form.

import { visible } from '../present.ts';
import { readAnswers, type Answers, type ApprovalKind, type Question } from './projection.ts';

const TITLES: Record<ApprovalKind, string> = {
  command: 'Run a command?',
  'file-read': 'Read files?',
  'file-change': 'Change files?',
  permission: 'Use a tool?',
};

export const approvalTitle = (kind: ApprovalKind) => TITLES[kind];

export const HIDDEN_VALUE = '‹hidden›';

// Shapes that are secret wherever they appear. The key of a `name=value` pair
// stays, so the reader still sees what was set.
const SECRETS: readonly [RegExp, (...found: string[]) => string][] = [
  [/-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?(?:-----END [A-Z ]*PRIVATE KEY-----|$)/g, () => HIDDEN_VALUE],
  [/\beyJ[\w-]{8,}\.eyJ[\w-]{8,}\.[\w-]{8,}/g, () => HIDDEN_VALUE],
  [/\b(?:sk|rk|pk)-(?:[a-z]+-)?[A-Za-z0-9_-]{16,}/g, () => HIDDEN_VALUE],
  [/\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|glpat-[A-Za-z0-9_-]{20,})/g, () => HIDDEN_VALUE],
  [/\bxox[abposr]-[A-Za-z0-9-]{10,}/g, () => HIDDEN_VALUE],
  [/\b(?:AKIA|ASIA)[0-9A-Z]{16}\b/g, () => HIDDEN_VALUE],
  [/\b(Bearer|Basic|Token)\s+[A-Za-z0-9._~+/=-]{12,}/gi, (_, word) => `${word} ${HIDDEN_VALUE}`],
  [/(:\/\/[^\s/:@]+:)[^\s/@]+@/g, (_, start) => `${start}${HIDDEN_VALUE}@`],
  [
    /\b([\w.-]*(?:password|passwd|secret|token|api[_-]?key|access[_-]?key|private[_-]?key|credential)s?["']?\s*[:=]\s*)("[^"\n]*"|'[^'\n]*'|[^\s"',;]+)/gi,
    (_, key) => `${key}${HIDDEN_VALUE}`,
  ],
];

/** The text with each secret-looking value replaced, and how many there were. */
export function redact(text: string): { text: string; count: number } {
  let count = 0;
  let out = text;
  for (const [pattern, replace] of SECRETS) {
    out = out.replace(pattern, (...found: unknown[]) => {
      const whole = found[0] as string;
      const next = replace(...(found.filter((one) => typeof one === 'string') as string[]));
      if (next !== whole) count += 1;
      return next;
    });
  }
  return { text: out, count };
}

export type Review = {
  head: string;
  /** Characters between the head and the tail that aren't shown. */
  hidden: number;
  tail: string;
  /** Values that looked like secrets and were replaced. */
  redacted: number;
};

export const REVIEW_LIMITS = { head: 1_500, tail: 400 };

/** Expanding a long preview still hides recognized credentials and marks invisible characters. */
export function review(raw: string, limits: typeof REVIEW_LIMITS | null = REVIEW_LIMITS): Review {
  const { text, count } = redact(raw);
  const safe = visible(text);
  if (!limits) return { head: safe, hidden: 0, tail: '', redacted: count };
  // Whole characters, so a cut never splits one.
  const chars = Array.from(safe);
  if (chars.length <= limits.head + limits.tail) return { head: safe, hidden: 0, tail: '', redacted: count };
  return {
    head: chars.slice(0, limits.head).join(''),
    hidden: chars.length - limits.head - limits.tail,
    tail: chars.slice(-limits.tail).join(''),
    redacted: count,
  };
}

export function questionHint(question: Question): string {
  if (!question.options.length) return question.custom ? 'Write your answer' : '';
  const pick = question.multiple ? 'Choose one or more' : 'Choose one';
  return question.custom ? `${pick}, or write your own answer` : pick;
}

/** How many questions have a whole answer. */
export const answered = (questions: readonly Question[], given: Answers) =>
  questions.filter((question) => readAnswers([question], given) !== null).length;

/** The typed answers of a form, in the order of its questions. */
export function writtenAnswers(questions: readonly Question[], given: Answers): string[] {
  return questions
    .map((question) => given[question.id]?.text?.trim() ?? '')
    .filter((text) => text && !text.includes('\0'));
}
