import test from "node:test"
import assert from "node:assert/strict"
import { Automation, openWait, panel } from "../assets/automation.mjs"

const ALL = { read: true, control: true, start: true, drafts: true }
const OPERATOR = ["orchestration:read", "orchestration:operate"]
const summary = { runId: "r1", workflow: "ship", title: "ship", version: 1, status: "waiting", startedAt: "t" }
const detail = { run: summary, steps: [{ name: "go", kind: "wait", status: "running" }] }

const lost = () => Object.assign(new Error("lost"), { uncertain: true })
const refused = () => Object.assign(new Error("Check the command parameters."), { uncertain: false })

function fake({ permissions = OPERATOR, capabilities = ALL, answer = () => undefined } = {}) {
  const host = { sent: [], live: true, stopped: 0, chunk: null }
  host.context = {
    permissions, projectId: "p1", current: () => host.live, notice() {},
    async request(tag, payload) {
      host.sent.push([tag, payload])
      const own = answer(tag, payload)
      if (own !== undefined) return own
      if (tag === "orbit.workflows.capabilities") return capabilities
      const action = payload.request?.action
      if (action === "list") return { runs: [summary], more: false }
      if (action === "signal") return { delivery: "delivered" }
      return detail
    },
    subscribe(tag, payload, onChunk) {
      host.chunk = onChunk
      return () => host.stopped++
    },
  }
  host.changes = () => host.sent.flatMap(([tag, payload]) =>
    tag === "orbit.workflows.run" && !["list", "read"].includes(payload.request.action) ? [payload.request] : [])
  return host
}

async function opened(options) {
  const host = fake(options)
  let next = 0
  const model = new Automation(host.context, () => {}, () => `id-${++next}`)
  await model.start()
  await model.open("r1")
  return { host, model }
}

test("a guest or a session without read access gets no panel", () => {
  assert.equal(panel.available({ permissions: OPERATOR }), true)
  assert.equal(panel.available({ permissions: [] }), false)
  assert.equal(panel.available({ permissions: [...OPERATOR, "guest"] }), false)
})

test("a change needs both the host's capability and the operate grant", async () => {
  for (const options of [
    { permissions: ["orchestration:read"] },
    { capabilities: { read: true, control: false, start: false, drafts: false } },
  ]) {
    const { host, model } = await opened(options)
    assert.equal(model.askStart("ship", "{}"), undefined)
    assert.equal(model.askSignal("1"), undefined)
    assert.equal(model.askCancel(""), undefined)
    assert.equal(model.askDefine("source"), undefined)
    assert.deepEqual(host.changes(), [])
  }
})

test("nothing changes before the question is confirmed, and only once", async () => {
  const { host, model } = await opened()
  const asked = model.askSignal('{"ok":true}')
  assert.deepEqual(host.changes(), [])
  await model.confirm(asked)
  await model.confirm(asked)
  assert.deepEqual(host.changes(),
    [{ action: "signal", runId: "r1", wait: "go", value: { ok: true }, signalId: "id-1" }])
  assert.equal(model.message, "Signal delivered.")
})

test("a replaced question does nothing", async () => {
  const { host, model } = await opened()
  const first = model.askStart("ship", "{}")
  model.askCancel("")
  await model.confirm(first)
  assert.deepEqual(host.changes(), [])
})

test("a lost answer is not retried, and asking again keeps the key", async () => {
  let failure = lost
  const { host, model } = await opened({
    answer: (tag, payload) => {
      if (payload.request?.action === "start" && failure) throw failure()
    },
  })
  await model.confirm(model.askStart(" ship ", ""))
  assert.equal(host.changes().length, 1)
  assert.match(model.message, /may have happened/)
  failure = null
  await model.confirm(model.askStart("ship", "{}"))
  await model.confirm(model.askStart("ship", "{}"))
  assert.deepEqual(host.changes().map(change => change.idempotencyKey), ["id-1", "id-1", "id-2"])
})

