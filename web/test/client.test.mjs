import test from "node:test"
import assert from "node:assert/strict"
import { Companion, NEW } from "../assets/client.mjs"
import { messageParts } from "../assets/conversation.mjs"
import { requestKey } from "../assets/projection.mjs"

const modelSelection = { instanceId: "codex", model: "default" }
const project = { id: "project", title: "A project", defaultModelSelection: modelSelection }
const provider = {
  instanceId: "codex", displayName: "Codex", enabled: true, installed: true, status: "ready",
  models: [{ slug: "default", name: "Codex" }],
}
const first = {
  id: "one", projectId: project.id, title: "First", modelSelection,
  runtimeMode: "approval-required", interactionMode: "default",
  activeRunId: null, latestRunId: "run-1", status: "completed",
}
const second = { ...first, id: "two", title: "Second" }
const waiting = { ...first, activeRunId: "run-1", status: "waiting" }
const request = {
  threadId: first.id, runId: "run-1", nodeId: "node", requestId: "decision", id: "item",
  type: "approval_request", prompt: "Edit files", requestKind: "file-change", ordinal: 1,
  status: "waiting", options: [{ decision: "decline" }], reason: "Use the desktop to review.",
}
const live = {
  id: "decision", nodeId: "node", status: "pending", kind: "file-change",
  responseCapability: { type: "live" },
}
const marker = { kind: "synchronized", eventLogId: "log" }
const shell = (threads, snapshotSequence = 1) => ({
  kind: "snapshot", snapshot: {
    schemaVersion: 2, eventLogId: "log", projects: [project], threads, snapshotSequence,
  },
})
const update = (thread, sequence) => ({ kind: "thread.updated", location: "active", thread, sequence })
const message = (id, text, ordinal = 0) => ({
  id: id + ":item", messageId: id, threadId: first.id, runId: "run-1", ordinal, type: "user_message", text,
})
const visible = item => ({ sourceThreadId: item.threadId, sourceItemId: item.id, visibility: "local", item })
const snapshot = (thread, items = [], requests = [], snapshotSequence = 2, cursor = null) => ({
  kind: "snapshot", snapshotSequence, historyCursor: cursor, hasMoreHistory: Boolean(cursor),
  projection: {
    thread, runs: [{ id: thread.latestRunId, threadId: thread.id, status: thread.status }],
    turnItems: items, visibleTurnItems: items.map(visible), messages: [], runtimeRequests: requests,
  },
})

class Socket {
  sent = []
  readyState = 1
  send(raw) { this.sent.push(JSON.parse(raw)) }
  close() { this.readyState = 3 }
  emit(value) { this.onmessage({ data: JSON.stringify(value) }) }
  chunk(requestId, ...values) { this.emit({ _tag: "Chunk", requestId, values }) }
  request(method) { return this.sent.findLast(frame => frame.tag === "orchestration." + method) }
  catalog(providers = [provider]) {
    this.success(this.sent.findLast(frame => frame.tag === "server.getConfig"), { providers })
  }
  shell(...events) { this.chunk(this.request("subscribeShell").id, ...events) }
  thread(...events) { this.chunk(this.request("subscribeThread").id, ...events) }
  success(rpc, value = { sequence: 42 }) {
    this.emit({ _tag: "Exit", requestId: rpc.id, exit: { _tag: "Success", value } })
  }
}

async function setup(t, { reader = false, threads = [first, second], history, autoSelect } = {}) {
  const grant = {
    sessionMethod: "browser-session-cookie", sessionId: "same", authenticated: true,
    permissions: reader ? ["orchestration:read"] : ["orchestration:read", "orchestration:operate"],
    expiresAt: new Date(Date.now() + 900000).toISOString(),
  }
  let socket
  const client = new Companion({
    origin: "http://127.0.0.1:42789", autoSelect, changed() {},
    fetch: async path => path === "/api/auth/session" ? Response.json(grant) : history(path),
    openSocket: () => (socket = new Socket()),
  })
  t.after(() => client.close())
  async function connect(rows = threads) {
    await client.connect()
    if (client.phase === "pair") return
    socket.onopen()
    socket.shell(shell(rows), marker)
    return socket
  }
  return { client, connect, grant, socket: await connect() }
}

