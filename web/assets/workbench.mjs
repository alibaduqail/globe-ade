// Lifecycle of the thread tools. A tool sees one thread, in one folder, with one
// set of permissions, on one connection. Any change ends it.
export const panelIds = ["terminal", "repository", "automation", "mcp"]

export async function loadPanels(load = id => import(`./${id}.mjs`)) {
  const results = await Promise.allSettled(panelIds.map(async id => (await load(id)).panel))
  return results.flatMap(({ value }) =>
    value && typeof value.mount === "function" && typeof value.available === "function" ? [value] : [])
}

function checkout(client) {
  const { phase, session, shell, row, detail } = client
  if (phase !== "online" || !session || !row || detail?.thread.id !== row.id || client.threadError ||
      (detail.thread.worktreePath ?? null) !== (row.worktreePath ?? null)) return null
  const cwd = row.worktreePath ?? shell.project.workspaceRoot
  return typeof cwd === "string" && cwd ? { session, row, detail, cwd, projectId: shell.project.id } : null
}

export function contextKey(client) {
  const at = checkout(client)
  return at && JSON.stringify([client.epoch, at.session.id, at.session.permissions, at.session.features,
    at.projectId, at.row.id, at.cwd, at.row.modelSelection, at.row.runtimeMode, at.row.interactionMode])
}

const changed = () => new Error("This thread changed. Open the tool again.")

export function createContext(client, notice) {
  const key = contextKey(client)
  if (!key) return null
  const { session, row, detail, cwd, projectId } = checkout(client)
  const streams = new Set()
  let live = true
  const current = () => live && contextKey(client) === key
  const context = Object.freeze({
    sessionId: session.id,
    permissions: Object.freeze([...session.permissions]),
    features: Object.freeze([...session.features]),
    projectId,
    threadId: row.id,
    cwd,
    thread: detail.thread,
    turns: () => current() ? [...client.detail.turns] : [],
    current,
    request: (tag, payload) => current() ? client.call(tag, payload) : Promise.reject(changed()),
    subscribe(tag, payload, onChunk, onError) {
      if (!current()) {
        queueMicrotask(() => { if (live) onError(changed()) })
        return () => {}
      }
      const stop = client.watch(tag, payload,
        value => { if (current()) onChunk(value) },
        error => {
          streams.delete(stop)
          if (live) onError(error)
        })
      streams.add(stop)
      return () => {
        streams.delete(stop)
        stop()
      }
    },
    // A tool may report what it discarded while it is being torn down.
    notice: text => notice(String(text)),
  })
  return {
    key, context,
    end() {
      live = false
      for (const stop of streams) stop()
      streams.clear()
    },
  }
}

export class Workbench {
  #mounted = new Map()
  #key = null
  panels = []
  active = null

  constructor({ client, notice, element, remove, failed }) {
    this.client = client
    this.notice = notice
    this.element = element
    this.remove = remove
    this.failed = failed
  }

  available() {
    const probe = createContext(this.client, this.notice)
    if (!probe) return []
    const result = this.panels.filter(panel => {
      try {
        return panel.available(probe.context)
      } catch {
        return false
      }
    })
    probe.end()
    return result
  }

  // Returns false once the tools that were open no longer apply.
  sync() {
    if (this.#key === null || this.#key === contextKey(this.client)) return true
    this.close()
    return false
  }

  open(id) {
    this.sync()
    const panel = this.available().find(item => item.id === id)
    if (!panel) return false
    this.active = id
    if (!this.#mounted.has(id)) {
      const scope = createContext(this.client, this.notice)
      const node = this.element(panel)
      this.#key = scope.key
      const entry = { node, scope }
      this.#mounted.set(id, entry)
      try {
        entry.cleanup = panel.mount(node, scope.context)
      } catch (error) {
        console.error(error)
        scope.end()
        this.failed(node)
      }
    }
    for (const [name, { node }] of this.#mounted) node.hidden = name !== id
    return true
  }

  // Putting the drawer away keeps what was typed. close() ends the tools.
  hide() {
    this.active = null
    for (const { node } of this.#mounted.values()) node.hidden = true
  }

  close() {
    const entries = [...this.#mounted.values()]
    this.#mounted.clear()
    this.#key = null
    this.active = null
    for (const { node, scope, cleanup } of entries) {
      scope.end()
      try {
        cleanup?.()
      } catch (error) {
        console.error(error)
      }
      this.remove(node)
    }
  }
}
