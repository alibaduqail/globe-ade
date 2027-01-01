namespace Globe.Native.Local;

/// <summary>
/// A local folder that the user chose for agent threads. The path is absolute,
/// local and resolved through links, so a later check can tell if it moved.
/// </summary>
public sealed class LocalProject : IEquatable<LocalProject>
{
    const int MaxPathLength = 1024;

    LocalProject(string root)
    {
        Root = root;
        Name = Path.GetFileName(root);
        if (string.IsNullOrEmpty(Name)) Name = root;
    }

    /// <summary>The resolved folder. Agents start here and nowhere else.</summary>
    public string Root { get; }

    public string Name { get; }

    public static StringComparison PathComparison { get; } =
        OperatingSystem.IsWindows() ? StringComparison.OrdinalIgnoreCase : StringComparison.Ordinal;

    public static bool TryOpen(string? raw, out LocalProject? project, out string error)
    {
        project = null;
        string input = (raw ?? string.Empty).Trim();
        if (input.Length >= 2 && input[0] == '"' && input[^1] == '"')
        {
            input = input[1..^1];
        }
        if (input.Length == 0)
        {
            error = "Choose a project folder.";
            return false;
        }
        if (input.Length > MaxPathLength || input.Any(char.IsControl))
        {
            error = "That folder path is not valid.";
            return false;
        }
        if (input.StartsWith(@"\\", StringComparison.Ordinal) || input.StartsWith("//", StringComparison.Ordinal))
        {
            error = "Choose a folder on a local drive. Network shares and device paths are not supported.";
            return false;
        }
        if (!Path.IsPathFullyQualified(input))
        {
            error = "Choose a full folder path, such as C:\\Projects\\app.";
            return false;
        }

        string real;
        try
        {
            if (!Directory.Exists(input))
            {
                error = "That folder does not exist.";
                return false;
            }
            real = RealPath(input);
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException or NotSupportedException)
        {
            error = "Globe cannot read that folder.";
            return false;
        }

        if (real.StartsWith(@"\\", StringComparison.Ordinal))
        {
            error = "That folder leads to a network share. Choose a folder on a local drive.";
            return false;
        }
        if (IsFileSystemRoot(real))
        {
            error = "Choose a project folder, not a whole drive.";
            return false;
        }

        project = new LocalProject(real);
        error = string.Empty;
        return true;
    }

    /// <summary>
    /// Confirms the folder still exists and still resolves to the same place.
    /// Only a fresh check can start an agent.
    /// </summary>
    public CheckedFolder Check()
    {
        string real;
        try
        {
            if (!Directory.Exists(Root))
            {
                throw new InvalidOperationException($"The project folder {Root} no longer exists.");
            }
            real = RealPath(Root);
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            throw new InvalidOperationException($"Globe cannot read the project folder {Root}.", ex);
        }
        if (!string.Equals(real, Root, PathComparison))
        {
            throw new InvalidOperationException(
                $"The project folder {Root} now leads to {real}. Open that folder as its own project to continue.");
        }
        return new CheckedFolder(Root);
    }

    /// <summary>True when <paramref name="path"/>, taken relative to the project, stays inside it.</summary>
    public bool Contains(string? path)
    {
        if (string.IsNullOrWhiteSpace(path)) return false;
        string full;
        try
        {
            string candidate = path.Trim();
            if (candidate.StartsWith("~", StringComparison.Ordinal)) return false;
            full = RealPath(Path.GetFullPath(candidate, Root));
        }
        catch (Exception ex) when (ex is ArgumentException or NotSupportedException or IOException or UnauthorizedAccessException)
        {
            return false;
        }
        return IsInside(Root, full);
    }

    /// <summary>True when <paramref name="child"/> is <paramref name="parent"/> or below it.</summary>
    public static bool IsInside(string parent, string child)
    {
        string p = Path.TrimEndingDirectorySeparator(parent);
        string c = Path.TrimEndingDirectorySeparator(child);
        if (string.Equals(p, c, PathComparison)) return true;
        return c.Length > p.Length
            && c.StartsWith(p, PathComparison)
            && (c[p.Length] == Path.DirectorySeparatorChar || c[p.Length] == Path.AltDirectorySeparatorChar);
    }

    public static bool SamePath(string a, string b) =>
        string.Equals(Path.TrimEndingDirectorySeparator(a), Path.TrimEndingDirectorySeparator(b), PathComparison);

    /// <summary>
    /// Resolves every link along the path, not only the last part. On Windows
    /// this also turns short 8.3 names into long ones and takes the real case.
    /// </summary>
    public static string RealPath(string path) => RealPath(path, 0);

    static string RealPath(string path, int followed)
    {
        // A link's destination can itself have a linked *parent*. Resolving
        // the final name alone would compare aliases as different projects.
        if (followed > 40) throw new IOException("Too many folder links.");
        string full = Path.GetFullPath(path);
        if (OperatingSystem.IsWindows() && WindowsPaths.Final(full) is { } final)
        {
            return Path.TrimEndingDirectorySeparator(final);
        }
        string root = Path.GetPathRoot(full) ?? string.Empty;
        string current = root;
        string[] parts = full[root.Length..].Split(
            new[] { Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar },
            StringSplitOptions.RemoveEmptyEntries);
        for (int i = 0; i < parts.Length; i++)
        {
            string next = Path.Combine(current, parts[i]);
            FileSystemInfo info = Directory.Exists(next) ? new DirectoryInfo(next) : new FileInfo(next);
            if (info.LinkTarget is not null)
            {
                FileSystemInfo target = info.ResolveLinkTarget(returnFinalTarget: true)
                    ?? throw new IOException("Cannot resolve a folder link.");
                next = RealPath(target.FullName, followed + 1);
            }
            current = next;
        }
        return Path.TrimEndingDirectorySeparator(current.Length == 0 ? full : current);
    }

    static bool IsFileSystemRoot(string path)
    {
        string? root = Path.GetPathRoot(path);
        return root is not null && SamePath(root, path);
    }

    public bool Equals(LocalProject? other) => other is not null && SamePath(Root, other.Root);

    public override bool Equals(object? obj) => Equals(obj as LocalProject);

    public override int GetHashCode() =>
        OperatingSystem.IsWindows()
            ? StringComparer.OrdinalIgnoreCase.GetHashCode(Root)
            : StringComparer.Ordinal.GetHashCode(Root);

    public override string ToString() => $"{Name}  ({Root})";
}

/// <summary>A project folder that was checked just now. Only <see cref="LocalProject.Check"/> makes one.</summary>
public sealed class CheckedFolder
{
    internal CheckedFolder(string path) => Path = path;

    public string Path { get; }
}
