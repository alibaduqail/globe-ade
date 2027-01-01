import assert from "node:assert/strict"
import test from "node:test"
import { panel, TerminalBuffer } from "../assets/terminal.mjs"

class FakeNode {
  constructor(ownerDocument, tagName) {
    this.ownerDocument = ownerDocument
    this.tagName = tagName.toUpperCase()
    this.children = []
    this.parentNode = null
    this.className = ""
    this.dataset = {}
    this.attributes = new Map()
    this.hidden = false
    this.disabled = false
    this.value = ""
    this.type = ""
    this.tabIndex = 0
    this.title = ""
    this.scrollTop = 0
    this.scrollHeight = 100
    this.clientHeight = 0
    this.clientWidth = 0
    this.listeners = new Map()
    this._text = ""
  }

  get textContent() {
    if (this.children.length === 0) return this._text
    return this.children.map(child => child.textContent).join("")
  }

  set textContent(value) {
    this.children = []
    this._text = value == null ? "" : String(value)
  }

  setAttribute(name, value) {
    this.attributes.set(name, String(value))
  }

  getAttribute(name) {
    return this.attributes.get(name) ?? null
  }

  append(...nodes) {
    for (const item of nodes) {
      const node = typeof item === "string" ? this.ownerDocument.createTextNode(item) : item
      node.parentNode = this
      this.children.push(node)
    }
  }

  replaceChildren(...nodes) {
    this.children = []
    this._text = ""
    this.append(...nodes)
  }

  focus() {
    this.ownerDocument.activeElement = this
  }

  addEventListener(type, fn) {
    const list = this.listeners.get(type) ?? []
    list.push(fn)
    this.listeners.set(type, list)
  }

  dispatchEvent(event) {
    const handler = this["on" + event.type]
    if (typeof handler === "function") handler(event)
    for (const fn of this.listeners.get(event.type) ?? []) fn(event)
  }

  click() {
    if (this.disabled) return
    this.dispatchEvent({
      type: "click",
      defaultPrevented: false,
      preventDefault() { this.defaultPrevented = true },
    })
  }

  queryAll(predicate, acc = []) {
    if (predicate(this)) acc.push(this)
    for (const child of this.children) child.queryAll?.(predicate, acc)
    return acc
  }

  byAction(action) {
    return this.queryAll(node => node.dataset?.action === action)[0]
  }

  byKey(key) {
    return this.queryAll(node => node.dataset?.key === key)[0]
  }

  byClass(cls) {
    return this.queryAll(node => node.className.split(/\s+/).includes(cls))[0]
  }
}

function createFakeDocument() {
  const doc = {
    activeElement: null,
    createElement(tag) { return new FakeNode(doc, tag) },
    createTextNode(text) {
      const node = new FakeNode(doc, "#text")
      node.textContent = text
      return node
    },
  }
  return doc
}

function makeHarness({
  permissions = ["orchestration:read", "terminal:read", "terminal:operate"],
  threadId = "thread-1",
  cwd = "/tmp/fake-workspace",
  worktreePath = null,
} = {}) {
  let alive = true
  const requests = []
  const subscriptions = []
  const notices = []

  const context = {
    sessionId: "sess-1",
    permissions,
    projectId: "proj-1",
    threadId,
    cwd,
    thread: { id: threadId, projectId: "proj-1", worktreePath },
    current: () => alive,
    notice: text => notices.push(text),
    request(tag, payload) {
      return new Promise((resolve, reject) => {
        requests.push({ tag, payload, resolve, reject })
      })
    },
    subscribe(tag, payload, onChunk, onError) {
      const sub = {
        tag,
        payload,
        onChunk,
        onError,
        active: true,
        emit: value => { if (sub.active) onChunk(value) },
        fail: reason => { if (sub.active) { sub.active = false; onError(reason) } },
      }
      subscriptions.push(sub)
      return () => { sub.active = false }
    },
  }

  const doc = createFakeDocument()
  const host = doc.createElement("div")
  const cleanup = panel.mount(host, context)

  return {
    context,
    host,
    cleanup,
    requests,
    subscriptions,
    notices,
    invalidate() { alive = false },
    metaSub() { return subscriptions.find(s => s.tag === "subscribeTerminalMetadata") },
    attachSub(index = -1) {
      const list = subscriptions.filter(s => s.tag === "terminal.attach" || s.tag === "terminal.observe")
      return index < 0 ? list.at(index) : list[index]
    },
  }
}

