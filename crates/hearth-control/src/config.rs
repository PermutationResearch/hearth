use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::{Error, Result};

/// `/etc/hearth/control.toml`:
///
/// ```toml
/// state_dir = "/var/lib/hearth-control"
/// database_url = "host=/var/run/postgresql dbname=hearth"
/// hearth_host_bin = "/usr/local/bin/hearth-host"   # path on enrolled hosts
/// rpc_timeout_secs = 180
///
/// listen = "127.0.0.1:8080"
/// public_url = "https://hearth.example.org"        # what browsers and the CLI reach
/// session_hours = 12
/// idle_sweep_secs = 60                             # machines stop after idle_stop_minutes
/// usage_sample_secs = 15                           # how often hosts are asked what machines use
/// routine_tick_secs = 15                           # how often due routines fire and teammates take their next ask
/// routine_min_interval_secs = 300                  # routines fire at most this often
/// background_compaction = false                    # summarize idle threads between turns
///
/// [checkpoints]                                     # a disk snapshot at the start of every turn
/// keep = 10                                         # per machine; absent: turns take none
///
/// [render]                                          # html_render pages, drawn with no network
/// socket = "/run/hearth-render/render.sock"         # hearth-render.socket; absent: html_render is not offered
/// timeout_secs = 60                                 # one drawing, per scheme
///
/// [preview]                                         # expose_port previews at <token>.<domain>
/// domain = "preview.hearth.example.org"             # wildcard DNS and TLS; absent: expose_port is not offered
///
/// [tools]
/// debug_adapter = "gdb -q -i=dap"                  # what `debug` runs (DAP on stdio)
/// integration_factory = "node /opt/hearth/tools/hearth-integrations/bin/hearth-integrations.mjs" # optional, on the guest
/// detached_bash = true                             # bash calls survive a restart; default false
/// [tools.lsp]                                      # language servers by file extension
/// rs = "rust-analyzer"                             # (the defaults cover rs, py, go, ts/js, c/c++)
///
/// [oidc]
/// issuer = "https://idp.example.org"
/// client_id = "hearth"
/// client_secret_file = "/etc/hearth/oidc-client-secret"
///
/// [[instance_admins]]
/// subject = "the admin's `sub` at the issuer"
/// ```
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Optional standalone tools; fixed clean image and resource limits.
    #[serde(default)]
    pub heartbox: Option<crate::heartbox::Settings>,
    /// Optional disposable execution; project bindings belong to the installation.
    #[serde(default)]
    pub fleet: Option<crate::fleet::runtime::FleetConfig>,
    /// Optional GitHub Actions runner. Omitted means no session and no machines.
    #[serde(default)]
    pub github_actions: Option<crate::ci::Settings>,
    /// Optional upstream sync: the allowlist of public upstream hosts.
    #[serde(default)]
    pub upstream: Option<crate::upstream::Settings>,
    /// Optional GitHub issue-label trigger. Omitted means no webhook receiver.
    #[serde(default)]
    pub github_issue_trigger: Option<crate::github_issue_trigger::Settings>,
    /// Fixed protocol helper and operator-owned paid data catalog.
    #[serde(default)]
    pub payments: Option<crate::commerce::PaymentsConfig>,
    /// Fixed offline ownership verifier. Absence disables wallet linking.
    #[serde(default)]
    pub wallet_proof: Option<crate::wallets::ProofVerifier>,
    pub state_dir: PathBuf,
    /// Optional PACT personal-agent identity; disabled when omitted.
    pub pact: Option<crate::pact::Config>,
    pub database_url: String,
    /// Where `migrate` connects, as the login that owns the schema. Set it
    /// when `database_url` names a serving login that is only a member of
    /// `hearth_app` (see `docs/operations/database-roles.md`); otherwise
    /// `migrate` uses `database_url`.
    #[serde(default)]
    pub owner_database_url: Option<String>,
    /// Act as this role on every serving connection (`hearth_app`, created by
    /// the operator). Its rights exclude rewriting append-only history, even
    /// through DDL. A session can leave a role it set, so against injected
    /// SQL only a serving login that does not own the schema holds.
    #[serde(default)]
    pub database_role: Option<String>,
    #[serde(default = "default_hearth_host_bin")]
    pub hearth_host_bin: String,
    #[serde(default = "default_rpc_timeout")]
    pub rpc_timeout_secs: u64,
    #[serde(default = "default_listen")]
    pub listen: SocketAddr,
    #[serde(default)]
    pub public_url: Option<String>,
    /// Serving plain HTTP off loopback sends session tokens in the clear.
    /// Only for a network you trust completely; default refuses.
    #[serde(default)]
    pub allow_insecure_http: bool,
    #[serde(default = "default_session_hours")]
    pub session_hours: u32,
    #[serde(default)]
    pub oidc: Option<OidcConfig>,
    #[serde(default)]
    pub instance_admins: Vec<AdminRef>,
    /// How often the idle sweep runs. Machines stop after their own
    /// `idle_stop_minutes` without an open tunnel (default 30).
    #[serde(default = "default_idle_sweep")]
    pub idle_sweep_secs: u64,
    /// How often each host is asked what its machines use now (the
    /// console's live usage). A sample older than three intervals is shown
    /// as none.
    #[serde(default = "default_usage_sample")]
    pub usage_sample_secs: u64,
    /// Serve the web console from this directory instead of the copy built
    /// into the binary (development, or a customised console).
    #[serde(default)]
    pub console_dir: Option<PathBuf>,
    /// Opt in only the console to an embedded wallet provider's fixed CSP.
    #[serde(default)]
    pub console_wallet_provider: Option<crate::console::WalletProvider>,
    /// A file holding the bearer token `/metrics` requires (C14). Without
    /// one, `/metrics` is not served.
    #[serde(default)]
    pub metrics_token_file: Option<PathBuf>,
    /// Models the built-in agent may use (see `models.rs`).
    #[serde(default)]
    pub models: Vec<crate::models::ModelConfig>,
    #[serde(default)]
    pub default_model: Option<String>,
    /// The model that writes thread memory summaries.
    #[serde(default)]
    pub compressor_model: Option<String>,
    /// Isolated evaluation service: every built-in model call needs a live,
    /// identity-bound evaluation token grant. Existing deployments stay off.
    #[serde(default)]
    pub evaluation_only: bool,
    /// Reserved for clone-backed run isolation. Enabling it is refused until
    /// every execution path and the review lifecycle support isolation.
    #[serde(default)]
    pub isolated_runs: bool,
    /// Prices for billing statements; usage is metered either way.
    #[serde(default)]
    pub billing: crate::billing::Prices,
    /// How the control plane reaches a machine's sshd: over the network to
    /// its guest address (`direct`), or through its host's vsock relay
    /// (`host`), which needs no route to the host's guest network.
    #[serde(default)]
    pub guest_route: GuestRoute,
    /// Where new machines go and how host capacity is counted (see
    /// `docs/operations/placement-and-quotas.md`).
    #[serde(default)]
    pub placement: crate::placement::Policy,
    /// Historical redaction's workers (`[redaction]`; see
    /// `docs/plans/historical-redaction.md`).
    #[serde(default)]
    pub redaction: crate::redaction::runs::Settings,
    /// How long a thread's run is leased to this control plane before
    /// another may take it over (renewed while it runs).
    #[serde(default = "default_thread_lease")]
    pub thread_lease_secs: u64,
    /// How often due routines are looked for (T-D16).
    #[serde(default = "default_routine_tick")]
    pub routine_tick_secs: u64,
    /// The shortest time a routine's schedule may leave between firings.
    #[serde(default = "default_routine_min_interval")]
    pub routine_min_interval_secs: u64,
    /// Build an idle thread's pending summaries after each turn, so the
    /// next turn does not wait for them (docs/operations/thread-memory.md).
    #[serde(default)]
    pub background_compaction: bool,
    /// The programs machine tools start, such as language servers by file
    /// extension (`[tools.lsp]`). Defaults to common servers.
    #[serde(default)]
    pub tools: crate::tools::ToolSetup,
    /// A checkpoint of the machine's disk at the start of every turn, and
    /// how many each machine keeps (docs/plans/turn-checkpoints.md). Absent:
    /// turns take none.
    #[serde(default)]
    pub checkpoints: Option<CheckpointsConfig>,
    /// The page renderer `html_render` draws with
    /// (docs/plans/html-render-static-snapshots.md). Absent: the tool is
    /// not offered.
    #[serde(default)]
    pub render: Option<RenderConfig>,
    /// Where `expose_port` previews are served
    /// (docs/plans/machine-aware-tools.md, slice 3). Absent: the tool is
    /// not offered.
    #[serde(default)]
    pub preview: Option<PreviewConfig>,
    /// Where `publish_port` apps are served (`docs/plans/permanent-hosting.md`).
    /// Omitted: the tool is not offered and no published host answers.
    #[serde(default)]
    pub hosting: Option<HostingConfig>,
    #[serde(default)]
    pub watchdog: Option<WatchdogConfig>,
    #[serde(default)]
    pub github_comment_trigger: Option<GithubCommentTrigger>,
    /// The research MCP server `compare_venue_prices` and
    /// `verify_research_run` call (crate::research). Absent: neither tool is
    /// offered.
    #[serde(default)]
    pub research: Option<ResearchConfig>,
    /// Opt-in comparison tool; Sentinel is optional and remains control-plane only.
    #[serde(default)]
    pub comparison: Option<ComparisonConfig>,
}

