using System.Text;
using System.Text.RegularExpressions;

namespace Globe.Native;

public enum PolicyOutcome
{
    Allow,
    Block
}

public sealed record PolicyDecision(PolicyOutcome Outcome, string ReasonCode)
{
    public bool IsAllowed => Outcome == PolicyOutcome.Allow;
    public static PolicyDecision Allow() => new(PolicyOutcome.Allow, "allowed");
    public static PolicyDecision Block(string reasonCode) => new(PolicyOutcome.Block, reasonCode);
}

public enum WebResourceKind
{
    Document,
    Subresource,
    WebSocket,
    Other
}

public enum PermissionRequestKind
{
    Unknown,
    Microphone,
    Camera,
    Geolocation,
    Notifications,
    OtherSensors,
    ClipboardRead,
    MultipleAutomaticDownloads,
    FileReadWrite,
    Autoplay,
    LocalFonts,
    MidiSystemExclusiveMessages,
    WindowManagement,
    PersistentStorage,
    LocalNetwork,
    LoopbackNetwork
}

/// <summary>
/// Declarative security defaults enforced on the WebView2 environment and settings.
/// </summary>
public sealed record WebViewHardeningSpec(
    bool AreHostObjectsAllowed,
    bool IsWebMessageEnabled,
    bool AreDefaultScriptDialogsEnabled,
    bool AreDevToolsEnabled,
    bool AreDefaultContextMenusEnabled,
    bool AreBrowserAcceleratorKeysEnabled,
    bool IsStatusBarEnabled,
    bool IsBuiltInErrorPageEnabled,
    bool IsGeneralAutofillEnabled,
    bool IsPasswordAutosaveEnabled,
    bool IsSwipeNavigationEnabled,
    bool IsScriptEnabled,
    bool IsZoomControlEnabled,
    bool AllowExternalDrop,
    bool AllowSingleSignOnUsingOSPrimaryAccount,
    bool AreBrowserExtensionsEnabled,
    bool IsCustomCrashReportingEnabled,
    bool EnableTrackingPrevention)
{
    public static WebViewHardeningSpec Default { get; } = new(
        AreHostObjectsAllowed: false,
        IsWebMessageEnabled: false,
        AreDefaultScriptDialogsEnabled: false,
        AreDevToolsEnabled: false,
        AreDefaultContextMenusEnabled: false,
        AreBrowserAcceleratorKeysEnabled: false,
        IsStatusBarEnabled: false,
        IsBuiltInErrorPageEnabled: false,
        IsGeneralAutofillEnabled: false,
        IsPasswordAutosaveEnabled: false,
        IsSwipeNavigationEnabled: false,
        IsScriptEnabled: true,
        IsZoomControlEnabled: true,
        AllowExternalDrop: false,
        AllowSingleSignOnUsingOSPrimaryAccount: false,
        AreBrowserExtensionsEnabled: false,
        IsCustomCrashReportingEnabled: false,
        EnableTrackingPrevention: true);
}

/// <summary>
/// Pure security policy governing WebView2 navigation, subresources, bridges, permissions, and title display.
/// </summary>
public static class WorkspacePolicy
{
    static readonly Regex QueryOrFragmentTokenPattern = new(
        @"([#?]token=|credential=)[0-9a-fA-F]{16,}",
        RegexOptions.IgnoreCase | RegexOptions.CultureInvariant | RegexOptions.Compiled);

    static readonly Regex HexSecretPattern = new(
        @"\b[0-9a-fA-F]{64}\b",
        RegexOptions.CultureInvariant | RegexOptions.Compiled);

    public static PolicyDecision EvaluateMainNavigation(HostOrigin pinnedOrigin, string? rawUri, bool isRedirected)
    {
        ArgumentNullException.ThrowIfNull(pinnedOrigin);
        if (!TryParseSafeUri(rawUri, allowPercent: false, allowQuery: false, allowFragment: false, out Uri? uri))
        {
            return PolicyDecision.Block(isRedirected ? "untrusted_redirect" : "unsafe_navigation_uri");
        }

        if (!pinnedOrigin.MatchesHttpUri(uri))
        {
            return PolicyDecision.Block(isRedirected ? "cross_origin_redirect" : "cross_origin_navigation");
        }

        if (!string.Equals(uri.AbsolutePath, "/", StringComparison.Ordinal))
        {
            return PolicyDecision.Block("disallowed_main_path");
        }

        return PolicyDecision.Allow();
    }

    public static PolicyDecision EvaluateSubframeNavigation(HostOrigin pinnedOrigin, string? rawUri)
    {
        const string prefix = "/api/mcp-apps/frame/";
        if (!TryParseSafeUri(rawUri, allowPercent: false, allowQuery: false, allowFragment: false, out Uri uri)
            || !pinnedOrigin.MatchesHttpUri(uri)
            || !uri.AbsolutePath.StartsWith(prefix, StringComparison.Ordinal)
            || !Guid.TryParseExact(uri.AbsolutePath[prefix.Length..], "D", out Guid item)
            || item == Guid.Empty
            || !string.Equals(rawUri, pinnedOrigin.RootUri.AbsoluteUri + prefix[1..] + item.ToString("D"), StringComparison.Ordinal))
        {
            return PolicyDecision.Block("untrusted_subframe");
        }
        return PolicyDecision.Allow();
    }

