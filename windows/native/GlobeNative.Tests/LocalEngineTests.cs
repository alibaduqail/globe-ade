using System.Diagnostics;
using System.Diagnostics.CodeAnalysis;
using System.Text;
using System.Text.Json.Nodes;
using Globe.Native.Local;

namespace Globe.Native.Tests;

/// <summary>
/// The Windows local engine. Protocol tests replay real Claude Code recordings
/// line by line. Process tests start this program again as a stand-in CLI, so
/// they run real child processes, pipes, stops and kills on any CI machine
/// without a provider installed or signed in.
/// </summary>
static partial class LocalEngineTests
{
    static readonly TimeSpan Patience = TimeSpan.FromSeconds(30);

    public static async Task RunAsync(string fixtures, string tempRoot)
    {
        // A parent agent's identity must never reach a child.
        Environment.SetEnvironmentVariable("CLAUDECODE", "1");
        var context = new Context(fixtures, tempRoot);
        var tests = new (string Name, Func<Context, Task> Run)[]
        {
            ("Approval buttons stay bound to the displayed request", GestureRegressions),
            ("Provider wire protocol regressions", WireRegressions),
            ("Do not send without a saved prompt", UnwritablePrompt),
            ("Retries preserve unreadable settings", UnreadableSettings),
            ("Automatic provider discovery excludes project files", ProviderLocations),
            ("Claude prompt and reply match the recording", ClaudeTextProtocol),
            ("Claude answers match the recorded allow and deny", ClaudeAnswersProtocol),
            ("Claude interrupt, withdrawal and errors", ClaudeEndingsProtocol),
            ("Codex handshake, sandbox and approvals", CodexProtocolChecks),
            ("Codex refuses a thread it did not ask for", CodexRefusals),
            ("Provider lookup never runs a shell launcher", ProviderLookup),
            ("Launch arguments keep the project's settings out", LaunchArguments),
            ("Project folders stay confined", ProjectConfinement),
            ("Store keeps damaged files and partial lines", StoreDurability),
            ("Process: Claude reply in the project folder", ClaudeReplyProcess),
            ("Process: supervised approval and read-only denial", ClaudeApprovalProcess),
            ("Process: paths outside the project are denied", ClaudeOutsideProcess),
            ("Process: stop interrupts, then ends a stuck agent", ClaudeStopProcess),
            ("Process: saved session resumes in a new process", ClaudeResumeProcess),
            ("Process: a missing saved session starts fresh next time", ClaudeResumeMissingProcess),
            ("Process: an agent that dies mid-turn fails the turn", ClaudeCrashProcess),
            ("Process: closing keeps the partial reply", ClaudeCloseProcess),
            ("Process: Codex reply, approval and interrupt", CodexProcess),
            ("Process: a moved project folder starts nothing", MovedProjectProcess),
        };
        foreach (var (name, run) in tests)
        {
            try
            {
                await run(context).ConfigureAwait(false);
            }
            catch (Exception ex)
            {
                throw new InvalidOperationException($"Local engine test failed: {name}", ex);
            }
        }
        Console.WriteLine($"Globe local engine tests passed ({tests.Length} groups, real child processes).");
    }

    sealed class Context(string fixtures, string tempRoot)
    {
        int counter;

        public string Fixtures { get; } = fixtures;

        public string Fixture(string name) => Path.Combine(Fixtures, name + ".jsonl");

        public string NewFolder(string name)
        {
            string dir = Path.Combine(tempRoot, $"{name}-{Interlocked.Increment(ref counter)}");
            Directory.CreateDirectory(dir);
            return LocalProject.RealPath(dir);
        }
    }

    static void Assert([DoesNotReturnIf(false)] bool condition, string message)
    {
        if (!condition) throw new InvalidOperationException("Assertion failed: " + message);
    }

    // ----- Pure protocol checks against recordings -----

    static IEnumerable<(string Dir, JsonNode Msg)> Lines(Context context, string name)
    {
        foreach (string raw in File.ReadLines(context.Fixture(name)))
        {
            JsonNode line = JsonNode.Parse(raw)!;
            yield return (line["dir"]!.GetValue<string>(), line["msg"]!);
        }
    }

    static List<ProviderSignal> Feed(IProviderProtocol protocol, IEnumerable<JsonNode> lines, List<string>? writes = null)
    {
        var signals = new List<ProviderSignal>();
        foreach (JsonNode line in lines)
        {
            ProviderStep step = protocol.Read(line.ToJsonString());
            signals.AddRange(step.Signals);
            writes?.AddRange(step.Writes);
        }
        return signals;
    }

    static bool SameJson(string a, JsonNode b) => JsonNode.DeepEquals(JsonNode.Parse(a), b);

    static Task ClaudeTextProtocol(Context context)
    {
        var lines = Lines(context, "text").ToList();
        var protocol = new ClaudeProtocol();
        JsonNode recordedPrompt = lines.First(l => l.Dir == "in").Msg;
        string prompt = recordedPrompt["message"]!["content"]!.GetValue<string>();
        Assert(SameJson(protocol.Prompt(prompt).Writes.Single(), recordedPrompt), "prompt line equals the recorded one");

        var signals = Feed(protocol, lines.Where(l => l.Dir == "out").Select(l => l.Msg));
        var session = signals.OfType<SessionSignal>().First();
        Assert(session.SessionId == "00000000-0000-4000-8000-000000000001", "session id read from init");
        string streamed = string.Concat(signals.OfType<TextDeltaSignal>().Select(d => d.Text));
        var completed = signals.OfType<TextCompletedSignal>().Single();
        Assert(streamed.Length > 0 && streamed == completed.Text, "joined deltas equal the assistant snapshot");
        Assert(signals.Last() is TurnEndedSignal { Outcome: TurnOutcome.Completed }, "turn ends completed");
        return Task.CompletedTask;
    }

    static Task ClaudeAnswersProtocol(Context context)
    {
        foreach (var (fixture, allow) in new[] { ("permission-allow", true), ("permission-deny", false) })
        {
            var lines = Lines(context, fixture).ToList();
            int answerAt = lines.FindIndex(l => l.Dir == "in" && l.Msg["type"]!.GetValue<string>() == "control_response");
            var protocol = new ClaudeProtocol();
            var signals = Feed(protocol, lines.Take(answerAt).Where(l => l.Dir == "out").Select(l => l.Msg));
            ApprovalRequest request = signals.OfType<ApprovalSignal>().Single().Request;
            JsonNode recorded = lines[answerAt].Msg;
            string message = recorded["response"]!["response"]!["message"]?.GetValue<string>() ?? string.Empty;
            string written = protocol.Answer(request.Key, allow ? ApprovalAnswer.Allowed() : ApprovalAnswer.Denied(message)).Writes.Single();
            Assert(SameJson(written, recorded), $"{fixture}: answer equals the recorded line");
            Assert(protocol.Answer(request.Key, ApprovalAnswer.Allowed()).Writes.Count == 0, $"{fixture}: a second answer sends nothing");
            Assert(request.Kind == (allow ? ApprovalKind.Command : ApprovalKind.FileChange), $"{fixture}: request kind");
        }
        return Task.CompletedTask;
    }

