import { panel as changesPanel } from "./changes.mjs"
import { Companion, NEW } from "./client.mjs"
import { conversation, el, modelName, status, time } from "./conversation.mjs"
import { manager } from "./manage.mjs"
import { promptProblem } from "./projection.mjs"
import { requests } from "./request.mjs"
import { messageSearch } from "./search.mjs"
import { pairingCode, takePairingLink } from "./session.mjs"
import { Suggestions, suggestionView } from "./suggestions.mjs"
import { loadPanels, Workbench } from "./workbench.mjs"

const $ = id => document.getElementById(id)
const rail = $("threads")
const scroll = $("conversation")
const workspace = $("workspace")
const draft = $("draft")
const search = $("search")
const choice = $("workspace-choice")
const base = $("base-choice")
const narrow = matchMedia("(max-width: 48rem)")
const modifier = /Mac|iPhone|iPad/.test(navigator.platform) ? "⌘" : "Ctrl"
$("find-key").textContent = modifier + " K"
$("origin").textContent = location.host

const client = new Companion({ origin: location.origin, changed, autoSelect: () => !narrow.matches })
const renderConversation = conversation($("items"), announce)
const renderRequest = requests($("request"), client, announce)
const found = messageSearch(client, () => { if (client.phase === "online") renderRail() })
const manage = manager($("manager"), client, announce)
const suggestions = new Suggestions(client, changed)
const renderSuggestions = suggestionView($("suggest"), suggestions, client, announce)
const overlay = matchMedia("(max-width: 75rem)")
const tabs = $("tool-tabs")
const workbench = new Workbench({
  client,
  notice: announce,
  element(panel) {
    const node = el("section", "tool-panel")
    node.id = "tool-" + panel.id
    node.setAttribute("role", "tabpanel")
    node.setAttribute("aria-labelledby", "tab-" + panel.id)
    $("tool-panels").append(node)
    return node
  },
  remove: node => node.remove(),
  failed: node => node.replaceChildren(el("p", "", "This tool could not start.")),
})
let toolPanels, shownTools
let frame, shownShell, shownThread, drawnDetail, shownTarget, previousSession, displayedModels, displayedBranches
let focusTitle = false
let grantShown
let follow = true
let toast

function announce(text) {
  $("announcement").textContent = text
  clearTimeout(toast)
  toast = setTimeout(() => { $("announcement").textContent = "" }, 2800)
}

function layoutTools() {
  const open = workbench.active !== null
  $("workbench").hidden = !open
  workspace.dataset.tools = open ? "open" : "closed"
  $("tools").setAttribute("aria-expanded", String(open))
  // Where the tools cover the conversation, keep focus out of what they cover.
  for (const node of [$("sidebar"), workspace.querySelector("main")]) node.inert = open && overlay.matches
  for (const tab of tabs.children) {
    const selected = tab.dataset.panel === workbench.active
    tab.setAttribute("aria-selected", String(selected))
    tab.tabIndex = selected ? 0 : -1
  }
}

function closeTools() {
  workbench.close()
  layoutTools()
}

function hideTools() {
  workbench.hide()
  layoutTools()
  $("tools").focus()
}

function openTool(id) {
  if (!workbench.open(id)) return
  layoutTools()
  $("tab-" + id).focus()
}

function renderTools() {
  if (!toolPanels) {
    toolPanels = loadPanels().then(panels => {
      workbench.panels = [changesPanel, ...panels]
      changed()
    })
  }
  if (!workbench.sync()) layoutTools()
  const available = workbench.available()
  const names = JSON.stringify(available.map(panel => [panel.id, panel.label]))
  $("tools").hidden = !available.length
  if (names !== shownTools) {
    shownTools = names
    tabs.replaceChildren(...available.map(panel => {
      const tab = el("button", "", panel.label)
      tab.type = "button"
      tab.id = "tab-" + panel.id
      tab.dataset.panel = panel.id
      tab.setAttribute("role", "tab")
      tab.setAttribute("aria-controls", "tool-" + panel.id)
      tab.onclick = () => openTool(panel.id)
      return tab
    }))
    layoutTools()
  }
}