test("panel export contract and explicit permission gating", () => {
  assert.equal(panel.id, "terminal")
  assert.equal(panel.label, "Terminal")
  assert.equal(panel.available({ threadId: "t", cwd: "/work", permissions: ["orchestration:read", "orchestration:operate"] }), false)
  assert.equal(panel.available({ threadId: "t", cwd: "/work", permissions: ["terminal:read"] }), false)
  assert.equal(panel.available({ threadId: "t", cwd: "relative", permissions: ["terminal:read", "terminal:operate"] }), false)
  assert.equal(panel.available({ threadId: "t", cwd: "/work", permissions: ["terminal:read", "terminal:operate"] }), true)

  const denied = makeHarness({ permissions: ["orchestration:read", "orchestration:operate"] })
  assert.equal(denied.subscriptions.length, 0)
  assert.equal(denied.requests.length, 0)
  assert.equal(denied.host.byAction("open").hidden, true)
  assert.equal(denied.host.byClass("terminal-status").textContent, "Permission denied")
  denied.cleanup()
})

test("read-only terminal:read can observe metadata/output without shell mutation controls", () => {
  const h = makeHarness({ permissions: ["terminal:read"] })
  assert.equal(h.subscriptions.length, 1)
  assert.equal(h.subscriptions[0].tag, "subscribeTerminalMetadata")
  assert.equal(h.host.byAction("open").hidden, true)

  h.metaSub().emit({
    type: "snapshot",
    terminals: [{
      threadId: "thread-1",
      terminalId: "orbit-existing",
      cwd: "/tmp/fake-workspace",
      worktreePath: null,
      status: "running",
      pid: 4242,
      label: "sh",
    }],
  })
  const attachBtn = h.host.byAction("attach-session")
  assert.ok(attachBtn)
  assert.match(attachBtn.textContent, /^Observe /)
  attachBtn.click()
  const sub = h.attachSub()
  assert.equal(sub.tag, "terminal.observe")
  assert.deepEqual(sub.payload, {
    threadId: "thread-1",
    terminalId: "orbit-existing",
    maxHistoryBytes: 524_288,
  })
  sub.emit({
    type: "snapshot",
    snapshot: {
      threadId: "thread-1",
      terminalId: "orbit-existing",
      cwd: "/tmp/fake-workspace",
      worktreePath: null,
      status: "running",
      pid: 4242,
      label: "sh",
      history: "read-only line\n",
      sequence: 3,
      cols: 80,
      rows: 24,
    },
  })
  assert.equal(h.host.byClass("terminal-output").textContent, "read-only line\n")
  assert.equal(h.host.byClass("terminal-composer").hidden, true)
  assert.equal(h.host.byAction("close").hidden, true)
  h.cleanup()
})