    static Task ClaudeEndingsProtocol(Context context)
    {
        var interrupt = Feed(new ClaudeProtocol(), Lines(context, "interrupt").Where(l => l.Dir == "out").Select(l => l.Msg));
        Assert(interrupt.OfType<TextCompletedSignal>().Single().Aborted, "interrupted block is marked aborted");
        Assert(interrupt.Last() is TurnEndedSignal { Outcome: TurnOutcome.Interrupted }, "interrupt ends the turn as stopped");

        var protocol = new ClaudeProtocol();
        var withdrawn = Feed(protocol, Lines(context, "permission-interrupt").Where(l => l.Dir == "out").Select(l => l.Msg));
        string key = withdrawn.OfType<ApprovalSignal>().Single().Request.Key;
        Assert(withdrawn.OfType<WithdrawnSignal>().Single().Key == key, "cancel request withdraws the open request");
        Assert(protocol.Answer(key, ApprovalAnswer.Allowed()).Writes.Count == 0, "a withdrawn request is never answered");

        var missing = Feed(new ClaudeProtocol(), Lines(context, "resume-missing").Where(l => l.Dir == "out").Select(l => l.Msg));
        Assert(missing.OfType<ResumeFailedSignal>().Any(), "missing resume target is reported");
        Assert(missing.Last() is TurnEndedSignal { Outcome: TurnOutcome.Failed }, "missing resume target fails the turn");

        var signedOut = Feed(new ClaudeProtocol(), Lines(context, "signed-out").Where(l => l.Dir == "out").Select(l => l.Msg));
        Assert(signedOut.Last() is TurnEndedSignal { Outcome: TurnOutcome.Failed, Message: { } why } && why.Contains("Not logged in", StringComparison.Ordinal),
            "signed-out result fails with the CLI's words");

        var other = new ClaudeProtocol().Read("{\"type\":\"control_request\",\"request_id\":\"r1\",\"request\":{\"subtype\":\"hook_callback\"}}");
        Assert(other.Signals.Count == 0 && other.Writes.Single().Contains("\"subtype\":\"error\"", StringComparison.Ordinal),
            "an unknown request is refused");
        Assert(new ClaudeProtocol().Read("not json").Signals.Count == 0, "a broken line is ignored");
        return Task.CompletedTask;
    }

    static string Root(Context context) => LocalProject.RealPath(context.NewFolder("codex-root"));

    static JsonNode Written(ProviderStep step, int index = 0) => JsonNode.Parse(step.Writes[index])!;

    static Task CodexProtocolChecks(Context context)
    {
        string root = Root(context);
        foreach (AccessMode mode in new[] { AccessMode.ReadOnly, AccessMode.Supervised })
        {
            var codex = new CodexProtocol(mode, root, null, null, "1.0.0");
            JsonNode init = Written(codex.Start());
            Assert(init["method"]!.GetValue<string>() == "initialize" && init["id"]!.GetValue<long>() == 0, "initialize first");
            Assert(codex.Prompt("hello").Writes.Count == 0, "prompt waits for the thread");

            ProviderStep opened = codex.Read("{\"id\":0,\"result\":{\"userAgent\":\"codex\"}}");
            JsonNode start = Written(opened, 1);
            JsonNode p = start["params"]!;
            Assert(Written(opened)["method"]!.GetValue<string>() == "initialized", "initialized notification");
            Assert(start["method"]!.GetValue<string>() == "thread/start", "thread/start");
            Assert(p["sandbox"]!.GetValue<string>() == "read-only", "threads load read-only");
            Assert(p["approvalPolicy"]!.GetValue<string>() == "untrusted" && p["approvalsReviewer"]!.GetValue<string>() == "user",
                "every action goes to the user");
            Assert(p["config"]!["projects"]![root]!["trust_level"]!.GetValue<string>() == "untrusted", "project stays untrusted");

            string result = new JsonObject
            {
                ["id"] = 1,
                ["result"] = new JsonObject
                {
                    ["thread"] = new JsonObject { ["id"] = "t1" },
                    ["model"] = "m",
                    ["cwd"] = OperatingSystem.IsWindows() ? @"\\?\" + root : root,
                    ["sandbox"] = new JsonObject { ["type"] = "readOnly" },
                    ["approvalPolicy"] = "untrusted",
                    ["approvalsReviewer"] = "user"
                }
            }.ToJsonString();
            ProviderStep ready = codex.Read(result);
            Assert(ready.Signals.OfType<SessionSignal>().Single().SessionId == "t1", "thread id becomes the session");
            JsonNode turn = Written(ready);
            Assert(turn["method"]!.GetValue<string>() == "turn/start", "queued prompt is sent once ready");
            string sandbox = turn["params"]!["sandboxPolicy"]!["type"]!.GetValue<string>();
            Assert(sandbox == (mode == AccessMode.ReadOnly ? "readOnly" : "workspaceWrite"), $"{mode} turn sandbox");
            Assert(!turn["params"]!["sandboxPolicy"]!["networkAccess"]!.GetValue<bool>(), "no network access");
            long turnId = turn["id"]!.GetValue<long>();

            ProviderStep accepted = codex.Read($"{{\"id\":{turnId},\"result\":{{\"turn\":{{\"id\":\"u1\"}}}}}}");
            Assert(accepted.Writes.Count == 0, "the new turn is ready for review");

            var approval = codex.Read("{\"id\":7,\"method\":\"item/commandExecution/requestApproval\",\"params\":{\"threadId\":\"t1\",\"turnId\":\"u1\",\"itemId\":\"c\",\"command\":\"make\"}}")
                .Signals.OfType<ApprovalSignal>().Single().Request;
            JsonNode answer = Written(codex.Answer(approval.Key, ApprovalAnswer.Allowed()));
            Assert(answer["id"]!.GetValue<long>() == 7 && answer["result"]!["decision"]!.GetValue<string>() == "accept", "accept goes to the request id");
            Assert(codex.Answer(approval.Key, ApprovalAnswer.Allowed()).Writes.Count == 0, "one answer per request");

            codex.Read("""{"method":"item/started","params":{"threadId":"t1","turnId":"u1","item":{"id":"f","type":"fileChange","changes":[{"path":"file.txt","kind":{"type":"add"}}]}}}""");
            codex.Read("{\"id\":8,\"method\":\"item/fileChange/requestApproval\",\"params\":{\"threadId\":\"t1\",\"turnId\":\"u1\",\"itemId\":\"f\"}}");
            var resolved = codex.Read("{\"method\":\"serverRequest/resolved\",\"params\":{\"threadId\":\"t1\",\"requestId\":8}}");
            Assert(resolved.Signals.OfType<WithdrawnSignal>().Any(), "resolved request is withdrawn");

            var stranger = codex.Read("{\"id\":9,\"method\":\"item/commandExecution/requestApproval\",\"params\":{\"threadId\":\"t1\",\"turnId\":\"other\",\"itemId\":\"c\"}}");
            Assert(stranger.Signals.Count == 0 && Written(stranger)["result"]!["decision"]!.GetValue<string>() == "decline",
                "a request for another turn is declined");

            var failed = codex.Read("{\"method\":\"turn/completed\",\"params\":{\"threadId\":\"t1\",\"turn\":{\"id\":\"u1\",\"status\":\"failed\",\"error\":{\"message\":\"boom\"}}}}");
            Assert(failed.Signals.Last() is TurnEndedSignal { Outcome: TurnOutcome.Failed, Message: "boom" }, "failed turn keeps its message");
        }
        return Task.CompletedTask;
    }

