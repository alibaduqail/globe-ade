import assert from "node:assert/strict"
import { readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { Companion } from "../assets/client.mjs"
import { Repository } from "../assets/repository.mjs"
import { createContext } from "../assets/workbench.mjs"
import { buildAttachPayload, buildResizePayload, buildSessionPayload, buildWritePayload, newTerminalId } from "../assets/terminal.mjs"
import { binary, orbit, until } from "./loopback.mjs"
import { workspace } from "./workspace.mjs"

const skip = (!binary || orbit) && "Set GLOBE_WEB_BINARY to a built Globe executable."

async function connected(t) {
  const host = await workspace(t)
  const { origin, code } = host
  let cookie
  const headers = () => ({ origin, "sec-fetch-site": "same-origin", ...(cookie && { cookie }) })
  const browser = async (path, init = {}) => {
    const response = await fetch(origin + path, { ...init, redirect: "error", headers: { ...headers(), ...init.headers } })
    if (path === "/api/auth/browser-session" && response.ok) {
      cookie = response.headers.get("set-cookie").split(";")[0]
    }
    return response
  }
  const client = host.client = new Companion({
    origin, fetch: browser, changed() {},
    openSocket: url => new WebSocket(url, { headers: headers() }),
  })
  await client.connect(code)
  await until(() => client.detail || client.threadError, "workspace details")
  const scope = createContext(client, () => {})
  assert.ok(scope)
  t.after(() => scope.end())
  return { host, client, context: scope.context, browser }
}

test("paired tools edit tracked text and review a real index before committing", { skip }, async t => {
  const { context, host } = await connected(t)
  const model = new Repository(context)
  model.start()
  t.after(() => model.close())
  await model.open("note.txt")
  assert.equal(model.file?.draft, "original\n", model.message)
  model.edit("changed\n")
  const path = join(host.project, "note.txt")
  writeFileSync(path, "newer\n")
  await model.confirm(model.save())
  assert.equal(model.file?.stale, true, model.message)
  assert.equal(readFileSync(path, "utf8"), "newer\n")
  await model.confirm(model.reload())
  assert.equal(model.file?.draft, "newer\n", model.message)
  model.edit("reviewed\n")
  await model.confirm(model.save())
  assert.equal(readFileSync(path, "utf8"), "reviewed\n", model.message)
  await model.refresh()
  await model.review()
  assert.ok(model.preview?.lines.includes("+reviewed"), model.message)
  assert.equal(model.canCommit, false)
  for (const side of ["unstaged", "staged", "unstaged"]) {
    assert.deepEqual(model.status?.index?.[side], ["note.txt"], model.message)
    model.toggle(side, "note.txt")
    await model.confirm(model.move(side))
  }
  await model.review()
  assert.match(model.preview?.patch ?? "", /\+reviewed/, model.message)
  model.write("Apply the reviewed edit")
  assert.equal(model.canCommit, true)
  await model.confirm(model.commit())
  assert.match(model.message, /Committed/)
  assert.deepEqual(model.status.index.staged, [])
})

test("a live PTY sends output, resizes and ends from the original thread", { skip }, async t => {
  const { context } = await connected(t)
  const session = { threadId: context.threadId, terminalId: newTerminalId() }
  const payload = buildAttachPayload({ ...session, cwd: context.cwd, cols: 80, rows: 24 })
  let snapshot, error, text = ""
  const end = context.subscribe("terminal.attach", payload, data => {
    if (data.type === "snapshot") snapshot = data.snapshot
    if (data.type === "output") text += data.data
  }, problem => { error = problem })
  t.after(end)
  await until(() => snapshot?.pid || error, "terminal attachment", 15000)
  assert.ifError(error)
  assert.equal(snapshot.cwd, context.cwd)
  await context.request("terminal.resize", buildResizePayload({ ...session, cols: 90, rows: 27 }))
  await context.request("terminal.write", buildWritePayload({
    ...session, expectedPid: snapshot.pid, data: "printf 'globe-%s\\n' ready\r",
  }))
  await until(() => text.includes("globe-ready") || error, "terminal output", 10000)
  assert.ifError(error)
  await context.request("terminal.close", buildSessionPayload(session))
})

test("workflow metadata, interactive tools and frames follow the active browser grant", { skip }, async t => {
  const { host, context, client, browser } = await connected(t)
  const { projectId, threadId, request } = context
  const identity = { projectId, threadId }
  assert.ok(context.permissions.includes("mcp-apps:operate"))
  assert.ok(context.features.includes("saved-changes-v1"))
  assert.equal((await request("orbit.workflows.capabilities", { projectId })).read, true)
  const runs = await request("orbit.workflows.run", { projectId, request: { action: "list", limit: 10 } })
  assert.deepEqual(runs.runs, [])
  const { servers } = await request("orbit.mcpApps.servers", identity)
  assert.deepEqual(servers, [{ name: "demo", origin: host.mcp.origin }])
  assert.deepEqual(host.mcp.requests, [])
  const list = server => request("orbit.mcpApps.tools", { ...identity, server })
  await assert.rejects(list("unrelated"))
  await assert.rejects(list("disabled"))
  assert.deepEqual(host.mcp.requests, [])
  const { apps } = await list("demo")
  assert.deepEqual(apps.map(app => app.name), ["count"])
  const { itemId, name, uri } = apps[0]
  const call = { threadId, itemId, name, arguments: { add: 3 } }
  await assert.rejects(request("mcpApps.callTool", { ...call, name: "unlinked" }))
  await assert.rejects(request("mcpApps.callTool", { ...call, threadId: crypto.randomUUID() }))
  await assert.rejects(request("mcpApps.readResource", { threadId, itemId, uri }))
  assert.deepEqual(host.mcp.calls, [])
  const result = await request("mcpApps.callTool", call)
  assert.equal(result.content[0].text, "Count 3")
  assert.deepEqual(host.mcp.calls, [call.arguments])
  await assert.rejects(request("mcpApps.readResource", { threadId, itemId, uri: "ui://unrelated" }))
  const document = await request("mcpApps.readResource", { threadId, itemId, uri })
  const path = "/api/mcp-apps/frame/" + itemId
  assert.equal((await browser(path)).status, 403)
  const frame = () => browser(path, { headers: { "sec-fetch-dest": "iframe" } })
  const delivery = await frame()
  assert.equal(delivery.status, 200)
  const csp = delivery.headers.get("content-security-policy")
  assert.match(csp, /sandbox allow-scripts;/)
  assert.match(csp, /connect-src 'none'/)
  assert.ok(!csp.includes("allow-same-origin"))
  assert.equal(delivery.headers.get("x-dns-prefetch-control"), "off")
  const html = await delivery.text()
  assert.ok(html.endsWith(document.contents[0].text))
  assert.match(html.slice(0, -document.contents[0].text.length), /RTCPeerConnection/)
  writeFileSync(join(host.data, "tools.json"), "{}")
  assert.equal((await frame()).status, 404)
  await assert.rejects(request("mcpApps.callTool", call))
  assert.deepEqual(host.mcp.calls, [call.arguments])
  assert.equal(await client.signOut(), true)
  assert.equal((await (await browser("/api/auth/session")).json()).authenticated, false)
})