test("action-based open, worktreePath wiring, live input, controls, resize, clear, close confirmation", async () => {
  const h = makeHarness({ worktreePath: "/tmp/fake-workspace" })
  // Never auto-spawns on mount
  assert.equal(h.attachSub(), undefined)

  h.host.byAction("open").click()
  const sub = h.attachSub()
  assert.equal(sub.tag, "terminal.attach")
  const terminalId = sub.payload.terminalId
  assert.match(terminalId, /^orbit-/)
  assert.deepEqual(sub.payload, {
    threadId: "thread-1",
    terminalId,
    cwd: "/tmp/fake-workspace",
    worktreePath: "/tmp/fake-workspace",
    cols: 80,
    rows: 24,
    maxHistoryBytes: 524_288,
    stopOnSettle: true,
  })

  sub.emit({
    type: "snapshot",
    snapshot: {
      threadId: "thread-1",
      terminalId,
      cwd: "/tmp/fake-workspace",
      worktreePath: "/tmp/fake-workspace",
      status: "running",
      pid: 901,
      label: "sh",
      history: "$ ",
      sequence: 1,
      cols: 80,
      rows: 24,
    },
  })

  // Output deduplication by sequence + escape safety
  sub.emit({ type: "output", threadId: "thread-1", terminalId, sequence: 1, data: "duplicate" })
  sub.emit({ type: "output", threadId: "thread-1", terminalId, sequence: 2, data: "\x1b[32mecho <script>x</script>\x1b[0m\r\n" })
  assert.equal(h.host.byClass("terminal-output").textContent, "$ echo <script>x</script>\n")

  // Command input (Run sends + "\r")
  const input = h.host.byClass("terminal-input")
  input.value = "pwd"
  input.dispatchEvent({ type: "input" })
  h.host.byAction("send-line").click()
  assert.equal(h.requests.length, 1)
  assert.equal(h.requests[0].tag, "terminal.write")
  assert.deepEqual(h.requests[0].payload, {
    threadId: "thread-1",
    terminalId,
    expectedPid: 901,
    data: "pwd\r",
  })
  h.requests[0].resolve(null)
  await Promise.resolve()
  assert.equal(input.value, "")

  // Control key Ctrl+C
  h.host.byKey("ctrl-c").click()
  assert.equal(h.requests[1].tag, "terminal.write")
  assert.equal(h.requests[1].payload.data, "\x03")
  h.requests[1].resolve(null)
  await Promise.resolve()

  // Invalid resize is rejected locally; valid resize fires RPC
  const colsField = h.host.queryAll(n => n.dataset?.field === "cols")[0]
  const rowsField = h.host.queryAll(n => n.dataset?.field === "rows")[0]
  colsField.value = "1001"
  rowsField.value = "30"
  h.host.byAction("apply-size").click()
  assert.equal(h.requests.length, 2)
  assert.match(h.host.byClass("terminal-banner").textContent, /1-1000/)

  colsField.value = "100"
  rowsField.value = "36"
  h.host.byAction("apply-size").click()
  assert.equal(h.requests.length, 3)
  assert.equal(h.requests[2].tag, "terminal.resize")
  assert.deepEqual(h.requests[2].payload, { threadId: "thread-1", terminalId, cols: 100, rows: 36 })
  h.requests[2].resolve(null)
  await Promise.resolve()

  // Fit button measures viewport when dimensions are available and preserves Ctrl+Shift+C/V
  const viewport = h.host.byClass("terminal-viewport")
  viewport.clientWidth = 700
  viewport.clientHeight = 480
  h.host.byAction("fit-size").click()
  assert.equal(h.requests.length, 4)
  assert.equal(h.requests[3].tag, "terminal.resize")
  assert.deepEqual(h.requests[3].payload, { threadId: "thread-1", terminalId, cols: 80, rows: 24 })
  h.requests[3].resolve(null)
  await Promise.resolve()

  const copyShortcut = { key: "C", ctrlKey: true, shiftKey: true, prevented: false, preventDefault() { this.prevented = true } }
  input.dispatchEvent({ type: "keydown", ...copyShortcut })
  assert.equal(copyShortcut.prevented, false)

  // Clear
  h.host.byAction("clear").click()
  assert.equal(h.requests[4].tag, "terminal.clear")
  assert.deepEqual(h.requests[4].payload, { threadId: "thread-1", terminalId })
  h.requests[4].resolve(null)
  await Promise.resolve()
  assert.equal(h.host.byClass("terminal-output").textContent, "")

  // Close requires confirmation
  h.host.byAction("close").click()
  assert.equal(h.host.byClass("terminal-confirm").hidden, false)
  assert.equal(h.requests.length, 5)
  h.host.byAction("cancel-close").click()
  assert.equal(h.host.byClass("terminal-confirm").hidden, true)

  h.host.byAction("close").click()
  h.host.byAction("confirm-close").click()
  assert.equal(h.requests.length, 6)
  assert.equal(h.requests[5].tag, "terminal.close")
  assert.deepEqual(h.requests[5].payload, { threadId: "thread-1", terminalId })
  h.requests[5].resolve(null)
  await Promise.resolve()
  assert.equal(sub.active, false)
  assert.equal(h.notices.at(-1), "Terminal closed.")
  h.cleanup()
})

