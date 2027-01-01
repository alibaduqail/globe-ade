// Message search on the host. Titles are filtered locally from the shell.
export function matches(value, shell) {
  return (value?.matches ?? []).filter(match => match.projectId === shell.project.id &&
    shell.threads.has(match.threadId) && ["user", "assistant"].includes(match.source) &&
    typeof match.snippet === "string" && typeof match.messageId === "string")
}

export function messageSearch(client, changed, delay = 250) {
  const none = { query: "", matches: [], status: "" }
  let state = none
  let serial = 0
  let timer

  async function run(attempt, query) {
    let next
    try {
      const value = await client.call("orchestration.searchThreads",
        { query, limit: 20, projectIds: [client.shell.project.id] })
      if (attempt !== serial) return
      next = { query, matches: matches(value, client.shell), status: "" }
    } catch {
      if (attempt !== serial) return
      next = { query, matches: [], status: "Message search is unavailable." }
    }
    state = next
    changed()
  }

  return {
    get state() { return state },
    set(text) {
      const query = text.trim()
      if (query === state.query) return
      clearTimeout(timer)
      const attempt = ++serial
      if (query.length < 2 || query.length > 200 || client.phase !== "online") {
        state = { ...none, query }
        return
      }
      state = { query, matches: [], status: "Searching messages…" }
      timer = setTimeout(run, delay, attempt, query)
    },
    clear() {
      clearTimeout(timer)
      serial++
      state = none
    },
  }
}
