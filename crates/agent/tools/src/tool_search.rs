//! Deferred-tool discovery with BM25 `tool_search` — nanocodex adoption
//! Phase 6, bead `hsm-nanocodex-mcp-tool-search-ls8`.
//!
//! ## Provenance (Apache-2.0 §4)
//!
//! Derived from nanocodex `crates/nanocodex-mcp/src/catalog.rs` and the
//! `tool_search` subset of `crates/nanocodex-mcp/src/lib.rs`, pinned at commit
//! `81386c9885c96c91fba235d634e391b198e660f1`
//! (<https://github.com/gakonst/nanocodex>, `MIT OR Apache-2.0`,
//! Copyright (c) 2026 Nanocodex Contributors). Vendored reference source
//! lives at `third_party/nanocodex/`; see its `PROVENANCE.md`.
//!
//! **Modifications from upstream:**
//! - **Sans-transport.** Upstream's catalog owns rmcp clients, per-server
//!   background handshakes, call timeouts, and an async discovery wait. Here
//!   the catalog is a pure registry: the embedder performs discovery on
//!   whatever governed transport it has and feeds results in through
//!   [`DeferredCatalog::complete_server`]. Entries carry metadata only — no
//!   client handle. MCP transports arrive in a later arc.
//! - **Self-contained BM25.** Upstream scores with the external `bm25` crate
//!   (English analyzer with stemming). Here a dependency-free Okapi BM25
//!   (`k1 = 1.2`, `b = 0.75`, lowercase alphanumeric tokenizer, no stemming)
//!   keeps this crate light; ranking semantics are pinned by tests rather
//!   than by upstream's exact scores.
//! - Entry construction takes plain metadata fields instead of an
//!   `rmcp::model::Tool`.
//!
//! Ported faithfully: canonical `mcp__<server>__<tool>` naming and its
//! character normalization; the name-collision-after-normalization failure
//! semantics (recorded per server, first entry wins); search-text composition
//! (canonical name, server, remote name, title, description, sorted property
//! keys); the missing-`properties` schema fix-up and the MCP output-schema
//! wrapper; deferred activation (only searched-and-matched tools become
//! callable; `available_definitions` lists active tools only); the search
//! limits (default 8, cap 32) and empty-query/zero-limit refusals; the
//! `SearchResponse` wire shape including `pending_servers` and
//! `failed_servers`; and the `tool_search` definition schema and description
//! format.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::ToolDefinition;

/// Upstream `TOOL_SEARCH_NAME`.
pub const TOOL_SEARCH_NAME: &str = "tool_search";

const DEFAULT_SEARCH_LIMIT: usize = 8;
const MAX_SEARCH_LIMIT: usize = 32;
const CODE_MODE_BASE_TOOL_COUNT: usize = 3;
const MAX_DEFERRED_ACTIVE_TOOLS: usize = crate::MAX_MODEL_VISIBLE_TOOLS - CODE_MODE_BASE_TOOL_COUNT;

// ---------------------------------------------------------------------------
// Entries
// ---------------------------------------------------------------------------

/// One deferred tool's metadata (upstream `ToolEntry`, sans client/timeout).
#[derive(Clone, Debug)]
pub struct DeferredToolEntry {
    pub canonical_name: String,
    pub server_name: String,
    pub remote_name: String,
    pub definition: ToolDefinition,
    search_text: String,
}

