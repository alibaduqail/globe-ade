// A link is only a source of a one-time code. It can never choose a server.
export class PairingError extends Error {}

const invalid = "Use a fresh pairing link from this Globe server."
const token = /^[0-9a-f]{64}$/i

export function pairingCode(input, origin) {
  const source = input.trim()
  if (token.test(source)) return source
  let url
  try {
    url = new URL(source)
  } catch {
    throw new PairingError(invalid)
  }
  if (url.origin !== origin || url.username || url.password || url.search ||
      url.pathname !== "/pair" || !url.hash.startsWith("#token=") ||
      !token.test(url.hash.slice(7))) throw new PairingError(invalid)
  return url.hash.slice(7)
}

export function takePairingLink(location, history) {
  const { href, origin, search, hash, pathname } = location
  if (search || hash || pathname !== "/") history.replaceState(null, "", "/")
  if (search || hash) return pairingCode(href, origin)
}

export function socketURL(origin) {
  const url = new URL("/ws?orchestrationProtocol=2", origin)
  url.protocol = url.protocol === "https:" ? "wss:" : "ws:"
  return url.href
}

async function read(fetch, path, init) {
  const response = await fetch(path, {
    cache: "no-store", credentials: "same-origin", mode: "same-origin",
    redirect: "error", referrerPolicy: "same-origin", signal: AbortSignal.timeout(15000),
    ...init,
  })
  if (response.status === 401 || response.status === 403) throw new PairingError(invalid)
  if (!response.ok) throw new Error("Globe could not complete the request.")
  return response.json()
}

export async function browserSession(fetch, code) {
  let grant
  if (code !== undefined) {
    if (!token.test(code)) throw new PairingError(invalid)
    grant = await read(fetch, "/api/auth/browser-session", {
      method: "POST", headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ credential: code }),
    })
    if (grant?.authenticated !== true || grant.sessionMethod !== "browser-session-cookie") {
      throw new PairingError(invalid)
    }
  }
  const session = await read(fetch, "/api/auth/session")
  if (!session?.authenticated && !grant) return null
  if (session?.authenticated !== true || session.sessionMethod !== "browser-session-cookie" ||
      !session.sessionId || !Number.isFinite(Date.parse(session.expiresAt)) ||
      !Array.isArray(session.permissions) || !session.permissions.includes("orchestration:read") ||
      (grant && (grant.expiresAt !== session.expiresAt ||
        JSON.stringify(grant.permissions) !== JSON.stringify(session.permissions)))) {
    throw new PairingError("Check that this browser accepts cookies, then open a new pairing link.")
  }
  return {
    id: session.sessionId,
    expires: Date.parse(session.expiresAt),
    operate: session.guest !== true && session.permissions.includes("orchestration:operate"),
  }
}

export function earlierPage(fetch, threadId, cursor) {
  return read(fetch, `/api/orchestration/threads/${encodeURIComponent(threadId)}/history?cursor=${encodeURIComponent(cursor)}`, {
    headers: { "x-t3-orchestration-protocol": "2" },
  })
}