function showList() {
  closeTools()
  workspace.dataset.view = "list"
  if (narrow.matches) {
    const active = rail.querySelector('[aria-current="true"]')
    const target = active ?? search
    target.focus()
    if (client.selected) client.select(null)
  }
}

function openThread(id) {
  workspace.dataset.view = "detail"
  focusTitle = true
  if (client.selected !== id) client.select(id)
  else changed()
}

function threadGroup(row) {
  if (row.snoozedUntil) return "Snoozed"
  if (row.status === "waiting") return "Needs you"
  if (row.activeRunId || ["running", "preparing", "starting", "queued"].includes(row.status)) return "Running"
  return row.pinnedAt ? "Pinned" : "Threads"
}

function runState(row) {
  return row.latestRunStopRequested ? "stopping" : row.status
}

function renderRail() {
  const term = search.value.normalize().toLocaleLowerCase().trim()
  const groups = new Map(["Needs you", "Running", "Pinned", "Threads", "Snoozed"].map(name => [name, []]))
  for (const row of client.shell.threads.values()) {
    const haystack = [row.title, row.branch, modelName(row.modelSelection)].join(" ")
    if (!term || haystack.normalize().toLocaleLowerCase().includes(term)) groups.get(threadGroup(row)).push(row)
  }
  const fragment = document.createDocumentFragment()
  const focusedId = document.activeElement?.dataset.thread
  let restore
  for (const [name, rows] of groups) {
    if (!rows.length) continue
    fragment.append(el("h3", "", name))
    rows.sort((a, b) => Date.parse(b.updatedAt) - Date.parse(a.updatedAt))
    for (const row of rows) {
      const button = el("button", "thread")
      button.dataset.thread = row.id
      button.title = row.title
      button.setAttribute("aria-current", String(row.id === client.selected))
      button.append(el("bdi", "", row.title), status(el("span"), runState(row)), time(row.updatedAt))
      button.onclick = () => openThread(row.id)
      if (focusedId === row.id) restore = button
      fragment.append(button)
    }
  }
  const titles = fragment.childElementCount
  if (term) renderFound(fragment)
  if (!fragment.childElementCount) {
    fragment.append(el("p", "", term ? "No matching threads." : "No shared threads yet."))
  } else if (term && !titles) fragment.prepend(el("p", "", "No matching titles."))
  rail.replaceChildren(fragment)
  if (focusedId) (restore ?? search).focus({ preventScroll: true })
}

// Messages the host found, then the tools and actions this session may use.
function renderFound(fragment) {
  const { matches, status: progress } = found.state
  if (matches.length || progress) fragment.append(el("h3", "", "In messages"))
  if (progress) fragment.append(el("p", "", progress))
  for (const match of matches) {
    const button = el("button", "thread")
    button.append(el("bdi", "", client.shell.threads.get(match.threadId)?.title ?? "Thread"),
      el("span", "found-role", match.source === "user" ? "You" : "Agent"),
      el("span", "found-text", match.snippet))
    button.onclick = () => openThread(match.threadId)
    fragment.append(button)
  }
  const term = search.value.toLocaleLowerCase().trim()
  const actions = workbench.available()
    .map(panel => ({ label: "Open " + panel.label, run: () => openTool(panel.id) }))
  if (client.session.operate) actions.push({ label: "New thread", run: () => openThread(NEW) })
  actions.push({ label: "Sign out", run: signOut })
  const wanted = actions.filter(action => action.label.toLocaleLowerCase().includes(term))
  if (wanted.length) fragment.append(el("h3", "", "Actions"))
  for (const action of wanted) {
    const button = el("button", "thread", action.label)
    button.onclick = action.run
    fragment.append(button)
  }
}

async function signOut() {
  closeTools()
  if (!await client.signOut() && client.phase !== "pair") {
    announce("Could not sign out. This browser may still be signed in.")
  }
}

