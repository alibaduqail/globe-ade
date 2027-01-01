import { Connection } from "./connection.mjs"
import { earlierPage, PairingError } from "./session.mjs"
import {
  canSupervise, launchModels, prepend, promptProblem, readDetail, requestKey, responseFor, updateShell,
} from "./projection.mjs"

export const NEW = Symbol("New thread")
const uncertain = "Globe could not confirm delivery. Check the conversation before trying again."
const isUncertain = exit => exit?.cause?.[0]?._tag !== "Fail" ||
  exit.cause[0].error?.message === "Delivery is uncertain. Check the thread before retrying."

function modelKey(thread) {
  return JSON.stringify([thread.id, thread.projectId, thread.modelSelection, thread.runtimeMode,
    thread.interactionMode, thread.branch, thread.worktreePath, thread.activeProviderThreadId])
}

function rpcError(exit) {
  const data = exit?.cause?.[0]?.error
  const lost = exit?._tag !== "TooLarge" && (isUncertain(exit) || data?.orbitFailure === "unknown" ||
    data?.cause === "Delivery is uncertain. Check the thread before retrying.")
  const message = exit?._tag === "TooLarge" ? "This request is too large." :
    data?.message || data?.detail || (typeof data?.cause === "string" && data.cause) ||
    (lost ? "The connection to Globe was interrupted. Check the result before trying again." :
      "Globe declined this request.")
  // Keep the structured refusal intact for the file and Git panels. Only
  // known discriminator fields go directly on the Error object.
  return Object.assign(new Error(message), {
    data, uncertain: lost, _tag: data?._tag, orbitFailure: data?.orbitFailure, requiredScope: data?.requiredScope,
  })
}

function deliver(callback, value) {
  try {
    callback(value)
  } catch (error) {
    // A panel's mistake must not drop the shared connection.
    console.error(error)
  }
}

export class Companion {
  #connection
  #subscription
  #page
  #changes = new Map()
  #drafts = new Map()
  #launch
  #chosenModel
  #base = null
  #notify
  #fetch
  #autoSelect
  #pending = new Set()
  epoch = 0
  phase = "connecting"
  message = ""
  selected = null

