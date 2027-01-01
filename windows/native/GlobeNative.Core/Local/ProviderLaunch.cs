namespace Globe.Native.Local;

/// <summary>
/// A program that runs a provider CLI with no shell in between: a native
/// executable, or Node.js with the CLI's own script as its first argument.
/// </summary>
public sealed record ProviderCommand(string FileName, IReadOnlyList<string> PrefixArguments, string Description);

public sealed record ProviderResolution(ProviderCommand? Command, string Message)
{
    public bool Found => Command is not null;
}

/// <summary>
/// Finds an installed provider CLI. It never downloads or installs anything,
/// and it never runs a <c>.cmd</c>, <c>.bat</c> or <c>.ps1</c> launcher, because
/// Windows would hand those to <c>cmd.exe</c> or PowerShell to interpret.
/// </summary>
public static class ProviderLocator
{
    static readonly string[] ScriptExtensions = [".cmd", ".bat", ".ps1", ".com", ".vbs", ".js"];

    const string WinGetClaude = "Anthropic.ClaudeCode_Microsoft.Winget.Source_8wekyb3d8bbwe";
    const string CodexTriple = "x86_64-pc-windows-msvc";

    public static string ExecutableName(ProviderKind kind) => kind switch
    {
        ProviderKind.Claude => "claude",
        ProviderKind.Codex => "codex",
        _ => throw new ArgumentOutOfRangeException(nameof(kind))
    };

    public static string InstallHint(ProviderKind kind) => kind switch
    {
        ProviderKind.Claude =>
            "Install Claude Code for Windows and sign in by running claude once in a terminal. " +
            "Then choose Locate to point Globe at claude.exe if it isn't on PATH.",
        ProviderKind.Codex =>
            "Install the Codex CLI for Windows and sign in by running codex once in a terminal. " +
            "Then choose Locate to point Globe at codex.exe if it isn't on PATH.",
        _ => throw new ArgumentOutOfRangeException(nameof(kind))
    };

    /// <summary>Checks a path the user picked. Only an existing absolute executable is accepted.</summary>
    public static bool TryExplicit(string? raw, out ProviderCommand? command, out string error)
    {
        command = null;
        string path = (raw ?? string.Empty).Trim().Trim('"');
        if (path.Length == 0 || !Path.IsPathFullyQualified(path) || path.Any(char.IsControl))
        {
            error = "Choose the full path of the provider's executable.";
            return false;
        }
        string extension = Path.GetExtension(path).ToLowerInvariant();
        if (ScriptExtensions.Contains(extension))
        {
            error = $"Globe does not run {extension} launchers, because Windows passes them to a shell. Choose the .exe it starts instead.";
            return false;
        }
        if (OperatingSystem.IsWindows() && extension != ".exe")
        {
            error = "Choose an .exe file.";
            return false;
        }
        if (LocalFile(path, null) is not { } executable)
        {
            error = "Choose an existing executable on a local drive.";
            return false;
        }
        command = new ProviderCommand(executable, [], executable);
        error = string.Empty;
        return true;
    }

