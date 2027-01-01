import assert from "node:assert/strict"
import { randomUUID } from "node:crypto"
import { once } from "node:events"
import { readdirSync, readFileSync } from "node:fs"
import { extname, join } from "node:path"
import test from "node:test"
import { setTimeout as delay } from "node:timers/promises"
import { Companion, NEW } from "../assets/client.mjs"
import { requestKey } from "../assets/projection.mjs"
import { binary, orbit, runHost, until, web } from "./loopback.mjs"

async function assets(origin) {
  const types = { ".mjs": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml" }
  for (const file of readdirSync(join(web, "assets"))) {
    const response = await fetch(origin + "/assets/" + file, { redirect: "error" })
    assert.equal(response.status, 200, file)
    assert.equal(response.headers.get("content-type").split(";")[0], types[extname(file)])
    assert.equal(await response.text(), readFileSync(join(web, "assets", file), "utf8"))
  }
  const tests = await fetch(origin + "/test/host.test.mjs", { redirect: "error" })
  assert.equal(tests.status, 404)
}

async function scriptedTurns(client, project) {
  const submit = text => {
    client.edit(text)
    assert.equal(client.model.instanceId, "claudeAgent")
    assert.ok(client.send(client.target, "root"))
  }
  client.select(NEW)
  await until(() => client.canSend, "the scripted provider in the host catalog")
  submit("record-change")
  await until(() => client.row?.status === "completed" && client.detail?.items.at(-1)?.text === "reply 1",
    "a synthetic reply")
  assert.equal(readFileSync(join(project, "deliveries"), "utf8"), "1\n")
  assert.ok(client.detail.items.some(item => item.toolName === "Shell" && item.status === "completed"))
  assert.ok(!JSON.stringify(client.detail.items).includes("private command argument"))
  for (const [prompt, answer] of [
    ["approval", "decline"],
    ["question", [{ selected: ["B"] }, { selected: ["C", "D"] }]],
  ]) {
    submit(prompt)
    await until(() => Boolean(client.question) && !client.change, "the " + prompt)
    assert.ok(client.answer(requestKey(client.question), answer))
    await until(() => client.canSend && client.row?.status === "completed", "the answer to " + prompt)
  }
  submit("blocked")
  await until(() => client.activeRun?.status === "running" && !client.change, "an active run")
  assert.ok(client.stop(client.target))
  await until(() => client.row?.status === "interrupted", "the interrupted turn")
}

for (const guest of [false, true]) {
  test("loopback pairing with " + (guest ? "--guest" : "--web-pair --operate"), {
    skip: !binary && "Set GLOBE_WEB_BINARY to a built Globe executable.",
  }, async t => {
    const service = await runHost(t, guest)
    const { id, origin, code } = service
    const page = await fetch(origin + "/pair", { redirect: "error" })
    assert.equal(page.status, 200)
    assert.match(await page.text(), /<title>Globe ADE<\/title>/)
    if (guest) await assets(origin)
    let cookie
    const headers = () => ({
      origin, "sec-fetch-site": "same-origin", ...(cookie ? { cookie } : {}),
    })
    const browserFetch = async (path, init = {}) => {
      const result = await fetch(origin + path, { ...init, redirect: "error", headers: { ...headers(), ...init.headers } })
      if (path === "/api/auth/browser-session" && result.ok) {
        const grant = result.headers.get("set-cookie")
        assert.ok(grant?.includes("HttpOnly") && grant.includes("SameSite=Strict"))
        assert.ok(grant.includes("Max-Age=" + (guest ? "900" : "86400")))
        cookie = grant.split(";")[0]
      }
      return result
    }
    const before = await browserFetch("/api/auth/session", {})
    assert.equal((await before.json()).authenticated, false)
    let socket
    const client = service.client = new Companion({
      origin, fetch: browserFetch, changed() {},
      openSocket(url) {
        assert.equal(url, origin.replace("http:", "ws:") + "/ws?orchestrationProtocol=2")
        return (socket = new WebSocket(url, { headers: headers() }))
      },
    })
    await client.connect(code)
    await until(() => client.detail || client.phase !== "connecting" && client.phase !== "online" ||
      client.threadError, "the signed-in thread")
    assert.equal(client.phase, "online")
    assert.equal(client.session.operate, !guest)
    assert.equal(client.shell.project.title, "Globe web test")
    assert.equal(client.row.id, id)
    assert.equal(client.detail.items.at(-1).text, "Synthetic answer 13")
    assert.ok(client.detail.cursor)
    await client.earlier()
    assert.equal(client.detail.items[0].text, "Synthetic prompt 0")
    assert.equal(client.detail.items.length, 28)
    assert.equal(client.detail.cursor, null)
    assert.ok(!JSON.stringify(client.detail).includes("Private draft"))
    assert.equal(client.canSend, !guest)
    const replay = await browserFetch("/api/auth/browser-session", {
      method: "POST", headers: { "content-type": "application/json" },
      body: JSON.stringify({ credential: code }), redirect: "error",
    })
    assert.equal(replay.status, 401)

    // A metadata-only edit exercises a real RPC and both subscriptions without a provider.
    const receipt = new Promise(resolve => {
      socket.addEventListener("message", event => {
        const frame = JSON.parse(event.data)
        if (frame.requestId === "rename" && frame._tag === "Exit") resolve(frame.exit)
      }, { signal: AbortSignal.timeout(5000) })
    })
    socket.send(JSON.stringify({
      _tag: "Request", id: "rename", tag: "orchestration.dispatchCommand",
      payload: { type: "thread.metadata.update", threadId: id, commandId: randomUUID(), title: "Updated" },
    }))
    const exit = await Promise.race([receipt, delay(5000, null, { ref: false })])
    assert.ok(exit, "Missing rename response.")
    if (guest) {
      assert.equal(exit.cause[0].error._tag, "EnvironmentAuthorizationError")
      assert.equal(client.row.title, "Practice thread")
    } else {
      assert.equal(exit._tag, "Success")
      await until(() => client.row?.title === "Updated" && client.detail?.thread.title === "Updated", "both updates")
      client.edit("Unsent")
    }
    const original = socket
    const closed = once(original, "close", { signal: AbortSignal.timeout(5000) })
    original.close()
    await closed
    await until(() => socket !== original && client.detail, "automatic reconnect with the same cookie")
    assert.equal(client.draft, guest ? "" : "Unsent")
    assert.equal(client.row.title, guest ? "Practice thread" : "Updated")
    if (!guest) await scriptedTurns(client, service.project)
    if (!orbit) {
      assert.equal(await client.signOut(), true)
      assert.equal((await (await browserFetch("/api/auth/session")).json()).authenticated, false)
    }
  })
}
