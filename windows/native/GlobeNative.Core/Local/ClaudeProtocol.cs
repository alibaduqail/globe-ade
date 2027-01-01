using System.Text.Json.Nodes;

namespace Globe.Native.Local;

/// <summary>
/// Claude Code's stream-json lines, as recorded in <c>fixtures/claude-code</c>.
/// One process holds one session and takes one <c>user</c> line per prompt.
/// </summary>
public sealed class ClaudeProtocol : IProviderProtocol
{
    sealed record OpenRequest(string WireId, JsonNode? Input);

    readonly Dictionary<string, OpenRequest> open = new(StringComparer.Ordinal);
    int interrupts;
    long requestSerial;
    bool interrupted;

    public ProviderStep Start() => ProviderStep.Empty;

    public ProviderStep Prompt(string text)
    {
        interrupted = false;
        var line = new JsonObject
        {
            ["type"] = "user",
            ["message"] = new JsonObject { ["role"] = "user", ["content"] = text }
        };
        return ProviderStep.Write(line.ToJsonString());
    }

    public ProviderStep Interrupt()
    {
        interrupted = true;
        interrupts++;
        var line = new JsonObject
        {
            ["type"] = "control_request",
            ["request_id"] = $"globe-interrupt-{interrupts}",
            ["request"] = new JsonObject { ["subtype"] = "interrupt" }
        };
        return ProviderStep.Write(line.ToJsonString());
    }

    public ProviderStep Answer(string key, ApprovalAnswer answer)
    {
        if (interrupted) return ProviderStep.Empty;
        if (!open.Remove(key, out OpenRequest? pending)) return ProviderStep.Empty;
        JsonObject decision = answer.Allow
            ? new JsonObject { ["behavior"] = "allow", ["updatedInput"] = pending.Input?.DeepClone() ?? new JsonObject() }
            : new JsonObject { ["behavior"] = "deny", ["message"] = answer.Message };
        return ProviderStep.Write(Response(pending.WireId, decision));
    }

    public ProviderStep Read(string line)
    {
        JsonNode? msg = Json.Parse(line);
        switch (Json.Str(msg, "type"))
        {
            case "system" when Json.Str(msg, "subtype") == "init":
                string? session = Json.Str(msg, "session_id");
                return LocalNames.IsValidSessionId(session)
                    ? ProviderStep.Signal(new SessionSignal(session!, Json.Str(msg, "model")))
                    : ProviderStep.Empty;

            case "stream_event" when IsMain(msg):
                JsonNode? evt = Json.Get(msg, "event");
                if (Json.Str(evt, "type") == "content_block_delta"
                    && Json.Str(evt, "delta", "type") == "text_delta"
                    && Json.Str(evt, "delta", "text") is { Length: > 0 } delta)
                {
                    return ProviderStep.Signal(new TextDeltaSignal(delta));
                }
                return ProviderStep.Empty;

            case "assistant" when IsMain(msg):
                return Assistant(msg);

            case "user" when IsMain(msg):
                return ToolResults(msg);

            case "control_request":
                return Request(msg);

            case "control_cancel_request":
                string? cancelled = Json.Str(msg, "request_id");
                string? cancelledKey = cancelled is null ? null : FindOpenByWireId(cancelled);
                if (cancelledKey is null) return ProviderStep.Empty;
                open.Remove(cancelledKey);
                return ProviderStep.Signal(new WithdrawnSignal(cancelledKey));

            case "result":
                interrupted = false;
                var denials = new List<string>(open.Count);
                foreach (OpenRequest pending in open.Values)
                {
                    denials.Add(Response(pending.WireId, new JsonObject
                    {
                        ["behavior"] = "deny",
                        ["message"] = "The main turn ended before this request was answered."
                    }));
                }
                open.Clear();
                ProviderStep result = Result(msg);
                return denials.Count == 0
                    ? result
                    : new ProviderStep([.. denials, .. result.Writes], result.Signals);

            default:
                return ProviderStep.Empty;
        }
    }

    static bool IsMain(JsonNode? msg) => Json.Get(msg, "parent_tool_use_id") is null;

    static ProviderStep Assistant(JsonNode? msg)
    {
        if (Json.Bool(Json.Get(msg, "is_api_error_message")) == true)
        {
            return ProviderStep.Empty;
        }
        JsonNode? message = Json.Get(msg, "message");
        bool aborted = Json.Bool(Json.Get(msg, "aborted")) == true || Json.Bool(Json.Get(message, "aborted")) == true;
        var signals = new List<ProviderSignal>();
        foreach (JsonNode block in Json.Items(Json.Get(message, "content")))
        {
            switch (Json.Str(block, "type"))
            {
                case "text":
                    signals.Add(new TextCompletedSignal(Json.Str(block, "text") ?? string.Empty, aborted));
                    break;
                case "tool_use":
                    string name = Json.Str(block, "name") ?? "Tool";
                    signals.Add(new ToolSignal(name, Summary(Json.Get(block, "input"))));
                    break;
            }
        }
        return new ProviderStep([], signals);
    }

    static ProviderStep ToolResults(JsonNode? msg)
    {
        var signals = new List<ProviderSignal>();
        foreach (JsonNode block in Json.Items(Json.Get(msg, "message", "content")))
        {
            if (Json.Str(block, "type") == "tool_result" && Json.Bool(Json.Get(block, "is_error")) == true)
            {
                string detail = Json.Str(block, "content") ?? "The tool reported an error.";
                signals.Add(new ToolSignal("Tool failed", Json.Brief(detail)));
            }
        }
        return new ProviderStep([], signals);
    }

