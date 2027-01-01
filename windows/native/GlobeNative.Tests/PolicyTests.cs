using System.Text.Json;
using Globe.Native;

namespace Globe.Native.Tests;

static class PolicyTests
{
    const string SampleToken = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    static int Main(string[] args)
    {
        // The local engine tests start this program again as a stand-in provider CLI.
        if (args.Length > 0 && args[0] == FakeProviders.ClaudeFlag) return FakeProviders.Claude(args);
        if (args.Length > 0 && args[0] == FakeProviders.CodexFlag) return FakeProviders.Codex(args);

        string tempRoot = Path.Combine(Path.GetTempPath(), "globe-native-tests-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(tempRoot);
        try
        {
            TestValidOrigins();
            TestUnsafeOriginsRejected();
            TestLinkTokenLeakagePrevented();
            TestNavigationAndBridgePolicy();
            TestAllPermissionsDenied();
            TestHardeningDefaults();
            TestProfileSeparationAndClearing(tempRoot);
            TestLaunchOptions(tempRoot);

            Console.WriteLine("Globe native policy tests passed (origins, navigation, bridges, permissions, profiles, CLI).");

            LocalEngineTests.RunAsync(FindFixtures(args), Path.Combine(tempRoot, "local")).GetAwaiter().GetResult();
            return 0;
        }
        catch (Exception ex)
        {
            Console.Error.WriteLine(ex);
            return 1;
        }
        finally
        {
            // A stand-in that was just killed can hold its folder for a moment.
            for (int attempt = 0; Directory.Exists(tempRoot); attempt++)
            {
                try
                {
                    Directory.Delete(tempRoot, recursive: true);
                }
                catch (Exception ex) when ((ex is IOException or UnauthorizedAccessException) && attempt < 20)
                {
                    Thread.Sleep(100);
                }
                catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
                {
                    Console.Error.WriteLine($"Could not remove {tempRoot}: {ex.Message}");
                    break;
                }
            }
        }
    }

    /// <summary>fixtures/claude-code, from --fixtures, GLOBE_NATIVE_FIXTURES, or found above the test program.</summary>
    static string FindFixtures(string[] args)
    {
        int at = Array.IndexOf(args, "--fixtures");
        if (at >= 0 && at + 1 < args.Length) return Path.GetFullPath(args[at + 1]);
        string? configured = Environment.GetEnvironmentVariable("GLOBE_NATIVE_FIXTURES");
        if (!string.IsNullOrWhiteSpace(configured)) return Path.GetFullPath(configured);
        for (var dir = new DirectoryInfo(AppContext.BaseDirectory); dir is not null; dir = dir.Parent)
        {
            string candidate = Path.Combine(dir.FullName, "fixtures", "claude-code");
            if (File.Exists(Path.Combine(candidate, "README.md"))) return candidate;
        }
        throw new InvalidOperationException("Cannot find fixtures/claude-code. Pass --fixtures <folder>.");
    }

    static void Assert(bool condition, string message)
    {
        if (!condition) throw new InvalidOperationException("Assertion failed: " + message);
    }

    static void AssertThrows<TException>(Action action, string message) where TException : Exception
    {
        try
        {
            action();
        }
        catch (TException)
        {
            return;
        }
        throw new InvalidOperationException($"Expected {typeof(TException).Name}: {message}");
    }

    static HostOrigin MustParse(string raw)
    {
        Assert(HostOrigin.TryParse(raw, out HostOrigin? origin, out string error) && origin is not null,
            $"Expected valid origin '{raw}', got error: {error}");
        return origin!;
    }

    static void TestValidOrigins()
    {
        HostOrigin remote = MustParse("HTTPS://Studio.Tail-Net.ts.net:443/");
        Assert(remote.Canonical == "https://studio.tail-net.ts.net", "Default HTTPS port canonicalization");
        Assert(remote.Port == 443, "Default HTTPS port");
        Assert(!remote.IsLoopback, "Remote host must not be marked loopback");
        Assert(remote.WebSocketScheme == "wss", "HTTPS maps to wss");

        HostOrigin customPort = MustParse("https://studio.ts.net:8443");
        Assert(customPort.Canonical == "https://studio.ts.net:8443", "Explicit HTTPS port preserved");
        Assert(customPort.Port == 8443, "Explicit port");

        HostOrigin loopbackIp = MustParse("http://127.0.0.1:8790/");
        Assert(loopbackIp.Canonical == "http://127.0.0.1:8790", "Loopback IPv4 canonicalization");
        Assert(loopbackIp.IsLoopback, "127.0.0.1 is loopback");
        Assert(loopbackIp.WebSocketScheme == "ws", "Loopback HTTP maps to ws");

        HostOrigin loopbackName = MustParse("HTTP://LOCALHOST:8790");
        Assert(loopbackName.Canonical == "http://localhost:8790", "Loopback localhost canonicalization");
        Assert(loopbackName.IsLoopback, "localhost is loopback");

        HostOrigin loopbackV6 = MustParse("http://[0:0:0:0:0:0:0:1]:8790/");
        Assert(loopbackV6.Canonical == "http://[::1]:8790", "IPv6 loopback canonicalization");
        Assert(loopbackV6.IsLoopback, "::1 is loopback");
    }

    static void TestUnsafeOriginsRejected()
    {
        string[] invalidOrigins =
        [
            "",
            "   ",
            "studio.ts.net:8443",
            "http://example.com",
            "http://example.com:8790",
            "http://100.64.0.1:8790",
            "http://192.168.1.20:8790",
            "http://127.0.0.2:8790",
            "http://foo.localhost:8790",
            "http://127.0.0.1.evil.example:8790",
            "http://0177.0.0.1:8790",
            "https://2130706433",
            "https://0x7f000001",
            "https://0x7f.0.0.1",
            "https://0.0.0.0:8443",
            "https://[::]:8443",
            "https://[::ffff:127.0.0.1]:8443",
            "https://169.254.169.254",
            "https://[fe80::1]:8443",
            "https://[fe80::1%eth0]:8443",
            "https://224.0.0.1:8443",
            "https://255.255.255.255:8443",
            "https://user@studio.ts.net",
            "https://user:pass@127.0.0.1:8790",
            "http://127.0.0.1:8790/path",
            "https://studio.ts.net/pair",
            "https://studio.ts.net/?x=1",
            "https://studio.ts.net/#frag",
            "https://studio.ts.net:0",
            "https://studio.ts.net:70000",
            "https://studio.ts.net\\evil",
            "https://studio.ts.net\nevil",
            "https://еvil.example",
            "file:///C:/Windows/System32/calc.exe",
            "javascript:alert(1)",
            "data:text/html,<h1>hi</h1>",
            "about:blank",
            "ws://127.0.0.1:8790",
            "wss://studio.ts.net:8443",
            "ms-appx://globe"
        ];

        foreach (string raw in invalidOrigins)
        {
            bool ok = HostOrigin.TryParse(raw, out HostOrigin? origin, out string error);
            Assert(!ok && origin is null && !string.IsNullOrWhiteSpace(error),
                $"Unsafe origin '{raw}' must be rejected with a message");
        }
    }

    static void TestLinkTokenLeakagePrevented()
    {
        string pairLink = $"https://studio.ts.net:8443/pair#token={SampleToken}";
        Assert(!HostOrigin.TryParse(pairLink, out _, out string originErr), "Pairing link rejected in origin input");
        Assert(!originErr.Contains(SampleToken, StringComparison.OrdinalIgnoreCase), "Origin error must not leak token");

        Assert(!HostOrigin.TryParse(SampleToken, out _, out string rawTokenErr), "Bare token rejected in origin input");
        Assert(!rawTokenErr.Contains(SampleToken, StringComparison.OrdinalIgnoreCase), "Bare token error must not leak token");

        HostOrigin pinned = MustParse("https://studio.ts.net:8443");
        PolicyDecision nav = WorkspacePolicy.EvaluateMainNavigation(pinned, pairLink, isRedirected: false);
        Assert(!nav.IsAllowed, "Main navigation to /pair#token must be blocked");

        string redacted = WorkspacePolicy.RedactSensitiveText($"Failed connecting to {pairLink} credential={SampleToken}");
        Assert(!redacted.Contains(SampleToken, StringComparison.OrdinalIgnoreCase), "RedactSensitiveText strips tokens");

        string title = WorkspacePolicy.FormatWindowTitle(pinned, $"https://evil.test/#token={SampleToken}\r\n\u202E");
        Assert(title == "Globe ADE - https://studio.ts.net:8443", "Window title must strip raw URLs, tokens, control, and bidi chars");
        Assert(!title.Contains(SampleToken, StringComparison.OrdinalIgnoreCase), "Title must not leak token");
    }

    static void TestNavigationAndBridgePolicy()
    {
        HostOrigin remote = MustParse("https://studio.ts.net:8443");
        HostOrigin loopback = MustParse("http://127.0.0.1:8790");

        Assert(WorkspacePolicy.EvaluateMainNavigation(remote, "https://studio.ts.net:8443/", false).IsAllowed,
            "Root path on pinned HTTPS origin allowed");
        Assert(WorkspacePolicy.EvaluateMainNavigation(loopback, "http://127.0.0.1:8790/", false).IsAllowed,
            "Root path on pinned loopback origin allowed");

        string[] blockedMainNavs =
        [
            "https://evil.example/",
            "https://studio.ts.net/",
            "http://studio.ts.net:8443/",
            "https://user@studio.ts.net:8443/",
            "https://studio.ts.net:8443/pair",
            "https://studio.ts.net:8443/?token=abc",
            "https://studio.ts.net:8443/#token=abc",
            "https://studio.ts.net:8443/..\\evil",
            "file:///C:/secret.txt",
            "javascript:alert(1)",
            "about:blank"
        ];
        foreach (string uri in blockedMainNavs)
        {
            Assert(!WorkspacePolicy.EvaluateMainNavigation(remote, uri, isRedirected: true).IsAllowed,
                $"Main navigation/redirect to '{uri}' must be blocked");
        }

        const string frame = "https://studio.ts.net:8443/api/mcp-apps/frame/01020304-0506-4789-8abc-0123456789ab";
        Assert(WorkspacePolicy.EvaluateSubframeNavigation(remote, frame).IsAllowed, "Scoped app frame");
        Assert(WorkspacePolicy.EvaluateWebResource(remote, frame, WebResourceKind.Document).IsAllowed,
            "Read the app document");
        Assert(!WorkspacePolicy.EvaluateMainNavigation(remote, frame, false).IsAllowed, "Never open a frame as the app");
        foreach (var address in new[] { "https://studio.ts.net:8443/", frame + "/more", frame + "?token=x",
            frame + "#x", frame.Replace("studio.ts.net", "evil.example"), frame.Replace("/api/", "/other/../api/") })
        {
            Assert(!WorkspacePolicy.EvaluateSubframeNavigation(remote, address).IsAllowed, "Untrusted frame");
        }
        Assert(!WorkspacePolicy.EvaluateNewWindow("https://studio.ts.net:8443/").IsAllowed,
            "New window always blocked");
        Assert(!WorkspacePolicy.EvaluateNewWindow("https://evil.example/").IsAllowed,
            "External popup always blocked");

        Assert(WorkspacePolicy.EvaluateWebResource(remote, "https://studio.ts.net:8443/assets/app.mjs", WebResourceKind.Subresource).IsAllowed,
            "Same-origin script allowed");
        Assert(WorkspacePolicy.EvaluateWebResource(remote, "https://studio.ts.net:8443/api/orchestration/threads/a%20b/history?cursor=10", WebResourceKind.Subresource).IsAllowed,
            "Same-origin encoded API fetch with query allowed");
        Assert(WorkspacePolicy.EvaluateWebResource(remote, "wss://studio.ts.net:8443/ws?orchestrationProtocol=2", WebResourceKind.WebSocket).IsAllowed,
            "Same-origin WSS WebSocket allowed");
        Assert(WorkspacePolicy.EvaluateWebResource(loopback, "ws://127.0.0.1:8790/ws?orchestrationProtocol=2", WebResourceKind.WebSocket).IsAllowed,
            "Same-origin loopback WS WebSocket allowed");

        Assert(!WorkspacePolicy.EvaluateWebResource(remote, "https://evil.example/app.mjs", WebResourceKind.Subresource).IsAllowed,
            "Cross-origin subresource blocked");
        Assert(!WorkspacePolicy.EvaluateWebResource(remote, "ws://127.0.0.1:8790/ws?orchestrationProtocol=2", WebResourceKind.WebSocket).IsAllowed,
            "Cross-origin WebSocket downgrade blocked");
        Assert(!WorkspacePolicy.EvaluateWebResource(remote, "wss://studio.ts.net:8443/other", WebResourceKind.WebSocket).IsAllowed,
            "Unexpected WebSocket path blocked");
        Assert(!WorkspacePolicy.EvaluateWebResource(remote, "data:text/javascript,alert(1)", WebResourceKind.Subresource).IsAllowed,
            "Data URL resource blocked");
        Assert(!WorkspacePolicy.EvaluateWebResource(remote, "file:///C:/secret.txt", WebResourceKind.Subresource).IsAllowed,
            "File URL resource blocked");

        Assert(!WorkspacePolicy.EvaluateDownload("https://studio.ts.net:8443/file").IsAllowed, "Downloads blocked");
        Assert(!WorkspacePolicy.EvaluateScriptDialog("https://studio.ts.net:8443/").IsAllowed, "Script dialogs blocked");
        Assert(!WorkspacePolicy.EvaluateWebMessage("https://studio.ts.net:8443/").IsAllowed, "Native web messages blocked");
    }

    static void TestAllPermissionsDenied()
    {
        HostOrigin origin = MustParse("https://studio.ts.net:8443");
        foreach (PermissionRequestKind kind in Enum.GetValues<PermissionRequestKind>())
        {
            PolicyDecision decision = WorkspacePolicy.EvaluatePermission(kind, origin, origin.RootUri.AbsoluteUri);
            Assert(!decision.IsAllowed, $"Permission {kind} must be denied");
        }
    }

    static void TestHardeningDefaults()
    {
        WebViewHardeningSpec spec = WebViewHardeningSpec.Default;
        Assert(!spec.AreHostObjectsAllowed, "Host objects disabled");
        Assert(!spec.IsWebMessageEnabled, "WebMessage native bridge disabled");
        Assert(!spec.AreDefaultScriptDialogsEnabled, "Default script dialogs disabled");
        Assert(!spec.AreDevToolsEnabled, "DevTools disabled");
        Assert(!spec.AreDefaultContextMenusEnabled, "Default context menus disabled");
        Assert(!spec.AreBrowserAcceleratorKeysEnabled, "Browser accelerator keys disabled");
        Assert(!spec.IsStatusBarEnabled, "Status bar disabled");
        Assert(!spec.IsBuiltInErrorPageEnabled, "Built-in error page disabled");
        Assert(!spec.IsGeneralAutofillEnabled, "General autofill disabled");
        Assert(!spec.IsPasswordAutosaveEnabled, "Password autosave disabled");
        Assert(!spec.IsSwipeNavigationEnabled, "Swipe navigation disabled");
        Assert(!spec.AllowExternalDrop, "External drag-drop disabled");
        Assert(!spec.AllowSingleSignOnUsingOSPrimaryAccount, "OS primary account SSO disabled");
        Assert(!spec.AreBrowserExtensionsEnabled, "Browser extensions disabled");
        Assert(!spec.IsCustomCrashReportingEnabled, "Custom crash reporting disabled");
        Assert(spec.EnableTrackingPrevention, "Tracking prevention enabled");
        Assert(spec.IsScriptEnabled, "Same-origin app scripts enabled");
    }

    static void TestProfileSeparationAndClearing(string tempRoot)
    {
        var store = new ProfileStore(Path.Combine(tempRoot, "state"));

        HostOrigin originA = MustParse("http://127.0.0.1:8790");
        HostOrigin originB = MustParse("http://localhost:8790");
        HostOrigin originC = MustParse("https://studio.ts.net:8443");
        HostOrigin originD = MustParse("https://studio.ts.net:8444");

        string dirA = store.EnsureProfileDirectory(originA);
        string dirB = store.EnsureProfileDirectory(originB);
        string dirC = store.EnsureProfileDirectory(originC);
        string dirD = store.EnsureProfileDirectory(originD);

        var distinctDirs = new HashSet<string>(StringComparer.OrdinalIgnoreCase) { dirA, dirB, dirC, dirD };
        Assert(distinctDirs.Count == 4, "Every origin must have its own isolated profile directory");

        File.WriteAllText(Path.Combine(dirA, "Cookies"), "session-a");
        File.WriteAllText(Path.Combine(dirB, "Cookies"), "session-b");

        store.RecordOrigin(originA);
        store.RecordOrigin(originC);
        store.RecordOrigin(originA);

        CatalogReadResult read1 = store.ReadOrigins();
        Assert(read1.Warning is null, "Valid catalog reads without warning");
        Assert(read1.Origins.Count == 2 && read1.Origins[0].Equals(originA) && read1.Origins[1].Equals(originC),
            "Catalog deduplicates and orders by most recent");

        Assert(store.ClearProfileDirectory(originA), "Clearing origin A profile succeeds");
        Assert(!Directory.Exists(dirA), "Origin A profile directory removed");
        Assert(Directory.Exists(dirB) && File.ReadAllText(Path.Combine(dirB, "Cookies")) == "session-b",
            "Clearing origin A leaves origin B untouched");

        store.RemoveOriginFromCatalog(originA);
        CatalogReadResult read2 = store.ReadOrigins();
        Assert(read2.Origins.Count == 1 && read2.Origins[0].Equals(originC), "Origin A removed from catalog");

        string catalogPath = Path.Combine(tempRoot, "state", "origins.json");
        File.WriteAllText(catalogPath, JsonSerializer.Serialize(new
        {
            Version = 1,
            Origins = new[] { "http://evil.example", $"https://studio.ts.net:8443/pair#token={SampleToken}", originC.Canonical }
        }));
        CatalogReadResult filtered = store.ReadOrigins();
        Assert(filtered.Origins.Count == 1 && filtered.Origins[0].Equals(originC),
            "Catalog re-validates on load and drops unsafe or token-bearing entries");

        File.WriteAllText(catalogPath, "{corrupt json");
        CatalogReadResult corrupt = store.ReadOrigins();
        Assert(corrupt.Origins.Count == 0 && corrupt.Warning is not null, "Corrupt catalog produces warning");
        Assert(!File.Exists(catalogPath), "Corrupt catalog moved aside");
        Assert(Directory.GetFiles(Path.Combine(tempRoot, "state"), "origins.unreadable-*.json").Length == 1,
            "Corrupt catalog backup preserved");

        Assert(store.ClearAllProfiles(), "ClearAllProfiles removes remaining profile directories");
        Assert(!Directory.Exists(dirB) && !Directory.Exists(dirC), "All profile directories removed");
    }

    static void TestLaunchOptions(string tempRoot)
    {
        LaunchOptions empty = LaunchOptions.Parse();
        Assert(empty.Action == LaunchAction.ShowConnect && empty.Origin is null, "Empty args opens Connect view");

        LaunchOptions help = LaunchOptions.Parse("--help");
        Assert(help.Action == LaunchAction.ShowHelp, "--help shows usage");

        LaunchOptions explicitOrigin = LaunchOptions.Parse("--origin", "https://studio.ts.net:8443", "--quiet");
        Assert(explicitOrigin.Action == LaunchAction.ConnectOrigin && explicitOrigin.Quiet
            && explicitOrigin.Origin?.Canonical == "https://studio.ts.net:8443",
            "--origin connects to validated origin");

        LaunchOptions positional = LaunchOptions.Parse("http://127.0.0.1:8790");
        Assert(positional.Action == LaunchAction.ConnectOrigin
            && positional.Origin?.Canonical == "http://127.0.0.1:8790",
            "Positional loopback origin accepted");

        AssertThrows<ArgumentException>(() => LaunchOptions.Parse("--distro", "Ubuntu-24.04"),
            "WSL --distro flag rejected");
        AssertThrows<ArgumentException>(() => LaunchOptions.Parse("--origin", "http://evil.example"),
            "Unsafe HTTP origin rejected on CLI");

        string folder = Path.Combine(tempRoot, "launch-project");
        Directory.CreateDirectory(folder);
        LaunchOptions local = LaunchOptions.Parse("--project", folder);
        Assert(local.Action == LaunchAction.OpenProject && local.Project is not null && local.Origin is null,
            "--project opens a local project");
        AssertThrows<ArgumentException>(() => LaunchOptions.Parse("--project"), "--project needs a folder");
        AssertThrows<ArgumentException>(() => LaunchOptions.Parse("--project", "relative"), "--project needs a full path");
        AssertThrows<ArgumentException>(() => LaunchOptions.Parse("--project", Path.Combine(folder, "missing")),
            "--project needs an existing folder");
        AssertThrows<ArgumentException>(() => LaunchOptions.Parse("--project", folder, "--origin", "https://studio.ts.net:8443"),
            "--project and --origin are exclusive");
        AssertThrows<ArgumentException>(() => LaunchOptions.Parse("--project", folder, "--project", folder),
            "--project only once");

        try
        {
            LaunchOptions.Parse("--origin", $"https://studio.ts.net:8443/pair#token={SampleToken}");
            throw new InvalidOperationException("Pairing link on CLI must throw ArgumentException");
        }
        catch (ArgumentException ex)
        {
            Assert(!ex.Message.Contains(SampleToken, StringComparison.OrdinalIgnoreCase),
                "CLI rejection must never echo pairing token");
        }
    }
}
