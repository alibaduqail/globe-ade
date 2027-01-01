using Globe.Native.Local;

namespace Globe.Native.Tests;

static partial class LocalEngineTests
{
    static async Task UnwritablePrompt(Context context)
    {
        int launches = 0;
        await using var host = new Harness(context, _ =>
        {
            launches++;
            throw new InvalidOperationException("This prompt must never reach a provider.");
        });
        var thread = host.Thread(ProviderKind.Claude, AccessMode.Supervised);
        string transcript = Path.Combine(host.Store.Root, "Threads", thread.Id, "transcript.jsonl");
        // A directory occupying the log path makes append fail on Windows and Unix.
        Directory.CreateDirectory(transcript);
        string? problem = await thread.SendAsync("Do not send me").ConfigureAwait(false);
        Assert(problem is not null && launches == 0, "a prompt that cannot be recorded must be refused");
        Assert(thread.View.Status == ThreadStatus.Idle, "a refused prompt is not an active turn");
        Directory.Delete(transcript);
        Task closing = host.Engine.CloseProjectAsync(host.Project);
        await host.Engine.ShutdownAsync().ConfigureAwait(false);
        Assert(closing.IsCompletedSuccessfully && thread.View.Status == ThreadStatus.Closed,
            "shutdown drains an already closing project before releasing its files");
        var entries = host.Store.ReadTranscript(thread.Id).Entries;
        Assert(entries.Count(item => item.Kind == EntryKind.Prompt) == 1, "failed entries are kept for a later flush");
        Assert(entries.Last().Kind == EntryKind.TurnEnd && entries.Last().Text == "failed",
            "the saved log explains that the prompt failed");
    }

    static Task UnreadableSettings(Context context)
    {
        using var store = new LocalStore(context.NewFolder("settings"));
        var root = context.NewFolder("real-project");
        Assert(LocalProject.TryOpen(root, out var project, out _) && project is not null, "project opens");
        store.RememberProject(project);
        store.WriteProviderPath(ProviderKind.Codex, "existing");
        void Locked(string name, Action change)
        {
            string path = Path.Combine(store.Root, name);
            string original = File.ReadAllText(path);
            using (var held = new FileStream(path, FileMode.Open, FileAccess.ReadWrite, FileShare.None))
            {
                bool failed = false;
                try { change(); }
                catch (Exception error) when (error is IOException or UnauthorizedAccessException)
                {
                    failed = true;
                }
                Assert(failed, "a temporarily unreadable file is not replaced");
            }
            Assert(File.ReadAllText(path) == original, "failed changes preserve the previous settings");
        }
        Locked("providers.json", () => store.WriteProviderPath(ProviderKind.Claude, "other"));
        Locked("projects.json", () => store.ForgetProject(project));
        return Task.CompletedTask;
    }

    static Task ProviderLocations(Context context)
    {
        string parent = context.NewFolder("provider-location");
        string project = Path.Combine(parent, "Packages");
        string links = Path.Combine(parent, "Links");
        Touch(links, "claude.cmd");
        Touch(project, "Anthropic.ClaudeCode_Microsoft.Winget.Source_8wekyb3d8bbwe", "claude.exe");
        Assert(!ProviderLocator.Resolve(ProviderKind.Claude, null, links, null, project).Found,
            "a neighboring package inside the project cannot supply the executable");
        string bin = Path.Combine(project, "bin");
        Touch(bin, Exe("codex"));
        string alias = Path.Combine(parent, "alias");
        try { Directory.CreateSymbolicLink(alias, bin); }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or PlatformNotSupportedException)
        {
            return Task.CompletedTask;
        }
        Assert(!ProviderLocator.Resolve(ProviderKind.Codex, null, alias, null, project).Found,
            "an alias to a project folder is still inside the project");
        return Task.CompletedTask;
    }
}
