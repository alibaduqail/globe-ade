using System.Text.Json.Nodes;

namespace Globe.Native.Local;

/// <summary>
/// Codex app-server over stdio, following the messages Globe's Rust adapter
/// exchanges in <c>crates/globe-core/src/runtime/codex.rs</c>. Every command and
/// file change needs an answer: the approval policy is <c>untrusted</c> and the
/// reviewer is the user, never Codex's own automatic reviewer.
/// </summary>
public sealed class CodexProtocol : IProviderProtocol
{
    enum Phase
    {
        Initializing,
        Opening,
        Ready,
        Broken
    }

    const long InitializeId = 0;
    const long OpenId = 1;

    readonly AccessMode mode;
    readonly string root;
    readonly string? model;
    readonly string? resume;
    readonly string version;
    readonly Dictionary<string, JsonNode> open = new(StringComparer.Ordinal);
    readonly Dictionary<string, List<string>> changes = new(StringComparer.Ordinal);

    Phase phase = Phase.Initializing;
    long next = 2;
    string? thread;
    string? pendingPrompt;
    long? turnRequest;
    string? turn;
    bool interruptWanted;

    public CodexProtocol(AccessMode mode, string root, string? model, string? resume, string version)
    {
        this.mode = mode;
        this.root = root;
        this.model = model;
        this.resume = resume;
        this.version = version;
    }

    /// <summary>The sandbox each turn runs in. Network access stays off in both modes.</summary>
    public static JsonObject SandboxPolicy(AccessMode mode) => mode switch
    {
        AccessMode.ReadOnly => new JsonObject { ["type"] = "readOnly", ["networkAccess"] = false },
        AccessMode.Supervised => new JsonObject { ["type"] = "workspaceWrite", ["networkAccess"] = false },
        _ => throw new ArgumentOutOfRangeException(nameof(mode))
    };

    public ProviderStep Start()
    {
        var initialize = new JsonObject
        {
            ["method"] = "initialize",
            ["id"] = InitializeId,
            ["params"] = new JsonObject
            {
                ["capabilities"] = new JsonObject { ["experimentalApi"] = true },
                ["clientInfo"] = new JsonObject { ["name"] = "globe", ["title"] = "Globe ADE", ["version"] = version }
            }
        };
        return ProviderStep.Write(initialize.ToJsonString());
    }

    public ProviderStep Prompt(string text)
    {
        if (phase == Phase.Broken)
        {
            return ProviderStep.Signal(new TurnEndedSignal(TurnOutcome.Failed, "Codex is not running."));
        }
        if (phase != Phase.Ready)
        {
            pendingPrompt = text;
            return ProviderStep.Empty;
        }
        return StartTurn(text);
    }

    public ProviderStep Interrupt()
    {
        if (pendingPrompt is not null)
        {
            pendingPrompt = null;
            return ProviderStep.Signal(new TurnEndedSignal(TurnOutcome.Interrupted, "Stopped before the prompt was sent."));
        }
        if (turn is not null && thread is not null)
        {
            return ProviderStep.Write(InterruptLine(thread, turn));
        }
        if (turnRequest is not null)
        {
            interruptWanted = true;
        }
        return ProviderStep.Empty;
    }

    public ProviderStep Answer(string key, ApprovalAnswer answer)
    {
        if (!open.Remove(key, out JsonNode? wireId)) return ProviderStep.Empty;
        var result = new JsonObject { ["decision"] = answer.Allow ? "accept" : "decline" };
        return ProviderStep.Write(Reply(wireId, result));
    }

    public ProviderStep Read(string line)
    {
        JsonNode? msg = Json.Parse(line);
        if (msg is not JsonObject) return ProviderStep.Empty;
        string? method = Json.Str(msg, "method");
        JsonNode? id = Json.Get(msg, "id");
        if (method is null)
        {
            return id is JsonValue value && value.TryGetValue(out long serial) ? Response(serial, msg) : ProviderStep.Empty;
        }
        JsonNode? parameters = Json.Get(msg, "params");
        return id is null ? Notification(method, parameters) : ServerRequest(id, method, parameters);
    }