    static Task CodexRefusals(Context context)
    {
        string root = Root(context);
        string Open(JsonObject changes)
        {
            var result = new JsonObject
            {
                ["thread"] = new JsonObject { ["id"] = "t1" },
                ["model"] = "m",
                ["cwd"] = root,
                ["sandbox"] = new JsonObject { ["type"] = "readOnly" },
                ["approvalPolicy"] = "untrusted",
                ["approvalsReviewer"] = "user"
            };
            foreach (var (key, value) in changes) result[key] = value?.DeepClone();
            return new JsonObject { ["id"] = 1, ["result"] = result }.ToJsonString();
        }
        var cases = new (string Why, JsonObject Change, string? Resume, string? Model)[]
        {
            ("auto approval", new JsonObject { ["approvalPolicy"] = "never" }, null, null),
            ("automatic reviewer", new JsonObject { ["approvalsReviewer"] = "auto_review" }, null, null),
            ("write sandbox at load", new JsonObject { ["sandbox"] = new JsonObject { ["type"] = "dangerFullAccess" } }, null, null),
            ("another folder", new JsonObject { ["cwd"] = Path.GetDirectoryName(root) }, null, null),
            ("another thread", new JsonObject(), "saved", null),
            ("another model", new JsonObject(), null, "wanted"),
        };
        foreach (var (why, change, resume, model) in cases)
        {
            var codex = new CodexProtocol(AccessMode.Supervised, root, model, resume, "1.0.0");
            codex.Start();
            codex.Read("{\"id\":0,\"result\":{}}");
            codex.Prompt("hi");
            ProviderStep step = codex.Read(Open(change));
            Assert(step.Writes.Count == 0, $"{why}: no turn starts");
            Assert(step.Signals.OfType<FatalSignal>().Any(), $"{why}: the process is ended");
            Assert(step.Signals.OfType<TurnEndedSignal>().Any(), $"{why}: the waiting prompt fails");
        }
        var broken = new CodexProtocol(AccessMode.ReadOnly, root, null, "saved", "1.0.0");
        broken.Start();
        broken.Read("{\"id\":0,\"result\":{}}");
        var resumeFailed = broken.Read("{\"id\":1,\"error\":{\"message\":\"no rollout\"}}");
        Assert(resumeFailed.Signals.OfType<ResumeFailedSignal>().Any(), "a failed resume is reported");
        return Task.CompletedTask;
    }

    // ----- Lookup, arguments, folders and storage -----

    static string Exe(string name) => OperatingSystem.IsWindows() ? name + ".exe" : name;

    static string Touch(params string[] parts)
    {
        string path = Path.Combine(parts);
        Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        File.WriteAllText(path, "stand-in");
        return path;
    }

    static Task ProviderLookup(Context context)
    {
        string bin = context.NewFolder("bin");
        string npm = context.NewFolder("npm");
        string project = context.NewFolder("lookup-project");
        string claude = Touch(bin, Exe("claude"));
        string planted = Touch(project, "tools", Exe("codex"));
        string sep = Path.PathSeparator.ToString();

        ProviderResolution found = ProviderLocator.Resolve(ProviderKind.Claude, null, $"relative{sep}{bin}", null);
        Assert(found.Command is { } direct && direct.FileName == claude && direct.PrefixArguments.Count == 0, "exe on PATH is found");

        ProviderResolution skipped = ProviderLocator.Resolve(ProviderKind.Codex, null, Path.Combine(project, "tools"), null, project);
        Assert(!skipped.Found && skipped.Message.Contains("not found", StringComparison.Ordinal), "a PATH entry inside the project is skipped");
        Assert(ProviderLocator.Resolve(ProviderKind.Codex, null, Path.Combine(project, "tools"), null).Command?.FileName == planted,
            "the same entry counts outside a project");

        Touch(npm, "codex.cmd");
        string native = Touch(npm, "node_modules", "@openai", "codex", "node_modules", "@openai", "codex-win32-x64",
            "vendor", "x86_64-pc-windows-msvc", "codex", "codex.exe");
        Assert(ProviderLocator.Resolve(ProviderKind.Codex, null, npm, null).Command?.FileName == native,
            "an npm launcher leads to the native program beside it");

        string scripts = context.NewFolder("npm-old");
        Touch(scripts, "claude.cmd");
        string cli = Touch(scripts, "node_modules", "@anthropic-ai", "claude-code", "cli.js");
        Assert(!ProviderLocator.Resolve(ProviderKind.Claude, null, scripts, null).Found, "a script is never started without Node.js");
        string nodeDir = context.NewFolder("node");
        string node = Touch(nodeDir, Exe("node"));
        ProviderResolution script = ProviderLocator.Resolve(ProviderKind.Claude, null, $"{scripts}{sep}{nodeDir}", null);
        Assert(script.Command is { } viaNode && viaNode.FileName == node && viaNode.PrefixArguments.Single() == cli,
            "an old npm install runs through Node.js with the script as an argument");

        string launcher = Touch(bin, "claude.cmd");
        Assert(!ProviderLocator.TryExplicit(launcher, out _, out string error) && error.Contains(".cmd", StringComparison.Ordinal),
            "a chosen .cmd launcher is refused");
        Assert(!ProviderLocator.TryExplicit("claude.exe", out _, out _), "a relative choice is refused");
        Assert(!ProviderLocator.TryExplicit(Path.Combine(bin, Exe("missing")), out _, out _), "a missing file is refused");
        ProviderResolution chosen = ProviderLocator.Resolve(ProviderKind.Claude, claude, null, null);
        Assert(chosen.Command?.FileName == claude, "the user's choice comes first");
        Assert(!ProviderLocator.Resolve(ProviderKind.Claude, launcher, bin, null).Found, "a bad choice does not fall back to PATH silently");
        return Task.CompletedTask;
    }

