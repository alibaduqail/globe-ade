export function el(tag, className, text) {
  const node = document.createElement(tag)
  if (className) node.className = className
  if (text !== undefined) node.textContent = text
  return node
}

function icon(name) {
  const ns = "http://www.w3.org/2000/svg"
  const svg = document.createElementNS(ns, "svg")
  svg.classList.add("icon")
  svg.setAttribute("aria-hidden", "true")
  const use = document.createElementNS(ns, "use")
  use.setAttribute("href", "/assets/icons.svg#" + name)
  svg.append(use)
  return svg
}

export function modelName(model) {
  if (!model) return "Agent"
  const { instanceId, model: name } = model
  const provider = instanceId === "codex" ? "Codex" : instanceId === "claudeAgent" ? "Claude Code" : "Agent"
  return name && name !== "default" && name !== "external" ? provider + " · " + name : provider
}

const states = new Map([
  ["idle", "Ready"], ["preparing", "Preparing"], ["starting", "Starting"], ["queued", "Queued"],
  ["running", "Running"], ["waiting", "Needs you"], ["completed", "Done"], ["failed", "Failed"],
  ["interrupted", "Stopped"], ["cancelled", "Cancelled"], ["stopping", "Stopping"],
])

export function status(node, state) {
  const text = states.get(state) ?? "Unavailable"
  if (node.textContent !== text) node.textContent = text
  node.className = "state"
  node.dataset.state = ["starting", "preparing", "stopping"].includes(state) ? "running" : state
  return node
}

export function time(value) {
  const date = new Date(value)
  const node = el("time")
  if (!Number.isFinite(date.valueOf())) return node
  const today = new Date()
  const format = date.toDateString() === today.toDateString()
    ? { hour: "numeric", minute: "2-digit" }
    : { month: "short", day: "numeric", ...(date.getFullYear() === today.getFullYear() ? {} : { year: "numeric" }) }
  node.textContent = date.toLocaleString(undefined, format)
  node.dateTime = date.toISOString()
  node.title = date.toLocaleString()
  return node
}

// Only text and fixed local elements. No linkification, embedded HTML, or image loads.
function* prose(text) {
  let start = 0
  for (const part of text.matchAll(/`([^`\n]+)`|\*\*([^*\n]+)\*\*/g)) {
    if (part.index > start) yield ["text", text.slice(start, part.index)]
    yield part[1] ? ["code", part[1]] : ["strong", part[2]]
    start = part.index + part[0].length
  }
  if (start < text.length) yield ["text", text.slice(start)]
}

export function* messageParts(text) {
  // A single large paste can fill a complete snapshot. Keep a plain,
  // selectable text node instead of creating thousands of inline elements.
  if (text.length > 128 * 1024) {
    yield ["text", text]
    return
  }
  const fences = text.matchAll(/^```([^\n]*)$/gm)
  let opening
  let start = 0
  for (const part of fences) {
    if (!opening) {
      opening = part
      continue
    }
    if (part[1].trim()) continue
    yield* prose(text.slice(start, opening.index))
    const code = text.slice(opening.index + opening[0].length + 1, part.index).replace(/\r?\n$/, "")
    yield [opening[1].trim() === "diff" && code.length < 32000 ? "diff" : "pre", code]
    start = part.index + part[0].length
    opening = undefined
  }
  yield* prose(text.slice(start))
}

function markdown(node, text) {
  const body = document.createDocumentFragment()
  for (const [kind, value] of messageParts(text)) {
    if (kind === "text") body.append(value)
    else if (kind === "code" || kind === "strong") body.append(el(kind, "", value))
    else {
      const pre = el("pre")
      pre.tabIndex = 0
      if (kind === "diff") {
        for (const line of value.split("\n")) {
          if (pre.childNodes.length) pre.append("\n")
          pre.append(el("span", line.startsWith("+") ? "plus" : line.startsWith("-") ? "minus" : "", line))
        }
      } else pre.textContent = value
      body.append(pre)
    }
  }
  node.replaceChildren(body)
}

function message(item, announce) {
  const user = item.type !== "assistant_message"
  const article = el("article", user ? "message user" : "message")
  const byline = el("div", "byline")
  const author = el("strong")
  const copy = el("button", "icon-button")
  copy.type = "button"
  copy.title = "Copy message as Markdown"
  copy.setAttribute("aria-label", copy.title)
  copy.append(icon("copy"))
  const body = el("div", "message-text")
  const files = el("p", "files")
  const flag = el("span")
  let previous
  copy.onclick = async () => {
    try {
      await navigator.clipboard.writeText(previous.text)
      announce("Message copied.")
    } catch {
      announce("Copy was blocked. Select the message and copy it with your keyboard.")
    }
  }
  if (!user) byline.append(el("span", "mark"))
  byline.append(author, time(item.createdAt ?? item.startedAt), flag, copy)
  article.append(byline, body, files)
  return {
    node: article,
    update(next, run) {
      const label = user ? next.type === "answer" ? "Your answer" : "You" : modelName(run?.modelSelection)
      if (author.textContent !== label) author.textContent = label
      const state = run?.status === "queued" ? "queued" : next.status
      flag.hidden = !["queued", "interrupted", "failed"].includes(state)
      if (!flag.hidden) status(flag, state)
      const names = next.attachments?.map(file => file.name).join(", ") ?? ""
      files.hidden = !names
      if (files.textContent !== names) files.textContent = names
      if (previous?.text === next.text && previous?.streaming === next.streaming) return
      if (previous?.streaming && next.streaming && next.text.startsWith(previous.text) && body.firstChild) {
        body.firstChild.appendData(next.text.slice(previous.text.length))
      } else if (user || next.streaming) body.textContent = next.text
      else markdown(body, next.text)
      previous = next
    },
  }
}

function tool() {
  const node = el("div", "tool-row")
  const name = el("bdi")
  const flag = el("span")
  node.append(icon("tool"), name, flag)
  return {
    node,
    update(item) {
      if (name.textContent !== item.toolName) name.textContent = item.toolName
      status(flag, item.status)
    },
  }
}

// Preserve focus, selections and settled code blocks when a snapshot extends a reply.
export function conversation(container, announce) {
  let rows = new Map()
  return detail => {
    const next = new Map()
    let before = container.firstChild
    for (const item of detail?.items ?? []) {
      const key = JSON.stringify([item.threadId, item.runId, item.type, item.id])
      const row = rows.get(key) ?? (item.type === "dynamic_tool" ? tool() : message(item, announce))
      if (row.item !== item) {
        row.update(item, detail.runs.get(item.runId))
        row.item = item
      }
      if (row.node !== before) container.insertBefore(row.node, before)
      before = row.node.nextSibling
      next.set(key, row)
    }
    while (before) {
      const stale = before
      before = before.nextSibling
      stale.remove()
    }
    rows = next
  }
}
