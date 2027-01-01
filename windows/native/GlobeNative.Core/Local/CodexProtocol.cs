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

    const int MaxDeferredLines = 1024;
    const int MaxDeferredBytes = 4 * 1024 * 1024;

    sealed record OpenRequest(JsonNode WireId, string WireKey, string ItemId);
    sealed record CommandItem(string? Command, string? Cwd);
    sealed record FileChangeEntry(string Path, string? MovePath);

    readonly AccessMode mode;
    readonly string root;
    readonly string? model;
    readonly string? resume;
    readonly string version;
    readonly Dictionary<string, OpenRequest> open = new(StringComparer.Ordinal);
    readonly Dictionary<string, List<FileChangeEntry>?> fileChanges = new(StringComparer.Ordinal);
    readonly Dictionary<string, CommandItem> commandItems = new(StringComparer.Ordinal);
    readonly List<JsonNode> deferred = [];

    Phase phase = Phase.Initializing;
    long next = 2;
    long requestSerial;
    int deferredBytes;
    string? thread;
    string? pendingPrompt;
    long? turnRequest;
    string? turn;
    bool interruptWanted;
    bool interrupted;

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
            interrupted = true;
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
        if (interrupted) return ProviderStep.Empty;
        if (!open.Remove(key, out OpenRequest? pending)) return ProviderStep.Empty;
        var result = new JsonObject { ["decision"] = answer.Allow ? "accept" : "decline" };
        return ProviderStep.Write(Reply(pending.WireId, result));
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
        if (turnRequest is not null)
        {
            if (deferred.Count >= MaxDeferredLines || deferredBytes + line.Length > MaxDeferredBytes)
            {
                return BreakTurn("Codex sent too many messages before confirming the turn.");
            }
            deferred.Add(msg);
            deferredBytes += line.Length;
            return ProviderStep.Empty;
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
                interrupted = false;
                List<string> writes = RejectDeferred();
                string message = Json.Str(error, "message") ?? "Codex did not start the turn.";
                return new ProviderStep(writes, [new TurnEndedSignal(TurnOutcome.Failed, Json.Brief(message, 1000))]);
            }
            string? startedId = Json.Str(result, "turn", "id");
            if (string.IsNullOrWhiteSpace(startedId))
            {
                return BreakTurn("Codex returned an invalid turn id.");
            }
            turn = startedId;
            var allWrites = new List<string>();
            var allSignals = new List<ProviderSignal>();
            if (interruptWanted && thread is not null)
            {
                interruptWanted = false;
                interrupted = true;
                allWrites.Add(InterruptLine(thread, turn));
            }
            ReplayDeferred(allWrites, allSignals);
            return allWrites.Count == 0 && allSignals.Count == 0
                ? ProviderStep.Empty
                : new ProviderStep(allWrites, allSignals);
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
        interrupted = false;
        deferred.Clear();
        deferredBytes = 0;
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
                if (started is null || turn == started) return ProviderStep.Empty;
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

            case "item/fileChange/patchUpdated" when ours && IsCurrent(p):
                return PatchUpdated(p);

            case "serverRequest/resolved" when ours:
                if (Json.Str(p, "turnId") is { } resolvedTurn && resolvedTurn != turn) return ProviderStep.Empty;
                string? wireKey = WireKey(Json.Get(p, "requestId"));
                string? key = wireKey is null ? null : FindOpenByWireKey(wireKey);
                if (key is null) return ProviderStep.Empty;
                open.Remove(key);
                return ProviderStep.Signal(new WithdrawnSignal(key));

            case "error" when ours:
                string message = Json.Brief(Json.Str(p, "error", "message") ?? "Codex reported an error.", 500);
                return Json.Bool(Json.Get(p, "willRetry")) == true
                    ? ProviderStep.Signal(new NoticeSignal($"Codex is retrying: {message}"))
                    : ProviderStep.Signal(new NoticeSignal(message));

            case "turn/completed" when ours:
                string? finished = Json.Str(p, "turn", "id");
                if (turn is null || finished != turn) return ProviderStep.Empty;
                turn = null;
                turnRequest = null;
                interruptWanted = false;
                interrupted = false;
                fileChanges.Clear();
                commandItems.Clear();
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
                if (itemId is not null)
                {
                    var writes = new List<string>();
                    var signals = new List<ProviderSignal>();
                    WithdrawItem(itemId, writes, signals);
                    commandItems[itemId] = new CommandItem(Json.Str(item, "command"), Json.Str(item, "cwd"));
                    signals.Add(new ToolSignal("Command", LocalNames.Printable(Json.Str(item, "command"), 4000)));
                    return new ProviderStep(writes, signals);
                }
                return ProviderStep.Signal(new ToolSignal("Command", LocalNames.Printable(Json.Str(item, "command"), 4000)));
            case "fileChange" when itemId is not null:
            {
                var writes = new List<string>();
                var signals = new List<ProviderSignal>();
                WithdrawItem(itemId, writes, signals);
                fileChanges[itemId] = ReadFileChanges(Json.Get(item, "changes"));
                return writes.Count == 0 && signals.Count == 0 ? ProviderStep.Empty : new ProviderStep(writes, signals);
            }
            default:
                return ProviderStep.Empty;
        }
    }

    ProviderStep ItemCompleted(JsonNode? item)
    {
        string? itemId = Json.Str(item, "id");
        switch (Json.Str(item, "type"))
        {
            case "agentMessage":
                return ProviderStep.Signal(new TextCompletedSignal(Json.Str(item, "text") ?? string.Empty, false));
            case "commandExecution":
            {
                var writes = new List<string>();
                var signals = new List<ProviderSignal>();
                if (itemId is not null)
                {
                    commandItems.Remove(itemId);
                    WithdrawItem(itemId, writes, signals);
                }
                string status = Json.Str(item, "status") ?? "finished";
                string command = Json.Brief(Json.Str(item, "command"), 200);
                signals.Add(new ToolSignal($"Command {status}", command));
                return new ProviderStep(writes, signals);
            }
            case "fileChange":
            {
                var writes = new List<string>();
                var signals = new List<ProviderSignal>();
                if (itemId is not null)
                {
                    fileChanges.Remove(itemId);
                    WithdrawItem(itemId, writes, signals);
                }
                string files = string.Join(", ", Json.Items(Json.Get(item, "changes"))
                    .Select(FormatChange));
                signals.Add(new ToolSignal($"Files {Json.Str(item, "status") ?? "changed"}", files));
                return new ProviderStep(writes, signals);
            }
            default:
                return ProviderStep.Empty;
        }
    }

    ProviderStep PatchUpdated(JsonNode? p)
    {
        string? itemId = Json.Str(p, "itemId");
        if (itemId is null || !fileChanges.ContainsKey(itemId)) return ProviderStep.Empty;
        fileChanges[itemId] = ReadFileChanges(Json.Get(p, "changes"));
        var writes = new List<string>();
        var signals = new List<ProviderSignal>();
        WithdrawItem(itemId, writes, signals);
        return writes.Count == 0 && signals.Count == 0 ? ProviderStep.Empty : new ProviderStep(writes, signals);
    }

    ProviderStep ServerRequest(JsonNode id, string method, JsonNode? p)
    {
        string? wireKey = WireKey(id);
        bool ours = thread is not null && Json.Str(p, "threadId") == thread && IsCurrent(p);
        switch (method)
        {
            case "item/commandExecution/requestApproval" when ours && !interrupted && wireKey is not null:
            {
                if (HasOpenWireKey(wireKey)) return DuplicateRequest();
                string? itemId = Json.Str(p, "itemId");
                if (string.IsNullOrEmpty(itemId)) return Decline(id);
                CommandItem? known = commandItems.TryGetValue(itemId, out CommandItem? found) ? found : null;
                if (!TryReadOptionalString(p, "command", out string? requestCommand)) return Decline(id);
                if (!TryReadOptionalString(p, "cwd", out string? requestCwd)) return Decline(id);
                string? rawCommand = requestCommand ?? known?.Command;
                JsonNode? network = Json.Get(p, "networkApprovalContext");
                JsonNode? additionalPermissions = Json.Get(p, "additionalPermissions");
                if (string.IsNullOrWhiteSpace(rawCommand) && network is not JsonObject)
                {
                    return Decline(id);
                }
                string? cwd = requestCwd ?? known?.Cwd;
                var detail = new List<string>();
                string command = LocalNames.Printable(rawCommand, 4000);
                if (command.Length > 0) detail.Add(command);
                if (cwd is not null) detail.Add($"in {Json.Brief(cwd, 500)}");
                if (network is not null) detail.Add($"Network: {Json.Brief(network.ToJsonString(), 500)}");
                if (additionalPermissions is not null)
                {
                    detail.Add($"Additional permissions: {Json.Brief(additionalPermissions.ToJsonString(), 500)}");
                }
                if (Json.Str(p, "kind") is { Length: > 0 } kind) detail.Add($"Kind: {Json.Brief(kind, 120)}");
                if (Json.Str(p, "environmentId") is { Length: > 0 } environmentId)
                {
                    detail.Add($"Environment: {Json.Brief(environmentId, 120)}");
                }
                if (Json.Str(p, "reason") is { Length: > 0 } reason) detail.Add(Json.Brief(reason));
                string[] paths = string.IsNullOrEmpty(cwd) ? [] : [cwd];
                string key = OpenApproval(id, wireKey, itemId);
                return ProviderStep.Signal(new ApprovalSignal(new ApprovalRequest(
                    key, ApprovalKind.Command, "Run a command", string.Join("\n", detail), paths)));
            }
            case "item/fileChange/requestApproval" when ours && !interrupted && wireKey is not null:
            {
                if (HasOpenWireKey(wireKey)) return DuplicateRequest();
                string? itemId = Json.Str(p, "itemId");
                if (string.IsNullOrEmpty(itemId)) return Decline(id);
                if (HasNonNullProperty(p, "grantRoot")) return Decline(id);
                if (!fileChanges.TryGetValue(itemId, out List<FileChangeEntry>? known) || known is null || known.Count == 0)
                {
                    return Decline(id);
                }
                var paths = new List<string>();
                var detail = new List<string>();
                foreach (FileChangeEntry entry in known)
                {
                    paths.Add(entry.Path);
                    if (entry.MovePath is not null)
                    {
                        paths.Add(entry.MovePath);
                        detail.Add($"{Json.Brief(entry.Path, 500)} -> {Json.Brief(entry.MovePath, 500)}");
                    }
                    else
                    {
                        detail.Add(Json.Brief(entry.Path, 500));
                    }
                }
                if (Json.Str(p, "reason") is { Length: > 0 } reason) detail.Add(Json.Brief(reason));
                string key = OpenApproval(id, wireKey, itemId);
                return ProviderStep.Signal(new ApprovalSignal(new ApprovalRequest(
                    key,
                    ApprovalKind.FileChange,
                    "Change files",
                    string.Join("\n", detail),
                    paths.Distinct(StringComparer.Ordinal).ToList())));
            }
            default:
                return RejectRequest(id, method);
        }
    }

    string OpenApproval(JsonNode wireId, string wireKey, string itemId)
    {
        string key = $"codex-{++requestSerial}";
        open[key] = new OpenRequest(wireId.DeepClone(), wireKey, itemId);
        return key;
    }

    bool HasOpenWireKey(string wireKey) => FindOpenByWireKey(wireKey) is not null;

    string? FindOpenByWireKey(string wireKey)
    {
        foreach (var (key, entry) in open)
        {
            if (entry.WireKey == wireKey) return key;
        }
        return null;
    }

    void WithdrawItem(string itemId, List<string> writes, List<ProviderSignal> signals)
    {
        List<string>? stale = null;
        foreach (var (key, entry) in open)
        {
            if (entry.ItemId != itemId) continue;
            stale ??= [];
            stale.Add(key);
            writes.Add(Reply(entry.WireId, new JsonObject { ["decision"] = "decline" }));
            signals.Add(new WithdrawnSignal(key));
        }
        if (stale is null) return;
        foreach (string key in stale) open.Remove(key);
    }

    ProviderStep DuplicateRequest()
    {
        phase = Phase.Broken;
        var signals = new List<ProviderSignal>();
        foreach (string key in open.Keys) signals.Add(new WithdrawnSignal(key));
        open.Clear();
        fileChanges.Clear();
        commandItems.Clear();
        deferred.Clear();
        deferredBytes = 0;
        signals.Add(new FatalSignal("Codex sent a duplicate request id."));
        return new ProviderStep([], signals);
    }

    ProviderStep BreakTurn(string message)
    {
        phase = Phase.Broken;
        turnRequest = null;
        turn = null;
        interruptWanted = false;
        interrupted = false;
        List<string> writes = RejectDeferred();
        var signals = new List<ProviderSignal>();
        foreach (string key in open.Keys) signals.Add(new WithdrawnSignal(key));
        open.Clear();
        fileChanges.Clear();
        commandItems.Clear();
        string brief = Json.Brief(message, 1000);
        signals.Add(new TurnEndedSignal(TurnOutcome.Failed, brief));
        signals.Add(new FatalSignal(brief));
        return new ProviderStep(writes, signals);
    }

    List<string> RejectDeferred()
    {
        var writes = new List<string>();
        foreach (JsonNode msg in deferred)
        {
            string? method = Json.Str(msg, "method");
            JsonNode? id = Json.Get(msg, "id");
            if (method is not null && id is not null)
            {
                writes.AddRange(RejectRequest(id, method).Writes);
            }
        }
        deferred.Clear();
        deferredBytes = 0;
        return writes;
    }

    void ReplayDeferred(List<string> writes, List<ProviderSignal> signals)
    {
        if (deferred.Count == 0) return;
        JsonNode[] queued = [.. deferred];
        deferred.Clear();
        deferredBytes = 0;
        foreach (JsonNode msg in queued)
        {
            if (phase == Phase.Broken) break;
            string? method = Json.Str(msg, "method");
            if (method is null) continue;
            JsonNode? id = Json.Get(msg, "id");
            JsonNode? parameters = Json.Get(msg, "params");
            ProviderStep step = id is null ? Notification(method, parameters) : ServerRequest(id, method, parameters);
            writes.AddRange(step.Writes);
            signals.AddRange(step.Signals);
        }
    }

    static List<FileChangeEntry>? ReadFileChanges(JsonNode? node)
    {
        if (node is not JsonArray array || array.Count == 0) return null;
        var list = new List<FileChangeEntry>(array.Count);
        foreach (JsonNode? item in array)
        {
            if (item is not JsonObject obj) return null;
            string? path = Json.Str(obj, "path");
            if (string.IsNullOrEmpty(path)) return null;
            string? movePath = null;
            if (HasNonNullProperty(obj, "kind"))
            {
                if (Json.Get(obj, "kind") is not JsonObject kind) return null;
                if (kind.TryGetPropertyValue("move_path", out JsonNode? moved) && moved is not null)
                {
                    movePath = Json.Str(moved);
                    if (string.IsNullOrEmpty(movePath)) return null;
                }
            }
            list.Add(new FileChangeEntry(path, movePath));
        }
        return list;
    }

    static string FormatChange(JsonNode change)
    {
        string? path = Json.Str(change, "path");
        string? movePath = Json.Str(change, "kind", "move_path");
        if (!string.IsNullOrEmpty(path) && !string.IsNullOrEmpty(movePath))
        {
            return $"{Json.Brief(path, 200)} -> {Json.Brief(movePath, 200)}";
        }
        return Json.Brief(path, 200);
    }

    static bool HasNonNullProperty(JsonNode? node, string property) =>
        node is JsonObject obj && obj.TryGetPropertyValue(property, out JsonNode? value) && value is not null;

    static bool TryReadOptionalString(JsonNode? node, string property, out string? value)
    {
        value = null;
        if (node is not JsonObject obj || !obj.TryGetPropertyValue(property, out JsonNode? raw) || raw is null)
        {
            return true;
        }
        value = Json.Str(raw);
        return value is not null;
    }

    static ProviderStep Decline(JsonNode id) =>
        ProviderStep.Write(Reply(id, new JsonObject { ["decision"] = "decline" }));

    static ProviderStep RejectRequest(JsonNode id, string method) => method switch
    {
        "item/permissions/requestApproval" =>
            new ProviderStep(
                [Reply(id, new JsonObject { ["permissions"] = new JsonObject(), ["scope"] = "turn" })],
                [new NoticeSignal("Codex asked for more permissions. Globe granted none.")]),
        "item/tool/requestUserInput" =>
            new ProviderStep(
                [Reply(id, new JsonObject { ["answers"] = new JsonObject() })],
                [new NoticeSignal("Codex asked a question that Globe for Windows can't show yet. It got no answer.")]),
        "mcpServer/elicitation/request" =>
            ProviderStep.Write(Reply(id, new JsonObject { ["action"] = "decline", ["content"] = null })),
        "item/commandExecution/requestApproval" or "item/fileChange/requestApproval" =>
            Decline(id),
        _ => ProviderStep.Write(new JsonObject
        {
            ["id"] = id.DeepClone(),
            ["error"] = new JsonObject { ["code"] = -32601, ["message"] = "Unsupported Codex request." }
        }.ToJsonString())
    };

    static string? WireKey(JsonNode? id)
    {
        if (id is not JsonValue value) return null;
        if (value.TryGetValue(out long number)) return $"n:{number}";
        if (value.TryGetValue(out string? text)) return $"s:{text}";
        return null;
    }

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