    static Task LaunchArguments(Context context)
    {
        var supervised = ProviderLaunch.Arguments(ProviderKind.Claude, AccessMode.Supervised, null, null);
        string joined = string.Join(' ', supervised);
        foreach (string required in new[]
                 {
                     "--print", "--setting-sources user", "--settings {\"useAutoModeDuringPlan\":false}",
                     "--strict-mcp-config", "--input-format stream-json",
                     "--output-format stream-json", "--permission-prompt-tool stdio", "--permission-mode manual"
                 })
        {
            Assert(joined.Contains(required, StringComparison.Ordinal), $"Claude starts with {required}");
        }
        Assert(!supervised.Contains(ProviderLaunch.ReadOnlyDisallowedTools) && !supervised.Contains("--resume"), "supervised without resume");
        var readOnly = ProviderLaunch.Arguments(ProviderKind.Claude, AccessMode.ReadOnly, "claude-opus-5-5[1m]", "00000000-0000-4000-8000-000000000001");
        Assert(readOnly.Contains(ProviderLaunch.ReadOnlyDisallowedTools), "read-only removes write tools");
        Assert(string.Join(' ', readOnly).EndsWith("--model claude-opus-5-5[1m] --resume 00000000-0000-4000-8000-000000000001", StringComparison.Ordinal),
            "model and saved session are passed as separate arguments");
        Assert(ProviderLaunch.Arguments(ProviderKind.Codex, AccessMode.Supervised, "gpt-6.3-astra", "t1").SequenceEqual(new[] { "app-server", "--listen", "stdio://" }),
            "Codex takes everything else over its protocol");
        foreach (string bad in new[] { "--dangerously-skip-permissions", "a b", "x\"y", "a&b", "" })
        {
            bool refused = false;
            try
            {
                ProviderLaunch.Arguments(ProviderKind.Claude, AccessMode.ReadOnly, bad, null);
            }
            catch (ArgumentException)
            {
                refused = true;
            }
            Assert(refused, $"model {bad} is refused");
        }
        Assert(!LocalNames.IsValidSessionId("-r") && !LocalNames.IsValidSessionId("a b"), "session ids are checked");
        var removed = ProviderLaunch.RemovedVariables;
        Assert(removed.Contains("CLAUDECODE") && removed.Contains("CODEX_THREAD_ID"), "parent identities are removed");
        return Task.CompletedTask;
    }

    static Task ProjectConfinement(Context context)
    {
        string dir = context.NewFolder("confined");
        Assert(LocalProject.TryOpen(dir, out LocalProject? project, out _) && project is not null, "a real folder opens");
        Assert(LocalProject.TryOpen($"\"{dir}\"", out LocalProject? quoted, out _) && project.Equals(quoted), "quotes from Explorer's copy path are accepted");
        Assert(!LocalProject.TryOpen("relative/path", out _, out _), "relative path refused");
        Assert(!LocalProject.TryOpen(@"\\server\share\repo", out _, out _), "network share refused");
        Assert(!LocalProject.TryOpen(Path.Combine(dir, "missing"), out _, out _), "missing folder refused");
        Assert(!LocalProject.TryOpen(Path.GetPathRoot(dir), out _, out string rootError) && rootError.Contains("drive", StringComparison.Ordinal),
            "a whole drive is refused");

        Assert(project.Contains("src/main.rs") && project.Contains(Path.Combine(project.Root, "a", "b")), "paths inside are inside");
        Assert(!project.Contains("../elsewhere") && !project.Contains(Path.GetDirectoryName(project.Root)) && !project.Contains("~/secrets"),
            "paths outside are outside");
        Assert(!project.Contains(project.Root + "-sibling"), "a sibling with the same prefix is outside");

        var engine = new LocalEngine(new LocalStore(context.NewFolder("state")), LocalEngineOptions.For("1.0.0"));
        Assert(!engine.TryAddProject(Path.GetDirectoryName(engine.Store.Root), out _, out string stateError) && stateError.Contains("Globe", StringComparison.Ordinal),
            "a folder holding Globe's own data is refused");

        project.Check();
        string link = Path.Combine(context.NewFolder("links"), "project");
        try
        {
            Directory.CreateSymbolicLink(link, dir);
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or PlatformNotSupportedException)
        {
            return Task.CompletedTask;
        }
        Assert(LocalProject.TryOpen(link, out LocalProject? linked, out _) && linked!.Equals(project), "a link opens as its target");
        using var linkedStore = new LocalStore(Path.Combine(link, "Local"));
        var aliasEngine = new LocalEngine(linkedStore, LocalEngineOptions.For("1.0.0"));
        Assert(!aliasEngine.TryAddProject(dir, out _, out _), "a linked parent cannot hide the state folder inside a project");
        string other = context.NewFolder("other");
        Directory.CreateSymbolicLink(Path.Combine(dir, "outside"), other);
        Assert(!project.Contains("outside/notes.txt"), "an approval path follows directory links before checking its parent");
        Directory.Delete(link);
        Directory.CreateSymbolicLink(link, other);
        Assert(LocalProject.TryOpen(link, out LocalProject? moved, out _) && !moved!.Equals(project), "a swapped link is another project");
        return Task.CompletedTask;
    }

