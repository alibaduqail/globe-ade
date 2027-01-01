// MCP Apps for the open thread. The app is untrusted. It runs in an opaque
// sandboxed frame, and every tool call, including one it asks for, waits for
// the person to read the exact arguments and approve it. Nothing is retried.

const PROTOCOL = "2026-01-26"
const MIME = "text/html;profile=mcp-app"
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i
const MAX_ARGUMENTS = 64 * 1024
const MAX_MESSAGE = 256 * 1024
const MAX_HTML = 512 * 1024
const MAX_SHOWN = 100_000
const MAX_TEXT = 8000
const MAX_DECLINES = 3
const MIN_HEIGHT = 160
const MAX_HEIGHT = 800
// A request from the app can move what is under the pointer.
export const ARM_DELAY = 600

const size = text => new TextEncoder().encode(text).length
const object = value => value !== null && typeof value === "object" && !Array.isArray(value)
const word = (value, limit = 256) => typeof value === "string" && value.length > 0 && value.length <= limit
const plain = value => word(value) && !/[\p{Cc}\p{Cf}]/u.test(value)

function check(ok) {
  if (!ok) throw new Error("Globe sent an unexpected answer. Nothing was retried.")
}

// Invisible characters and direction overrides can make text read as something else.
export const shown = text => text.replace(/[\p{Cf}\p{Zl}\p{Zp}\u007f-\u009f\u115f\u1160\u3164\uffa0\u{e0100}-\u{e01ef}]/gu,
  mark => `\\u{${mark.codePointAt(0).toString(16)}}`)

const printable = text => !/[^\P{Cc}\n\r\t]/u.test(text) &&
  !/[\u{e0100}-\u{e01ef}]|(?!\u200d)[\p{Cf}\p{Zl}\p{Zp}]/u.test(text)

export function readArguments(text) {
  let value
  try {
    value = JSON.parse(text)
  } catch {
    throw new Error("Arguments must be valid JSON.")
  }
  if (!object(value)) throw new Error("Arguments must be a JSON object, such as {}.")
  const json = JSON.stringify(value)
  if (size(json) > MAX_ARGUMENTS) throw new Error("Arguments are larger than 64 KiB.")
  return JSON.parse(json)
}

function readServers(value) {
  check(Array.isArray(value?.servers) && value.servers.length <= 100)
  check(value.servers.every(server => plain(server?.name) && plain(server.origin)))
  return value.servers.map(({ name, origin }) => ({ name, origin }))
}

function readApps(value) {
  check(Array.isArray(value?.apps) && value.apps.length <= 200)
  return value.apps.map(app => {
    check(app && UUID.test(app.itemId) && word(app.name) && typeof app.title === "string" && app.title.length <= 512)
    check(word(app.uri, 4096) && app.uri.startsWith("ui://") && typeof app.readOnly === "boolean" && object(app.inputSchema))
    const { itemId, name, title, uri, readOnly, inputSchema } = app
    return { itemId, name, title: title || name, uri, readOnly, inputSchema }
  })
}

const STRINGS = { text: ["text"], image: ["data", "mimeType"], audio: ["data", "mimeType"], resource_link: ["uri", "name"] }

function isBlock(block) {
  if (!object(block)) return false
  if (block.type === "resource") {
    const resource = block.resource
    return object(resource) && typeof resource.uri === "string" &&
      (typeof resource.text === "string" || typeof resource.blob === "string")
  }
  return Object.hasOwn(STRINGS, block.type) && STRINGS[block.type].every(field => typeof block[field] === "string")
}

function readResult(value) {
  check(object(value) && Array.isArray(value.content))
  return {
    content: value.content.filter(isBlock),
    ...(object(value.structuredContent) && { structuredContent: value.structuredContent }),
    ...(value.isError === true && { isError: true }),
  }
}

function readResource(value, uri) {
  const content = value?.contents?.length === 1 ? value.contents[0] : null
  check(content && content.uri === uri && content.mimeType === MIME && typeof content.text === "string")
  check(size(content.text) <= MAX_HTML)
  return { contents: [{ uri, mimeType: MIME, text: content.text }] }
}

