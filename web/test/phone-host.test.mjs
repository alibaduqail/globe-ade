// Exercise the native phone protocol against exactly the binary used for web
// tests. Node supplies the I/O so no simulator or real identity is involved.
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { createDirectClient } from "../../mobile/src/direct/client.ts"
import { requested } from "../../mobile/src/direct/access.ts"
import { memoryStore } from "../../mobile/src/storage.ts"
import { binary, orbit, runHost, until } from "./loopback.mjs"
import { pairingCode } from "../assets/session.mjs"
import { workspace } from "./workspace.mjs"

const realHost = { skip: (!binary || orbit) && "Set GLOBE_WEB_BINARY to a built Globe executable." }

function phoneClient(t, host) {
  const sockets = []
  const phone = createDirectClient({
    os: "iOS", dev: true, newId: () => crypto.randomUUID(), secrets: memoryStore(),
    async ask(url, init) {
      assert.equal(new URL(url).origin, host.origin)
      const res = await fetch(url, { ...init, redirect: "error" })
      return { status: res.status, body: res.ok ? await res.json() : null,
        features: res.headers.get("x-orbit-features") ?? "" }
    },
    open(url, headers, events) {
      assert.equal(url, host.origin.replace("http:", "ws:") + "/ws?orchestrationProtocol=2")
      const ws = new WebSocket(url, { headers: { ...headers, origin: host.origin } })
      sockets.push(ws)
      ws.onopen = () => events.open()
      ws.onmessage = event => events.message(event.data)
      ws.onclose = () => events.close()
      ws.onerror = () => {}
      return { send: text => ws.send(text), close: () => ws.close() }
    },
    clock: {
      now: Date.now,
      setTimeout(run, ms) {
        const timer = setTimeout(run, ms)
        return () => clearTimeout(timer)
      },
    },
  })
  phone.hold()
  t.after(() => phone.disconnect())
  return { phone, sockets }
}

test("the direct phone can propose and withdraw without gaining agent control", realHost, async t => {
  const host = await runHost(t, true)
  const { phone } = phoneClient(t, host)
  const invite = host.owner("auth", "pairing", "create", "--suggestions", host.id)
  const server = await phone.look(host.origin)
  assert.ok(!("problem" in server), server.problem)
  const code = pairingCode(invite.pairingUrl, host.origin)
  assert.equal(await phone.pair(server, code, requested(new Set())), null)
  const state = () => phone.getState()
  await until(() => state().phase === "online" && state().suggest?.box?.active, "the guest's phone grant")
  assert.equal(state().grant.permissions.includes("orchestration:operate"), false)
  assert.equal(state().suggest.box.thread, host.id)
  phone.select(host.id)
  await until(() => state().detail, "the invited thread")
  phone.suggest.write("Could you add a test?")
  assert.ok(phone.suggest.send())
  const receipt = () => state().suggest?.box?.receipts[0]
  await until(() => receipt()?.state === "pending", "the phone suggestion")
  assert.equal(receipt().text, "Could you add a test?")
  assert.ok(phone.suggest.withdraw(receipt().id))
  await until(() => receipt()?.state === "withdrawn", "the phone withdrawal")
  assert.equal(state().detail.items.at(-1).text, "Synthetic answer 13")
})

test("the direct phone keeps a narrower server grant across reconnect and revokes it on disconnect", realHost, async t => {
  const host = await workspace(t)
  const { phone, sockets } = phoneClient(t, host)
  const server = await phone.look(host.origin)
  assert.ok(!("problem" in server), server.problem)
  const scopes = requested(new Set(["files", "workflows", "apps"]))
  assert.equal(await phone.pair(server, host.code, scopes), null)
  const state = () => phone.getState()
  await until(() => state().phase === "online", "phone sign-in")
  const access = state().grant.permissions
  assert.ok(access.includes("workflows:read"))
  assert.ok(access.includes("mcp-apps:operate"))
  assert.ok(!access.includes("terminal:operate"))
  phone.select(host.id)
  await until(() => state().detail || state().threadProblem, "phone thread")
  assert.equal(state().threadProblem, "")
  assert.equal(state().detail.items.at(-1).text, "Synthetic answer 13")
  await phone.loadEarlier()
  assert.equal(state().detail.items[0].text, "Synthetic prompt 0")
  const { context } = state()
  assert.equal(context.cwd, host.project)
  await assert.rejects(context.request("terminal.open", {
    threadId: host.id, terminalId: "term-1", cwd: host.project,
  }), error => !error.uncertain && error.body._tag === "EnvironmentAuthorizationError")
  const { contents } = await context.request("projects.readFile", { cwd: host.project, relativePath: "note.txt" })
  assert.equal(contents, "original\n")
  sockets[0].close()
  await until(() => sockets.length > 1 && state().phase === "online" && state().context, "reconnected phone", 15000)
  assert.equal(context.current(), false)
  assert.deepEqual(state().grant.permissions, access)
  phone.launch.load()
  await until(() => state().launch.models || state().launch.modelsProblem, "the installed phone models")
  const choice = state().launch.models.find(m => m.selection.instanceId === "claudeAgent")
  assert.ok(choice, "The test provider must be installed")
  phone.launch.chooseModel(choice.selection)
  for (const where of ["root", "worktree"]) {
    phone.launch.chooseWorkspace(where)
    phone.launch.write("Verify " + where)
    assert.equal(phone.launch.start(phone.launch.target()), true)
    await until(() => state().launch.change?.problem ||
      (state().launch.started && state().shell.threads.has(state().launch.started)),
      "the phone launch in " + where, 25000)
    const id = state().launch.started
    assert.ok(id, state().launch.change?.problem)
    phone.launch.opened()
    phone.select(id)
    await until(() => state().detail?.items.at(-1)?.text === "reply 1" || state().threadProblem ||
      state().shell.threads.get(id)?.status === "failed", "the scripted reply in " + where, 25000)
    assert.equal(state().detail?.items.at(-1)?.text, "reply 1", state().threadProblem || where)
    const checkout = state().context.cwd
    assert.equal(checkout === host.project, where === "root")
    assert.equal(readFileSync(join(checkout, "deliveries"), "utf8"), "1\n")
  }
  assert.equal(state().shell.threads.size, 3)
  assert.equal(await phone.disconnect(), true)
  const second = await phone.look(host.origin)
  assert.match(await phone.pair(second, host.code, scopes), /used or is too old/)
})