/// Pull request comments reaching subscribed threads (`docs/plans/router-workers.md`,
/// slice 4b). Omitted: no listener and no new rows.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GithubCommentTrigger {
    /// Only this team's threads hear this repository's comments.
    pub team: String,
    pub repository_id: i64,
    /// The account Hearth posts as, whose own comments wake nothing.
    pub bot_login: String,
    /// The webhook's secret, 16 to 1024 bytes.
    pub secret_file: std::path::PathBuf,
}

/// The watchdog (`docs/plans/router-workers.md`). Omitted: it does not run.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WatchdogConfig {
    /// How long a running thread may record nothing before it counts as stalled.
    pub stall_minutes: u32,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ComparisonConfig {
    #[serde(default)]
    pub sentinel: Option<SentinelConfig>,
    #[serde(default)]
    pub chatgpt_plan: Option<ChatgptPlanConfig>,
    #[serde(default)]
    pub owned_snp: Option<crate::owned_snp::Config>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HostingConfig {
    /// Apps are served at `<name>.<domain>`. Needs wildcard or exact DNS records
    /// pointing at the edge proxy (`deploy/systemd/hearth-edge.service`).
    pub domain: String,
    /// New upstream connections one app may open per minute; an instance gets four
    /// times this. Past it, visitors get a 503. A WebSocket is one connection, while
    /// plain requests mostly reuse pooled ones. Each new connection writes permanent
    /// rows, so raising this raises what an anonymous visitor can write.
    #[serde(default = "default_new_connections_per_minute")]
    pub new_connections_per_minute: std::num::NonZeroU32,
}

fn default_new_connections_per_minute() -> std::num::NonZeroU32 {
    crate::hosting::DEFAULT_NEW_CONNECTIONS_PER_MINUTE
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ChatgptPlanConfig {
    pub store_dir: PathBuf,
    pub host_id: uuid::Uuid,
    pub account_slot: uuid::Uuid,
    pub routes: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SentinelConfig {
    pub url: String,
    pub key_file: PathBuf,
    #[serde(default = "default_sentinel_timeout")]
    pub timeout_secs: u64,
}

fn default_sentinel_timeout() -> u64 {
    10
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResearchConfig {
    /// The server's MCP endpoint: `https`, or `http` to a loopback host.
    pub url: String,
    /// The bearer token, in its own file (mode 0600), never in this config.
    pub token_file: PathBuf,
    /// How long one call may take, handshake included.
    #[serde(default = "default_research_timeout")]
    pub timeout_secs: u64,
    /// Lets plain `http` reach a host that is not loopback, such as a VM's
    /// gateway to its host. Off: such a URL is refused at startup.
    #[serde(default)]
    pub allow_plain_http: bool,
}

fn default_research_timeout() -> u64 {
    45
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PreviewConfig {
    /// Previews are served at `<token>.<domain>`, with `public_url`'s
    /// scheme: it needs wildcard DNS (and a wildcard certificate where TLS
    /// ends) pointing at this control plane.
    pub domain: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RenderConfig {
    /// Where `hearth-render.socket` listens.
    pub socket: PathBuf,
    /// How long one drawing may take before the page is refused.
    #[serde(default = "default_render_timeout")]
    pub timeout_secs: u64,
}

fn default_render_timeout() -> u64 {
    60
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CheckpointsConfig {
    /// The newest this many (1..=100) are kept per machine; older ones are
    /// retired and their snapshots destroyed.
    pub keep: usize,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum GuestRoute {
    #[default]
    Direct,
    Host,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OidcConfig {
    pub issuer: String,
    pub client_id: String,
    /// The secret lives in its own file (mode 0600), never in this config.
    pub client_secret_file: PathBuf,
}

/// An instance admin, by their stable `sub` at the configured issuer. Not
/// by email: emails can be reassigned or unverified.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AdminRef {
    pub subject: String,
}

fn default_hearth_host_bin() -> String {
    "/usr/local/bin/hearth-host".into()
}

fn default_rpc_timeout() -> u64 {
    180
}

fn default_listen() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 8080))
}

fn default_idle_sweep() -> u64 {
    60
}

fn default_usage_sample() -> u64 {
    15
}

fn default_thread_lease() -> u64 {
    30
}

fn default_routine_tick() -> u64 {
    15
}

fn default_routine_min_interval() -> u64 {
    300
}

fn default_session_hours() -> u32 {
    12
}

impl Config {
    pub fn load(path: &Path) -> Result<Config> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::Invalid(format!("cannot read {}: {e}", path.display())))?;
        let config: Config = toml::from_str(&text)
            .map_err(|e| Error::Invalid(format!("{}: {e}", path.display())))?;
        if config.isolated_runs {
            return Err(Error::Invalid(
                "isolated runs are not available: clone-backed execution and review are incomplete"
                    .into(),
            ));
        }
        config.placement.validate()?;
        config.redaction.validate()?;
        config.tools.machine_status.validate()?;
        Ok(config)
    }

    /// The control plane's SSH key for host RPC. Kept outside the database.
    pub fn control_key(&self) -> PathBuf {
        self.state_dir.join("control_ed25519")
    }

    /// The SSH user CA's private key (0600). Machines created by this
    /// control plane trust its public half.
    pub fn user_ca_key(&self) -> PathBuf {
        self.state_dir.join("user_ca_ed25519")
    }

    pub fn known_hosts_dir(&self) -> PathBuf {
        self.state_dir.join("hosts")
    }

    pub fn rpc_timeout(&self) -> Duration {
        Duration::from_secs(self.rpc_timeout_secs)
    }

    /// Refuse configurations that would leak sessions: plain HTTP reachable
    /// from other machines, or a plain-HTTP identity provider off loopback.
    pub fn check_serving(&self) -> Result<(&str, &OidcConfig)> {
        let public_url = self
            .public_url
            .as_deref()
            .ok_or_else(|| Error::Invalid("public_url is required to serve".into()))?;
        let oidc = self
            .oidc
            .as_ref()
            .ok_or_else(|| Error::Invalid("an [oidc] section is required to serve".into()))?;
        if !self.allow_insecure_http {
            if !public_url.starts_with("https://") && !is_loopback_url(public_url) {
                return Err(Error::Invalid(format!(
                    "public_url {public_url} is plain HTTP off loopback; use https (or set allow_insecure_http)"
                )));
            }
            if !self.listen.ip().is_loopback() && !public_url.starts_with("https://") {
                return Err(Error::Invalid(format!(
                    "listening on {} without TLS in front; use https in public_url (or set allow_insecure_http)",
                    self.listen
                )));
            }
            if !oidc.issuer.starts_with("https://") && !is_loopback_url(&oidc.issuer) {
                return Err(Error::Invalid(format!(
                    "OIDC issuer {} is plain HTTP off loopback",
                    oidc.issuer
                )));
            }
        }
        Ok((public_url, oidc))
    }
}

pub fn is_loopback_url(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| {
        u.scheme() == "http"
            && match u.host() {
                Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                _ => false,
            }
    })
}
