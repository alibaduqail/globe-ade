// Protocol 2 has independent sequences for the shell and the selected thread.
// A stream can skip sequence numbers used by another client or another stream.
function check(ok) {
  if (!ok) throw new Error("Unexpected Globe snapshot.")
}

const id = value => typeof value === "string" && value.length > 0 && value !== "." && value !== ".."
const number = value => Number.isSafeInteger(value) && value >= 0

function checkThread(row, projectId) {
  check(id(row.id) && row.projectId === projectId && typeof row.title === "string")
}

export function updateShell(previous, event) {
  const { kind, snapshot, thread, project } = event
  const sequence = kind === "snapshot" ? snapshot.snapshotSequence : event.sequence
  check(number(sequence))
  if (previous && sequence <= previous.sequence) return previous
  if (kind === "snapshot") {
    check(snapshot.schemaVersion === 2 && snapshot.projects.length === 1 && id(snapshot.eventLogId))
    const [space] = snapshot.projects
    check(id(space.id) && typeof space.title === "string")
    const threads = new Map()
    for (const row of snapshot.threads) {
      checkThread(row, space.id)
      check(!threads.has(row.id))
      threads.set(row.id, row)
    }
    return { project: space, threads, eventLogId: snapshot.eventLogId, sequence }
  }
  check(previous)
  const next = { ...previous, sequence }
  if (kind === "project.updated") {
    check(project.id === previous.project.id && typeof project.title === "string")
    next.project = project
  } else if (kind === "thread.updated") {
    checkThread(thread, previous.project.id)
    check(["archive", "active"].includes(event.location))
    if (event.location === "active") next.threads.set(thread.id, thread)
    else next.threads.delete(thread.id)
  } else {
    check(kind === "thread.removed" && id(event.threadId))
    next.threads.delete(event.threadId)
  }
  return next
}

function timeline(threadId, rows, messages) {
  const result = []
  const seen = new Set()
  for (const { sourceThreadId, sourceItemId, item } of rows) {
    check(sourceThreadId === threadId && item.threadId === threadId &&
      sourceItemId === item.id && id(item.id) && number(item.ordinal))
    if (["user_message", "assistant_message"].includes(item.type)) {
      check(typeof item.text === "string" && id(item.messageId))
      seen.add(item.messageId)
      result.push(item)
    } else if (item.type === "dynamic_tool" && typeof item.toolName === "string") {
      result.push(item)
    } else if (item.type === "user_input_request" && item.questionAnswer) {
      const { answers } = item.questionAnswer
      const text = Object.values(answers).flat().filter(value => typeof value === "string").join("\n")
      result.push({ ...item, type: "answer", text })
    }
  }
  // A queued prompt and a file-only answer can be present only in messages.
  for (const message of messages) {
    check(message.threadId === threadId && id(message.id) && typeof message.text === "string")
    if (!seen.has(message.id)) {
      check(["assistant", "user"].includes(message.role))
      result.push({ ...message, type: message.role + "_message", messageId: message.id })
    }
  }
  return result
}

function historyCursor(cursor, more) {
  check(more === true ? id(cursor) : more === false && cursor === null)
  return cursor
}

export function readDetail(previous, row, event) {
  const { projection, snapshotSequence: sequence } = event
  check(event.kind === "snapshot" && number(sequence) && projection.thread.id === row.id)
  checkThread(projection.thread, row.projectId)
  if (previous && previous.sequence >= sequence) return previous
  const { thread, runs, visibleTurnItems, messages, runtimeRequests, turnItems } = projection
  check(runs.every(run => run.threadId === row.id && id(run.id)))
  let items = timeline(row.id, visibleTurnItems, messages)
  let cursor = historyCursor(event.historyCursor, event.hasMoreHistory)
  // Keep earlier pages only across a proven overlap. A rewind can reuse an ordinal.
  if (cursor && items.length && previous) {
    const first = items[0]
    const index = previous.items.findIndex(item => item.id === first.id &&
      item.runId === first.runId && item.ordinal === first.ordinal)
    if (index > 0) {
      items = previous.items.slice(0, index).concat(items)
      cursor = previous.cursor
    }
  }
  const requests = []
  for (const request of runtimeRequests) {
    if (request.status !== "pending" || request.responseCapability?.type !== "live") continue
    const item = turnItems.find(item => item.requestId === request.id && item.status === "waiting")
    if (!id(request.id) || item?.threadId !== row.id || item.nodeId !== request.nodeId) continue
    if (item.type === "approval_request" && request.kind === item.requestKind &&
        ["command", "file-read", "file-change", "permission"].includes(request.kind)) {
      const options = item.options.filter(option => ["accept", "decline"].includes(option.decision))
      // A decline note goes only to a host that said this request takes one.
      const feedback = request.responseCapability.supportsFeedback === true && options.some(o => o.decision === "decline")
      if (options.length && item.prompt) requests.push({ ...item, options, feedback })
    }
    if (item.type === "user_input_request" && request.kind === "user_input" &&
        item.questions.length && item.questions.every((q, i) => q.id === String(i) &&
          typeof q.question === "string" && Array.isArray(q.options) &&
          q.options.every(o => typeof o.label === "string" && typeof o.value === "string"))) {
      requests.push(item)
    }
  }
  const turns = reviewableTurns(projection.checkpoints ?? [])
  return { thread, sequence, cursor, items, runs: new Map(runs.map(run => [run.id, run])), requests, turns }
}