impl DeferredToolEntry {
    /// Builds an entry from discovered tool metadata, mirroring upstream's
    /// construction: canonical naming, `properties` fix-up, the MCP result
    /// wrapper as the output schema, and the search-text composition.
    #[must_use]
    pub fn new(
        server_name: &str,
        remote_name: &str,
        title: Option<&str>,
        description: &str,
        input_schema: &Map<String, Value>,
        output_schema: Option<&Map<String, Value>>,
    ) -> Self {
        let canonical_name = canonical_tool_name(server_name, remote_name);
        let mut input_schema = input_schema.clone();
        if input_schema.get("properties").is_none_or(Value::is_null) {
            input_schema.insert("properties".to_owned(), Value::Object(Map::new()));
        }
        let definition = ToolDefinition::function(
            canonical_name.clone(),
            description.to_owned(),
            Value::Object(input_schema.clone()),
        )
        .with_output_schema(json!({
            "type": "object",
            "properties": {
                "content": { "type": "array", "items": { "type": "object" } },
                "structuredContent": output_schema
                    .map_or_else(|| json!({}), |schema| Value::Object(schema.clone())),
                "isError": { "type": "boolean" },
                "_meta": { "type": "object" }
            },
            "required": ["content"],
            "additionalProperties": false
        }));
        let mut properties = input_schema
            .get("properties")
            .and_then(Value::as_object)
            .map(|properties| properties.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        properties.sort();
        let search_text = [
            canonical_name.as_str(),
            server_name,
            remote_name,
            title.unwrap_or_default(),
            description,
            &properties.join(" "),
        ]
        .join(" ");
        Self {
            canonical_name,
            server_name: server_name.to_owned(),
            remote_name: remote_name.to_owned(),
            definition,
            search_text,
        }
    }

    /// Builds an on-demand entry for a native in-process tool while
    /// preserving its exact registered name. Discovery and execution
    /// authorization remain separate: search only activates its schema.
    #[must_use]
    pub fn native(definition: ToolDefinition) -> Self {
        let canonical_name = definition.name.clone();
        let properties = definition
            .parameters
            .get("properties")
            .and_then(Value::as_object)
            .map(|properties| properties.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        let search_text = [
            canonical_name.as_str(),
            "native",
            definition.description.as_str(),
            &properties.join(" "),
        ]
        .join(" ");
        Self {
            canonical_name: canonical_name.clone(),
            server_name: "native".to_owned(),
            remote_name: canonical_name,
            definition,
            search_text,
        }
    }

    fn summary(&self) -> SearchTool {
        SearchTool {
            name: self.canonical_name.clone(),
            server: self.server_name.clone(),
            tool: self.remote_name.clone(),
            description: self.definition.description.clone(),
            input_schema: self.definition.parameters.clone(),
        }
    }
}

/// Canonical `mcp__<server>__<tool>` name (upstream `canonical_tool_name`).
#[must_use]
pub fn canonical_tool_name(server_name: &str, tool_name: &str) -> String {
    format!(
        "mcp__{}__{}",
        normalize_name(server_name),
        normalize_name(tool_name)
    )
}

fn normalize_name(name: &str) -> String {
    name.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '_' | '-') {
                character
            } else {
                '_'
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Catalog
// ---------------------------------------------------------------------------

/// Search response returned to the model (upstream `SearchResponse`).
#[derive(Debug, Serialize)]
pub struct SearchResponse {
    pub tools: Vec<SearchTool>,
    pub pending_servers: usize,
    pub failed_servers: BTreeMap<String, String>,
}

/// One search hit (upstream `SearchTool`).
#[derive(Debug, Serialize)]
pub struct SearchTool {
    pub name: String,
    pub server: String,
    pub tool: String,
    pub description: String,
    pub input_schema: Value,
}

/// Deferred-tool catalog (upstream `ProviderState`/`Catalog`, sans
/// transport). Tools stay out of the prompt until a `tool_search` matches
/// them; only matched (activated) tools are callable.
#[derive(Debug, Default)]
pub struct DeferredCatalog {
    entries: BTreeMap<String, Arc<DeferredToolEntry>>,
    // Ordered so the model-visible tool list, and therefore the request
    // bytes and cache prefix, are identical across processes and replays.
    active: BTreeSet<String>,
    failures: BTreeMap<String, String>,
    pending_servers: usize,
    index: Option<Bm25Index>,
}

impl DeferredCatalog {
    /// A catalog expecting discovery results from `server_count` servers.
    #[must_use]
    pub fn new(server_count: usize) -> Self {
        Self {
            pending_servers: server_count,
            ..Self::default()
        }
    }

    /// Records one server's discovery outcome (upstream `complete_server`):
    /// a canonical-name collision is recorded as that server's failure and
    /// the first entry wins; any outcome invalidates the search index and
    /// decrements the pending count.
    pub fn complete_server(
        &mut self,
        server_name: &str,
        result: Result<Vec<DeferredToolEntry>, String>,
    ) {
        match result {
            Ok(entries) => self.insert_entries(server_name, entries, "MCP tool name"),
            Err(error) => {
                self.failures.insert(server_name.to_owned(), error);
            }
        }
        self.index = None;
        self.pending_servers = self.pending_servers.saturating_sub(1);
    }

    /// Adds metadata from an in-process/static source without changing the
    /// count of outstanding remote discovery handshakes.
    pub fn insert_static_source(&mut self, source_name: &str, entries: Vec<DeferredToolEntry>) {
        self.insert_entries(source_name, entries, "tool name");
        self.index = None;
    }

    fn insert_entries(
        &mut self,
        source_name: &str,
        entries: Vec<DeferredToolEntry>,
        collision_subject: &str,
    ) {
        for entry in entries {
            if self.entries.contains_key(&entry.canonical_name) {
                self.failures.insert(
                    source_name.to_owned(),
                    format!(
                        "{collision_subject} collision after normalization: `{}`",
                        entry.canonical_name
                    ),
                );
                continue;
            }
            self.entries
                .insert(entry.canonical_name.clone(), Arc::new(entry));
        }
    }

    /// BM25 search over deferred tools; matches become ACTIVE (callable).
    ///
    /// # Errors
    ///
    /// Upstream's refusals: empty query, zero limit.
    pub fn search(&mut self, query: &str, limit: Option<usize>) -> Result<SearchResponse, String> {
        let query = query.trim();
        if query.is_empty() {
            return Err("query must not be empty".to_owned());
        }
        let limit = limit.unwrap_or(DEFAULT_SEARCH_LIMIT);
        if limit == 0 {
            return Err("limit must be greater than zero".to_owned());
        }
        if self.index.is_none() {
            self.index = Some(Bm25Index::new(self.entries.values().cloned()));
        }
        let limit = limit.min(MAX_SEARCH_LIMIT);
        // A provider that already knows an exact registered name must be able
        // to activate that tool deterministically. BM25 remains the fallback
        // for natural-language discovery, but shared name tokens must not
        // displace the exact tool when the caller asks for only one result.
        let exact = self.entries.get(query).cloned();
        let exact_name = exact.as_ref().map(|entry| entry.canonical_name.as_str());
        let mut selected = exact.iter().cloned().collect::<Vec<_>>();
        let remaining = limit.saturating_sub(selected.len());
        if remaining > 0 {
            selected.extend(self.index.as_ref().map_or_else(Vec::new, |index| {
                index
                    .search(query, limit)
                    .into_iter()
                    .filter(|entry| exact_name != Some(entry.canonical_name.as_str()))
                    .take(remaining)
                    .collect()
            }));
        }
        let mut exposed = Vec::new();
        for entry in selected {
            if self.active.contains(&entry.canonical_name)
                || self.active.len() < MAX_DEFERRED_ACTIVE_TOOLS
            {
                self.active.insert(entry.canonical_name.clone());
                exposed.push(entry);
            }
        }
        Ok(SearchResponse {
            tools: exposed.iter().map(|entry| entry.summary()).collect(),
            pending_servers: self.pending_servers,
            failed_servers: self.failures.clone(),
        })
    }

    /// Definitions of ACTIVE tools only — the deferred-prompt contract: a
    /// tool that was never matched by a search stays out of the prompt.
    #[must_use]
    pub fn available_definitions(&self) -> Vec<ToolDefinition> {
        self.active
            .iter()
            .filter_map(|name| self.entries.get(name))
            .map(|entry| entry.definition.clone())
            .collect()
    }

    /// Resolves a tool for dispatch ONLY if a search activated it.
    #[must_use]
    pub fn active_entry(&self, name: &str) -> Option<Arc<DeferredToolEntry>> {
        self.active
            .contains(name)
            .then(|| self.entries.get(name).cloned())
            .flatten()
    }

    #[must_use]
    pub fn pending_servers(&self) -> usize {
        self.pending_servers
    }
}

// ---------------------------------------------------------------------------
// tool_search definition (faithful schema + description format)
// ---------------------------------------------------------------------------

/// `tool_search` arguments (upstream `SearchInput`).
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SearchInput {
    pub query: String,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Builds the compact `tool_search` definition that represents ALL deferred
/// tools in the initial prompt (upstream `McpSearch::definition` +
/// `search_description`). `sources` are `(server_name, Option<description>)`.
#[must_use]
pub fn tool_search_definition(sources: &[(String, Option<String>)]) -> ToolDefinition {
    let listed = sources
        .iter()
        .map(|(name, description)| match description.as_deref() {
            Some(description) => format!("- {}: {}", name, description.trim()),
            None => format!("- {name}"),
        })
        .collect::<Vec<_>>()
        .join("\n");
    let description = format!(
        "# MCP tool discovery\n\nSearches deferred MCP tool metadata with BM25 and activates matching tools for Code Mode. MCP handshakes and tools/list start only on the first valid, explicitly admitted search. Search before using an MCP tool; returned names can be called as `tools[name](arguments)` in the same or a later exec cell.\n\nConfigured sources:\n{listed}"
    );
    ToolDefinition::function(
        TOOL_SEARCH_NAME,
        description,
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Search query for deferred MCP tools."
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 32,
                    "description": "Maximum number of tools to return. Defaults to 8."
                }
            },
            "required": ["query"],
            "additionalProperties": false
        }),
    )
}

