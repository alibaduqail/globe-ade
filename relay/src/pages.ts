// The pages of the sign-in: plain HTML, no script, and everything that came
// from outside is escaped.

import { sha256 } from '@noble/hashes/sha2.js';
import { utf8ToBytes } from '@noble/hashes/utils.js';

const STYLE = `
:root { color-scheme: light dark; }
body { font: 1.05rem/1.5 system-ui, sans-serif; max-width: 26rem; margin: 0 auto; padding: 2rem 1.25rem; }
h1 { font-size: 1.4rem; line-height: 1.3; overflow-wrap: anywhere; }
button, a.go { display: block; box-sizing: border-box; width: 100%; margin: 0.75rem 0; padding: 0.85rem; font: inherit; font-weight: 600; text-align: center; text-decoration: none; color: #fff; background: #1f2328; border: 1px solid #6e7781; border-radius: 0.6rem; cursor: pointer; }
.note { font-weight: 600; }
.site { font-size: 1.7rem; font-weight: 700; line-height: 1.25; overflow-wrap: anywhere; }
label { display: block; margin-top: 1.25rem; font-weight: 600; }
input { display: block; box-sizing: border-box; width: 100%; margin-top: 0.4rem; padding: 0.7rem; font: 1.4rem ui-monospace, monospace; letter-spacing: 0.15em; text-transform: uppercase; }
button.no { color: inherit; background: none; }
`;
const STYLE_HASH = btoa(String.fromCharCode(...sha256(utf8ToBytes(STYLE))));

export function escape(text: string): string {
  return text.replace(/[&<>"']/g, (mark) => `&#${mark.charCodeAt(0)};`);
}

/** `body` is HTML. `forms` names the other sites that a form may end up at. */
export function page(
  status: number,
  title: string,
  body: string,
  forms: string[] = [],
  cookie?: string,
): Response {
  const policy = [
    "default-src 'none'",
    `style-src 'sha256-${STYLE_HASH}'`,
    `form-action ${["'self'", ...forms].join(' ')}`,
    "base-uri 'none'",
    "frame-ancestors 'none'",
  ];
  const headers = new Headers({
    'content-type': 'text/html; charset=utf-8',
    'content-security-policy': policy.join('; '),
    'x-content-type-options': 'nosniff',
    // Not `no-referrer`, which would also hide the origin that a form is checked by.
    'referrer-policy': 'same-origin',
    'cache-control': 'no-store',
  });
  if (cookie) headers.set('set-cookie', cookie);
  const html = `<!doctype html>
<html lang="en">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${escape(title)}</title>
<style>${STYLE}</style>
<h1>${escape(title)}</h1>
${body}
</html>
`;
  return new Response(html, { status, headers });
}