    ProviderStep Request(JsonNode? msg)
    {
        string? id = Json.Str(msg, "request_id");
        if (string.IsNullOrEmpty(id)) return ProviderStep.Empty;
        JsonNode? request = Json.Get(msg, "request");
        if (Json.Str(request, "subtype") != "can_use_tool")
        {
            return ProviderStep.Write(ErrorResponse(id, "Globe does not support this request."));
        }
        if (interrupted)
        {
            return ProviderStep.Write(Response(id, new JsonObject
            {
                ["behavior"] = "deny",
                ["message"] = "The turn is stopping."
            }));
        }
        if (FindOpenByWireId(id) is not null)
        {
            return ProviderStep.Write(ErrorResponse(id, "Duplicate request id."));
        }

        string tool = Json.Str(request, "tool_name") ?? "Tool";
        JsonNode? input = Json.Get(request, "input");
        string key = $"claude-{++requestSerial}";
        open[key] = new OpenRequest(id, input?.DeepClone());

        ApprovalKind kind = tool switch
        {
            "AskUserQuestion" => ApprovalKind.Question,
            "Bash" or "PowerShell" => ApprovalKind.Command,
            "Write" or "Edit" or "MultiEdit" or "NotebookEdit" => ApprovalKind.FileChange,
            _ => ApprovalKind.Tool
        };
        var paths = new List<string>();
        foreach (string field in new[] { "file_path", "path", "notebook_path" })
        {
            if (Json.Str(input, field) is { Length: > 0 } path) paths.Add(path);
        }
        if (Json.Str(request, "blocked_path") is { Length: > 0 } blocked) paths.Add(blocked);
        List<string> uniquePaths = paths.Distinct(StringComparer.Ordinal).ToList();

        string title = Json.Brief(Json.Str(request, "display_name") ?? tool, 80);
        var detail = new List<string>();
        if (Json.Str(request, "description") is { Length: > 0 } description) detail.Add(Json.Brief(description));
        if (Json.Str(request, "decision_reason") is { Length: > 0 } decisionReason
            && decisionReason != "This command requires approval")
        {
            detail.Add(Json.Brief(decisionReason));
        }
        if (Json.Str(input, "command") is { Length: > 0 } command) detail.Add(LocalNames.Printable(command, 4000));
        foreach (string path in uniquePaths) detail.Add(Json.Brief(path, 500));
        if (kind == ApprovalKind.Question || detail.Count == 0)
        {
            string summary = Summary(input);
            if (summary.Length > 0) detail.Add(summary);
        }

        var approval = new ApprovalRequest(key, kind, title, string.Join("\n", detail.Distinct()), uniquePaths);
        return ProviderStep.Signal(new ApprovalSignal(approval));
    }

    string? FindOpenByWireId(string wireId)
    {
        foreach (var (key, entry) in open)
        {
            if (entry.WireId == wireId) return key;
        }
        return null;
    }

    static string ErrorResponse(string id, string error)
    {
        var refusal = new JsonObject
        {
            ["type"] = "control_response",
            ["response"] = new JsonObject
            {
                ["subtype"] = "error",
                ["request_id"] = id,
                ["error"] = error
            }
        };
        return refusal.ToJsonString();
    }

    static ProviderStep Result(JsonNode? msg)
    {
        if (Json.Str(msg, "startup_failure_reason") is "resume_target_not_found" or "resume_message_not_found")
        {
            const string missing = "Claude Code no longer has this saved session.";
            return ProviderStep.Signal(
                new ResumeFailedSignal(missing),
                new TurnEndedSignal(TurnOutcome.Failed, missing));
        }
        if (Json.Bool(Json.Get(msg, "is_error")) != true)
        {
            return ProviderStep.Signal(new TurnEndedSignal(TurnOutcome.Completed, null));
        }
        string reason = Json.Str(msg, "terminal_reason") ?? string.Empty;
        if (reason.StartsWith("aborted", StringComparison.Ordinal))
        {
            return ProviderStep.Signal(new TurnEndedSignal(TurnOutcome.Interrupted, null));
        }
        string? text = Json.Str(msg, "result");
        if (string.IsNullOrWhiteSpace(text))
        {
            text = Json.Items(Json.Get(msg, "errors")).Select(e => Json.Str(e)).FirstOrDefault(e => !string.IsNullOrWhiteSpace(e));
        }
        return ProviderStep.Signal(new TurnEndedSignal(
            TurnOutcome.Failed,
            Json.Brief(text ?? "Claude Code could not finish this turn.", 1000)));
    }

    static string Response(string id, JsonObject decision)
    {
        var line = new JsonObject
        {
            ["type"] = "control_response",
            ["response"] = new JsonObject
            {
                ["subtype"] = "success",
                ["request_id"] = id,
                ["response"] = decision
            }
        };
        return line.ToJsonString();
    }

    static string Summary(JsonNode? input)
    {
        if (input is null) return string.Empty;
        foreach (string key in new[] { "command", "file_path", "path", "pattern", "url", "query", "description" })
        {
            if (Json.Str(input, key) is { Length: > 0 } value) return Json.Brief(value);
        }
        return Json.Brief(input.ToJsonString());
    }
}
