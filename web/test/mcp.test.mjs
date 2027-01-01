import test from "node:test"
import assert from "node:assert/strict"
import { ARM_DELAY, McpApps, describe, panel, readArguments, shown } from "../assets/mcp.mjs"

const GRANTS = ["mcp-apps:operate", "orchestration:operate"]
const ITEM = "11111111-2222-4333-8444-555555555555"
const URI = "ui://demo/app.html"
const app = { itemId: ITEM, name: "chart", title: "Chart", uri: URI, readOnly: false, inputSchema: { type: "object" } }
const page = { uri: URI, mimeType: "text/html;profile=mcp-app", text: "<p>hi</p>" }
const done = { content: [{ type: "text", text: "ok" }] }

const settle = () => new Promise(resolve => setImmediate(resolve))

function rig({ permissions = GRANTS, replies = {} } = {}) {
  const sent = [], notices = [], state = { current: true, now: 0 }
  const answers = {
    "orbit.mcpApps.servers": { servers: [{ name: "demo", origin: "https://mcp.invalid" }] },
    "orbit.mcpApps.tools": { apps: [app] },
    "mcpApps.callTool": done,
    "mcpApps.readResource": { contents: [page] },
    "mcpApps.toolInfo": { callable: true, readOnly: false, title: "Chart", tool: {} },
    ...replies,
  }
  const context = {
    sessionId: "s", projectId: "p", threadId: "t", cwd: "/w", permissions,
    current: () => state.current, notice: text => notices.push(text),
    async request(tag, payload) {
      sent.push([tag, payload])
      const reply = answers[tag]
      const value = typeof reply === "function" ? await reply(payload) : reply
      if (value instanceof Error) throw value
      return structuredClone(value)
    },
  }
  const count = tag => sent.filter(([name]) => name === tag).length
  return { context, sent, notices, state, count, answers }
}

async function opened(options) {
  const r = rig(options)
  const posted = []
  const model = new McpApps(r.context, { post: message => posted.push(message), clock: () => r.state.now })
  await model.start()
  await model.load()
  model.pick(ITEM)
  model.edit('{"n":1}')
  model.review()
  await model.confirm(model.pending)
  return { ...r, model, posted }
}

const rpc = (method, params, id) => ({ jsonrpc: "2.0", method, params, ...(id !== undefined && { id }) })

async function ready(options) {
  const r = await opened(options)
  r.model.receive(rpc("ui/initialize", { protocolVersion: "2026-01-26" }, 1))
  r.model.receive(rpc("ui/notifications/initialized"))
  r.posted.length = 0
  return r
}

test("the panel needs both grants and refuses guests", () => {
  assert.equal(panel.available({ permissions: GRANTS }), true)
  for (const permissions of [[], ["mcp-apps:operate"], ["orchestration:operate"], [...GRANTS, "guest"]]) {
    assert.equal(panel.available({ permissions }), false)
  }
})

test("nothing contacts a server until asked, and no call runs without its review", async () => {
  const r = rig()
  const model = new McpApps(r.context)
  await model.start()
  assert.deepEqual(r.sent, [["orbit.mcpApps.servers", { projectId: "p", threadId: "t" }]])
  await model.load()
  model.pick(ITEM)
  model.edit('{"n":1}')
  model.review()
  const stale = model.pending
  model.edit('{"n":2}')
  await model.confirm(stale)
  assert.equal(r.count("mcpApps.callTool"), 0)
  model.review()
  const asked = model.pending
  assert.equal(asked.json, '{\n  "n": 2\n}')
  await model.confirm(asked)
  await model.confirm(asked)
  assert.equal(r.count("mcpApps.callTool"), 1)
  assert.deepEqual(r.sent[2][1], { threadId: "t", itemId: ITEM, name: "chart", arguments: { n: 2 } })
  assert.deepEqual(r.sent[3], ["mcpApps.readResource", { threadId: "t", itemId: ITEM, uri: URI }])
  assert.ok(model.frame)
})

test("a lost call is reported as uncertain, is not retried and opens no app", async () => {
  const r = await opened({ replies: { "mcpApps.callTool": new Error("socket closed") } })
  assert.match(r.model.message, /may have run/)
  assert.equal(r.count("mcpApps.callTool"), 1)
  assert.equal(r.count("mcpApps.readResource"), 0)
  assert.equal(r.model.frame, null)
})