test("the active subscription alone controls the visible conversation and its draft", async t => {
  const { client, socket } = await setup(t)
  const old = socket.request("subscribeThread")
  assert.deepEqual(old.payload, { threadId: "one", requestCompletionMarker: true, acceptBoundedSnapshot: true })
  socket.thread(snapshot(first), marker)
  assert.deepEqual(socket.sent.at(-1), { _tag: "Ack", requestId: old.id })
  client.edit("draft for one")
  const target = client.target
  client.select(second.id)
  assert.deepEqual(socket.sent.at(-2), { _tag: "Interrupt", requestId: old.id })
  assert.equal(client.draft, "")
  socket.chunk(old.id, snapshot(first, [message("1", "stale")]))
  assert.equal(client.detail, undefined)
  socket.thread(snapshot(second), marker)
  client.edit("draft for two")
  assert.equal(client.send(target), false)
  socket.shell(update({ ...second, title: "New title" }, 7), update(second, 4))
  assert.equal(client.row.title, "New title")
  socket.shell({ kind: "thread.removed", threadId: second.id, sequence: 10 })
  assert.equal(client.draft, "draft for one")
  assert.equal(client.row.id, "one")
})

test("a guest cannot launch, stop, answer or send even if a snapshot advertises a live question", async t => {
  const { client, socket } = await setup(t, { reader: true, threads: [waiting] })
  socket.thread(snapshot(waiting, [request], [live]), marker)
  client.edit("Should not be accepted")
  assert.equal(client.draft, "")
  assert.equal(client.stop(null), false)
  assert.equal(client.answer(requestKey(request), "decline"), false)
  client.select(NEW)
  assert.equal(client.selected, first.id)
  assert.equal(client.send(null), false)
  assert.equal(socket.request("dispatchCommand"), undefined)
  assert.equal(socket.request("launchThread"), undefined)
})

test("send a multiline prompt once with the host’s built-in selection and preserve later edits", async t => {
  const { client, socket } = await setup(t)
  socket.thread(snapshot(first), marker)
  client.edit("   /a-local-command")
  assert.equal(client.send(client.target), false)
  client.edit("first line\nsecond line")
  assert.equal(client.send(client.target), true)
  assert.equal(client.send(client.target), false)
  const sent = socket.request("dispatchCommand")
  const { commandId, messageId } = sent.payload
  assert.ok(commandId && messageId && commandId !== messageId)
  assert.deepEqual(sent.payload, {
    type: "message.dispatch", threadId: "one", commandId, messageId, text: "first line\nsecond line",
    createdBy: "user", creationSource: "web", attachments: [],
    dispatchMode: { type: "start_immediately" }, deliveryIntent: "auto",
  })
  client.edit("new draft")
  socket.success(sent)
  assert.equal(client.draft, "new draft")
  assert.equal(socket.sent.filter(frame => frame.tag === sent.tag).length, 1)
  socket.shell(update({ ...first, runtimeMode: "full-access" }, 9))
  assert.equal(client.send(client.target), false)
})

test("a new supervised thread waits for its actual shell entry and requires an explicit workspace", async t => {
  const { client, socket } = await setup(t, { threads: [] })
  client.select(NEW)
  socket.catalog()
  client.edit("Add a test\nfor the first thread")
  assert.equal(client.send(client.target), false)
  assert.equal(client.send(client.target, "worktree"), true)
  const launch = socket.request("launchThread")
  assert.equal(launch.payload.runtimeMode, "approval-required")
  assert.equal(launch.payload.workspaceStrategy.type, "worktree")
  assert.equal(launch.payload.projectId, project.id)
  assert.equal(launch.payload.initialMessage.text, client.draft)
  socket.success(launch, { threadId: launch.payload.threadId, sequence: 3 })
  assert.equal(client.canSend, false)
  socket.shell(update({ ...first, id: launch.payload.threadId }, 4))
  assert.equal(socket.request("subscribeThread").payload.threadId, launch.payload.threadId)
  assert.equal(client.draft, "")
})

test("a lost receipt never resends on reconnect and the actual message ID resolves uncertainty", async t => {
  const { client, socket, connect } = await setup(t)
  socket.thread(snapshot(first), marker)
  client.edit("keep until confirmed")
  client.send(client.target)
  const sent = socket.request("dispatchCommand")
  socket.onclose()
  assert.equal(client.phase, "offline")
  assert.equal(client.detail, undefined)
  const resumed = await connect()
  resumed.thread(snapshot(first, [message("different", "keep until confirmed")]), marker)
  socket.success(sent)
  assert.equal(client.draft, "keep until confirmed")
  assert.equal(client.change.state, "uncertain")
  assert.equal(client.send(client.target), false)
  assert.equal(resumed.request("dispatchCommand"), undefined)
  resumed.thread(snapshot(first, [message(sent.payload.messageId, client.draft)], [], 8))
  assert.equal(client.change, undefined)
  assert.equal(client.draft, "")
})

