// Workflow runs, private drafts and scheduled tasks of the open thread's
// project. The host owns every check. Each change is confirmed and sent once.

const PAGE = 25
const ENDED = ["completed", "stopped", "skipped", "cancelled"]
export const STATUSES = ["running", "waiting", "paused", ...ENDED]

// Direction overrides and invisible marks can make a name read as another.
const shown = value => String(value ?? "").replace(/[\u0000-\u001f\u007f\u200b-\u200f\u2028-\u202e\u2060-\u2069\ufeff]/g, " ")

const short = text => text.length > 200 ? `${text.slice(0, 200)}…` : text

function check(ok) {
  if (!ok) throw new Error("Globe sent an unexpected answer. Refresh and try again.")
}

const run = value => value && typeof value.runId === "string" && typeof value.status === "string"

function readDetail(value) {
  check(run(value?.run) && Array.isArray(value.steps))
  return value
}

function readDefinition(value) {
  const made = value?.definition
  check(made && typeof made.name === "string" && Number.isInteger(made.version))
  return made
}

// The wait that a signal can answer. Only the last step can still be waiting.
export function openWait(detail) {
  const step = detail?.steps.at(-1)
  return detail?.run.status === "waiting" && step?.kind === "wait" && step.status === "running" &&
    step.name !== "[withheld]" ? step.name : null
}

export function scheduledTasks(snapshot) {
  check(Array.isArray(snapshot?.widgets))
  return snapshot.widgets.flatMap(widget => (widget.elements ?? [])
    .flatMap(element => element.type === "row" ? element.items ?? [] : [element])
    .filter(item => item.type === "button" && item.action?.type === "runTask" &&
      typeof item.action.scheduledTaskId === "string")
    .map(item => ({ id: item.action.scheduledTaskId, label: shown(item.label), widget: shown(widget.title) })))
}

export class Automation {
  #context
  #changed
  #newId
  // The ID of each change that isn't known to have landed or failed.
  #ids = new Map()
  #asked = { list: 0, detail: 0 }
  #stopWidgets
  #closed = false

  constructor(context, changed = () => {}, newId = () => crypto.randomUUID()) {
    this.#context = context
    this.#changed = changed
    this.#newId = newId
    this.operate = context.permissions.includes("orchestration:operate") &&
      !context.permissions.includes("guest")
    this.capabilities = null
    this.runs = []
    this.more = false
    this.status = ""
    this.detail = null
    this.drafts = []
    this.tasks = []
    this.tasksProblem = ""
    this.pending = null
    this.busy = false
    this.loading = new Set()
    this.message = ""
  }

  get live() {
    return !this.#closed && this.#context.current()
  }

  can(grant) {
    if (grant === "read") return Boolean(this.capabilities?.read)
    return Boolean(this.operate && this.capabilities?.[grant])
  }

