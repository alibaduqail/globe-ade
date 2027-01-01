// Files and Git for the open thread. The host owns every check. This panel only
// offers what the latest answer allows, and it never sends a change twice.

const MAX_FILE = 512 * 1024
const MAX_PATCH = 2 * 1024 * 1024
const MAX_ROWS = 512
const PAGE = 1000
const BOM = "\ufeff"

const bytes = text => new TextEncoder().encode(text)
const has = (context, grant) => context.permissions.includes(grant)
const strings = list => Array.isArray(list) && list.every(item => typeof item === "string")

function check(ok) {
  if (!ok) throw new Error("Globe sent an unexpected answer. Refresh and try again.")
}

function safePath(path) {
  return typeof path === "string" && path.length > 0 && path.length <= 4096 &&
    !/[\u0000-\u001f\u007f\\]/.test(path) && path[1] !== ":" &&
    path.split("/").every(part => part && part !== "." && part !== ".." && part.toLowerCase() !== ".git")
}

const stageable = path => safePath(path) && !path.startsWith(":") && !/[*?[]/.test(path)

// Direction overrides and invisible marks can make a name or a line of code
// read as something else.
export const shown = text => text.replace(/[\u200b-\u200f\u202a-\u202e\u2060-\u2069\ufeff]/g,
  mark => `\\u${mark.charCodeAt(0).toString(16).padStart(4, "0")}`)

export async function revision(text) {
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes(text)))
  return `${text.length}:${Array.from(digest, byte => byte.toString(16).padStart(2, "0")).join("")}`
}

// How the text must be written back. Null if it can't be edited safely.
export function textForm(file) {
  const { contents, byteLength } = file
  if (file.truncated || file.readOnly !== false) return null
  const extra = byteLength - bytes(contents).length
  const inText = extra === 0 && contents.startsWith(BOM)
  if ((extra !== 0 && (extra !== 3 || contents.startsWith(BOM))) || contents.startsWith(BOM + BOM)) return null
  if (byteLength > MAX_FILE || /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/.test(contents)) return null
  const crlf = contents.includes("\r")
  if (crlf && /[\r\n]/.test(contents.replaceAll("\r\n", ""))) return null
  const plain = inText ? contents.slice(1) : contents
  return { bom: inText, extra, crlf, text: crlf ? plain.replaceAll("\r\n", "\n") : plain }
}

export function encodeText(form, text) {
  const contents = (form.bom ? BOM : "") + (form.crlf ? text.replaceAll("\n", "\r\n") : text)
  if (text.includes("\r") || text.startsWith(BOM) || bytes(contents).length + form.extra > MAX_FILE) return null
  return /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/.test(contents) ? null : contents
}

export function readStatus(value, target) {
  check(value && typeof value.isRepo === "boolean")
  check((value.orbitRepositoryId ?? null) === target.repository)
  const tree = value.workingTree
  check(tree && Array.isArray(tree.files) && tree.files.every(file => file && safePath(file.path)))
  const paths = new Set(tree.files.map(file => file.path))
  check(paths.size === tree.files.length)
  const complete = tree.filesOmitted !== true && (tree.fileCount ?? paths.size) === paths.size &&
    (tree.rootPath ?? target.cwd) === target.cwd
  let index = null
  if (value.orbitIndex) {
    const { revision, staged, unstaged } = value.orbitIndex
    check(typeof revision === "string" && revision && revision === tree.filesDigest)
    check(strings(staged) && strings(unstaged))
    const covered = new Set([...staged, ...unstaged])
    check(covered.size === paths.size && [...paths].every(path => covered.has(path)))
    index = { revision, staged: [...staged], unstaged: [...unstaged] }
  }
  const branch = typeof value.refName === "string" && value.refName ? value.refName : null
  return {
    repo: value.isRepo, branch, head: value.headSha ?? null, files: tree.files, complete, index,
    writable: Boolean(value.isRepo && branch && complete && index && value.orbitReadOnly !== true),
  }
}

const same = (a, b) => a.length === b.length && a.every(item => b.includes(item))

