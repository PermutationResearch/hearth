//! Comparison-only AMD SNP CPU transport. Host configuration is never tool input.
use crate::{
    Error, Result,
    models::{Model, ModelConfig, ModelKind, Models, Usage},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf, process::Stdio, sync::Arc};
use tokio::io::AsyncWriteExt;

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub bridge: PathBuf,
    pub routes: Vec<RouteConfig>,
}
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RouteConfig {
    pub model: ModelConfig,
    pub origin: String,
    pub ca_file: PathBuf,
    pub credential_file: PathBuf,
    pub verifier: PathBuf,
    pub measurement: String,
    pub minimum_tcb: String,
    pub minimum_launch_tcb: String,
}

struct Route {
    model: Arc<Model>,
    input: Value,
    binding: Value,
}
pub struct Routes {
    bridge: PathBuf,
    routes: HashMap<String, Route>,
}

impl Routes {
    pub fn from_config(config: &Config) -> Result<Self> {
        if !config.bridge.is_absolute() || config.routes.is_empty() {
            return Err(Error::Invalid(
                "owned SNP needs an absolute bridge and routes".into(),
            ));
        }
        let mut routes = HashMap::new();
        for route in &config.routes {
            let m = &route.model;
            if m.kind != ModelKind::OpenaiCompatible
                || m.key_file.is_some()
                || !route.verifier.is_absolute()
                || !route.ca_file.is_absolute()
                || !route.credential_file.is_absolute()
                || m.max_output_tokens == 0
                || m.timeout_secs == 0
            {
                return Err(Error::Invalid(
                    "invalid owned SNP model or file configuration".into(),
                ));
            }
            let url = reqwest::Url::parse(&route.origin)
                .map_err(|_| Error::Invalid("invalid owned SNP origin".into()))?;
            if url.scheme() != "https"
                || !url.username().is_empty()
                || url.password().is_some()
                || url.path() != "/"
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err(Error::Invalid(
                    "owned SNP requires a trusted HTTPS origin".into(),
                ));
            }
            if route.measurement.len() != 96
                || !route.measurement.bytes().all(|c| c.is_ascii_hexdigit())
                || !valid_tcb(&route.minimum_tcb)
                || !valid_tcb(&route.minimum_launch_tcb)
            {
                return Err(Error::Invalid(
                    "invalid owned SNP measurement or TCB policy".into(),
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let meta = std::fs::symlink_metadata(&route.credential_file)
                    .map_err(|_| Error::Invalid("owned SNP credential unavailable".into()))?;
                if !meta.file_type().is_file() || meta.permissions().mode() & 0o077 != 0 {
                    return Err(Error::Invalid(
                        "owned SNP credential must be a private regular file".into(),
                    ));
                }
            }
            let key = std::fs::read_to_string(&route.credential_file)
                .map_err(|_| Error::Invalid("owned SNP credential unavailable".into()))?;
            let ca = std::fs::read_to_string(&route.ca_file)
                .map_err(|_| Error::Invalid("owned SNP CA unavailable".into()))?;
            let key = key.trim();
            if key.len() < 32 || key.contains(['\r', '\n']) || ca.is_empty() {
                return Err(Error::Invalid("invalid owned SNP credential or CA".into()));
            }
            let models = Models::from_config(std::slice::from_ref(m), None, None)?;
            let model = models
                .get(&m.name)
                .ok_or_else(|| Error::Invalid("owned SNP model unavailable".into()))?;
            let input = json!({"origin":route.origin,"ca":ca,"apiKey":key,"model":m.model,"policy":{"measurement":route.measurement,"minimum_tcb":route.minimum_tcb,"minimum_launch_tcb":route.minimum_launch_tcb},"maxOutputTokens":m.max_output_tokens,"verifierPath":route.verifier});
            let binding = json!({"scope":"amd-sev-snp-cpu", "origin":route.origin, "measurement":route.measurement, "minimum_tcb":route.minimum_tcb, "minimum_launch_tcb":route.minimum_launch_tcb, "transport":crate::secret::sha256_hex(&input.to_string()), "bridge":config.bridge, "route":model.evaluation_binding()});
            if routes
                .insert(
                    m.name.clone(),
                    Route {
                        model,
                        input,
                        binding,
                    },
                )
                .is_some()
            {
                return Err(Error::Invalid("duplicate owned SNP route".into()));
            }
        }
        Ok(Self {
            bridge: config.bridge.clone(),
            routes,
        })
    }
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = self.routes.keys().cloned().collect();
        names.sort();
        names
    }
    pub(crate) fn model(&self, name: &str) -> Option<Arc<Model>> {
        self.routes.get(name).map(|r| r.model.clone())
    }
    pub fn binding(&self, name: &str) -> Option<Value> {
        self.routes.get(name).map(|r| r.binding.clone())
    }
    pub(crate) async fn call(
        &self,
        name: &str,
        system: &str,
        prompt: &str,
    ) -> Result<(String, Usage)> {
        let route = self
            .routes
            .get(name)
            .ok_or_else(|| Error::Denied("owned SNP route unavailable".into()))?;
        let mut child = tokio::process::Command::new(&self.bridge)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| Error::Conflict("owned SNP bridge unavailable".into()))?;
        let input = json!({"config":route.input,"system":system,"prompt":prompt}).to_string();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(route.model.config.timeout_secs),
            async move {
                child
                    .stdin
                    .take()
                    .ok_or_else(|| Error::Conflict("owned SNP bridge unavailable".into()))?
                    .write_all(input.as_bytes())
                    .await
                    .map_err(|_| Error::Conflict("owned SNP bridge failed".into()))?;
                child
                    .wait_with_output()
                    .await
                    .map_err(|_| Error::Conflict("owned SNP bridge failed".into()))
            },
        )
        .await
        .map_err(|_| Error::Conflict("owned SNP bridge timed out".into()))??;
        if !result.status.success() || result.stdout.len() > 2 * 1024 * 1024 {
            return Err(Error::Conflict(
                "owned SNP verification or inference failed".into(),
            ));
        }
        let value: Value = serde_json::from_slice(&result.stdout)
            .map_err(|_| Error::Conflict("invalid owned SNP response".into()))?;
        if value["attestation"]["status"] != "verified"
            || value["attestation"]["scope"] != "cpu"
            || value["attestation"]["transport"] != "encrypted-to-attested-cpu"
            || value["tool_calls"].as_array().is_none_or(|v| !v.is_empty())
        {
            return Err(Error::Conflict("owned SNP verification unavailable".into()));
        }
        let text = value["content"]
            .as_str()
            .ok_or_else(|| Error::Conflict("invalid owned SNP answer".into()))?
            .to_string();
        let usage = &value["usage"];
        let reported = hearth_agent_transport::ProviderUsage {
            input_tokens: usage["prompt_tokens"].as_u64(),
            output_tokens: usage["completion_tokens"].as_u64(),
            cached_input_tokens: usage["prompt_tokens_details"]["cached_tokens"].as_u64(),
            cache_creation_input_tokens: usage["cache_creation_input_tokens"]
                .as_u64()
                .or_else(|| usage["prompt_tokens_details"]["cache_write_tokens"].as_u64()),
            ..Default::default()
        };
        let measured = route
            .model
            .usage(Some(&reported))
            .map_err(Error::Conflict)?;
        Ok((text, measured))
    }
}
fn valid_tcb(value: &str) -> bool {
    value.parse::<u64>().is_ok_and(|n| n > 0) && !value.starts_with('0')
}
