const MAX_HISTORY_BYTES = 524_288
const MAX_WRITE_UNITS = 65_536
const MAX_DISPLAY_LINES = 1000
const MAX_DISPLAY_CHARS = 131_072
const MAX_LINE_CHARS = 4096
const TAB_SIZE = 8
const DEFAULT_COLS = 80
const DEFAULT_ROWS = 24

const VALID_ID = /^[A-Za-z0-9_.:-]+$/
const CONTROL_CHARS = /[\x00-\x1f\x7f]/
const BIDI_CONTROLS = /[\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/g

export const CONTROL_KEYS = Object.freeze({
  "ctrl-c": { label: "Ctrl+C", title: "Interrupt (Ctrl+C)", data: "\x03" },
  "ctrl-d": { label: "Ctrl+D", title: "End of input (Ctrl+D)", data: "\x04" },
  "ctrl-l": { label: "Ctrl+L", title: "Redraw screen (Ctrl+L)", data: "\x0c" },
  esc: { label: "Esc", title: "Escape", data: "\x1b" },
  tab: { label: "Tab", title: "Tab", data: "\t" },
  up: { label: "↑", title: "Previous command (Up arrow)", data: "\x1b[A" },
  down: { label: "↓", title: "Next command (Down arrow)", data: "\x1b[B" },
})

export function permissionsFor(context) {
  const list = Array.isArray(context?.permissions) ? context.permissions : []
  return {
    canRead: list.includes("terminal:read"),
    canOperate: list.includes("terminal:operate"),
  }
}

export function isValidId(value, limit) {
  return (
    typeof value === "string" &&
    value.length > 0 &&
    value.length <= limit &&
    value !== "." &&
    value !== ".." &&
    VALID_ID.test(value)
  )
}

export function isValidCwd(value) {
  return (
    typeof value === "string" &&
    value.startsWith("/") &&
    value.length <= 4096 &&
    !CONTROL_CHARS.test(value)
  )
}

export function clampDimensions(cols, rows) {
  const c = Math.trunc(Number(cols))
  const r = Math.trunc(Number(rows))
  if (!Number.isFinite(c) || !Number.isFinite(r) || c < 1 || c > 1000 || r < 1 || r > 500) {
    return null
  }
  return { cols: c, rows: r }
}

export function expectedWorktree(context) {
  const path = context?.thread?.worktreePath
  if (path === undefined || path === null) return null
  return typeof path === "string" ? path : null
}

export function validateContext(context) {
  if (!context || typeof context.current !== "function") {
    return "Terminal context is unavailable."
  }
  if (!isValidId(context.threadId, 256)) {
    return "Invalid thread identifier."
  }
  if (!isValidCwd(context.cwd)) {
    return "Invalid workspace path."
  }
  if (typeof context.request !== "function" || typeof context.subscribe !== "function") {
    return "Terminal transport is unavailable."
  }
  const tree = context.thread?.worktreePath
  if (tree !== undefined && tree !== null && tree !== context.cwd) {
    return "Workspace path does not match the active thread worktree."
  }
  return null
}

export function newTerminalId() {
  const uuid = globalThis.crypto?.randomUUID?.() ??
    "xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx".replace(/[xy]/g, ch => {
      const rand = Math.floor(Math.random() * 16)
      return (ch === "x" ? rand : (rand & 0x3) | 0x8).toString(16)
    })
  return "orbit-" + uuid
}

export function buildAttachPayload({ threadId, terminalId, cwd, worktreePath, resume, cols, rows }) {
  if (!isValidId(threadId, 256)) throw new Error("Invalid threadId.")
  if (!isValidId(terminalId, 128)) throw new Error("Invalid terminalId.")
  const dims = clampDimensions(cols, rows)
  if (!dims) throw new Error("Terminal size must be 1-1000 columns by 1-500 rows.")
  if (resume) {
    return {
      threadId,
      terminalId,
      resume: true,
      cols: dims.cols,
      rows: dims.rows,
      maxHistoryBytes: MAX_HISTORY_BYTES,
      stopOnSettle: true,
    }
  }
  if (!isValidCwd(cwd)) throw new Error("Invalid cwd.")
  if (worktreePath !== null && worktreePath !== undefined) {
    if (!isValidCwd(worktreePath) || worktreePath !== cwd) {
      throw new Error("Worktree path mismatch.")
    }
  }
  const payload = {
    threadId,
    terminalId,
    cwd,
    cols: dims.cols,
    rows: dims.rows,
    maxHistoryBytes: MAX_HISTORY_BYTES,
    stopOnSettle: true,
  }
  if (worktreePath) payload.worktreePath = worktreePath
  return payload
}

export function buildObservePayload({ threadId, terminalId }) {
  if (!isValidId(threadId, 256)) throw new Error("Invalid threadId.")
  if (!isValidId(terminalId, 128)) throw new Error("Invalid terminalId.")
  return { threadId, terminalId, maxHistoryBytes: MAX_HISTORY_BYTES }
}

export function buildWritePayload({ threadId, terminalId, expectedPid, data }) {
  if (!isValidId(threadId, 256)) throw new Error("Invalid threadId.")
  if (!isValidId(terminalId, 128)) throw new Error("Invalid terminalId.")
  if (!Number.isInteger(expectedPid) || expectedPid <= 0) {
    throw new Error("Terminal process is not running.")
  }
  if (typeof data !== "string" || data.length === 0) {
    throw new Error("Terminal input cannot be empty.")
  }
  if (data.length > MAX_WRITE_UNITS) {
    throw new Error("Terminal input exceeds the 65,536-unit write limit.")
  }
  return { threadId, terminalId, expectedPid, data }
}

export function buildResizePayload({ threadId, terminalId, cols, rows }) {
  if (!isValidId(threadId, 256)) throw new Error("Invalid threadId.")
  if (!isValidId(terminalId, 128)) throw new Error("Invalid terminalId.")
  const dims = clampDimensions(cols, rows)
  if (!dims) throw new Error("Terminal size must be 1-1000 columns by 1-500 rows.")
  return { threadId, terminalId, cols: dims.cols, rows: dims.rows }
}

export function buildSessionPayload({ threadId, terminalId }) {
  if (!isValidId(threadId, 256)) throw new Error("Invalid threadId.")
  if (!isValidId(terminalId, 128)) throw new Error("Invalid terminalId.")
  return { threadId, terminalId }
}

export function describeError(error) {
  if (!error) return "Terminal request failed."
  if (typeof error === "string") return error
  const inner = error?.cause?.[0]?.error ?? error
  if (inner?._tag === "EnvironmentAuthorizationError") {
    return inner.message || `Permission denied (${inner.requiredScope ?? "terminal:operate"}).`
  }
  if (inner?._tag === "TerminalProcessChangedError") {
    return "The shell process changed or exited. Reattach or open a new terminal."
  }
  if (inner?._tag === "TerminalNotRunningError") {
    return "Terminal is not running or the 4-session limit was reached."
  }
  if (inner?._tag === "TerminalSessionLookupError") {
    return "Terminal session was not found or its workspace changed."
  }
  if (typeof inner?.message === "string" && inner.message) return inner.message
  return "Terminal operation failed."
}

export function isSessionMissingError(error) {
  const inner = error?.cause?.[0]?.error ?? error
  return inner?._tag === "TerminalSessionLookupError" ||
    (typeof error === "string" && error.includes("TerminalSessionLookupError"))
}

export function isProcessChangedError(error) {
  const inner = error?.cause?.[0]?.error ?? error
  return inner?._tag === "TerminalProcessChangedError" ||
    (typeof error === "string" && error.includes("TerminalProcessChangedError"))
}

/**
 * Bounded, escape-safe VT stream buffer.
 * Handles CR/LF, backspace, tab, basic erase CSI (J/K) and cursor moves (C/D/G),
 * while stripping SGR, OSC (e.g. clipboard/title), DCS/APC/PM/SOS, C0/C1, and bidi controls,
 * even when escape sequences are split across chunks.
 */
export class TerminalBuffer {
  #lines = [""]
  #cursorLine = 0
  #cursorCol = 0
  #state = "ground"
  #csi = ""
  #truncated = false
  #maxLines
  #maxChars
  #maxLineChars

  constructor({
    maxLines = MAX_DISPLAY_LINES,
    maxChars = MAX_DISPLAY_CHARS,
    maxLineChars = MAX_LINE_CHARS,
  } = {}) {
    this.#maxLines = maxLines
    this.#maxChars = maxChars
    this.#maxLineChars = maxLineChars
  }

  clear() {
    this.#lines = [""]
    this.#cursorLine = 0
    this.#cursorCol = 0
    this.#state = "ground"
    this.#csi = ""
    this.#truncated = false
  }

  get truncated() {
    return this.#truncated
  }

  get lineCount() {
    return this.#lines.length
  }

  text() {
    return this.#lines.join("\n")
  }

  append(chunk) {
    if (typeof chunk !== "string" || chunk.length === 0) return
    const clean = chunk.replace(BIDI_CONTROLS, "")
    let run = ""
    const flushRun = () => {
      if (!run) return
      this.#writeText(run)
      run = ""
    }

    for (let i = 0; i < clean.length; i += 1) {
      const ch = clean[i]
      const code = ch.charCodeAt(0)

      if (this.#state === "osc") {
        if (code === 0x07 || code === 0x9c || code === 0x18 || code === 0x1a) {
          this.#state = "ground"
        } else if (code === 0x1b) {
          this.#state = "osc_escape"
        }
        continue
      }
      if (this.#state === "osc_escape") {
        if (ch === "\\") {
          this.#state = "ground"
          continue
        }
        if (code === 0x1b) continue
        this.#state = "escape"
      }

      if (this.#state === "control_string") {
        if (code === 0x9c || code === 0x18 || code === 0x1a) {
          this.#state = "ground"
        } else if (code === 0x1b) {
          this.#state = "control_escape"
        }
        continue
      }
      if (this.#state === "control_escape") {
        if (ch === "\\") {
          this.#state = "ground"
          continue
        }
        if (code === 0x1b) continue
        this.#state = "escape"
      }

      if (this.#state === "escape") {
        if (code === 0x1b) continue
        if (ch === "[") {
          this.#state = "csi"
          this.#csi = ""
        } else if (ch === "]") {
          this.#state = "osc"
        } else if (ch === "P" || ch === "X" || ch === "^" || ch === "_") {
          this.#state = "control_string"
        } else if (ch === "c") {
          this.clear()
        } else if (code >= 0x20 && code <= 0x2f) {
          this.#state = "escape_intermediate"
        } else if ((code >= 0x30 && code <= 0x7e) || code === 0x18 || code === 0x1a) {
          this.#state = "ground"
        }
        continue
      }

      if (this.#state === "escape_intermediate") {
        if (code === 0x1b) this.#state = "escape"
        else if (code === 0x18 || code === 0x1a || (code >= 0x30 && code !== 0x7f)) {
          this.#state = "ground"
        }
        continue
      }

      if (this.#state === "csi") {
        if (code === 0x1b) {
          this.#state = "escape"
          this.#csi = ""
          continue
        }
        if (code === 0x18 || code === 0x1a) {
          this.#state = "ground"
          this.#csi = ""
          continue
        }
        if (code === 0x08 || code === 0x09 || code === 0x0a || code === 0x0d) {
          this.#applyControl(code)
          continue
        }
        if (code >= 0x40 && code <= 0x7e) {
          this.#applyCsi(this.#csi, ch)
          this.#state = "ground"
          this.#csi = ""
          continue
        }
        if (code >= 0x20 && code <= 0x3f && this.#csi.length < 64) {
          this.#csi += ch
        }
        continue
      }

      // Ground state
      if (code === 0x1b) {
        flushRun()
        this.#state = "escape"
      } else if (code === 0x9b) {
        flushRun()
        this.#state = "csi"
        this.#csi = ""
      } else if (code === 0x9d) {
        flushRun()
        this.#state = "osc"
      } else if (code === 0x90 || code === 0x98 || code === 0x9e || code === 0x9f) {
        flushRun()
        this.#state = "control_string"
      } else if (code === 0x08 || code === 0x09 || code === 0x0a || code === 0x0d) {
        flushRun()
        this.#applyControl(code)
      } else if (code < 0x20 || code === 0x7f || (code >= 0x80 && code <= 0x9f)) {
        flushRun()
      } else {
        run += ch
      }
    }

    flushRun()
    this.#enforceBounds()
  }

  #applyControl(code) {
    if (code === 0x0a) {
      this.#cursorLine += 1
      if (this.#cursorLine >= this.#lines.length) {
        this.#lines.push("")
      }
      this.#cursorCol = 0
    } else if (code === 0x0d) {
      this.#cursorCol = 0
    } else if (code === 0x08) {
      if (this.#cursorCol > 0) this.#cursorCol -= 1
    } else if (code === 0x09) {
      const spaces = TAB_SIZE - (this.#cursorCol % TAB_SIZE)
      this.#writeText(" ".repeat(spaces))
    }
  }

  #applyCsi(params, final) {
    if (params.startsWith("?") || params.startsWith(">") || params.startsWith("!")) return
    const first = Number.parseInt(params.split(";")[0] || "0", 10)
    const count = Number.isFinite(first) ? first : 0
    if (final === "J") {
      if (count === 2 || count === 3) {
        this.#lines = [""]
        this.#cursorLine = 0
        this.#cursorCol = 0
      } else if (count === 0) {
        const line = this.#lines[this.#cursorLine] ?? ""
        this.#lines[this.#cursorLine] = line.slice(0, this.#cursorCol)
        this.#lines.length = this.#cursorLine + 1
      }
    } else if (final === "K") {
      const line = this.#lines[this.#cursorLine] ?? ""
      if (count === 0) {
        this.#lines[this.#cursorLine] = line.slice(0, this.#cursorCol)
      } else if (count === 1) {
        const prefix = " ".repeat(Math.min(this.#cursorCol, line.length))
        this.#lines[this.#cursorLine] = prefix + line.slice(this.#cursorCol)
      } else if (count === 2) {
        this.#lines[this.#cursorLine] = ""
        this.#cursorCol = 0
      }
    } else if (final === "G") {
      const target = Math.max(0, (count || 1) - 1)
      this.#cursorCol = Math.min(target, this.#maxLineChars)
    } else if (final === "C") {
      this.#cursorCol = Math.min(this.#maxLineChars, this.#cursorCol + Math.max(1, count || 1))
    } else if (final === "D") {
      this.#cursorCol = Math.max(0, this.#cursorCol - Math.max(1, count || 1))
    }
  }

  #writeText(text) {
    const line = this.#lines[this.#cursorLine] ?? ""
    if (this.#cursorCol >= this.#maxLineChars) return
    const room = this.#maxLineChars - this.#cursorCol
    const clipped = text.length > room ? text.slice(0, room) : text
    if (this.#cursorCol >= line.length) {
      const pad = this.#cursorCol > line.length ? " ".repeat(this.#cursorCol - line.length) : ""
      this.#lines[this.#cursorLine] = line + pad + clipped
    } else {
      const before = line.slice(0, this.#cursorCol)
      const after = line.slice(this.#cursorCol + clipped.length)
      this.#lines[this.#cursorLine] = before + clipped + after
    }
    this.#cursorCol += clipped.length
  }

  #enforceBounds() {
    if (this.#lines.length > this.#maxLines) {
      const excess = this.#lines.length - this.#maxLines
      this.#lines.splice(0, excess)
      this.#cursorLine = Math.max(0, this.#cursorLine - excess)
      this.#truncated = true
    }
    let total = 0
    for (let i = 0; i < this.#lines.length; i += 1) {
      total += this.#lines[i].length + (i > 0 ? 1 : 0)
    }
    while (total > this.#maxChars && this.#lines.length > 1) {
      const removed = this.#lines.shift()
      total -= removed.length + 1
      this.#cursorLine = Math.max(0, this.#cursorLine - 1)
      this.#truncated = true
    }
    if (this.#lines.length === 1 && this.#lines[0].length > this.#maxChars) {
      const cut = this.#lines[0].length - this.#maxChars
      this.#lines[0] = this.#lines[0].slice(cut)
      this.#cursorCol = Math.max(0, this.#cursorCol - cut)
      this.#truncated = true
    }
  }
}

function el(doc, tag, className, text) {
  const node = doc.createElement(tag)
  if (className) node.className = className
  if (text !== undefined) node.textContent = text
  return node
}

function shortPath(cwd) {
  if (!cwd || cwd === "/") return cwd || ""
  const parts = cwd.split("/").filter(Boolean)
  return parts.length > 2 ? "…/" + parts.slice(-2).join("/") : cwd
}

export const panel = {
  id: "terminal",
  label: "Terminal",

  available(context) {
    if (!context || !isValidId(context.threadId, 256) || !isValidCwd(context.cwd)) return false
    const { canRead, canOperate } = permissionsFor(context)
    return canRead && canOperate
  },

  mount(element, context) {
    const doc = element.ownerDocument ?? globalThis.document
    const perms = permissionsFor(context)
    const contextProblem = validateContext(context)
    const buffer = new TerminalBuffer()

    let disposed = false
    let generation = 0
    let metaUnsub = null
    let streamUnsub = null
    let follow = true
    let resizeObserver = null
    let resizeTimer = null
    let manualSize = false

    let state = {
      phase: !perms.canRead && !perms.canOperate ? "unauthorized" : contextProblem ? "error" : "idle",
      error: !perms.canRead && !perms.canOperate
        ? "This session does not grant terminal access."
        : contextProblem,
      active: null, // { terminalId, mode, status, pid, label, exitCode, exitSignal, sequence, cols, rows, busy }
      sessions: new Map(), // terminalId -> summary from subscribeTerminalMetadata
      confirmingClose: false,
      pendingWrite: false,
      pendingClose: false,
      pendingClear: false,
      pendingResize: false,
    }

    const root = el(doc, "section", "terminal-panel")
    root.dataset.panel = "terminal"
    root.setAttribute("aria-label", "Terminal")

    const header = el(doc, "header", "terminal-header")
    const heading = el(doc, "div", "terminal-heading")
    const title = el(doc, "strong", "terminal-title", "Terminal")
    const status = el(doc, "span", "terminal-status")
    status.setAttribute("role", "status")
    const cwdNode = el(doc, "bdi", "terminal-cwd", shortPath(context?.cwd ?? ""))
    if (context?.cwd) cwdNode.title = context.cwd
    heading.append(title, status, cwdNode)

    const actions = el(doc, "div", "terminal-actions")
    const openBtn = el(doc, "button", "terminal-btn terminal-btn-primary", "Open terminal")
    openBtn.type = "button"
    openBtn.dataset.action = "open"
    const reconnectBtn = el(doc, "button", "terminal-btn", "Reconnect")
    reconnectBtn.type = "button"
    reconnectBtn.dataset.action = "reconnect"
    const copyBtn = el(doc, "button", "terminal-btn", "Copy")
    copyBtn.type = "button"
    copyBtn.dataset.action = "copy"
    const clearBtn = el(doc, "button", "terminal-btn", "Clear")
    clearBtn.type = "button"
    clearBtn.dataset.action = "clear"
    const closeBtn = el(doc, "button", "terminal-btn terminal-btn-danger", "Close")
    closeBtn.type = "button"
    closeBtn.dataset.action = "close"
    actions.append(openBtn, reconnectBtn, copyBtn, clearBtn, closeBtn)
    header.append(heading, actions)

    const confirmBar = el(doc, "div", "terminal-confirm")
    confirmBar.setAttribute("role", "alertdialog")
    confirmBar.setAttribute("aria-label", "Confirm closing terminal")
    const confirmText = el(doc, "span", "", "Close this terminal session? Any running process will stop.")
    const confirmCloseBtn = el(doc, "button", "terminal-btn terminal-btn-danger", "Close terminal")
    confirmCloseBtn.type = "button"
    confirmCloseBtn.dataset.action = "confirm-close"
    const cancelCloseBtn = el(doc, "button", "terminal-btn", "Cancel")
    cancelCloseBtn.type = "button"
    cancelCloseBtn.dataset.action = "cancel-close"
    confirmBar.append(confirmText, confirmCloseBtn, cancelCloseBtn)

    const banner = el(doc, "div", "terminal-banner")
    banner.setAttribute("role", "alert")

    const sessionsBar = el(doc, "div", "terminal-sessions")
    sessionsBar.setAttribute("aria-label", "Existing terminal sessions")

    const resizeBar = el(doc, "div", "terminal-resize")
    const colsLabel = el(doc, "label", "terminal-size-field", "Cols ")
    const colsInput = el(doc, "input")
    colsInput.type = "number"
    colsInput.min = "1"
    colsInput.max = "1000"
    colsInput.value = String(DEFAULT_COLS)
    colsInput.dataset.field = "cols"
    colsInput.setAttribute("aria-label", "Terminal columns")
    colsLabel.append(colsInput)
    const rowsLabel = el(doc, "label", "terminal-size-field", "Rows ")
    const rowsInput = el(doc, "input")
    rowsInput.type = "number"
    rowsInput.min = "1"
    rowsInput.max = "500"
    rowsInput.value = String(DEFAULT_ROWS)
    rowsInput.dataset.field = "rows"
    rowsInput.setAttribute("aria-label", "Terminal rows")
    rowsLabel.append(rowsInput)
    const applySizeBtn = el(doc, "button", "terminal-btn", "Resize")
    applySizeBtn.type = "button"
    applySizeBtn.dataset.action = "apply-size"
    const fitSizeBtn = el(doc, "button", "terminal-btn", "Fit")
    fitSizeBtn.type = "button"
    fitSizeBtn.dataset.action = "fit-size"
    resizeBar.append(colsLabel, rowsLabel, applySizeBtn, fitSizeBtn)

    const viewport = el(doc, "div", "terminal-viewport")
    const output = el(doc, "pre", "terminal-output")
    output.setAttribute("role", "log")
    output.setAttribute("aria-label", "Terminal output")
    output.setAttribute("aria-live", "off")
    output.tabIndex = 0
    const emptyNode = el(doc, "p", "terminal-empty")
    const jumpBtn = el(doc, "button", "terminal-jump", "Jump to bottom")
    jumpBtn.type = "button"
    jumpBtn.dataset.action = "jump-bottom"
    viewport.append(output, emptyNode, jumpBtn)

    const truncatedNode = el(
      doc,
      "p",
      "terminal-truncated",
      "Showing the most recent output (display buffer limit reached).",
    )

    const composer = el(doc, "form", "terminal-composer")
    const keysBar = el(doc, "div", "terminal-keys")
    keysBar.setAttribute("role", "toolbar")
    keysBar.setAttribute("aria-label", "Terminal control keys")
    const keyButtons = []
    for (const [keyId, spec] of Object.entries(CONTROL_KEYS)) {
      const btn = el(doc, "button", "terminal-key", spec.label)
      btn.type = "button"
      btn.dataset.key = keyId
      btn.title = spec.title
      btn.setAttribute("aria-label", spec.title)
      btn.onclick = () => sendInput(spec.data)
      keyButtons.push(btn)
      keysBar.append(btn)
    }

    const inputRow = el(doc, "div", "terminal-input-row")
    const input = el(doc, "textarea", "terminal-input")
    input.rows = 1
    input.setAttribute("aria-label", "Terminal input")
    input.placeholder = "Enter command or text…"
    input.autocomplete = "off"
    input.setAttribute("autocapitalize", "none")
    input.spellcheck = false
    const sendRawBtn = el(doc, "button", "terminal-btn", "Send text")
    sendRawBtn.type = "button"
    sendRawBtn.dataset.action = "send-raw"
    const sendLineBtn = el(doc, "button", "terminal-btn terminal-btn-primary", "Run")
    sendLineBtn.type = "button"
    sendLineBtn.dataset.action = "send-line"
    inputRow.append(input, sendRawBtn, sendLineBtn)
    composer.append(keysBar, inputRow)

    root.append(header, confirmBar, banner, sessionsBar, resizeBar, viewport, truncatedNode, composer)
    element.replaceChildren(root)

    function isAlive() {
      if (disposed) return false
      if (!context.current()) {
        teardown("Session or thread context changed.")
        return false
      }
      return true
    }

    function stopStream() {
      const unsub = streamUnsub
      streamUnsub = null
      if (unsub) {
        try {
          unsub()
        } catch {}
      }
    }

    function teardown(reason) {
      if (disposed) return
      disposed = true
      generation += 1
      clearTimeout(resizeTimer)
      resizeObserver?.disconnect()
      resizeObserver = null
      const meta = metaUnsub
      metaUnsub = null
      if (meta) {
        try {
          meta()
        } catch {}
      }
      stopStream()
      buffer.clear()
      state.sessions.clear()
      state.active = null
      state.confirmingClose = false
      input.value = ""
      if (reason) {
        state.phase = "error"
        state.error = reason
        render()
      } else {
        output.textContent = ""
      }
    }

    function statusText() {
      const active = state.active
      if (state.phase === "unauthorized") return "Permission denied"
      if (state.phase === "attaching") return "Connecting…"
      if (state.phase === "detached") return "Detached"
      if (!active) return perms.canOperate ? "Ready" : "Read only"
      if (active.status === "running") {
        const parts = [active.mode === "observe" ? "Observing" : "Running", active.label || "sh"]
        if (active.pid) parts.push("PID " + active.pid)
        if (active.busy) parts.push("busy")
        return parts.join(" · ")
      }
      if (active.status === "exited") {
        if (active.exitSignal != null) return `Exited (signal ${active.exitSignal})`
        if (active.exitCode != null) return `Exited (${active.exitCode})`
        return "Exited"
      }
      return "Ready"
    }

    function renderSessions() {
      const entries = [...state.sessions.values()].filter(
        item => item.terminalId !== state.active?.terminalId,
      )
      sessionsBar.hidden = entries.length === 0 || !perms.canRead
      if (sessionsBar.hidden) {
        sessionsBar.replaceChildren()
        return
      }
      const label = el(doc, "span", "terminal-sessions-label", "Thread terminals:")
      const buttons = entries.map(item => {
        const actionWord = perms.canOperate ? "Attach" : "Observe"
        const exitInfo = item.status === "exited" && item.exitCode != null ? ` (${item.exitCode})` : ""
        const text = `${actionWord} ${item.label || "sh"} · ${item.status}${exitInfo}`
        const btn = el(doc, "button", "terminal-btn terminal-session-chip", text)
        btn.type = "button"
        btn.dataset.action = "attach-session"
        btn.dataset.terminalId = item.terminalId
        btn.disabled = state.phase === "attaching"
        btn.onclick = () => attachSession(item.terminalId, { resume: true })
        return btn
      })
      sessionsBar.replaceChildren(label, ...buttons)
    }

    function syncScroll() {
      if (follow) {
        output.scrollTop = output.scrollHeight
      }
      const nearBottom = output.scrollHeight - output.scrollTop - output.clientHeight < 24
      jumpBtn.hidden = follow || nearBottom || !output.textContent
    }

    function render() {
      const active = state.active
      const running = active?.status === "running"
      const attached = state.phase === "attached" && Boolean(active)
      const writable = attached && running && active.mode === "attach" && perms.canOperate &&
        Number.isInteger(active.pid) && active.pid > 0

      status.textContent = statusText()
      status.dataset.status = active?.status ?? state.phase

      banner.hidden = !state.error
      banner.textContent = state.error ?? ""

      openBtn.hidden = !perms.canOperate || state.phase === "unauthorized" || Boolean(contextProblem) ||
        state.phase === "attaching" || (attached && running)
      openBtn.disabled = state.phase === "attaching"

      reconnectBtn.hidden = !active || state.phase !== "detached" ||
        (!perms.canOperate && !perms.canRead)
      reconnectBtn.disabled = state.phase === "attaching"

      const text = buffer.text()
      copyBtn.hidden = !text
      clearBtn.hidden = !attached || active.mode !== "attach" || !perms.canOperate
      clearBtn.disabled = state.pendingClear || state.pendingClose
      closeBtn.hidden = !active || !perms.canOperate || (state.phase !== "attached" && state.phase !== "detached")
      closeBtn.disabled = state.pendingClose

      confirmBar.hidden = !state.confirmingClose || closeBtn.hidden
      confirmCloseBtn.disabled = state.pendingClose
      cancelCloseBtn.disabled = state.pendingClose

      resizeBar.hidden = !writable
      applySizeBtn.disabled = !writable || state.pendingResize
      fitSizeBtn.disabled = !writable || state.pendingResize
      if (active && doc.activeElement !== colsInput && doc.activeElement !== rowsInput) {
        colsInput.value = String(active.cols ?? DEFAULT_COLS)
        rowsInput.value = String(active.rows ?? DEFAULT_ROWS)
      }

      output.textContent = text
      output.hidden = !active && !text
      if (!active && !text) {
        emptyNode.hidden = false
        emptyNode.textContent = state.phase === "unauthorized"
          ? "Grant terminal access when pairing to open a shell in this workspace."
          : state.phase === "attaching"
            ? "Starting terminal session…"
            : perms.canOperate
              ? "Select Open terminal to start a shell in this thread’s workspace."
              : "No active terminal output."
      } else if (active && !text) {
        emptyNode.hidden = false
        emptyNode.textContent = state.phase === "attaching"
          ? "Connecting to terminal…"
          : running ? "Shell ready." : "Terminal exited with no output."
      } else {
        emptyNode.hidden = true
        emptyNode.textContent = ""
      }

      truncatedNode.hidden = !buffer.truncated
      composer.hidden = !writable
      sendLineBtn.disabled = !writable || state.pendingWrite
      sendRawBtn.disabled = !writable || state.pendingWrite || input.value.length === 0
      for (const btn of keyButtons) btn.disabled = !writable || state.pendingWrite

      renderSessions()
      syncScroll()
    }

    function computeFitSize() {
      const width = viewport.clientWidth || root.clientWidth
      const height = viewport.clientHeight
      if (!width || !height) return null
      const cols = Math.max(20, Math.min(1000, Math.floor((width - 24) / 8.4)))
      const rows = Math.max(6, Math.min(500, Math.floor((height - 20) / 19)))
      return { cols, rows }
    }

    function startMetadataSubscription() {
      if (!perms.canRead || contextProblem || !isAlive()) return
      const gen = generation
      try {
        metaUnsub = context.subscribe(
          "subscribeTerminalMetadata",
          {},
          chunk => {
            if (gen !== generation || !isAlive() || !chunk || typeof chunk !== "object") return
            if (chunk.type === "snapshot" && Array.isArray(chunk.terminals)) {
              state.sessions.clear()
              for (const item of chunk.terminals) {
                if (item?.threadId === context.threadId && item?.cwd === context.cwd &&
                    isValidId(item.terminalId, 128)) {
                  state.sessions.set(item.terminalId, item)
                }
              }
              renderSessions()
            } else if (chunk.type === "upsert" && chunk.terminal) {
              const item = chunk.terminal
              if (item.threadId === context.threadId && item.cwd === context.cwd &&
                  isValidId(item.terminalId, 128)) {
                state.sessions.set(item.terminalId, item)
                renderSessions()
              }
            } else if (chunk.type === "remove" && chunk.threadId === context.threadId &&
                typeof chunk.terminalId === "string") {
              state.sessions.delete(chunk.terminalId)
              if (state.active?.terminalId === chunk.terminalId) {
                stopStream()
                state.active = null
                state.phase = "idle"
                state.confirmingClose = false
              }
              render()
            }
          },
          error => {
            if (gen !== generation || disposed) return
            metaUnsub = null
            if (!state.error) {
              state.error = describeError(error)
              render()
            }
          },
        )
      } catch (error) {
        state.error = describeError(error)
        render()
      }
    }

    function attachSession(terminalId, { resume }) {
      if (!isAlive()) return
      const mode = perms.canOperate ? "attach" : perms.canRead ? "observe" : null
      if (!mode) {
        state.phase = "unauthorized"
        state.error = "This session does not grant terminal access."
        render()
        return
      }
      if (!resume && !perms.canOperate) {
        state.error = "Opening a new shell requires terminal:operate permission."
        render()
        return
      }
      if (!isValidId(terminalId, 128)) {
        state.error = "Invalid terminal identifier."
        render()
        return
      }

      stopStream()
      const gen = ++generation
      const fit = manualSize ? null : computeFitSize()
      const requestedCols = clampDimensions(colsInput.value, rowsInput.value)?.cols ?? DEFAULT_COLS
      const requestedRows = clampDimensions(colsInput.value, rowsInput.value)?.rows ?? DEFAULT_ROWS
      const cols = fit?.cols ?? requestedCols
      const rows = fit?.rows ?? requestedRows

      let tag, payload
      try {
        if (mode === "observe") {
          tag = "terminal.observe"
          payload = buildObservePayload({ threadId: context.threadId, terminalId })
        } else {
          tag = "terminal.attach"
          payload = buildAttachPayload({
            threadId: context.threadId,
            terminalId,
            cwd: context.cwd,
            worktreePath: expectedWorktree(context),
            resume,
            cols,
            rows,
          })
        }
      } catch (error) {
        state.error = describeError(error)
        render()
        return
      }

      state.phase = "attaching"
      state.error = null
      state.confirmingClose = false
      state.active = {
        terminalId,
        mode,
        status: "running",
        pid: null,
        label: "sh",
        exitCode: null,
        exitSignal: null,
        sequence: null,
        cols,
        rows,
        busy: false,
      }
      if (!resume) buffer.clear()
      render()

      try {
        streamUnsub = context.subscribe(
          tag,
          payload,
          chunk => {
            if (gen !== generation || !isAlive()) return
            handleStreamChunk(terminalId, chunk)
          },
          error => {
            if (gen !== generation || disposed) return
            streamUnsub = null
            if (!context.current()) {
              teardown("Session or thread context changed.")
              return
            }
            if (state.active?.terminalId !== terminalId) return
            state.active.pid = null
            if (isSessionMissingError(error)) {
              state.sessions.delete(terminalId)
              state.active = null
              state.phase = "idle"
            } else {
              state.phase = "detached"
            }
            state.confirmingClose = false
            state.error = describeError(error)
            render()
          },
        )
      } catch (error) {
        if (gen !== generation || disposed) return
        state.active = null
        state.phase = "idle"
        state.error = describeError(error)
        render()
      }
    }

    function handleStreamChunk(terminalId, chunk) {
      if (!chunk || typeof chunk !== "object") return
      const active = state.active
      if (!active || active.terminalId !== terminalId) return

      if (chunk.type === "snapshot" || chunk.type === "restarted") {
        if (chunk.type === "restarted" &&
            (chunk.threadId !== context.threadId || chunk.terminalId !== terminalId)) {
          return
        }
        const snap = chunk.snapshot
        if (!snap || typeof snap !== "object") return
        const tree = expectedWorktree(context)
        if (snap.threadId !== context.threadId || snap.terminalId !== terminalId ||
            snap.cwd !== context.cwd || (snap.worktreePath ?? null) !== tree) {
          stopStream()
          state.active = null
          state.phase = "error"
          state.error = "Terminal snapshot did not match the current thread workspace."
          render()
          return
        }
        buffer.clear()
        if (typeof snap.history === "string" && snap.history.length > 0) {
          buffer.append(snap.history)
        }
        active.status = snap.status === "exited" ? "exited" : "running"
        active.pid = active.status === "running" && Number.isInteger(snap.pid) && snap.pid > 0
          ? snap.pid
          : null
        active.label = typeof snap.label === "string" && snap.label ? snap.label : "sh"
        active.exitCode = Number.isInteger(snap.exitCode) ? snap.exitCode : null
        active.exitSignal = Number.isInteger(snap.exitSignal) ? snap.exitSignal : null
        active.sequence = Number.isSafeInteger(snap.sequence) ? snap.sequence : null
        if (Number.isInteger(snap.cols)) active.cols = snap.cols
        if (Number.isInteger(snap.rows)) active.rows = snap.rows
        state.phase = "attached"
        state.error = null
        follow = true
        render()
        return
      }

      if (chunk.threadId !== undefined && chunk.threadId !== context.threadId) return
      if (chunk.terminalId !== undefined && chunk.terminalId !== terminalId) return

      if (chunk.type === "output") {
        if (Number.isSafeInteger(chunk.sequence)) {
          if (active.sequence !== null && chunk.sequence <= active.sequence) return
          active.sequence = chunk.sequence
        }
        if (typeof chunk.data === "string" && chunk.data.length > 0) {
          buffer.append(chunk.data)
          render()
        }
      } else if (chunk.type === "activity") {
        if (typeof chunk.label === "string" && chunk.label) active.label = chunk.label
        active.busy = Boolean(chunk.hasRunningSubprocess)
        render()
      } else if (chunk.type === "cleared") {
        if (Number.isSafeInteger(chunk.sequence)) active.sequence = chunk.sequence
        buffer.clear()
        render()
      } else if (chunk.type === "exited") {
        active.status = "exited"
        active.pid = null
        active.busy = false
        active.exitCode = Number.isInteger(chunk.exitCode) ? chunk.exitCode : null
        active.exitSignal = Number.isInteger(chunk.exitSignal) ? chunk.exitSignal : null
        state.confirmingClose = false
        render()
      } else if (chunk.type === "closed") {
        stopStream()
        state.sessions.delete(terminalId)
        state.active = null
        state.phase = "idle"
        state.confirmingClose = false
        buffer.clear()
        context.notice?.("Terminal closed.")
        render()
      } else if (chunk.type === "error") {
        active.pid = null
        state.phase = "detached"
        state.error = "Terminal stream interrupted."
        render()
      }
    }

    async function sendInput(data, { clearInput = false } = {}) {
      if (!isAlive() || !perms.canOperate) return false
      const active = state.active
      if (!active || state.phase !== "attached" || active.status !== "running" ||
          !Number.isInteger(active.pid) || active.pid <= 0 || state.pendingWrite) {
        return false
      }
      let payload
      try {
        payload = buildWritePayload({
          threadId: context.threadId,
          terminalId: active.terminalId,
          expectedPid: active.pid,
          data,
        })
      } catch (error) {
        state.error = describeError(error)
        render()
        return false
      }
      const gen = generation
      const pid = active.pid
      state.pendingWrite = true
      state.error = null
      render()
      try {
        await context.request("terminal.write", payload)
        if (gen !== generation || !isAlive()) return false
        if (clearInput) input.value = ""
        follow = true
        return true
      } catch (error) {
        if (gen !== generation || disposed) return false
        if (isProcessChangedError(error) && state.active?.pid === pid) {
          state.active.pid = null
          state.active.status = "exited"
        }
        state.error = describeError(error)
        return false
      } finally {
        if (gen === generation && !disposed) {
          state.pendingWrite = false
          render()
          if (!composer.hidden) input.focus?.()
        }
      }
    }

    async function applyResize(cols, rows, { manual = true } = {}) {
      if (!isAlive() || !perms.canOperate) return false
      const active = state.active
      if (!active || state.phase !== "attached" || active.status !== "running") return false
      let payload
      try {
        payload = buildResizePayload({
          threadId: context.threadId,
          terminalId: active.terminalId,
          cols,
          rows,
        })
      } catch (error) {
        state.error = describeError(error)
        render()
        return false
      }
      if (manual) manualSize = true
      if (active.cols === payload.cols && active.rows === payload.rows) return true
      const gen = generation
      state.pendingResize = true
      state.error = null
      render()
      try {
        await context.request("terminal.resize", payload)
        if (gen !== generation || !isAlive()) return false
        if (state.active?.terminalId === payload.terminalId) {
          state.active.cols = payload.cols
          state.active.rows = payload.rows
        }
        return true
      } catch (error) {
        if (gen !== generation || disposed) return false
        state.error = describeError(error)
        return false
      } finally {
        if (gen === generation && !disposed) {
          state.pendingResize = false
          render()
        }
      }
    }

    async function clearTerminal() {
      if (!isAlive() || !perms.canOperate) return
      const active = state.active
      if (!active || state.phase !== "attached" || state.pendingClear) return
      const gen = generation
      const terminalId = active.terminalId
      state.pendingClear = true
      state.error = null
      render()
      try {
        await context.request(
          "terminal.clear",
          buildSessionPayload({ threadId: context.threadId, terminalId }),
        )
        if (gen !== generation || !isAlive()) return
        if (state.active?.terminalId === terminalId) buffer.clear()
      } catch (error) {
        if (gen !== generation || disposed) return
        state.error = describeError(error)
      } finally {
        if (gen === generation && !disposed) {
          state.pendingClear = false
          render()
        }
      }
    }

    async function closeTerminal() {
      if (!isAlive() || !perms.canOperate) return
      const active = state.active
      if (!active || !state.confirmingClose || state.pendingClose) return
      const gen = generation
      const terminalId = active.terminalId
      state.pendingClose = true
      state.error = null
      render()
      try {
        await context.request(
          "terminal.close",
          buildSessionPayload({ threadId: context.threadId, terminalId }),
        )
        if (gen !== generation || !isAlive()) return
        if (state.active?.terminalId === terminalId) {
          stopStream()
          state.sessions.delete(terminalId)
          state.active = null
          state.phase = "idle"
          state.confirmingClose = false
          buffer.clear()
          context.notice?.("Terminal closed.")
        }
      } catch (error) {
        if (gen !== generation || disposed) return
        if (isSessionMissingError(error) && state.active?.terminalId === terminalId) {
          stopStream()
          state.sessions.delete(terminalId)
          state.active = null
          state.phase = "idle"
          state.confirmingClose = false
        } else {
          state.error = describeError(error)
        }
      } finally {
        if (gen === generation && !disposed) {
          state.pendingClose = false
          render()
        }
      }
    }

    openBtn.onclick = () => {
      if (!perms.canOperate || contextProblem) return
      manualSize = false
      attachSession(newTerminalId(), { resume: false })
    }
    reconnectBtn.onclick = () => {
      if (!state.active) return
      attachSession(state.active.terminalId, { resume: true })
    }
    copyBtn.onclick = async () => {
      const text = buffer.text()
      if (!text) return
      try {
        await globalThis.navigator?.clipboard?.writeText(text)
        context.notice?.("Terminal output copied.")
      } catch {
        context.notice?.("Select output text and copy it with your keyboard.")
      }
    }
    clearBtn.onclick = () => { void clearTerminal() }
    closeBtn.onclick = () => {
      if (!perms.canOperate || !state.active) return
      state.confirmingClose = true
      render()
      cancelCloseBtn.focus?.()
    }
    cancelCloseBtn.onclick = () => {
      state.confirmingClose = false
      render()
      closeBtn.focus?.()
    }
    confirmCloseBtn.onclick = () => { void closeTerminal() }
    applySizeBtn.onclick = () => { void applyResize(colsInput.value, rowsInput.value, { manual: true }) }
    fitSizeBtn.onclick = () => {
      manualSize = false
      const fit = computeFitSize()
      if (fit) void applyResize(fit.cols, fit.rows, { manual: false })
    }
    jumpBtn.onclick = () => {
      follow = true
      syncScroll()
    }
    output.onscroll = () => {
      follow = output.scrollHeight - output.scrollTop - output.clientHeight < 24
      syncScroll()
    }
    input.oninput = () => {
      const writable = state.phase === "attached" && state.active?.status === "running" &&
        perms.canOperate && Number.isInteger(state.active.pid) && state.active.pid > 0
      sendRawBtn.disabled = !writable || state.pendingWrite || input.value.length === 0
    }
    input.onkeydown = event => {
      if (event.isComposing) return
      if (event.key === "Enter" && !event.shiftKey) {
        event.preventDefault()
        if (!event.repeat) void sendInput(input.value + "\r", { clearInput: true })
      }
    }
    composer.onsubmit = event => {
      event.preventDefault()
      void sendInput(input.value + "\r", { clearInput: true })
    }
    sendLineBtn.onclick = () => {
      void sendInput(input.value + "\r", { clearInput: true })
    }
    sendRawBtn.onclick = () => {
      if (input.value.length > 0) void sendInput(input.value, { clearInput: true })
    }

    if (typeof globalThis.ResizeObserver === "function") {
      resizeObserver = new globalThis.ResizeObserver(() => {
        if (disposed || manualSize) return
        const fit = computeFitSize()
        if (!fit || state.phase !== "attached" || state.active?.status !== "running" || !perms.canOperate) {
          return
        }
        if (fit.cols === state.active.cols && fit.rows === state.active.rows) return
        clearTimeout(resizeTimer)
        resizeTimer = setTimeout(() => {
          if (!disposed && !manualSize) void applyResize(fit.cols, fit.rows, { manual: false })
        }, 120)
      })
      resizeObserver.observe(viewport)
    }

    render()
    startMetadataSubscription()

    return () => teardown()
  },
}