test("only the exact resource, type and size is opened", async () => {
  for (const wrong of [{ uri: "ui://other" }, { mimeType: "text/html" }, { text: "x".repeat(512 * 1024 + 1) }]) {
    const r = await opened({ replies: { "mcpApps.readResource": { contents: [{ ...page, ...wrong }] } } })
    assert.equal(r.model.frame, null)
    assert.match(r.model.message, /ran, but/)
  }
})

test("the handshake sends the input and result once", async () => {
  const r = await opened()
  r.model.receive(rpc("tools/call", { name: "chart" }, 9))
  assert.equal(r.posted.pop().error.message, "Initialize first.")
  r.model.receive(rpc("ui/initialize", {}, 1))
  assert.equal(r.posted.pop().result.protocolVersion, "2026-01-26")
  r.model.receive(rpc("ui/notifications/initialized"))
  r.model.receive(rpc("ui/notifications/initialized"))
  assert.deepEqual(r.posted.map(message => message.method),
    ["ui/notifications/tool-input", "ui/notifications/tool-result"])
  assert.deepEqual(r.posted[0].params, { arguments: { n: 1 } })
  r.model.receive(rpc("ui/notifications/size-changed", { height: 1e9 }))
  assert.equal(r.model.frame.height, 800)
})

test("an app's call waits for approval that can't be given by a click already on its way", async () => {
  const r = await ready()
  r.model.receive(rpc("tools/call", { name: "chart", arguments: { n: 5 } }, 2))
  await settle()
  const asked = r.model.pending
  assert.equal(asked.fromApp, true)
  await r.model.confirm(asked)
  assert.equal(r.count("mcpApps.callTool"), 1)
  r.model.receive(rpc("tools/call", { name: "chart" }, 3))
  assert.match(r.posted.pop().error.message, /waiting/)
  r.state.now += ARM_DELAY
  await r.model.confirm(asked)
  assert.equal(r.count("mcpApps.callTool"), 2)
  assert.deepEqual(r.sent.at(-1)[1].arguments, { n: 5 })
  assert.deepEqual(r.posted.pop(), { jsonrpc: "2.0", id: 2, result: done })
})

test("an app can't call another tool, read another resource or use other methods", async () => {
  const r = await ready()
  for (const [method, params] of [["tools/call", { name: "delete" }], ["resources/read", { uri: "file:///etc" }],
    ["ui/open-link", { url: "https://invalid" }], ["ui/update-model-context", {}], ["sampling/createMessage", {}]]) {
    r.model.receive(rpc(method, params, method))
    assert.ok(r.posted.pop().error, method)
  }
  r.model.receive(rpc("resources/read", { uri: URI }, 4))
  assert.deepEqual(r.posted.pop().result, { contents: [page] })
  assert.equal(r.model.pending, null)
  assert.equal(r.count("mcpApps.toolInfo"), 0)
  assert.equal(r.count("mcpApps.readResource"), 1)
})

test("an uncallable tool is refused, and repeated declines stop the prompts", async () => {
  const blocked = await ready({ replies: { "mcpApps.toolInfo": { callable: false, readOnly: true } } })
  blocked.model.receive(rpc("tools/call", { name: "chart" }, 2))
  await settle()
  assert.equal(blocked.model.pending, null)
  assert.ok(blocked.posted.pop().error)

  const r = await ready()
  for (const id of [2, 3, 4]) {
    r.model.receive(rpc("tools/call", { name: "chart" }, id))
    await settle()
    r.model.cancel()
    assert.match(r.posted.pop().error.message, /declined/)
  }
  r.model.receive(rpc("tools/call", { name: "chart" }, 5))
  await settle()
  assert.equal(r.model.pending, null)
  assert.equal(r.count("mcpApps.callTool"), 1)
})

test("an app's message is only offered for copying, and hidden characters are refused", async () => {
  const r = await ready()
  const say = (text, id) => r.model.receive(rpc("ui/message", { role: "user", content: [{ type: "text", text }] }, id))
  say("run\u202e this", 2)
  say("tag\u{e0041}", 3)
  assert.equal(r.model.suggestion, null)
  r.posted.length = 0
  say("Summarise 👩\u200d💻", 4)
  assert.equal(r.model.suggestion, "Summarise 👩\u200d💻")
  assert.deepEqual(r.posted.pop().result, { isError: true })
  assert.deepEqual(r.sent.map(([tag]) => tag).filter(tag => tag.startsWith("orchestration")), [])
})