function gate() {
  const { phase, message } = client
  const pairing = phase === "pair"
  renderRequest()
  suggestions.sync()
  $("suggest").hidden = true
  closeTools()
  manage.sync()
  found.clear()
  if (!workspace.hidden) {
    renderConversation(null)
    rail.replaceChildren()
    clearTimeout(toast)
    $("announcement").textContent = ""
    shownShell = drawnDetail = shownTarget = displayedModels = displayedBranches = undefined
    $("model").replaceChildren()
    $("model").onchange = null
    base.replaceChildren()
    $("unavailable-models").textContent = ""
    draft.value = ""
    for (const id of ["title", "context", "project"]) $(id).textContent = $(id).title = ""
    $("problem").firstElementChild.textContent = ""
    $("problem").lastElementChild.onclick = null
  }
  workspace.hidden = true
  $("gate").hidden = false
  $("pair").hidden = !pairing
  $("retry").hidden = phase !== "offline" && phase !== "failed"
  $("gate-title").textContent = pairing ? "Pair this browser" :
    phase === "failed" ? "Project unavailable" :
    phase === "offline" ? "Waiting for Globe" : message
  $("gate-message").textContent = phase === "connecting" ? "" :
    message || "Open the link printed by Globe or paste it below. Each link works once and expires after five minutes."
  if (pairing) {
    search.value = ""
    $("code").focus()
  }
}

function empty(title, text = "") {
  $("empty").hidden = !title
  $("empty-title").textContent = title ?? ""
  $("empty-text").textContent = text
  $("reload").hidden = !client.threadError
}

function heading() {
  const { row, selected, shell, session } = client
  const creating = selected === NEW
  const name = row?.title ?? (creating ? "New thread" : shell.project.title)
  const mode = row?.runtimeMode === "approval-required" || creating ? "Manual" : "Read only"
  const info = [row || (creating && client.model) ? modelName(client.model) : null,
    row?.branch, row?.interactionMode === "plan" ? "Plan" : null,
    session.operate ? mode : "Read only"].filter(Boolean).join(" · ")
  for (const [id, value] of [["title", name], ["context", info], ["project", shell.project.title]]) {
    const node = $(id)
    if (node.textContent !== value) node.textContent = node.title = value
  }
  $("run").hidden = !row
  if (row) status($("run"), runState(row))
  $("stop").hidden = !client.activeRun
  $("stop").disabled = Boolean(client.change)
  $("skip").hidden = !client.supervised
  $("skip").textContent = client.question ? "Skip to request" : "Skip to message"
  $("new-thread").hidden = !session.operate
  $("manage").hidden = !row || !session.operate
}

function renderModels(creating) {
  const list = client.models
  const missing = creating ? (client.unavailableModels ?? []).map(({ name, reason }) => name + ": " + reason) : []
  const note = missing.length ? "Not offered. " + missing.join(" ") : ""
  $("unavailable-models").hidden = !note
  if ($("unavailable-models").textContent !== note) $("unavailable-models").textContent = note
  $("models").hidden = !creating || !list?.length
  $("refresh-models").hidden = !creating || client.loadingModels || Boolean(client.model)
  if (!creating || !list?.length) return
  const picker = $("model")
  if (displayedModels !== list) {
    displayedModels = list
    const placeholder = el("option", "", "Choose a model")
    placeholder.disabled = true
    placeholder.value = ""
    // Group by provider. The value is the position in this exact list.
    const groups = new Map()
    list.forEach((item, index) => {
      if (!groups.has(item.provider)) {
        const group = el("optgroup")
        group.label = item.provider
        groups.set(item.provider, group)
      }
      const option = el("option", "", item.label)
      option.value = String(index)
      groups.get(item.provider).append(option)
    })
    picker.replaceChildren(placeholder, ...groups.values())
    picker.onchange = () => client.chooseModel(list[Number(picker.value)]?.selection)
  }
  const index = list.findIndex(item => item.selection === client.model)
  picker.value = index === -1 ? "" : String(index)
  picker.disabled = Boolean(client.change)
}

