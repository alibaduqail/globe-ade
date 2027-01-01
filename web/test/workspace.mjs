// Real, isolated resources for the browser and mobile clients. This fixture
// never uses a saved Globe profile, a real provider or an external MCP service.
import { execFileSync } from "node:child_process"
import { once } from "node:events"
import { createServer } from "node:http"
import { join } from "node:path"
import { writeFileSync } from "node:fs"
import { randomUUID } from "node:crypto"
import { projectKey, runHost } from "./loopback.mjs"

const uri = "ui://demo/counter"
const page = '<!doctype html><meta charset="utf-8"><style>body{font:16px system-ui}button{padding:10px}</style>' +
  '<h1>Fixture counter</h1><button type="button">Increment</button><output>Waiting</output>' +
  '<script>const send=(m)=>parent.postMessage({jsonrpc:"2.0",...m},"*");' +
  'send({id:1,method:"ui/initialize",params:{protocolVersion:"2026-01-26",appCapabilities:{},appInfo:{name:"fixture",version:"1"}}});' +
  'onmessage=({data:m})=>{if(m.id===1)send({method:"ui/notifications/initialized"});' +
  'const r=m.method==="ui/notifications/tool-result"?m.params:m.result;' +
  'if(r?.content)document.querySelector("output").textContent=r.content[0].text};' +
  'document.querySelector("button").onclick=()=>send({id:2,method:"tools/call",params:{name:"count",arguments:{add:2}}});</script>'

async function demo(t) {
  const session = randomUUID()
  const calls = []
  const requests = []
  const server = createServer(async (req, res) => {
    const chunks = []
    for await (const chunk of req) chunks.push(chunk)
    const body = JSON.parse(Buffer.concat(chunks).toString())
    const { id, method, params } = body
    requests.push(method)
    if (req.url !== "/mcp" || req.headers.cookie || req.headers.authorization ||
        (method !== "initialize" && req.headers["mcp-session-id"] !== session)) {
      res.writeHead(403).end()
      return
    }
    const ok = result => {
      res.setHeader("content-type", "application/json")
      res.end(JSON.stringify({ jsonrpc: "2.0", id, result }))
    }
    if (method === "initialize") {
      res.setHeader("mcp-session-id", session)
      return ok({ protocolVersion: params.protocolVersion, capabilities: { tools: {}, resources: {} },
        serverInfo: { name: "demo", version: "1" } })
    }
    if (method === "notifications/initialized") return res.writeHead(202).end()
    if (method === "tools/list") {
      const inputSchema = { type: "object", properties: { add: { type: "integer" } } }
      return ok({ tools: [
        { name: "count", title: "Count", inputSchema, _meta: { ui: { resourceUri: uri } } },
        { name: "unlinked", inputSchema },
        { name: "private", inputSchema, _meta: { ui: { resourceUri: uri, visibility: ["model"] } } },
      ] })
    }
    if (method === "tools/call" && params.name === "count") {
      calls.push(params.arguments)
      return ok({ content: [{ type: "text", text: "Count " + (params.arguments.add ?? 1) }] })
    }
    if (method === "resources/read" && params.uri === uri) {
      return ok({ contents: [{ uri, mimeType: "text/html;profile=mcp-app", text: page }] })
    }
    res.writeHead(400).end()
  })
  server.listen(0, "127.0.0.1")
  await once(server, "listening")
  t.after(() => { server.closeAllConnections(); server.close() })
  return { origin: "http://127.0.0.1:" + server.address().port, calls, requests }
}

export async function workspace(t) {
  const mcp = await demo(t)
  const service = await runHost(t, false, {
    extra: ["--workflows", "--files", "--edit-files", "--git-write", "--terminal", "--mcp-apps"],
    prepare({ data, project, home }) {
      const local = { url: mcp.origin + "/mcp" }
      writeFileSync(join(data, "tools.json"), JSON.stringify({
        mcpServers: { unrelated: local },
        projectSettingsOverrides: { [projectKey(project)]: { mcpServers: {
          demo: local, disabled: { ...local, enabled: false },
        } } },
      }), { mode: 0o600 })
      const git = (...args) => execFileSync("/usr/bin/git", args, {
        cwd: project, env: { HOME: home, PATH: "/usr/bin:/bin", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null" },
      })
      git("init", "--quiet", "--template=", "-b", "work")
      git("config", "user.name", "Fixture")
      git("config", "user.email", "fixture@example.invalid")
      writeFileSync(join(project, "note.txt"), "original\n")
      git("add", "--", "note.txt")
      git("commit", "-qm", "Start")
    },
  })
  return Object.assign(service, { mcp, projectId: projectKey(service.project) })
}
