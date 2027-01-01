using Globe.Native.Local;

namespace Globe.Native.Tests;

static partial class LocalEngineTests
{
    static Task GestureRegressions(Context context)
    {
        _ = context;
        TimeSpan t0 = TimeSpan.FromSeconds(10);
        TimeSpan settled = t0 + ApprovalGesture.SettleDelay;

        // MouseDown on A, replaced directly by B, release after settle -> ignored.
        var gesture = new ApprovalGesture();
        gesture.Show("A", t0);
        gesture.PointerDown(allow: true);
        gesture.Show("B", t0 + TimeSpan.FromMilliseconds(100));
        Assert(gesture.TryAnswer(allow: true, "B", canAnswer: true, t0 + TimeSpan.FromSeconds(2)) is null,
            "pointer press started on A must not answer replacement B");

        // MouseDown on A, A withdrawn, B shown, release after settle -> ignored.
        gesture = new ApprovalGesture();
        gesture.Show("A", t0);
        gesture.PointerDown(allow: true);
        gesture.Show(null, t0 + TimeSpan.FromMilliseconds(100));
        gesture.Show("B", t0 + TimeSpan.FromMilliseconds(200));
        Assert(gesture.TryAnswer(allow: true, "B", canAnswer: true, t0 + TimeSpan.FromSeconds(2)) is null,
            "pointer press started on A must not answer B after withdrawal");

        // MouseDown on Allow, Click delivered for Deny -> ignored.
        gesture = new ApprovalGesture();
        gesture.Show("A", t0);
        gesture.PointerDown(allow: true);
        Assert(gesture.TryAnswer(allow: false, "A", canAnswer: true, settled) is null,
            "pointer press on Allow must not answer Deny");

        // Matching pointer press on the same request after settle -> allowed.
        gesture = new ApprovalGesture();
        gesture.Show("A", t0);
        gesture.PointerDown(allow: true);
        Assert(gesture.TryAnswer(allow: true, "A", canAnswer: true, settled) == "A",
            "matching pointer press after settle must answer A");

        // Re-drawing the same request keeps shownAt and the in-flight pointer press.
        gesture = new ApprovalGesture();
        gesture.Show("A", t0);
        gesture.PointerDown(allow: false);
        gesture.Show("A", t0 + TimeSpan.FromMilliseconds(400));
        Assert(gesture.TryAnswer(allow: false, "A", canAnswer: true, settled) == "A",
            "redrawing the same request must not reset settle time or drop the press");

        // Immediate click/key/invoke right after showing B -> ignored until SettleDelay elapses.
        gesture = new ApprovalGesture();
        gesture.Show("B", t0);
        gesture.KeyDown(allow: true);
        Assert(gesture.TryAnswer(allow: true, "B", canAnswer: true, t0 + TimeSpan.FromMilliseconds(100)) is null,
            "immediate keyboard activation on B must be ignored");
        Assert(gesture.TryAnswer(allow: true, "B", canAnswer: true, settled - TimeSpan.FromMilliseconds(1)) is null,
            "activation just before SettleDelay must be ignored");
        Assert(gesture.TryAnswer(allow: true, "B", canAnswer: true, settled) == "B",
            "mnemonic or screen reader activation after SettleDelay must answer B");

        // Space/Enter held down on A, replaced by B, released after settle -> ignored.
        gesture = new ApprovalGesture();
        gesture.Show("A", t0);
        gesture.KeyDown(allow: true);
        gesture.Show("B", t0 + TimeSpan.FromMilliseconds(100));
        Assert(gesture.TryAnswer(allow: true, "B", canAnswer: true, t0 + TimeSpan.FromSeconds(2)) is null,
            "key press started on A must not answer replacement B");

        // Auto-repeated key press -> ignored.
        gesture = new ApprovalGesture();
        gesture.Show("A", t0);
        gesture.KeyDown(allow: true);
        gesture.KeyRepeat();
        Assert(gesture.TryAnswer(allow: true, "A", canAnswer: true, settled) is null,
            "repeated key press must not answer A");

        // Fresh keyboard press after settle works, including after an earlier invalidated pointer press.
        gesture = new ApprovalGesture();
        gesture.Show("A", t0);
        gesture.PointerDown(allow: true);
        gesture.Show(null, t0 + TimeSpan.FromMilliseconds(50));
        gesture.Show("B", t0 + TimeSpan.FromMilliseconds(100));
        gesture.KeyDown(allow: false);
        Assert(gesture.TryAnswer(allow: false, "B", canAnswer: true, t0 + TimeSpan.FromSeconds(2)) == "B",
            "fresh keyboard press on B after settle must work after an earlier withdrawn prompt");

        // Cancelled pointer (released outside button) leaves keyboard/UIA activation working.
        gesture = new ApprovalGesture();
        gesture.Show("A", t0);
        gesture.PointerDown(allow: true);
        gesture.CancelPointer();
        Assert(gesture.TryAnswer(allow: true, "A", canAnswer: true, settled) == "A",
            "cancelled pointer press must not block later accessible activation");

        // Cancelled key (focus left button) leaves mnemonic/UIA activation working.
        gesture = new ApprovalGesture();
        gesture.Show("A", t0);
        gesture.KeyDown(allow: true);
        gesture.CancelKey();
        Assert(gesture.TryAnswer(allow: true, "A", canAnswer: true, settled) == "A",
            "cancelled key press must not block later accessible activation");

        // Stopping / disabled state or changed pending key in the engine -> ignored.
        gesture = new ApprovalGesture();
        gesture.Show("A", t0);
        gesture.PointerDown(allow: true);
        Assert(gesture.TryAnswer(allow: true, "A", canAnswer: false, settled) is null,
            "activation while stopping or disabled must be ignored");
        gesture.PointerDown(allow: true);
        Assert(gesture.TryAnswer(allow: true, "B", canAnswer: true, settled) is null,
            "activation must be ignored if the engine replaced the pending request before redraw");

        // Non-monotonic timestamp before shownAt -> ignored.
        gesture = new ApprovalGesture();
        gesture.Show("A", t0);
        Assert(gesture.TryAnswer(allow: true, "A", canAnswer: true, t0 - TimeSpan.FromMilliseconds(1)) is null,
            "timestamp earlier than shownAt must be ignored");

        return Task.CompletedTask;
    }
}