test("stop identifies the rendered run and holds its queue", async t => {
  const { client, socket } = await setup(t, { threads: [waiting] })
  socket.thread(snapshot(waiting), marker)
  const target = client.target
  const newer = { ...waiting, activeRunId: "run-2", latestRunId: "run-2" }
  socket.shell(update(newer, 3))
  socket.thread(snapshot(newer, [], [], 4))
  assert.equal(client.stop(target), false)
  assert.equal(client.stop(client.target), true)
  const sent = socket.request("dispatchCommand")
  assert.equal(sent.payload.runId, "run-2")
  assert.equal(sent.payload.type, "run.interrupt")
  assert.equal(sent.payload.holdQueue, true)
  socket.success(sent)
  assert.equal(client.stop(client.target), false)
})

test("only a matching live runtime request with an offered decision can be answered", async t => {
  const { client, socket } = await setup(t, { threads: [waiting] })
  socket.thread(snapshot(waiting, [request], [{ ...live, status: "closed" }]), marker)
  assert.equal(client.question, undefined)
  socket.thread(snapshot(waiting, [request], [live], 3))
  const key = requestKey(client.question)
  assert.equal(client.answer(key, "accept"), false)
  assert.equal(client.answer(key, "acceptForSession"), false)
  socket.thread(snapshot(waiting, [{ ...request, prompt: "A different command" }], [live], 4))
  assert.equal(client.answer(key, "decline"), false)
  assert.equal(client.answer(requestKey(client.question), "decline"), true)
  const sent = socket.request("dispatchCommand")
  assert.equal(sent.payload.type, "runtime-request.respond")
  assert.equal(sent.payload.requestId, request.requestId)
  assert.equal(sent.payload.decision, "decline")
  socket.success(sent)
  assert.equal(client.answer(requestKey(client.question), "decline"), false)
  socket.thread(snapshot(waiting, [], [], 5))
  assert.equal(client.question, undefined)
})

test("answer each question using exact option values, distinct selections, or permitted custom text", async t => {
  const { client, socket } = await setup(t, { threads: [waiting] })
  const options = [{ value: " yes ", label: "yes" }, { value: "no", label: "no" }]
  const questions = [
    { id: "0", question: "First?", options },
    { id: "1", question: "Second?", options, multiSelect: true },
    { id: "2", question: "Third?", options: [], allowCustomAnswer: true },
  ]
  const input = { ...request, type: "user_input_request", questions }
  socket.thread(snapshot(waiting, [input], [{ ...live, kind: "user_input" }]), marker)
  const key = requestKey(client.question)
  const answer = { 0: { selected: ["yes"] }, 1: { selected: ["no", "no"] }, 2: { text: " ok " } }
  assert.equal(client.answer(key, answer), false)
  answer[0].selected = [" yes "]
  assert.equal(client.answer(key, answer), false)
  answer[1].selected = ["no", " yes "]
  assert.equal(client.answer(key, answer), true)
  assert.deepEqual(socket.request("dispatchCommand").payload.answers, {
    0: " yes ", 1: ["no", " yes "], 2: "ok",
  })
})

test("merge older history, preserve it across a streaming update, and drop it on rewind", async t => {
  const old = message("old", "Older", 0)
  const one = message("first", "Earlier", 1)
  const { client, socket } = await setup(t, { history: () => Response.json({
    items: [visible(old)], messages: [], nextCursor: null, hasMoreHistory: false,
  }) })
  socket.thread(snapshot(first, [one], [], 2, "1.cursor"), marker)
  await client.earlier()
  assert.deepEqual(client.detail.items.map(item => item.text), ["Older", "Earlier"])
  socket.thread(snapshot(first, [one, message("next", "Latest", 2)], [], 3, "1.cursor"))
  assert.deepEqual(client.detail.items.map(item => item.text), ["Older", "Earlier", "Latest"])
  socket.thread(snapshot(first, [message("new", "Rewound")], [], 4))
  assert.deepEqual(client.detail.items.map(item => item.text), ["Rewound"])
})

test("reject a mismatched projection, and drop all private drafts on revocation or replacement", async t => {
  const { client, socket, grant, connect } = await setup(t)
  socket.thread(snapshot(first), marker)
  client.edit("private")
  socket.thread(snapshot(second, [], [], 3))
  assert.equal(client.phase, "offline")
  assert.equal(client.detail, undefined)
  grant.sessionId = "replacement"
  await connect()
  assert.equal(client.draft, "")
  client.edit("private")
  grant.authenticated = false
  await connect()
  assert.equal(client.phase, "pair")
  assert.equal(client.draft, "")
  assert.equal(client.shell, undefined)
})

test("a list-only view opens no conversations until selection and releases the old subscription", async t => {
  const { client, socket } = await setup(t, { autoSelect: () => false })
  assert.equal(socket.request("subscribeThread"), undefined)
  client.select(first.id)
  const selected = socket.request("subscribeThread")
  socket.thread(snapshot(first), marker)
  client.edit("a draft")
  client.select(null)
  assert.deepEqual(socket.sent.at(-1), { _tag: "Interrupt", requestId: selected.id })
  socket.shell(update(first, 4))
  assert.equal(client.detail, undefined)
  assert.equal(client.selected, null)
  assert.equal(socket.request("subscribeThread"), selected)
  client.select(first.id)
  assert.equal(client.draft, "a draft")
})

