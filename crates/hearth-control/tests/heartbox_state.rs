use hearth_control::heartbox::types::SessionState;
use serde_json::json;

#[test]
fn stored_session_states_are_checked_and_keep_the_wire_names() {
    for name in [
        "creating",
        "initializing",
        "ready",
        "uncertain",
        "destroying",
        "destroyed",
    ] {
        let state: SessionState = serde_json::from_value(json!(name)).unwrap();
        assert_eq!(state.as_str(), name);
        assert_eq!(serde_json::to_value(state).unwrap(), json!(name));
    }
    assert!(serde_json::from_value::<SessionState>(json!("readi")).is_err());
}
