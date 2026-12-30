import test from "node:test"
import assert from "node:assert/strict"
import { browserSession, earlierPage, pairingCode, PairingError, socketURL, takePairingLink } from "../assets/session.mjs"

const origin = "http://127.0.0.1:42789"
const code = "a1".repeat(32)
const link = `${origin}/pair#token=${code}`
const reader = {
  authenticated: true, sessionMethod: "browser-session-cookie",
  permissions: ["orchestration:read"], expiresAt: "2038-01-01T00:00:00.000Z",
}
const operator = { ...reader, permissions: [...reader.permissions, "orchestration:operate"] }

test("remove the fragment before exchanging a grant, never use it for a socket", async () => {
  let page = new URL(link)
  const credential = takePairingLink(page, {
    replaceState(state, title, path) { page = new URL(path, page) },
  })
  assert.equal(page.href, origin + "/")
  assert.equal(credential, code)
  assert.equal(socketURL(page.origin), "ws://127.0.0.1:42789/ws?orchestrationProtocol=2")
  assert.equal(socketURL("https://example.invalid"), "wss://example.invalid/ws?orchestrationProtocol=2")
  let posted = false
  const session = await browserSession(async (path, options) => {
    assert.equal(options.credentials, "same-origin")
    assert.equal(options.redirect, "error")
    assert.equal(options.mode, "same-origin")
    assert.equal(options.cache, "no-store")
    if (!posted) {
      assert.equal(path, "/api/auth/browser-session")
      assert.equal(options.method, "POST")
      assert.deepEqual(JSON.parse(options.body), { credential: code })
      posted = true
      return Response.json(operator)
    }
    assert.equal(path, "/api/auth/session")
    assert.equal(options.body, undefined)
    return Response.json({ ...operator, sessionId: "operator" })
  }, credential)
  assert.equal(session.operate, true)
  assert.equal(JSON.stringify(session).includes(code), false)
})

test("reject query credentials, cross-origin links, userinfo and duplicate fragments even with a cookie", () => {
  for (const href of [
    origin + "/pair?token=" + code, origin + "/pair?host=elsewhere#token=" + code,
    link + "&token=" + code, link.replace("127.0.0.1", "localhost"),
    link.replace("127.0.0.1", "user@127.0.0.1"), link.replace("/pair", "/assets"),
    link.slice(0, -1), code + "\n" + code,
  ]) assert.throws(() => pairingCode(href, origin), PairingError)
  let scrubbed
  assert.throws(() => takePairingLink(new URL(origin + "/?token=" + code), {
    replaceState(state, title, path) { scrubbed = path },
  }), PairingError)
  assert.equal(scrubbed, "/")
  assert.equal(pairingCode("  " + code + "\n", origin), code)
})

test("a rejected or unconfirmed pairing never falls back to an older operator session", async () => {
  let calls = 0
  await assert.rejects(browserSession(async () => {
    calls++
    return new Response("", { status: 401 })
  }, code), PairingError)
  assert.equal(calls, 1)
  await assert.rejects(browserSession(async path => Response.json(
    path.endsWith("browser-session") ? reader : { ...operator, sessionId: "old" },
  ), code), PairingError)
})

test("ignore legacy scopes and require an authenticated cookie and explicit permissions", async () => {
  const read = data => browserSession(async () => Response.json(data))
  assert.equal(await read({ authenticated: false }), null)
  const guest = { ...reader, sessionId: "guest", scopes: ["orchestration:operate"] }
  assert.equal((await read(guest)).operate, false)
  await assert.rejects(read({ ...guest, permissions: [] }), PairingError)
  await assert.rejects(read({ ...guest, sessionMethod: "bearer-access-token" }), PairingError)
})

test("history uses the same origin and protocol version without a bearer", async () => {
  await earlierPage(async (path, options) => {
    assert.equal(path, "/api/orchestration/threads/one/history?cursor=14.offset")
    assert.deepEqual(options.headers, { "x-t3-orchestration-protocol": "2" })
    assert.equal(options.credentials, "same-origin")
    return Response.json({})
  }, "one", "14.offset")
})
