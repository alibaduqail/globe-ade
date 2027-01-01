import test from "node:test"
import assert from "node:assert/strict"
import { diffRequest, panel as changes, readDiff, splitDiff } from "../assets/changes.mjs"
import { Companion } from "../assets/client.mjs"
import { changeThread, managementActions, titleProblem } from "../assets/manage.mjs"
import { reviewableTurns } from "../assets/projection.mjs"
import { matches, messageSearch } from "../assets/search.mjs"
import { contextKey, createContext, loadPanels, Workbench } from "../assets/workbench.mjs"

const model = { instanceId: "codex", model: "default" }
const project = { id: "project", title: "P", workspaceRoot: "/work/p", defaultModelSelection: model }
const row = id => ({
  id, projectId: project.id, title: id, modelSelection: model, runtimeMode: "approval-required",
  interactionMode: "default", activeRunId: null, latestRunId: null, status: "idle",
})

class Socket {
  sent = []
  readyState = 1
  send(raw) { this.sent.push(JSON.parse(raw)) }
  close() { this.readyState = 3 }
  emit(value) { this.onmessage({ data: JSON.stringify(value) }) }
  last(tag) { return this.sent.findLast(frame => frame.tag === tag) }
  chunk(rpc, ...values) { this.emit({ _tag: "Chunk", requestId: rpc.id, values }) }
  success(rpc, value) { this.emit({ _tag: "Exit", requestId: rpc.id, exit: { _tag: "Success", value } }) }
  fail(rpc, error) {
    this.emit({ _tag: "Exit", requestId: rpc.id,
      exit: { _tag: "Failure", cause: [{ _tag: "Fail", error }] } })
  }
}

async function setup(t, { permissions = ["orchestration:read", "orchestration:operate"], features = "",
  guest, logout = () => Response.json({ authenticated: false }) } = {}) {
  const grant = {
    sessionMethod: "browser-session-cookie", sessionId: "session", authenticated: true, permissions, guest,
    expiresAt: new Date(Date.now() + 900000).toISOString(),
  }
  const posts = []
  const sockets = []
  const client = new Companion({
    origin: "http://127.0.0.1:42789", changed() {},
    fetch: async (path, init) => {
      if (path !== "/api/auth/browser-logout") {
        return Response.json(grant, { headers: features ? { "X-Orbit-Features": features } : {} })
      }
      posts.push(init)
      return logout()
    },
    openSocket: () => {
      sockets.push(new Socket())
      return sockets.at(-1)
    },
  })
  t.after(() => client.close())
  await client.connect()
  const socket = sockets[0]
  socket.onopen()
  socket.chunk(socket.last("orchestration.subscribeShell"), {
    kind: "snapshot", snapshot: {
      schemaVersion: 2, eventLogId: "log", projects: [project], threads: [row("one"), row("two")],
      snapshotSequence: 1,
    },
  }, { kind: "synchronized", eventLogId: "log" })
  const open = (id, checkpoints = []) => socket.chunk(socket.last("orchestration.subscribeThread"), {
    kind: "snapshot", snapshotSequence: 2, historyCursor: null, hasMoreHistory: false,
    projection: {
      thread: row(id), runs: [], turnItems: [], visibleTurnItems: [], messages: [], runtimeRequests: [],
      checkpoints,
    },
  }, { kind: "synchronized", eventLogId: "log" })
  return { client, socket, sockets, posts, open }
}

test("a guest session carries no operate grant and says it is a guest", async t => {
  const { client } = await setup(t, { features: "guest-v1, saved-changes-v1" })
  assert.equal(client.session.operate, false)
  assert.deepEqual(client.session.permissions, ["orchestration:read", "guest"])
  assert.deepEqual(client.session.features, ["guest-v1", "saved-changes-v1"])
})

test("tools get a context only once the selected thread has loaded", async t => {
  const { client, open } = await setup(t)
  assert.equal(createContext(client, () => {}), null)
  open("one")
  const { context } = createContext(client, () => {})
  assert.equal(context.cwd, "/work/p")
  assert.equal(context.threadId, "one")
  assert.equal(context.projectId, "project")
  assert.ok(Object.isFrozen(context) && Object.isFrozen(context.permissions))
})

