//! Read-only probes of the explicitly selected, dedicated real Docker daemon.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DockerProbe {
    /// Trusted real-Docker wrapper: `inspect RESOURCE OWNER` maps a resource;
    /// `inspect-id FULL_CONTAINER_ID` probes that exact previously observed ID.
    /// Both return {daemon_id,present,running,container_id?}, never mutate, and
    /// must fail on unsupported requests rather than returning false absence.
    pub docker_probe: Option<PathBuf>,
    pub docker_host: Option<String>,
    #[serde(default = "docker_binary")]
    pub docker_executable: PathBuf,
    #[serde(default = "container_template")]
    pub container_name_template: String,
}
fn docker_binary() -> PathBuf {
    "/usr/bin/docker".into()
}
fn container_template() -> String {
    "{resource}".into()
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Observation {
    pub daemon_id: String,
    pub present: bool,
    pub running: bool,
    pub container_id: Option<String>,
}
impl DockerProbe {
    pub fn validate(&self) {
        if let Some(wrapper) = &self.docker_probe {
            assert!(
                wrapper.is_absolute() && wrapper.is_file(),
                "select an absolute trusted real-Docker probe wrapper"
            );
        } else {
            assert!(
                self.docker_executable.is_absolute(),
                "Docker binary must be absolute"
            );
            assert!(
                self.docker_host
                    .as_ref()
                    .is_some_and(|host| host.starts_with("unix:///")),
                "explicit dedicated Docker unix socket is required; never use ambient Docker configuration"
            );
            assert!(
                self.container_name_template.contains("{resource}")
                    || self.container_name_template.contains("{owner}"),
                "container mapping must include resource or owner identity"
            );
        }
    }
    pub async fn inspect(&self, home: &Path, resource: &str, owner: &str) -> Observation {
        let observation = if let Some(wrapper) = &self.docker_probe {
            let bytes = run(
                wrapper,
                &["inspect".into(), resource.into(), owner.into()],
                home,
            )
            .await;
            serde_json::from_slice::<Observation>(&bytes)
                .expect("real Docker wrapper returns bounded probe evidence")
        } else {
            let (daemon, inventory) = self.inventory(home).await;
            let name = self
                .container_name_template
                .replace("{resource}", resource)
                .replace("{owner}", owner);
            assert!(
                name.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)),
                "container mapping must be a literal Docker name"
            );
            observed(
                daemon,
                inventory
                    .into_iter()
                    .filter(|item| {
                        item["name"]
                            .as_str()
                            .is_some_and(|actual| actual.trim_start_matches('/') == name)
                    })
                    .collect(),
            )
        };
        checked(observation)
    }
    /// Once a real container has been observed, identity—not a mutable name
    /// mapping—establishes whether its actual Docker resource still exists.
    pub async fn inspect_known(&self, home: &Path, container_id: &str) -> Observation {
        assert!(
            full_id(container_id),
            "known Docker identity must be the full container ID"
        );
        let observation = if let Some(wrapper) = &self.docker_probe {
            let bytes = run(wrapper, &["inspect-id".into(), container_id.into()], home).await;
            serde_json::from_slice::<Observation>(&bytes)
                .expect("real Docker wrapper returns exact identity probe evidence")
        } else {
            let (daemon, inventory) = self.inventory(home).await;
            observed(
                daemon,
                inventory
                    .into_iter()
                    .filter(|item| item["id"].as_str() == Some(container_id))
                    .collect(),
            )
        };
        let observation = checked(observation);
        if observation.present {
            assert_eq!(
                observation.container_id.as_deref(),
                Some(container_id),
                "identity probe must not substitute another container"
            );
        }
        observation
    }
    async fn inventory(&self, home: &Path) -> (String, Vec<Value>) {
        let mut prefix = vec![
            "--host".into(),
            self.docker_host
                .clone()
                .expect("explicit dedicated Docker host"),
        ];
        let mut info = prefix.clone();
        info.extend(["info".into(), "--format".into(), "{{json .ID}}".into()]);
        let daemon =
            serde_json::from_slice::<String>(&run(&self.docker_executable, &info, home).await)
                .expect("Docker daemon ID");
        prefix.extend([
            "container".into(),
            "ls".into(),
            "--all".into(),
            "--no-trunc".into(),
            "--format".into(),
            r#"{"id":{{json .ID}},"name":{{json .Names}},"state":{{json .State}}}"#.into(),
        ]);
        let bytes = run(&self.docker_executable, &prefix, home).await;
        let items = std::str::from_utf8(&bytes)
            .unwrap()
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect();
        (daemon, items)
    }
    pub fn description(&self) -> Value {
        json!({"wrapper":self.docker_probe,"host":self.docker_host,"executable":self.docker_executable,"container_name_template":self.container_name_template})
    }
}
fn full_id(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn checked(observation: Observation) -> Observation {
    assert!(
        !observation.daemon_id.is_empty(),
        "probe must identify the dedicated daemon"
    );
    assert!(
        !observation.running || observation.present,
        "absent container cannot be running"
    );
    assert_eq!(
        observation.container_id.is_some(),
        observation.present,
        "present container needs an exact Docker identity"
    );
    if let Some(id) = &observation.container_id {
        assert!(full_id(id), "probe must report a full Docker container ID");
    }
    observation
}
fn observed(daemon_id: String, found: Vec<Value>) -> Observation {
    assert!(found.len() <= 1, "Docker resource identity is ambiguous");
    Observation {
        daemon_id,
        present: !found.is_empty(),
        running: found.first().is_some_and(|item| item["state"] == "running"),
        container_id: found
            .first()
            .map(|item| item["id"].as_str().unwrap().to_owned()),
    }
}
async fn run(executable: &Path, args: &[String], home: &Path) -> Vec<u8> {
    let mut command = tokio::process::Command::new(executable);
    command
        .args(args)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("LANG", "C.UTF-8")
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(20), command.output())
        .await
        .expect("bounded real Docker probe")
        .expect("execute real Docker probe");
    assert!(
        output.status.success(),
        "real Docker probe failed; a command failure is never container absence"
    );
    assert!(
        output.stdout.len() <= 1024 * 1024,
        "bounded Docker evidence"
    );
    output.stdout
}
