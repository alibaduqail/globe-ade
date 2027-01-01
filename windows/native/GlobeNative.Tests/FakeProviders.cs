using System.Text;
using System.Text.Json.Nodes;
using Globe.Native.Local;

namespace Globe.Native.Tests;

/// <summary>
/// The test program started again as a provider CLI. The Claude stand-in replays
/// a recording from fixtures/claude-code and checks each line Globe writes back
/// against the recorded one. The Codex stand-in is a scripted app server that
/// checks the folder, sandbox and approval settings Globe sends.
/// Everything it sees goes to a record file that the test reads afterwards.
/// </summary>
static class FakeProviders
{
    public const string ClaudeFlag = "--fake-claude";
    public const string CodexFlag = "--fake-codex";

    static readonly UTF8Encoding Utf8 = new(false);

    /// <summary>args: --fake-claude FIXTURE RECORD rewrite|keep, then Globe's arguments.</summary>
    public static int Claude(string[] args)
    {
        string fixture = args[1];
        var record = new Recorder(args[2]);
        bool rewrite = args[3] == "rewrite";
        RecordStart(record, args[4..]);
        string scenario = Path.GetFileNameWithoutExtension(fixture);
        string here = JsonValue.Create(LocalProject.RealPath(Environment.CurrentDirectory))!.ToJsonString()[1..^1];

        using var input = new StreamReader(Console.OpenStandardInput(), Utf8);
        using var output = new StreamWriter(Console.OpenStandardOutput(), Utf8) { AutoFlush = true, NewLine = "\n" };
        foreach (string raw in File.ReadLines(fixture))
        {
            JsonNode line = JsonNode.Parse(raw)!;
            JsonNode? msg = line["msg"];
            switch (line["dir"]!.GetValue<string>())
            {
                case "out":
                    string text = msg!.ToJsonString();
                    if (rewrite) text = text.Replace("/private/tmp/globe-fixture/" + scenario, here, StringComparison.Ordinal);
                    output.WriteLine(text);
                    break;
                case "in":
                    string? got = input.ReadLine();
                    if (got is null)
                    {
                        record.Add("violation", $"stdin closed while waiting for {Brief(msg)}");
                        return 2;
                    }
                    record.Add("received", got);
                    string? problem = Compare(msg!, got);
                    if (problem is not null)
                    {
                        record.Add("violation", problem);
                        return 3;
                    }
                    break;
                case "host":
                    switch (msg?["action"]?.GetValue<string>())
                    {
                        case "stdin_closed":
                            while (input.ReadLine() is { } extra) record.Add("received", extra);
                            record.Add("stdin", "closed");
                            break;
                        case "hang":
                            record.Add("hang", "ignoring everything");
                            Thread.Sleep(Timeout.Infinite);
                            break;
                    }
                    break;
                case "end":
                    return msg?["exit_code"] is JsonValue code && code.TryGetValue(out int exit) ? exit : 0;
            }
        }
        return 0;
    }

    static string? Compare(JsonNode expected, string actualText)
    {
        JsonNode? actual;
        try
        {
            actual = JsonNode.Parse(actualText);
        }
        catch (System.Text.Json.JsonException)
        {
            return "Globe wrote a line that is not JSON.";
        }
        string? Field(JsonNode? node, params string[] path)
        {
            foreach (string key in path) node = node is JsonObject obj ? obj[key] : null;
            return node is JsonValue value && value.TryGetValue(out string? text) ? text : null;
        }
        string? type = Field(expected, "type");
        if (Field(actual, "type") != type) return $"expected a {type} line, got {actualText}";
        return type switch
        {
            "user" when Field(actual, "message", "content") != Field(expected, "message", "content") =>
                "the prompt differs from the recording",
            "control_response" when Field(actual, "response", "request_id") != Field(expected, "response", "request_id") =>
                "the answer names another request",
            "control_response" when Field(actual, "response", "response", "behavior") != Field(expected, "response", "response", "behavior") =>
                $"expected behavior {Field(expected, "response", "response", "behavior")}, got {actualText}",
            "control_request" when Field(actual, "request", "subtype") != Field(expected, "request", "subtype") =>
                "expected another control request",
            _ => null
        };
    }

