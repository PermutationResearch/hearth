use hearth_control::config::Config;

const BASE: &str = "state_dir = '/tmp/hearth-test'\ndatabase_url = 'fixture'\n";

#[cfg(feature = "script-exec")]
#[test]
fn script_execution_requires_an_explicit_boolean_opt_in() {
    let disabled: Config = toml::from_str(BASE).unwrap();
    assert!(!disabled.script_exec);
    let enabled: Config = toml::from_str(&format!("{BASE}script_exec = true\n")).unwrap();
    assert!(enabled.script_exec);
    assert!(toml::from_str::<Config>(&format!("{BASE}script_exec = 'yes'\n")).is_err());
}

#[cfg(not(feature = "script-exec"))]
#[test]
fn script_execution_setting_is_rejected_without_the_feature() {
    let error = toml::from_str::<Config>(&format!("{BASE}script_exec = true\n")).unwrap_err();
    assert!(error.to_string().contains("unknown field `script_exec`"));
}
