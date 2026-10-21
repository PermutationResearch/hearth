# Each mutant: name, file, old, new, cargo test args, text the run must show.
S = "crates/hearth-control/src/service.rs"
T = "crates/hearth-control/src/service/templates.rs"
M = "crates/hearth-control/migrations/0035_image_templates.sql"
IT = ["--test", "image_templates"]
TEAM = IT + ["only_its_team_lists_a_template_and_creates_machines_from_it"]
GUESS = IT + ["a_private_image_by_name_is_refused_exactly_as_a_missing_one"]
READY = IT + ["a_template_is_placed_only_where_its_build_is_ready"]
TABLES = IT + ["the_template_tables_hold_on_a_fresh_and_an_upgraded_database"]
def red(test):
    return f"test {test[-1]} ... FAILED"
MUTANTS = [
    # The host: a private image only for a create naming its artifact.
    ("host-takes-private-by-name", "crates/hearth-host/src/host.rs",
     "        if image.artifact != req.artifact {",
     "        if false && image.artifact != req.artifact {",
     GUESS, red(GUESS)),
    ("materialized-image-public", "crates/hearth-host/src/host/images.rs",
     "            artifact: artifact.map(str::to_string),",
     "            artifact: artifact.map(str::to_string).filter(|_| false),",
     GUESS, red(GUESS)),
    # What is listed and placed by name.
    ("private-image-listed", S,
     "                .filter(|image| image[\"artifact\"].is_null())",
     "                .filter(|_| true)",
     TEAM, "a private image is not listed"),
    ("host-check-lists-private", S,
     "                    .filter(|i| i[\"artifact\"].is_null())",
     "                    .filter(|_| true)",
     GUESS, "a host check lists public images only"),
    # Templates are the team's, given by instance admins.
    ("template-of-any-team", T,
     "                  WHERE t.team_id = $1 AND t.name = $2",
     "                  WHERE $1::uuid IS NOT NULL AND t.name = $2",
     TEAM, red(TEAM)),
    ("members-give-templates", "crates/hearth-control/src/authz.rs",
     "        | Action::ManageTemplates => subject.local_admin || subject.instance_admin,",
     "        | Action::ManageTemplates => true,",
     TEAM, red(TEAM)),
    ("template-without-its-artifact", S,
     "            request[\"artifact\"] = json!(on.artifact);",
     "            let _ = &on.artifact;",
     TEAM, red(TEAM)),
    # Placed only where it is ready; a host joins only with the same build.
    ("template-placed-anywhere", S,
     "            hosts.retain(|h| ready.iter().any(|t| t.host_id == h.id));",
     "            let _ = ready;",
     READY, red(READY)),
    ("another-build-joins", T,
     "        if receipt.manifest_sha256 != manifest {",
     "        if false && receipt.manifest_sha256 != manifest {",
     READY, red(READY)),
    ("receipt-of-another-artifact-taken", T,
     "            if raw[\"artifact\"] != artifact || raw[\"image\"][\"artifact\"] != artifact {",
     "            if false {",
     IT + ["a_receipt_about_another_artifact_is_not_taken"],
     "test a_receipt_about_another_artifact_is_not_taken ... FAILED"),
    # The tables' rules.
    ("one-artifact-many-templates", M,
     "    PRIMARY KEY (host_id, artifact),",
     "    PRIMARY KEY (host_id, artifact, template_id),",
     READY, red(READY)),
    ("template-twice-on-a-host", M,
     "    PRIMARY KEY (host_id, artifact),\n    UNIQUE (template_id, host_id)",
     "    PRIMARY KEY (host_id, artifact)",
     TABLES, "a template twice on one host was allowed"),
    ("team-removal-cascades", M,
     "    team_id          uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,",
     "    team_id          uuid NOT NULL REFERENCES teams(id) ON DELETE CASCADE,",
     TABLES, "removing a team that has a template was allowed"),
]