test("changing thread ends the old context, its streams and its late requests", async t => {
  const { client, socket, open } = await setup(t)
  open("one")
  const events = []
  const workbench = new Workbench({
    client, notice() {}, element: () => ({}), remove: () => events.push("removed"), failed() {},
  })
  let context
  workbench.panels = [{
    id: "a", label: "A", available: () => true,
    mount(_, value) {
      context = value
      value.subscribe("terminal.attach", {}, chunk => events.push(chunk), () => events.push("error"))
      return () => events.push("cleanup")
    },
  }]
  assert.ok(workbench.open("a"))
  const stream = socket.last("terminal.attach")
  socket.chunk(stream, "first", "second")
  client.select("two")
  assert.equal(context.current(), false)
  await assert.rejects(context.request("projects.readFile", {}), /thread changed/)
  assert.equal(socket.last("projects.readFile"), undefined)
  socket.chunk(stream, "late")
  assert.equal(workbench.sync(), false)
  assert.deepEqual(events, ["first", "second", "cleanup", "removed"])
  assert.ok(socket.sent.some(frame => frame._tag === "Interrupt" && frame.requestId === stream.id))
})

test("putting the drawer away keeps the tool mounted and one failing tool stays contained", async t => {
  const { client, open } = await setup(t)
  open("one")
  let mounts = 0
  const failed = []
  const workbench = new Workbench({
    client, notice() {}, element: () => ({}), remove() {}, failed: node => failed.push(node),
  })
  workbench.panels = [
    { id: "a", available: () => true, mount: () => void mounts++ },
    { id: "broken", available: () => true, mount() { throw new Error("synthetic") } },
    { id: "hidden", available: () => false, mount: () => assert.fail() },
    { id: "throws", available() { throw new Error("synthetic") } },
  ]
  t.mock.method(console, "error", () => {})
  assert.deepEqual(workbench.available().map(panel => panel.id), ["a", "broken"])
  assert.equal(workbench.open("hidden"), false)
  workbench.open("a")
  workbench.hide()
  assert.equal(workbench.sync(), true)
  workbench.open("a")
  assert.equal(mounts, 1)
  workbench.open("broken")
  assert.equal(failed.length, 1)
})

test("a lost connection rejects a pending request as uncertain and never sends it again", async t => {
  const { client, socket, sockets, open } = await setup(t)
  open("one")
  const { context } = createContext(client, () => {})
  const pending = context.request("projects.writeFile", { cwd: context.cwd })
  const key = contextKey(client)
  socket.onclose()
  await assert.rejects(pending, error => error.uncertain === true)
  assert.equal(context.current(), false)
  assert.notEqual(contextKey(client), key)
  assert.equal(sockets.length, 1)
  assert.equal(socket.sent.filter(frame => frame.tag === "projects.writeFile").length, 1)
})

test("a host refusal keeps its own fields and is not uncertain", async t => {
  const { client, socket, open } = await setup(t)
  open("one")
  const pending = client.call("orbit.git.stage", {})
  socket.fail(socket.last("orbit.git.stage"), { _tag: "GitCommandError", detail: "Git is busy.", orbitFailure: "busy" })
  await assert.rejects(pending, error => error.message === "Git is busy." &&
    error._tag === "GitCommandError" && error.orbitFailure === "busy" &&
    error.data.orbitFailure === "busy" && error.uncertain === false)
})

test("sign out names the session on screen and clears it only when the host confirms", async t => {
  const { client, posts, open } = await setup(t)
  open("one")
  client.edit("private draft")
  assert.equal(await client.signOut(), true)
  assert.deepEqual(JSON.parse(posts[0].body), { sessionId: "session" })
  assert.equal(posts[0].method, "POST")
  assert.equal(posts[0].credentials, "same-origin")
  assert.equal(client.phase, "pair")
  assert.equal(client.session, undefined)
  assert.equal(client.draft, "")
})

