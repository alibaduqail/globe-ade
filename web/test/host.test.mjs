// Opt in with an existing binary. No build, desktop profile, or agent is needed.
import assert from "node:assert/strict"
import { spawn } from "node:child_process"
import { createHash, randomUUID } from "node:crypto"
import { once } from "node:events"
import {
  chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync,
  readFileSync, realpathSync, rmSync, writeFileSync,
} from "node:fs"
import { basename, extname, join, resolve } from "node:path"
import { createInterface } from "node:readline"
import test from "node:test"
import { setTimeout as delay } from "node:timers/promises"
import { fileURLToPath } from "node:url"
import { Companion, NEW } from "../assets/client.mjs"
import { requestKey } from "../assets/projection.mjs"
import { pairingCode } from "../assets/session.mjs"

const binary = process.env.GLOBE_WEB_BINARY && resolve(process.env.GLOBE_WEB_BINARY)
const web = fileURLToPath(new URL("../", import.meta.url))
const orbit = binary && basename(binary) === "orbit"
const provider = join(web, "../crates/t3-host/tests/fixtures/provider.sh")

// A managed binary pin would override the controller's PATH. Never start a
// turn if the host might choose anything except the bundled test script.
function standIn(home) {
  const managed = process.platform === "darwin"
    ? ["/Library/Application Support/T3Code/policy.json", "/Library/Managed Preferences/com.t3tools.t3code.plist"]
    : ["/etc/t3code/policy.json"]
  assert.ok(!managed.some(existsSync), "Run the provider fixture on an unmanaged CI runner.")
  const bin = join(home, "bin")
  mkdirSync(bin)
  const script = join(bin, "claude")
  copyFileSync(provider, script)
  chmodSync(script, 0o500)
  return bin
}

// Globe's threads/v2 folder is a UUID v5 in the URL namespace, keyed by project path.
function projectKey(path) {
  const namespace = Buffer.from("6ba7b8119dad11d180b400c04fd430c8", "hex")
  const bytes = createHash("sha1").update(namespace).update(path).digest()
  bytes[6] = (bytes[6] & 0x0f) | 0x50
  bytes[8] = (bytes[8] & 0x3f) | 0x80
  return [bytes.subarray(0, 4), bytes.subarray(4, 6), bytes.subarray(6, 8),
    bytes.subarray(8, 10), bytes.subarray(10, 16)].map(part => part.toString("hex")).join("-")
}

function fixture(home) {
  const project = join(home, "sample project")
  mkdirSync(project)
  const config = process.platform === "darwin" ? "Library/Application Support" : ".config"
  const data = join(home, config, orbit ? "Orbit Code" : "Globe ADE")
  mkdirSync(data, { recursive: true })
  const save = (name, value) => writeFileSync(name, JSON.stringify(value), { mode: 0o600 })
  save(join(data, "spaces.json"), { projects: [{
    root: project, profile: { name: "Globe web test", model: { provider: "Claude" } },
    theme: { top: "Rose", bottom: "Iris", grain: 50 },
  }] })
  const id = randomUUID()
  const folder = join(data, "threads/v2", projectKey(project), id)
  mkdirSync(folder, { recursive: true })
  const state = { Finished: "Completed" }
  const turns = Array.from({ length: 14 }, (_, index) => ({
    prompt: "Synthetic prompt " + index, state, items: [
      { block: index + 1, state: "Completed", content: { Text: "Synthetic answer " + index } },
    ],
  }))
  save(join(folder, "meta.json"), {
    project, id, title: "Practice thread", updated_ms: Date.now(), draft: "Private draft",
    outline: { turns: turns.length, last: state },
  })
  save(join(folder, "snapshot.json"), {
    next_seq: 4 * turns.length, info: null, process: { Exited: { code: 0 } }, turns,
    diagnostics: { discrepancies: 0, unrecognized: 0, unmatched: 0 },
  })
  return { project, id }
}

async function until(check, what, timeout = 7000) {
  const end = Date.now() + timeout
  while (!check()) {
    if (Date.now() >= end) assert.fail("Timed out waiting for " + what)
    await delay(20)
  }
}

function signalGroup(pid, signal) {
  try {
    process.kill(-pid, signal)
    return true
  } catch (error) {
    if (error.code === "ESRCH") return false
    // Darwin can report EPERM while the last group member is being reaped.
    // Keep waiting for ESRCH. A failed termination signal is always an error.
    if (signal === 0 && error.code === "EPERM") return true
    throw error
  }
}

async function closeService(child) {
  if (!child.pid) return
  signalGroup(child.pid, "SIGTERM")
  const stopped = () => !signalGroup(child.pid, 0)
  try {
    await until(stopped, "controller and host exit", 3000)
  } catch {
    signalGroup(child.pid, "SIGKILL")
    await until(stopped, "test process group to stop")
  }
}

async function runHost(t, guest) {
  const home = realpathSync(mkdtempSync("/tmp/globe-web-"))
  const service = {}
  t.after(async () => {
    service.client?.close()
    if (service.child) await closeService(service.child)
    rmSync(home, { recursive: true, force: true })
  })
  const { project, id } = fixture(home)
  const path = guest ? "/usr/bin:/bin" : standIn(home) + ":/usr/bin:/bin"
  const flags = guest ? ["--guest"] : ["--web-pair", "--operate", "--changes"]
  const child = service.child = spawn(binary, ["serve", "--project", ".", "--web-dist", web, ...flags], {
    cwd: project, detached: true, stdio: ["ignore", "pipe", "pipe"],
    env: { HOME: home, XDG_CONFIG_HOME: join(home, ".config"), PATH: path,
      GLOBE_FROM_TERMINAL: "1", ORBIT_FROM_TERMINAL: "1" },
  })
  child.stderr.resume()
  const lines = createInterface({ input: child.stdout })
  let address
  lines.once("line", line => { address = line })
  await until(() => address || child.exitCode !== null, "the pairing link", 18000)
  lines.close()
  assert.ok(address && URL.canParse(address), "The CLI did not print a pairing link.")
  const link = new URL(address)
  // Orbit prints a hosted link for these flags. Never navigate there. Only the
  // reference binary needs this translation. Globe must print a local link.
  const base = orbit && link.origin === "https://app.t3.codes"
    ? new URL(link.searchParams.get("host")) : link
  assert.ok(base.protocol === "http:" && base.hostname === "127.0.0.1" && base.port &&
    !base.username && !base.password, "Expected an ephemeral loopback listener.")
  const origin = base.origin
  const code = pairingCode(orbit ? origin + "/pair" + link.hash : address, origin)
  return Object.assign(service, { id, origin, code, project })
}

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
    const browserFetch = async (path, init) => {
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
  })
}
