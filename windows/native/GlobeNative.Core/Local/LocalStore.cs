using System.Globalization;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace Globe.Native.Local;

/// <summary>A saved thread's header. Its transcript is read only when it is opened.</summary>
public sealed record ThreadRecord(
    string Id,
    string ProjectRoot,
    ProviderKind Provider,
    AccessMode Access,
    string Title,
    DateTimeOffset Created,
    string? Model,
    string? ProviderSession);

public sealed record ProjectList(IReadOnlyList<LocalProject> Projects, string? Warning);

public sealed record ThreadList(IReadOnlyList<ThreadRecord> Threads, int Unreadable);

public sealed record TranscriptFile(IReadOnlyList<TranscriptEntry> Entries, int DamagedLines);

/// <summary>
/// Globe's local state under one folder. Every file is written whole to a new
/// file and then moved into place, so a crash keeps the old version. A file
/// that can't be read is set aside and never written over.
/// </summary>
public sealed class LocalStore : IDisposable
{
    const int Version = 1;
    const int MaxProjects = 32;
    const string ProjectsFile = "projects.json";
    const string ProvidersFile = "providers.json";
    const string LockFile = "engine.lock";

    static readonly JsonSerializerOptions Indented = new() { WriteIndented = true };

    readonly string threadsDirectory;
    FileStream? ownership;

    public LocalStore(string root)
    {
        if (string.IsNullOrWhiteSpace(root) || !Path.IsPathFullyQualified(root))
        {
            throw new ArgumentException("The local state folder must be a full path.", nameof(root));
        }
        // Compare the data folder and projects in the same canonical form.
        // The profile may be reached through a junction or a linked parent.
        Root = LocalProject.RealPath(root);
        threadsDirectory = Path.Combine(Root, "Threads");
    }

    public string Root { get; }

    internal bool Overlaps(LocalProject project) =>
        LocalProject.IsInside(project.Root, Root) || LocalProject.IsInside(Root, project.Root);

    public static string DefaultRoot() => Path.Combine(ProfileStore.DefaultRootDirectory(), "Local");

    /// <summary>
    /// Takes this state folder for one Globe window. A second window would write
    /// the same threads, so it gets an explanation instead.
    /// </summary>
    public bool TryAcquire(out string error)
    {
        if (ownership is not null)
        {
            error = string.Empty;
            return true;
        }
        try
        {
            Directory.CreateDirectory(Root);
            ownership = new FileStream(Path.Combine(Root, LockFile), FileMode.OpenOrCreate, FileAccess.ReadWrite, FileShare.None);
            error = string.Empty;
            return true;
        }
        catch (IOException)
        {
            error = "Another Globe window is already using local projects. Use that window, or close it first.";
            return false;
        }
        catch (UnauthorizedAccessException)
        {
            error = $"Globe cannot write its local state in {Root}.";
            return false;
        }
    }

    public void Dispose()
    {
        ownership?.Dispose();
        ownership = null;
    }

    public ProjectList ReadProjects() => ReadProjects(forUpdate: false);

    ProjectList ReadProjects(bool forUpdate)
    {
        JsonNode? doc = ReadDocument(ProjectsFile, out string? warning, forUpdate);
        var projects = new List<LocalProject>();
        foreach (JsonNode item in Json.Items(Json.Get(doc, "projects")))
        {
            if (LocalProject.TryOpen(Json.Str(item), out LocalProject? project, out _) && project is not null
                && !Overlaps(project) && !projects.Contains(project))
            {
                projects.Add(project);
                if (projects.Count >= MaxProjects) break;
            }
        }
        return new ProjectList(projects, warning);
    }

    public void RememberProject(LocalProject project)
    {
        ProjectList current = ReadProjects(forUpdate: true);
        var updated = new List<LocalProject> { project };
        updated.AddRange(current.Projects.Where(p => !p.Equals(project)).Take(MaxProjects - 1));
        WriteProjects(updated);
    }

    /// <summary>Removes a project from the list. Its threads stay on disk.</summary>
    public void ForgetProject(LocalProject project)
    {
        ProjectList current = ReadProjects(forUpdate: true);
        WriteProjects(current.Projects.Where(p => !p.Equals(project)).ToList());
    }

    void WriteProjects(IReadOnlyList<LocalProject> projects)
    {
        var list = new JsonArray();
        foreach (LocalProject project in projects) list.Add(project.Root);
        WriteAtomically(Path.Combine(Root, ProjectsFile), new JsonObject { ["version"] = Version, ["projects"] = list }.ToJsonString(Indented));
    }

    /// <summary>The executable the user chose for a provider, if any.</summary>
    public string? ReadProviderPath(ProviderKind kind) =>
        Json.Str(ReadDocument(ProvidersFile, out _), ProviderKey(kind));

