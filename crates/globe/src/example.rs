//! Local, read-only content for exercising the transcript before a session is connected.

use crate::transcript::Block;

pub fn conversation() -> Vec<Block> {
    use Block as B;
    vec![
        B::prompt(
            "Event names",
            "Switch the event names to dotted notation. Can we still open traces from older builds?",
        ),
        B::reply(
            "Claude",
            "Yes. I’ll keep the numeric IDs stable and accept both spellings in the reader. That way tool_spawn and tool.spawn resolve to the same event.",
        ),
        B::code(
            "src/events.rs",
            r#"impl Label {
    pub fn from_wire(key: &str) -> Option<&'static Self> {
-       LABELS.iter().find(|l| l.wire == key)
+       LABELS.iter().find(|label| {
+           label.wire == key || label.legacy == key
+       })
    }
}"#,
        ),
        B::text(
            "The writer always emits the dotted name, even when the input came from an old recording.",
        ),
        B::result("Updated the reader and writer in src/events.rs"),
        B::prompt(
            "Stable IDs",
            "Show me what happens to the IDs for tool events.",
        ),
        B::reply(
            "Claude",
            "The four tool events keep IDs 121 through 124. Both names live next to each other in the registry so we can check for collisions in one place.",
        ),
        B::code(
            "src/registry.rs",
            r#"pub const TOOLS: &[Label] = &[
    Label::new(121, "tool.spawn",  "tool_spawn"),
    Label::new(122, "tool.stdout", "tool_stdout"),
    Label::new(123, "tool.stderr", "tool_stderr"),
    Label::new(124, "tool.exit",   "tool_exit"),
];"#,
        ),
        B::text(
            "Reading an event by ID still uses the sorted numeric column. There’s no string conversion in that path.",
        ),
        B::code(
            "src/events.rs",
            r#"pub fn from_id(id: u16) -> Option<&'static Self> {
    let index = LABELS
        .binary_search_by_key(&id, |label| label.id)
        .ok()?;

    LABELS.get(index)
}"#,
        ),
        B::prompt(
            "Mixed recordings",
            "What if a session has both spellings? Make sure they end up in one counter.",
        ),
        B::reply(
            "Claude",
            "I found a second lookup in the replay summary. It counted the raw string, so a session spanning the migration showed two rows for one operation.",
        ),
        B::code(
            "src/replay.rs",
            r#"impl Summary {
    pub fn record(&mut self, key: &str) {
-       *self.counts.entry(key.to_owned()).or_default() += 1;
+       match Label::from_wire(key) {
+           Some(label) => {
+               *self.counts.entry(label.id).or_default() += 1;
+           }
+           None => self.unknown += 1,
+       }
    }
}"#,
        ),
        B::text(
            "The summary now counts by ID. It tracks unknown events separately without holding on to the original text.",
        ),
        B::result("Updated src/replay.rs"),
        B::prompt(
            "Replay tests",
            "Add a regression test for that case and run the replay suite.",
        ),
        B::reply(
            "Claude",
            "I used a short recording that crosses the format change midway through a tool call.",
        ),
        B::code(
            "tests/replay.rs",
            r#"#[test]
fn mixed_names_share_a_counter() {
    let mut summary = Summary::default();
    for key in ["tool_spawn", "tool.stdout", "tool.spawn"] {
        summary.record(key);
    }

    assert_eq!(summary.count(121), 2);
    assert_eq!(summary.count(122), 1);
    assert_eq!(summary.unknown, 0);
}"#,
        ),
        B::code(
            "cargo test --test replay",
            "running 6 tests
ok  replay::opens_old_recording
ok  replay::opens_new_recording
ok  replay::mixed_names_share_a_counter
ok  replay::keeps_stable_ids
ok  replay::counts_unknown_events
ok  replay::writes_dotted_names

6 passed · 0 failed · 0 ignored",
        ),
        B::text(
            "All six replay tests passed. The mixed recording produced two spawns and one output event.",
        ),
        B::prompt(
            "Export format",
            "Will exporting an old recording change its timestamps or the order of the events?",
        ),
        B::reply(
            "Claude",
            "Only the names change. The exporter walks the original sequence and copies the timestamp and payload directly.",
        ),
        B::code(
            "src/export.rs",
            r#"for event in recording.events() {
    let label = Label::from_id(event.id)?;
    writer.write(Event {
        name: label.wire,
        timestamp: event.timestamp,
        sequence: event.sequence,
        payload: &event.payload,
    })?;
}"#,
        ),
        B::text(
            "I compared the original recording with a fresh export, including two events that share a timestamp.",
        ),
        B::code(
            "Replay comparison",
            "Event count         1,284 / 1,284
Sequence            identical
Timestamps          identical
Payloads            identical

Names normalized    326",
        ),
        B::result("Verified the round trip"),
        B::prompt(
            "Migration notes",
            "Leave a short migration note for anyone using the trace viewer.",
        ),
        B::reply(
            "Claude",
            "Open the trace as usual. The viewer groups legacy names like tool_spawn with their new spelling, tool.spawn. Your original recording stays untouched.",
        ),
        B::text(
            "New exports use dotted names. If you filter by event name outside the viewer, update those filters before switching to the new exporter.",
        ),
        B::result("Added a compatibility note to docs/traces.md"),
    ]
}
