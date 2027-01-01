import { el } from "./conversation.mjs"
import { approvalDetails, feedbackProblem, questionTitle, requestKey, unanswered } from "./projection.mjs"

function choices(question, total, draft, refresh) {
  const group = el("fieldset")
  group.id = "question-" + question.id
  const legend = el("legend")
  const place = questionTitle(question, total)
  if (place) legend.append(el("span", "question-place", place))
  legend.append(el("span", "", question.question))
  const hint = el("small", "question-hint", question.options.length ?
    (question.multiSelect ? "Choose one or more." : "Choose one.") +
      (question.allowCustomAnswer ? " Or write your own answer." : "") :
    "Write your answer.")
  hint.id = group.id + "-hint"
  group.setAttribute("aria-describedby", hint.id)
  group.append(legend, hint)
  const inputs = []
  const custom = el("textarea")
  for (const option of question.options) {
    const label = el("label", "choice")
    const input = el("input")
    input.type = question.multiSelect ? "checkbox" : "radio"
    input.name = "question-" + question.id
    input.value = option.value
    input.checked = draft.selected.includes(option.value)
    inputs.push(input)
    input.onchange = () => {
      draft.text = custom.value = ""
      draft.selected = inputs.filter(control => control.checked).map(control => control.value)
      refresh()
    }
    const title = el("span", "", option.label)
    title.dir = "auto"
    if (option.description && option.label !== option.description) {
      title.append(el("small", "", option.description))
    }
    label.append(input, title)
    group.append(label)
  }
  if (question.allowCustomAnswer) {
    custom.value = draft.text
    custom.placeholder = inputs.length ? "Or write your own answer" : "Write your answer"
    custom.setAttribute("aria-label", custom.placeholder)
    custom.autocomplete = "off"
    custom.dir = "auto"
    custom.rows = 2
    custom.oninput = () => {
      draft.text = custom.value
      if (draft.text.trim()) {
        draft.selected = []
        for (const input of inputs) input.checked = false
      }
      refresh()
    }
    group.append(custom)
  }
  return group
}

function approval(container, request) {
  const details = approvalDetails(request)
  const facts = el("dl", "request-facts")
  const tool = el("code", "", details.tool)
  tool.dir = "auto"
  facts.append(el("dt", "", "Kind"), el("dd", "", details.label), el("dt", "", "Tool"), el("dd"))
  facts.lastChild.append(tool)
  container.append(facts)
  if (details.detail) {
    const detail = el("p", "request-detail", details.detail)
    detail.dir = "auto"
    container.append(detail)
  }
  if (details.note) container.append(el("small", "", details.note))
  if (!details.allow) {
    container.append(el("small", "", "Allowing this request is only possible in Globe on the host computer."))
  }
  return details
}

// An action becomes available only after the end of this request has been
// visible for half a second. Hidden tabs and replaced prompts restart the wait.
function afterReading(end, ready) {
  let visible = false
  let timer
  const check = () => {
    clearTimeout(timer)
    ready(false)
    if (visible && !document.hidden) timer = setTimeout(() => ready(true), 500)
  }
  const observer = new IntersectionObserver(entries => {
    visible = entries.at(-1).intersectionRatio === 1
    check()
  }, { threshold: 1 })
  observer.observe(end)
  document.addEventListener("visibilitychange", check)
  return () => {
    clearTimeout(timer)
    observer.disconnect()
    document.removeEventListener("visibilitychange", check)
  }
}

function progress(client, key, answered) {
  const change = client.change
  if (change?.kind === "stop" && change.state !== "failed") return "Stopping the run…"
  if (change?.kind !== "answer" || answered !== key) return ""
  return change.state === "pending" ? "Sending your answer…" :
    change.state === "accepted" ? "Globe has your answer. Waiting for the agent." : ""
}