test("a clear refusal drops the key", async () => {
  const { host, model } = await opened({
    answer: (tag, payload) => {
      if (payload.request?.action === "start") throw refused()
    },
  })
  await model.confirm(model.askStart("ship", "{}"))
  await model.confirm(model.askStart("ship", "{}"))
  assert.deepEqual(host.changes().map(change => change.idempotencyKey), ["id-1", "id-2"])
})

test("a changed context drops the question and late answers", async () => {
  let release
  const { host, model } = await opened({
    answer: (tag, payload) => payload.request?.runId === "r2" ? new Promise(done => release = done) : undefined,
  })
  const asked = model.askCancel("stop")
  host.live = false
  await model.confirm(asked)
  assert.deepEqual(host.changes(), [])
  host.live = true
  const reading = model.open("r2")
  model.close()
  release(detail)
  await reading
  assert.equal(model.detail, null)
  assert.equal(host.stopped, 1)
})

test("only the last running wait takes a signal", () => {
  assert.equal(openWait(detail), "go")
  assert.equal(openWait({ run: { status: "paused" }, steps: detail.steps }), null)
  assert.equal(openWait({ run: summary, steps: [{ name: "[withheld]", kind: "wait", status: "running" }] }), null)
})

test("drafts are saved, run and deleted with their own keys", async () => {
  const { host, model } = await opened({
    answer: (tag, payload) => ({
      define: { definition: { name: "d", version: 2, steps: 1 } },
      startDraft: { run: { runId: "x", status: "completed", result: 7 } },
      delete: { deleted: true },
    })[payload.request?.action],
  })
  await model.confirm(model.askDefine("source"))
  await model.confirm(model.askRunDraft(model.drafts[0]))
  assert.equal(model.message, "Draft run completed. Result: 7")
  await model.confirm(model.askDeleteDraft(model.drafts[0]))
  assert.deepEqual(model.drafts, [])
  assert.deepEqual(host.changes(), [
    { action: "define", source: "source", clientRequestId: "id-1" },
    { action: "startDraft", workflow: "d", version: 2, clientRequestId: "id-2" },
    { action: "delete", workflow: "d", version: 2 },
  ])
})

// Enough of the DOM to draw the panel and press its buttons.
function page() {
  const document = {
    createElement(tag) {
      return {
        tag, ownerDocument: document, children: [], listeners: {}, textContent: "", value: "", hidden: false,
        setAttribute() {},
        addEventListener(name, run) { this.listeners[name] = run },
        append(...nodes) { this.children.push(...nodes) },
        replaceChildren(...nodes) { this.children = nodes },
        remove() { this.removed = true },
      }
    },
  }
  return document.createElement("div")
}

const all = node => [node, ...node.children.filter(child => !child.hidden).flatMap(all)]
const press = (element, text) => {
  const found = all(element).find(node => node.tag === "button" && node.textContent === text)
  assert.ok(found, text)
  found.listeners.click()
}
const settle = () => new Promise(done => setImmediate(done))

test("the panel lists runs, draws names as text and runs a scheduled task once", async () => {
  const host = fake({
    answer: tag => tag === "scheduledTasks.runNow" ? { task: { id: "t1", lastRunQueued: false } } : undefined,
  })
  const element = page()
  const cleanup = panel.mount(element, host.context)
  await settle()
  host.chunk({ widgets: [{ title: "<b>\u202eboard", elements: [
    { type: "row", items: [{ type: "button", label: "Nightly", action: { type: "runTask", scheduledTaskId: "t1" } }] },
  ] }] })
  assert.ok(all(element).some(node => node.textContent === "<b> board · Nightly"))
  press(element, "ship")
  await settle()
  assert.ok(all(element).some(node => node.textContent === "go · wait · running"))
  press(element, "Run now")
  assert.equal(host.sent.some(([tag]) => tag === "scheduledTasks.runNow"), false)
  // The question is drawn above the list, so its button is found first.
  const yes = all(element).find(node => node.className === "automation-yes")
  yes.listeners.click()
  yes.listeners.click()
  await settle()
  assert.deepEqual(host.sent.filter(([tag]) => tag === "scheduledTasks.runNow"), [["scheduledTasks.runNow", { id: "t1" }]])
  cleanup()
  assert.equal(host.stopped, 1)
})