export function readPreview(value, status, target) {
  check(value && value.cwd === target.cwd && (value.orbitRepositoryId ?? null) === target.repository)
  const moved = value.branch !== status.branch || (value.headSha ?? null) !== status.head ||
    value.revision !== status.index.revision || !strings(value.staged) || !strings(value.unstaged) ||
    !same(value.staged, status.index.staged) || !same(value.unstaged, status.index.unstaged)
  if (moved) throw new Error("The checkout changed during the review. Refresh and review again.")
  const patch = value.stagedPatch
  check(typeof patch === "string" && patch.length <= MAX_PATCH && !patch.includes("\0") &&
    (patch === "") === (status.index.staged.length === 0))
  const working = value.workingPatch
  check(working == null || (typeof working === "string" && working.length <= MAX_PATCH && !working.includes("\0")))
  const lines = patch ? ["Staged for commit", ...patch.replace(/\n$/, "").split("\n")] : []
  if (status.index.unstaged.length && working !== undefined) {
    lines.push("Unstaged · tracked files only", ...(working ? working.replace(/\n$/, "").split("\n")
      : [working === null ? "Working diff unavailable." : "No tracked changes."]))
  }
  if (!lines.length) lines.push("No patch to display.")
  return { patch, lines }
}

// A rejected request carries the host's error as `data`. Anything that isn't a
// clear refusal may have gone through.
export function failure(error) {
  const data = error?.data ?? {}
  return {
    text: data.detail || error?.message || "Globe couldn't complete the request.",
    uncertain: error?.uncertain !== false || data.orbitFailure === "unknown",
    changed: data.failure === "changed_on_disk",
  }
}

export class Repository {
  #context
  #changed
  #asked = { search: 0, file: 0, status: 0, preview: 0 }
  #stopShell
  #closed = false

  constructor(context, changed = () => {}) {
    this.#context = context
    this.#changed = changed
    this.canRead = has(context, "filesystem:read")
    this.canSave = this.canRead && has(context, "filesystem:write")
    this.canGit = has(context, "source-control:write")
    this.view = this.canRead ? "files" : "git"
    this.query = ""
    this.list = this.file = this.status = this.preview = this.pending = null
    this.chosen = new Set()
    this.commitMessage = ""
    this.message = ""
    this.busy = false
    this.loading = new Set()
    this.main = { cwd: context.cwd, repository: null, name: "Thread checkout" }
    this.target = this.main
    this.targets = [this.main]
  }

  start() {
    // Shared repositories are approved per project and can be withdrawn at any
    // time, so follow the shell instead of keeping the first answer.
    this.#stopShell = this.#context.subscribe("orchestration.subscribeShell", { requestCompletionMarker: true },
      value => this.#shell(value), () => this.#approvals([]))
    if (this.canRead) this.search("")
    else this.refresh()
  }

  close() {
    if (this.#closed) return
    this.#closed = true
    this.pending = null
    this.#stopShell?.()
  }

  get live() { return !this.#closed && this.#context.current() }
  get dirty() { return Boolean(this.file?.form && this.file.draft !== this.file.form.text) }

  #draw() {
    if (!this.#closed) this.#changed()
  }

  #say(text) {
    this.message = text
    this.#draw()
  }

  #shell(value) {
    const project = value?.kind === "project.updated" ? value.project
      : value?.snapshot?.projects?.find(item => item.id === this.#context.projectId)
    if (!project || project.id !== this.#context.projectId) return
    // Isolated worktrees never borrow the project's shared repositories.
    const folders = project.workspaceRoot === this.#context.cwd && Array.isArray(project.trackedFolders)
      ? project.trackedFolders : []
    this.#approvals(folders.slice(0, 128).filter(folder => typeof folder?.orbitRepositoryId === "string" &&
      typeof folder.path === "string" && folder.path.startsWith("/") && typeof folder.name === "string")
      .map(folder => ({ cwd: folder.path, repository: folder.orbitRepositoryId, name: folder.name,
        write: folder.orbitGitWrite === true })))
  }

