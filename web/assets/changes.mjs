// Review of the checkpoints the host saved for each turn. Nothing here writes.
import { el } from "./conversation.mjs"

const plainAbove = 5000

export function diffRequest(threadId, choice, ignoreWhitespace) {
  const whole = choice.startsWith("all:")
  const turn = Number(whole ? choice.slice(4) : choice)
  if (!Number.isSafeInteger(turn) || turn < 1) return null
  const range = { threadId, fromTurnCount: whole ? 0 : turn - 1, toTurnCount: turn }
  return {
    tag: whole ? "orchestration.getFullThreadDiff" : "orchestration.getTurnDiff",
    payload: whole ? { threadId, toTurnCount: turn, ignoreWhitespace } : { ...range, ignoreWhitespace },
    range,
  }
}

export function splitDiff(text) {
  return text.split(/^(?=diff --git )/m).filter(part => part.trim()).map(part => {
    const first = part.slice(0, part.indexOf("\n") >>> 0)
    const name = /^diff --git (?:"?a\/.*?"? )"?b\/(.*?)"?$/.exec(first)?.[1]
    return { name: name ?? "Changes", text: part }
  })
}

export function readDiff(response, range) {
  const strings = item => typeof item?.diff === "string" && typeof item.relativePath === "string"
  if (response?.threadId !== range.threadId || response.fromTurnCount !== range.fromTurnCount ||
      response.toTurnCount !== range.toTurnCount || typeof response.diff !== "string" ||
      !(response.repositories ?? []).every(strings)) {
    throw new Error("Globe returned changes for a different selection.")
  }
  return [
    ...splitDiff(response.diff),
    ...(response.repositories ?? []).flatMap(repository => splitDiff(repository.diff)
      .map(file => ({ ...file, name: repository.relativePath + "/" + file.name }))),
  ]
}

function body(text) {
  const pre = el("pre")
  pre.tabIndex = 0
  const lines = text.split("\n")
  if (lines.length > plainAbove) {
    pre.textContent = text
    return pre
  }
  for (const line of lines) {
    const kind = line.startsWith("+") && !line.startsWith("+++") ? "plus" :
      line.startsWith("-") && !line.startsWith("---") ? "minus" : ""
    pre.append(el("span", kind, line), "\n")
  }
  return pre
}

function file({ name, text }, open) {
  const node = el("details")
  node.append(el("summary", "", name))
  const fill = () => {
    if (node.open && node.childElementCount === 1) node.append(body(text))
  }
  node.ontoggle = fill
  node.open = open
  fill()
  return node
}

function mount(element, context) {
  const bar = el("div", "changes-bar")
  const label = el("label", "", "Compare ")
  const picker = el("select")
  label.append(picker)
  const spaces = el("label")
  const ignore = el("input")
  ignore.type = "checkbox"
  ignore.checked = true
  spaces.append(ignore, " Hide whitespace")
  const reload = el("button", "", "Refresh")
  reload.type = "button"
  bar.append(label, spaces, reload)
  const state = el("p", "changes-state")
  state.setAttribute("role", "status")
  const files = el("div", "changes-files")
  element.append(bar, state, files)
  let serial = 0

  async function load() {
    const request = diffRequest(context.threadId, picker.value, ignore.checked)
    const attempt = ++serial
    files.replaceChildren()
    if (!request) return
    state.textContent = "Loading saved changes…"
    try {
      const list = readDiff(await context.request(request.tag, request.payload), request.range)
      if (attempt !== serial || !context.current()) return
      files.replaceChildren(...list.map(item => file(item, list.length === 1)))
      state.textContent = list.length ? list.length === 1 ? "1 file changed." : list.length + " files changed." :
        "No saved file changes."
    } catch (error) {
      if (attempt === serial && context.current()) state.textContent = error.message
    }
  }

  function list() {
    const turns = context.turns()
    const chosen = picker.value
    picker.replaceChildren()
    const add = (value, text) => {
      const option = el("option", "", text)
      option.value = value
      picker.append(option)
    }
    for (const turn of [...turns].reverse()) add(String(turn), "Turn " + turn)
    if (turns.length) add("all:" + turns.at(-1), "Whole thread through turn " + turns.at(-1))
    picker.disabled = !turns.length
    const kept = [...picker.options].some(option => option.value === chosen)
    picker.value = kept ? chosen : turns.length ? String(turns.at(-1)) : ""
    if (!turns.length) state.textContent = "No turn has saved changes yet."
    load()
  }

  picker.onchange = ignore.onchange = load
  reload.onclick = list
  list()
  return () => {
    serial++
    element.replaceChildren()
  }
}

export const panel = {
  id: "changes",
  label: "Changes",
  available: context => context.features.includes("saved-changes-v1"),
  mount,
}
