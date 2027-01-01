import test from "node:test"
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { Repository, encodeText, failure, panel, revision, shown, textForm } from "../assets/repository.mjs"

const ALL = ["filesystem:read", "filesystem:write", "source-control:write"]
// What the shared web client rejects with.
const rejected = (data, uncertain = false) => Object.assign(new Error("Globe declined this request."), { data, uncertain })
const status = (staged = [], unstaged = ["a.txt"], extra = {}) => ({
  isRepo: true, refName: "work", headSha: "abc",
  workingTree: { rootPath: "/w", filesDigest: "v1", fileCount: new Set([...staged, ...unstaged]).size,
    files: [...new Set([...staged, ...unstaged])].map(path => ({ path, insertions: 1, deletions: 0 })) },
  orbitIndex: { revision: "v1", staged, unstaged }, ...extra,
})
const preview = (extra = {}) => ({
  cwd: "/w", branch: "work", headSha: "abc", revision: "v1", staged: ["a.txt"], unstaged: [],
  stagedPatch: "diff --git a/a.txt b/a.txt\n+new\n", ...extra,
})

function rig({ permissions = ALL, replies = {} } = {}) {
  const sent = [], notices = [], shell = []
  const state = { current: true, unsubscribed: 0 }
  const context = {
    sessionId: "s", projectId: "p", threadId: "t", cwd: "/w", permissions,
    current: () => state.current, notice: text => notices.push(text),
    async request(tag, payload) {
      sent.push([tag, payload])
      const reply = replies[tag]
      const value = typeof reply === "function" ? await reply(payload) : reply
      if (value instanceof Error) throw value
      return value
    },
    subscribe(_tag, _payload, chunk) {
      shell.push(chunk)
      return () => state.unsubscribed++
    },
  }
  const tags = () => sent.map(([tag]) => tag)
  return { context, sent, tags, notices, shell, state, replies }
}

const opened = (contents, extra) => ({
  relativePath: "a.txt", contents, byteLength: Buffer.byteLength(contents), truncated: false, readOnly: false,
  ...extra,
})

test("the revision matches the host's UTF-16 length and SHA-256", async () => {
  const text = "héllo 🦀\r\n"
  assert.equal(await revision(text), `${text.length}:${createHash("sha256").update(text).digest("hex")}`)
})

test("line endings and byte order marks survive an edit, and unsafe text is read-only", () => {
  const crlf = textForm(opened("\ufeffone\r\ntwo\r\n"))
  assert.equal(crlf.text, "one\ntwo\n")
  assert.equal(encodeText(crlf, "one\nthree\n"), "\ufeffone\r\nthree\r\n")
  const onServer = textForm(opened("one\n", { byteLength: 7 }))
  assert.equal(encodeText(onServer, "two\n"), "two\n")
  for (const file of [opened("a\nb\r\n"), opened("a\0"), opened("a", { truncated: true }),
    opened("a", { readOnly: true }), opened("a", { byteLength: 9 })]) {
    assert.equal(textForm(file), null)
  }
  assert.equal(shown("a\u202eb"), "a\\u202eb")
})

test("a save needs a confirmation, sends the read revision once and keeps text on a conflict", async () => {
  const r = rig({ replies: {
    "projects.readFile": opened("old\n"),
    "projects.writeFile": rejected({ _tag: "ProjectWriteFileError", failure: "changed_on_disk" }),
  } })
  const model = new Repository(r.context)
  await model.open("a.txt")
  model.edit("mine\n")
  const asked = model.save()
  assert.deepEqual(r.tags(), ["projects.readFile"])
  await model.confirm(asked)
  await model.confirm(asked)
  assert.equal(r.tags().filter(tag => tag === "projects.writeFile").length, 1)
  assert.deepEqual(r.sent[1][1], { cwd: "/w", relativePath: "a.txt", contents: "mine\n",
    ifRevisions: [await revision("old\n")] })
  assert.equal(model.file.draft, "mine\n")
  assert.equal(model.file.stale, true)
  assert.equal(model.save(), undefined)
})

