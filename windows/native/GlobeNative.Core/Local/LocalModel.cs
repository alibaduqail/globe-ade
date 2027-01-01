using System.Text.RegularExpressions;

namespace Globe.Native.Local;

/// <summary>The installed coding agent CLI that a local thread drives.</summary>
public enum ProviderKind
{
    Claude,
    Codex
}

/// <summary>
/// What a local thread's agent may do. Read-only denies every request to act.
/// Supervised shows each request and waits for the user's answer.
/// </summary>
public enum AccessMode
{
    ReadOnly,
    Supervised
}

public enum TurnOutcome
{
    Completed,
    Interrupted,
    Failed
}

public enum ApprovalKind
{
    Command,
    FileChange,
    Tool,
    Question
}

public enum EntryKind
{
    Prompt,
    Reply,
    Tool,
    Approval,
    Notice,
    TurnEnd
}

public enum ThreadStatus
{
    Idle,
    Working,
    WaitingForApproval,
    Stopping,
    Closed
}

/// <summary>One request from the agent to act, exactly as shown to the user.</summary>
public sealed record ApprovalRequest(
    string Key,
    ApprovalKind Kind,
    string Title,
    string Detail,
    IReadOnlyList<string> Paths);

public readonly record struct ApprovalAnswer(bool Allow, string Message)
{
    public static ApprovalAnswer Allowed() => new(true, string.Empty);
    public static ApprovalAnswer Denied(string message) => new(false, message);
}

/// <summary>One saved line of a thread's transcript. Field names on disk never change.</summary>
public sealed record TranscriptEntry(long Seq, DateTimeOffset At, EntryKind Kind, string Text, string? Detail);

/// <summary>A fact read from a provider process, in the order the process sent it.</summary>
public abstract record ProviderSignal;

public sealed record SessionSignal(string SessionId, string? Model) : ProviderSignal;

public sealed record TextDeltaSignal(string Text) : ProviderSignal;

public sealed record TextCompletedSignal(string Text, bool Aborted) : ProviderSignal;

public sealed record ToolSignal(string Title, string Detail) : ProviderSignal;

public sealed record ApprovalSignal(ApprovalRequest Request) : ProviderSignal;

public sealed record WithdrawnSignal(string Key) : ProviderSignal;

public sealed record TurnEndedSignal(TurnOutcome Outcome, string? Message) : ProviderSignal;

public sealed record ResumeFailedSignal(string Message) : ProviderSignal;

public sealed record NoticeSignal(string Text) : ProviderSignal;

/// <summary>The process broke its protocol. The thread ends the process.</summary>
public sealed record FatalSignal(string Message) : ProviderSignal;

/// <summary>Lines to write to the process and facts to apply, produced by one protocol step.</summary>
public sealed record ProviderStep(IReadOnlyList<string> Writes, IReadOnlyList<ProviderSignal> Signals)
{
    public static ProviderStep Empty { get; } = new([], []);

    public static ProviderStep Write(params string[] lines) => new(lines, []);

    public static ProviderStep Signal(params ProviderSignal[] signals) => new([], signals);
}

/// <summary>
/// A provider's wire protocol as a pure state machine. It never touches a process,
/// so every exchange can be tested line by line.
/// </summary>
public interface IProviderProtocol
{
    ProviderStep Start();

    ProviderStep Prompt(string text);

    ProviderStep Interrupt();

    ProviderStep Answer(string key, ApprovalAnswer answer);

    ProviderStep Read(string line);
}

public static partial class LocalNames
{
    public static string Provider(ProviderKind kind) => kind switch
    {
        ProviderKind.Claude => "Claude Code",
        ProviderKind.Codex => "Codex",
        _ => throw new ArgumentOutOfRangeException(nameof(kind))
    };

    public static string Access(AccessMode mode) => mode switch
    {
        AccessMode.ReadOnly => "Read-only",
        AccessMode.Supervised => "Supervised",
        _ => throw new ArgumentOutOfRangeException(nameof(mode))
    };

    public static string Status(ThreadStatus status) => status switch
    {
        ThreadStatus.Idle => "Ready",
        ThreadStatus.Working => "Working",
        ThreadStatus.WaitingForApproval => "Needs your answer",
        ThreadStatus.Stopping => "Stopping",
        ThreadStatus.Closed => "Closed",
        _ => throw new ArgumentOutOfRangeException(nameof(status))
    };

    /// <summary>A model name as the CLI's <c>--model</c> or Codex's <c>model</c> takes it.</summary>
    public static bool IsValidModel(string? model) =>
        model is not null && ModelPattern().IsMatch(model);

    /// <summary>A provider's session or thread id, as saved and passed back on resume.</summary>
    public static bool IsValidSessionId(string? id) =>
        id is not null && SessionPattern().IsMatch(id);

    public static bool IsValidThreadId(string? id) =>
        id is not null && ThreadIdPattern().IsMatch(id);

    /// <summary>Text from an agent or a repository, made safe for a plain text view.</summary>
    public static string Printable(string? text, int limit = 200_000)
    {
        if (string.IsNullOrEmpty(text)) return string.Empty;
        var builder = new System.Text.StringBuilder(Math.Min(text.Length, limit));
        foreach (char c in text)
        {
            if (builder.Length >= limit) break;
            if (c == '\n' || c == '\t' || !char.IsControl(c))
            {
                builder.Append(c);
            }
        }
        if (builder.Length > 0 && char.IsHighSurrogate(builder[^1])) builder.Length--;
        return builder.ToString();
    }

    [GeneratedRegex("^[A-Za-z0-9][A-Za-z0-9._:/\\[\\]-]{0,127}$", RegexOptions.CultureInvariant)]
    private static partial Regex ModelPattern();

    [GeneratedRegex("^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$", RegexOptions.CultureInvariant)]
    private static partial Regex SessionPattern();

    [GeneratedRegex("^[0-9a-f]{32}$", RegexOptions.CultureInvariant)]
    private static partial Regex ThreadIdPattern();
}
