using System.Text;
using System.Threading.Channels;

namespace Globe.Native.Local;

/// <summary>What a view draws for a thread: its header and the request it waits on.</summary>
public sealed record ThreadView(
    ThreadRecord Record,
    ThreadStatus Status,
    ApprovalRequest? Pending,
    string? ReportedModel,
    long Version);

/// <summary>Transcript entries after a position, and the reply that is still arriving.</summary>
public sealed record TranscriptRead(IReadOnlyList<TranscriptEntry> Entries, int Total, string Live, long Version);

/// <summary>
/// One conversation and the only owner of its state. User commands and
/// provider output go through one inbox, in order, and only its loop changes
/// the thread. Views read copies under a short lock. Disk writes happen
/// outside that lock, and a prompt is on disk before it is sent.
/// </summary>
public sealed class LocalThread
{
    public const string NewThreadTitle = "New thread";

    /// <summary>Whether a prompt is being answered, and whether the user asked it to stop.</summary>
    enum TurnPhase
    {
        Idle,
        Running,
        Stopping
    }

    /// <summary>A thread closes once: it stops its turn, then ends its process and takes no more input.</summary>
    enum Life
    {
        Open,
        Closing,
        Closed
    }

    abstract record Input;

    sealed record PromptInput(string Text, TaskCompletionSource<string?> Done) : Input;

    sealed record StopInput : Input;

    sealed record AnswerInput(string Key, bool Allow) : Input;

    sealed record LineInput(int Generation, string Line) : Input;

    sealed record ExitInput(int Generation, int? Code, bool Killed) : Input;

    sealed record DeadlineInput(int Generation, long Turn, bool Closing) : Input;

    sealed record CloseInput(TaskCompletionSource Done) : Input;

    readonly object gate = new();
    readonly Channel<Input> inbox = Channel.CreateUnbounded<Input>(new UnboundedChannelOptions { SingleReader = true });
    readonly LocalStore store;
    readonly LocalProject project;
    readonly LocalEngineOptions options;
    readonly Func<ProviderKind, LocalProject, ProviderResolution> resolve;
    readonly List<TranscriptEntry> entries;
    readonly List<ApprovalRequest> pending = [];
    readonly List<TranscriptEntry> unsaved = [];
    bool saveFailed;
    readonly List<TaskCompletionSource> closeWaiters = [];
    readonly StringBuilder live = new();
    readonly Task loop;

    ThreadRecord record;
    bool recordDirty;
    string? reportedModel;
    long seq;
    long version;
    long turnNumber;
    TurnPhase turn = TurnPhase.Idle;
    Life life = Life.Open;
    int generation;
    IProviderProtocol? protocol;
    ProviderProcess? child;

    internal LocalThread(
        ThreadRecord record,
        LocalProject project,
        LocalStore store,
        LocalEngineOptions options,
        Func<ProviderKind, LocalProject, ProviderResolution> resolve)
    {
        this.record = record;
        this.project = project;
        this.store = store;
        this.options = options;
        this.resolve = resolve;

        TranscriptFile saved = store.ReadTranscript(record.Id);
        entries = [.. saved.Entries];
        seq = entries.Count == 0 ? 0 : entries.Max(e => e.Seq);
        if (saved.DamagedLines > 0)
        {
            AddNotice($"{saved.DamagedLines} saved line(s) of this thread could not be read and are not shown.", persist: false);
        }
        loop = Task.Run(RunAsync);
    }

    public string Id => record.Id;

    public LocalProject Project => project;

    public ThreadView View
    {
        get
        {
            lock (gate)
            {
                return new ThreadView(record, Status(), pending.Count > 0 ? pending[0] : null, reportedModel, version);
            }
        }
    }

    public TranscriptRead Read(int from)
    {
        lock (gate)
        {
            int start = Math.Clamp(from, 0, entries.Count);
            var slice = entries.GetRange(start, entries.Count - start);
            return new TranscriptRead(slice, entries.Count, live.ToString(), version);
        }
    }

