namespace Globe.Native.Local;

/// <summary>How long an agent gets to stop or to close, and how providers are found.</summary>
public sealed record LocalEngineOptions(
    TimeSpan StopGrace,
    TimeSpan CloseGrace,
    string ClientVersion,
    Func<ProviderKind, ProviderCommand?>? CommandOverride = null)
{
    public static LocalEngineOptions For(string clientVersion) =>
        new(TimeSpan.FromSeconds(8), TimeSpan.FromSeconds(4), clientVersion);
}

/// <summary>
/// The Windows local engine: projects the user chose, their saved threads, and
/// the threads open now. Call it from one thread, the UI thread in the app.
/// </summary>
public sealed class LocalEngine : IAsyncDisposable
{
    readonly Dictionary<string, LocalThread> open = new(StringComparer.Ordinal);
    readonly List<Task> closing = [];

    public LocalEngine(LocalStore store, LocalEngineOptions options)
    {
        Store = store;
        Options = options;
    }

    public LocalStore Store { get; }

    public LocalEngineOptions Options { get; }

    public IReadOnlyCollection<LocalThread> OpenThreads => open.Values;

    /// <summary>Validates a folder as a project and remembers it.</summary>
    public bool TryAddProject(string? raw, out LocalProject? project, out string error)
    {
        if (!LocalProject.TryOpen(raw, out project, out error) || project is null) return false;
        if (Store.Overlaps(project))
        {
            error = "Choose a folder that doesn't contain Globe's own data.";
            project = null;
            return false;
        }
        Store.RememberProject(project);
        return true;
    }

    public ProviderResolution Resolve(ProviderKind kind, LocalProject? project)
    {
        if (Options.CommandOverride is { } pick)
        {
            ProviderCommand? command = pick(kind);
            return command is null
                ? new ProviderResolution(null, $"{LocalNames.Provider(kind)} was not found.")
                : new ProviderResolution(command, $"{LocalNames.Provider(kind)}: {command.Description}");
        }
        return ProviderLocator.Resolve(
            kind,
            Store.ReadProviderPath(kind),
            Environment.GetEnvironmentVariable("PATH"),
            Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
            project?.Root);
    }

    public ThreadRecord CreateThread(LocalProject project, ProviderKind provider, AccessMode access, string? model)
    {
        string? chosen = string.IsNullOrWhiteSpace(model) ? null : model.Trim();
        if (chosen is not null && !LocalNames.IsValidModel(chosen))
        {
            throw new ArgumentException("Use a model name with only letters, digits and . _ - : / [ ].", nameof(model));
        }
        var record = new ThreadRecord(
            Guid.NewGuid().ToString("N"),
            project.Root,
            provider,
            access,
            LocalThread.NewThreadTitle,
            DateTimeOffset.UtcNow,
            chosen,
            null);
        Store.SaveRecord(record);
        return record;
    }

    /// <summary>Opens a saved thread. Reading its transcript happens here, not in a list.</summary>
    public LocalThread Open(ThreadRecord record, LocalProject project)
    {
        if (Store.Overlaps(project) || !LocalProject.SamePath(record.ProjectRoot, project.Root))
        {
            throw new InvalidOperationException("That thread belongs to another project.");
        }
        if (open.TryGetValue(record.Id, out LocalThread? existing))
        {
            if (!existing.Project.Equals(project)) throw new InvalidOperationException("That thread is open in another project.");
            return existing;
        }
        var thread = new LocalThread(record, project, Store, Options, Resolve);
        open[record.Id] = thread;
        return thread;
    }

    /// <summary>Ends every thread's agent and keeps what it wrote. Safe to call twice.</summary>
    public Task ShutdownAsync()
    {
        closing.RemoveAll(task => task.IsCompletedSuccessfully);
        closing.AddRange(open.Values.Select(thread => thread.CloseAsync()));
        open.Clear();
        return Task.WhenAll(closing);
    }

    /// <summary>Ends the agents of one project's threads, keeping what they wrote.</summary>
    public Task CloseProjectAsync(LocalProject project)
    {
        LocalThread[] threads = [.. open.Values.Where(thread => thread.Project.Equals(project))];
        foreach (LocalThread thread in threads) open.Remove(thread.Id);
        // A window may close while this project is still flushing its replies.
        // Retain the entire operation until a later close observes it complete.
        closing.RemoveAll(task => task.IsCompletedSuccessfully);
        Task drain = Task.WhenAll(threads.Select(thread => thread.CloseAsync()));
        closing.Add(drain);
        return drain;
    }

    /// <summary>True while any open thread has a turn running.</summary>
    public bool IsBusy => open.Values.Any(thread => thread.View.Status is not (ThreadStatus.Idle or ThreadStatus.Closed));

    public async ValueTask DisposeAsync()
    {
        await ShutdownAsync().ConfigureAwait(false);
        Store.Dispose();
    }
}