export function requests(container, client, announce) {
  const drafts = new Map()
  let displayed, stopWatching, refresh, session, thread, answered
  return () => {
    const newSession = session !== client.session?.id
    if (newSession) {
      drafts.clear()
      session = client.session?.id
      answered = undefined
    }
    const request = client.question
    const key = request && requestKey(request)
    if (!request && client.detail && !client.detail.requests.length) drafts.delete(client.selected)
    if (!newSession && displayed === key && thread === client.selected) {
      refresh?.()
      return
    }
    // Say why a card went away or changed, unless the user moved elsewhere.
    const sameThread = !newSession && thread === client.selected && displayed !== undefined &&
      client.phase === "online" && Boolean(client.detail)
    const replaced = sameThread && key !== undefined && answered !== displayed
    if (sameThread && !key) {
      announce(answered === displayed ? "The agent received your answer." : "This request closed before you answered.")
    }
    stopWatching?.()
    refresh = stopWatching = undefined
    container.replaceChildren()
    container.onkeydown = null
    displayed = key
    thread = client.selected
    if (answered !== key) answered = undefined
    if (!request) return
    const isApproval = request.type === "approval_request"
    const total = isApproval ? 0 : request.questions.length
    const heading = isApproval ? approvalDetails(request).title :
      total > 1 ? `The agent has ${total} questions` : "The agent needs your input"
    announce(replaced ? "The request changed. " + heading : heading)
    container.append(el("h2", "", heading))
    if (replaced) {
      container.append(el("p", "request-notice", "The earlier request closed. Review this one before answering."))
    }
    const status = el("p", "request-status")
    status.id = "request-status"
    status.setAttribute("role", "status")
    const actions = el("div", "actions")
    const button = (text, primary) => {
      const node = el("button", primary ? "primary" : "", text)
      node.type = "button"
      actions.append(node)
      return node
    }
    const answer = value => {
      if (client.answer(key, value)) {
        answered = key
        refresh?.()
        announce("Sending your answer…")
      }
    }
    // Stop names the run of the displayed request, captured at press time.
    const stop = button("Stop run")
    stop.classList.add("stop")
    let pressed
    const remember = () => { pressed = client.target }
    stop.onpointerdown = remember
    stop.onkeydown = event => { if ([" ", "Enter"].includes(event.key)) remember() }
    stop.onclick = () => {
      const target = pressed ?? client.target
      pressed = undefined
      if (!stop.disabled && client.stop(target, key)) announce("Stopping the run…")
    }
    let ready = false
    let update
    if (isApproval) {
      const details = approval(container, request)
      const note = el("textarea")
      if (request.feedback) {
        const label = el("label", "request-note", "Note for the agent if you decline (optional)")
        note.rows = 2
        note.autocomplete = "off"
        note.dir = "auto"
        note.oninput = () => refresh()
        label.append(note)
        container.append(label)
      }
      const decline = details.decline && button("Decline")
      const allow = details.allow && button("Allow once", true)
      if (decline) {
        decline.onclick = () => {
          if (!decline.disabled) answer(request.feedback ? { decision: "decline", feedback: note.value } : "decline")
        }
      }
      if (allow) allow.onclick = () => { if (!allow.disabled) answer("accept") }
      update = busy => {
        const written = Boolean(request.feedback && note.value.trim())
        const problem = written ? feedbackProblem(note.value) : ""
        if (decline) {
          decline.disabled = !ready || busy || Boolean(problem)
          const label = written ? "Decline with note" : "Decline"
          if (decline.textContent !== label) decline.textContent = label
        }
        if (allow) allow.disabled = !ready || busy || written
        return problem || (written && allow ? "Clear the decline note to allow this request." : "")
      }
    } else {
      const saved = drafts.get(client.selected)
      const draft = saved?.key === key ? saved.draft :
        request.questions.map(() => ({ selected: [], text: "" }))
      drafts.set(client.selected, { key, draft })
      for (const question of request.questions) {
        container.append(choices(question, total, draft[question.id], () => refresh()))
      }
      const send = button("Send answer", true)
      send.setAttribute("aria-describedby", status.id)
      const missing = el("div", "request-missing")
      send.onclick = () => { if (!send.disabled) answer(draft) }
      container.onkeydown = event => {
        if (event.key === "Enter" && (event.metaKey || event.ctrlKey) && !event.isComposing && !event.repeat) {
          event.preventDefault()
          send.click()
        }
      }
      let shown
      update = busy => {
        const open = unanswered(request, draft)
        send.disabled = !ready || busy || open.length > 0
        const hint = !ready ? "" : open.length ? "Answer every question to send." : "Ready to send."
        const names = open.map(question => question.id).join()
        if (names === shown) return hint
        shown = names
        missing.replaceChildren()
        if (!open.length || total < 2) return hint
        missing.append(el("span", "", open.length === 1 ? "Still to answer:" : `${open.length} still to answer:`))
        for (const question of open) {
          const jump = el("button", "", "Question " + (Number(question.id) + 1))
          jump.type = "button"
          jump.onclick = () => container.querySelector(`#question-${question.id} input, #question-${question.id} textarea`)?.focus()
          missing.append(jump)
        }
        return hint
      }
      container.append(missing)
    }
    refresh = () => {
      const busy = Boolean(client.change)
      const hint = update(busy)
      stop.disabled = busy || client.activeRun?.id !== request.runId
      const text = progress(client, key, answered) || hint
      if (status.textContent !== text) status.textContent = text
    }
    container.append(status, actions)
    refresh()
    stopWatching = afterReading(actions, value => {
      if (displayed !== key) return
      ready = value
      refresh()
    })
  }
}
