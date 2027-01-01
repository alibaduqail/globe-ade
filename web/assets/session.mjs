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

async function read(fetch, path, init, inspect) {
  const response = await fetch(path, {
    cache: "no-store", credentials: "same-origin", mode: "same-origin",
    redirect: "error", referrerPolicy: "same-origin", signal: AbortSignal.timeout(15000),
    ...init,
  })
  if (response.status === 401 || response.status === 403) throw new PairingError(invalid)
  if (!response.ok) throw new Error("Globe could not complete the request.")
  inspect?.(response)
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
  let features = []
  const session = await read(fetch, "/api/auth/session", undefined, response => {
    features = (response.headers.get("x-orbit-features") ?? "").split(",").map(name => name.trim()).filter(Boolean)
  })
  if (!session?.authenticated && !grant) return null
  if (session?.authenticated !== true || session.sessionMethod !== "browser-session-cookie" ||
      !session.sessionId || !Number.isFinite(Date.parse(session.expiresAt)) ||
      !Array.isArray(session.permissions) || !session.permissions.includes("orchestration:read") ||
      (grant && (grant.expiresAt !== session.expiresAt ||
        JSON.stringify(grant.permissions) !== JSON.stringify(session.permissions)))) {
    throw new PairingError("Check that this browser accepts cookies, then open a new pairing link.")
  }
  const guest = session.guest === true || features.includes("guest-v1")
  const permissions = guest ? ["orchestration:read"] :
    session.permissions.filter(name => name !== "mcp-apps:operate")
  if (!guest && features.includes("mcp-apps-v1") && permissions.includes("orchestration:operate")) {
    permissions.push("mcp-apps:operate")
  }
  // Panels get permissions only, so the guest limit travels with them.
  if (guest && !permissions.includes("guest")) permissions.push("guest")
  return {
    id: session.sessionId,
    expires: Date.parse(session.expiresAt),
    operate: permissions.includes("orchestration:operate"),
    // Only a suggestion link's guest may queue text for the owner to review.
    proposals: guest && features.includes("guest-proposals-v1"),
    guest, permissions, features,
  }
}

// Revokes the session this page is showing, never whichever the cookie holds now.
export async function browserLogout(fetch, sessionId) {
  const result = await read(fetch, "/api/auth/browser-logout", {
    method: "POST", headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ sessionId }),
  })
  if (result?.authenticated !== false) throw new Error("Globe could not sign out.")
}

export function earlierPage(fetch, threadId, cursor) {
  return read(fetch, `/api/orchestration/threads/${encodeURIComponent(threadId)}/history?cursor=${encodeURIComponent(cursor)}`, {
    headers: { "x-t3-orchestration-protocol": "2" },
  })
}