    public void WriteProviderPath(ProviderKind kind, string? path)
    {
        var doc = ReadDocument(ProvidersFile, out _, forUpdate: true) as JsonObject ?? new JsonObject();
        var updated = new JsonObject { ["version"] = Version };
        foreach (ProviderKind other in Enum.GetValues<ProviderKind>())
        {
            string? value = other == kind ? path : Json.Str(doc, ProviderKey(other));
            if (!string.IsNullOrWhiteSpace(value)) updated[ProviderKey(other)] = value;
        }
        WriteAtomically(Path.Combine(Root, ProvidersFile), updated.ToJsonString(Indented));
    }

    public ThreadList ListThreads(LocalProject project)
    {
        var threads = new List<ThreadRecord>();
        int unreadable = 0;
        if (!Directory.Exists(threadsDirectory)) return new ThreadList(threads, 0);
        foreach (string dir in Directory.EnumerateDirectories(threadsDirectory))
        {
            string id = Path.GetFileName(dir);
            if (!LocalNames.IsValidThreadId(id)) continue;
            ThreadRecord? record = ReadRecord(id);
            if (record is null)
            {
                unreadable++;
                continue;
            }
            if (LocalProject.SamePath(record.ProjectRoot, project.Root)) threads.Add(record);
        }
        threads.Sort((a, b) => b.Created.CompareTo(a.Created));
        return new ThreadList(threads, unreadable);
    }

    public ThreadRecord? ReadRecord(string id)
    {
        if (!LocalNames.IsValidThreadId(id)) return null;
        string path = Path.Combine(threadsDirectory, id, "thread.json");
        JsonNode? doc;
        try
        {
            doc = Json.Parse(File.ReadAllText(path, Encoding.UTF8));
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            return null;
        }
        string? provider = Json.Str(doc, "provider");
        string? access = Json.Str(doc, "access");
        string? root = Json.Str(doc, "projectRoot");
        string? model = Json.Str(doc, "model");
        string? session = Json.Str(doc, "providerSession");
        if (Json.Str(doc, "id") != id || root is null || !Path.IsPathFullyQualified(root)
            || !DateTimeOffset.TryParse(Json.Str(doc, "created"), CultureInfo.InvariantCulture, DateTimeStyles.None, out DateTimeOffset created)
            || (model is not null && !LocalNames.IsValidModel(model))
            || (session is not null && !LocalNames.IsValidSessionId(session)))
        {
            return null;
        }
        ProviderKind? kind = provider switch { "claude" => ProviderKind.Claude, "codex" => ProviderKind.Codex, _ => null };
        AccessMode? mode = access switch { "read-only" => AccessMode.ReadOnly, "supervised" => AccessMode.Supervised, _ => null };
        if (kind is null || mode is null) return null;
        string title = Json.Brief(Json.Str(doc, "title") ?? "Thread", 120);
        return new ThreadRecord(id, root, kind.Value, mode.Value, title, created, model, session);
    }

    public void SaveRecord(ThreadRecord record)
    {
        if (!LocalNames.IsValidThreadId(record.Id)) throw new ArgumentException("Invalid thread id.", nameof(record));
        string dir = Path.Combine(threadsDirectory, record.Id);
        Directory.CreateDirectory(dir);
        var doc = new JsonObject
        {
            ["version"] = Version,
            ["id"] = record.Id,
            ["projectRoot"] = record.ProjectRoot,
            ["provider"] = ProviderKey(record.Provider),
            ["access"] = record.Access == AccessMode.ReadOnly ? "read-only" : "supervised",
            ["title"] = record.Title,
            ["created"] = record.Created.ToString("O", CultureInfo.InvariantCulture),
            ["model"] = record.Model,
            ["providerSession"] = record.ProviderSession
        };
        WriteAtomically(Path.Combine(dir, "thread.json"), doc.ToJsonString(Indented));
    }

    public TranscriptFile ReadTranscript(string id)
    {
        var entries = new List<TranscriptEntry>();
        int damaged = 0;
        string path = TranscriptPath(id);
        if (!File.Exists(path)) return new TranscriptFile(entries, 0);
        foreach (string line in File.ReadLines(path, Encoding.UTF8))
        {
            if (line.Length == 0) continue;
            TranscriptEntry? entry = ParseEntry(line);
            if (entry is null) damaged++;
            else entries.Add(entry);
        }
        return new TranscriptFile(entries, damaged);
    }