  #approvals(repositories) {
    this.targets = [this.main, ...repositories]
    const now = this.targets.find(item => item.repository === this.target.repository && item.cwd === this.target.cwd)
    if (!now || now.write !== this.target.write) {
      this.#switch(now ?? this.main)
      this.message = "Access to that repository changed. Refresh before you continue."
    } else {
      this.target = now
    }
    this.#draw()
  }

  #switch(target) {
    this.target = target
    this.#asked.status++
    this.#asked.preview++
    this.loading.delete("status")
    this.loading.delete("preview")
    this.status = this.preview = this.pending = null
    this.chosen.clear()
  }

  choose(cwd) {
    const target = this.targets.find(item => item.cwd === cwd)
    if (!target || target === this.target || this.busy) return
    this.#switch(target)
    this.refresh()
  }

  show(view) {
    if (view === "files" && !this.canRead) return
    this.view = view
    this.pending = null
    this.#draw()
    if (view === "git" && !this.status) this.refresh()
  }

  // Only the latest question of a kind is allowed to change the screen.
  async #read(kind, tag, payload, apply) {
    if (!this.live) return
    const mine = ++this.#asked[kind]
    const latest = () => this.live && mine === this.#asked[kind]
    this.loading.add(kind)
    this.#draw()
    try {
      const value = await this.#context.request(tag, payload)
      if (latest()) await apply(value)
    } catch (error) {
      if (latest()) this.message = failure(error).text
    }
    if (latest()) {
      this.loading.delete(kind)
      this.#draw()
    }
  }

  search(query) {
    if (!this.canRead) return
    this.query = query.slice(0, 256)
    return this.#read("search", "projects.searchEntries",
      { cwd: this.#context.cwd, query: this.query.trim(), limit: 200, kind: "file" }, value => {
        check(value && Array.isArray(value.entries))
        const paths = value.entries.filter(entry => entry?.kind === "file" && safePath(entry.path))
          .slice(0, 200).map(entry => entry.path)
        this.list = { paths, truncated: value.truncated === true }
        this.message = ""
      })
  }

  open(path) {
    if (!this.canRead || this.busy || !safePath(path)) return
    if (this.dirty) {
      return this.#ask(`Discard your unsaved edits to ${shown(this.file.path)}?`, "Discard edits", () => {
        this.file = null
        return this.open(path)
      })
    }
    this.pending = null
    this.file = null
    return this.#read("file", "projects.readFile", { cwd: this.#context.cwd, relativePath: path }, value => {
      check(value?.relativePath === path && typeof value.contents === "string" &&
        Number.isSafeInteger(value.byteLength) && value.contents.length <= MAX_FILE)
      const form = this.canSave ? textForm(value) : null
      this.file = { path, contents: value.contents, truncated: value.truncated === true, form,
        draft: form ? form.text : value.contents, stale: false }
      this.message = ""
    })
  }

  edit(text) {
    if (!this.file?.form || this.busy) return
    this.file.draft = text
    this.pending = null
    this.#draw()
  }

  save() {
    const file = this.file
    if (!this.canSave || !this.dirty || file.stale || this.busy) return
    const contents = encodeText(file.form, file.draft)
    if (contents === null) return this.#say("This text is too large or has characters Globe can't save.")
    return this.#ask(`Save ${shown(file.path)} to the checkout?`, "Save file", () => this.#save(file, contents))
  }

  async #save(file, contents) {
    try {
      const expected = await revision(file.contents)
      if (!this.live || this.file !== file) return
      const value = await this.#context.request("projects.writeFile",
        { cwd: this.#context.cwd, relativePath: file.path, contents, ifRevisions: [expected] })
      check(value?.relativePath === file.path)
      if (!this.live) return
      file.contents = contents
      file.form = { ...file.form, text: file.draft }
      this.#switch(this.target)
      this.message = `Saved ${shown(file.path)}.`
    } catch (error) {
      if (!this.live) return
      const problem = failure(error)
      file.stale = problem.changed || problem.uncertain
      this.message = problem.uncertain
        ? "The save may have happened. Your text is still here. Reload the file and check it before saving again."
        : problem.changed ? "The file changed on the host. Your text is still here. Copy it, then reload." : problem.text
    }
  }

  reload() {
    const file = this.file
    if (!file || this.busy) return
    const again = () => {
      this.file = null
      return this.open(file.path)
    }
    return this.dirty ? this.#ask("Discard your edits and read the latest file?", "Discard and reload", again) : again()
  }

  refresh() {
    if (this.busy || !(this.canRead || this.canGit)) return
    const target = this.target
    // A new status replaces the host's record of the review.
    this.status = this.preview = this.pending = null
    this.chosen.clear()
    this.#asked.preview++
    this.loading.delete("preview")
    const payload = { cwd: target.cwd }
    if (target.repository) Object.assign(payload, this.#identity(), { orbitRepositoryId: target.repository })
    return this.#read("status", "vcs.refreshStatus", payload, value => {
      this.status = readStatus(value, target)
      this.message = ""
    })
  }

  get writable() {
    return Boolean(this.canGit && this.status?.writable && this.target.write !== false)
  }

  toggle(side, path) {
    const key = `${side}\0${path}`
    if (!this.writable || this.busy || !this.status.index[side]?.includes(path)) return
    if (!this.chosen.delete(key)) this.chosen.add(key)
    this.pending = null
    this.#draw()
  }

  picked(side) {
    return this.status?.index?.[side].filter(path => this.chosen.has(`${side}\0${path}`)) ?? []
  }

  #identity() {
    return { projectId: this.#context.projectId, threadId: this.#context.threadId }
  }

  #mutation(extra) {
    const body = { cwd: this.target.cwd, ...this.#identity(), ...extra,
      revision: this.status.index.revision, expectedBranch: this.status.branch, actionId: crypto.randomUUID() }
    if (this.target.repository) body.orbitRepositoryId = this.target.repository
    return body
  }

  // "unstaged" files get staged, and "staged" files get unstaged.
  move(side) {
    const paths = this.picked(side)
    if (!this.writable || this.busy || !paths.length) return
    if (paths.length > MAX_ROWS || !paths.every(stageable) ||
        paths.reduce((size, path) => size + bytes(path).length + 1, 0) > 96 * 1024) {
      return this.#say("Globe can't change these files together. Choose fewer, or use Git on the host.")
    }
    const verb = side === "unstaged" ? "Stage" : "Unstage"
    const count = `${paths.length} ${paths.length === 1 ? "file" : "files"}`
    const status = this.status
    return this.#ask(`${verb} ${count} on ${shown(status.branch)}?`, `${verb} ${count}`, async () => {
      if (this.status !== status) return
      await this.#git(`orbit.git.${verb.toLowerCase()}`, this.#mutation({ filePaths: paths }), value => {
        check(value?.applied === true)
        return `${verb}d ${count}.`
      })
    })
  }

  review() {
    if (!this.writable || this.busy) return
    const { status, target } = this
    this.preview = this.pending = null
    return this.#read("preview", "orbit.git.preview",
      { cwd: target.cwd, ...this.#identity(),
        ...(target.repository && { orbitRepositoryId: target.repository }) }, value => {
        if (this.status !== status) return
        this.preview = readPreview(value, status, target)
        this.message = ""
      })
  }

  write(message) {
    this.commitMessage = message
    this.pending = null
    this.#draw()
  }

  get canCommit() {
    const message = this.commitMessage.trim()
    return Boolean(this.writable && !this.busy && this.preview?.patch && message &&
      message.length <= 10000 && !/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/.test(message))
  }

  commit() {
    if (!this.canCommit) return
    const { status, preview } = this
    const message = this.commitMessage.trim()
    const count = status.index.staged.length
    return this.#ask(`Commit ${count} staged ${count === 1 ? "file" : "files"} to ${shown(status.branch)}?`,
      "Commit", async () => {
        if (this.status !== status || this.preview !== preview) return
        await this.#git("orbit.git.commitStaged", this.#mutation({ commitMessage: message }), value => {
          if (value?.status === "skipped_no_changes") return "There was nothing to commit."
          check(value?.status === "created" && typeof value.commitSha === "string")
          this.commitMessage = ""
          const done = `Committed ${value.commitSha.slice(0, 8)}.`
          this.#context.notice(done)
          return done
        })
      })
  }

  async #git(tag, payload, done) {
    let message
    try {
      message = done(await this.#context.request(tag, payload))
    } catch (error) {
      const problem = failure(error)
      message = problem.uncertain
        ? "Git may have completed this. Check the branch and staged files before trying again."
        : problem.text
    }
    if (!this.live) return
    // Whatever happened, the old review no longer describes the checkout.
    this.busy = false
    await this.refresh()
    this.message = message
  }

  #ask(question, action, run) {
    // Discarding only reads, so it must not block the read that it starts.
    this.pending = { question, action, run, discards: action.startsWith("Discard") }
    this.#draw()
    return this.pending
  }

  cancel() {
    this.pending = null
    this.#draw()
  }

  // The button holds the question it was drawn for. A replaced one does nothing.
  async confirm(asked) {
    if (!asked || asked !== this.pending || this.busy || !this.live) return
    this.pending = null
    this.busy = !asked.discards
    this.#draw()
    try {
      await asked.run()
    } finally {
      this.busy = false
      this.#draw()
    }
  }
}