// Offered only for a separate copy. The project folder keeps its checkout.
function renderBranches(creating) {
  const names = client.branches?.names ?? []
  base.hidden = !creating || choice.value !== "worktree" || !names.length
  if (base.hidden) return
  if (displayedBranches !== client.branches) {
    displayedBranches = client.branches
    const current = el("option", "", "From the current commit")
    current.value = ""
    base.replaceChildren(current, ...names.map(name => {
      const option = el("option", "", "From " + name)
      option.value = name
      option.dir = "auto"
      return option
    }))
  }
  base.value = client.base ?? ""
  base.disabled = Boolean(client.change)
}

function renderDetail() {
  const { detail, row, selected, session } = client
  const creating = selected === NEW
  renderModels(creating)
  renderBranches(creating)
  if (creating && !client.model) {
    if (client.loadingModels) empty("Checking available models…")
    else if (client.models?.length) empty("Choose a model", "The project’s model is unavailable on this host.")
    else empty("No available models", "Check the agent installation on the host computer.")
  } else if (creating) {
    const separate = choice.value === "worktree"
    const from = client.base === null ? "the current Git commit" : "the branch " + client.base
    empty("Start a conversation in " + client.shell.project.title, separate
      ? `Globe will make a separate copy from ${from}. For a folder without Git, choose Project folder.`
      : "The agent will work directly in the project folder. Other threads can change the same files.")
  } else if (!row) {
    empty("No shared conversations", !$("new-thread").hidden
      ? "Choose New thread to send the first message."
      : "Open a thread with a sent message in the desktop app.")
  } else if (client.threadError) empty("Thread unavailable", client.threadError)
  else if (!detail) empty("Loading conversation…")
  else if (!detail.items.length && !client.question && !row.activeRunId) empty("No messages yet")
  else empty()

  $("history").hidden = !detail?.cursor
  $("earlier").disabled = client.loadingEarlier
  $("earlier").textContent = client.loadingEarlier ? "Loading…" : "Load earlier messages"
  $("history-error").textContent = client.historyError ?? ""
  if (drawnDetail !== detail) {
    renderConversation(detail)
    drawnDetail = detail
  }
  renderRequest()
  const progress = row?.latestRunStopRequested ? "Stopping the agent…" :
    row?.status === "waiting" && !client.question ? "Waiting for an answer on the host computer." :
    row?.status === "running" ? "The agent is working…" :
    row?.status === "preparing" ? "Preparing the conversation…" :
    row?.status === "failed" ? "This run failed. Open Globe on the host computer for details." : ""
  if ($("progress").textContent !== progress) $("progress").textContent = progress

  const suggesting = suggestions.available && Boolean(suggestions.threadId)
  const shared = suggesting && selected === suggestions.threadId
  $("suggest").hidden = !shared
  if (shared) renderSuggestions()
  const granted = suggesting && client.shell.threads.get(suggestions.threadId)?.title
  const notice = shared ? "" :
    granted ? `Read only. You can suggest messages in “${granted}”.` :
    !session.operate ? "Read only. You can follow the conversation as it happens." :
    detail && !client.supervised ? "This thread can only be controlled on the host computer." : ""
  $("readonly").hidden = !notice
  $("readonly").textContent = notice
  $("compose").hidden = !client.supervised || Boolean(client.question)
  choice.hidden = !creating
  const problem = client.change?.problem
  $("problem").hidden = !problem
  $("problem").firstElementChild.textContent = problem ?? ""
  $("problem").lastElementChild.textContent = client.change?.state === "uncertain" ? "I checked" : "Dismiss"
  $("problem").lastElementChild.onclick = dismissChange(client.change)
  if (draft.value !== client.draft) draft.value = client.draft
  composer()
}

function dismissChange(change) {
  return () => client.dismiss(change)
}

