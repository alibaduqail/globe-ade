using System.Globalization;
using System.Net;
using System.Net.Sockets;
using System.Security.Cryptography;
using System.Text;

namespace Globe.Native;

/// <summary>
/// Validated Globe server origin restricted to HTTPS or explicit loopback HTTP.
/// </summary>
public sealed class HostOrigin : IEquatable<HostOrigin>
{
    public const string PairingHintMessage =
        "Enter only the server origin (for example https://host:8443 or http://127.0.0.1:8790). " +
        "Paste your one-time pairing link into Globe's masked pairing field.";

    const string SchemePolicyMessage =
        "Use an https:// origin or a loopback http:// origin (127.0.0.1, localhost, or [::1]).";

    const string LoopbackOnlyMessage =
        "Plain HTTP is allowed only for loopback (127.0.0.1, localhost, or [::1]). Use HTTPS for remote hosts.";

    const string UnsafeHostMessage =
        "Choose a valid hostname or specific IP address. Wildcard, multicast, broadcast, and link-local addresses are not allowed.";

    const int MaxInputLength = 512;

    HostOrigin(string scheme, string host, int port, bool isLoopback)
    {
        Scheme = scheme;
        Host = host;
        Port = port;
        IsLoopback = isLoopback;

        bool isDefaultPort = (scheme == "https" && port == 443) || (scheme == "http" && port == 80);
        Canonical = isDefaultPort ? $"{scheme}://{host}" : $"{scheme}://{host}:{port}";
        RootUri = new Uri(Canonical + "/", UriKind.Absolute);
        WebSocketScheme = scheme == "https" ? "wss" : "ws";

        byte[] digest = SHA256.HashData(Encoding.UTF8.GetBytes(Canonical));
        ProfileKey = Convert.ToHexStringLower(digest.AsSpan(0, 16));
    }

    public string Scheme { get; }
    public string Host { get; }
    public int Port { get; }
    public bool IsLoopback { get; }
    public string Canonical { get; }
    public Uri RootUri { get; }
    public string WebSocketScheme { get; }
    public string ProfileKey { get; }

    public static bool TryParse(string? raw, out HostOrigin? origin, out string error)
    {
        origin = null;
        if (string.IsNullOrWhiteSpace(raw))
        {
            error = SchemePolicyMessage;
            return false;
        }

        string trimmed = raw.Trim();
        if (trimmed.Length > MaxInputLength)
        {
            error = LooksLikePairingInput(trimmed) ? PairingHintMessage : SchemePolicyMessage;
            return false;
        }

        if (LooksLikePairingInput(trimmed))
        {
            error = PairingHintMessage;
            return false;
        }

        foreach (char c in trimmed)
        {
            if (c < 0x21 || c > 0x7E || c is '@' or '\\' or '?' or '#' or '%')
            {
                error = c is '?' or '#' ? PairingHintMessage : SchemePolicyMessage;
                return false;
            }
        }

        int schemeSplit = trimmed.IndexOf("://", StringComparison.Ordinal);
        if (schemeSplit <= 0)
        {
            error = SchemePolicyMessage;
            return false;
        }

        string scheme = trimmed[..schemeSplit].ToLowerInvariant();
        if (scheme is not ("https" or "http"))
        {
            error = SchemePolicyMessage;
            return false;
        }

        string remainder = trimmed[(schemeSplit + 3)..];
        if (remainder.EndsWith('/'))
        {
            remainder = remainder[..^1];
        }
        if (remainder.Length == 0 || remainder.Contains('/'))
        {
            error = PairingHintMessage;
            return false;
        }

        if (!TrySplitHostAndPort(remainder, scheme == "https" ? 443 : 80, out string hostPart, out int port))
        {
            error = UnsafeHostMessage;
            return false;
        }

        if (!TryNormalizeHost(hostPart, out string canonicalHost, out bool isLoopback))
        {
            error = UnsafeHostMessage;
            return false;
        }

        if (scheme == "http" && !isLoopback)
        {
            error = LoopbackOnlyMessage;
            return false;
        }

        origin = new HostOrigin(scheme, canonicalHost, port, isLoopback);
        error = string.Empty;
        return true;
    }

    public bool MatchesHttpUri(Uri? uri)
    {
        return MatchesUri(uri, Scheme);
    }

    public bool MatchesWebSocketUri(Uri? uri)
    {
        return MatchesUri(uri, WebSocketScheme);
    }

    bool MatchesUri(Uri? uri, string expectedScheme)
    {
        if (uri is null || !uri.IsAbsoluteUri || uri.IsUnc)
        {
            return false;
        }
        if (!string.IsNullOrEmpty(uri.UserInfo))
        {
            return false;
        }
        if (!string.Equals(uri.Scheme, expectedScheme, StringComparison.OrdinalIgnoreCase))
        {
            return false;
        }
        if (!string.Equals(uri.Host, Host, StringComparison.OrdinalIgnoreCase))
        {
            return false;
        }
        return uri.Port == Port;
    }

    static bool LooksLikePairingInput(string value)
    {
        if (value.Contains("#token=", StringComparison.OrdinalIgnoreCase)
            || value.Contains("?token=", StringComparison.OrdinalIgnoreCase)
            || value.Contains("/pair", StringComparison.OrdinalIgnoreCase))
        {
            return true;
        }
        return value.Length == 64 && IsHex(value);
    }