  async start() {
    this.#stopWidgets = this.#context.subscribe("homeWidgets.subscribe", {},
      value => this.#widgets(value), () => this.#widgetsLost())
    await this.#read("capabilities", () => this.#context.request("orbit.workflows.capabilities",
      { projectId: this.#context.projectId }), value => {
      check(value && typeof value === "object")
      this.capabilities = value
    })
    if (this.can("read")) await this.list()
  }

  close() {
    this.#closed = true
    this.pending = null
    this.#stopWidgets?.()
  }

  #widgets(value) {
    if (!this.live) return
    try {
      this.tasks = scheduledTasks(value)
      this.tasksProblem = ""
    } catch (error) {
      this.tasks = []
      this.tasksProblem = error.message
    }
    this.#changed()
  }

  #widgetsLost() {
    if (!this.live) return
    this.tasks = []
    this.tasksProblem = "Scheduled tasks aren't available."
    this.#changed()
  }

  #run(request) {
    return this.#context.request("orbit.workflows.run", { projectId: this.#context.projectId, request })
  }

  // Only the newest answer of each kind is kept, and none after the context ends.
  async #read(kind, send, take) {
    if (!this.live) return
    const turn = this.#asked[kind] = (this.#asked[kind] ?? 0) + 1
    const latest = () => this.live && turn === this.#asked[kind]
    this.loading.add(kind)
    this.#changed()
    try {
      const value = await send()
      if (latest()) take(value)
    } catch (error) {
      if (latest()) this.message = shown(error.message)
    }
    if (latest()) {
      this.loading.delete(kind)
      this.#changed()
    }
  }

  #page(before) {
    if (!this.can("read")) return
    const request = { action: "list", limit: PAGE }
    if (this.status) request.status = this.status
    if (before) request.before = before
    return this.#read("list", () => this.#run(request), value => {
      check(Array.isArray(value?.runs) && value.runs.every(run))
      this.runs = before ? [...this.runs, ...value.runs] : value.runs
      this.more = value.more === true
    })
  }

  list() {
    return this.#page()
  }

  older() {
    if (this.more && this.runs.length && !this.loading.has("list")) return this.#page(this.runs.at(-1).runId)
  }

  filter(status) {
    this.status = STATUSES.includes(status) ? status : ""
    this.runs = []
    this.more = false
    return this.list()
  }

  open(runId) {
    if (!this.can("read")) return
    this.detail = this.pending = null
    return this.#read("detail", () => this.#run({ action: "read", runId }), value => {
      this.detail = readDetail(value)
    })
  }

  back() {
    this.detail = this.pending = null
    this.#asked.detail = (this.#asked.detail ?? 0) + 1
    this.loading.delete("detail")
    this.#changed()
  }

  #say(message) {
    this.message = message
    this.#changed()
  }

  #ask(question, action, send) {
    if (!this.live || this.busy) return
    this.pending = { question, action, send }
    this.message = ""
    this.#changed()
    return this.pending
  }

  cancel() {
    if (!this.pending) return
    this.pending = null
    this.#changed()
  }

  // The button holds the question it was drawn for. A replaced one does nothing.
  async confirm(asked) {
    if (!asked || asked !== this.pending || this.busy || !this.live) return
    this.pending = null
    this.busy = true
    this.message = ""
    this.#changed()
    try {
      await asked.send()
    } finally {
      this.busy = false
      if (this.live) this.#changed()
    }
  }

  // `idField` names the request's idempotency key. The same change, confirmed
  // again after a lost answer, keeps its key so that the host runs it once.
  async #send(send, done, idField, signature) {
    const id = idField && (this.#ids.get(signature) ?? this.#newId())
    if (idField) this.#ids.set(signature, id)
    let message
    try {
      const value = await send(idField ? { [idField]: id } : {})
      if (!this.live) return
      message = done(value)
      this.#ids.delete(signature)
    } catch (error) {
      if (!this.live) return
      if (!error.uncertain) this.#ids.delete(signature)
      message = error.uncertain
        ? "Globe couldn't confirm this, so it may have happened. Check before you try again."
        : shown(error.message)
    }
    this.message = message
  }

  // Shows what a change to a run left behind, whether or not it was confirmed.
  async #reread(runId) {
    const note = this.message
    await Promise.all([this.list(), this.detail?.run.runId === runId ? this.#detailAgain(runId) : null])
    if (this.live && note) this.#say(note)
  }

  #detailAgain(runId) {
    return this.#read("detail", () => this.#run({ action: "read", runId }), value => {
      this.detail = readDetail(value)
    })
  }

  askStart(workflow, text) {
    if (!this.can("start")) return
    const name = workflow.trim()
    let input
    try {
      input = JSON.parse(text.trim() || "{}")
    } catch {
      return this.#say("The input isn't valid JSON.")
    }
    if (!name) return this.#say("Name the workflow to start.")
    const sent = JSON.stringify(input)
    return this.#ask(`Start ${shown(name)} with ${short(shown(sent))}?`, "Start run", async () => {
      await this.#send(key => this.#run({ action: "start", workflow: name, input, ...key }), value => {
        this.detail = readDetail(value)
        return `Started ${shown(value.run.workflow)}.`
      }, "idempotencyKey", JSON.stringify(["start", name, sent]))
      await this.#reread()
    })
  }

  askCancel(reason) {
    const current = this.detail?.run
    if (!this.can("control") || !current || ENDED.includes(current.status)) return
    const { runId } = current
    const why = reason.trim()
    return this.#ask(`Cancel the run of ${shown(current.workflow)}?`, "Cancel run", async () => {
      await this.#send(() => this.#run({ action: "cancel", runId, ...(why && { reason: why }) }), value => {
        const next = readDetail(value)
        if (this.detail?.run.runId === runId) this.detail = next
        return "Cancellation accepted."
      })
      await this.#reread(runId)
    })
  }

  askSignal(text) {
    const wait = openWait(this.detail)
    if (!this.can("control") || !wait) return
    const { runId } = this.detail.run
    let value
    try {
      value = JSON.parse(text)
    } catch {
      return this.#say("The signal value isn't valid JSON.")
    }
    const sent = JSON.stringify(value)
    return this.#ask(`Send ${short(shown(sent))} to ${shown(wait)}?`, "Send signal", async () => {
      await this.#send(key => this.#run({ action: "signal", runId, wait, value, ...key }), reply => {
        check(reply?.delivery === "delivered")
        return reply.alreadyDelivered ? "That signal had already arrived." : "Signal delivered."
      }, "signalId", JSON.stringify(["signal", runId, wait, sent]))
      await this.#reread(runId)
    })
  }

  #keep(draft) {
    const same = item => item.name === draft.name && item.version === draft.version
    this.drafts = [...this.drafts.filter(item => !same(item)), draft]
  }

  askDefine(source) {
    if (!this.can("drafts") || !source.trim()) return
    return this.#ask("Save this source as a private draft? It isn't published.", "Save draft", () =>
      this.#send(key => this.#run({ action: "define", source, ...key }), value => {
        const draft = readDefinition(value)
        this.#keep(draft)
        return `Saved draft ${shown(draft.name)} version ${draft.version}.`
      }, "clientRequestId", JSON.stringify(["define", source])))
  }

  findDraft(name, version) {
    const number = Number(version)
    if (!this.can("drafts") || !name.trim() || !Number.isInteger(number) || number < 1) return
    return this.#read("draft", () => this.#run({ action: "get", workflow: name.trim(), version: number }),
      value => this.#keep(readDefinition(value)))
  }

  askRunDraft(draft) {
    if (!this.can("drafts") || !this.can("start")) return
    const { name: workflow, version } = draft
    return this.#ask(`Run draft ${shown(workflow)} version ${version}?`, "Run draft", () =>
      this.#send(key => this.#run({ action: "startDraft", workflow, version, ...key }), value => {
        check(run(value?.run))
        const result = value.run.result == null ? "" : ` Result: ${short(shown(JSON.stringify(value.run.result)))}`
        return `Draft run ${value.run.status}.${result}`
      }, "clientRequestId", JSON.stringify(["startDraft", workflow, version])))
  }

  askDeleteDraft(draft) {
    if (!this.can("drafts")) return
    const { name: workflow, version } = draft
    return this.#ask(`Delete draft ${shown(workflow)} version ${version}?`, "Delete draft", () =>
      this.#send(() => this.#run({ action: "delete", workflow, version }), value => {
        check(value?.deleted === true)
        this.drafts = this.drafts.filter(item => item.name !== workflow || item.version !== version)
        return "Draft deleted."
      }))
  }

  askRunTask(task) {
    if (!this.operate) return
    const { id, label, widget } = task
    return this.#ask(`Run the scheduled task “${label}” from ${widget} now?`, "Run now", () =>
      this.#send(() => this.#context.request("scheduledTasks.runNow", { id }), value => {
        check(value?.task?.id === id)
        return value.task.lastRunQueued ? "Task queued." : "Task started."
      }))
  }
}