    ProviderStep Response(long serial, JsonNode msg)
    {
        JsonNode? result = Json.Get(msg, "result");
        JsonNode? error = Json.Get(msg, "error");
        if (serial == InitializeId && phase == Phase.Initializing)
        {
            if (result is not JsonObject)
            {
                phase = Phase.Broken;
                return ProviderStep.Signal(new FatalSignal("Codex did not start its app server. Update the Codex CLI and try again."));
            }
            phase = Phase.Opening;
            var initialized = new JsonObject { ["method"] = "initialized", ["params"] = new JsonObject() };
            return ProviderStep.Write(initialized.ToJsonString(), OpenLine());
        }
        if (serial == OpenId && phase == Phase.Opening)
        {
            return Opened(result, error);
        }
        if (turnRequest == serial)
        {
            turnRequest = null;
            if (error is not null || result is null)
            {
                interruptWanted = false;
                string message = Json.Str(error, "message") ?? "Codex did not start the turn.";
                return ProviderStep.Signal(new TurnEndedSignal(TurnOutcome.Failed, Json.Brief(message, 1000)));
            }
            turn ??= Json.Str(result, "turn", "id");
            if (interruptWanted && turn is not null && thread is not null)
            {
                interruptWanted = false;
                return ProviderStep.Write(InterruptLine(thread, turn));
            }
        }
        return ProviderStep.Empty;
    }