    /// <summary>Sends a prompt. Returns null when accepted, or why it was not.</summary>
    public Task<string?> SendAsync(string text)
    {
        var done = new TaskCompletionSource<string?>(TaskCreationOptions.RunContinuationsAsynchronously);
        if (!inbox.Writer.TryWrite(new PromptInput(text, done)))
        {
            done.TrySetResult("This thread is closed.");
        }
        return done.Task;
    }

    /// <summary>Asks the agent to stop. A second stop ends its process at once.</summary>
    public void Stop() => inbox.Writer.TryWrite(new StopInput());

    /// <summary>Answers a request, but only if it is still the open one with this key.</summary>
    public void Answer(string key, bool allow) => inbox.Writer.TryWrite(new AnswerInput(key, allow));

    /// <summary>Stops any turn, keeps partial replies, and ends the process.</summary>
    public Task CloseAsync()
    {
        var done = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        if (!inbox.Writer.TryWrite(new CloseInput(done)))
        {
            return loop;
        }
        return done.Task;
    }

    bool TurnOpen => turn != TurnPhase.Idle;

    ThreadStatus Status() =>
        life == Life.Closed ? ThreadStatus.Closed
        : turn == TurnPhase.Stopping ? ThreadStatus.Stopping
        : turn == TurnPhase.Running && pending.Count > 0 ? ThreadStatus.WaitingForApproval
        : turn == TurnPhase.Running ? ThreadStatus.Working
        : ThreadStatus.Idle;

    async Task RunAsync()
    {
        await foreach (Input input in inbox.Reader.ReadAllAsync().ConfigureAwait(false))
        {
            try
            {
                switch (input)
                {
                    case PromptInput prompt:
                        HandlePrompt(prompt);
                        break;
                    case CloseInput close:
                        lock (gate) BeginClose(close.Done);
                        break;
                    default:
                        lock (gate) Handle(input);
                        break;
                }
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or InvalidOperationException or ArgumentException)
            {
                if (input is PromptInput refused) refused.Done.TrySetResult("Globe could not start this turn.");
                lock (gate)
                {
                    AddNotice(Json.Brief(ex.Message, 500), persist: false);
                    if (TurnOpen) EndTurn(TurnOutcome.Failed, "Globe could not continue this turn.");
                }
            }
            Persist();
            bool finish;
            lock (gate) finish = life == Life.Closing && !TurnOpen;
            if (finish) await FinishCloseAsync().ConfigureAwait(false);
            if (life == Life.Closed) break;
        }
        foreach (TaskCompletionSource waiter in closeWaiters) waiter.TrySetResult();
        while (inbox.Reader.TryRead(out Input? left))
        {
            if (left is PromptInput prompt) prompt.Done.TrySetResult("This thread is closed.");
            if (left is CloseInput close) close.Done.TrySetResult();
        }
    }