    public static PolicyDecision EvaluateNewWindow(string? rawUri) =>
        PolicyDecision.Block("new_window_disabled");

    public static PolicyDecision EvaluateWebResource(HostOrigin pinnedOrigin, string? rawUri, WebResourceKind kind)
    {
        ArgumentNullException.ThrowIfNull(pinnedOrigin);

        if (kind == WebResourceKind.Document)
        {
            if (EvaluateSubframeNavigation(pinnedOrigin, rawUri).IsAllowed) return PolicyDecision.Allow();
            return EvaluateMainNavigation(pinnedOrigin, rawUri, isRedirected: false);
        }

        if (!TryParseSafeUri(rawUri, allowPercent: true, allowQuery: true, allowFragment: false, out Uri? uri))
        {
            return PolicyDecision.Block("unsafe_resource_uri");
        }

        if (kind == WebResourceKind.WebSocket)
        {
            bool schemeOk = pinnedOrigin.MatchesWebSocketUri(uri) || pinnedOrigin.MatchesHttpUri(uri);
            if (!schemeOk || !string.Equals(uri.AbsolutePath, "/ws", StringComparison.Ordinal))
            {
                return PolicyDecision.Block("untrusted_websocket_target");
            }
            return PolicyDecision.Allow();
        }

        if (!pinnedOrigin.MatchesHttpUri(uri))
        {
            return PolicyDecision.Block("cross_origin_resource");
        }

        return PolicyDecision.Allow();
    }

    public static PolicyDecision EvaluatePermission(PermissionRequestKind kind, HostOrigin pinnedOrigin, string? rawUri)
    {
        ArgumentNullException.ThrowIfNull(pinnedOrigin);
        return PolicyDecision.Block("permission_denied");
    }

    public static PolicyDecision EvaluateDownload(string? rawUri) =>
        PolicyDecision.Block("downloads_disabled");

    public static PolicyDecision EvaluateScriptDialog(string? rawUri) =>
        PolicyDecision.Block("script_dialogs_disabled");

    public static PolicyDecision EvaluateWebMessage(string? rawUri) =>
        PolicyDecision.Block("native_bridge_disabled");

    public static string FormatWindowTitle(HostOrigin? pinnedOrigin, string? documentTitle)
    {
        if (pinnedOrigin is null)
        {
            return "Globe ADE";
        }

        string safeTitle = SanitizeSingleLine(documentTitle, 80);
        if (string.IsNullOrEmpty(safeTitle)
            || string.Equals(safeTitle, "Globe ADE", StringComparison.OrdinalIgnoreCase)
            || safeTitle.Contains("://", StringComparison.Ordinal)
            || safeTitle.Contains("#token", StringComparison.OrdinalIgnoreCase))
        {
            return $"Globe ADE - {pinnedOrigin.Canonical}";
        }

        return $"{safeTitle} - {pinnedOrigin.Canonical}";
    }

    public static string RedactSensitiveText(string? input)
    {
        if (string.IsNullOrEmpty(input))
        {
            return string.Empty;
        }

        string redacted = QueryOrFragmentTokenPattern.Replace(input, "$1[redacted]");
        redacted = HexSecretPattern.Replace(redacted, "[redacted]");
        return SanitizeSingleLine(redacted, 240);
    }

    static bool TryParseSafeUri(
        string? rawUri,
        bool allowPercent,
        bool allowQuery,
        bool allowFragment,
        out Uri uri)
    {
        uri = null!;
        if (string.IsNullOrWhiteSpace(rawUri) || rawUri.Length > 4096)
        {
            return false;
        }

        foreach (char c in rawUri)
        {
            if (c < 0x20 || c == 0x7F || c is '\\' or '@')
            {
                return false;
            }
            if (!allowPercent && c == '%') return false;
            if (!allowQuery && c == '?') return false;
            if (!allowFragment && c == '#') return false;
        }

        if (!Uri.TryCreate(rawUri, UriKind.Absolute, out Uri? parsed))
        {
            return false;
        }

        if (parsed.IsUnc || !string.IsNullOrEmpty(parsed.UserInfo))
        {
            return false;
        }
        if (!allowQuery && !string.IsNullOrEmpty(parsed.Query))
        {
            return false;
        }
        if (!allowFragment && !string.IsNullOrEmpty(parsed.Fragment))
        {
            return false;
        }

        uri = parsed;
        return true;
    }

    static string SanitizeSingleLine(string? value, int maxChars)
    {
        if (string.IsNullOrWhiteSpace(value))
        {
            return string.Empty;
        }

        var builder = new StringBuilder(Math.Min(value.Length, maxChars));
        foreach (char c in value)
        {
            if (builder.Length >= maxChars) break;
            if (char.IsControl(c) || IsBidiOrZeroWidth(c)) continue;
            builder.Append(c);
        }
        return builder.ToString().Trim();
    }

    static bool IsBidiOrZeroWidth(char c) =>
        c is '\u061C' or '\uFEFF'
            or (>= '\u200B' and <= '\u200F')
            or (>= '\u2028' and <= '\u202E')
            or (>= '\u2060' and <= '\u2069');
}
