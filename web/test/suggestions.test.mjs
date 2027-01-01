import test from "node:test"
import assert from "node:assert/strict"
import { Companion } from "../assets/client.mjs"
import { browserSession } from "../assets/session.mjs"
import { readProposals, suggestionProblem, Suggestions } from "../assets/suggestions.mjs"

const modelSelection = { instanceId: "codex", model: "default" }
const project = { id: "project", title: "A project", defaultModelSelection: modelSelection }
const shared = {
  id: "shared", projectId: project.id, title: "Shared", modelSelection, runtimeMode: "approval-required",
  interactionMode: "default", activeRunId: null, latestRunId: "run-1", status: "completed",
}
const other = { ...shared, id: "other", title: "Other" }
const receipt = (proposalId, state = "pending", text = "Run the Linux tests.") => ({
  proposalId, text, state, createdAt: "2027-01-01T10:31:02.115Z", decidedAt: null,
  reason: state === "failed" ? "stale" : null,
})
const grant = (proposals = [], active = true) => ({
  threadId: shared.id, expiresAt: "2027-01-01T10:45:00.000Z", active,
  limits: { pending: 2, textBytes: 64 }, proposals,
})

class Socket {
  sent = []
  readyState = 1
  send(raw) { this.sent.push(JSON.parse(raw)) }
  close() { this.readyState = 3 }
  emit(value) { this.onmessage({ data: JSON.stringify(value) }) }
  last(tag) { return this.sent.findLast(frame => frame.tag === tag) }
  all(tag) { return this.sent.filter(frame => frame.tag === tag) }
  chunk(tag, ...values) { this.emit({ _tag: "Chunk", requestId: this.last(tag).id, values }) }
  success(tag, value) { this.emit({ _tag: "Exit", requestId: this.last(tag).id, exit: { _tag: "Success", value } }) }
  fail(tag, error) {
    this.emit({ _tag: "Exit", requestId: this.last(tag).id, exit: { _tag: "Failure", cause: [{ _tag: "Fail", error }] } })
  }
}

const settle = () => new Promise(resolve => setImmediate(resolve))

async function setup(t, features = "guest-v1,guest-proposals-v1") {
  const session = {
    sessionMethod: "browser-session-cookie", sessionId: "guest", authenticated: true, guest: true,
    permissions: ["orchestration:read"], expiresAt: new Date(Date.now() + 900000).toISOString(),
  }
  let socket
  let suggestions
  const client = new Companion({
    origin: "http://127.0.0.1:42789", changed: () => suggestions?.sync(),
    fetch: async () => new Response(JSON.stringify(session), {
      headers: { "content-type": "application/json", "x-orbit-features": features },
    }),
    openSocket: () => (socket = new Socket()),
  })
  suggestions = new Suggestions(client, () => {})
  t.after(() => client.close())
  await client.connect()
  socket.onopen()
  socket.chunk("orchestration.subscribeShell", {
    kind: "snapshot", snapshot: {
      schemaVersion: 2, eventLogId: "log", projects: [project], threads: [shared, other], snapshotSequence: 1,
    },
  }, { kind: "synchronized", eventLogId: "log" })
  return { client, socket, suggestions }
}

test("only a guest from a suggestion link gets the suggestion grant", async () => {
  const session = {
    sessionMethod: "browser-session-cookie", sessionId: "s", authenticated: true,
    permissions: ["orchestration:read", "orchestration:operate"], expiresAt: new Date(Date.now() + 60000).toISOString(),
  }
  const read = features => browserSession(async () => new Response(JSON.stringify(session),
    { headers: { "x-orbit-features": features } }))
  assert.equal((await read("guest-proposals-v1")).proposals, false, "an operator is not a guest")
  assert.equal((await read("guest-v1")).proposals, false)
  const guest = await read("guest-v1, guest-proposals-v1")
  assert.deepEqual([guest.proposals, guest.operate], [true, false])
})

test("a plain guest link opens no suggestion stream and can't propose", async t => {
  const { socket, suggestions, client } = await setup(t, "guest-v1")
  client.select(shared.id)
  suggestions.edit("Please")
  assert.equal(suggestions.propose(), false)
  assert.equal(socket.sent.some(frame => frame.tag?.startsWith("orbit.guest.")), false)
})

test("check suggestion text against the host's limits before it leaves the page", () => {
  assert.equal(suggestionProblem("   "), "Write a suggestion first.")
  assert.equal(suggestionProblem("  /review"), "Slash commands can’t be suggested.")
  assert.equal(suggestionProblem("bell\u0007"), "Remove control characters before sending.")
  assert.equal(suggestionProblem("tab\tand\r\nlines"), "")
  assert.equal(suggestionProblem("é".repeat(33), { textBytes: 64 }), "Shorten the suggestion to send it.")
  assert.equal(readProposals({ ...grant(), proposals: [receipt("a"), receipt("a")] }), null)
  assert.equal(readProposals({ ...grant(), proposals: [receipt("bad id!")] }), null)
  assert.equal(readProposals({ ...grant(), proposals: [{ ...receipt("a"), state: "approved" }] }), null)
})