test("a successful save becomes the base of the next one", async () => {
  const r = rig({ replies: { "projects.readFile": opened("old"), "projects.writeFile": { relativePath: "a.txt" } } })
  const model = new Repository(r.context)
  await model.open("a.txt")
  for (const text of ["one", "two"]) {
    model.edit(text)
    await model.confirm(model.save())
  }
  assert.deepEqual(r.sent.at(-1)[1].ifRevisions, [await revision("one")])
  assert.equal(model.dirty, false)
})

test("a replaced question, an edit or a stale context sends nothing", async () => {
  const r = rig({ replies: { "projects.readFile": opened("old"), "projects.writeFile": { relativePath: "a.txt" } } })
  const model = new Repository(r.context)
  await model.open("a.txt")
  model.edit("one")
  const first = model.save()
  model.edit("two")
  await model.confirm(first)
  const second = model.save()
  r.state.current = false
  await model.confirm(second)
  assert.deepEqual(r.tags(), ["projects.readFile"])
})

test("unsaved text is not dropped without asking, and closing unsubscribes", async () => {
  const r = rig({ replies: { "projects.readFile": ({ relativePath }) => ({ ...opened("x"), relativePath }) } })
  const model = new Repository(r.context)
  model.start()
  await model.open("a.txt")
  model.edit("changed")
  const asked = model.open("b.txt")
  assert.equal(model.file.path, "a.txt")
  await model.confirm(asked)
  assert.equal(model.file.path, "b.txt")
  model.close()
  assert.equal(r.state.unsubscribed, 1)
})

test("a late file answer does not replace a newer one", async () => {
  const waiting = []
  const r = rig({ replies: { "projects.readFile": ({ relativePath }) =>
    new Promise(resolve => waiting.push(() => resolve({ ...opened(relativePath), relativePath }))) } })
  const model = new Repository(r.context)
  const a = model.open("a.txt"), b = model.open("b.txt")
  waiting[1]()
  await b
  waiting[0]()
  await a
  assert.equal(model.file.path, "b.txt")
})

test("staging is confirmed and bound to the reviewed revision and branch", async () => {
  const r = rig({ replies: { "vcs.refreshStatus": status(), "orbit.git.stage": { applied: true } } })
  const model = new Repository(r.context)
  await model.refresh()
  assert.deepEqual(r.sent[0][1], { cwd: "/w" })
  model.toggle("unstaged", "a.txt")
  await model.confirm(model.move("unstaged"))
  const [, body] = r.sent[1]
  assert.equal(r.tags()[1], "orbit.git.stage")
  assert.deepEqual({ ...body, actionId: 0 }, { cwd: "/w", projectId: "p", threadId: "t", filePaths: ["a.txt"],
    revision: "v1", expectedBranch: "work", actionId: 0 })
  assert.deepEqual(r.tags().slice(2), ["vcs.refreshStatus"])
  assert.equal(model.message, "Staged 1 file.")
})

test("a commit needs the staged diff, and an uncertain result is never repeated", async () => {
  const r = rig({ replies: {
    "vcs.refreshStatus": status(["a.txt"], []),
    "orbit.git.preview": preview(),
    "orbit.git.commitStaged": new Error("Connection lost"),
  } })
  const model = new Repository(r.context)
  await model.refresh()
  model.write("Add a line")
  assert.equal(model.commit(), undefined)
  await model.review()
  await model.confirm(model.commit())
  assert.equal(r.tags().filter(tag => tag === "orbit.git.commitStaged").length, 1)
  assert.match(model.message, /may have completed/)
  assert.equal(model.preview, null)
  assert.equal(model.commitMessage, "Add a line")
})

test("a commit reports the new revision", async () => {
  const r = rig({ replies: {
    "vcs.refreshStatus": status(["a.txt"], []), "orbit.git.preview": preview(),
    "orbit.git.commitStaged": { status: "created", commitSha: "0123456789abcdef", subject: "x" },
  } })
  const model = new Repository(r.context)
  await model.refresh()
  await model.review()
  model.write("x")
  await model.confirm(model.commit())
  assert.deepEqual(r.notices, ["Committed 01234567."])
})

test("a diff for another state of the checkout is refused", async () => {
  for (const change of [{ revision: "v2" }, { branch: "other" }, { cwd: "/x" }, { staged: ["b"] }]) {
    const r = rig({ replies: { "vcs.refreshStatus": status(["a.txt"], []), "orbit.git.preview": preview(change) } })
    const model = new Repository(r.context)
    await model.refresh()
    await model.review()
    assert.equal(model.preview, null)
  }
})