function mount(element, context) {
  const document = element.ownerDocument
  const node = (tag, className, text) => {
    const made = document.createElement(tag)
    if (className) made.className = `repository-${className}`
    if (text !== undefined) made.textContent = text
    return made
  }
  const button = (text, press, className) => {
    const made = node("button", className, text)
    made.type = "button"
    made.addEventListener("click", press)
    return made
  }
  const labelled = (made, label) => {
    made.setAttribute("aria-label", label)
    return made
  }

  const root = node("section", "panel")
  labelled(root, "Files and Git")
  const tabs = node("div", "tabs")
  const filesTab = button("Files", () => model.show("files"))
  const gitTab = button("Git", () => model.show("git"))
  tabs.append(filesTab, gitTab)
  const status = node("p", "message")
  status.setAttribute("role", "status")
  status.tabIndex = -1

  const ask = node("div", "confirm")
  ask.setAttribute("role", "group")
  const question = node("p")
  let asked = null
  const yes = button("", () => model.confirm(asked), "yes")
  yes.className = "primary"
  const no = button("Cancel", () => model.cancel())
  ask.append(question, yes, no)

  const files = node("div", "files")
  const form = node("form", "search")
  const query = labelled(node("input"), "Search project files")
  query.type = "search"
  query.maxLength = 256
  query.placeholder = "Search files"
  const find = node("button", "", "Search")
  form.append(query, find)
  form.addEventListener("submit", event => {
    event.preventDefault()
    model.search(query.value)
  })
  const results = labelled(node("ul", "list"), "Matching files")
  const found = node("p", "note")
  const editor = node("div", "editor")
  const name = node("h3")
  const note = node("p", "note")
  const text = node("textarea", "text")
  text.spellcheck = false
  text.wrap = "off"
  text.addEventListener("input", () => model.edit(text.value))
  text.addEventListener("keydown", event => {
    if (event.key === "s" && (event.metaKey || event.ctrlKey)) {
      event.preventDefault()
      model.save()
    }
  })
  const save = button("Save", () => model.save())
  const reload = button("Reload", () => model.reload())
  const actions = node("div", "actions")
  actions.append(save, reload)
  editor.append(name, note, text, actions)
  files.append(form, found, results, editor)

  const git = node("div", "git")
  const head = node("div", "actions")
  const pick = labelled(node("select"), "Repository")
  pick.addEventListener("change", () => model.choose(pick.value))
  const refresh = button("Refresh", () => model.refresh())
  head.append(pick, refresh)
  const branch = node("p", "note")
  const group = (side, title, verb) => {
    const box = node("div", "group")
    const list = labelled(node("ul", "list"), title)
    const act = button(verb, () => model.move(side))
    box.append(node("h3", "", title), list, act)
    return { side, box, list, act, boxes: [] }
  }
  const groups = [group("unstaged", "Not staged", "Stage selected"), group("staged", "Staged", "Unstage selected")]
  const plain = labelled(node("ul", "list"), "Changed files")
  const review = button("Review changes", () => model.review())
  const patch = labelled(node("pre", "patch"), "Git diff")
  patch.tabIndex = 0
  const more = button("Show more lines", () => {
    limit += PAGE
    drawPatch()
  })
  const message = labelled(node("textarea", "commit"), "Commit message")
  message.rows = 3
  message.maxLength = 10000
  message.placeholder = "Commit message"
  message.addEventListener("input", () => model.write(message.value))
  const commit = button("Commit staged", () => model.commit())
  git.append(head, branch, ...groups.map(item => item.box), plain, review, patch, more, message, commit)

  root.append(tabs, status, ask, files, git)
  element.append(root)

  let drawnList, drawnStatus, drawnPreview, drawnTargets, drawnFile, limit = PAGE, opener

  function drawPatch() {
    const lines = model.preview?.lines ?? []
    patch.replaceChildren(...lines.slice(0, limit).map(line => {
      const kind = line.startsWith("+") ? "added" : line.startsWith("-") ? "removed" : "line"
      return node("span", kind, shown(line) + "\n")
    }))
    more.hidden = lines.length <= limit
  }

  function draw() {
    const { view, loading, busy, file, writable } = model
    filesTab.hidden = !model.canRead
    filesTab.setAttribute("aria-pressed", String(view === "files"))
    gitTab.setAttribute("aria-pressed", String(view === "git"))
    files.hidden = view !== "files"
    git.hidden = view !== "git"
    status.textContent = busy ? "Working…" : loading.size ? "Loading…" : model.message

    const opening = Boolean(model.pending && model.pending !== asked)
    const closing = Boolean(!model.pending && asked)
    if (opening) opener = asked ? opener : document.activeElement
    asked = model.pending
    ask.hidden = !asked
    question.textContent = asked?.question ?? ""
    yes.textContent = asked?.action ?? ""
    if (opening) no.focus()

    if (model.list !== drawnList) {
      drawnList = model.list
      results.replaceChildren(...(drawnList?.paths ?? []).map(path => {
        const row = node("li")
        row.append(button(shown(path), () => model.open(path), "file"))
        return row
      }))
    }
    found.textContent = drawnList?.truncated ? "More files match. Narrow the search."
      : drawnList && !drawnList.paths.length ? "No tracked files match." : ""

    editor.hidden = !file
    if (file) {
      name.textContent = shown(file.path)
      note.textContent = file.truncated ? "Only the beginning is shown. This file is read-only."
        : !file.form ? "Read-only." : file.stale ? "Reload before saving again."
          : model.dirty ? "Unsaved changes." : ""
      if (file.form && shown(file.draft) !== file.draft) note.textContent += " Contains invisible characters."
      // A read-only file can show what would otherwise be invisible.
      const visible = file.form ? file.draft : shown(file.draft)
      if (file !== drawnFile || text.value !== visible && document.activeElement !== text) text.value = visible
      labelled(text, `Contents of ${shown(file.path)}`)
      text.readOnly = !file.form || busy
      save.hidden = !file.form
      save.disabled = busy || !model.dirty || file.stale
      reload.disabled = busy
    }
    drawnFile = file

    if (model.targets !== drawnTargets) {
      drawnTargets = model.targets
      pick.replaceChildren(...drawnTargets.map(target => {
        const option = node("option", "", shown(target.name))
        option.value = target.cwd
        return option
      }))
    }
    pick.value = model.target.cwd
    pick.hidden = model.targets.length < 2
    pick.disabled = busy
    refresh.disabled = busy

    const now = model.status
    branch.textContent = !now ? "" : !now.repo ? "This folder is not a Git repository."
      : `${now.branch ? `Branch ${shown(now.branch)}` : "No named branch"}. ` +
        (!now.files.length && now.complete ? "No changes."
          : !now.complete ? "Too many changes to show all of them. Use Git on the host."
            : writable ? "" : "Read-only.")
    if (now !== drawnStatus) {
      drawnStatus = now
      for (const item of groups) {
        item.boxes = []
        item.list.replaceChildren(...(now?.index?.[item.side] ?? []).slice(0, MAX_ROWS).map(path => {
          const row = node("li")
          const label = node("label", "file")
          const box = node("input")
          box.type = "checkbox"
          box.addEventListener("change", () => model.toggle(item.side, path))
          item.boxes.push([box, path])
          label.append(box, node("span", "", shown(path)))
          row.append(label)
          return row
        }))
      }
      plain.replaceChildren(...(now && !now.index ? now.files.slice(0, MAX_ROWS) : []).map(changed =>
        node("li", "file", shown(changed.path))))
    }
    plain.hidden = Boolean(now?.index)
    for (const item of groups) {
      item.box.hidden = !now?.index?.[item.side].length
      for (const [box, path] of item.boxes) {
        box.checked = model.chosen.has(`${item.side}\0${path}`)
        box.disabled = busy || !writable
      }
      item.act.hidden = !writable
      item.act.disabled = busy || !model.picked(item.side).length
    }
    review.hidden = !writable || !(now.index.staged.length || (model.canRead && now.index.unstaged.length))
    review.disabled = busy || loading.has("preview")
    if (model.preview !== drawnPreview) {
      drawnPreview = model.preview
      limit = PAGE
      drawPatch()
    }
    patch.hidden = !model.preview
    if (!model.preview) more.hidden = true
    message.hidden = commit.hidden = !model.preview?.patch
    if (message.value !== model.commitMessage) message.value = model.commitMessage
    message.readOnly = busy
    commit.disabled = !model.canCommit
    if (closing) {
      // Focus can't rest on a button that is now gone or off.
      const usable = opener && opener.isConnected !== false && !opener.disabled && !opener.hidden
      ;(usable ? opener : status).focus()
    }
  }

  const model = new Repository(context, () => draw())
  draw()
  model.start()
  return () => {
    model.close()
    root.remove()
  }
}

export const panel = {
  id: "repository",
  label: "Files & Git",
  available: context => has(context, "filesystem:read") || has(context, "source-control:write"),
  mount,
}