function composer() {
  const problem = draft.value && promptProblem(draft.value)
  const pending = client.change?.state === "pending"
  $("send").disabled = !client.canSend || !draft.value || Boolean(problem)
  $("send").firstElementChild.textContent = pending ? "Sending…" : "Send"
  $("hint").classList.toggle("invalid", Boolean(problem))
  $("hint").textContent = problem || (pending ? "Waiting for the host…" :
    client.change ? "Check the update above." :
    !client.canSend ? "You can write while the agent works." : modifier + " + Enter to send")
}

function atEnd() {
  return scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight < 48
}

function showLatest() {
  $("latest").hidden = follow || !client.detail
  $("latest").lastElementChild.textContent = client.question ? "Review request" : "Jump to latest"
}

function end() {
  scroll.scrollTop = scroll.scrollHeight
  follow = true
  showLatest()
}

function draw() {
  frame = undefined
  const { session, shell, selected } = client
  const newSession = previousSession !== session.id
  const switched = newSession || selected !== shownThread
  const oldFirst = $("items").firstChild
  const oldTop = oldFirst?.getBoundingClientRect().top
  if (newSession) {
    previousSession = session.id
    workspace.dataset.view = narrow.matches ? "list" : "detail"
    choice.value = "worktree"
    search.value = ""
    found.clear()
    $("access").textContent = session.guest ? "Guest access" :
      session.operate ? "Supervised access" : "Read-only access"
    $("expiry").textContent = "Until " + new Date(session.expires).toLocaleString(undefined,
      { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" })
    $("access").title = location.host
  }
  if (!selected && narrow.matches) workspace.dataset.view = "list"
  // Open the thread a suggestion link names once, when its grant first arrives.
  if (suggestions.threadId && grantShown !== session.id && shell.threads.has(suggestions.threadId)) {
    grantShown = session.id
    if (selected !== suggestions.threadId) return openThread(suggestions.threadId)
  }
  $("gate").hidden = true
  workspace.hidden = false
  manage.sync()
  suggestions.sync()
  if (switched) closeTools()
  renderTools()
  if (switched || shell !== shownShell) renderRail()
  shownShell = shell
  shownThread = selected
  shownTarget = client.target
  heading()
  renderDetail()
  if (switched || focusTitle || follow) end()
  else if (oldFirst?.isConnected && $("items").firstChild !== oldFirst) {
    scroll.scrollTop += oldFirst.getBoundingClientRect().top - oldTop
  }
  if (focusTitle) {
    const focus = selected === NEW && !draft.closest("[hidden]") ? draft : $("title")
    focus.focus({ preventScroll: true })
    focusTitle = false
  }
  showLatest()
}

// Coalesce streaming frames. Remove the session view immediately on disconnect.
function changed() {
  if (client.phase !== "online") {
    cancelAnimationFrame(frame)
    frame = undefined
    gate()
  } else frame ??= requestAnimationFrame(draw)
}

function action(button, perform) {
  let pressed
  const remember = () => { pressed = shownTarget }
  button.onpointerdown = remember
  button.onkeydown = event => { if ([" ", "Enter"].includes(event.key)) remember() }
  button.onclick = event => {
    event.preventDefault()
    if (pressed === undefined || pressed === shownTarget) perform()
    pressed = undefined
  }
}

function send() {
  if (!client.send(shownTarget, choice.value)) return
  follow = true
  draft.focus()
  composer()
}

action($("send"), send)
action($("stop"), () => client.stop(shownTarget))
$("compose").onsubmit = event => event.preventDefault()
draft.oninput = () => {
  if (client.selected === shownThread) client.edit(draft.value)
  composer()
  if (follow) end()
}
draft.onkeydown = event => {
  if (event.key === "Enter" && (event.ctrlKey || event.metaKey) && !event.isComposing) {
    event.preventDefault()
    if (!event.repeat) send()
  }
}
choice.onchange = changed
base.onchange = () => client.chooseBase(base.value || null)
$("new-thread").onclick = () => openThread(NEW)
$("refresh-models").onclick = () => client.loadModels()
$("reload").onclick = () => client.select(shownThread)
$("earlier").onclick = () => {
  follow = false
  client.earlier()
}
function focusRequest() {
  const request = $("request")
  // Never land on a button, where Enter could stop the run or allow it.
  const target = request.querySelector("fieldset input, fieldset textarea") ?? request
  target.focus()
}
$("skip").onclick = () => {
  if (client.question) focusRequest()
  else draft.focus()
}
$("latest").onclick = () => {
  end()
  if (client.question) focusRequest()
}
scroll.onscroll = () => {
  follow = atEnd()
  showLatest()
}
$("back").onclick = showList
search.oninput = () => {
  found.set(search.value)
  renderRail()
}
$("sign-out").onclick = signOut
$("manage").onclick = () => manage.open()
$("tools").onclick = () => {
  if (workbench.active) hideTools()
  else openTool(workbench.available()[0]?.id)
}
$("tools-close").onclick = hideTools
tabs.onkeydown = event => {
  const list = [...tabs.children]
  const index = list.indexOf(document.activeElement)
  const step = { ArrowRight: 1, ArrowLeft: -1 }[event.key]
  if (index === -1 || !step) return
  event.preventDefault()
  openTool(list[(index + step + list.length) % list.length].dataset.panel)
}
overlay.onchange = layoutTools
search.onkeydown = event => {
  const first = rail.querySelector("button")
  if (!first || event.isComposing) return
  if (event.key === "ArrowDown") first.focus()
  if (event.key === "Enter") first.click()
}
rail.onkeydown = event => {
  const rows = [...rail.querySelectorAll("button")]
  const index = rows.indexOf(document.activeElement)
  if (index === -1) return
  const next = { ArrowDown: index + 1, ArrowUp: index - 1, Home: 0, End: rows.length - 1 }[event.key]
  if (typeof next !== "number") return
  event.preventDefault()
  if (next < 0) search.focus()
  else rows[next]?.focus()
}
document.addEventListener("keydown", event => {
  if (event.isComposing || event.defaultPrevented || client.phase !== "online" || $("manager").open) return
  // A shell needs its own Ctrl+K and Escape.
  if ($("tool-panels").contains(event.target)) return
  if (event.key === "Escape" && workbench.active) {
    event.preventDefault()
    hideTools()
    return
  }
  if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
    event.preventDefault()
    showList()
    search.focus()
    search.select()
  } else if (event.key === "Escape") {
    if (event.target === search && search.value) {
      event.preventDefault()
      search.value = ""
      found.clear()
      renderRail()
    } else if (narrow.matches && workspace.dataset.view === "detail") showList()
    else if (client.selected && $("sidebar").contains(event.target)) openThread(client.selected)
  }
})
narrow.onchange = event => {
  if (event.matches && $("sidebar").contains(document.activeElement)) showList()
  else if (!event.matches) {
    workspace.dataset.view = "detail"
    if (!client.selected && client.shell?.threads.size) client.select(client.shell.threads.keys().next().value)
  } else workspace.dataset.view = client.selected ? "detail" : "list"
}
$("pair").onsubmit = event => {
  event.preventDefault()
  const input = $("code").value
  $("code").value = ""
  try {
    client.connect(pairingCode(input, location.origin))
  } catch (error) {
    $("gate-message").textContent = error.message
    $("code").focus()
  }
}
$("retry").onclick = () => client.connect()
window.addEventListener("online", () => {
  if (client.phase === "offline") client.connect()
})
window.addEventListener("pagehide", () => {
  closeTools()
  client.close()
})
window.addEventListener("pageshow", event => {
  if (event.persisted) client.connect()
})

try {
  client.connect(takePairingLink(location, history))
} catch {
  $("gate-title").textContent = "Pair this browser"
  $("gate-message").textContent = "Use a fresh pairing link for this Globe server."
  $("pair").hidden = false
  $("code").focus()
}
