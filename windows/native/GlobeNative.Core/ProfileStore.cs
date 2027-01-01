using System.Text.Json;

namespace Globe.Native;

public sealed record CatalogReadResult(IReadOnlyList<HostOrigin> Origins, string? Warning);

/// <summary>
/// Manages isolated per-origin WebView2 profile directories and a token-free saved origin catalog.
/// </summary>
public sealed class ProfileStore
{
    const string CatalogFileName = "origins.json";
    const string ProfilesFolderName = "Profiles";
    const int MaxSavedOrigins = 16;

    static readonly JsonSerializerOptions JsonOptions = new() { WriteIndented = true };

    readonly string rootDirectory;
    readonly string profilesDirectory;
    readonly string catalogPath;

    public ProfileStore(string rootDirectory)
    {
        if (string.IsNullOrWhiteSpace(rootDirectory))
        {
            throw new ArgumentException("Root directory is required.", nameof(rootDirectory));
        }

        this.rootDirectory = Path.GetFullPath(rootDirectory);
        profilesDirectory = Path.Combine(this.rootDirectory, ProfilesFolderName);
        catalogPath = Path.Combine(this.rootDirectory, CatalogFileName);
    }

    public static string DefaultRootDirectory()
    {
        string localAppData = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        if (string.IsNullOrWhiteSpace(localAppData))
        {
            localAppData = Path.GetTempPath();
        }
        return Path.Combine(localAppData, "GlobeADE", "Native");
    }

    public string GetProfileDirectory(HostOrigin origin)
    {
        ArgumentNullException.ThrowIfNull(origin);
        return Path.Combine(profilesDirectory, origin.ProfileKey);
    }

    public string EnsureProfileDirectory(HostOrigin origin)
    {
        string dir = GetProfileDirectory(origin);
        Directory.CreateDirectory(dir);
        return dir;
    }

    public CatalogReadResult ReadOrigins()
    {
        if (!File.Exists(catalogPath))
        {
            return new CatalogReadResult([], null);
        }

        try
        {
            string json = File.ReadAllText(catalogPath);
            var doc = JsonSerializer.Deserialize<OriginCatalogDocument>(json);
            if (doc?.Origins is null)
            {
                return PreserveCorruptCatalog("Saved server list could not be read and was set aside.");
            }

            var valid = new List<HostOrigin>();
            var seen = new HashSet<HostOrigin>();
            foreach (string? entry in doc.Origins)
            {
                if (HostOrigin.TryParse(entry, out HostOrigin? origin, out _) && origin is not null && seen.Add(origin))
                {
                    valid.Add(origin);
                    if (valid.Count >= MaxSavedOrigins) break;
                }
            }
            return new CatalogReadResult(valid, null);
        }
        catch (Exception ex) when (ex is JsonException or IOException or UnauthorizedAccessException)
        {
            return PreserveCorruptCatalog("Saved server list could not be read and was set aside.");
        }
    }

    public void RecordOrigin(HostOrigin origin)
    {
        ArgumentNullException.ThrowIfNull(origin);
        Directory.CreateDirectory(rootDirectory);

        CatalogReadResult existing = ReadOrigins();
        var updated = new List<string> { origin.Canonical };
        foreach (HostOrigin item in existing.Origins)
        {
            if (!item.Equals(origin))
            {
                updated.Add(item.Canonical);
                if (updated.Count >= MaxSavedOrigins) break;
            }
        }

        WriteCatalogAtomically(updated);
    }

    public void RemoveOriginFromCatalog(HostOrigin origin)
    {
        ArgumentNullException.ThrowIfNull(origin);
        if (!File.Exists(catalogPath)) return;

        CatalogReadResult existing = ReadOrigins();
        var updated = new List<string>();
        foreach (HostOrigin item in existing.Origins)
        {
            if (!item.Equals(origin))
            {
                updated.Add(item.Canonical);
            }
        }
        WriteCatalogAtomically(updated);
    }

    public bool ClearProfileDirectory(HostOrigin origin)
    {
        ArgumentNullException.ThrowIfNull(origin);
        string dir = GetProfileDirectory(origin);
        return DeleteDirectoryWithRetry(dir);
    }

    public bool ClearAllProfiles()
    {
        bool cleared = true;
        if (Directory.Exists(profilesDirectory))
        {
            cleared = DeleteDirectoryWithRetry(profilesDirectory);
        }
        if (File.Exists(catalogPath))
        {
            WriteCatalogAtomically([]);
        }
        return cleared;
    }

    CatalogReadResult PreserveCorruptCatalog(string message)
    {
        try
        {
            string backup = Path.Combine(
                rootDirectory,
                $"origins.unreadable-{DateTimeOffset.UtcNow.ToUnixTimeMilliseconds()}.json");
            if (File.Exists(catalogPath))
            {
                File.Move(catalogPath, backup, overwrite: true);
            }
        }
        catch (IOException)
        {
        }
        catch (UnauthorizedAccessException)
        {
        }
        return new CatalogReadResult([], message);
    }

    void WriteCatalogAtomically(IReadOnlyList<string> origins)
    {
        Directory.CreateDirectory(rootDirectory);
        string tempPath = Path.Combine(rootDirectory, $"origins.{Guid.NewGuid():N}.tmp");
        try
        {
            string json = JsonSerializer.Serialize(new OriginCatalogDocument(1, [.. origins]), JsonOptions);
            using (var stream = new FileStream(tempPath, FileMode.CreateNew, FileAccess.Write, FileShare.None, 4096, FileOptions.WriteThrough))
            using (var writer = new StreamWriter(stream))
            {
                writer.Write(json);
                writer.Flush();
                stream.Flush(flushToDisk: true);
            }
            File.Move(tempPath, catalogPath, overwrite: true);
        }
        finally
        {
            if (File.Exists(tempPath))
            {
                try { File.Delete(tempPath); } catch (IOException) { }
            }
        }
    }

    static bool DeleteDirectoryWithRetry(string path)
    {
        if (!Directory.Exists(path)) return true;

        for (int attempt = 0; attempt < 6; attempt++)
        {
            try
            {
                Directory.Delete(path, recursive: true);
                return true;
            }
            catch (IOException) when (attempt < 5)
            {
                Thread.Sleep(50 * (attempt + 1));
            }
            catch (UnauthorizedAccessException) when (attempt < 5)
            {
                Thread.Sleep(50 * (attempt + 1));
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
            {
                return false;
            }
        }

        return !Directory.Exists(path);
    }

    sealed record OriginCatalogDocument(int Version, List<string> Origins);
}