function mount(element, context) {
  const document = element.ownerDocument
  const node = (tag, className, text) => {
    const made = document.createElement(tag)
    if (className) made.className = `automation-${className}`
    if (text !== undefined) made.textContent = text
    return made
  }
  const button = (text, press, className) => {
    const made = node("button", className, text)
    made.type = "button"
    made.addEventListener("click", press)
    return made
  }
  const field = (tag, label, value = "") => {
    const made = node(tag, "field")
    made.setAttribute("aria-label", label)
    made.placeholder = label
    made.value = value
    // A question shows what was typed when it was asked.
    made.addEventListener("input", () => model.cancel())
    return made
  }
  const group = (title, ...children) => {
    const made = node("section", "group")
    made.setAttribute("aria-label", title)
    made.append(node("h3", "", title), ...children)
    return made
  }

  const root = node("section", "panel")
  root.setAttribute("aria-label", "Automation")
  const status = node("p", "message")
  status.setAttribute("role", "status")
  const ask = node("div", "confirm")
  ask.setAttribute("role", "group")

  const filter = node("select", "field")
  filter.setAttribute("aria-label", "Run status")
  for (const value of ["", ...STATUSES]) {
    const option = node("option", "", value || "all statuses")
    option.value = value
    filter.append(option)
  }
  filter.addEventListener("change", () => model.filter(filter.value))
  const runs = node("ul", "list")
  const older = button("Show older runs", () => model.older())
  const empty = node("p", "note", "No runs to show.")
  const listing = group("Runs", filter, button("Refresh", () => model.list()), empty, runs, older)

  const title = node("h3")
  const facts = node("p", "note")
  const steps = node("ol", "list")
  const value = field("textarea", "Signal value (JSON)")
  const signal = button("Send signal", () => model.askSignal(value.value))
  const signalling = node("div", "form")
  signalling.append(value, signal)
  const reason = field("input", "Reason (optional)")
  const cancelling = node("div", "form")
  cancelling.append(reason, button("Cancel run", () => model.askCancel(reason.value)))
  const detail = node("section", "group")
  detail.append(button("Back to runs", () => model.back()), title, facts, steps, signalling, cancelling)

  const workflow = field("input", "Workflow name")
  const input = field("textarea", "Input (JSON)", "{}")
  const starting = group("Start a run", workflow, input,
    button("Start", () => model.askStart(workflow.value, input.value)))

  const source = field("textarea", "Workflow source")
  const name = field("input", "Draft name")
  const version = field("input", "Draft version")
  version.inputMode = "numeric"
  const drafts = node("ul", "list")
  const drafting = group("Private drafts", source, button("Save draft", () => model.askDefine(source.value)),
    name, version, button("Find draft", () => model.findDraft(name.value, version.value)), drafts)

  const tasks = node("ul", "list")
  const taskNote = node("p", "note")
  const schedules = group("Scheduled tasks", taskNote, tasks)

  root.append(status, ask, detail, listing, starting, drafting, schedules)
  element.append(root)

  const drawn = {}
  // Rows are rebuilt only when their data changes, so a press is never lost to
  // an unrelated redraw, and never lands on a row that took another's place.
  const changed = (key, data) => drawn[key] !== data && (drawn[key] = data, true)
  const row = (text, ...actions) => {
    const made = node("li")
    made.append(node("span", "name", text), ...actions)
    return made
  }

  function draw() {
    const { capabilities, loading, busy } = model
    status.textContent = busy ? "Working…" : loading.size ? "Loading…" : model.message ||
      (capabilities && !model.can("read") ? "Workflows aren't available to this session." : "")

    if (changed("pending", model.pending)) {
      const asked = model.pending
      ask.replaceChildren(...asked ? [node("p", "", asked.question),
        button(asked.action, () => model.confirm(asked), "yes"), button("Keep as is", () => model.cancel())] : [])
      ask.hidden = !asked
    }

    const open = model.detail
    detail.hidden = !open
    listing.hidden = Boolean(open) || !model.can("read")
    empty.hidden = model.runs.length > 0
    older.hidden = !model.more
    if (changed("runs", model.runs)) {
      runs.replaceChildren(...model.runs.map(item => {
        const step = item.progress?.step
        const text = `${item.status}${step ? ` · ${shown(step.name)}` : ""} · ${shown(item.startedAt)}`
        return row(text, button(shown(item.title ?? item.workflow), () => model.open(item.runId)))
      }))
    }
    if (changed("detail", open)) {
      title.textContent = open ? shown(open.run.title ?? open.run.workflow) : ""
      facts.textContent = open ? `${open.run.status} · version ${open.run.version} · started ${shown(open.run.startedAt)}` : ""
      steps.replaceChildren(...(open?.steps ?? []).map(step =>
        row(`${shown(step.name)} · ${shown(step.kind)} · ${shown(step.status)}`)))
      value.value = reason.value = ""
    }
    signalling.hidden = !(model.can("control") && openWait(open))
    cancelling.hidden = !(model.can("control") && open && !ENDED.includes(open.run.status))

    starting.hidden = !model.can("start")
    drafting.hidden = !model.can("drafts")
    if (changed("drafts", model.drafts)) {
      drafts.replaceChildren(...model.drafts.map(draft => row(`${shown(draft.name)} · version ${draft.version}`,
        ...model.can("start") ? [button("Run", () => model.askRunDraft(draft))] : [],
        button("Delete", () => model.askDeleteDraft(draft)))))
    }

    schedules.hidden = !model.operate
    taskNote.textContent = model.tasksProblem || (model.tasks.length ? "" : "No widget offers a task to run.")
    if (changed("tasks", model.tasks)) {
      tasks.replaceChildren(...model.tasks.map(task => row(`${task.widget} · ${task.label}`,
        button("Run now", () => model.askRunTask(task)))))
    }
  }

  const model = new Automation(context, draw)
  draw()
  model.start()
  return () => {
    model.close()
    root.remove()
  }
}

export const panel = {
  id: "automation",
  label: "Automation",
  available: context => context.permissions.includes("orchestration:read") &&
    !context.permissions.includes("guest"),
  mount,
}