test("propose once on the granted thread with a stable ID, and respect the pending limit", async t => {
  const { client, socket, suggestions } = await setup(t)
  const stream = socket.last("orbit.guest.proposals")
  assert.deepEqual(stream.payload, {})
  socket.chunk("orbit.guest.proposals", grant())
  client.select(other.id)
  suggestions.edit("  Run the Linux tests.")
  assert.equal(suggestions.propose(), false, "only the granted thread takes suggestions")
  client.select(shared.id)
  assert.equal(suggestions.propose(), true)
  assert.equal(suggestions.propose(), false, "one at a time")
  const sent = socket.last("orbit.guest.propose").payload
  assert.match(sent.proposalId, /^[A-Za-z0-9_-]{1,64}$/)
  assert.deepEqual([sent.threadId, sent.text], [shared.id, "Run the Linux tests."])
  socket.success("orbit.guest.propose", { proposal: receipt(sent.proposalId) })
  await settle()
  assert.deepEqual([suggestions.pending, suggestions.draft], [undefined, ""])
  socket.chunk("orbit.guest.proposals", grant([receipt("one"), receipt("two")]))
  suggestions.edit("A third")
  assert.equal(suggestions.propose(), false, "the host allows two pending here")
  assert.equal(socket.all("orbit.guest.propose").length, 1)
})

test("an uncertain proposal is retried only with the same ID and text, or settled by the receipts", async t => {
  const { client, socket, suggestions } = await setup(t)
  socket.chunk("orbit.guest.proposals", grant())
  client.select(shared.id)
  suggestions.edit("Run the Linux tests.")
  suggestions.propose()
  const first = socket.last("orbit.guest.propose").payload
  socket.fail("orbit.guest.propose", { _tag: "OrbitGuestProposalError", reason: "unknown", message: "Try later." })
  await settle()
  assert.equal(suggestions.pending.state, "uncertain")
  suggestions.edit("Something else")
  assert.equal(suggestions.draft, "Run the Linux tests.", "the text can't change under an uncertain ID")
  assert.equal(suggestions.propose(), false)
  assert.equal(suggestions.retry(), true)
  assert.deepEqual(socket.last("orbit.guest.propose").payload, first)
  socket.fail("orbit.guest.propose", { _tag: "OrbitGuestProposalError", reason: "unknown", message: "Try later." })
  await settle()
  socket.chunk("orbit.guest.proposals", grant([receipt(first.proposalId)]))
  assert.equal(suggestions.pending, undefined, "the receipt shows it arrived")
  assert.equal(socket.all("orbit.guest.propose").length, 2)
})

test("a refused proposal keeps the draft and is never resent by itself", async t => {
  const { client, socket, suggestions } = await setup(t)
  socket.chunk("orbit.guest.proposals", grant())
  client.select(shared.id)
  suggestions.edit("Run the Linux tests.")
  suggestions.propose()
  socket.fail("orbit.guest.propose", { _tag: "OrbitGuestProposalError", reason: "stale", message: "The thread changed." })
  await settle()
  assert.deepEqual([suggestions.pending, suggestions.failure, suggestions.draft],
    [undefined, "The thread changed.", "Run the Linux tests."])
  assert.equal(suggestions.retry(), false)
  assert.equal(socket.all("orbit.guest.propose").length, 1)
})

test("withdraw only a pending suggestion, and close everything when the grant ends", async t => {
  const { client, socket, suggestions } = await setup(t)
  socket.chunk("orbit.guest.proposals", grant([receipt("sent", "sent"), receipt("wait")]))
  client.select(shared.id)
  assert.equal(suggestions.withdraw("sent"), false)
  assert.equal(suggestions.withdraw("missing"), false)
  assert.equal(suggestions.withdraw("wait"), true)
  assert.deepEqual(socket.last("orbit.guest.withdraw").payload, { proposalId: "wait" })
  socket.success("orbit.guest.withdraw", { proposal: receipt("wait", "withdrawn") })
  await settle()
  assert.equal(suggestions.state.proposals[1].state, "withdrawn")
  socket.chunk("orbit.guest.proposals", { ...grant([receipt("sent", "sent")]), threadId: "elsewhere" })
  assert.equal(suggestions.state.proposals.length, 2, "a snapshot for another thread is ignored")
  socket.chunk("orbit.guest.proposals", grant([receipt("late", "expired")], false))
  suggestions.edit("After the end")
  assert.deepEqual([suggestions.open, suggestions.propose()], [false, false])
})
