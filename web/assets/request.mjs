import { el } from "./conversation.mjs"
import { requestKey, responseFor } from "./projection.mjs"

function choices(question, draft, refresh) {
  const group = el("fieldset")
  group.append(el("legend", "", question.question))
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

export function requests(container, client, announce) {
  const drafts = new Map()
  let displayed, stopWatching, refresh, session
  return () => {
    if (session !== client.session?.id) {
      drafts.clear()
      session = client.session?.id
    }
    const request = client.question
    const key = request && requestKey(request)
    if (!request && client.detail && !client.detail.requests.length) drafts.delete(client.selected)
    if (displayed === key) {
      refresh?.()
      return
    }
    stopWatching?.()
    refresh = stopWatching = undefined
    container.replaceChildren()
    displayed = key
    if (!request) return
    const approval = request.type === "approval_request"
    const heading = approval ? "Review this request" : "The agent needs your input"
    announce(heading)
    container.append(el("h2", "", heading))
    const actions = el("div", "actions")
    const submit = (text, primary, value) => {
      const button = el("button", primary ? "primary" : "", text)
      button.type = "button"
      button.onclick = () => {
        if (!button.disabled && client.answer(key, value)) {
          refresh?.()
          announce("Sending your answer…")
        }
      }
      actions.append(button)
    }
    let ready = false
    if (approval) {
      container.append(el("p", "", request.prompt))
      if (request.reason) container.append(el("small", "", request.reason))
      const offered = decision => request.options.some(option => option.decision === decision)
      if (offered("decline")) submit("Decline", false, "decline")
      if (offered("accept")) submit("Allow once", true, "accept")
      refresh = () => {
        for (const button of actions.children) button.disabled = !ready || Boolean(client.change)
      }
    } else {
      const saved = drafts.get(client.selected)
      const draft = saved?.key === key ? saved.draft :
        request.questions.map(() => ({ selected: [], text: "" }))
      drafts.set(client.selected, { key, draft })
      for (const question of request.questions) {
        container.append(choices(question, draft[question.id], () => refresh()))
      }
      submit("Send answer", true, draft)
      refresh = () => {
        actions.firstChild.disabled = !ready || Boolean(client.change) || !responseFor(request, draft)
      }
    }
    container.append(actions)
    refresh()
    stopWatching = afterReading(actions.lastElementChild, value => {
      if (displayed !== key) return
      ready = value
      refresh()
    })
  }
}
