using System.Text.Json.Nodes;
using Globe.Native.Local;

namespace Globe.Native.Tests;

static partial class LocalEngineTests
{
    static Task WireRegressions(Context context)
    {
        CodexFileChangesAndMoves(context);
        CodexGrantRootAndEmptyFiles(context);
        CodexCommandApprovalDetails(context);
        CodexStaleAndDuplicateApprovals(context);
        CodexTurnCorrelationRaces(context);
        ClaudeApiErrorMessages(context);
        ClaudeLingeringSubagentRequest(context);
        ClaudeStaleDuplicateAndInterrupt();
        return Task.CompletedTask;
    }

    static CodexProtocol StartCodexTurn(string root, out long turnRequestId, string threadId = "t1")
    {
        var codex = new CodexProtocol(AccessMode.Supervised, root, null, null, "1.0.0");
        codex.Start();
        codex.Read("{\"id\":0,\"result\":{\"userAgent\":\"codex\"}}");
        codex.Prompt("go");
        string open = new JsonObject
        {
            ["id"] = 1,
            ["result"] = new JsonObject
            {
                ["thread"] = new JsonObject { ["id"] = threadId },
                ["model"] = "m",
                ["cwd"] = root,
                ["sandbox"] = new JsonObject { ["type"] = "readOnly" },
                ["approvalPolicy"] = "untrusted",
                ["approvalsReviewer"] = "user"
            }
        }.ToJsonString();
        ProviderStep ready = codex.Read(open);
        turnRequestId = Written(ready)["id"]!.GetValue<long>();
        return codex;
    }

    static ProviderStep AcceptCodexTurn(CodexProtocol codex, long turnRequestId, string turnId) =>
        codex.Read(new JsonObject
        {
            ["id"] = turnRequestId,
            ["result"] = new JsonObject { ["turn"] = new JsonObject { ["id"] = turnId } }
        }.ToJsonString());

    static string CodexNote(string method, JsonObject parameters) =>
        new JsonObject { ["method"] = method, ["params"] = parameters }.ToJsonString();

    static string CodexReq(JsonNode id, string method, JsonObject parameters) =>
        new JsonObject { ["id"] = id, ["method"] = method, ["params"] = parameters }.ToJsonString();

    static void AssertDeclined(ProviderStep step, long expectedId, string message)
    {
        Assert(!step.Signals.OfType<ApprovalSignal>().Any(), $"{message}: no approval opened");
        Assert(step.Writes.Count == 1, $"{message}: exactly one wire reply");
        JsonNode reply = Written(step);
        Assert(reply["id"]!.GetValue<long>() == expectedId, $"{message}: reply matches request id");
        Assert(reply["result"]!["decision"]!.GetValue<string>() == "decline", $"{message}: decision is decline");
    }

