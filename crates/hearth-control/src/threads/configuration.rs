//! Reload registered agent configuration through an explicit successor.
//! Text remains in the existing private frozen block; the journal holds only
//! tool names, version references and digests. PostgreSQL remains authoritative.
use super::*;

/// A person's request to refresh accepted notes/prompt fragments and published
/// skills. `tools` selects registered implementations; it cannot install code.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReloadConfiguration {
    pub message: String,
    /// Omitted: retain the predecessor's tool selection. Empty: no tools.
    pub tools: Option<Vec<String>>,
    pub turn_id: Option<String>,
}

impl Threads {
    /// Reload between turns, keeping the model, person, machine, memory and
    /// budget. The existing successor lock and authorization are the boundary.
    pub async fn reload_configuration<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
        request: ReloadConfiguration,
    ) -> Result<Thread> {
        let from = self
            .authorized(control, who, id, Action::SetThreadMode)
            .await?;
        self.continue_with_configuration(
            control,
            who,
            from,
            successors::Continuation::Reload(request),
        )
        .await
    }

    /// The configuration is inherited by children and model successors. A
    /// legacy thread has no selection and retains the registered defaults.
    pub(super) async fn configuration_tools(
        &self,
        tx: &impl GenericClient,
        row: &ThreadRow,
    ) -> Result<Vec<String>> {
        let inherited = match row.parent.or(row.origin.predecessor) {
            Some(id) => tx
                .query_opt(
                    "SELECT payload->'configuration' FROM thread_events
                  WHERE thread_id=$1 AND kind='thread.created' ORDER BY seq LIMIT 1",
                    &[&id],
                )
                .await?
                .and_then(|r| r.get::<_, Option<Value>>(0)),
            None => None,
        };
        let registered = self.tool_names();
        #[cfg(feature = "script-exec")]
        let registered = {
            let mut registered = registered;
            registered.extend(
                self.gateway_specs(super::script_gateway::GatewayScope::row(row))
                    .into_iter()
                    .map(|spec| spec.name.into_owned()),
            );
            registered
        };
        let mut names = match &row.origin.configuration_tools {
            Some(names) => names.clone(),
            None => match inherited {
                Some(value) => {
                    let mut names: Vec<String> = serde_json::from_value(value["tools"].clone())
                        .map_err(|_| {
                            Error::Conflict(
                                "the predecessor's configuration tool selection is invalid".into(),
                            )
                        })?;
                    // An inherited selection only narrows: a tool the operator
                    // has since turned off (`integration_run` without a factory)
                    // drops out instead of refusing the successor.
                    names.retain(|name| registered.contains(name));
                    names
                }
                // A Router's tools are never part of an ordinary thread's selection.
                None => registered
                    .iter()
                    .filter(|name| !crate::tools::router::ROUTER_ONLY.contains(&name.as_str()))
                    .cloned()
                    .collect(),
            },
        };
        // A goal run's thread is offered its board tools, and only it.
        if let Some(goal) = &row.origin.goal {
            names.extend(goal.tools().into_iter().map(|s| s.name.into_owned()));
        }
        let goal_tools = row
            .origin
            .goal
            .as_ref()
            .map(|g| g.tools())
            .unwrap_or_default();
        for name in &names {
            if !registered.contains(name) && !goal_tools.iter().any(|s| s.name.as_ref() == name) {
                return Err(Error::Invalid(format!("no registered tool named {name}")));
            }
        }
        names.sort();
        names.dedup();
        Ok(names)
    }

    pub(super) fn configuration_snapshot(
        &self,
        row: &ThreadRow,
        notes: Option<&str>,
        skills: &[Uuid],
        names: Vec<String>,
    ) -> Value {
        let mut specs = self.specs();
        #[cfg(feature = "script-exec")]
        specs.extend(self.gateway_specs(super::script_gateway::GatewayScope::row(row)));
        if crate::skills::has_index(notes) {
            specs.push(tools::skill_spec());
        }
        if let Some(goal) = &row.origin.goal {
            specs.extend(goal.tools());
        }
        specs.retain(|s| names.iter().any(|name| name == s.name.as_ref()));
        #[cfg(feature = "script-exec")]
        self.add_script_tool_types(super::script_gateway::GatewayScope::row(row), &mut specs);
        let mut skills = skills.to_vec();
        skills.sort();
        let mut snapshot = json!({
            "schema_version": 1,
            "tools": names,
            "definitions_sha256": crate::eval::configuration_digest(
                SYSTEM, prompts::VIEW_DOC, &tools::definitions(&specs)
            ),
            "profile_sha256": profile_digest(row.origin.preamble.as_deref(), notes),
            "skills": skills,
        });
        snapshot["sha256"] = json!(hex(&Sha256::digest(snapshot.to_string().as_bytes())));
        snapshot["version"] = json!(row.id);
        snapshot
    }
}