// ---------------------------------------------------------------------------
// Self-contained Okapi BM25 (modification: replaces the external `bm25` crate)
// ---------------------------------------------------------------------------

const BM25_K1: f64 = 1.2;
const BM25_B: f64 = 0.75;

#[derive(Debug)]
struct Bm25Index {
    entries: Vec<Arc<DeferredToolEntry>>,
    /// Per-document term frequencies, parallel to `entries`.
    term_frequencies: Vec<HashMap<String, usize>>,
    document_lengths: Vec<usize>,
    average_length: f64,
    /// Document frequency per term.
    document_frequencies: HashMap<String, usize>,
}

fn tokenize(text: &str) -> Vec<String> {
    text.split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

impl Bm25Index {
    fn new(entries: impl IntoIterator<Item = Arc<DeferredToolEntry>>) -> Self {
        let entries: Vec<_> = entries.into_iter().collect();
        let mut term_frequencies = Vec::with_capacity(entries.len());
        let mut document_lengths = Vec::with_capacity(entries.len());
        let mut document_frequencies: HashMap<String, usize> = HashMap::new();
        for entry in &entries {
            let tokens = tokenize(&entry.search_text);
            document_lengths.push(tokens.len());
            let mut frequencies: HashMap<String, usize> = HashMap::new();
            for token in tokens {
                *frequencies.entry(token).or_insert(0) += 1;
            }
            for term in frequencies.keys() {
                *document_frequencies.entry(term.clone()).or_insert(0) += 1;
            }
            term_frequencies.push(frequencies);
        }
        let average_length = if document_lengths.is_empty() {
            0.0
        } else {
            #[expect(
                clippy::cast_precision_loss,
                reason = "BM25 requires f64 ratios; an in-memory corpus cannot approach f64's exact integer limit"
            )]
            {
                document_lengths.iter().sum::<usize>() as f64 / document_lengths.len() as f64
            }
        };
        Self {
            entries,
            term_frequencies,
            document_lengths,
            average_length,
            document_frequencies,
        }
    }

    #[expect(
        clippy::cast_precision_loss,
        reason = "BM25 is defined over f64 values; in-memory document counts remain exactly representable"
    )]
    fn score(&self, document: usize, query_terms: &[String]) -> f64 {
        let document_count = self.entries.len() as f64;
        let length = self.document_lengths[document] as f64;
        let mut score = 0.0;
        for term in query_terms {
            let Some(&frequency) = self.term_frequencies[document].get(term) else {
                continue;
            };
            let document_frequency = self
                .document_frequencies
                .get(term)
                .copied()
                .unwrap_or_default() as f64;
            // Okapi IDF with the +1 shift so scores stay positive.
            let idf = ((document_count - document_frequency + 0.5) / (document_frequency + 0.5)
                + 1.0)
                .ln();
            let frequency = frequency as f64;
            let normalized = frequency * (BM25_K1 + 1.0)
                / (frequency
                    + BM25_K1 * (1.0 - BM25_B + BM25_B * length / self.average_length.max(1.0)));
            score += idf * normalized;
        }
        score
    }

    fn search(&self, query: &str, limit: usize) -> Vec<Arc<DeferredToolEntry>> {
        let query_terms = tokenize(query);
        if query_terms.is_empty() {
            return Vec::new();
        }
        let mut scored: Vec<(usize, f64)> = (0..self.entries.len())
            .map(|document| (document, self.score(document, &query_terms)))
            .filter(|(_, score)| *score > 0.0)
            .collect();
        // Stable order: descending score, ties by catalog (BTreeMap) order.
        scored.sort_by(|left, right| {
            right
                .1
                .partial_cmp(&left.1)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        scored
            .into_iter()
            .take(limit)
            .map(|(document, _)| Arc::clone(&self.entries[document]))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(
        server: &str,
        tool: &str,
        description: &str,
        properties: &[&str],
    ) -> DeferredToolEntry {
        let mut schema = Map::new();
        schema.insert("type".to_owned(), Value::String("object".to_owned()));
        let mut props = Map::new();
        for property in properties {
            props.insert((*property).to_owned(), json!({"type": "string"}));
        }
        schema.insert("properties".to_owned(), Value::Object(props));
        DeferredToolEntry::new(server, tool, None, description, &schema, None)
    }

    #[test]
    fn canonical_names_are_stable_and_javascript_safe() {
        // Upstream's exact test case.
        assert_eq!(
            canonical_tool_name("Google Drive", "files/search"),
            "mcp__Google_Drive__files_search"
        );
    }

    #[test]
    fn entry_construction_fixes_missing_properties_and_wraps_output_schema() {
        let empty = Map::new();
        let built = DeferredToolEntry::new("docs", "lookup", None, "Look up docs", &empty, None);
        assert_eq!(built.definition.parameters["properties"], json!({}));
        let output = built.definition.output_schema.as_ref().unwrap();
        assert_eq!(output["required"], json!(["content"]));
        assert_eq!(output["properties"]["isError"], json!({"type": "boolean"}));
    }

    #[test]
    fn collision_after_normalization_is_recorded_and_first_entry_wins() {
        let mut catalog = DeferredCatalog::new(2);
        catalog.complete_server("alpha", Ok(vec![entry("srv", "do/it", "first tool", &[])]));
        // `do.it` normalizes to the same canonical name as `do/it`.
        catalog.complete_server("beta", Ok(vec![entry("srv", "do.it", "second tool", &[])]));
        let response = catalog.search("tool", None).unwrap();
        assert_eq!(response.pending_servers, 0);
        assert!(response.failed_servers["beta"].contains("collision after normalization"));
        // The surviving entry is the first one registered.
        let survivor = catalog.active_entry("mcp__srv__do_it").unwrap();
        assert_eq!(survivor.definition.description, "first tool");
    }

    #[test]
    fn available_definitions_are_listed_in_stable_name_order() {
        let mut catalog = DeferredCatalog::new(1);
        catalog.complete_server(
            "srv",
            Ok([
                "zeta", "alpha", "mid", "kappa", "beta", "omega", "delta", "gamma",
            ]
            .iter()
            .map(|name| entry("srv", &format!("{name}_widget"), "widget tool", &[]))
            .collect()),
        );
        catalog.search("widget", Some(8)).unwrap();
        let names = catalog
            .available_definitions()
            .into_iter()
            .map(|definition| definition.name)
            .collect::<Vec<_>>();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names.len(), 8, "all matching tools activate: {names:?}");
        assert_eq!(
            names, sorted,
            "request tool order must not depend on hashing"
        );
    }

    #[test]
    fn search_refuses_empty_query_and_zero_limit() {
        let mut catalog = DeferredCatalog::new(0);
        assert_eq!(
            catalog.search("   ", None).unwrap_err(),
            "query must not be empty"
        );
        assert_eq!(
            catalog.search("x", Some(0)).unwrap_err(),
            "limit must be greater than zero"
        );
    }

    #[test]
    fn bm25_ranks_the_relevant_tool_first_and_rare_terms_beat_common_ones() {
        let mut catalog = DeferredCatalog::new(1);
        catalog.complete_server(
            "suite",
            Ok(vec![
                entry(
                    "drive",
                    "files_search",
                    "Search files and folders in Google Drive",
                    &["query", "folder"],
                ),
                entry(
                    "calendar",
                    "events_list",
                    "List calendar events in a date range",
                    &["start", "end"],
                ),
                entry(
                    "mail",
                    "messages_send",
                    "Send an email message to recipients",
                    &["to", "subject", "body"],
                ),
            ]),
        );
        let response = catalog.search("search drive files", None).unwrap();
        assert_eq!(response.tools[0].name, "mcp__drive__files_search");
        // A term unique to one document ranks that document despite overlap
        // elsewhere ("calendar" appears only in the events tool).
        let response = catalog.search("calendar", None).unwrap();
        assert_eq!(response.tools.len(), 1);
        assert_eq!(response.tools[0].name, "mcp__calendar__events_list");
        // Non-matching queries return nothing rather than noise.
        let response = catalog.search("kubernetes", None).unwrap();
        assert!(response.tools.is_empty());
    }

    #[test]
    fn exact_registered_name_precedes_ambiguous_bm25_matches() {
        let mut catalog = DeferredCatalog::new(1);
        catalog.complete_server(
            "native",
            Ok(vec![
                DeferredToolEntry::native(ToolDefinition::function(
                    "company_context_canvas_branch",
                    "Create a task-shaped context branch",
                    json!({"type":"object","properties":{}}),
                )),
                DeferredToolEntry::native(ToolDefinition::function(
                    "company_create_task",
                    "Create a governed company task",
                    json!({"type":"object","properties":{}}),
                )),
            ]),
        );

        let response = catalog.search("company_create_task", Some(1)).unwrap();

        assert_eq!(response.tools.len(), 1);
        assert_eq!(response.tools[0].name, "company_create_task");
        assert!(catalog.active_entry("company_create_task").is_some());
        assert!(catalog
            .active_entry("company_context_canvas_branch")
            .is_none());
    }

    #[test]
    fn only_searched_tools_become_active_and_callable() {
        let mut catalog = DeferredCatalog::new(1);
        catalog.complete_server(
            "suite",
            Ok(vec![
                entry("drive", "files_search", "Search files in Drive", &["query"]),
                entry("mail", "messages_send", "Send an email message", &["to"]),
            ]),
        );
        // Nothing is callable before any search.
        assert!(catalog.available_definitions().is_empty());
        assert!(catalog.active_entry("mcp__drive__files_search").is_none());

        catalog.search("search files", None).unwrap();
        let definitions = catalog.available_definitions();
        assert_eq!(definitions.len(), 1);
        assert_eq!(definitions[0].name, "mcp__drive__files_search");
        assert!(catalog.active_entry("mcp__drive__files_search").is_some());
        // The unmatched tool stays deferred: not active, not in the prompt.
        assert!(catalog.active_entry("mcp__mail__messages_send").is_none());
    }

    #[test]
    fn a_failed_server_surfaces_in_every_search_response() {
        let mut catalog = DeferredCatalog::new(2);
        catalog.complete_server("broken", Err("handshake timed out".to_owned()));
        catalog.complete_server(
            "docs",
            Ok(vec![entry("docs", "lookup", "Look up documentation", &[])]),
        );
        let response = catalog.search("documentation", None).unwrap();
        assert_eq!(response.failed_servers["broken"], "handshake timed out");
        assert_eq!(response.pending_servers, 0);
    }

    #[test]
    fn late_server_completion_rebuilds_the_index() {
        let mut catalog = DeferredCatalog::new(2);
        catalog.complete_server(
            "docs",
            Ok(vec![entry("docs", "lookup", "Look up documentation", &[])]),
        );
        // First search builds the index over one server's tools.
        assert_eq!(
            catalog.search("documentation", None).unwrap().tools.len(),
            1
        );
        assert_eq!(catalog.pending_servers(), 1);
        // Second server arrives late; its tools must be findable.
        catalog.complete_server(
            "drive",
            Ok(vec![entry(
                "drive",
                "files_search",
                "Search Drive files",
                &["query"],
            )]),
        );
        let response = catalog.search("drive", None).unwrap();
        assert_eq!(response.tools[0].name, "mcp__drive__files_search");
        assert_eq!(response.pending_servers, 0);
    }

    #[test]
    fn search_limit_defaults_to_eight_and_caps_at_thirty_two() {
        let mut catalog = DeferredCatalog::new(1);
        let entries: Vec<_> = (0..40)
            .map(|index| {
                entry(
                    "many",
                    &format!("tool_{index}"),
                    "shared searchable description",
                    &[],
                )
            })
            .collect();
        catalog.complete_server("many", Ok(entries));
        let response = catalog.search("shared searchable", None).unwrap();
        assert_eq!(response.tools.len(), DEFAULT_SEARCH_LIMIT);
        let response = catalog.search("shared searchable", Some(1000)).unwrap();
        assert_eq!(response.tools.len(), MAX_SEARCH_LIMIT);
    }

    #[test]
    fn harness_constitution_deferred_activation_reserves_code_mode_slots() {
        let mut catalog = DeferredCatalog::new(1);
        let mut entries: Vec<_> = (0..40)
            .map(|index| entry("many", &format!("alpha_{index}"), "alphaunique", &[]))
            .collect();
        entries.extend(
            (0..40).map(|index| entry("many", &format!("beta_{index}"), "betaunique", &[])),
        );
        catalog.complete_server("many", Ok(entries));

        assert_eq!(
            catalog.search("alphaunique", Some(32)).unwrap().tools.len(),
            32
        );
        assert_eq!(
            catalog.search("betaunique", Some(32)).unwrap().tools.len(),
            5
        );
        assert_eq!(
            catalog.available_definitions().len(),
            MAX_DEFERRED_ACTIVE_TOOLS
        );
        assert_eq!(
            catalog.available_definitions().len() + CODE_MODE_BASE_TOOL_COUNT,
            crate::MAX_MODEL_VISIBLE_TOOLS
        );
    }

    #[test]
    fn tool_search_definition_lists_sources_and_pins_the_schema() {
        let definition = tool_search_definition(&[
            ("drive".to_owned(), Some("Google Drive tools".to_owned())),
            ("mail".to_owned(), None),
        ]);
        assert_eq!(definition.name, TOOL_SEARCH_NAME);
        assert!(definition
            .description
            .contains("- drive: Google Drive tools"));
        assert!(definition.description.contains("- mail"));
        assert_eq!(definition.parameters["required"], json!(["query"]));
        assert_eq!(
            definition.parameters["properties"]["limit"]["maximum"],
            json!(32)
        );
    }

    #[test]
    fn search_input_rejects_unknown_fields() {
        let parsed: SearchInput = serde_json::from_str(r#"{"query":"x","limit":3}"#).unwrap();
        assert_eq!(parsed.limit, Some(3));
        assert!(serde_json::from_str::<SearchInput>(r#"{"query":"x","bogus":1}"#).is_err());
    }
}