    static void CodexFileChangesAndMoves(Context context)
    {
        string root = Root(context);
        Assert(LocalProject.TryOpen(root, out LocalProject? project, out _) && project is not null, "project opens");
        string inside = Path.Combine(root, "inside.txt");
        string outside = Path.Combine(Path.GetDirectoryName(root)!, "outside.txt");
        string other = Path.Combine(root, "other.txt");

        // move_path outside project.Root must appear in Paths and Detail.
        CodexProtocol codex = StartCodexTurn(root, out long reqId);
        AcceptCodexTurn(codex, reqId, "u1");
        codex.Read(CodexNote("item/started", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["item"] = new JsonObject
            {
                ["type"] = "fileChange",
                ["id"] = "f-move",
                ["changes"] = new JsonArray(new JsonObject
                {
                    ["path"] = inside,
                    ["kind"] = new JsonObject { ["type"] = "update", ["move_path"] = outside }
                })
            }
        }));
        ApprovalRequest moveReq = codex.Read(CodexReq(10, "item/fileChange/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "f-move"
        })).Signals.OfType<ApprovalSignal>().Single().Request;
        Assert(moveReq.Paths.Contains(inside) && moveReq.Paths.Contains(outside), "move_path included in approval paths");
        Assert(!project.Contains(outside) && moveReq.Paths.Any(p => !project.Contains(p)), "project rejects outside move_path");
        Assert(moveReq.Detail.Contains("outside.txt", StringComparison.Ordinal), "move_path shown in approval detail");

        ProviderStep completedMove = codex.Read(CodexNote("item/completed", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["item"] = new JsonObject
            {
                ["type"] = "fileChange",
                ["id"] = "f-move",
                ["status"] = "completed",
                ["changes"] = new JsonArray(new JsonObject
                {
                    ["path"] = inside,
                    ["kind"] = new JsonObject { ["type"] = "update", ["move_path"] = outside }
                })
            }
        }));
        Assert(completedMove.Signals.OfType<WithdrawnSignal>().Single().Key == moveReq.Key,
            "completing an item withdraws any still-open approval");
        Assert(Written(completedMove)["result"]!["decision"]!.GetValue<string>() == "decline",
            "completing an item declines any still-open approval");
        Assert(completedMove.Signals.OfType<ToolSignal>().Single().Detail.Contains("outside.txt", StringComparison.Ordinal),
            "completed fileChange tool line includes move_path");
        Assert(codex.Answer(moveReq.Key, ApprovalAnswer.Allowed()).Writes.Count == 0,
            "answering a withdrawn move approval sends nothing");

        // Late request after item/completed is declined.
        ProviderStep afterComplete = codex.Read(CodexReq(11, "item/fileChange/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "f-move"
        }));
        AssertDeclined(afterComplete, 11, "request for completed fileChange");

        // patchUpdated adding an outside path updates the request and ignores wrong-turn updates.
        codex.Read(CodexNote("item/started", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["item"] = new JsonObject
            {
                ["type"] = "fileChange",
                ["id"] = "f-patch",
                ["changes"] = new JsonArray(new JsonObject { ["path"] = inside })
            }
        }));
        codex.Read(CodexNote("item/fileChange/patchUpdated", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "other-turn",
            ["itemId"] = "f-patch",
            ["changes"] = new JsonArray(new JsonObject { ["path"] = other })
        }));
        codex.Read(CodexNote("item/fileChange/patchUpdated", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "f-patch",
            ["changes"] = new JsonArray(
                new JsonObject { ["path"] = inside },
                new JsonObject { ["path"] = outside })
        }));
        ApprovalRequest patched = codex.Read(CodexReq(12, "item/fileChange/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "f-patch"
        })).Signals.OfType<ApprovalSignal>().Single().Request;
        Assert(patched.Paths.Contains(outside) && !patched.Paths.Contains(other), "patchUpdated from current turn applied");
        Assert(patched.Detail.Contains("outside.txt", StringComparison.Ordinal), "patchUpdated path shown in detail");

        // patchUpdated arriving while an approval is open withdraws and declines that open approval.
        ProviderStep invalidated = codex.Read(CodexNote("item/fileChange/patchUpdated", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "f-patch",
            ["changes"] = new JsonArray(new JsonObject { ["path"] = other })
        }));
        Assert(invalidated.Signals.OfType<WithdrawnSignal>().Single().Key == patched.Key,
            "patchUpdated withdraws open approval whose file list changed");
        Assert(Written(invalidated)["id"]!.GetValue<long>() == 12
            && Written(invalidated)["result"]!["decision"]!.GetValue<string>() == "decline",
            "patchUpdated declines open approval on the wire");
        Assert(codex.Answer(patched.Key, ApprovalAnswer.Allowed()).Writes.Count == 0,
            "stale approval key after patchUpdated cannot send accept");

        // patchUpdated clearing changes to [] causes the next request to decline.
        codex.Read(CodexNote("item/fileChange/patchUpdated", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "f-patch",
            ["changes"] = new JsonArray()
        }));
        ProviderStep emptied = codex.Read(CodexReq(13, "item/fileChange/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "f-patch"
        }));
        AssertDeclined(emptied, 13, "patchUpdated empty changes");
    }

    static void CodexGrantRootAndEmptyFiles(Context context)
    {
        string root = Root(context);
        string inside = Path.Combine(root, "inside.txt");
        CodexProtocol codex = StartCodexTurn(root, out long reqId);
        AcceptCodexTurn(codex, reqId, "u1");

        // No item/started at all -> declined.
        AssertDeclined(codex.Read(CodexReq(20, "item/fileChange/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "unknown"
        })), 20, "unknown fileChange item");

        // Empty changes -> declined.
        codex.Read(CodexNote("item/started", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["item"] = new JsonObject { ["type"] = "fileChange", ["id"] = "f-empty", ["changes"] = new JsonArray() }
        }));
        AssertDeclined(codex.Read(CodexReq(21, "item/fileChange/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "f-empty"
        })), 21, "empty fileChange list");

        // Malformed entry beside a valid entry -> declined.
        codex.Read(CodexNote("item/started", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["item"] = new JsonObject
            {
                ["type"] = "fileChange",
                ["id"] = "f-bad-path",
                ["changes"] = new JsonArray(
                    new JsonObject { ["path"] = inside },
                    new JsonObject { ["path"] = "" })
            }
        }));
        AssertDeclined(codex.Read(CodexReq(22, "item/fileChange/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "f-bad-path"
        })), 22, "fileChange with empty entry path");

        // Malformed move_path -> declined.
        codex.Read(CodexNote("item/started", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["item"] = new JsonObject
            {
                ["type"] = "fileChange",
                ["id"] = "f-bad-move",
                ["changes"] = new JsonArray(new JsonObject
                {
                    ["path"] = inside,
                    ["kind"] = new JsonObject { ["type"] = "update", ["move_path"] = "" }
                })
            }
        }));
        AssertDeclined(codex.Read(CodexReq(23, "item/fileChange/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "f-bad-move"
        })), 23, "fileChange with empty move_path");

        // Non-null grantRoot (even inside project.Root or empty string) -> declined; null -> allowed to prompt.
        codex.Read(CodexNote("item/started", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["item"] = new JsonObject
            {
                ["type"] = "fileChange",
                ["id"] = "f-grant",
                ["changes"] = new JsonArray(new JsonObject { ["path"] = inside })
            }
        }));
        AssertDeclined(codex.Read(CodexReq(24, "item/fileChange/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "f-grant",
            ["grantRoot"] = root
        })), 24, "grantRoot inside project.Root");

        AssertDeclined(codex.Read(CodexReq(25, "item/fileChange/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "f-grant",
            ["grantRoot"] = ""
        })), 25, "non-null empty grantRoot");

        ApprovalRequest allowedPrompt = codex.Read(CodexReq(26, "item/fileChange/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "f-grant",
            ["grantRoot"] = null
        })).Signals.OfType<ApprovalSignal>().Single().Request;
        Assert(allowedPrompt.Paths.SequenceEqual(new[] { inside }), "null grantRoot still prompts with file path");
    }

    static void CodexCommandApprovalDetails(Context context)
    {
        string root = Root(context);
        string outside = Path.GetDirectoryName(root)!;
        CodexProtocol codex = StartCodexTurn(root, out long reqId);
        AcceptCodexTurn(codex, reqId, "u1");

        // additionalPermissions and networkApprovalContext appear in Detail.
        ApprovalRequest rich = codex.Read(CodexReq(30, "item/commandExecution/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "cmd-rich",
            ["command"] = "curl https://example.com",
            ["cwd"] = root,
            ["networkApprovalContext"] = new JsonObject { ["host"] = "example.com", ["protocol"] = "https" },
            ["additionalPermissions"] = new JsonObject { ["network"] = new JsonObject { ["enabled"] = true } },
            ["kind"] = "humanCommand",
            ["environmentId"] = "env-1",
            ["reason"] = "Needs network"
        })).Signals.OfType<ApprovalSignal>().Single().Request;
        Assert(rich.Detail.Contains("curl https://example.com", StringComparison.Ordinal), "command in detail");
        Assert(rich.Detail.Contains("example.com", StringComparison.Ordinal), "networkApprovalContext in detail");
        Assert(rich.Detail.Contains("additional", StringComparison.OrdinalIgnoreCase)
            && rich.Detail.Contains("enabled", StringComparison.Ordinal), "additionalPermissions in detail");
        Assert(rich.Detail.Contains("humanCommand", StringComparison.Ordinal), "kind in detail");
        Assert(rich.Detail.Contains("env-1", StringComparison.Ordinal), "environmentId in detail");
        Assert(rich.Detail.Contains("Needs network", StringComparison.Ordinal), "reason in detail");

        // item/started command and cwd are used when the request omits them.
        codex.Read(CodexNote("item/started", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["item"] = new JsonObject
            {
                ["type"] = "commandExecution",
                ["id"] = "cmd-fallback",
                ["command"] = "ls -la",
                ["cwd"] = outside
            }
        }));
        ApprovalRequest fallback = codex.Read(CodexReq(31, "item/commandExecution/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "cmd-fallback"
        })).Signals.OfType<ApprovalSignal>().Single().Request;
        Assert(fallback.Detail.Contains("ls -la", StringComparison.Ordinal), "command fallback from item/started");
        Assert(fallback.Paths.SequenceEqual(new[] { outside }), "cwd fallback included in paths");

        // Non-string command does not fall back to item/started.
        AssertDeclined(codex.Read(CodexReq(32, "item/commandExecution/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "cmd-fallback",
            ["command"] = 123
        })), 32, "non-string command declined");

        // networkApprovalContext alone (no command) is still shown.
        ApprovalRequest netOnly = codex.Read(CodexReq(33, "item/commandExecution/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "cmd-net",
            ["networkApprovalContext"] = new JsonObject { ["host"] = "api.example.com", ["protocol"] = "https" }
        })).Signals.OfType<ApprovalSignal>().Single().Request;
        Assert(netOnly.Detail.Contains("api.example.com", StringComparison.Ordinal), "network-only approval shown");

        // Neither command nor networkApprovalContext -> declined.
        AssertDeclined(codex.Read(CodexReq(34, "item/commandExecution/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "cmd-empty"
        })), 34, "empty command request declined");
    }

    static void CodexStaleAndDuplicateApprovals(Context context)
    {
        string root = Root(context);
        CodexProtocol codex = StartCodexTurn(root, out long req1);
        AcceptCodexTurn(codex, req1, "u1");

        // Approval keys stay unique across turns even if Codex reuses wire id 7.
        ApprovalRequest first = codex.Read(CodexReq(7, "item/commandExecution/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "c1",
            ["command"] = "echo one"
        })).Signals.OfType<ApprovalSignal>().Single().Request;

        // serverRequest/resolved with wrong turnId does not withdraw the current request.
        ProviderStep wrongTurnResolved = codex.Read(CodexNote("serverRequest/resolved", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "old",
            ["requestId"] = 7
        }));
        Assert(wrongTurnResolved.Signals.Count == 0, "resolved for another turn ignored");

        codex.Read(CodexNote("turn/completed", new JsonObject
        {
            ["threadId"] = "t1",
            ["turn"] = new JsonObject { ["id"] = "u1", ["status"] = "completed" }
        }));

        long req2 = Written(codex.Prompt("again"))["id"]!.GetValue<long>();
        AcceptCodexTurn(codex, req2, "u2");
        ApprovalRequest second = codex.Read(CodexReq(7, "item/commandExecution/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u2",
            ["itemId"] = "c2",
            ["command"] = "echo two"
        })).Signals.OfType<ApprovalSignal>().Single().Request;
        Assert(first.Key != second.Key, "reused wire id gets a new approval key");
        Assert(codex.Answer(first.Key, ApprovalAnswer.Allowed()).Writes.Count == 0, "stale key from previous turn sends nothing");

        // Duplicate open wire id fails instead of replacing the open approval.
        ProviderStep dup = codex.Read(CodexReq(7, "item/commandExecution/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u2",
            ["itemId"] = "c3",
            ["command"] = "echo evil"
        }));
        Assert(dup.Signals.OfType<WithdrawnSignal>().Single().Key == second.Key, "duplicate withdraws open request");
        Assert(dup.Signals.OfType<FatalSignal>().Any(), "duplicate emits fatal signal");

        // After Interrupt(), open answers send nothing and new requests are declined.
        CodexProtocol stopping = StartCodexTurn(root, out long stopReq);
        AcceptCodexTurn(stopping, stopReq, "u1");
        ApprovalRequest openBeforeStop = stopping.Read(CodexReq(8, "item/commandExecution/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "c1",
            ["command"] = "echo wait"
        })).Signals.OfType<ApprovalSignal>().Single().Request;
        Assert(Written(stopping.Interrupt())["method"]!.GetValue<string>() == "turn/interrupt", "interrupt sent");
        Assert(stopping.Answer(openBeforeStop.Key, ApprovalAnswer.Allowed()).Writes.Count == 0,
            "allow after interrupt sends nothing");
        AssertDeclined(stopping.Read(CodexReq(9, "item/commandExecution/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "u1",
            ["itemId"] = "c2",
            ["command"] = "echo late"
        })), 9, "approval after interrupt declined");
    }

    static void CodexTurnCorrelationRaces(Context context)
    {
        string root = Root(context);

        // Unsolicited turn/started + turn/completed for old-turn must not latch or end real-turn.
        CodexProtocol race = StartCodexTurn(root, out long reqId);
        Assert(race.Read(CodexNote("turn/started", new JsonObject
        {
            ["threadId"] = "t1",
            ["turn"] = new JsonObject { ["id"] = "old-turn" }
        })).Signals.Count == 0, "unsolicited turn/started deferred while turn/start pending");
        Assert(race.Read(CodexNote("turn/completed", new JsonObject
        {
            ["threadId"] = "t1",
            ["turn"] = new JsonObject { ["id"] = "old-turn", ["status"] = "completed" }
        })).Signals.Count == 0, "unsolicited turn/completed deferred while turn/start pending");

        ProviderStep accepted = AcceptCodexTurn(race, reqId, "real-turn");
        Assert(!accepted.Signals.OfType<TurnEndedSignal>().Any(), "real-turn stays active");
        Assert(race.Read(CodexNote("item/agentMessage/delta", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "old-turn",
            ["delta"] = "wrong"
        })).Signals.Count == 0, "old-turn delta ignored");
        Assert(race.Read(CodexNote("item/agentMessage/delta", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "real-turn",
            ["delta"] = "right"
        })).Signals.OfType<TextDeltaSignal>().Single().Text == "right", "real-turn delta received");

        // Early events for real-turn arriving before turn/start response replay in order.
        CodexProtocol early = StartCodexTurn(root, out long earlyReq);
        early.Read(CodexNote("turn/started", new JsonObject
        {
            ["threadId"] = "t1",
            ["turn"] = new JsonObject { ["id"] = "real-turn" }
        }));
        early.Read(CodexNote("item/agentMessage/delta", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "real-turn",
            ["delta"] = "early-hi"
        }));
        early.Read(CodexReq(40, "item/commandExecution/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "real-turn",
            ["itemId"] = "c1",
            ["command"] = "make"
        }));
        ProviderStep replayed = AcceptCodexTurn(early, earlyReq, "real-turn");
        Assert(replayed.Signals.OfType<TextDeltaSignal>().Single().Text == "early-hi", "buffered delta replayed");
        Assert(replayed.Signals.OfType<ApprovalSignal>().Single().Request.Detail.Contains("make", StringComparison.Ordinal),
            "buffered approval replayed");

        // Interrupt while turn/start pending declines buffered requests after confirming turn.
        CodexProtocol earlyStop = StartCodexTurn(root, out long earlyStopReq);
        earlyStop.Read(CodexReq(41, "item/commandExecution/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "real-turn",
            ["itemId"] = "c1",
            ["command"] = "make"
        }));
        Assert(earlyStop.Interrupt().Writes.Count == 0, "interrupt deferred while turn/start pending");
        ProviderStep stoppedReplay = AcceptCodexTurn(earlyStop, earlyStopReq, "real-turn");
        Assert(stoppedReplay.Signals.Count == 0, "no approval emitted when interrupt preceded turn confirmation");
        Assert(stoppedReplay.Writes.Count == 2, "interrupt and decline both written");
        Assert(Written(stoppedReplay, 0)["method"]!.GetValue<string>() == "turn/interrupt", "interrupt written first");
        Assert(Written(stoppedReplay, 1)["id"]!.GetValue<long>() == 41
            && Written(stoppedReplay, 1)["result"]!["decision"]!.GetValue<string>() == "decline",
            "buffered approval declined after pending interrupt");

        // turn/start RPC error declines buffered requests and fails the turn.
        CodexProtocol failedStart = StartCodexTurn(root, out long failReq);
        failedStart.Read(CodexReq(42, "item/commandExecution/requestApproval", new JsonObject
        {
            ["threadId"] = "t1",
            ["turnId"] = "maybe",
            ["itemId"] = "c1",
            ["command"] = "make"
        }));
        ProviderStep failed = failedStart.Read(new JsonObject
        {
            ["id"] = failReq,
            ["error"] = new JsonObject { ["message"] = "turn rejected" }
        }.ToJsonString());
        Assert(failed.Signals.OfType<TurnEndedSignal>().Single() is { Outcome: TurnOutcome.Failed, Message: "turn rejected" },
            "turn/start error fails the turn");
        Assert(Written(failed)["id"]!.GetValue<long>() == 42
            && Written(failed)["result"]!["decision"]!.GetValue<string>() == "decline",
            "buffered request declined when turn/start fails");

        // Empty turn id in turn/start result fails fatally.
        CodexProtocol badTurnId = StartCodexTurn(root, out long badReq);
        ProviderStep bad = AcceptCodexTurn(badTurnId, badReq, "");
        Assert(bad.Signals.OfType<TurnEndedSignal>().Any() && bad.Signals.OfType<FatalSignal>().Any(),
            "empty turn id fails fatally");
    }

    static void ClaudeApiErrorMessages(Context context)
    {
        var cases = new (string Fixture, string Expected)[]
        {
            ("signed-out", "Not logged in"),
            ("api-error", "API Error: 400"),
            ("usage-limit", "5-hour limit")
        };
        foreach (var (fixture, expected) in cases)
        {
            var protocol = new ClaudeProtocol();
            var signals = Feed(protocol, Lines(context, fixture).Where(l => l.Dir == "out").Select(l => l.Msg));
            Assert(!signals.OfType<TextCompletedSignal>().Any(), $"{fixture}: is_api_error_message emits no assistant reply");
            TurnEndedSignal ended = signals.OfType<TurnEndedSignal>().Single();
            Assert(ended.Outcome == TurnOutcome.Failed && ended.Message is not null
                && ended.Message.Contains(expected, StringComparison.Ordinal),
                $"{fixture}: error message preserved in TurnEndedSignal");
        }
    }

    static void ClaudeLingeringSubagentRequest(Context context)
    {
        var protocol = new ClaudeProtocol();
        var writes = new List<string>();
        var signals = new List<ProviderSignal>();
        bool sawFirstResult = false;
        foreach (var (dir, msg) in Lines(context, "background-agents"))
        {
            if (dir != "out") continue;
            ProviderStep step = protocol.Read(msg.ToJsonString());
            writes.AddRange(step.Writes);
            signals.AddRange(step.Signals);
            if (msg["type"]?.GetValue<string>() == "result" && msg["result_index"]?.GetValue<int>() == 0)
            {
                sawFirstResult = true;
                break;
            }
        }
        Assert(sawFirstResult, "background-agents first result reached");
        ApprovalRequest subagentReq = signals.OfType<ApprovalSignal>().Single().Request;
        Assert(writes.Count == 1, "result emits deny for the lingering subagent request");
        JsonNode denial = JsonNode.Parse(writes[0])!;
        Assert(denial["type"]!.GetValue<string>() == "control_response", "control_response written");
        Assert(denial["response"]!["subtype"]!.GetValue<string>() == "success", "deny uses success envelope");
        Assert(denial["response"]!["request_id"]!.GetValue<string>() == "00000000-0000-4000-8000-000000000031",
            "deny targets the open subagent request_id");
        Assert(denial["response"]!["response"]!["behavior"]!.GetValue<string>() == "deny", "lingering request is denied");
        Assert(protocol.Answer(subagentReq.Key, ApprovalAnswer.Allowed()).Writes.Count == 0,
            "stale answer after result sends nothing");
        Assert(protocol.Read("{\"type\":\"control_cancel_request\",\"request_id\":\"00000000-0000-4000-8000-000000000031\"}").Signals.Count == 0,
            "cancel after result emits nothing");
    }

    static void ClaudeStaleDuplicateAndInterrupt()
    {
        var protocol = new ClaudeProtocol();
        protocol.Prompt("hi");
        ApprovalRequest first = protocol.Read(new JsonObject
        {
            ["type"] = "control_request",
            ["request_id"] = "r1",
            ["request"] = new JsonObject
            {
                ["subtype"] = "can_use_tool",
                ["tool_name"] = "Bash",
                ["decision_reason"] = "Outside sandbox",
                ["input"] = new JsonObject { ["command"] = "echo safe" }
            }
        }.ToJsonString()).Signals.OfType<ApprovalSignal>().Single().Request;
        Assert(first.Detail.Contains("Outside sandbox", StringComparison.Ordinal), "decision_reason shown in detail");

        // Duplicate open request_id returns error and keeps original input intact.
        ProviderStep dup = protocol.Read(new JsonObject
        {
            ["type"] = "control_request",
            ["request_id"] = "r1",
            ["request"] = new JsonObject
            {
                ["subtype"] = "can_use_tool",
                ["tool_name"] = "Bash",
                ["input"] = new JsonObject { ["command"] = "echo replaced" }
            }
        }.ToJsonString());
        Assert(dup.Signals.Count == 0 && Written(dup)["response"]!["subtype"]!.GetValue<string>() == "error",
            "duplicate open request_id refused");

        ProviderStep allowed = protocol.Answer(first.Key, ApprovalAnswer.Allowed());
        Assert(Written(allowed)["response"]!["response"]!["updatedInput"]!["command"]!.GetValue<string>() == "echo safe",
            "original input preserved after duplicate refusal");

        // Reusing request_id after it closed gets a new approval key.
        ApprovalRequest reused = protocol.Read(new JsonObject
        {
            ["type"] = "control_request",
            ["request_id"] = "r1",
            ["request"] = new JsonObject
            {
                ["subtype"] = "can_use_tool",
                ["tool_name"] = "CustomTool",
                ["input"] = new JsonObject { ["query"] = "details" }
            }
        }.ToJsonString()).Signals.OfType<ApprovalSignal>().Single().Request;
        Assert(reused.Key != first.Key, "reused request_id gets a new key");
        Assert(reused.Detail.Contains("details", StringComparison.Ordinal), "empty detail falls back to input summary");
        Assert(protocol.Answer(first.Key, ApprovalAnswer.Allowed()).Writes.Count == 0, "old key sends nothing");

        // Interrupt blocks Answer and denies newly arriving requests until result.
        protocol.Interrupt();
        Assert(protocol.Answer(reused.Key, ApprovalAnswer.Allowed()).Writes.Count == 0, "allow after interrupt sends nothing");
        ProviderStep duringStop = protocol.Read(new JsonObject
        {
            ["type"] = "control_request",
            ["request_id"] = "r2",
            ["request"] = new JsonObject
            {
                ["subtype"] = "can_use_tool",
                ["tool_name"] = "Bash",
                ["input"] = new JsonObject { ["command"] = "echo late" }
            }
        }.ToJsonString());
        Assert(!duringStop.Signals.OfType<ApprovalSignal>().Any(), "request during interrupt does not prompt");
        Assert(Written(duringStop)["response"]!["response"]!["behavior"]!.GetValue<string>() == "deny",
            "request during interrupt denied");

        // result denies the open request from before interrupt and clears interrupted state.
        ProviderStep end = protocol.Read("{\"type\":\"result\",\"is_error\":true,\"terminal_reason\":\"aborted_streaming\"}");
        Assert(Written(end)["response"]!["request_id"]!.GetValue<string>() == "r1"
            && Written(end)["response"]!["response"]!["behavior"]!.GetValue<string>() == "deny",
            "result denies request left open during interrupt");

        // resume_message_not_found emits ResumeFailedSignal.
        ProviderStep missing = protocol.Read("{\"type\":\"result\",\"is_error\":true,\"startup_failure_reason\":\"resume_message_not_found\"}");
        Assert(missing.Signals.OfType<ResumeFailedSignal>().Any(), "resume_message_not_found reports resume failure");
        Assert(missing.Signals.OfType<TurnEndedSignal>().Single().Outcome == TurnOutcome.Failed,
            "resume_message_not_found fails the turn");
    }
}