    /// <summary>args: --fake-codex SCENARIO RECORD read-only|supervised, then Globe's arguments.</summary>
    public static int Codex(string[] args)
    {
        string scenario = args[1];
        var record = new Recorder(args[2]);
        string expectedSandbox = args[3] == "read-only" ? "readOnly" : "workspaceWrite";
        RecordStart(record, args[4..]);
        string here = LocalProject.RealPath(Environment.CurrentDirectory);
        string thread = scenario == "resume" ? "thread-saved" : "thread-new";

        using var input = new StreamReader(Console.OpenStandardInput(), Utf8);
        using var output = new StreamWriter(Console.OpenStandardOutput(), Utf8) { AutoFlush = true, NewLine = "\n" };
        void Send(JsonObject message) => output.WriteLine(message.ToJsonString());
        void Violation(string why) => record.Add("violation", why);
        JsonObject Note(string method, JsonObject parameters) => new() { ["method"] = method, ["params"] = parameters };
        JsonObject Ids(JsonObject extra)
        {
            extra["threadId"] = thread;
            extra["turnId"] = "turn-1";
            return extra;
        }
        JsonNode? Next()
        {
            string? line = input.ReadLine();
            if (line is null) return null;
            record.Add("received", line);
            return JsonNode.Parse(line);
        }
        JsonNode? WaitFor(Func<JsonNode, bool> match)
        {
            while (Next() is { } message)
            {
                if (match(message)) return message;
            }
            return null;
        }

        while (Next() is { } message)
        {
            string? method = message["method"]?.GetValue<string>();
            JsonNode? id = message["id"];
            JsonNode? p = message["params"];
            switch (method)
            {
                case "initialize":
                    if (p?["clientInfo"]?["name"]?.GetValue<string>() != "globe") Violation("initialize without Globe's client name");
                    Send(new JsonObject { ["id"] = id?.DeepClone(), ["result"] = new JsonObject { ["userAgent"] = "fake-codex" } });
                    break;
                case "initialized":
                    break;
                case "thread/start" or "thread/resume":
                    string? cwd = p?["cwd"]?.GetValue<string>();
                    if (cwd is null || !LocalProject.SamePath(cwd, here)) Violation($"thread opened in {cwd}, not {here}");
                    if (p?["sandbox"]?.GetValue<string>() != "read-only") Violation("thread loaded with write access");
                    if (p?["approvalPolicy"]?.GetValue<string>() != "untrusted") Violation("approval policy is not untrusted");
                    if (p?["approvalsReviewer"]?.GetValue<string>() != "user") Violation("approvals not reviewed by the user");
                    bool marked = p?["config"]?["projects"] is JsonObject projects
                        && projects.Any(entry => LocalProject.SamePath(entry.Key, here)
                            && entry.Value?["trust_level"]?.GetValue<string>() == "untrusted");
                    if (!marked) Violation("project not marked untrusted");
                    if (method == "thread/resume" && p?["threadId"]?.GetValue<string>() != "thread-saved") Violation("resumed another thread");
                    if ((method == "thread/resume") != (scenario == "resume")) Violation($"unexpected {method}");
                    Send(new JsonObject
                    {
                        ["id"] = id?.DeepClone(),
                        ["result"] = new JsonObject
                        {
                            ["thread"] = new JsonObject { ["id"] = thread },
                            ["model"] = "fake-model",
                            ["modelProvider"] = "openai",
                            ["cwd"] = here,
                            ["sandbox"] = new JsonObject { ["type"] = "readOnly", ["networkAccess"] = false },
                            ["approvalPolicy"] = scenario == "wrong-policy" ? "never" : "untrusted",
                            ["approvalsReviewer"] = "user"
                        }
                    });
                    break;
                case "turn/start":
                    if (scenario == "wrong-policy") Violation("a turn started after Codex ignored the permissions");
                    if (p?["threadId"]?.GetValue<string>() != thread) Violation("turn for another thread");
                    if (p?["sandboxPolicy"]?["type"]?.GetValue<string>() != expectedSandbox) Violation($"turn sandbox is not {expectedSandbox}");
                    if (p?["sandboxPolicy"]?["networkAccess"]?.GetValue<bool>() != false) Violation("turn has network access");
                    if (p?["approvalPolicy"]?.GetValue<string>() != "untrusted") Violation("turn approval policy is not untrusted");
                    if (p?["approvalsReviewer"]?.GetValue<string>() != "user") Violation("turn approvals not reviewed by the user");
                    Send(new JsonObject { ["id"] = id?.DeepClone(), ["result"] = new JsonObject { ["turn"] = new JsonObject { ["id"] = "turn-1", ["status"] = "inProgress" } } });
                    Send(Note("turn/started", new JsonObject { ["threadId"] = thread, ["turn"] = new JsonObject { ["id"] = "turn-1", ["status"] = "inProgress" } }));
                    string reply = "Hello from Codex";
                    if (scenario is "approve" or "outside")
                    {
                        string folder = scenario == "outside" ? Path.GetDirectoryName(here)! : here;
                        Send(Note("item/started", Ids(new JsonObject { ["item"] = new JsonObject { ["type"] = "commandExecution", ["id"] = "cmd", ["command"] = "echo hi", ["cwd"] = folder } })));
                        Send(new JsonObject
                        {
                            ["id"] = 50,
                            ["method"] = "item/commandExecution/requestApproval",
                            ["params"] = Ids(new JsonObject { ["itemId"] = "cmd", ["command"] = "echo hi", ["cwd"] = folder })
                        });
                        JsonNode? answer = WaitFor(m => m["id"]?.ToJsonString() == "50" && m["method"] is null);
                        string decision = answer?["result"]?["decision"]?.GetValue<string>() ?? "none";
                        record.Add("decision", decision);
                        reply = $"Command {decision}";
                    }
                    if (scenario == "interrupt")
                    {
                        Send(Note("item/agentMessage/delta", Ids(new JsonObject { ["itemId"] = "a", ["delta"] = "Working" })));
                        JsonNode? stop = WaitFor(m => m["method"]?.GetValue<string>() == "turn/interrupt");
                        if (stop?["params"]?["turnId"]?.GetValue<string>() != "turn-1") Violation("interrupt named another turn");
                        Send(new JsonObject { ["id"] = stop?["id"]?.DeepClone(), ["result"] = new JsonObject() });
                        Send(Note("turn/completed", new JsonObject { ["threadId"] = thread, ["turn"] = new JsonObject { ["id"] = "turn-1", ["status"] = "interrupted" } }));
                        break;
                    }
                    Send(Note("item/started", Ids(new JsonObject { ["item"] = new JsonObject { ["type"] = "agentMessage", ["id"] = "a", ["text"] = "" } })));
                    Send(Note("item/agentMessage/delta", Ids(new JsonObject { ["itemId"] = "a", ["delta"] = reply[..5] })));
                    Send(Note("item/agentMessage/delta", Ids(new JsonObject { ["itemId"] = "a", ["delta"] = reply[5..] })));
                    Send(Note("item/completed", Ids(new JsonObject { ["item"] = new JsonObject { ["type"] = "agentMessage", ["id"] = "a", ["text"] = reply } })));
                    Send(Note("turn/completed", new JsonObject { ["threadId"] = thread, ["turn"] = new JsonObject { ["id"] = "turn-1", ["status"] = "completed" } }));
                    break;
            }
        }
        record.Add("stdin", "closed");
        return 0;
    }