test("detach/reconnect uses resume:true without cwd/worktreePath and never retries failed writes", async () => {
  const h = makeHarness({ worktreePath: null })
  h.host.byAction("open").click()
  const first = h.attachSub()
  const id = first.payload.terminalId
  assert.equal("worktreePath" in first.payload, false)

  first.emit({
    type: "snapshot",
    snapshot: {
      threadId: "thread-1",
      terminalId: id,
      cwd: "/tmp/fake-workspace",
      worktreePath: null,
      status: "running",
      pid: 77,
      label: "sh",
      history: "before disconnect\n",
      sequence: 5,
      cols: 80,
      rows: 24,
    },
  })

  // Write fails with TerminalProcessChangedError -> invalidates pid, never retries
  h.host.byClass("terminal-input").value = "echo hi"
  h.host.byAction("send-line").click()
  h.requests[0].reject({ _tag: "TerminalProcessChangedError" })
  await Promise.resolve()
  await Promise.resolve()
  assert.equal(h.requests.length, 1)
  assert.equal(h.host.byClass("terminal-composer").hidden, true)

  // Stream error detaches and enables Reconnect
  first.fail("Socket disconnected")
  assert.equal(h.host.byAction("reconnect").hidden, false)
  assert.equal(h.host.byClass("terminal-output").textContent, "before disconnect\n")

  h.host.byAction("reconnect").click()
  const resumed = h.attachSub()
  assert.notEqual(resumed, first)
  assert.equal(first.active, false)
  assert.deepEqual(resumed.payload, {
    threadId: "thread-1",
    terminalId: id,
    resume: true,
    cols: 80,
    rows: 24,
    maxHistoryBytes: 524_288,
    stopOnSettle: true,
  })
  assert.equal("cwd" in resumed.payload, false)
  assert.equal("worktreePath" in resumed.payload, false)
  h.cleanup()
})

test("stale snapshot cwd/worktree mismatch and context invalidation tear down cleanly", () => {
  const h = makeHarness({ worktreePath: null })
  // Metadata for another thread or mismatched cwd is ignored
  h.metaSub().emit({
    type: "snapshot",
    terminals: [
      { threadId: "other-thread", terminalId: "orbit-1", cwd: "/tmp/fake-workspace", status: "running" },
      { threadId: "thread-1", terminalId: "orbit-2", cwd: "/tmp/other", status: "running" },
    ],
  })
  assert.equal(h.host.byAction("attach-session"), undefined)

  h.host.byAction("open").click()
  const sub = h.attachSub()
  const id = sub.payload.terminalId
  sub.emit({
    type: "snapshot",
    snapshot: {
      threadId: "thread-1",
      terminalId: id,
      cwd: "/tmp/different-dir",
      worktreePath: null,
      status: "running",
      pid: 12,
      label: "sh",
      history: "secret",
      sequence: 1,
    },
  })
  assert.equal(sub.active, false)
  assert.equal(h.host.byClass("terminal-output").textContent, "")
  assert.match(h.host.byClass("terminal-banner").textContent, /did not match/)

  // Context invalidation tears down subscriptions and clears buffer
  h.host.byAction("open").click()
  const sub2 = h.attachSub()
  sub2.emit({
    type: "snapshot",
    snapshot: {
      threadId: "thread-1",
      terminalId: sub2.payload.terminalId,
      cwd: "/tmp/fake-workspace",
      worktreePath: null,
      status: "running",
      pid: 13,
      label: "sh",
      history: "sensitive",
      sequence: 1,
    },
  })
  h.invalidate()
  h.host.byKey("ctrl-c").click()
  assert.equal(sub2.active, false)
  assert.equal(h.metaSub().active, false)
  assert.equal(h.requests.length, 0)
  assert.equal(h.host.byClass("terminal-output").textContent, "")
})

test("TerminalBuffer strips split escape/OSC/DCS/bidi sequences and bounds memory", () => {
  const buf = new TerminalBuffer({ maxLines: 3, maxChars: 40, maxLineChars: 20 })
  buf.append("ok \x1b]52;c;ZXZpbA==")
  buf.append("\x07safe\x1bPignored\x1b\\!\u202e\r\n")
  buf.append("progress 10%\rprogress 100%\n")
  buf.append("ab\bc\tZ\n")
  buf.append("line4\nline5")
  assert.equal(buf.truncated, true)
  assert.equal(buf.lineCount <= 3, true)
  const text = buf.text()
  assert.equal(text.includes("ZXZpbA"), false)
  assert.equal(text.includes("ignored"), false)
  assert.equal(text.includes("\u202e"), false)
  assert.equal(text.includes("progress 10%"), false)
  assert.match(text, /line4/)
  assert.match(text, /line5/)
})
