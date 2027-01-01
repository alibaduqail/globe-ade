using System.IO;
using System.Windows.Forms;
using Globe.Native;
using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.WinForms;

namespace Globe.Native.Desktop;

internal sealed class WebViewHost : IDisposable
{
    readonly HostOrigin pinnedOrigin;
    readonly WebViewHardeningSpec spec;
    readonly Action<string> onTitleChanged;
    readonly Action<string> onBlocked;
    readonly Action<string> onNavigationFailed;
    readonly Action onNavigationSucceeded;

    WebView2? control;
    CoreWebView2Environment? environment;
    bool disposed;

    internal WebViewHost(
        HostOrigin pinnedOrigin,
        WebViewHardeningSpec spec,
        Action<string> onTitleChanged,
        Action<string> onBlocked,
        Action<string> onNavigationFailed,
        Action onNavigationSucceeded)
    {
        this.pinnedOrigin = pinnedOrigin;
        this.spec = spec;
        this.onTitleChanged = onTitleChanged;
        this.onBlocked = onBlocked;
        this.onNavigationFailed = onNavigationFailed;
        this.onNavigationSucceeded = onNavigationSucceeded;
    }

    internal Control? View => control;

    // Configure this exactly once. WebView2 rejects a second configuration
    // after a version probe has already loaded the native library.
    static WebViewHost()
    {
        string search = AppContext.GetData("NATIVE_DLL_SEARCH_DIRECTORIES") as string ?? "";
        var candidates = search.Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries)
            .Append(AppContext.BaseDirectory)
            .Where(Path.IsPathFullyQualified)
            .SelectMany(dir => new[] { Path.Combine(dir, "runtimes", "win-x64", "native"), dir });
        foreach (string dir in candidates)
        {
            if (File.Exists(Path.Combine(dir, "WebView2Loader.dll")))
            {
                CoreWebView2Environment.SetLoaderDllFolderPath(dir);
                return;
            }
        }
    }

    internal static bool CheckLoader() =>
        CoreWebView2Environment.CompareBrowserVersions("100.0.0.0", "101.0.0.0") < 0;

    internal static bool IsRuntimeAvailable(out string? versionOrError)
    {
        try
        {
            string version = CoreWebView2Environment.GetAvailableBrowserVersionString(null);
            if (string.IsNullOrWhiteSpace(version))
            {
                versionOrError = "Microsoft Edge WebView2 Evergreen Runtime was not found.";
                return false;
            }
            versionOrError = version;
            return true;
        }
        catch (Exception ex) when (ex is WebView2RuntimeNotFoundException or DllNotFoundException or FileNotFoundException)
        {
            versionOrError = "Microsoft Edge WebView2 Evergreen Runtime is required to display the Globe workspace.";
            return false;
        }
    }

    internal async Task InitializeAsync(Control hostContainer, string profileDirectory)
    {
        ObjectDisposedException.ThrowIf(disposed, this);

        var envOptions = new CoreWebView2EnvironmentOptions
        {
            AllowSingleSignOnUsingOSPrimaryAccount = spec.AllowSingleSignOnUsingOSPrimaryAccount,
            AreBrowserExtensionsEnabled = spec.AreBrowserExtensionsEnabled,
            IsCustomCrashReportingEnabled = spec.IsCustomCrashReportingEnabled,
            EnableTrackingPrevention = spec.EnableTrackingPrevention
        };

        environment = await CoreWebView2Environment.CreateAsync(null, profileDirectory, envOptions);
        if (disposed) return;

        var view = new WebView2
        {
            Dock = DockStyle.Fill,
            AllowExternalDrop = spec.AllowExternalDrop
        };
        control = view;
        hostContainer.Controls.Add(view);

        await view.EnsureCoreWebView2Async(environment);
        if (disposed || view.CoreWebView2 is null) return;

        CoreWebView2 core = view.CoreWebView2;
        ApplySettings(core.Settings, spec);
        AttachGuards(core, environment);
        core.Navigate(pinnedOrigin.RootUri.AbsoluteUri);
    }

    internal void NavigateHome()
    {
        if (disposed) return;
        control?.CoreWebView2?.Navigate(pinnedOrigin.RootUri.AbsoluteUri);
    }

    internal async Task ClearSessionAsync()
    {
        if (disposed) return;
        CoreWebView2? core = control?.CoreWebView2;
        if (core is not null)
        {
            try
            {
                core.Stop();
                core.Profile.CookieManager.DeleteAllCookies();
                await core.Profile.ClearBrowsingDataAsync(CoreWebView2BrowsingDataKinds.AllProfile);
            }
            catch (Exception ex) when (ex is InvalidOperationException or System.Runtime.InteropServices.COMException)
            {
            }
        }
        Dispose();
    }

    static void ApplySettings(CoreWebView2Settings settings, WebViewHardeningSpec spec)
    {
        settings.AreHostObjectsAllowed = spec.AreHostObjectsAllowed;
        settings.IsWebMessageEnabled = spec.IsWebMessageEnabled;
        settings.AreDefaultScriptDialogsEnabled = spec.AreDefaultScriptDialogsEnabled;
        settings.AreDevToolsEnabled = spec.AreDevToolsEnabled;
        settings.AreDefaultContextMenusEnabled = spec.AreDefaultContextMenusEnabled;
        settings.AreBrowserAcceleratorKeysEnabled = spec.AreBrowserAcceleratorKeysEnabled;
        settings.IsStatusBarEnabled = spec.IsStatusBarEnabled;
        settings.IsBuiltInErrorPageEnabled = spec.IsBuiltInErrorPageEnabled;
        settings.IsGeneralAutofillEnabled = spec.IsGeneralAutofillEnabled;
        settings.IsPasswordAutosaveEnabled = spec.IsPasswordAutosaveEnabled;
        settings.IsSwipeNavigationEnabled = spec.IsSwipeNavigationEnabled;
        settings.IsScriptEnabled = spec.IsScriptEnabled;
        settings.IsZoomControlEnabled = spec.IsZoomControlEnabled;
    }

    void AttachGuards(CoreWebView2 core, CoreWebView2Environment env)
    {
        core.AddWebResourceRequestedFilter("*", CoreWebView2WebResourceContext.All);

        core.WebResourceRequested += (_, e) =>
        {
            WebResourceKind kind = MapResourceKind(e.ResourceContext);
            PolicyDecision decision = WorkspacePolicy.EvaluateWebResource(pinnedOrigin, e.Request.Uri, kind);
            if (!decision.IsAllowed)
            {
                e.Response = env.CreateWebResourceResponse(
                    Stream.Null,
                    403,
                    "Forbidden",
                    "Content-Type: text/plain; charset=utf-8\r\n");
                onBlocked($"Blocked {decision.ReasonCode}.");
            }
        };

        core.NavigationStarting += (_, e) =>
        {
            PolicyDecision decision = WorkspacePolicy.EvaluateMainNavigation(pinnedOrigin, e.Uri, e.IsRedirected);
            if (!decision.IsAllowed)
            {
                e.Cancel = true;
                onBlocked($"Blocked untrusted navigation ({decision.ReasonCode}).");
            }
        };

        core.FrameNavigationStarting += (_, e) =>
        {
            PolicyDecision decision = WorkspacePolicy.EvaluateSubframeNavigation(pinnedOrigin, e.Uri);
            if (!decision.IsAllowed)
            {
                e.Cancel = true;
                onBlocked("Blocked subframe navigation.");
            }
        };

        core.NewWindowRequested += (_, e) =>
        {
            _ = WorkspacePolicy.EvaluateNewWindow(e.Uri);
            e.Handled = true;
            e.NewWindow = null;
            onBlocked("Blocked pop-up window.");
        };

        core.PermissionRequested += (_, e) =>
        {
            _ = WorkspacePolicy.EvaluatePermission(MapPermissionKind(e.PermissionKind), pinnedOrigin, e.Uri);
            e.State = CoreWebView2PermissionState.Deny;
            e.SavesInProfile = false;
            e.Handled = true;
            onBlocked("Denied browser device permission request.");
        };

        core.DownloadStarting += (_, e) =>
        {
            _ = WorkspacePolicy.EvaluateDownload(e.DownloadOperation?.Uri);
            e.Cancel = true;
            e.Handled = true;
            onBlocked("Blocked file download.");
        };

        core.ScriptDialogOpening += (_, e) =>
        {
            _ = WorkspacePolicy.EvaluateScriptDialog(e.Uri);
            onBlocked("Blocked script dialog.");
        };

        core.DocumentTitleChanged += (_, _) =>
        {
            onTitleChanged(WorkspacePolicy.FormatWindowTitle(pinnedOrigin, core.DocumentTitle));
        };

        core.NavigationCompleted += (_, e) =>
        {
            if (disposed) return;
            if (e.IsSuccess)
            {
                onNavigationSucceeded();
                return;
            }
            if (e.WebErrorStatus != CoreWebView2WebErrorStatus.OperationCanceled)
            {
                onNavigationFailed($"Could not connect to {pinnedOrigin.Canonical} ({e.WebErrorStatus}).");
            }
        };

        core.ProcessFailed += (_, e) =>
        {
            if (disposed) return;
            if (e.ProcessFailedKind is CoreWebView2ProcessFailedKind.BrowserProcessExited
                or CoreWebView2ProcessFailedKind.RenderProcessExited
                or CoreWebView2ProcessFailedKind.RenderProcessUnresponsive)
            {
                onNavigationFailed($"The workspace renderer stopped ({e.ProcessFailedKind}).");
            }
        };
    }

    static WebResourceKind MapResourceKind(CoreWebView2WebResourceContext context) => context switch
    {
        CoreWebView2WebResourceContext.Document => WebResourceKind.Document,
        CoreWebView2WebResourceContext.Websocket => WebResourceKind.WebSocket,
        CoreWebView2WebResourceContext.Other => WebResourceKind.Other,
        _ => WebResourceKind.Subresource
    };

    static PermissionRequestKind MapPermissionKind(CoreWebView2PermissionKind kind) => kind switch
    {
        CoreWebView2PermissionKind.Microphone => PermissionRequestKind.Microphone,
        CoreWebView2PermissionKind.Camera => PermissionRequestKind.Camera,
        CoreWebView2PermissionKind.Geolocation => PermissionRequestKind.Geolocation,
        CoreWebView2PermissionKind.Notifications => PermissionRequestKind.Notifications,
        CoreWebView2PermissionKind.OtherSensors => PermissionRequestKind.OtherSensors,
        CoreWebView2PermissionKind.ClipboardRead => PermissionRequestKind.ClipboardRead,
        CoreWebView2PermissionKind.MultipleAutomaticDownloads => PermissionRequestKind.MultipleAutomaticDownloads,
        CoreWebView2PermissionKind.FileReadWrite => PermissionRequestKind.FileReadWrite,
        CoreWebView2PermissionKind.Autoplay => PermissionRequestKind.Autoplay,
        CoreWebView2PermissionKind.LocalFonts => PermissionRequestKind.LocalFonts,
        CoreWebView2PermissionKind.MidiSystemExclusiveMessages => PermissionRequestKind.MidiSystemExclusiveMessages,
        CoreWebView2PermissionKind.WindowManagement => PermissionRequestKind.WindowManagement,
        CoreWebView2PermissionKind.PersistentStorage => PermissionRequestKind.PersistentStorage,
        CoreWebView2PermissionKind.LocalNetwork => PermissionRequestKind.LocalNetwork,
        CoreWebView2PermissionKind.LoopbackNetwork => PermissionRequestKind.LoopbackNetwork,
        _ => PermissionRequestKind.Unknown
    };

    public void Dispose()
    {
        if (disposed) return;
        disposed = true;

        WebView2? view = control;
        control = null;
        environment = null;
        if (view is not null)
        {
            view.Parent?.Controls.Remove(view);
            view.Dispose();
        }
    }
}