    /// <summary>
    /// Resolves a provider: the user's chosen path first, then PATH. Relative PATH
    /// entries, and any entry inside <paramref name="excludedRoot"/>, are skipped, so
    /// a project can't put its own program in the agent's place.
    /// </summary>
    public static ProviderResolution Resolve(
        ProviderKind kind,
        string? configuredPath,
        string? pathVariable,
        string? userProfile,
        string? excludedRoot = null)
    {
        string name = LocalNames.Provider(kind);
        if (!string.IsNullOrWhiteSpace(configuredPath))
        {
            if (!TryExplicit(configuredPath, out ProviderCommand? chosen, out string error) || chosen is null)
                return new ProviderResolution(null, $"{name}: the chosen program can't be used. {error}");
            if (excludedRoot is not null && LocalProject.IsInside(excludedRoot, chosen.FileName))
                return new ProviderResolution(null, $"Choose a {name} executable outside this project.");
            return new ProviderResolution(chosen, $"{name}: {chosen.Description}");
        }

        string exe = ExecutableName(kind) + (OperatingSystem.IsWindows() ? ".exe" : string.Empty);
        var directories = SearchDirectories(pathVariable, excludedRoot);

        foreach (string dir in directories)
        {
            string candidate = Path.Combine(dir, exe);
            if (LocalFile(candidate, excludedRoot) is { } file)
            {
                return Found(name, file, []);
            }
        }

        // npm, pnpm and WinGet put a .cmd launcher on PATH. Its package sits beside it.
        foreach (string dir in directories)
        {
            if (!File.Exists(Path.Combine(dir, ExecutableName(kind) + ".cmd"))) continue;
            foreach (string[] parts in NativeEntries(kind))
            {
                string candidate = Path.GetFullPath(Path.Combine(parts.Prepend(dir).ToArray()));
                if (LocalFile(candidate, excludedRoot) is { } file)
                {
                    return Found(name, file, []);
                }
            }
            string? script = ScriptEntry(kind, dir, excludedRoot);
            string? node = FindNode(directories, excludedRoot);
            if (script is not null && node is not null)
            {
                return Found(name, node, [script]);
            }
        }

        if (kind == ProviderKind.Claude && !string.IsNullOrWhiteSpace(userProfile) && Path.IsPathFullyQualified(userProfile))
        {
            string native = Path.Combine(userProfile, ".local", "bin", exe);
            if (LocalFile(native, excludedRoot) is { } file)
            {
                return Found(name, file, []);
            }
        }

        return new ProviderResolution(null, $"{name} was not found. {InstallHint(kind)}");
    }

    // An entry outside the project can contain a junction into it, and a
    // package lookup may cross into a sibling directory. Check the final file.
    static string? LocalFile(string candidate, string? excludedRoot, bool script = false)
    {
        if (Remote(candidate) || !File.Exists(candidate)) return null;
        try
        {
            string path = LocalProject.RealPath(candidate);
            if (Remote(path) || (excludedRoot is not null && LocalProject.IsInside(excludedRoot, path))) return null;
            string extension = Path.GetExtension(path).ToLowerInvariant();
            if (script) return extension == ".js" ? path : null;
            if (OperatingSystem.IsWindows() && extension != ".exe") return null;
            return ScriptExtensions.Contains(extension) ? null : path;
        }
        catch (Exception ex) when (ex is ArgumentException or NotSupportedException or IOException or UnauthorizedAccessException)
        {
            return null;
        }
    }

    static bool Remote(string path) =>
        path.StartsWith(@"\\", StringComparison.Ordinal) || path.StartsWith("//", StringComparison.Ordinal);

    static ProviderResolution Found(string name, string file, IReadOnlyList<string> prefix)
    {
        string description = prefix.Count == 0 ? file : $"{file} {prefix[0]}";
        return new ProviderResolution(new ProviderCommand(file, prefix, description), $"{name}: {description}");
    }

    static List<string> SearchDirectories(string? pathVariable, string? excludedRoot)
    {
        var result = new List<string>();
        if (string.IsNullOrEmpty(pathVariable)) return result;
        foreach (string raw in pathVariable.Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries))
        {
            string entry = raw.Trim('"');
            if (entry.Length == 0 || !Path.IsPathFullyQualified(entry) || Remote(entry))
            {
                continue;
            }
            string full;
            try
            {
                full = LocalProject.RealPath(entry);
            }
            catch (Exception ex) when (ex is ArgumentException or NotSupportedException or IOException or UnauthorizedAccessException)
            {
                continue;
            }
            if (Remote(full) || (excludedRoot is not null && LocalProject.IsInside(excludedRoot, full))) continue;
            if (!result.Exists(seen => LocalProject.SamePath(seen, full)))
            {
                result.Add(full);
            }
        }
        return result;
    }

    static IEnumerable<string[]> NativeEntries(ProviderKind kind)
    {
        if (kind == ProviderKind.Claude)
        {
            yield return new[] { "node_modules", "@anthropic-ai", "claude-code", "bin", "claude.exe" };
            yield return new[] { "..", "Packages", WinGetClaude, "claude.exe" };
        }
        else
        {
            yield return new[] { "node_modules", "@openai", "codex", "node_modules", "@openai", "codex-win32-x64", "vendor", CodexTriple, "codex", "codex.exe" };
            yield return new[] { "node_modules", "@openai", "codex-win32-x64", "vendor", CodexTriple, "codex", "codex.exe" };
            yield return new[] { "node_modules", "@openai", "codex", "vendor", CodexTriple, "codex", "codex.exe" };
        }
    }

    static string? ScriptEntry(ProviderKind kind, string dir, string? excludedRoot)
    {
        string[] parts = kind == ProviderKind.Claude
            ? new[] { "node_modules", "@anthropic-ai", "claude-code", "cli.js" }
            : new[] { "node_modules", "@openai", "codex", "bin", "codex.js" };
        string candidate = Path.Combine(parts.Prepend(dir).ToArray());
        return LocalFile(candidate, excludedRoot, script: true);
    }

    static string? FindNode(IEnumerable<string> directories, string? excludedRoot)
    {
        string node = OperatingSystem.IsWindows() ? "node.exe" : "node";
        foreach (string dir in directories)
        {
            string candidate = Path.Combine(dir, node);
            if (LocalFile(candidate, excludedRoot) is { } file) return file;
        }
        return null;
    }
}