  constructor({ origin, fetch = globalThis.fetch, openSocket = url => new WebSocket(url), changed,
    autoSelect = () => true }) {
    this.#notify = changed
    this.#fetch = fetch
    this.#autoSelect = autoSelect
    this.#connection = new Connection({
      origin, fetch, openSocket,
      status: (phase, message) => this.#status(phase, message),
      authenticated: session => this.#open(session),
    })
  }

  connect(code) { return this.#connection.connect(code) }

  close() {
    this.#connection.end()
    this.#status("closed", "")
  }

  #clear() {
    this.selected = null
    this.session = this.#launch = this.#chosenModel = undefined
    this.#base = null
    this.#drafts.clear()
    this.#changes.clear()
  }

  #status(phase, message) {
    this.shell = this.detail = this.#subscription = this.#page = this.models = undefined
    this.unavailableModels = this.branches = undefined
    this.loadingModels = false
    this.epoch++
    const pending = [...this.#pending]
    this.#pending.clear()
    for (const abort of pending) abort()
    this.phase = phase
    this.message = message
    if (phase === "pair") this.#clear()
    for (const change of this.#changes.values()) {
      if (change.state === "pending") {
        change.state = "uncertain"
        change.problem = uncertain
      }
    }
    this.#notify()
  }

  signOut() {
    return this.session ? this.#connection.signOut(this.session.id) : Promise.resolve(false)
  }

  // One request on the current socket. It is never replayed on a later one.
  call(tag, payload) {
    return new Promise((resolve, reject) => {
      if (this.phase !== "online") return reject(rpcError())
      const abort = () => reject(rpcError())
      this.#pending.add(abort)
      this.#connection.request(tag, payload, exit => {
        this.#pending.delete(abort)
        if (exit?._tag === "Success") resolve(exit.value)
        else reject(rpcError(exit))
      }, () => {})
    })
  }

  // onError runs once when the stream ends for any reason but unsubscribing.
  // A stream the host finished normally reports error.completed.
  watch(tag, payload, onChunk, onError) {
    let open = true
    const end = error => {
      if (!open) return
      open = false
      this.#pending.delete(abort)
      deliver(onError, error)
    }
    const abort = () => end(rpcError())
    if (this.phase !== "online") {
      queueMicrotask(abort)
      return () => { open = false }
    }
    this.#pending.add(abort)
    const id = this.#connection.request(tag, payload, exit => {
      end(exit?._tag === "Success" ?
        Object.assign(new Error("The stream ended."), { completed: true }) : rpcError(exit))
    }, values => {
      for (const value of values) {
        if (!open) return
        deliver(onChunk, value)
      }
    })
    return () => {
      if (!open) return
      open = false
      this.#pending.delete(abort)
      this.#connection.interrupt(id)
    }
  }

  #open(session) {
    if (session.id !== this.session?.id || session.operate !== this.session.operate ||
        String(session.permissions) !== String(this.session.permissions)) this.#clear()
    this.session = session
    this.#connection.request("orchestration.subscribeShell", { requestCompletionMarker: true }, () => {
      this.#connection.end()
      this.#status("failed", "The project is unavailable. Check that Globe is still sharing it.")
    }, events => {
      for (const event of events) {
        if (event.kind === "synchronized") {
          if (!this.shell || event.eventLogId !== this.shell.eventLogId) throw new Error()
          this.phase = "online"
          this.message = ""
          this.#connection.synced()
        } else {
          this.shell = updateShell(this.shell, event)
        }
      }
      if (this.phase !== "online") return
      const launch = this.#changes.get(NEW)
      if (launch?.state === "uncertain" && this.shell.threads.has(launch.threadId)) {
        this.#confirmed(NEW, launch)
      }
      let target = this.selected
      if (target === NEW && this.shell.threads.has(this.#launch)) {
        target = this.#launch
        this.#launch = undefined
      }
      if (target !== NEW && !this.shell.threads.has(target)) {
        target = this.#autoSelect() ? this.shell.threads.keys().next().value ?? null : null
      }
      if (target === NEW && !this.models && !this.loadingModels) this.loadModels()
      if (target !== this.selected || (target && target !== NEW && !this.#subscription)) {
        this.select(target)
      } else this.#notify()
    })
  }

  get row() { return this.shell?.threads.get(this.selected) }
  get model() {
    if (this.selected !== NEW) return this.row?.modelSelection
    const wanted = this.#chosenModel ?? this.shell?.project.defaultModelSelection
    return this.models?.find(({ selection }) => selection.instanceId === wanted?.instanceId &&
      selection.model === wanted.model)?.selection
  }

  loadModels() {
    if (this.phase !== "online" || !this.session.operate || this.loadingModels) return
    this.loadingModels = true
    this.models = this.unavailableModels = undefined
    this.#notify()
    this.#connection.request("server.getConfig", {}, exit => {
      this.loadingModels = false
      const { choices, unavailable } = launchModels(exit?.value?.providers ?? [])
      this.models = choices
      this.unavailableModels = unavailable
      this.#notify()
    })
  }

  // A separate copy can start from a local branch when the session may read
  // files. The host checks the name again, and a vanished branch is refused.
  get base() { return this.#base }

  async loadBranches() {
    const root = this.shell?.project.workspaceRoot
    if (this.phase !== "online" || !this.session.operate || this.branches?.loading ||
        !this.session.permissions.includes("filesystem:read") || typeof root !== "string" || !root) return
    const epoch = this.epoch
    const loading = this.branches = { loading: true, names: this.branches?.names ?? [] }
    this.#notify()
    let names = []
    try {
      const value = await this.call("vcs.listRefs", { cwd: root, refKind: "local", limit: 200 })
      names = (Array.isArray(value?.refs) ? value.refs : [])
        .filter(ref => ref && ref.isRemote === false && typeof ref.name === "string" && ref.name &&
          !ref.name.startsWith("-") && !/\p{Cc}/u.test(ref.name))
        .map(ref => ref.name)
    } catch {
      if (this.epoch !== epoch || this.branches !== loading) return
      // Without a list the copy starts from the current commit, as it always could.
      this.branches = { names: [] }
      this.#notify()
      return
    }
    if (this.epoch !== epoch || this.branches !== loading) return
    this.branches = { names: [...new Set(names)] }
    if (this.#base !== null && !this.branches.names.includes(this.#base)) this.#base = null
    this.#notify()
  }

  chooseBase(name) {
    if (this.selected !== NEW || this.change) return
    if (name !== null && !this.branches?.names.includes(name)) return
    this.#base = name
    this.#notify()
  }

  chooseModel(selection) {
    if (this.selected === NEW && this.models?.some(item => item.selection === selection)) {
      this.#chosenModel = selection
      this.#notify()
    }
  }

  select(id) {
    if (this.phase !== "online") return
    if (id === NEW ? !this.session.operate : id !== null && !this.shell.threads.has(id)) return
    this.#connection.interrupt(this.#subscription)
    if (id !== NEW) this.#launch = undefined
    this.detail = this.#page = this.#subscription = undefined
    this.threadError = this.historyError = ""
    this.selected = id
    if (id === NEW) {
      this.loadModels()
      this.loadBranches()
    }
    if (id && id !== NEW) {
      this.#subscription = this.#connection.request("orchestration.subscribeThread", {
        threadId: id, requestCompletionMarker: true, acceptBoundedSnapshot: true,
      }, () => {
        this.detail = this.#page = undefined
        this.threadError = "This conversation is unavailable. Try another thread or reload it."
        this.#notify()
      }, events => {
        for (const event of events) {
          if (event.kind === "synchronized") {
            if (!this.detail || event.eventLogId !== this.shell.eventLogId) throw new Error()
          } else {
            this.detail = readDetail(this.detail, this.row, event)
          }
        }
        this.#reconcile()
        this.#notify()
      })
    }
    this.#notify()
  }

  get loadingEarlier() { return Boolean(this.#page) }

  async earlier() {
    const cursor = this.detail?.cursor
    if (!cursor || this.#page) return
    const page = this.#page = {}
    this.historyError = ""
    this.#notify()
    try {
      const data = await earlierPage(this.#fetch, this.selected, cursor)
      if (page === this.#page && this.detail.cursor === cursor) this.detail = prepend(this.detail, data)
    } catch (error) {
      if (page !== this.#page) return
      if (error instanceof PairingError) return this.connect()
      this.historyError = "Could not load earlier messages. Try again."
    } finally {
      if (page === this.#page) {
        this.#page = undefined
        this.#notify()
      }
    }
  }

  get draft() { return this.#drafts.get(this.selected)?.text ?? "" }

  edit(text) {
    if (this.session?.operate && this.selected) this.#drafts.set(this.selected, { text })
  }

  get change() { return this.#changes.get(this.selected) }

  dismiss(change) {
    if (change === this.change && change?.problem) this.#changes.delete(this.selected)
    this.#notify()
  }

  get supervised() {
    if (this.phase !== "online" || !this.session.operate || !canSupervise(this.model)) return false
    if (this.selected === NEW) return true
    return this.row?.runtimeMode === "approval-required" && !this.row.snoozedUntil &&
      Boolean(this.detail && modelKey(this.row) === modelKey(this.detail.thread))
  }

  get canSend() {
    if (!this.supervised || this.change) return false
    if (this.selected === NEW) return !this.#launch
    return this.row.activeRunId === null && !this.detail.requests.length &&
      ["completed", "interrupted", "failed", "idle"].includes(this.row.status) &&
      ![...this.detail.runs.values()].some(run =>
        ["waiting", "running", "preparing", "queued", "starting"].includes(run.status))
  }

  get activeRun() {
    if (!this.supervised || this.selected === NEW || this.row.latestRunStopRequested) return undefined
    const run = this.detail.runs.get(this.row.activeRunId)
    return run && ["waiting", "running", "queued", "starting", "preparing"].includes(run.status) ? run : undefined
  }

  get question() {
    const run = this.activeRun
    if (run?.status !== "waiting" || this.row.status !== "waiting") return undefined
    return this.detail.requests.find(item => item.runId === run.id)
  }

  // Capture this token when painting the control. The focused conversation,
  // model, permissions, workspace or active run can change before click.
  get target() {
    if (!this.supervised) return null
    return this.selected === NEW ? JSON.stringify([this.shell.project.id, this.model, this.#base]) :
      JSON.stringify([modelKey(this.row), this.row.latestRunId, this.row.activeRunId])
  }

  send(target, workspace) {
    if (!this.canSend || target !== this.target || promptProblem(this.draft)) return false
    const text = this.draft
    const messageId = crypto.randomUUID()
    const modelSelection = this.model
    if (this.selected === NEW) {
      if (!["root", "worktree"].includes(workspace)) return false
      const title = Array.from(text.trim().replace(/[\s\p{Cc}]+/gu, " ")).slice(0, 80).join("")
      // The project folder stays on whatever is checked out there.
      const workspaceStrategy = workspace === "worktree" && this.#base !== null ?
        { type: workspace, baseRef: this.#base } : { type: workspace }
      return this.#dispatch("launch", {
        threadId: crypto.randomUUID(), projectId: this.shell.project.id, title,
        modelSelection, creationSource: "web", runtimeMode: "approval-required",
        interactionMode: "default", workspaceStrategy,
        initialMessage: { text, messageId, attachments: [] },
      })
    }
    return this.#dispatch("send", {
      type: "message.dispatch", threadId: this.selected, text, messageId,
      // A built-in thread inherits the host's resolved model. A shared ACP
      // thread requires the exact instance and model that the host published.
      ...(modelSelection.instanceId.startsWith("orbitAcp-") && { modelSelection }),
      createdBy: "user", creationSource: "web", attachments: [],
      dispatchMode: { type: "start_immediately" }, deliveryIntent: "auto",
    })
  }

  // From a request card, key names the displayed request. Stop then applies
  // only while that request is still open on that same run.
  stop(target, key) {
    const run = this.activeRun
    if (!run || target !== this.target || this.change) return false
    if (key !== undefined) {
      const question = this.question
      if (!question || requestKey(question) !== key || question.runId !== run.id) return false
    }
    return this.#dispatch("stop", {
      type: "run.interrupt", threadId: this.selected, runId: run.id, holdQueue: true,
    })
  }

  answer(key, answer) {
    const question = this.question
    if (this.change || !question || key !== requestKey(question)) return false
    const fields = responseFor(question, answer)
    if (!fields) return false
    return this.#dispatch("answer", {
      type: "runtime-request.respond", threadId: this.selected,
      requestId: question.requestId, ...fields,
    })
  }

  #dispatch(kind, body) {
    const id = this.selected
    const change = {
      kind, state: "pending", draft: this.#drafts.get(id), threadId: body.threadId,
      messageId: body.messageId ?? body.initialMessage?.messageId,
      requestId: body.requestId, runId: body.runId,
    }
    this.#changes.set(id, change)
    this.#connection.request(kind === "launch" ? "orchestration.launchThread" : "orchestration.dispatchCommand",
      { commandId: crypto.randomUUID(), ...body }, exit => {
        if (change !== this.#changes.get(id)) return
        if (exit?._tag === "Success" && Number.isSafeInteger(exit.value?.sequence) &&
            (kind !== "launch" || exit.value.threadId === change.threadId)) {
          this.#confirmed(id, change)
        } else if (exit?._tag === "TooLarge") {
          change.state = "failed"
          change.problem = "This message is too large. Shorten it and try again."
        } else if (isUncertain(exit)) {
          change.state = "uncertain"
          change.problem = uncertain
        } else {
          change.state = "failed"
          change.problem = exit.cause[0].error?.message || "Globe declined this action. Check the thread."
        }
        this.#reconcile()
        this.#notify()
      })
    this.#notify()
    return true
  }

  #confirmed(id, change) {
    if (change.messageId && change.draft === this.#drafts.get(id)) this.#drafts.delete(id)
    if (change.kind === "launch") {
      this.#changes.delete(id)
      if (this.selected === NEW) {
        if (this.shell.threads.has(change.threadId)) this.select(change.threadId)
        else this.#launch = change.threadId
      }
    } else if (change.kind === "send") this.#changes.delete(id)
    else change.state = "accepted"
  }

  #reconcile() {
    const change = this.change
    if (!this.detail || !change || change.state === "pending") return
    if (change.kind === "send" && this.detail.items.some(item => item.messageId === change.messageId)) {
      this.#confirmed(this.selected, change)
    }
    if ((change.kind === "stop" && this.activeRun?.id !== change.runId) ||
        (change.kind === "answer" && !this.detail.requests.some(item => item.requestId === change.requestId))) {
      this.#changes.delete(this.selected)
    }
  }
}
