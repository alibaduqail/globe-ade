import { browserLogout, browserSession, PairingError, socketURL } from "./session.mjs"

// Each connection starts with a fresh session check and fresh subscriptions.
// A lost write belongs to the old socket. Never enqueue it on a new one.
export class Connection {
  #socket
  #attempt = 0
  #next = 0
  #backoff = 1000
  #heartbeat
  #retry
  #expiry
  #calls = new Map()

  constructor({ origin, fetch, openSocket, status, authenticated }) {
    this.url = socketURL(origin)
    this.fetch = fetch
    this.openSocket = openSocket
    this.status = status
    this.authenticated = authenticated
  }

  close() {
    ++this.#attempt
    clearTimeout(this.#retry)
    clearInterval(this.#heartbeat)
    const socket = this.#socket
    this.#socket = undefined
    socket?.close()
    this.#calls.clear()
  }

  #pair(message) {
    this.close()
    clearTimeout(this.#expiry)
    this.status("pair", message)
  }

  #lost() {
    this.close()
    this.status("offline", "Connection lost. Reconnecting to Globe…")
    this.#retry = setTimeout(() => this.connect(), this.#backoff)
    this.#backoff = Math.min(30000, this.#backoff * 2)
  }

  async connect(code) {
    this.close()
    const attempt = this.#attempt
    this.status("connecting", code ? "Pairing with Globe…" : "Connecting to Globe…")
    try {
      const session = await browserSession(this.fetch, code)
      if (this.#attempt !== attempt) return
      if (!session) return this.#pair("")
      const expires = session.expires - Date.now()
      const expired = () => this.#pair("Your session expired. Open a new pairing link.")
      if (expires <= 0) return expired()
      clearTimeout(this.#expiry)
      this.#expiry = setTimeout(expired, expires)
      const ws = this.openSocket(this.url)
      this.#socket = ws
      let awaitingPong = false
      const lost = () => { if (this.#socket === ws) this.#lost() }
      ws.onclose = ws.onerror = lost
      ws.onopen = () => {
        if (this.#socket === ws) this.authenticated(session)
      }
      ws.onmessage = ({ data }) => {
        if (this.#socket !== ws) return
        try {
          const frame = JSON.parse(data)
          if (frame._tag === "Pong") awaitingPong = false
          else this.#receive(frame)
        } catch {
          this.#lost()
        }
      }
      this.#heartbeat = setInterval(() => {
        if (ws.readyState !== 1 || awaitingPong ||
            [...this.#calls.values()].some(call => call.deadline < Date.now())) return lost()
        awaitingPong = true
        this.#write({ _tag: "Ping" })
      }, 20000)
    } catch (error) {
      if (this.#attempt !== attempt) return
      if (error instanceof PairingError) this.#pair(error.message)
      else if (code) this.#pair("Pairing was interrupted. Check the connection and open a new link.")
      else this.#lost()
    }
  }

  async signOut(sessionId) {
    this.end()
    const attempt = this.#attempt
    this.status("connecting", "Signing out…")
    try {
      await browserLogout(this.fetch, sessionId)
    } catch {
      // The session may still be live. Check it again instead of claiming success.
      if (this.#attempt === attempt) this.connect()
      return false
    }
    if (this.#attempt === attempt) this.status("pair", "Signed out. Open a new pairing link to return.")
    return true
  }

  synced() {
    this.#backoff = 1000
  }

  #receive(frame) {
    const { requestId, _tag } = frame
    const call = this.#calls.get(requestId)
    if (!call) return // Interrupt can race the last frame of an old subscription.
    if (_tag === "Chunk" && call.chunk && Array.isArray(frame.values)) {
      call.deadline = Infinity
      this.#write({ _tag: "Ack", requestId })
      if (this.#calls.has(requestId)) call.chunk(frame.values)
    } else if (_tag === "Exit") {
      this.#calls.delete(requestId)
      call.exit(frame.exit)
    } else {
      this.#lost()
    }
  }

  #write(frame) {
    try {
      this.#socket.send(typeof frame === "string" ? frame : JSON.stringify(frame))
    } catch {
      this.#lost()
    }
  }

  request(tag, payload, exit, chunk) {
    const id = ++this.#next
    const frame = JSON.stringify({ _tag: "Request", id, tag, payload, headers: [] })
    if (new TextEncoder().encode(frame).length > 2 * 1024 * 1024) {
      exit({ _tag: "TooLarge" })
      return
    }
    this.#calls.set(id, { chunk, exit, deadline: Date.now() + 60000 })
    this.#write(frame)
    return id
  }

  interrupt(requestId) {
    if (this.#calls.delete(requestId)) this.#write({ _tag: "Interrupt", requestId })
  }

  end() {
    this.close()
    clearTimeout(this.#expiry)
  }
}