test("oversized and malformed messages are ignored, and a changed thread closes the app", async () => {
  const r = await ready()
  const loop = rpc("ping", {}, 2)
  loop.params.self = loop
  for (const data of [null, "ping", { method: "ping", id: 1 }, loop, rpc("ping", { x: "x".repeat(300000) }, 3),
    rpc("ping", {}, {})]) r.model.receive(data)
  assert.deepEqual(r.posted, [])
  r.state.current = false
  r.model.receive(rpc("ping", {}, 4))
  assert.deepEqual(r.posted, [])
  assert.equal(r.model.frame, null)
})

test("closing during a call says it may have completed and ignores the answer", async () => {
  let release
  const r = rig({ replies: { "mcpApps.callTool": () => new Promise(resolve => { release = resolve }) } })
  const model = new McpApps(r.context)
  await model.start()
  await model.load()
  model.pick(ITEM)
  model.review()
  const running = model.confirm(model.pending)
  model.close()
  release(done)
  await running
  assert.match(r.notices[0], /may have completed/)
  assert.equal(model.frame, null)
  assert.equal(r.count("mcpApps.readResource"), 0)
})

test("shown text and results stay visible and inert", () => {
  assert.equal(shown("a\u202eb\u200bc"), "a\\u{202e}b\\u{200b}c")
  assert.throws(() => readArguments("[]"), /object/)
  assert.throws(() => readArguments("{"), /valid JSON/)
  assert.match(describe({ content: [{ type: "resource_link", uri: "https://invalid", name: "x" }] }), /not opened/)
})

class Node {
  constructor(tag, document) {
    Object.assign(this, { tag, ownerDocument: document, children: [], listeners: {}, attributes: {}, style: {},
      textContent: "", value: "", hidden: false })
    if (tag === "iframe") this.contentWindow = { posted: [], postMessage(...args) { this.posted.push(args) } }
  }
  append(...nodes) { for (const node of nodes) { node.parent = this; this.children.push(node) } }
  replaceChildren(...nodes) { this.children = []; this.append(...nodes) }
  remove() { if (this.parent) this.parent.children = this.parent.children.filter(node => node !== this) }
  setAttribute(name, value) { this.attributes[name] = value }
  addEventListener(name, listener) { this.listeners[name] = listener }
  focus() {}
  all() { return [this, ...this.children.flatMap(node => node.all())] }
}

test("the frame is opaque, hears only its own window and is removed on teardown", async () => {
  const listeners = new Set()
  const window = {
    addEventListener: (_name, listener) => listeners.add(listener),
    removeEventListener: (_name, listener) => listeners.delete(listener),
    setTimeout, clearTimeout,
  }
  const document = { createElement: tag => new Node(tag, document), defaultView: window }
  const element = new Node("div", document)
  const r = rig()
  const cleanup = panel.mount(element, r.context)
  const find = test => element.all().find(test)
  const press = async text => {
    find(node => node.tag === "button" && node.textContent === text).listeners.click()
    await settle()
  }
  await settle()
  await press("Load tools")
  await press("Chart")
  await press("Review call")
  await press("Run tool")
  const frame = find(node => node.tag === "iframe")
  assert.equal(frame.attributes.sandbox, "allow-scripts")
  assert.equal(frame.attributes.referrerpolicy, "no-referrer")
  assert.equal(frame.attributes.src, `/api/mcp-apps/frame/${ITEM}`)
  const [receive] = listeners
  const data = rpc("ping", {}, 1)
  receive({ source: {}, origin: "null", data })
  receive({ source: frame.contentWindow, origin: "https://mcp.invalid", data })
  assert.deepEqual(frame.contentWindow.posted, [])
  receive({ source: frame.contentWindow, origin: "null", data })
  assert.deepEqual(frame.contentWindow.posted, [[{ jsonrpc: "2.0", id: 1, result: {} }, "*"]])
  frame.listeners.load()
  assert.ok(find(node => node.tag === "iframe"))
  frame.listeners.load()
  assert.equal(find(node => node.tag === "iframe"), undefined)
  cleanup()
  assert.equal(listeners.size, 0)
  assert.equal(element.children.length, 0)
})
