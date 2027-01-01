// Rename, pin and snooze the open thread. Only what the host says it supports.
import { el } from "./conversation.mjs"

export function tomorrow(now) {
  const at = new Date(now)
  at.setDate(at.getDate() + 1)
  at.setHours(9, 0, 0, 0)
  return at
}

export function managementActions(row, capabilities, now = new Date()) {
  const actions = []
  if (capabilities.threadPinning) {
    actions.push(row.pinnedAt ? { label: "Unpin", body: { type: "thread.unpin" } } :
      { label: "Pin", body: { type: "thread.pin" } })
  }
  if (capabilities.threadSnooze) {
    if (row.snoozedUntil) actions.push({ label: "Wake now", body: { type: "thread.unsnooze", reason: "user" } })
    else {
      for (const [label, until] of [["Snooze for 1 hour", new Date(now.getTime() + 3600000)],
        ["Snooze until tomorrow", tomorrow(now)]]) {
        actions.push({ label, body: { type: "thread.snooze", snoozedUntil: until.toISOString() } })
      }
    }
  }
  return actions
}

export function titleProblem(title) {
  if (!title.trim()) return "Write a name first."
  return /\p{Cc}/u.test(title.trim()) ? "Remove line breaks and control characters." : ""
}

export async function changeThread(client, threadId, body) {
  if (!client.session?.operate || !client.shell?.threads.has(threadId)) {
    throw new Error("This thread can no longer be changed here.")
  }
  const receipt = await client.call("orchestration.dispatchCommand",
    { commandId: crypto.randomUUID(), threadId, ...body })
  if (!Number.isSafeInteger(receipt?.sequence)) {
    throw new Error("Globe could not confirm the change. Check the thread before trying again.")
  }
}

export function manager(dialog, client, announce) {
  let opened

  function close() {
    opened = undefined
    if (dialog.open) dialog.close()
    dialog.replaceChildren()
  }

  async function open() {
    const row = client.row
    if (!row || !client.session.operate) return
    close()
    const token = opened = { id: row.id, epoch: client.epoch, title: row.title }
    const heading = el("h2", "", "Manage thread")
    heading.id = "manage-title"
    const state = el("p", "", "Checking what this host supports…")
    state.setAttribute("role", "status")
    const done = el("button", "", "Close")
    done.type = "button"
    done.onclick = close
    dialog.replaceChildren(heading, state, done)
    dialog.showModal()
    let capabilities
    try {
      capabilities = (await client.call("server.getConfig", {}))?.environment?.capabilities ?? {}
    } catch (error) {
      if (opened === token) state.textContent = error.message
      return
    }
    if (opened !== token || client.row?.id !== token.id) return
    const controls = []
    const apply = async body => {
      if (opened !== token || client.epoch !== token.epoch || client.row?.id !== token.id) return close()
      for (const control of controls) control.disabled = true
      state.textContent = "Saving…"
      try {
        await changeThread(client, token.id, body)
        if (opened !== token) return
        close()
        announce("Thread updated.")
      } catch (error) {
        // A write with an unknown outcome is not offered again from this dialog.
        if (opened !== token) return
        state.textContent = error.message
        if (!error.uncertain) for (const control of controls) control.disabled = false
      }
    }
    state.textContent = ""
    if (capabilities.threadPinning) {
      const form = el("form")
      const label = el("label", "", "Name")
      const input = el("input")
      input.value = token.title
      input.maxLength = 200
      input.autocomplete = "off"
      input.dir = "auto"
      label.append(input)
      const save = el("button", "primary", "Rename")
      form.append(label, save)
      form.onsubmit = event => {
        event.preventDefault()
        const problem = titleProblem(input.value)
        if (problem) state.textContent = problem
        else apply({ type: "thread.metadata.update", title: input.value.trim() })
      }
      controls.push(input, save)
      dialog.insertBefore(form, state)
    }
    const row_ = el("div", "actions")
    for (const action of managementActions(client.row, capabilities)) {
      const button = el("button", "", action.label)
      button.type = "button"
      button.onclick = () => apply(action.body)
      controls.push(button)
      row_.append(button)
    }
    dialog.insertBefore(row_, state)
    if (!controls.length) state.textContent = "This host doesn’t support changing threads from the browser."
  }

  return {
    open,
    sync() {
      if (opened && (client.phase !== "online" || client.epoch !== opened.epoch ||
          client.selected !== opened.id)) close()
    },
  }
}