    static bool IsHex(string value)
    {
        foreach (char c in value)
        {
            bool hex = (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F');
            if (!hex) return false;
        }
        return true;
    }

    static bool TrySplitHostAndPort(string authority, int defaultPort, out string hostPart, out int port)
    {
        hostPart = string.Empty;
        port = defaultPort;

        if (authority.StartsWith('['))
        {
            int close = authority.IndexOf(']');
            if (close <= 1) return false;

            hostPart = authority[..(close + 1)];
            if (close == authority.Length - 1) return true;
            if (authority[close + 1] != ':') return false;

            return TryParsePort(authority[(close + 2)..], out port);
        }

        int colon = authority.IndexOf(':');
        if (colon < 0)
        {
            hostPart = authority;
            return true;
        }

        if (authority.IndexOf(':', colon + 1) >= 0)
        {
            return false;
        }

        hostPart = authority[..colon];
        return hostPart.Length > 0 && TryParsePort(authority[(colon + 1)..], out port);
    }

    static bool TryParsePort(string text, out int port)
    {
        port = 0;
        if (text.Length is 0 or > 5) return false;
        foreach (char c in text)
        {
            if (c < '0' || c > '9') return false;
        }
        return int.TryParse(text, NumberStyles.None, CultureInfo.InvariantCulture, out port)
            && port is >= 1 and <= 65535;
    }

    static bool TryNormalizeHost(string rawHost, out string canonicalHost, out bool isLoopback)
    {
        canonicalHost = string.Empty;
        isLoopback = false;

        if (rawHost.StartsWith('[') && rawHost.EndsWith(']'))
        {
            string inner = rawHost[1..^1];
            if (inner.Contains('%') || !IPAddress.TryParse(inner, out IPAddress? ip6))
            {
                return false;
            }
            if (ip6.AddressFamily != AddressFamily.InterNetworkV6 || ip6.IsIPv4MappedToIPv6)
            {
                return false;
            }
            if (ip6.Equals(IPAddress.IPv6Any)
                || ip6.Equals(IPAddress.IPv6None)
                || ip6.IsIPv6Multicast
                || ip6.IsIPv6LinkLocal
                || ip6.IsIPv6SiteLocal)
            {
                return false;
            }

            isLoopback = ip6.Equals(IPAddress.IPv6Loopback);
            canonicalHost = $"[{ip6.ToString().ToLowerInvariant()}]";
            return true;
        }

        string lower = rawHost.ToLowerInvariant();
        if (TryParseStrictIPv4(lower, out IPAddress? ip4))
        {
            byte[] bytes = ip4.GetAddressBytes();
            if (ip4.Equals(IPAddress.Any)
                || ip4.Equals(IPAddress.Broadcast)
                || (bytes[0] == 169 && bytes[1] == 254)
                || bytes[0] >= 224)
            {
                return false;
            }

            isLoopback = bytes[0] == 127 && bytes[1] == 0 && bytes[2] == 0 && bytes[3] == 1;
            canonicalHost = ip4.ToString();
            return true;
        }

        if (!IsValidDnsHostname(lower))
        {
            return false;
        }

        isLoopback = lower == "localhost";
        canonicalHost = lower;
        return true;
    }

    static bool TryParseStrictIPv4(string value, out IPAddress ip4)
    {
        ip4 = IPAddress.None;
        string[] parts = value.Split('.');
        if (parts.Length != 4) return false;

        byte[] octets = new byte[4];
        for (int i = 0; i < 4; i++)
        {
            string part = parts[i];
            if (part.Length is 0 or > 3) return false;
            if (part.Length > 1 && part[0] == '0') return false;
            foreach (char c in part)
            {
                if (c < '0' || c > '9') return false;
            }
            if (!byte.TryParse(part, NumberStyles.None, CultureInfo.InvariantCulture, out octets[i]))
            {
                return false;
            }
        }

        ip4 = new IPAddress(octets);
        return true;
    }

    static bool IsValidDnsHostname(string host)
    {
        if (host.Length is 0 or > 253) return false;
        if (host.StartsWith('.') || host.EndsWith('.')) return false;

        string[] labels = host.Split('.');
        if (labels.Length == 1 && host.StartsWith("0x", StringComparison.Ordinal) && IsHex(host[2..]))
        {
            return false;
        }
        foreach (string label in labels)
        {
            if (label.Length is 0 or > 63) return false;
            if (label.StartsWith('-') || label.EndsWith('-')) return false;
            foreach (char c in label)
            {
                bool valid = (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') || c == '-';
                if (!valid) return false;
            }
        }

        string tld = labels[^1];
        bool tldHasAlpha = false;
        foreach (char c in tld)
        {
            if (c >= 'a' && c <= 'z')
            {
                tldHasAlpha = true;
                break;
            }
        }
        return tldHasAlpha;
    }

    public bool Equals(HostOrigin? other) =>
        other is not null && string.Equals(Canonical, other.Canonical, StringComparison.Ordinal);

    public override bool Equals(object? obj) => Equals(obj as HostOrigin);

    public override int GetHashCode() => StringComparer.Ordinal.GetHashCode(Canonical);

    public override string ToString() => Canonical;
}