    static void RecordStart(Recorder record, string[] arguments)
    {
        var argv = new JsonArray();
        foreach (string argument in arguments) argv.Add(argument);
        record.Add("argv", argv.ToJsonString());
        record.Add("cwd", Environment.CurrentDirectory);
        record.Add("pid", Environment.ProcessId.ToString(System.Globalization.CultureInfo.InvariantCulture));
        record.Add("env:CLAUDECODE", Environment.GetEnvironmentVariable("CLAUDECODE") ?? "");
        record.Add("env:CLAUDE_CODE_DISABLE_AUTO_MEMORY", Environment.GetEnvironmentVariable("CLAUDE_CODE_DISABLE_AUTO_MEMORY") ?? "");
    }

    static string Brief(JsonNode? node)
    {
        string text = node?.ToJsonString() ?? "nothing";
        return text.Length > 120 ? text[..120] : text;
    }

    sealed class Recorder(string path)
    {
        public void Add(string kind, string value)
        {
            var line = new JsonObject { ["kind"] = kind, ["value"] = value };
            for (int attempt = 0; ; attempt++)
            {
                try
                {
                    using var stream = new FileStream(path, FileMode.Append, FileAccess.Write, FileShare.ReadWrite);
                    byte[] bytes = Utf8.GetBytes(line.ToJsonString() + "\n");
                    stream.Write(bytes, 0, bytes.Length);
                    return;
                }
                catch (IOException) when (attempt < 20)
                {
                    Thread.Sleep(25);
                }
            }
        }
    }
}