    static Task StoreDurability(Context context)
    {
        string root = context.NewFolder("store");
        using var store = new LocalStore(root);
        Assert(store.TryAcquire(out _), "first window owns the state");
        using (var second = new LocalStore(root))
        {
            Assert(!second.TryAcquire(out string busy) && busy.Contains("Another Globe window", StringComparison.Ordinal), "a second window is refused");
        }

        string dir = context.NewFolder("store-project");
        Assert(LocalProject.TryOpen(dir, out LocalProject? project, out _) && project is not null, "project opens");
        var record = new ThreadRecord(Guid.NewGuid().ToString("N"), project.Root, ProviderKind.Codex, AccessMode.Supervised,
            "Title", DateTimeOffset.UtcNow, "gpt-6.3-astra", "thread-1");
        store.SaveRecord(record);
        Assert(store.ReadRecord(record.Id) == record, "thread header round-trips");

        string broken = Guid.NewGuid().ToString("N");
        Directory.CreateDirectory(Path.Combine(root, "Threads", broken));
        File.WriteAllText(Path.Combine(root, "Threads", broken, "thread.json"), "{not json");
        ThreadList list = store.ListThreads(project);
        Assert(list.Threads.Count == 1 && list.Unreadable == 1, "one damaged thread leaves the others listed");
        Assert(File.ReadAllText(Path.Combine(root, "Threads", broken, "thread.json")) == "{not json", "the damaged header is not written over");

        store.Append(record.Id, new TranscriptEntry(1, DateTimeOffset.UtcNow, EntryKind.Prompt, "hello\nworld", null));
        string transcript = Path.Combine(root, "Threads", record.Id, "transcript.jsonl");
        File.AppendAllText(transcript, "{\"seq\":2,\"at\":");
        store.Append(record.Id, new TranscriptEntry(3, DateTimeOffset.UtcNow, EntryKind.Reply, "hi", "interrupted"));
        TranscriptFile read = store.ReadTranscript(record.Id);
        Assert(read.Entries.Count == 2 && read.DamagedLines == 1, "a half-written line is skipped, the next entry is kept");
        Assert(read.Entries[0].Text == "hello\nworld" && read.Entries[1].Detail == "interrupted", "entries keep their text");

        store.RememberProject(project);
        Assert(store.ReadProjects().Projects.Single().Equals(project), "project list round-trips");
        File.WriteAllText(Path.Combine(root, "projects.json"), "[broken");
        ProjectList damaged = store.ReadProjects();
        Assert(damaged.Projects.Count == 0 && damaged.Warning is not null, "a damaged list warns");
        Assert(Directory.GetFiles(root, "projects.unreadable-*.json").Length == 1, "the damaged list is kept aside");

        store.WriteProviderPath(ProviderKind.Claude, @"C:\Tools\claude.exe");
        store.WriteProviderPath(ProviderKind.Codex, @"C:\Tools\codex.exe");
        store.WriteProviderPath(ProviderKind.Claude, null);
        Assert(store.ReadProviderPath(ProviderKind.Claude) is null && store.ReadProviderPath(ProviderKind.Codex) == @"C:\Tools\codex.exe",
            "provider choices are kept apart");
        return Task.CompletedTask;
    }

    // ----- Real child processes through the engine -----

    sealed class Harness : IAsyncDisposable
    {
        public Harness(Context context, string storeRoot, Func<int, ProviderCommand> command)
        {
            string dir = context.NewFolder("project");
            Assert(LocalProject.TryOpen(dir, out LocalProject? project, out _) && project is not null, "project opens");
            Project = project;
            Store = new LocalStore(storeRoot);
            int launches = 0;
            Engine = new LocalEngine(Store, new LocalEngineOptions(
                TimeSpan.FromMilliseconds(800),
                TimeSpan.FromSeconds(3),
                "1.0.0",
                _ => command(launches++)));
        }

        public Harness(Context context, Func<int, ProviderCommand> command)
            : this(context, context.NewFolder("state"), command)
        {
        }

        public LocalProject Project { get; set; }

        public LocalStore Store { get; }

        public LocalEngine Engine { get; }

        public LocalThread Thread(ProviderKind provider, AccessMode access) =>
            Engine.Open(Engine.CreateThread(Project, provider, access, null), Project);

        public ValueTask DisposeAsync() => Engine.DisposeAsync();
    }

    static ProviderCommand Self(params string[] arguments)
    {
        string program = Environment.ProcessPath ?? throw new InvalidOperationException("No test program path.");
        var prefix = new List<string>();
        string name = Path.GetFileNameWithoutExtension(program);
        if (name.Equals("dotnet", StringComparison.OrdinalIgnoreCase))
        {
            prefix.Add(typeof(LocalEngineTests).Assembly.Location);
        }
        prefix.AddRange(arguments);
        return new ProviderCommand(program, prefix, "stand-in " + string.Join(' ', arguments.Take(2)));
    }

    static ProviderCommand FakeClaude(Context context, string fixture, string record, bool rewrite = true) =>
        Self(FakeProviders.ClaudeFlag, fixture.Contains(Path.DirectorySeparatorChar) ? fixture : context.Fixture(fixture), record, rewrite ? "rewrite" : "keep");

    static ProviderCommand FakeCodex(string scenario, string record, AccessMode mode) =>
        Self(FakeProviders.CodexFlag, scenario, record, mode == AccessMode.ReadOnly ? "read-only" : "supervised");

    static string RecordFile(Context context) => Path.Combine(context.NewFolder("record"), "record.jsonl");

    static List<(string Kind, string Value)> Recorded(string path)
    {
        var result = new List<(string, string)>();
        if (!File.Exists(path)) return result;
        for (int attempt = 0; ; attempt++)
        {
            try
            {
                using var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
                using var reader = new StreamReader(stream, Encoding.UTF8);
                while (reader.ReadLine() is { } line)
                {
                    if (line.Length == 0) continue;
                    JsonNode node = JsonNode.Parse(line)!;
                    result.Add((node["kind"]!.GetValue<string>(), node["value"]!.GetValue<string>()));
                }
                return result;
            }
            catch (IOException) when (attempt < 20)
            {
                result.Clear();
                System.Threading.Thread.Sleep(25);
            }
        }
    }

    static void NoViolations(string record)
    {
        var violations = Recorded(record).Where(r => r.Kind == "violation").Select(r => r.Value).ToList();
        Assert(violations.Count == 0, "the stand-in saw: " + string.Join("; ", violations));
    }

    static async Task Until(Func<bool> condition, string what)
    {
        var clock = Stopwatch.StartNew();
        while (!condition())
        {
            if (clock.Elapsed > Patience) throw new TimeoutException("Timed out waiting for: " + what);
            await Task.Delay(20).ConfigureAwait(false);
        }
    }

    static IReadOnlyList<TranscriptEntry> All(LocalThread thread) => thread.Read(0).Entries;

    static TranscriptEntry LastOf(LocalThread thread, EntryKind kind) => All(thread).Last(e => e.Kind == kind);

    static int Turns(LocalThread thread) => All(thread).Count(e => e.Kind == EntryKind.TurnEnd);

    static string RecordedPrompt(Context context, string fixture, int index = 0) =>
        Lines(context, fixture).Where(l => l.Dir == "in" && l.Msg["type"]!.GetValue<string>() == "user")
            .Select(l => l.Msg["message"]!["content"]!.GetValue<string>()).ElementAt(index);

    static async Task<LocalThread> Turn(LocalThread thread, string prompt)
    {
        int before = Turns(thread);
        string? refused = await thread.SendAsync(prompt).ConfigureAwait(false);
        Assert(refused is null, "prompt accepted: " + refused);
        await Until(() => Turns(thread) > before && thread.View.Status == ThreadStatus.Idle, "the turn to end").ConfigureAwait(false);
        return thread;
    }