// What a result says, as text only. Nothing in it is rendered or fetched.
export function describe(result) {
  const parts = result.content.map(block => block.type === "text" ? block.text
    : block.type === "resource_link" ? `Link, not opened: ${block.uri}`
      : block.type === "resource" ? block.resource.text ?? "Binary resource, not shown."
        : `${block.type === "image" ? "Image" : "Audio"}, not shown here.`)
  if (result.structuredContent) parts.push(JSON.stringify(result.structuredContent, null, 2))
  const text = shown(parts.join("\n\n")) || "The tool returned nothing."
  return text.length > MAX_SHOWN ? `${text.slice(0, MAX_SHOWN)}\n\nShortened.` : text
}

const uncertain = error => error?.uncertain !== false || error?.data?.orbitFailure === "unknown"
const reason = error => shown(String(error?.data?.detail || error?.message || "Globe couldn't complete the request.").slice(0, 600))

export const allowed = context => context.permissions.includes("mcp-apps:operate") &&
  context.permissions.includes("orchestration:operate") && !context.permissions.includes("guest")

export class McpApps {
  servers = null
  server = null
  apps = null
  app = null
  argumentsText = "{}"
  pending = null
  busy = false
  message = ""
  result = null
  // The open app: { tool, arguments, result, resource, initialized, asked, height }.
  frame = null
  suggestion = null
  live = true
  #context
  #changed
  #post
  #clock
  #calling = false
  #declines = 0

  constructor(context, { changed = () => {}, post = () => {}, clock = () => performance.now(), theme = () => "light" } = {}) {
    this.#context = context
    this.#changed = changed
    this.#post = post
    this.#clock = clock
    this.theme = theme
  }