    void HandlePrompt(PromptInput input)
    {
        string text = input.Text.Trim();
        lock (gate)
        {
            string? refusal =
                life != Life.Open ? "This thread is closed."
                : text.Length == 0 ? "Write a prompt first."
                : TurnOpen ? "Wait for the reply to finish, or stop it first."
                : null;
            if (refusal is not null)
            {
                input.Done.TrySetResult(refusal);
                return;
            }
            Add(EntryKind.Prompt, text, null);
            if (record.Title == NewThreadTitle)
            {
                record = record with { Title = Title(text) };
                recordDirty = true;
            }
            turnNumber++;
            turn = TurnPhase.Running;
            version++;
        }
        // The prompt is saved before it can reach the agent.
        if (!Persist())
        {
            const string problem = "Globe could not save this prompt. Nothing was sent.";
            lock (gate) EndTurn(TurnOutcome.Failed, problem);
            input.Done.TrySetResult(problem);
            return;
        }
        input.Done.TrySetResult(null);

        if (child is null)
        {
            ProviderProcess? started = null;
            IProviderProtocol? fresh = null;
            string? failure = null;
            int next;
            lock (gate) next = generation + 1;
            try
            {
                CheckedFolder folder = project.Check();
                ProviderResolution resolution = resolve(record.Provider, project);
                ProviderCommand command = resolution.Command ?? throw new InvalidOperationException(resolution.Message);
                var arguments = ProviderLaunch.Arguments(record.Provider, record.Access, record.Model, record.ProviderSession);
                fresh = record.Provider == ProviderKind.Claude
                    ? new ClaudeProtocol()
                    : new CodexProtocol(record.Access, folder.Path, record.Model, record.ProviderSession, options.ClientVersion);
                started = ProviderProcess.Start(
                    command,
                    arguments,
                    folder,
                    ProviderLaunch.RemovedVariables,
                    ProviderLaunch.AddedVariables(record.Provider),
                    line => inbox.Writer.TryWrite(new LineInput(next, line)),
                    (code, killed) => inbox.Writer.TryWrite(new ExitInput(next, code, killed)));
            }
            catch (Exception ex) when (ex is InvalidOperationException or ArgumentException or IOException or UnauthorizedAccessException)
            {
                failure = Json.Brief(ex.Message, 1000);
            }

            lock (gate)
            {
                if (failure is not null || started is null || fresh is null)
                {
                    EndTurn(TurnOutcome.Failed, failure ?? $"{LocalNames.Provider(record.Provider)} did not start.");
                    return;
                }
                generation = next;
                child = started;
                protocol = fresh;
                Apply(fresh.Start());
            }
        }

        lock (gate)
        {
            if (TurnOpen && protocol is not null) Apply(protocol.Prompt(text));
        }
    }

    void Handle(Input input)
    {
        switch (input)
        {
            case StopInput:
                Stop(byUser: true);
                break;

            case AnswerInput answer:
                int index = pending.FindIndex(r => r.Key == answer.Key);
                if (index < 0 || life != Life.Open || turn != TurnPhase.Running) return;
                ApprovalRequest request = pending[index];
                pending.RemoveAt(index);
                version++;
                if (protocol is not null)
                {
                    Apply(protocol.Answer(request.Key, answer.Allow
                        ? ApprovalAnswer.Allowed()
                        : ApprovalAnswer.Denied("The user declined this request.")));
                }
                Add(EntryKind.Approval, $"{request.Title}: {(answer.Allow ? "allowed" : "denied")}", request.Detail);
                break;

            case LineInput line when line.Generation == generation && protocol is not null:
                Apply(protocol.Read(line.Line));
                break;

            case ExitInput exit when exit.Generation == generation:
                child = null;
                protocol = null;
                generation++;
                string name = LocalNames.Provider(record.Provider);
                if (TurnOpen)
                {
                    EndTurn(
                        turn == TurnPhase.Stopping ? TurnOutcome.Interrupted : TurnOutcome.Failed,
                        turn == TurnPhase.Stopping ? null : $"{name} ended before it finished (exit code {Code(exit.Code)}). Send again to restart it.");
                }
                else if (life == Life.Open && !exit.Killed && exit.Code != 0)
                {
                    AddNotice($"{name} exited (exit code {Code(exit.Code)}). The next prompt starts it again.");
                }
                break;

            case DeadlineInput deadline when deadline.Generation == generation && TurnOpen && deadline.Turn == turnNumber:
                if (!deadline.Closing && turn != TurnPhase.Stopping) return;
                KillChild();
                EndTurn(
                    TurnOutcome.Interrupted,
                    deadline.Closing
                        ? "Globe closed while the agent was working. What arrived is kept."
                        : "The agent did not stop in time, so Globe ended its process.");
                break;
        }
    }