    static async Task ClaudeReplyProcess(Context context)
    {
        string record = RecordFile(context);
        await using var harness = new Harness(context, _ => FakeClaude(context, "text", record));
        LocalThread thread = harness.Thread(ProviderKind.Claude, AccessMode.ReadOnly);
        await Turn(thread, RecordedPrompt(context, "text")).ConfigureAwait(false);

        string expected = Lines(context, "text").Where(l => l.Dir == "out" && l.Msg["type"]?.GetValue<string>() == "assistant")
            .Select(l => l.Msg["message"]!["content"]![0]!["text"]!.GetValue<string>()).Single();
        Assert(LastOf(thread, EntryKind.Reply).Text == expected, "reply text arrives whole");
        Assert(LastOf(thread, EntryKind.TurnEnd).Text == "completed", "turn completed");
        Assert(harness.Store.ReadRecord(thread.Id)!.ProviderSession == "00000000-0000-4000-8000-000000000001", "session id saved");
        Assert(thread.View.Record.Title.StartsWith("In two sentences", StringComparison.Ordinal), "title from the first prompt");

        await harness.Engine.ShutdownAsync().ConfigureAwait(false);
        var seen = Recorded(record);
        NoViolations(record);
        string cwd = seen.First(r => r.Kind == "cwd").Value;
        Assert(LocalProject.SamePath(LocalProject.RealPath(cwd), harness.Project.Root), "the agent runs in the project folder");
        string argv = seen.First(r => r.Kind == "argv").Value;
        Assert(argv.Contains("--setting-sources", StringComparison.Ordinal) && argv.Contains(ProviderLaunch.ReadOnlyDisallowedTools, StringComparison.Ordinal)
            && !argv.Contains("--resume", StringComparison.Ordinal), "read-only launch arguments");
        Assert(seen.First(r => r.Kind == "env:CLAUDECODE").Value.Length == 0, "parent agent variables are removed");
        Assert(seen.First(r => r.Kind == "env:CLAUDE_CODE_DISABLE_AUTO_MEMORY").Value == "1", "memory writes are off");
        Assert(seen.Any(r => r.Kind == "stdin" && r.Value == "closed"), "closing ends stdin so the CLI exits cleanly");

        var saved = harness.Store.ReadTranscript(thread.Id).Entries;
        Assert(saved.Select(e => e.Kind).SequenceEqual(new[] { EntryKind.Prompt, EntryKind.Reply, EntryKind.TurnEnd }), "transcript saved in order");
        Assert(saved.Select(e => e.Seq).SequenceEqual(new[] { 1L, 2L, 3L }), "entries are numbered");
    }

    static async Task ClaudeApprovalProcess(Context context)
    {
        string allowRecord = RecordFile(context);
        await using (var harness = new Harness(context, _ => FakeClaude(context, "permission-allow", allowRecord)))
        {
            LocalThread thread = harness.Thread(ProviderKind.Claude, AccessMode.Supervised);
            Assert(await thread.SendAsync(RecordedPrompt(context, "permission-allow")).ConfigureAwait(false) is null, "prompt accepted");
            await Until(() => thread.View.Status == ThreadStatus.WaitingForApproval, "a request").ConfigureAwait(false);
            ApprovalRequest request = thread.View.Pending!;
            Assert(request.Kind == ApprovalKind.Command && request.Detail.Contains("printf", StringComparison.Ordinal), "the command is shown");
            Assert(await thread.SendAsync("another").ConfigureAwait(false) is not null, "no second prompt while a turn runs");
            thread.Answer("stale-key", allow: true);
            thread.Answer(request.Key, allow: true);
            await Until(() => thread.View.Status == ThreadStatus.Idle && Turns(thread) == 1, "the turn to end").ConfigureAwait(false);
            Assert(All(thread).Any(e => e.Kind == EntryKind.Approval && e.Text.EndsWith("allowed", StringComparison.Ordinal)), "allow recorded");
            Assert(LastOf(thread, EntryKind.TurnEnd).Text == "completed", "turn completed after allow");
        }
        NoViolations(allowRecord);

        foreach (AccessMode mode in new[] { AccessMode.ReadOnly, AccessMode.Supervised })
        {
            string record = RecordFile(context);
            await using var harness = new Harness(context, _ => FakeClaude(context, "permission-deny", record));
            LocalThread thread = harness.Thread(ProviderKind.Claude, mode);
            Assert(await thread.SendAsync(RecordedPrompt(context, "permission-deny")).ConfigureAwait(false) is null, "prompt accepted");
            if (mode == AccessMode.Supervised)
            {
                await Until(() => thread.View.Pending is not null, "a request").ConfigureAwait(false);
                ApprovalRequest request = thread.View.Pending!;
                Assert(request.Kind == ApprovalKind.FileChange && request.Paths.All(harness.Project.Contains), "a write inside the project is asked");
                thread.Answer(request.Key, allow: false);
            }
            await Until(() => thread.View.Status == ThreadStatus.Idle && Turns(thread) == 1, "the turn to end").ConfigureAwait(false);
            TranscriptEntry decision = LastOf(thread, EntryKind.Approval);
            Assert(mode == AccessMode.ReadOnly
                    ? decision.Text.EndsWith("denied by Globe", StringComparison.Ordinal) && decision.Detail!.Contains("read-only", StringComparison.Ordinal)
                    : decision.Text.EndsWith(": denied", StringComparison.Ordinal),
                $"{mode}: denial recorded");
            await harness.Engine.ShutdownAsync().ConfigureAwait(false);
            NoViolations(record);
        }
    }

    static async Task ClaudeOutsideProcess(Context context)
    {
        string record = RecordFile(context);
        await using var harness = new Harness(context, _ => FakeClaude(context, "permission-deny", record, rewrite: false));
        LocalThread thread = harness.Thread(ProviderKind.Claude, AccessMode.Supervised);
        await Turn(thread, RecordedPrompt(context, "permission-deny")).ConfigureAwait(false);
        TranscriptEntry decision = LastOf(thread, EntryKind.Approval);
        Assert(decision.Text.EndsWith("denied by Globe", StringComparison.Ordinal) && decision.Detail!.Contains("inside", StringComparison.Ordinal),
            "a write outside the project is denied without asking");
        await harness.Engine.ShutdownAsync().ConfigureAwait(false);
        NoViolations(record);
    }

