// Opt in with an existing binary. No build, desktop profile, or agent is needed.
import assert from "node:assert/strict"
import { execFileSync, spawn } from "node:child_process"
import { createHash, randomUUID } from "node:crypto"
import {
  chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync,
} from "node:fs"
import { basename, join, resolve } from "node:path"
import { createInterface } from "node:readline"
import { setTimeout as delay } from "node:timers/promises"
import { fileURLToPath } from "node:url"
import { pairingCode } from "../assets/session.mjs"

export const binary = process.env.GLOBE_WEB_BINARY && resolve(process.env.GLOBE_WEB_BINARY)
export const web = fileURLToPath(new URL("../", import.meta.url))
export const orbit = binary && basename(binary) === "orbit"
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
export function projectKey(path) {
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
  return { project, id, data }
}

export async function until(check, what, timeout = 7000) {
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

export async function runHost(t, guest, { extra = [], prepare } = {}) {
  const home = realpathSync(mkdtempSync("/tmp/globe-web-"))
  const service = {}
  t.after(async () => {
    service.client?.close()
    if (service.child) await closeService(service.child)
    // The detached profile host removes its socket, then flushes the last
    // archive writes. Those writes can race a recursive directory removal.
    if (service.data) await until(() => !existsSync(join(service.data, "host", "globe.sock")),
      "the disposable profile's host to stop", 15000)
    rmSync(home, { recursive: true, force: true, maxRetries: 6, retryDelay: 100 })
  })
  const { project, id, data } = fixture(home)
  await prepare?.({ project, id, data, home })
  const path = guest ? "/usr/bin:/bin" : standIn(home) + ":/usr/bin:/bin"
  const flags = guest ? ["--guest"] : ["--web-pair", "--operate", "--changes", ...extra]
  const env = { HOME: home, XDG_CONFIG_HOME: join(home, ".config"), PATH: path,
    GLOBE_FROM_TERMINAL: "1", ORBIT_FROM_TERMINAL: "1" }
  const child = service.child = spawn(binary, ["serve", "--project", ".", "--web-dist", web, ...flags], {
    cwd: project, detached: true, stdio: ["ignore", "pipe", "pipe"],
    env,
  })
  child.stderr.resume()
  const lines = createInterface({ input: child.stdout })
  let address
  lines.once("line", line => { address = line })
  // A cold macOS build can spend several seconds verifying the new executable
  // before the local host even starts. Still fail immediately on process exit.
  await until(() => address || child.exitCode !== null || child.signalCode, "the pairing link", 45000)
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
  // Owner actions must use the same throwaway profile as the serving process.
  const owner = (...args) => JSON.parse(execFileSync(binary, [...args, "--json"], {
    cwd: project, env, encoding: "utf8", timeout: 15000, stdio: ["ignore", "pipe", "pipe"],
  }))
  return Object.assign(service, { id, origin, code, project, data, owner })
}