    void Stop(bool byUser)
    {
        if (!TurnOpen) return;
        if (turn == TurnPhase.Stopping && byUser)
        {
            KillChild();
            EndTurn(TurnOutcome.Interrupted, "Stopped by ending the agent process.");
            return;
        }
        turn = TurnPhase.Stopping;
        version++;
        if (protocol is null)
        {
            EndTurn(TurnOutcome.Interrupted, null);
            return;
        }
        Apply(protocol.Interrupt());
        if (TurnOpen) ScheduleDeadline(options.StopGrace, whileClosing: false);
    }

    void BeginClose(TaskCompletionSource done)
    {
        closeWaiters.Add(done);
        if (life != Life.Open) return;
        life = Life.Closing;
        version++;
        if (TurnOpen)
        {
            if (turn != TurnPhase.Stopping) Stop(byUser: false);
            if (TurnOpen) ScheduleDeadline(options.CloseGrace, whileClosing: true);
        }
    }

    async Task FinishCloseAsync()
    {
        ProviderProcess? last;
        lock (gate)
        {
            life = Life.Closed;
            last = child;
            child = null;
            protocol = null;
            generation++;
            version++;
        }
        if (last is not null) await last.EndAsync(options.CloseGrace).ConfigureAwait(false);
        inbox.Writer.TryComplete();
    }

    void ScheduleDeadline(TimeSpan delay, bool whileClosing)
    {
        var deadline = new DeadlineInput(generation, turnNumber, whileClosing);
        _ = Task.Delay(delay).ContinueWith(_ => inbox.Writer.TryWrite(deadline), TaskScheduler.Default);
    }

    void Apply(ProviderStep step)
    {
        foreach (string line in step.Writes) child?.Write(line);
        foreach (ProviderSignal signal in step.Signals) Apply(signal);
    }

    void Apply(ProviderSignal signal)
    {
        switch (signal)
        {
            case SessionSignal session:
                if (record.ProviderSession != session.SessionId)
                {
                    record = record with { ProviderSession = session.SessionId };
                    recordDirty = true;
                }
                if (session.Model is not null) reportedModel = Json.Brief(session.Model, 120);
                version++;
                break;

            case TextDeltaSignal delta when TurnOpen:
                live.Append(LocalNames.Printable(delta.Text));
                version++;
                break;

            case TextCompletedSignal done when TurnOpen:
                string text = done.Text.Length > 0 ? LocalNames.Printable(done.Text) : live.ToString();
                live.Clear();
                if (text.Length > 0) Add(EntryKind.Reply, text, done.Aborted ? "interrupted" : null);
                version++;
                break;

            case ToolSignal tool when TurnOpen:
                FlushLive(aborted: false);
                Add(EntryKind.Tool, Json.Brief(tool.Title, 120), LocalNames.Printable(tool.Detail, 4000));
                break;

            case ApprovalSignal approval:
                Decide(approval.Request);
                break;

            case WithdrawnSignal withdrawn:
                int index = pending.FindIndex(r => r.Key == withdrawn.Key);
                if (index < 0) return;
                ApprovalRequest request = pending[index];
                pending.RemoveAt(index);
                Add(EntryKind.Approval, $"{request.Title}: withdrawn by the agent", request.Detail);
                break;

            case TurnEndedSignal ended:
                EndTurn(ended.Outcome, ended.Message);
                break;

            case ResumeFailedSignal failed:
                record = record with { ProviderSession = null };
                recordDirty = true;
                AddNotice($"{failed.Message} The next prompt starts a new session. Earlier messages stay here, but the agent won't remember them.");
                break;

            case NoticeSignal notice:
                AddNotice(Json.Brief(notice.Text, 1000));
                break;

            case FatalSignal fatal:
                AddNotice(fatal.Message);
                KillChild();
                if (TurnOpen) EndTurn(TurnOutcome.Failed, fatal.Message);
                break;
        }
    }