test("an unconfirmed sign out is not reported as signed out", async t => {
  const { client } = await setup(t, { logout: () => new Response("", { status: 500 }) })
  assert.equal(await client.signOut(), false)
  assert.notEqual(client.phase, "pair")
})

test("only complete checkpoints are reviewable and each selection asks for its own range", () => {
  const cp = (appRunOrdinal, status = "ready", more) => ({ appRunOrdinal, status, ...more })
  assert.deepEqual(reviewableTurns([cp(null), cp(2), cp(1), cp(3), cp(3, "missing"),
    cp(4, "ready", { conversationOnly: true })]), [1, 2])
  assert.deepEqual(diffRequest("t", "2", true).payload,
    { threadId: "t", fromTurnCount: 1, toTurnCount: 2, ignoreWhitespace: true })
  assert.deepEqual(diffRequest("t", "all:2", false).payload,
    { threadId: "t", toTurnCount: 2, ignoreWhitespace: false })
  assert.equal(diffRequest("t", "", true), null)
})

test("a diff for another selection is refused and repository files keep their folder", () => {
  const range = { threadId: "t", fromTurnCount: 0, toTurnCount: 1 }
  const patch = "diff --git a/x b/x\n+one\ndiff --git a/y z b/y z\n-two\n"
  assert.deepEqual(splitDiff(patch).map(file => file.name), ["x", "y z"])
  assert.deepEqual(readDiff({ ...range, diff: "", repositories: [{ relativePath: "lib", diff: patch }] }, range)
    .map(file => file.name), ["lib/x", "lib/y z"])
  assert.throws(() => readDiff({ ...range, toTurnCount: 2, diff: "" }, range), /different selection/)
  assert.equal(changes.available({ features: [] }), false)
  assert.equal(changes.available({ features: ["saved-changes-v1"] }), true)
})

test("message search drops stale answers and matches outside the shared threads", async t => {
  const { client, socket } = await setup(t)
  // Mocked timers would strand the connection's real ones, so wait out a zero delay.
  const search = messageSearch(client, () => {}, 0)
  const sent = () => new Promise(resolve => setTimeout(resolve, 5))
  search.set("first")
  await sent()
  const stale = socket.last("orchestration.searchThreads")
  search.set("second")
  await sent()
  const current = socket.last("orchestration.searchThreads")
  const hit = { threadId: "one", projectId: "project", messageId: "m", source: "assistant", snippet: "found" }
  socket.success(current, { matches: [hit, { ...hit, threadId: "gone" }, { ...hit, projectId: "other" }] })
  socket.success(stale, { matches: [{ ...hit, snippet: "old" }] })
  await new Promise(setImmediate)
  assert.deepEqual(search.state.matches, [hit])
  assert.deepEqual(matches({}, client.shell), [])
})

test("offer only supported thread changes and send one command for a change", async t => {
  assert.deepEqual(managementActions(row("one"), {}), [])
  assert.deepEqual(managementActions({ ...row("one"), pinnedAt: "x", snoozedUntil: "y" },
    { threadPinning: true, threadSnooze: true }).map(action => action.body.type), ["thread.unpin", "thread.unsnooze"])
  assert.ok(titleProblem(" ") && titleProblem("a\nb"))
  assert.equal(titleProblem("A name"), "")
  const { client, socket } = await setup(t)
  const pending = changeThread(client, "one", { type: "thread.pin" })
  const sent = socket.last("orchestration.dispatchCommand")
  assert.equal(sent.payload.type, "thread.pin")
  assert.equal(sent.payload.threadId, "one")
  assert.ok(sent.payload.commandId)
  socket.success(sent, { sequence: 5 })
  await pending
  await assert.rejects(changeThread(client, "missing", { type: "thread.pin" }), /no longer/)
})

test("a panel that fails to load leaves the others", async () => {
  const good = { id: "terminal", available: () => true, mount() {} }
  const panels = await loadPanels(async id => {
    if (id === "terminal") return { panel: good }
    throw new Error("missing")
  })
  assert.deepEqual(panels, [good])
})
