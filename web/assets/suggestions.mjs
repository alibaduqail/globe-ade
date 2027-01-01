// A guest from a suggestion link can queue text for one thread. The owner
// reviews each suggestion in Globe. Nothing here reaches an agent directly.
import { el, time } from "./conversation.mjs"

const states = new Map([
  ["pending", "Waiting for the owner"], ["sending", "Sending"], ["sent", "Sent to the agent"],
  ["queued", "Queued after the current reply"], ["declined", "Declined"], ["withdrawn", "Withdrawn"],
  ["failed", "Not sent"], ["expired", "Expired"], ["revoked", "Access ended"],
])
const reasons = new Map([
  ["stale", "The thread’s settings changed, so Globe didn’t send it."],
  ["missing", "The thread is no longer shared."],
  ["busy", "The thread couldn’t take it."],
  ["unknown", "Delivery is uncertain. Check the conversation."],
])
const uncertain = "Globe could not confirm this suggestion. Check the list below before sending it again."
const text = value => typeof value === "string"
const proposalId = value => text(value) && /^[A-Za-z0-9_-]{1,64}$/.test(value)

function readReceipt(value) {
  if (!value || !proposalId(value.proposalId) || !text(value.text) || !states.has(value.state)) return null
  return {
    id: value.proposalId, text: value.text, state: value.state, createdAt: value.createdAt,
    reason: value.state === "failed" && reasons.has(value.reason) ? value.reason : null,
  }
}

// Every chunk is a complete snapshot. A malformed one is ignored, never merged.
export function readProposals(value) {
  if (!value || !text(value.threadId) || !value.threadId || !Array.isArray(value.proposals) ||
      typeof value.active !== "boolean") return null
  const proposals = value.proposals.map(readReceipt)
  if (proposals.includes(null) || new Set(proposals.map(item => item.id)).size !== proposals.length) return null
  const limit = (name, fallback) => Number.isSafeInteger(value.limits?.[name]) && value.limits[name] > 0 ?
    value.limits[name] : fallback
  return {
    threadId: value.threadId, active: value.active, expiresAt: value.expiresAt, proposals,
    limits: { pending: limit("pending", 3), textBytes: limit("textBytes", 16384) },
  }
}

export function suggestionProblem(value, limits = { textBytes: 16384 }) {
  const body = value.replace(/^\s+/u, "")
  if (!body) return "Write a suggestion first."
  if (/[\p{Cc}]/u.test(body.replace(/[\t\r\n]/g, ""))) return "Remove control characters before sending."
  if (body.startsWith("/")) return "Slash commands can’t be suggested."
  if (new TextEncoder().encode(body).length > limits.textBytes) return "Shorten the suggestion to send it."
  return ""
}

export const receiptLabel = receipt => states.get(receipt.state)
export const receiptReason = receipt => receipt.reason ? reasons.get(receipt.reason) : ""

export class Suggestions {
  #client
  #changed
  #stop
  #epoch
  #session
  state
  draft = ""
  // The suggestion in flight or awaiting review after an uncertain reply.
  pending
  failure = ""
  ended = false

  constructor(client, changed) {
    this.#client = client
    this.#changed = changed
  }

  get available() {
    const { session, phase } = this.#client
    return phase === "online" && session?.guest === true && session.proposals === true
  }

  get threadId() { return this.state?.threadId }

  get open() {
    return this.available && !this.ended && this.state?.active === true
  }

  get waiting() {
    return this.state ? this.state.proposals.filter(item => item.state === "pending").length : 0
  }

  // Follow the client. A new socket gets a new stream, a new session a clean slate.
  sync() {
    const client = this.#client
    if (this.#session !== client.session?.id) {
      this.#session = client.session?.id
      this.draft = ""
      this.pending = this.state = undefined
      this.failure = ""
      this.ended = false
    }
    if (!this.available) {
      this.#stop?.()
      this.#stop = this.#epoch = undefined
      return
    }
    if (this.#epoch === client.epoch || this.ended) return
    this.#stop?.()
    const epoch = this.#epoch = client.epoch
    this.#stop = client.watch("orbit.guest.proposals", {}, value => {
      if (this.#epoch !== epoch) return
      const next = readProposals(value)
      if (!next || (this.state && next.threadId !== this.state.threadId)) return
      this.state = next
      if (this.pending?.state === "uncertain" && next.proposals.some(item => item.id === this.pending.id)) {
        this.#landed()
      }
      if (!next.active) this.ended = true
      this.#changed()
    }, error => {
      if (this.#epoch !== epoch) return
      this.#stop = undefined
      // A stream the host ended means the session is over. A lost socket
      // reconnects with a new epoch and a new stream.
      if (error?.completed || error?.data?._tag === "OrbitGuestProposalError") this.ended = true
      else this.#epoch = undefined
      this.#changed()
    })
  }

  edit(value) {
    if (!this.pending) this.draft = value
  }

  get problem() {
    return suggestionProblem(this.draft, this.state?.limits)
  }

  get canPropose() {
    return this.open && !this.pending && !this.problem && this.waiting < this.state.limits.pending &&
      this.#client.selected === this.threadId
  }

  propose() {
    if (!this.canPropose) return false
    this.#send({ id: "s-" + crypto.randomUUID(), text: this.draft.replace(/^\s+/u, ""), state: "sending" })
    return true
  }

  // Safe only with the same ID and text, which the host answers with the same receipt.
  retry() {
    if (this.pending?.state !== "uncertain" || !this.open) return false
    this.#send({ ...this.pending, state: "sending", problem: "" })
    return true
  }

  // The guest looked at the receipts and wants to write something new.
  checked() {
    if (this.pending && this.pending.state !== "sending") this.pending = undefined
    this.#changed()
  }

  #landed() {
    if (this.draft.replace(/^\s+/u, "") === this.pending.text) this.draft = ""
    this.pending = undefined
  }