// A turn is reviewable only when every repository saved its checkpoint.
export function reviewableTurns(checkpoints) {
  const ready = new Set()
  const missing = new Set()
  for (const { appRunOrdinal: turn, status, conversationOnly } of checkpoints) {
    if (!Number.isSafeInteger(turn) || turn < 1 || conversationOnly) continue
    if (status === "ready") ready.add(turn)
    else missing.add(turn)
  }
  return [...ready].filter(turn => !missing.has(turn)).sort((a, b) => a - b)
}

export function prepend(detail, page) {
  const items = timeline(detail.thread.id, page.items, page.messages)
  const cursor = historyCursor(page.nextCursor, page.hasMoreHistory)
  check(items.length && cursor !== detail.cursor)
  const seen = new Set(detail.items.map(item => item.id))
  return { ...detail, cursor, items: items.filter(item => !seen.has(item.id)).concat(detail.items) }
}

export function requestKey(item) {
  return JSON.stringify([item.threadId, item.runId, item.requestId, item.nodeId,
    item.type, item.requestKind, item.prompt, item.reason, item.options, item.questions, item.feedback])
}

// Only choices actually offered in a live request may cross this boundary.
// A provider option's label can be trimmed for display while its value is exact.
export function responseFor(request, answer) {
  if (request.type === "approval_request") {
    const { decision, feedback } = typeof answer === "string" ? { decision: answer } : answer ?? {}
    if (!request.options.some(option => option.decision === decision)) return null
    if (feedback === undefined || (typeof feedback === "string" && !feedback.trim())) return { decision }
    if (decision !== "decline" || request.feedback !== true || feedbackProblem(feedback)) return null
    return { decision, feedback: feedback.trim() }
  }
  const answers = {}
  for (const question of request.questions) {
    const draft = answer[question.id]
    if (draft?.text?.trim() && question.allowCustomAnswer === true && !draft.text.includes("\0")) {
      answers[question.id] = draft.text.trim()
      continue
    }
    const values = draft?.selected ?? []
    if (!values.length || (!question.multiSelect && values.length > 1) ||
        new Set(values).size !== values.length ||
        !values.every(value => question.options.some(option => option.value === value))) return null
    answers[question.id] = question.multiSelect ? values : values[0]
  }
  return { answers }
}

const approvalKinds = {
  command: ["Command", "Run a command?"],
  "file-change": ["File change", "Change files?"],
  "file-read": ["File read", "Read a file?"],
  permission: ["Tool", "Use a tool?"],
}

// Only what the host published about an approval. Its arguments stay on the host.
export function approvalDetails(request) {
  const [label, title] = approvalKinds[request.requestKind] ?? approvalKinds.permission
  const [tool, ...rest] = request.prompt.split("\n")
  const offered = decision => request.options.some(option => option.decision === decision)
  return {
    label, title, tool: tool.trim(), detail: rest.join("\n").trim(),
    note: typeof request.reason === "string" ? request.reason.trim() : "",
    allow: offered("accept"), decline: offered("decline"),
  }
}

export function feedbackProblem(text) {
  if (typeof text !== "string") return "Write the note as text."
  if (text.includes("\0")) return "Remove the null character from the note."
  if (new TextEncoder().encode(text.trim()).length > 4096) return "Shorten the note to send it."
  return ""
}

// The questions a draft doesn't answer yet, in the order the agent asked them.
export function unanswered(request, draft) {
  return request.questions.filter(question => !responseFor({ ...request, questions: [question] }, draft))
}

export function questionTitle(question, total) {
  const header = typeof question.header === "string" ? question.header.trim() : ""
  const place = total > 1 ? `Question ${Number(question.id) + 1} of ${total}` : ""
  return [place, header && header !== "Question" ? header : ""].filter(Boolean).join(" · ")
}

export function canSupervise(model) {
  return id(model?.instanceId) && id(model.model) &&
    (["claudeAgent", "codex"].includes(model.instanceId) || model.instanceId.startsWith("orbitAcp-"))
}

function unavailableReason(provider) {
  if (typeof provider.unavailableReason === "string" && provider.unavailableReason.trim()) {
    return provider.unavailableReason.trim()
  }
  if (!provider.installed) return "Not installed on the host computer."
  if (provider.auth?.status === "unauthenticated") return "Signed out on the host computer."
  if (!provider.enabled || ["error", "disabled"].includes(provider.status) ||
      provider.availability === "unavailable") return "Unavailable on the host computer."
  return ""
}

// Each choice keeps its provider's name so the picker can group it. A provider
// the host can't run is listed with the host's reason and offers no model.
export function launchModels(providers) {
  const choices = []
  const unavailable = []
  for (const provider of providers) {
    const name = typeof provider.displayName === "string" && provider.displayName.trim() ?
      provider.displayName.trim() : "Agent"
    const reason = unavailableReason(provider)
    if (reason) {
      if (canSupervise({ instanceId: provider.instanceId, model: "default" })) unavailable.push({ name, reason })
      continue
    }
    for (const entry of provider.models) {
      const selection = { instanceId: provider.instanceId, model: entry.slug }
      if (!canSupervise(selection)) continue
      const label = entry.slug === "default" ? name : name + " · " + (entry.name || entry.slug)
      choices.push({ selection, label, provider: name })
    }
  }
  return { choices, unavailable }
}

export function promptProblem(text) {
  if (!text.trim()) return "Write a message first."
  if (text.includes("\0")) return "Remove the null character before sending."
  if (text.trimStart().startsWith("/")) return "Run slash commands in the desktop app."
  return ""
}