test("a late history page cannot appear in another conversation", async t => {
  let release
  const { client, socket } = await setup(t, {
    history: () => new Promise(resolve => { release = resolve }),
  })
  socket.thread(snapshot(first, [message("one", "present", 1)], [], 3, "1.cursor"), marker)
  const earlier = client.earlier()
  client.select(second.id)
  socket.thread(snapshot(second), marker)
  release(Response.json({
    items: [visible(message("before", "Earlier"))], messages: [], nextCursor: null, hasMoreHistory: false,
  }))
  await earlier
  assert.equal(client.detail.thread.id, second.id)
  assert.deepEqual(client.detail.items, [])
})

test("the new thread ID confirms a launch whose response was lost without starting a second one", async t => {
  const { client, socket, connect } = await setup(t)
  client.select(NEW)
  socket.catalog()
  client.edit("Create this only once")
  client.send(client.target, "root")
  const { threadId } = socket.request("launchThread").payload
  socket.onclose()
  const resumed = await connect([{ ...first, id: threadId }, first])
  assert.equal(client.selected, threadId)
  assert.equal(resumed.request("launchThread"), undefined)
  client.select(NEW)
  assert.equal(client.draft, "")
  assert.equal(client.change, undefined)
})

test("an uncertain delivery error requires explicit review before a new send", async t => {
  const { client, socket } = await setup(t)
  socket.thread(snapshot(first), marker)
  client.edit("check this")
  client.send(client.target)
  socket.emit({
    _tag: "Exit", requestId: socket.request("dispatchCommand").id,
    exit: { _tag: "Failure", cause: [{ _tag: "Fail",
      error: { message: "Delivery is uncertain. Check the thread before retrying." } }] },
  })
  assert.equal(client.change.state, "uncertain")
  assert.equal(client.send(client.target), false)
  client.dismiss(client.change)
  assert.equal(client.canSend, true)
  assert.equal(client.draft, "check this")
  assert.equal(socket.sent.filter(frame => frame.tag === "orchestration.dispatchCommand").length, 1)
})

test("over-budget UTF-8 text remains editable and never reaches the socket", async t => {
  const { client, socket } = await setup(t)
  socket.thread(snapshot(first), marker)
  const text = "日".repeat(700000)
  client.edit(text)
  client.send(client.target)
  assert.equal(client.draft, text)
  assert.equal(client.change.state, "failed")
  assert.equal(socket.request("dispatchCommand"), undefined)
})

test("agent markup and destinations remain text while code and emphasis have fixed roles", () => {
  const raw = '<script>bad()</script> ![remote](https://example.invalid/) [open](javascript:bad())'
  const text = raw + "\n**test** and `code`\n```diff\n-before\n+after\n```"
  assert.deepEqual([...messageParts(text)], [
    ["text", raw + "\n"], ["strong", "test"], ["text", " and "],
    ["code", "code"], ["text", "\n"], ["diff", "-before\n+after"],
  ])
  const huge = raw.repeat(2500)
  assert.deepEqual([...messageParts(huge)], [["text", huge]])
  assert.deepEqual([...messageParts("```html\n" + raw + "\n```")], [["pre", raw]])
})

test("offer only installed models and require a deliberate choice if the saved model is unavailable", async t => {
  const { client, socket } = await setup(t)
  client.select(NEW)
  socket.catalog([
    { ...provider, installed: false },
    { ...provider, status: "error" },
    { ...provider, instanceId: "claudeAgent", displayName: "Claude Code" },
  ])
  assert.equal(client.models.length, 1)
  assert.equal(client.canSend, false)
  client.chooseModel(client.models[0].selection)
  client.edit("Start")
  assert.equal(client.send(client.target, "root"), true)
  assert.deepEqual(socket.request("launchThread").payload.modelSelection,
    { instanceId: "claudeAgent", model: "default" })
})

test("a shared agent follow-up carries the exact published model and rejects obsolete targets", async t => {
  const { client, socket } = await setup(t)
  socket.thread(snapshot(first), marker)
  client.edit("For the selected model")
  const before = client.target
  const acp = { ...first, modelSelection: { instanceId: "orbitAcp-test", model: "large" } }
  socket.shell(update(acp, 3))
  assert.equal(client.canSend, false)
  socket.thread(snapshot(acp, [], [], 4))
  assert.equal(client.send(before), false)
  assert.equal(client.send(client.target), true)
  assert.deepEqual(socket.request("dispatchCommand").payload.modelSelection, acp.modelSelection)
})