  #send(pending) {
    const epoch = this.#client.epoch
    this.pending = pending
    this.#changed()
    this.#client.call("orbit.guest.propose", { threadId: this.threadId, proposalId: pending.id, text: pending.text })
      .then(value => {
        if (this.pending !== pending) return
        const receipt = readReceipt(value?.proposal)
        if (receipt?.id !== pending.id) throw Object.assign(new Error(uncertain), { uncertain: true })
        if (this.state && !this.state.proposals.some(item => item.id === receipt.id)) {
          this.state = { ...this.state, proposals: [receipt, ...this.state.proposals] }
        }
        this.#landed()
      })
      .catch(error => {
        if (this.pending !== pending) return
        const reason = error?.data?.reason
        if (error?.uncertain || reason === "unknown" || this.#client.epoch !== epoch) {
          this.pending = { ...pending, state: "uncertain", problem: uncertain }
        } else {
          this.pending = undefined
          this.failure = error?.message || "Globe declined this suggestion."
        }
      })
      .finally(() => this.#changed())
  }

  withdraw(id) {
    const receipt = this.state?.proposals.find(item => item.id === id)
    if (!this.open || receipt?.state !== "pending") return false
    this.#client.call("orbit.guest.withdraw", { proposalId: id }).then(value => {
      const next = readReceipt(value?.proposal)
      if (next?.id === id && this.state?.proposals.some(item => item.id === id)) {
        this.state = { ...this.state, proposals: this.state.proposals.map(item => item.id === id ? next : item) }
      }
    }, error => {
      this.failure = error?.message || "Globe could not withdraw the suggestion."
    }).finally(() => this.#changed())
    return true
  }
}

// The receipts and the form, drawn into the footer section. Text only.
export function suggestionView(section, suggestions, client, announce) {
  const list = el("ol", "suggestion-list")
  list.setAttribute("aria-label", "Your suggestions")
  const heading = el("h2", "", "Suggest a message")
  heading.id = "suggest-title"
  const intro = el("p", "", "The owner reviews each suggestion in Globe before the agent sees it.")
  const field = el("textarea")
  field.id = "suggestion"
  field.rows = 2
  field.autocomplete = "off"
  field.dir = "auto"
  field.setAttribute("aria-label", "Suggestion")
  field.placeholder = "Suggest what the agent should do next…"
  const row = el("div", "send-row")
  const hint = el("span", "suggestion-hint")
  hint.id = "suggestion-hint"
  field.setAttribute("aria-describedby", hint.id)
  const retry = el("button", "", "Send again")
  const checked = el("button", "", "I checked")
  const submit = el("button", "primary", "Suggest")
  for (const button of [retry, checked, submit]) button.type = "button"
  row.append(hint, retry, checked, submit)
  section.replaceChildren(heading, intro, list, field, row)
  let drawn

  const send = () => {
    if (suggestions.propose()) announce("Sending your suggestion…")
  }
  field.oninput = () => {
    suggestions.failure = ""
    suggestions.edit(field.value)
    render()
  }
  field.onkeydown = event => {
    if (event.key === "Enter" && (event.ctrlKey || event.metaKey) && !event.isComposing && !event.repeat) {
      event.preventDefault()
      send()
    }
  }
  submit.onclick = send
  retry.onclick = () => suggestions.retry()
  checked.onclick = () => suggestions.checked()

  function receipts() {
    const proposals = suggestions.state?.proposals ?? []
    if (drawn === proposals) return
    drawn = proposals
    list.replaceChildren(...proposals.map(receipt => {
      const item = el("li", "suggestion")
      item.dataset.state = receipt.state
      const body = el("p", "", receipt.text)
      body.dir = "auto"
      const meta = el("div", "suggestion-meta")
      meta.append(el("strong", "", receiptLabel(receipt)), time(receipt.createdAt))
      item.append(body, meta)
      const reason = receiptReason(receipt)
      if (reason) item.append(el("small", "", reason))
      if (receipt.state === "pending" && suggestions.open) {
        const withdraw = el("button", "", "Withdraw")
        withdraw.type = "button"
        withdraw.onclick = () => {
          if (suggestions.withdraw(receipt.id)) announce("Withdrawing the suggestion…")
        }
        meta.append(withdraw)
      }
      return item
    }))
  }

  function render() {
    receipts()
    const pending = suggestions.pending
    if (field.value !== (pending?.text ?? suggestions.draft)) field.value = pending?.text ?? suggestions.draft
    field.readOnly = Boolean(pending)
    field.disabled = !suggestions.open
    const typed = suggestions.draft && suggestions.problem
    const full = suggestions.open && suggestions.waiting >= (suggestions.state?.limits.pending ?? 3)
    hint.textContent = !suggestions.open ? (suggestions.state || suggestions.ended ?
      "Suggestions are closed for this session." : "Connecting suggestions…") :
      pending?.state === "sending" ? "Sending…" : pending?.problem || suggestions.failure || typed ||
      (full ? "Wait for the owner to review a suggestion before adding another." :
        (client.selected === suggestions.threadId ? "" : "Open the shared thread to suggest."))
    hint.classList.toggle("invalid", Boolean(pending?.problem || suggestions.failure || typed))
    retry.hidden = checked.hidden = pending?.state !== "uncertain"
    submit.disabled = !suggestions.canPropose
  }

  return render
}