    static async Task ClaudeStopProcess(Context context)
    {
        string record = RecordFile(context);
        await using (var harness = new Harness(context, _ => FakeClaude(context, "interrupt", record)))
        {
            LocalThread thread = harness.Thread(ProviderKind.Claude, AccessMode.Supervised);
            Assert(await thread.SendAsync(RecordedPrompt(context, "interrupt")).ConfigureAwait(false) is null, "prompt accepted");
            await Until(() => thread.Read(0).Live.Length > 0, "streamed text").ConfigureAwait(false);
            thread.Stop();
            await Until(() => thread.View.Status == ThreadStatus.Idle && Turns(thread) == 1, "the stop").ConfigureAwait(false);
            Assert(LastOf(thread, EntryKind.TurnEnd).Text == "stopped", "stopped turn");
            Assert(LastOf(thread, EntryKind.Reply).Detail == "interrupted", "the partial reply is kept and marked");
        }
        NoViolations(record);

        string stuck = Path.Combine(context.NewFolder("stuck"), "stuck.jsonl");
        File.WriteAllLines(stuck, new[]
        {
            "{\"t\":0,\"dir\":\"in\",\"msg\":{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"hang\"}}}",
            "{\"t\":1,\"dir\":\"out\",\"msg\":{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"stuck-session\",\"model\":\"m\"}}",
            "{\"t\":2,\"dir\":\"out\",\"msg\":{\"type\":\"stream_event\",\"event\":{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"partial\"}}}}",
            "{\"t\":3,\"dir\":\"host\",\"msg\":{\"action\":\"hang\"}}"
        });
        string stuckRecord = RecordFile(context);
        await using var stuckHarness = new Harness(context, _ => FakeClaude(context, stuck, stuckRecord));
        LocalThread stuckThread = stuckHarness.Thread(ProviderKind.Claude, AccessMode.Supervised);
        Assert(await stuckThread.SendAsync("hang").ConfigureAwait(false) is null, "prompt accepted");
        await Until(() => stuckThread.Read(0).Live == "partial", "streamed text").ConfigureAwait(false);
        var clock = Stopwatch.StartNew();
        stuckThread.Stop();
        await Until(() => stuckThread.View.Status == ThreadStatus.Idle, "the kill").ConfigureAwait(false);
        Assert(clock.Elapsed < TimeSpan.FromSeconds(10), "a stuck agent is ended after the grace period");
        Assert(LastOf(stuckThread, EntryKind.TurnEnd).Detail!.Contains("did not stop", StringComparison.Ordinal), "the kill is explained");
        Assert(LastOf(stuckThread, EntryKind.Reply).Text == "partial", "what arrived is kept");
        int pid = int.Parse(Recorded(stuckRecord).First(r => r.Kind == "pid").Value, System.Globalization.CultureInfo.InvariantCulture);
        await Until(() => !IsRunning(pid), "the stand-in process to be gone").ConfigureAwait(false);
    }

    static bool IsRunning(int pid)
    {
        try
        {
            using var process = Process.GetProcessById(pid);
            return !process.HasExited;
        }
        catch (ArgumentException)
        {
            return false;
        }
        catch (InvalidOperationException)
        {
            return false;
        }
    }

    static async Task ClaudeResumeProcess(Context context)
    {
        string state = context.NewFolder("resume-state");
        string first = RecordFile(context);
        string second = RecordFile(context);
        string id;
        LocalProject project;
        await using (var harness = new Harness(context, state, _ => FakeClaude(context, "resume-1", first)))
        {
            LocalThread thread = harness.Thread(ProviderKind.Claude, AccessMode.Supervised);
            await Turn(thread, RecordedPrompt(context, "resume-1")).ConfigureAwait(false);
            id = thread.Id;
            project = harness.Project;
        }
        NoViolations(first);

        await using (var harness = new Harness(context, state, _ => FakeClaude(context, "resume-2", second)))
        {
            harness.Project = project;
            ThreadRecord saved = harness.Store.ListThreads(project).Threads.Single();
            Assert(saved.Id == id && saved.ProviderSession == "00000000-0000-4000-8000-000000000001", "the saved thread lists with its session");
            LocalThread thread = harness.Engine.Open(saved, project);
            Assert(All(thread).Count(e => e.Kind == EntryKind.Prompt) == 1, "the earlier transcript loads");
            await Turn(thread, RecordedPrompt(context, "resume-2")).ConfigureAwait(false);
            Assert(LastOf(thread, EntryKind.Reply).Text.Contains("marigold", StringComparison.OrdinalIgnoreCase), "the resumed agent remembers");
        }
        NoViolations(second);
        string argv = Recorded(second).First(r => r.Kind == "argv").Value;
        Assert(argv.Contains("\"--resume\",\"00000000-0000-4000-8000-000000000001\"", StringComparison.Ordinal), "the second process resumes the saved session");
    }

    static async Task ClaudeResumeMissingProcess(Context context)
    {
        string state = context.NewFolder("missing-state");
        string record = RecordFile(context);
        await using var harness = new Harness(context, state, _ => FakeClaude(context, "resume-missing", record));
        ThreadRecord created = harness.Engine.CreateThread(harness.Project, ProviderKind.Claude, AccessMode.Supervised, null);
        harness.Store.SaveRecord(created with { ProviderSession = "00000000-0000-4000-8000-000000000000" });
        LocalThread thread = harness.Engine.Open(harness.Store.ReadRecord(created.Id)!, harness.Project);
        await Turn(thread, RecordedPrompt(context, "resume-missing")).ConfigureAwait(false);
        Assert(LastOf(thread, EntryKind.TurnEnd).Text == "failed", "the turn fails");
        Assert(All(thread).Any(e => e.Kind == EntryKind.Notice && e.Text.Contains("new session", StringComparison.Ordinal)), "the user is told");
        await Until(() => harness.Store.ReadRecord(created.Id)!.ProviderSession is null, "the saved session to be cleared").ConfigureAwait(false);
        NoViolations(record);
    }

    static async Task ClaudeCrashProcess(Context context)
    {
        string crash = Path.Combine(context.NewFolder("crash"), "crash.jsonl");
        File.WriteAllLines(crash, new[]
        {
            "{\"t\":0,\"dir\":\"in\",\"msg\":{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"crash\"}}}",
            "{\"t\":1,\"dir\":\"out\",\"msg\":{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"crash-session\",\"model\":\"m\"}}",
            "{\"t\":2,\"dir\":\"end\",\"msg\":{\"exit_code\":7}}"
        });
        string record = RecordFile(context);
        await using var harness = new Harness(context, _ => FakeClaude(context, crash, record));
        LocalThread thread = harness.Thread(ProviderKind.Claude, AccessMode.Supervised);
        await Turn(thread, "crash").ConfigureAwait(false);
        TranscriptEntry end = LastOf(thread, EntryKind.TurnEnd);
        Assert(end.Text == "failed" && end.Detail!.Contains("exit code 7", StringComparison.Ordinal), "an early exit fails the turn with its code");
        Assert(await thread.SendAsync("crash").ConfigureAwait(false) is null, "the next prompt is accepted and starts the agent again");
        await Until(() => Turns(thread) == 2 && thread.View.Status == ThreadStatus.Idle, "the second turn").ConfigureAwait(false);
        Assert(Recorded(record).Count(r => r.Kind == "argv") == 2, "a new process was started");
        Assert(Recorded(record).Last(r => r.Kind == "argv").Value.Contains("crash-session", StringComparison.Ordinal), "and it resumes the session");
    }