    /// <summary>
    /// The access policy, in one place for every provider. Only a supervised
    /// thread asks the user, and never for a path outside the project.
    /// </summary>
    void Decide(ApprovalRequest request)
    {
        string? outside = request.Paths.FirstOrDefault(path => !project.Contains(path));
        string? denial =
            turn != TurnPhase.Running ? "No turn is running."
            : request.Kind == ApprovalKind.Question ? "Globe for Windows can't show questions yet. Ask it in your reply instead."
            : outside is not null ? $"Globe keeps this thread inside {project.Root}."
            : record.Access == AccessMode.ReadOnly ? "This thread is read-only."
            : null;
        if (denial is null)
        {
            pending.Add(request);
            version++;
            return;
        }
        if (protocol is not null) Apply(protocol.Answer(request.Key, ApprovalAnswer.Denied(denial)));
        string detail = string.IsNullOrEmpty(request.Detail) ? denial : $"{request.Detail}\n{denial}";
        Add(EntryKind.Approval, $"{request.Title}: denied by Globe", detail);
    }

    void EndTurn(TurnOutcome outcome, string? message)
    {
        if (!TurnOpen) return;
        FlushLive(aborted: outcome != TurnOutcome.Completed);
        foreach (ApprovalRequest request in pending)
        {
            Add(EntryKind.Approval, $"{request.Title}: not answered before the turn ended", request.Detail);
        }
        pending.Clear();
        string text = outcome switch
        {
            TurnOutcome.Completed => "completed",
            TurnOutcome.Interrupted => "stopped",
            TurnOutcome.Failed => "failed",
            _ => throw new ArgumentOutOfRangeException(nameof(outcome))
        };
        Add(EntryKind.TurnEnd, text, message is null ? null : LocalNames.Printable(message, 2000));
        turn = TurnPhase.Idle;
        version++;
    }

    void FlushLive(bool aborted)
    {
        if (live.Length == 0) return;
        string text = live.ToString();
        live.Clear();
        Add(EntryKind.Reply, text, aborted ? "interrupted" : null);
    }

    void KillChild()
    {
        child?.Kill();
        child = null;
        protocol = null;
        generation++;
    }

    void Add(EntryKind kind, string text, string? detail)
    {
        var entry = new TranscriptEntry(++seq, DateTimeOffset.UtcNow, kind, text, detail);
        entries.Add(entry);
        unsaved.Add(entry);
        version++;
    }

    void AddNotice(string text, bool persist = true)
    {
        var entry = new TranscriptEntry(++seq, DateTimeOffset.UtcNow, EntryKind.Notice, text, null);
        entries.Add(entry);
        if (persist) unsaved.Add(entry);
        version++;
    }

    /// <summary>Writes new entries and the header. Runs on the loop, outside the lock.</summary>
    bool Persist()
    {
        TranscriptEntry[] batch;
        ThreadRecord? header = null;
        lock (gate)
        {
            batch = [.. unsaved];
            unsaved.Clear();
            if (recordDirty)
            {
                header = record;
                recordDirty = false;
            }
        }
        int written = 0;
        try
        {
            for (; written < batch.Length; written++) store.Append(record.Id, batch[written]);
            if (header is not null) store.SaveRecord(header);
            saveFailed = false;
            return true;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            lock (gate)
            {
                if (written < batch.Length) unsaved.InsertRange(0, batch[written..]);
                if (header is not null) recordDirty = true;
                if (!saveFailed) AddNotice($"Globe could not save this thread: {Json.Brief(ex.Message, 300)}", persist: false);
                saveFailed = true;
            }
            return false;
        }
    }

    static string Title(string prompt)
    {
        string first = prompt.Split('\n', 2)[0];
        string brief = Json.Brief(first, 60);
        return brief.Length == 0 ? NewThreadTitle : brief;
    }

    static string Code(int? code) => code?.ToString(System.Globalization.CultureInfo.InvariantCulture) ?? "unknown";
}