test("grants, read-only status and incomplete lists remove every change", async () => {
  assert.equal(panel.available(rig({ permissions: ["orchestration:read"] }).context), false)
  const reader = rig({ permissions: ["filesystem:read"], replies: {
    "projects.readFile": opened("x"), "vcs.refreshStatus": status() } })
  const model = new Repository(reader.context)
  await model.open("a.txt")
  assert.equal(model.file.form, null)
  await model.refresh()
  assert.equal(model.writable, false)
  for (const extra of [{ orbitReadOnly: true }, { orbitIndex: undefined }]) {
    const r = rig({ replies: { "vcs.refreshStatus": status([], ["a.txt"], extra) } })
    const other = new Repository(r.context)
    await other.refresh()
    assert.equal(other.writable, false)
  }
})

test("shared repositories carry their identity and vanish when approval is withdrawn", async () => {
  const folder = { name: "Lib", path: "/lib", orbitRepositoryId: "repo", orbitGitWrite: true }
  const r = rig({ replies: { "projects.searchEntries": { entries: [] }, "vcs.refreshStatus": ({ cwd }) =>
    status([], ["a.txt"], cwd === "/lib" ? { orbitRepositoryId: "repo", workingTree: {
      ...status().workingTree, rootPath: "/lib" } } : {}) } })
  const model = new Repository(r.context)
  model.start()
  const snapshot = folders => ({ kind: "snapshot", snapshot: {
    projects: [{ id: "p", workspaceRoot: "/w", trackedFolders: folders }] } })
  r.shell[0](snapshot([folder]))
  model.choose("/lib")
  await new Promise(setImmediate)
  assert.deepEqual(r.sent.at(-1)[1], { cwd: "/lib", projectId: "p", threadId: "t", orbitRepositoryId: "repo" })
  assert.equal(model.writable, true)
  r.shell[0](snapshot([]))
  assert.equal(model.target.cwd, "/w")
  assert.equal(model.status, null)
  r.shell[0]({ kind: "snapshot", snapshot: { projects: [
    { id: "p", workspaceRoot: "/elsewhere", trackedFolders: [folder] }] } })
  assert.equal(model.targets.length, 1)
})

test("only a clear refusal proves that nothing changed", () => {
  assert.equal(failure(rejected({ detail: "Stale." })).uncertain, false)
  assert.equal(failure(rejected({ detail: "Stale." })).text, "Stale.")
  assert.equal(failure(rejected({ orbitFailure: "unknown" })).uncertain, true)
  assert.equal(failure(rejected(undefined, true)).uncertain, true)
  assert.equal(failure(new Error("socket closed")).uncertain, true)
})

class Node {
  constructor(tag, document) {
    Object.assign(this, { tag, ownerDocument: document, children: [], listeners: {}, attributes: {},
      value: "", text: "" })
  }
  set textContent(text) { this.text = text; this.children = [] }
  get textContent() { return this.text + this.children.map(child => child.textContent).join("") }
  append(...children) { this.children.push(...children) }
  replaceChildren(...children) { this.children = children }
  setAttribute(name, value) { this.attributes[name] = value }
  addEventListener(name, listener) { this.listeners[name] = listener }
  focus() { this.ownerDocument.activeElement = this }
  remove() { this.removed = true }
  *walk() { yield this; for (const child of this.children) yield* child.walk() }
}

test("the panel draws hostile names as text and cleans up", async () => {
  const document = { createElement: tag => new Node(tag, document) }
  const element = new Node("div", document)
  const r = rig({ replies: { "projects.searchEntries": {
    entries: [{ kind: "file", path: "<img src=x>\u202e.txt" }, { kind: "file", path: "../secret" }] } } })
  const cleanup = panel.mount(element, r.context)
  await new Promise(setImmediate)
  const all = [...element.walk()]
  const rows = all.filter(node => node.className === "repository-file")
  assert.deepEqual(rows.map(node => node.textContent), ["<img src=x>\\u202e.txt"])
  assert.equal(all.some(node => node.tag === "img"), false)
  cleanup()
  assert.equal(element.children[0].removed, true)
  assert.equal(r.state.unsubscribed, 1)
})