    static async Task ClaudeCloseProcess(Context context)
    {
        string state = context.NewFolder("close-state");
        string record = RecordFile(context);
        string id;
        await using (var harness = new Harness(context, state, _ => FakeClaude(context, "interrupt", record)))
        {
            LocalThread thread = harness.Thread(ProviderKind.Claude, AccessMode.Supervised);
            id = thread.Id;
            Assert(await thread.SendAsync(RecordedPrompt(context, "interrupt")).ConfigureAwait(false) is null, "prompt accepted");
            await Until(() => thread.Read(0).Live.Length > 0, "streamed text").ConfigureAwait(false);
            await harness.Engine.ShutdownAsync().ConfigureAwait(false);
            Assert(thread.View.Status == ThreadStatus.Closed, "the thread is closed");
            Assert(await thread.SendAsync("late").ConfigureAwait(false) is not null, "a closed thread takes no prompt");
        }
        NoViolations(record);
        using var store = new LocalStore(state);
        var saved = store.ReadTranscript(id).Entries;
        Assert(saved.Any(e => e.Kind == EntryKind.Reply && e.Detail == "interrupted" && e.Text.StartsWith("1\n2\n", StringComparison.Ordinal)),
            "the partial reply is on disk");
        Assert(saved.Last().Kind == EntryKind.TurnEnd && saved.Last().Text == "stopped", "the turn is closed on disk");
    }

    static async Task CodexProcess(Context context)
    {
        foreach (AccessMode mode in new[] { AccessMode.ReadOnly, AccessMode.Supervised })
        {
            string record = RecordFile(context);
            await using var harness = new Harness(context, _ => FakeCodex("reply", record, mode));
            LocalThread thread = harness.Thread(ProviderKind.Codex, mode);
            await Turn(thread, "Say hello").ConfigureAwait(false);
            Assert(LastOf(thread, EntryKind.Reply).Text == "Hello from Codex", $"{mode}: reply arrives");
            Assert(thread.View.ReportedModel == "fake-model" && thread.View.Record.ProviderSession == "thread-new", $"{mode}: thread and model reported");
            await harness.Engine.ShutdownAsync().ConfigureAwait(false);
            NoViolations(record);
        }

        foreach (var (scenario, mode, expected) in new[]
                 {
                     ("approve", AccessMode.Supervised, "accept"),
                     ("approve", AccessMode.ReadOnly, "decline"),
                     ("outside", AccessMode.Supervised, "decline"),
                 })
        {
            string record = RecordFile(context);
            await using var harness = new Harness(context, _ => FakeCodex(scenario, record, mode));
            LocalThread thread = harness.Thread(ProviderKind.Codex, mode);
            Assert(await thread.SendAsync("Run echo").ConfigureAwait(false) is null, "prompt accepted");
            if (expected == "accept")
            {
                await Until(() => thread.View.Pending is not null, "a request").ConfigureAwait(false);
                ApprovalRequest shown = thread.View.Pending!;
                Assert(shown.Detail.Contains("echo hi", StringComparison.Ordinal), "the command is shown");
                thread.Answer(shown.Key, allow: true);
            }
            await Until(() => Turns(thread) == 1 && thread.View.Status == ThreadStatus.Idle, "the turn to end").ConfigureAwait(false);
            await harness.Engine.ShutdownAsync().ConfigureAwait(false);
            NoViolations(record);
            Assert(Recorded(record).Single(r => r.Kind == "decision").Value == expected, $"{scenario} {mode}: Codex got {expected}");
        }

        string stopRecord = RecordFile(context);
        await using (var harness = new Harness(context, _ => FakeCodex("interrupt", stopRecord, AccessMode.Supervised)))
        {
            LocalThread thread = harness.Thread(ProviderKind.Codex, AccessMode.Supervised);
            Assert(await thread.SendAsync("Work").ConfigureAwait(false) is null, "prompt accepted");
            await Until(() => thread.Read(0).Live == "Working", "streamed text").ConfigureAwait(false);
            thread.Stop();
            await Until(() => Turns(thread) == 1 && thread.View.Status == ThreadStatus.Idle, "the stop").ConfigureAwait(false);
            Assert(LastOf(thread, EntryKind.TurnEnd).Text == "stopped", "Codex turn stopped");
        }
        NoViolations(stopRecord);

        string policyRecord = RecordFile(context);
        await using (var harness = new Harness(context, _ => FakeCodex("wrong-policy", policyRecord, AccessMode.Supervised)))
        {
            LocalThread thread = harness.Thread(ProviderKind.Codex, AccessMode.Supervised);
            await Turn(thread, "Anything").ConfigureAwait(false);
            Assert(LastOf(thread, EntryKind.TurnEnd).Detail!.Contains("permissions", StringComparison.Ordinal), "ignored permissions fail the turn");
        }
        NoViolations(policyRecord);

        string state = context.NewFolder("codex-resume");
        string resumeRecord = RecordFile(context);
        await using (var harness = new Harness(context, state, _ => FakeCodex("resume", resumeRecord, AccessMode.ReadOnly)))
        {
            ThreadRecord created = harness.Engine.CreateThread(harness.Project, ProviderKind.Codex, AccessMode.ReadOnly, null);
            harness.Store.SaveRecord(created with { ProviderSession = "thread-saved" });
            LocalThread thread = harness.Engine.Open(harness.Store.ReadRecord(created.Id)!, harness.Project);
            await Turn(thread, "Continue").ConfigureAwait(false);
            Assert(LastOf(thread, EntryKind.TurnEnd).Text == "completed", "resumed Codex thread answers");
        }
        NoViolations(resumeRecord);
    }

    static async Task MovedProjectProcess(Context context)
    {
        string record = RecordFile(context);
        await using var harness = new Harness(context, _ => FakeClaude(context, "text", record));
        LocalThread thread = harness.Thread(ProviderKind.Claude, AccessMode.Supervised);
        Directory.Delete(harness.Project.Root, recursive: true);
        await Turn(thread, "hello").ConfigureAwait(false);
        TranscriptEntry end = LastOf(thread, EntryKind.TurnEnd);
        Assert(end.Text == "failed" && end.Detail!.Contains("no longer exists", StringComparison.Ordinal), "a missing folder fails before any start");
        Assert(!File.Exists(record), "no agent process was started");
        Assert(harness.Store.ReadTranscript(thread.Id).Entries.First().Kind == EntryKind.Prompt, "the prompt is still saved");
    }
}
