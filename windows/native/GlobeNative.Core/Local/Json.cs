using System.Text.Json;
using System.Text.Json.Nodes;

namespace Globe.Native.Local;

/// <summary>Lenient readers for provider JSON. A missing or mistyped field reads as absent.</summary>
static class Json
{
    public static JsonNode? Parse(string line)
    {
        if (string.IsNullOrWhiteSpace(line)) return null;
        try
        {
            return JsonNode.Parse(line);
        }
        catch (Exception ex) when (ex is JsonException or ArgumentException or InvalidOperationException)
        {
            return null;
        }
    }

    public static JsonNode? Get(JsonNode? node, string key) =>
        node is JsonObject obj && obj.TryGetPropertyValue(key, out JsonNode? value) ? value : null;

    public static JsonNode? Get(JsonNode? node, string key, string next) => Get(Get(node, key), next);

    public static string? Str(JsonNode? node) =>
        node is JsonValue value && value.TryGetValue(out string? text) ? text : null;

    public static string? Str(JsonNode? node, string key) => Str(Get(node, key));

    public static string? Str(JsonNode? node, string key, string next) => Str(Get(node, key, next));

    public static bool? Bool(JsonNode? node) =>
        node is JsonValue value && value.TryGetValue(out bool flag) ? flag : null;

    public static IEnumerable<JsonNode> Items(JsonNode? node)
    {
        if (node is not JsonArray array) yield break;
        foreach (JsonNode? item in array)
        {
            if (item is not null) yield return item;
        }
    }

    /// <summary>A short, single-line summary of untrusted text for a label.</summary>
    public static string Brief(string? text, int limit = 300)
    {
        string clean = LocalNames.Printable(text, limit + 1).Replace('\n', ' ').Replace('\t', ' ').Trim();
        if (clean.Length <= limit) return clean;
        int end = limit > 0 && char.IsHighSurrogate(clean[limit - 1]) ? limit - 1 : limit;
        return clean[..end] + "…";
    }
}
