//! Keep the copyable workflow examples in sync with the compiler. This check
//! uses the documentation tree in a full checkout, outside the library tests.
use globe_engine::engine::cli::workflows::Definition;

#[test]
fn guide_examples_compile() {
    for (guide, name) in [
        (include_str!("../../../docs/workflow-cleanup.md"), "fix"),
        (
            include_str!("../../../docs/workflow-issue-triggers.md"),
            "triage",
        ),
    ] {
        let example = guide
            .split("```ts\n")
            .nth(1)
            .and_then(|rest| rest.split("```").next())
            .expect("TypeScript example");
        let definition = Definition::parse(example).expect("valid example in the workflow guide");
        assert_eq!(definition.name, name);
    }
}
