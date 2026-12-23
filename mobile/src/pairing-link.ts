// The computer's address, from a QR link or from typing. Only a tailnet name is
// accepted, over `wss`. A development build may also use this computer itself.
// A refusal never repeats the input, which holds the code.

const CODE = /^[2-9A-HJ-NP-Z]{12}$/;
const TAILNET = /^([a-z0-9]([a-z0-9-]*[a-z0-9])?\.){2}ts\.net$/;
const LOCAL = /^(localhost|127\.0\.0\.1)$/;

/** The WebSocket address for a scheme, host and port, or `null` if not allowed. */
function socketUrl(scheme: string, host: string, port: string | undefined, dev: boolean) {
  const name = host.toLowerCase();
  if (port !== undefined && !(Number(port) >= 1 && Number(port) <= 65535)) return null;
  const local = dev && LOCAL.test(name);
  const secure = scheme === 'https' || scheme === 'wss';
  if (!(secure ? local || TAILNET.test(name) : local)) return null;
  return `${secure ? 'wss' : 'ws'}://${name}${port === undefined ? '' : `:${port}`}/ws`;
}

/** Whether the app may open this socket address at all. */
export function isAllowedUrl(url: string, dev = false): boolean {
  const [, scheme, host, port] = /^(wss?):\/\/([^/:?#@]+)(?::(\d{1,5}))?\/ws$/.exec(url) ?? [];
  return !!scheme && !!host && socketUrl(scheme, host, port, dev) === url;
}

/** What a typed code becomes before it is sent, or `null` if it can't be one. */
export function normalizeCode(typed: string): string | null {
  const code = typed.toUpperCase().replace(/[\s-]/g, '');
  return CODE.test(code) ? code : null;
}

/** `https://<computer>.<tailnet>.ts.net[:port]/pair#code=…` and nothing else. */
export function parsePairingLink(link: string, dev = false): { url: string; code: string } | null {
  const shape = /^(https?):\/\/([^/:?#@]+)(?::(\d{1,5}))?\/pair#code=([^&]*)$/;
  const [, scheme, host, port, code] = shape.exec(link.trim()) ?? [];
  if (!scheme || !host || !code || !CODE.test(code)) return null;
  const url = socketUrl(scheme, host, port, dev);
  return url ? { url, code } : null;
}

/**
 * A link that opened the app. iPhone gives an app no `https` link to a host it
 * can't name ahead of time, so the same link may arrive as `globe://`.
 */
export function parseAppLink(link: string, dev = false) {
  // A development build may run inside Expo Go, which owns the scheme.
  const inExpoGo = dev ? /^exp:\/\/[^/]+\/--\/(.+)$/.exec(link)?.[1] : undefined;
  const rest = inExpoGo ?? /^globe:\/\/(.+)$/.exec(link)?.[1];
  if (rest === undefined) return parsePairingLink(link, dev);
  return parsePairingLink(`https://${rest}`) ?? parsePairingLink(`http://${rest}`, dev);
}

/** A typed address, such as `computer.tailnet.ts.net:8443`. */
export function parseTypedAddress(typed: string, dev = false): string | null {
  const shape = /^(?:(https?|wss?):\/\/)?([^/:?#@\s]+)(?::(\d{1,5}))?\/?$/i;
  const [, scheme, host, port] = shape.exec(typed.trim()) ?? [];
  if (!host) return null;
  const assumed = dev && LOCAL.test(host.toLowerCase()) ? 'ws' : 'wss';
  return socketUrl(scheme?.toLowerCase() ?? assumed, host, port, dev);
}
