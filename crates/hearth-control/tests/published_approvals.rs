use hearth_control::tools::{self, Admission};
use serde_json::json;

#[test]
fn published_approval_table_matches_the_tool_inventory() {
    let doc = include_str!("../../../docs/operations/approvals.md");
    let actual = doc
        .lines()
        .filter(|line| line.starts_with("| `"))
        .collect::<Vec<_>>();
    let specs = tools::published_approvals();
    let expected = specs
        .iter()
        .map(|spec| {
            let verdict = |mode| match tools::decide(spec, mode, &json!({}), &[]) {
                Admission::Run => "runs",
                Admission::Wait(_) => "waits",
                Admission::Refuse(_) => unreachable!(),
            };
            format!(
                "| `{}` | {} | {} | {} | {} |",
                spec.name,
                spec.class.as_str(),
                spec.changes,
                verdict("auto"),
                verdict("ask")
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        actual, expected,
        "approval documentation differs from the tool inventory"
    );
    for pair in specs.windows(2) {
        assert_ne!(
            pair[0].name, pair[1].name,
            "duplicate tool name in the published inventory"
        );
    }
}
