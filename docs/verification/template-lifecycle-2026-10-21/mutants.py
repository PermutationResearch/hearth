# Each mutant: name, file, old, new, cargo test args, text the run must show.
T = "crates/hearth-control/src/service/templates.rs"
IT = ["--test", "image_templates"]
RETIRE = IT + ["a_retired_template_makes_no_new_machines_and_leaves_the_old_ones"]
OFF = IT + ["a_template_comes_off_a_host_dropped_or_no_longer_holding_it"]
BUDGET = ["--test", "thread_properties", "budget_admission_is_the_reference_model_and_its_bound_holds"]
def red(test):
    return f"test {test[-1]} ... FAILED"
MUTANTS = [
    ("members-retire-templates", T,
     "        // Retiring is an instance admin's, as giving is.\n"
     "        self.require(who, Action::ManageTemplates, Target::default())\n            .await?;",
     "        // Retiring is an instance admin's, as giving is.\n        let _ = (who, Action::ManageTemplates);",
     RETIRE, red(RETIRE)),
    ("gone-images-kept", T,
     "            if held.contains(&(image.as_str(), artifact.as_str())) {",
     "            if true || held.contains(&(image.as_str(), artifact.as_str())) {",
     OFF, red(OFF)),
    ("ready-nowhere-unsaid", T,
     "        if hosts.is_empty() {",
     "        if false && hosts.is_empty() {",
     OFF, '{"error":"no host has image "}'),
    # A successor's first call reserves its predecessor's last prompt.
    ("successor-reserves-nothing", "crates/hearth-control/src/threads/run.rs",
     "                  WHERE m.purpose = 'turn' AND m.outcome = 'ok' AND m.input_tokens IS NOT NULL",
     "                  WHERE m.purpose = 'turn' AND m.outcome = 'ok' AND m.input_tokens IS NOT NULL\n"
     "                    AND c.depth = 0",
     BUDGET, red(BUDGET)),
]
