// What the relay checks about addresses on the web, and reading what comes.

/**
 * The body, or `null` if it is longer than `most`. It is counted as it arrives,
 * because a sender need not say how long it is.
 */
export async function shortText(from: Request | Response, most: number): Promise<string | null> {
  let text = '';
  for await (const piece of from.body?.pipeThrough(new TextDecoderStream()) ?? []) {
    text += piece;
    if (text.length > most) return null;
  }
  return text;
}

const MOST_ADDRESS = 2048;
/** Names that lead nowhere on the public web, or to the network around a server. */
const NOT_PUBLIC = /(^|\.)(localhost|local|internal|intranet|lan|home|corp|private|arpa|onion|test|invalid)$/;

/**
 * An `https` address with a public name and the usual port. An IP address is no
 * name, however it is written: `URL` turns each into digits, which end none here.
 */
export function publicAddress(text: unknown): URL | null {
  if (typeof text !== 'string' || text.length > MOST_ADDRESS || !URL.canParse(text)) return null;
  const url = new URL(text);
  const named = /^([a-z0-9_-]+\.)+[a-z][a-z0-9-]*$/.test(url.hostname);
  if (!named || NOT_PUBLIC.test(url.hostname) || url.protocol !== 'https:') return null;
  return url.username || url.password || url.port || text.includes('#') ? null : url;
}

export function isLoopback(url: URL): boolean {
  return url.hostname === '127.0.0.1' || url.hostname === 'localhost';
}