  get #usable() {
    return this.live && this.#context.current() && allowed(this.#context)
  }

  #draw() {
    if (this.live) this.#changed()
  }

  #say(message) {
    this.message = message
    this.#draw()
  }

  #identity() {
    return { projectId: this.#context.projectId, threadId: this.#context.threadId }
  }

  async #run(label, work) {
    if (this.busy || this.pending || !this.#usable) return
    this.busy = true
    this.#say(label)
    try {
      await work()
    } catch (error) {
      this.message = reason(error)
    }
    this.busy = false
    this.#draw()
  }

  async #request(tag, payload) {
    const value = await this.#context.request(tag, payload)
    if (!this.#usable) throw new Error("This thread changed. Open the tool again.")
    return value
  }

  start() {
    return this.#run("Loading servers…", async () => {
      this.servers = readServers(await this.#request("orbit.mcpApps.servers", this.#identity()))
      this.server = this.servers[0]?.name ?? null
      this.message = this.servers.length ? "" :
        "No server can be used here. Globe needs an enabled HTTP MCP server for this project, with no stored credentials or extra headers."
    })
  }

  // Choosing only selects. Nothing is contacted until the tools are loaded.
  choose(server) {
    if (this.busy || server === this.server || !this.servers?.some(item => item.name === server)) return
    this.closeApp()
    this.server = server
    this.apps = this.app = this.pending = this.result = null
    this.#say("")
  }

  load() {
    const server = this.server
    if (!server || this.busy || this.pending) return
    this.closeApp()
    return this.#run("Loading tools…", async () => {
      this.apps = this.app = this.result = null
      this.apps = readApps(await this.#request("orbit.mcpApps.tools", { ...this.#identity(), server }))
      this.message = this.apps.length ? "" : "This server has no tools with an app."
    })
  }

  pick(itemId) {
    const app = this.apps?.find(item => item.itemId === itemId)
    if (this.busy || !app || app === this.app) return
    this.closeApp()
    this.app = app
    this.argumentsText = "{}"
    this.pending = this.result = null
    this.#say("")
  }

  edit(text) {
    this.argumentsText = text
    // The question on screen no longer matches what is typed.
    if (this.pending && !this.pending.fromApp) this.pending = null
    this.message = ""
    this.#draw()
  }

  #ask(app, args, fromApp, run, decline = () => {}) {
    this.pending = {
      server: this.server, origin: this.servers.find(item => item.name === this.server)?.origin ?? "",
      tool: app.name, title: app.title, readOnly: app.readOnly, json: JSON.stringify(args, null, 2),
      arguments: args, fromApp, at: this.#clock(), run, decline,
    }
    this.message = ""
    this.#draw()
  }

  review() {
    const app = this.app
    if (!app || this.busy || this.pending || !this.#usable) return
    let args
    try {
      args = readArguments(this.argumentsText)
    } catch (error) {
      return this.#say(error.message)
    }
    this.#ask(app, args, false, () => this.#open(app, args))
  }

  // The button holds the question it was drawn for. A replaced one does nothing.
  async confirm(asked) {
    if (!asked || asked !== this.pending || this.busy || !this.#usable) return
    if (asked.fromApp && this.#clock() - asked.at < ARM_DELAY) return
    this.pending = null
    await asked.run()
  }

  cancel() {
    const asked = this.pending
    if (!asked) return
    this.pending = null
    asked.decline()
    this.#say("Nothing ran.")
  }

  async #call(itemId, name, args) {
    this.#calling = true
    try {
      return readResult(await this.#request("mcpApps.callTool",
        { threadId: this.#context.threadId, itemId, name, arguments: args }))
    } catch (error) {
      if (!uncertain(error)) throw error
      throw new Error(`The tool may have run. Check before running it again. ${reason(error)}`)
    } finally {
      this.#calling = false
    }
  }

  #open(app, args) {
    this.closeApp()
    this.result = null
    return this.#run("Running the tool…", async () => {
      const result = await this.#call(app.itemId, app.name, args)
      this.result = result
      if (result.isError) {
        this.message = "The tool reported an error, so its app was not opened."
        return
      }
      this.#say("The tool ran. Opening its app…")
      let resource
      try {
        resource = readResource(await this.#request("mcpApps.readResource",
          { threadId: this.#context.threadId, itemId: app.itemId, uri: app.uri }), app.uri)
      } catch (error) {
        throw new Error(`The tool ran, but its app couldn't be opened. ${reason(error)}`)
      }
      this.#declines = 0
      this.frame = { tool: app, arguments: args, result, resource, initialize: false, initialized: false,
        height: 320 }
      this.message = ""
    })
  }

  closeApp(message) {
    const had = this.frame
    this.frame = null
    this.suggestion = null
    if (this.pending?.fromApp) this.pending = null
    if (message !== undefined) this.message = message
    if (had) this.#draw()
  }

  dismissSuggestion() {
    this.suggestion = null
    this.#draw()
  }

  // One message from the frame. The view has already checked its window and origin.
  receive(data) {
    const frame = this.frame
    if (!frame) return
    if (!this.#usable) return this.closeApp("This thread changed. Open the tool again.")
    let message
    try {
      const json = JSON.stringify(data)
      if (size(json) > MAX_MESSAGE) return
      message = JSON.parse(json)
    } catch {
      return
    }
    if (!object(message) || message.jsonrpc !== "2.0" || typeof message.method !== "string") return
    const { id, method } = message
    const params = object(message.params) ? message.params : {}
    if (id === undefined) return this.#notified(frame, method, params)
    if (!(word(id, 128) || Number.isFinite(id))) return
    if (method === "ping") return this.#respond(frame, id, {})
    if (method === "ui/initialize") return this.#initialize(frame, id)
    if (!frame.initialized) return this.#fail(frame, id, -32600, "Initialize first.")
    if (method === "tools/call") return this.#appCall(frame, id, params)
    if (method === "resources/read") {
      // Answered from the copy already read. The app can't make Globe fetch.
      return params.uri === frame.tool.uri ? this.#respond(frame, id, frame.resource)
        : this.#fail(frame, id, -32602, "Only this app's own resource can be read.")
    }
    if (method === "ui/message") return this.#suggest(frame, id, params)
    this.#fail(frame, id, -32601, "Globe doesn't support this method.")
  }

  #send(frame, message) {
    if (this.live && frame === this.frame && this.#context.current()) this.#post({ jsonrpc: "2.0", ...message })
  }

  #respond(frame, id, result) {
    this.#send(frame, { id, result })
  }

  #fail(frame, id, code, message) {
    this.#send(frame, { id, error: { code, message } })
  }

  #initialize(frame, id) {
    if (frame.initialize) return this.#fail(frame, id, -32600, "Already initialized.")
    frame.initialize = true
    this.#respond(frame, id, {
      protocolVersion: PROTOCOL,
      hostInfo: { name: "globe", version: "1" },
      hostCapabilities: { serverTools: {}, serverResources: {}, message: { text: {} } },
      hostContext: {
        theme: this.theme(), platform: "web", displayMode: "inline", availableDisplayModes: ["inline"],
        containerDimensions: { maxHeight: MAX_HEIGHT },
        toolInfo: { tool: { name: frame.tool.name, inputSchema: frame.tool.inputSchema } },
      },
    })
  }

  #notified(frame, method, params) {
    if (method === "ui/notifications/initialized" && frame.initialize && !frame.initialized) {
      frame.initialized = true
      this.#send(frame, { method: "ui/notifications/tool-input", params: { arguments: frame.arguments } })
      this.#send(frame, { method: "ui/notifications/tool-result", params: frame.result })
    } else if (method === "ui/notifications/size-changed" && Number.isFinite(params.height)) {
      const height = Math.round(Math.min(MAX_HEIGHT, Math.max(MIN_HEIGHT, params.height)))
      if (height === frame.height) return
      frame.height = height
      this.#draw()
    }
  }

  async #appCall(frame, id, params) {
    const { tool } = frame
    if (params.name !== tool.name) return this.#fail(frame, id, -32602, "An app can only call its own tool.")
    let args
    try {
      args = readArguments(JSON.stringify(params.arguments ?? {}))
    } catch (error) {
      return this.#fail(frame, id, -32602, error.message)
    }
    if (this.#declines >= MAX_DECLINES) return this.#fail(frame, id, -32000, "The person declined. Stop asking.")
    if (this.busy || this.pending || frame.asking) {
      return this.#fail(frame, id, -32000, "Another request is waiting.")
    }
    // One call at a time: asked, waiting for the person, or running.
    frame.asking = true
    let info
    try {
      info = await this.#request("mcpApps.toolInfo",
        { threadId: this.#context.threadId, itemId: tool.itemId, name: tool.name })
    } catch (error) {
      frame.asking = false
      return this.#fail(frame, id, -32000, reason(error))
    }
    frame.asking = false
    if (frame !== this.frame) return
    if (info?.callable !== true || this.busy || this.pending) {
      return this.#fail(frame, id, -32000, "This tool can't be called now.")
    }
    const app = { ...tool, readOnly: info.readOnly === true }
    this.#ask(app, args, true, async () => {
      this.#declines = 0
      await this.#run("Running the tool…", async () => {
        try {
          const result = await this.#call(tool.itemId, tool.name, args)
          this.result = result
          this.message = result.isError ? "The tool reported an error." : "The tool ran."
          this.#respond(frame, id, result)
        } catch (error) {
          this.#fail(frame, id, -32000, reason(error))
          throw error
        }
      })
    }, () => {
      this.#declines++
      this.#fail(frame, id, -32000, "The person declined this call.")
    })
  }

  // Text an app wants to send is only offered for copying. Globe never sends it.
  #suggest(frame, id, params) {
    const blocks = Array.isArray(params.content) ? params.content : [params.content]
    const text = params.role === "user" && blocks.every(block => block?.type === "text" && typeof block.text === "string")
      ? blocks.map(block => block.text).join("\n").trim() : ""
    if (!text || text.length > MAX_TEXT || !printable(text)) {
      return this.#fail(frame, id, -32602, "Only short, printable text from the user role is accepted.")
    }
    if (this.suggestion !== null) return this.#fail(frame, id, -32000, "Earlier text is still waiting.")
    this.suggestion = text
    this.#draw()
    // It has not been sent, and the app must not claim that it was.
    this.#respond(frame, id, { isError: true })
  }

  close() {
    if (this.#calling) {
      this.#context.notice("An MCP tool was still running when the panel closed. It may have completed.")
    }
    this.closeApp()
    this.live = false
    this.pending = null
  }
}