/// <summary>The fixed command line and environment each provider starts with.</summary>
public static class ProviderLaunch
{
    /// <summary>Write tools the CLI must not offer at all in a read-only thread.</summary>
    public const string ReadOnlyDisallowedTools = "--disallowedTools=Write,Edit,MultiEdit,NotebookEdit";

    /// <summary>
    /// Arguments after the program. Nothing the user typed and nothing from the
    /// project appears here except a validated model and saved session id.
    /// </summary>
    public static IReadOnlyList<string> Arguments(ProviderKind kind, AccessMode mode, string? model, string? resumeSession)
    {
        if (model is not null && !LocalNames.IsValidModel(model))
        {
            throw new ArgumentException("That model name is not valid.", nameof(model));
        }
        if (resumeSession is not null && !LocalNames.IsValidSessionId(resumeSession))
        {
            throw new ArgumentException("The saved session id is not valid.", nameof(resumeSession));
        }

        if (kind == ProviderKind.Codex)
        {
            // Codex takes the model, folder and permissions over the protocol.
            return ["app-server", "--listen", "stdio://"];
        }

        // Only the user's own settings count. A project's .claude/settings.json can
        // name commands (hooks, an API key helper) that the CLI would run unasked.
        var args = new List<string>
        {
            "--print",
            "--setting-sources", "user",
            "--settings", "{\"useAutoModeDuringPlan\":false}",
            "--strict-mcp-config",
            "--input-format", "stream-json",
            "--output-format", "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--permission-prompt-tool", "stdio",
            "--permission-mode", "manual"
        };
        if (mode == AccessMode.ReadOnly)
        {
            args.Add(ReadOnlyDisallowedTools);
        }
        if (model is not null)
        {
            args.Add("--model");
            args.Add(model);
        }
        if (resumeSession is not null)
        {
            args.Add("--resume");
            args.Add(resumeSession);
        }
        return args;
    }

    /// <summary>Variables removed so a child never takes the identity of a parent agent.</summary>
    public static IReadOnlyList<string> RemovedVariables { get; } =
    [
        "CLAUDECODE",
        "CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD",
        "CLAUDE_AGENT_SDK_VERSION",
        "CLAUDE_CODE_CHILD_NOTES_DIR",
        "CLAUDE_CODE_CHILD_SESSION",
        "CLAUDE_CODE_ENTRYPOINT",
        "CLAUDE_CODE_EXECPATH",
        "CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS",
        "CLAUDE_CODE_MESSAGING_SOCKET",
        "CLAUDE_CODE_MESSAGING_TOKEN",
        "CLAUDE_CODE_SESSION_ATTENDED",
        "CLAUDE_CODE_SESSION_ID",
        "CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS",
        "CLAUDE_CODE_TASK_LIST_ID",
        "CLAUDE_EFFORT",
        "CLAUDE_PID",
        "CODEX_THREAD_ID",
        "CODEX_SESSION_ID"
    ];

    /// <summary>
    /// Variables set for the child. Claude Code's memory writes files outside the
    /// project without asking, so local threads turn it off.
    /// </summary>
    public static IReadOnlyDictionary<string, string> AddedVariables(ProviderKind kind) => kind switch
    {
        ProviderKind.Claude => new Dictionary<string, string> { ["CLAUDE_CODE_DISABLE_AUTO_MEMORY"] = "1" },
        ProviderKind.Codex => new Dictionary<string, string>(),
        _ => throw new ArgumentOutOfRangeException(nameof(kind))
    };
}