    ProviderStep Opened(JsonNode? result, JsonNode? error)
    {
        var signals = new List<ProviderSignal>();
        if (error is not null || result is null)
        {
            phase = Phase.Broken;
            string why = resume is not null
                ? "Codex could not reopen the saved thread."
                : "Codex could not open a thread. Check the model and that Codex is signed in.";
            if (resume is not null) signals.Add(new ResumeFailedSignal(why));
            if (pendingPrompt is not null)
            {
                pendingPrompt = null;
                signals.Add(new TurnEndedSignal(TurnOutcome.Failed, why));
            }
            signals.Add(new FatalSignal(why));
            return new ProviderStep([], signals);
        }

        string? id = Json.Str(result, "thread", "id");
        string? actualModel = Json.Str(result, "model");
        string? cwd = Json.Str(result, "cwd");
        string? reviewer = Json.Str(result, "approvalsReviewer");
        if (cwd is not null && cwd.StartsWith(@"\\?\", StringComparison.Ordinal)) cwd = cwd[4..];
        bool sameFolder = cwd is not null && Path.IsPathFullyQualified(cwd) && LocalProject.SamePath(Path.GetFullPath(cwd), root);
        bool permissions =
            Json.Str(result, "sandbox", "type") == "readOnly"
            && Json.Bool(Json.Get(result, "sandbox", "networkAccess")) != true
            && Json.Str(result, "approvalPolicy") == "untrusted"
            && (reviewer is null || reviewer == "user");
        string? problem =
            !LocalNames.IsValidSessionId(id) ? "Codex returned a thread id Globe can't use."
            : resume is not null && id != resume ? "Codex opened a different thread than the saved one."
            : !sameFolder ? "Codex opened the thread in a different folder."
            : model is not null && actualModel != model ? "Codex opened the thread with a different model."
            : !permissions ? "Codex did not apply the permissions chosen for this thread."
            : null;
        if (problem is not null)
        {
            phase = Phase.Broken;
            if (pendingPrompt is not null)
            {
                pendingPrompt = null;
                signals.Add(new TurnEndedSignal(TurnOutcome.Failed, problem));
            }
            signals.Add(new FatalSignal(problem));
            return new ProviderStep([], signals);
        }

        phase = Phase.Ready;
        thread = id;
        signals.Add(new SessionSignal(id!, actualModel));
        if (pendingPrompt is null) return new ProviderStep([], signals);
        string prompt = pendingPrompt;
        pendingPrompt = null;
        ProviderStep start = StartTurn(prompt);
        return new ProviderStep(start.Writes, [.. signals, .. start.Signals]);
    }

    ProviderStep StartTurn(string text)
    {
        long serial = next++;
        turnRequest = serial;
        turn = null;
        interruptWanted = false;
        var parameters = new JsonObject
        {
            ["threadId"] = thread,
            ["cwd"] = root,
            ["input"] = new JsonArray(new JsonObject { ["type"] = "text", ["text"] = text }),
            ["approvalPolicy"] = "untrusted",
            ["approvalsReviewer"] = "user",
            ["sandboxPolicy"] = SandboxPolicy(mode)
        };
        if (model is not null) parameters["model"] = model;
        var line = new JsonObject { ["id"] = serial, ["method"] = "turn/start", ["params"] = parameters };
        return ProviderStep.Write(line.ToJsonString());
    }

    string OpenLine()
    {
        var projects = new JsonObject();
        foreach (string folder in Ancestors(root))
        {
            projects[folder] = new JsonObject { ["trust_level"] = "untrusted" };
        }
        var parameters = new JsonObject
        {
            ["cwd"] = root,
            ["sandbox"] = "read-only",
            ["approvalPolicy"] = "untrusted",
            ["approvalsReviewer"] = "user",
            // An untrusted project loads none of its own .codex settings, hooks or servers.
            ["config"] = new JsonObject { ["projects"] = projects }
        };
        if (model is not null) parameters["model"] = model;
        string method = "thread/start";
        if (resume is not null)
        {
            method = "thread/resume";
            parameters["threadId"] = resume;
            parameters["excludeTurns"] = true;
        }
        var line = new JsonObject { ["method"] = method, ["id"] = OpenId, ["params"] = parameters };
        return line.ToJsonString();
    }

    static IEnumerable<string> Ancestors(string folder)
    {
        for (string? current = folder; !string.IsNullOrEmpty(current); current = Path.GetDirectoryName(current))
        {
            yield return current;
        }
    }

    ProviderStep Notification(string method, JsonNode? p)
    {
        bool ours = thread is not null && Json.Str(p, "threadId") == thread;
        switch (method)
        {
            case "turn/started" when ours:
                string? started = Json.Str(p, "turn", "id");
                if (started is null) return ProviderStep.Empty;
                if (turnRequest is not null || turn == started)
                {
                    turn ??= started;
                    if (interruptWanted && thread is not null && turnRequest is null)
                    {
                        interruptWanted = false;
                        return ProviderStep.Write(InterruptLine(thread, started));
                    }
                    return ProviderStep.Empty;
                }
                if (turn is null)
                {
                    // A turn Globe didn't start, such as a resumed goal, never runs unsupervised.
                    return ProviderStep.Write(InterruptLine(thread!, started));
                }
                return ProviderStep.Empty;

            case "item/agentMessage/delta" when ours && IsCurrent(p):
                return Json.Str(p, "delta") is { Length: > 0 } delta
                    ? ProviderStep.Signal(new TextDeltaSignal(delta))
                    : ProviderStep.Empty;

            case "item/started" when ours && IsCurrent(p):
                return ItemStarted(Json.Get(p, "item"));

            case "item/completed" when ours && IsCurrent(p):
                return ItemCompleted(Json.Get(p, "item"));

            case "serverRequest/resolved" when ours:
                JsonNode? requestId = Json.Get(p, "requestId");
                string? key = requestId is null ? null : Key(requestId);
                return key is not null && open.Remove(key)
                    ? ProviderStep.Signal(new WithdrawnSignal(key))
                    : ProviderStep.Empty;

            case "error" when ours:
                string message = Json.Brief(Json.Str(p, "error", "message") ?? "Codex reported an error.", 500);
                return Json.Bool(Json.Get(p, "willRetry")) == true
                    ? ProviderStep.Signal(new NoticeSignal($"Codex is retrying: {message}"))
                    : ProviderStep.Signal(new NoticeSignal(message));

            case "turn/completed" when ours:
                string? finished = Json.Str(p, "turn", "id");
                if (turn is null && turnRequest is null) return ProviderStep.Empty;
                if (turn is not null && finished != turn) return ProviderStep.Empty;
                turn = null;
                turnRequest = null;
                interruptWanted = false;
                changes.Clear();
                var withdrawn = open.Keys.Select(k => (ProviderSignal)new WithdrawnSignal(k)).ToList();
                open.Clear();
                string? status = Json.Str(p, "turn", "status");
                TurnEndedSignal ended = status switch
                {
                    "completed" => new TurnEndedSignal(TurnOutcome.Completed, null),
                    "interrupted" => new TurnEndedSignal(TurnOutcome.Interrupted, null),
                    _ => new TurnEndedSignal(
                        TurnOutcome.Failed,
                        Json.Brief(Json.Str(p, "turn", "error")
                            ?? Json.Str(Json.Get(p, "turn", "error"), "message")
                            ?? "Codex could not finish this turn.", 1000))
                };
                return new ProviderStep([], [.. withdrawn, ended]);

            default:
                return ProviderStep.Empty;
        }
    }

    bool IsCurrent(JsonNode? p) => turn is not null && Json.Str(p, "turnId") == turn;

    ProviderStep ItemStarted(JsonNode? item)
    {
        string? itemId = Json.Str(item, "id");
        switch (Json.Str(item, "type"))
        {
            case "commandExecution":
                return ProviderStep.Signal(new ToolSignal("Command", LocalNames.Printable(Json.Str(item, "command"), 4000)));
            case "fileChange" when itemId is not null:
                var paths = Json.Items(Json.Get(item, "changes"))
                    .Select(change => Json.Str(change, "path"))
                    .Where(path => !string.IsNullOrEmpty(path))
                    .Select(path => path!)
                    .ToList();
                changes[itemId] = paths;
                return ProviderStep.Empty;
            default:
                return ProviderStep.Empty;
        }
    }

    ProviderStep ItemCompleted(JsonNode? item)
    {
        switch (Json.Str(item, "type"))
        {
            case "agentMessage":
                return ProviderStep.Signal(new TextCompletedSignal(Json.Str(item, "text") ?? string.Empty, false));
            case "commandExecution":
                string status = Json.Str(item, "status") ?? "finished";
                string command = Json.Brief(Json.Str(item, "command"), 200);
                return ProviderStep.Signal(new ToolSignal($"Command {status}", command));
            case "fileChange":
                string files = string.Join(", ", Json.Items(Json.Get(item, "changes"))
                    .Select(change => Json.Brief(Json.Str(change, "path"), 200)));
                return ProviderStep.Signal(new ToolSignal($"Files {Json.Str(item, "status") ?? "changed"}", files));
            default:
                return ProviderStep.Empty;
        }
    }

    ProviderStep ServerRequest(JsonNode id, string method, JsonNode? p)
    {
        string? key = Key(id);
        bool ours = thread is not null && Json.Str(p, "threadId") == thread && IsCurrent(p);
        switch (method)
        {
            case "item/commandExecution/requestApproval" when ours && key is not null:
            {
                open[key] = id.DeepClone();
                string command = LocalNames.Printable(Json.Str(p, "command"), 4000);
                string? cwd = Json.Str(p, "cwd");
                var detail = new List<string>();
                if (command.Length > 0) detail.Add(command);
                if (cwd is not null) detail.Add($"in {Json.Brief(cwd, 500)}");
                if (Json.Str(p, "reason") is { Length: > 0 } reason) detail.Add(Json.Brief(reason));
                string[] paths = cwd is null ? Array.Empty<string>() : new[] { cwd };
                return ProviderStep.Signal(new ApprovalSignal(new ApprovalRequest(
                    key, ApprovalKind.Command, "Run a command", string.Join("\n", detail), paths)));
            }
            case "item/fileChange/requestApproval" when ours && key is not null:
            {
                open[key] = id.DeepClone();
                string? itemId = Json.Str(p, "itemId");
                var paths = new List<string>();
                if (itemId is not null && changes.TryGetValue(itemId, out List<string>? known)) paths.AddRange(known);
                var detail = paths.Select(path => Json.Brief(path, 500)).ToList();
                if (paths.Count == 0) detail.Add("Codex did not say which files.");
                if (Json.Str(p, "reason") is { Length: > 0 } reason) detail.Add(Json.Brief(reason));
                if (Json.Str(p, "grantRoot") is { Length: > 0 } grantRoot)
                {
                    paths.Add(grantRoot);
                    detail.Add($"and write access to {Json.Brief(grantRoot, 500)}");
                }
                return ProviderStep.Signal(new ApprovalSignal(new ApprovalRequest(
                    key, ApprovalKind.FileChange, "Change files", string.Join("\n", detail), paths)));
            }
            case "item/permissions/requestApproval":
                return new ProviderStep(
                    [Reply(id, new JsonObject { ["permissions"] = new JsonObject(), ["scope"] = "turn" })],
                    [new NoticeSignal("Codex asked for more permissions. Globe granted none.")]);
            case "item/tool/requestUserInput":
                return new ProviderStep(
                    [Reply(id, new JsonObject { ["answers"] = new JsonObject() })],
                    [new NoticeSignal("Codex asked a question that Globe for Windows can't show yet. It got no answer.")]);
            case "mcpServer/elicitation/request":
                return ProviderStep.Write(Reply(id, new JsonObject { ["action"] = "decline", ["content"] = null }));
            case "item/commandExecution/requestApproval" or "item/fileChange/requestApproval":
                return ProviderStep.Write(Reply(id, new JsonObject { ["decision"] = "decline" }));
            default:
                var error = new JsonObject
                {
                    ["id"] = id.DeepClone(),
                    ["error"] = new JsonObject { ["code"] = -32601, ["message"] = "Unsupported Codex request." }
                };
                return ProviderStep.Write(error.ToJsonString());
        }
    }

    static string? Key(JsonNode id) => id is JsonValue ? "codex-" + id.ToJsonString() : null;

    static string Reply(JsonNode id, JsonObject result) =>
        new JsonObject { ["id"] = id.DeepClone(), ["result"] = result }.ToJsonString();

    string InterruptLine(string threadId, string turnId)
    {
        long serial = next++;
        var line = new JsonObject
        {
            ["id"] = serial,
            ["method"] = "turn/interrupt",
            ["params"] = new JsonObject { ["threadId"] = threadId, ["turnId"] = turnId }
        };
        return line.ToJsonString();
    }
}
