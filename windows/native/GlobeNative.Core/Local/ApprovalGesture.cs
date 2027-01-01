namespace Globe.Native.Local;

/// <summary>
/// Decides whether an approval button activation applies to the request on
/// screen. A request can be answered only after it has stayed visible for
/// <see cref="SettleDelay"/>, and never from a pointer or key press that began
/// on an earlier request or came from a repeated key.
/// </summary>
public sealed class ApprovalGesture
{
    public static readonly TimeSpan SettleDelay = TimeSpan.FromMilliseconds(500);

    enum PressState
    {
        None,
        Pressed,
        Invalidated
    }

    PressState pointerState;
    string? pointerKey;
    bool pointerAllow;

    PressState keyState;
    string? keyRequestKey;
    bool keyAllow;

    string? shownKey;
    TimeSpan shownAt;

    public string? ShownKey => shownKey;

    /// <summary>Records the request currently displayed, or null when none is shown.</summary>
    public void Show(string? key, TimeSpan now)
    {
        if (string.Equals(shownKey, key, StringComparison.Ordinal)) return;
        shownKey = key;
        shownAt = now;
        if (pointerState == PressState.Pressed)
        {
            pointerState = PressState.Invalidated;
            pointerKey = null;
        }
        if (keyState == PressState.Pressed)
        {
            keyState = PressState.Invalidated;
            keyRequestKey = null;
        }
    }

    /// <summary>Records the start of a left mouse press on an approval button.</summary>
    public void PointerDown(bool allow)
    {
        if (shownKey is null) return;
        pointerState = PressState.Pressed;
        pointerKey = shownKey;
        pointerAllow = allow;
    }

    /// <summary>Clears an incomplete mouse press that will not produce a click.</summary>
    public void CancelPointer()
    {
        pointerState = PressState.None;
        pointerKey = null;
    }

    /// <summary>Records a fresh, non-repeated keyboard activation press (Space or Enter).</summary>
    public void KeyDown(bool allow)
    {
        pointerState = PressState.None;
        pointerKey = null;
        if (shownKey is null) return;
        keyState = PressState.Pressed;
        keyRequestKey = shownKey;
        keyAllow = allow;
    }

    /// <summary>Marks the current key press as auto-repeated so it cannot answer a request.</summary>
    public void KeyRepeat()
    {
        keyState = PressState.Invalidated;
        keyRequestKey = null;
    }

    /// <summary>Clears an incomplete key press when focus leaves the approval button.</summary>
    public void CancelKey()
    {
        keyState = PressState.None;
        keyRequestKey = null;
    }

    /// <summary>
    /// Returns the request key to answer, or null if the activation must be ignored.
    /// Consumes the pending press state either way.
    /// </summary>
    public string? TryAnswer(bool allow, string? currentPendingKey, bool canAnswer, TimeSpan now)
    {
        PressState pointer = pointerState;
        string? pressedPointerKey = pointerKey;
        bool pressedPointerAllow = pointerAllow;
        pointerState = PressState.None;
        pointerKey = null;

        PressState key = keyState;
        string? pressedKey = keyRequestKey;
        bool pressedKeyAllow = keyAllow;
        keyState = PressState.None;
        keyRequestKey = null;

        if (!canAnswer || shownKey is null || !string.Equals(currentPendingKey, shownKey, StringComparison.Ordinal))
        {
            return null;
        }
        if (now < shownAt || now - shownAt < SettleDelay)
        {
            return null;
        }
        if (pointer == PressState.Invalidated)
        {
            return null;
        }
        if (pointer == PressState.Pressed &&
            (!string.Equals(pressedPointerKey, shownKey, StringComparison.Ordinal) || pressedPointerAllow != allow))
        {
            return null;
        }
        if (key == PressState.Invalidated)
        {
            return null;
        }
        if (key == PressState.Pressed &&
            (!string.Equals(pressedKey, shownKey, StringComparison.Ordinal) || pressedKeyAllow != allow))
        {
            return null;
        }
        return shownKey;
    }
}