    /// <summary>Appends one entry and flushes it to disk before returning.</summary>
    public void Append(string id, TranscriptEntry entry)
    {
        string path = TranscriptPath(id);
        Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        using var stream = new FileStream(path, FileMode.OpenOrCreate, FileAccess.ReadWrite, FileShare.Read);
        // A crash can leave half a line. Start a fresh one so that damage stays in one line.
        bool needsBreak = false;
        if (stream.Length > 0)
        {
            stream.Seek(-1, SeekOrigin.End);
            needsBreak = stream.ReadByte() != '\n';
        }
        stream.Seek(0, SeekOrigin.End);
        string text = (needsBreak ? "\n" : string.Empty) + FormatEntry(entry) + "\n";
        byte[] bytes = Encoding.UTF8.GetBytes(text);
        long start = stream.Position;
        try
        {
            stream.Write(bytes, 0, bytes.Length);
            stream.Flush(flushToDisk: true);
        }
        catch (IOException)
        {
            // A retry must not append an entry whose flush failed a second time.
            stream.SetLength(start);
            throw;
        }
    }

    public static string FormatEntry(TranscriptEntry entry)
    {
        var line = new JsonObject
        {
            ["seq"] = entry.Seq,
            ["at"] = entry.At.ToString("O", CultureInfo.InvariantCulture),
            ["kind"] = EntryKey(entry.Kind),
            ["text"] = entry.Text
        };
        if (entry.Detail is not null) line["detail"] = entry.Detail;
        return line.ToJsonString();
    }

    public static TranscriptEntry? ParseEntry(string line)
    {
        JsonNode? node = Json.Parse(line);
        if (node is null || Json.Get(node, "seq") is not JsonValue seqValue || !seqValue.TryGetValue(out long seq)) return null;
        EntryKind? kind = Json.Str(node, "kind") switch
        {
            "prompt" => EntryKind.Prompt,
            "reply" => EntryKind.Reply,
            "tool" => EntryKind.Tool,
            "approval" => EntryKind.Approval,
            "notice" => EntryKind.Notice,
            "turn" => EntryKind.TurnEnd,
            _ => null
        };
        string? text = Json.Str(node, "text");
        if (kind is null || text is null
            || !DateTimeOffset.TryParse(Json.Str(node, "at"), CultureInfo.InvariantCulture, DateTimeStyles.None, out DateTimeOffset at))
        {
            return null;
        }
        return new TranscriptEntry(seq, at, kind.Value, text, Json.Str(node, "detail"));
    }

    static string EntryKey(EntryKind kind) => kind switch
    {
        EntryKind.Prompt => "prompt",
        EntryKind.Reply => "reply",
        EntryKind.Tool => "tool",
        EntryKind.Approval => "approval",
        EntryKind.Notice => "notice",
        EntryKind.TurnEnd => "turn",
        _ => throw new ArgumentOutOfRangeException(nameof(kind))
    };

    static string ProviderKey(ProviderKind kind) => kind switch
    {
        ProviderKind.Claude => "claude",
        ProviderKind.Codex => "codex",
        _ => throw new ArgumentOutOfRangeException(nameof(kind))
    };

    string TranscriptPath(string id)
    {
        if (!LocalNames.IsValidThreadId(id)) throw new ArgumentException("Invalid thread id.", nameof(id));
        return Path.Combine(threadsDirectory, id, "transcript.jsonl");
    }

    JsonNode? ReadDocument(string name, out string? warning, bool forUpdate = false)
    {
        warning = null;
        string path = Path.Combine(Root, name);
        try
        {
            JsonNode? doc = Json.Parse(File.ReadAllText(path, Encoding.UTF8));
            if (doc is JsonObject) return doc;
        }
        catch (Exception ex) when (ex is FileNotFoundException or DirectoryNotFoundException)
        {
            return null;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            if (forUpdate) throw;
            warning = $"Globe could not read {name}.";
            return null;
        }
        // Keep the damaged copy for the user, and start from an empty list.
        try
        {
            File.Move(path, Path.Combine(Root, $"{Path.GetFileNameWithoutExtension(name)}.unreadable-{DateTimeOffset.UtcNow.ToUnixTimeMilliseconds()}.json"));
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            if (forUpdate) throw;
            warning = $"Globe could not set aside the damaged {name}.";
            return null;
        }
        warning = $"Globe could not read {name} and set it aside.";
        return null;
    }

    static void WriteAtomically(string path, string contents)
    {
        string dir = Path.GetDirectoryName(path)!;
        Directory.CreateDirectory(dir);
        string temporary = Path.Combine(dir, $".{Path.GetFileName(path)}.{Guid.NewGuid():N}.tmp");
        try
        {
            using (var stream = new FileStream(temporary, FileMode.CreateNew, FileAccess.Write, FileShare.None, 4096, FileOptions.WriteThrough))
            {
                byte[] bytes = Encoding.UTF8.GetBytes(contents);
                stream.Write(bytes, 0, bytes.Length);
                stream.Flush(flushToDisk: true);
            }
            File.Move(temporary, path, overwrite: true);
        }
        finally
        {
            if (File.Exists(temporary))
            {
                try
                {
                    File.Delete(temporary);
                }
                catch (IOException)
                {
                }
            }
        }
    }
}