function mount(element, context) {
  const document = element.ownerDocument
  const window = document.defaultView
  const node = (tag, className, text) => {
    const made = document.createElement(tag)
    if (className) made.className = `mcp-${className}`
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

  const root = labelled(node("section", "panel"), "MCP Apps")
  const status = node("p", "message")
  status.setAttribute("role", "status")
  status.tabIndex = -1

  const ask = labelled(node("div", "confirm"), "Review this tool call")
  ask.setAttribute("role", "group")
  const question = node("h3")
  const where = node("p", "note")
  const exact = labelled(node("pre", "exact"), "Exact arguments")
  exact.tabIndex = 0
  let asked = null
  let timer
  const yes = button("Run tool", () => model.confirm(asked), "yes")
  yes.className = "primary"
  const no = button("Cancel", () => model.cancel())
  const answers = node("div", "actions")
  answers.append(yes, no)
  ask.append(question, where, exact, answers)

  const picker = node("div", "actions")
  const servers = labelled(node("select"), "MCP server")
  servers.addEventListener("change", () => model.choose(servers.value))
  const load = button("Load tools", () => model.load())
  picker.append(servers, load)
  const list = labelled(node("ul", "list"), "Tools with an app")

  const form = node("div", "form")
  const heading = node("h3")
  const input = labelled(node("textarea", "arguments"), "Tool arguments as a JSON object")
  input.rows = 5
  input.spellcheck = false
  input.maxLength = MAX_ARGUMENTS
  input.addEventListener("input", () => model.edit(input.value))
  const schema = node("details")
  const fields = node("pre", "exact")
  schema.append(node("summary", "", "Expected arguments"), fields)
  const review = button("Review call", () => model.review())
  form.append(heading, input, schema, review)

  const suggestion = node("div", "suggestion")
  const text = labelled(node("textarea", "arguments"), "Text suggested by the app")
  text.readOnly = true
  text.rows = 4
  const copy = button("Copy text", async () => {
    try {
      await window.navigator.clipboard.writeText(model.suggestion)
      context.notice("Copied. Paste it into the message box if you want to send it.")
    } catch {
      text.focus()
      text.select()
    }
  })
  const dismiss = button("Dismiss", () => model.dismissSuggestion())
  const choices = node("div", "actions")
  choices.append(copy, dismiss)
  suggestion.append(node("h3", "", "The app suggests this message. It has not been sent."), text, choices)

  const holder = node("div", "app")
  const bar = node("div", "actions")
  const name = node("h3")
  bar.append(name, button("Close app", () => model.closeApp("App closed.")))
  holder.append(bar, node("p", "note", "This app is from the server above. Don't enter passwords or keys in it."))

  const output = node("div", "output")
  const result = labelled(node("pre", "exact"), "Tool result")
  result.tabIndex = 0
  output.append(node("h3", "", "Result"), result)

  root.append(status, ask, picker, list, form, suggestion, holder, output)
  element.append(root)

  let frame = null, shownFrame = null, loads = 0, drawnServers, drawnApps, drawnResult, drawnApp

  function drawFrame() {
    if (model.frame !== shownFrame) {
      frame?.remove()
      frame = null
      shownFrame = model.frame
      if (shownFrame) {
        loads = 0
        const made = node("iframe", "frame")
        made.setAttribute("sandbox", "allow-scripts")
        made.setAttribute("referrerpolicy", "no-referrer")
        made.setAttribute("title", `App for ${shown(shownFrame.tool.title)}`)
        // A second load means the app navigated away from the checked page.
        made.addEventListener("load", () => {
          if (frame === made && ++loads > 1) model.closeApp("The app tried to leave its page, so Globe closed it.")
        })
        made.setAttribute("src", `/api/mcp-apps/frame/${shownFrame.tool.itemId}`)
        frame = made
        holder.append(made)
        name.textContent = shown(shownFrame.tool.title)
      }
    }
    holder.hidden = !shownFrame
    if (frame) frame.style.height = `${shownFrame.height}px`
  }

  function drawQuestion() {
    const next = model.pending
    if (next === asked) return
    const closing = asked && !next
    asked = next
    window.clearTimeout(timer)
    ask.hidden = !asked
    if (asked) {
      question.textContent = `${asked.fromApp ? "The app asks to run" : "Run"} ${shown(asked.title)}?`
      where.textContent = `Server ${shown(asked.server)} at ${shown(asked.origin)}. Tool ${shown(asked.tool)}. ` +
        (asked.readOnly ? "The server says it only reads." : "It may change data.")
      exact.textContent = shown(asked.json)
      yes.disabled = asked.fromApp
      if (asked.fromApp) {
        timer = window.setTimeout(() => { yes.disabled = false }, ARM_DELAY)
        if (element.hidden) context.notice("An MCP app is asking to run a tool. Open Apps to review it.")
      }
      no.focus()
    } else if (closing) {
      status.focus()
    }
  }

  function draw() {
    const { busy, pending, app } = model
    status.textContent = model.message
    if (model.servers !== drawnServers) {
      drawnServers = model.servers
      servers.replaceChildren(...(drawnServers ?? []).map(server => {
        const option = node("option", "", `${shown(server.name)} (${shown(server.origin)})`)
        option.value = server.name
        return option
      }))
    }
    picker.hidden = !drawnServers?.length
    if (model.server) servers.value = model.server
    servers.disabled = load.disabled = busy || Boolean(pending)
    if (model.apps !== drawnApps) {
      drawnApps = model.apps
      list.replaceChildren(...(drawnApps ?? []).map(item => {
        const row = node("li")
        const choose = button(shown(item.title), () => model.pick(item.itemId), "tool")
        choose.tool = item
        row.append(choose)
        return row
      }))
    }
    for (const row of list.children) {
      const choose = row.children[0]
      choose.setAttribute("aria-pressed", String(choose.tool === app))
      choose.disabled = busy || Boolean(pending)
    }
    list.hidden = !drawnApps?.length
    form.hidden = !app
    if (app !== drawnApp) {
      drawnApp = app
      heading.textContent = app ? `${shown(app.title)} (${shown(app.name)})` : ""
      fields.textContent = app ? shown(JSON.stringify(app.inputSchema, null, 2).slice(0, MAX_SHOWN)) : ""
    }
    if (input.value !== model.argumentsText) input.value = model.argumentsText
    input.readOnly = busy
    review.disabled = busy || Boolean(pending)
    suggestion.hidden = model.suggestion === null
    text.value = model.suggestion ?? ""
    output.hidden = !model.result
    if (model.result !== drawnResult) {
      drawnResult = model.result
      result.textContent = drawnResult ? describe(drawnResult) : ""
    }
    drawFrame()
    drawQuestion()
  }

  const model = new McpApps(context, {
    changed: () => draw(),
    // An opaque origin has no name to target. Only this frame's window gets it.
    post: message => frame?.contentWindow?.postMessage(message, "*"),
    theme: () => window.matchMedia?.("(prefers-color-scheme: dark)").matches ? "dark" : "light",
  })
  const receive = event => {
    if (!frame?.contentWindow || event.source !== frame.contentWindow || event.origin !== "null") return
    model.receive(event.data)
  }
  window.addEventListener("message", receive)
  ask.hidden = true
  draw()
  model.start()
  return () => {
    window.removeEventListener("message", receive)
    window.clearTimeout(timer)
    model.close()
    frame?.remove()
    frame = null
    root.remove()
  }
}

export const panel = {
  id: "mcp",
  label: "Apps",
  available: context => allowed(context),
  mount,
}
