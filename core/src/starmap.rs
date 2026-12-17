//! Batch 9 Slice 6: Learning Star Map REST client (`/api/learning/*`).
//!
//! Upstream references:
//! - `hermes_cli/web_routers/status.py:764-815` (`GET /api/learning/graph`,
//!   `GET|PUT|DELETE /api/learning/node`)
//! - `agent/learning_graph.py:218-275` (`nodes`, `edges`, `clusters`, `memory`, `stats`)
//! - `agent/learning_mutations.py:139-207` (`learning_detail`, `learning_delete`, `learning_edit`)
//! - `apps/desktop/src/api/skills.ts:60-103` (`getStarmapGraph`, `getLearningNode`,
//!   `deleteLearningNode`, `editLearningNode`)

use serde_json::{json, Value};

use crate::client::HermesClient;
use crate::error::{HermesError, Result};
use crate::protocol::{opt_str_field, str_field, u64_field};
use crate::settings::{bool_field, clean_profile, map_old_gateway_error, query_url};

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct StarmapNode {
    pub id: String,
    pub label: String,
    /// `"skill"` | `"memory"`.
    pub kind: String,
    pub memory_source: Option<String>,
    pub timestamp: Option<String>,
    pub category: String,
    pub use_count: u64,
    /// `"new"` | `"active"` | `"stale"` | `"archived"`.
    pub state: String,
    pub created_by: Option<String>,
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct StarmapEdge {
    pub source: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct StarmapCluster {
    pub category: String,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct StarmapMemoryDoc {
    pub source: String,
    pub timestamp: Option<String>,
    pub title: String,
    pub body: String,
    pub fingerprint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct StarmapStats {
    pub learned_skills: u64,
    pub memory_nodes: u64,
    pub memory_skill_edges: u64,
    pub total_uses: u64,
    pub categories: u64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct StarmapGraphOutcome {
    pub nodes: Vec<StarmapNode>,
    pub edges: Vec<StarmapEdge>,
    pub clusters: Vec<StarmapCluster>,
    pub memory: Vec<StarmapMemoryDoc>,
    pub stats: StarmapStats,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct StarmapNodeDetailOutcome {
    pub ok: bool,
    pub kind: Option<String>,
    pub id: Option<String>,
    pub label: Option<String>,
    pub content: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct StarmapMutationOutcome {
    pub ok: bool,
    pub message: Option<String>,
}

fn require_node_id(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(HermesError::InvalidConfig {
            message: "Star map node id is required.".into(),
        });
    }
    Ok(trimmed.to_owned())
}

fn parse_node(v: &Value) -> StarmapNode {
    StarmapNode {
        id: str_field(v, "id"),
        label: str_field(v, "label"),
        kind: {
            let k = str_field(v, "kind");
            if k.is_empty() { "skill".into() } else { k }
        },
        memory_source: opt_str_field(v, "memorySource"),
        timestamp: opt_str_field(v, "timestamp"),
        category: str_field(v, "category"),
        use_count: u64_field(v, "useCount"),
        state: {
            let s = str_field(v, "state");
            if s.is_empty() { "new".into() } else { s }
        },
        created_by: opt_str_field(v, "createdBy"),
        pinned: bool_field(v, "pinned"),
    }
}

fn parse_edge(v: &Value) -> StarmapEdge {
    StarmapEdge {
        source: str_field(v, "source"),
        target: str_field(v, "target"),
    }
}

fn parse_cluster(v: &Value) -> StarmapCluster {
    StarmapCluster {
        category: str_field(v, "category"),
        count: u64_field(v, "count"),
    }
}

fn parse_memory_doc(v: &Value) -> StarmapMemoryDoc {
    StarmapMemoryDoc {
        source: str_field(v, "source"),
        timestamp: opt_str_field(v, "timestamp"),
        title: str_field(v, "title"),
        body: str_field(v, "body"),
        fingerprint: opt_str_field(v, "fingerprint"),
    }
}

fn parse_graph(v: &Value) -> StarmapGraphOutcome {
    let nodes = v
        .get("nodes")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(parse_node).collect())
        .unwrap_or_default();
    let edges = v
        .get("edges")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(parse_edge).collect())
        .unwrap_or_default();
    let clusters = v
        .get("clusters")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(parse_cluster).collect())
        .unwrap_or_default();
    let memory = v
        .get("memory")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(parse_memory_doc).collect())
        .unwrap_or_default();
    let stats_v = v.get("stats").unwrap_or(&Value::Null);
    let stats = StarmapStats {
        learned_skills: u64_field(stats_v, "learned_skills"),
        memory_nodes: u64_field(stats_v, "memory_nodes"),
        memory_skill_edges: u64_field(stats_v, "memory_skill_edges"),
        total_uses: u64_field(stats_v, "total_uses"),
        categories: u64_field(stats_v, "categories"),
    };
    StarmapGraphOutcome {
        nodes,
        edges,
        clusters,
        memory,
        stats,
    }
}

fn parse_detail(v: &Value) -> StarmapNodeDetailOutcome {
    StarmapNodeDetailOutcome {
        ok: bool_field(v, "ok"),
        kind: opt_str_field(v, "kind"),
        id: opt_str_field(v, "id"),
        label: opt_str_field(v, "label"),
        content: opt_str_field(v, "content"),
        message: opt_str_field(v, "message"),
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    /// Load the profile's learning star-map graph from `GET /api/learning/graph` (`status.py:764-771`).
    pub async fn starmap_graph(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<StarmapGraphOutcome> {
        self.require_rest(&gateway_id, "Star map")?;
        let clean = clean_profile(profile.as_deref());
        let path = query_url("/api/learning/graph", clean, &[]);
        let v = self
            .http(&gateway_id, "GET", &path, clean, None)
            .await
            .map_err(|e| map_old_gateway_error("load the star map", e))?;
        Ok(parse_graph(&v))
    }

    /// Fetch raw markdown/content for a star-map node via `GET /api/learning/node` (`status.py:773-783`).
    pub async fn starmap_node_detail(
        &self,
        gateway_id: String,
        profile: Option<String>,
        id: String,
    ) -> Result<StarmapNodeDetailOutcome> {
        let node_id = require_node_id(&id)?;
        self.require_rest(&gateway_id, "Star map")?;
        let clean = clean_profile(profile.as_deref());
        let path = query_url("/api/learning/node", clean, &[("id", &node_id)]);
        match self.http(&gateway_id, "GET", &path, clean, None).await {
            Ok(v) => Ok(parse_detail(&v)),
            // Upstream raises `HTTPException(404, detail=...)` for an unknown node id (`status.py:787,795`),
            // whereas a missing route on an older gateway answers "Not Found" / "No such API endpoint".
            Err(HermesError::Rpc { code: 404, message }) => {
                let lower = message.trim().trim_end_matches('.').to_ascii_lowercase();
                if lower.is_empty()
                    || lower == "not found"
                    || lower.contains("no such api endpoint")
                    || lower.contains("no such endpoint")
                {
                    return Err(map_old_gateway_error(
                        "load star map node detail",
                        HermesError::Rpc { code: 404, message },
                    ));
                }
                Ok(StarmapNodeDetailOutcome {
                    ok: false,
                    kind: None,
                    id: Some(node_id),
                    label: None,
                    content: None,
                    message: Some(message),
                })
            }
            Err(e) => Err(map_old_gateway_error("load star map node detail", e)),
        }
    }

    /// Update a skill or memory node's content via `PUT /api/learning/node` (`status.py:785-799`).
    pub async fn starmap_node_edit(
        &self,
        gateway_id: String,
        profile: Option<String>,
        id: String,
        content: String,
    ) -> Result<StarmapMutationOutcome> {
        let node_id = require_node_id(&id)?;
        self.require_rest(&gateway_id, "Star map")?;
        let clean = clean_profile(profile.as_deref());
        let path = query_url("/api/learning/node", clean, &[]);
        let mut body = json!({ "id": node_id, "content": content });
        if let Some(p) = clean {
            if let Some(obj) = body.as_object_mut() {
                obj.insert("profile".into(), Value::String(p.to_owned()));
            }
        }
        let v = self
            .http(&gateway_id, "PUT", &path, clean, Some(body))
            .await
            .map_err(|e| map_old_gateway_error("edit a star map node", e))?;
        Ok(StarmapMutationOutcome {
            ok: bool_field(&v, "ok"),
            message: opt_str_field(&v, "message"),
        })
    }

    /// Archive/delete a skill or memory node via `DELETE /api/learning/node` (`status.py:801-814`).
    pub async fn starmap_node_delete(
        &self,
        gateway_id: String,
        profile: Option<String>,
        id: String,
    ) -> Result<StarmapMutationOutcome> {
        let node_id = require_node_id(&id)?;
        self.require_rest(&gateway_id, "Star map")?;
        let clean = clean_profile(profile.as_deref());
        let path = query_url("/api/learning/node", clean, &[]);
        let mut body = json!({ "id": node_id });
        if let Some(p) = clean {
            if let Some(obj) = body.as_object_mut() {
                obj.insert("profile".into(), Value::String(p.to_owned()));
            }
        }
        let v = self
            .http(&gateway_id, "DELETE", &path, clean, Some(body))
            .await
            .map_err(|e| map_old_gateway_error("delete a star map node", e))?;
        Ok(StarmapMutationOutcome {
            ok: bool_field(&v, "ok"),
            message: opt_str_field(&v, "message"),
        })
    }
}

