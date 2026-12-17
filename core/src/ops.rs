//! Batch 9 Slice 3: Command Center (`/api/status`, `/api/system/stats`, `/api/logs`,
//! `/api/analytics/usage`) and Session Import (`session.foreign.*`).
//!
//! Connector-only (`AGENTS.md`): never exposes gateway restart/start/stop, doctor, backup,
//! security-audit, self-update, local models, or raw shell execution.

use serde_json::{json, Map, Value};

use crate::client::{params, with_profile, HermesClient};
use crate::error::{HermesError, Result};
use crate::protocol::{f64_field, opt_f64_field, opt_str_field, opt_u64_field, str_field, str_list, u64_field};
use crate::settings::{bool_field, map_old_gateway_error, query_url};

const OPS_RESPONSE_MAX_BYTES: usize = 2 * 1024 * 1024;
const OPS_LOGS_MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GatewayPlatformStatus {
    pub name: String,
    pub state: String,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub updated_at: String,
}

/// `GET /api/status` (`web_routers/status.py:548`, `apps/desktop/src/types/hermes.ts:1512`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GatewayStatusSummary {
    pub version: String,
    pub release_date: String,
    pub active_sessions: u64,
    pub gateway_running: bool,
    pub gateway_state: Option<String>,
    pub gateway_pid: Option<u64>,
    pub gateway_exit_reason: Option<String>,
    pub gateway_health_url: Option<String>,
    pub gateway_heartbeat_stale_s: Option<f64>,
    pub gateway_updated_at: Option<String>,
    pub shared_profile_warning: bool,
    pub gateway_shared_with: Vec<String>,
    pub platforms: Vec<GatewayPlatformStatus>,
    pub hermes_home: String,
    pub config_path: String,
    pub config_version: u64,
    pub latest_config_version: u64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SystemMemoryStats {
    pub total: u64,
    pub available: u64,
    pub used: u64,
    pub percent: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SystemDiskStats {
    pub total: u64,
    pub used: u64,
    pub free: u64,
    pub percent: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SystemProcessStats {
    pub pid: u64,
    pub rss: u64,
    pub create_time: u64,
    pub num_threads: u32,
}

/// `GET /api/system/stats` (`web_routers/status.py:656`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GatewaySystemStats {
    pub os: String,
    pub os_release: String,
    pub os_version: String,
    pub platform: String,
    pub arch: String,
    pub hostname: String,
    pub python_version: String,
    pub python_impl: String,
    pub hermes_version: String,
    pub cpu_count: Option<u32>,
    pub cpu_percent: Option<f64>,
    pub load_avg: Vec<f64>,
    pub uptime_seconds: Option<u64>,
    pub psutil: bool,
    pub memory: Option<SystemMemoryStats>,
    pub disk: Option<SystemDiskStats>,
    pub process: Option<SystemProcessStats>,
}

/// `GET /api/logs` (`web_routers/status.py:912`, `apps/desktop/src/types/hermes.ts:1500`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GatewayLogsResponse {
    pub file: String,
    pub lines: Vec<String>,
    pub exists: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AnalyticsDailyEntry {
    pub day: String,
    pub sessions: u64,
    pub api_calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub reasoning_tokens: u64,
    pub estimated_cost: f64,
    pub actual_cost: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AnalyticsModelEntry {
    pub model: String,
    pub sessions: u64,
    pub api_calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub estimated_cost: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AnalyticsToolEntry {
    pub tool: String,
    pub count: u64,
    pub percentage: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AnalyticsSkillEntry {
    pub skill: String,
    pub view_count: u64,
    pub manage_count: u64,
    pub total_count: u64,
    pub percentage: f64,
    pub last_used_at: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AnalyticsSkillsSummary {
    pub distinct_skills_used: u64,
    pub total_skill_actions: u64,
    pub total_skill_edits: u64,
    pub total_skill_loads: u64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AnalyticsTotals {
    pub total_sessions: u64,
    pub total_api_calls: Option<u64>,
    pub total_input: Option<u64>,
    pub total_output: Option<u64>,
    pub total_cache_read: Option<u64>,
    pub total_reasoning: Option<u64>,
    pub estimated_cost: f64,
    pub actual_cost: f64,
}

/// `GET /api/analytics/usage` (`web_routers/analytics.py:149`, `apps/desktop/src/types/hermes.ts:1046`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GatewayAnalytics {
    pub period_days: u32,
    pub totals: AnalyticsTotals,
    pub by_model: Vec<AnalyticsModelEntry>,
    pub daily: Vec<AnalyticsDailyEntry>,
    pub tools: Vec<AnalyticsToolEntry>,
    pub skills_summary: AnalyticsSkillsSummary,
    pub top_skills: Vec<AnalyticsSkillEntry>,
}

/// One row from `session.foreign.list` (`methods_session_foreign.py:9`, contract `ForeignSessionRow`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ForeignSessionRow {
    pub id: String,
    pub source: String,
    pub label: String,
    pub title: String,
    pub cwd: Option<String>,
    pub mtime: f64,
    pub turn_count: u32,
    pub excerpt: String,
}

/// Page returned by `session.foreign.list`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ForeignSessionPage {
    pub sessions: Vec<ForeignSessionRow>,
    pub next_offset: Option<u32>,
    pub host: String,
    pub unreadable: u32,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ForeignTurn {
    pub role: String,
    pub content: String,
}

/// Bounded preview returned by `session.foreign.preview`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ForeignSessionPreview {
    pub messages: Vec<ForeignTurn>,
    pub total: u32,
    pub truncated: bool,
    pub already_imported: Option<String>,
    pub cwd: Option<String>,
}

/// Outcome returned by `session.foreign.import`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ForeignSessionImportOutcome {
    pub session_id: String,
    pub already_imported: bool,
}

pub(crate) fn parse_status(v: &Value) -> GatewayStatusSummary {
    let mut platforms = v
        .get("gateway_platforms")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .map(|(name, row)| GatewayPlatformStatus {
                    name: name.clone(),
                    state: str_field(row, "state"),
                    error_code: opt_str_field(row, "error_code"),
                    error_message: opt_str_field(row, "error_message"),
                    updated_at: str_field(row, "updated_at"),
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    platforms.sort_by(|a, b| a.name.cmp(&b.name));
    GatewayStatusSummary {
        version: str_field(v, "version"),
        release_date: str_field(v, "release_date"),
        active_sessions: u64_field(v, "active_sessions"),
        gateway_running: bool_field(v, "gateway_running"),
        gateway_state: opt_str_field(v, "gateway_state"),
        gateway_pid: opt_u64_field(v, "gateway_pid"),
        gateway_exit_reason: opt_str_field(v, "gateway_exit_reason"),
        gateway_health_url: opt_str_field(v, "gateway_health_url"),
        gateway_heartbeat_stale_s: opt_f64_field(v, "gateway_heartbeat_stale_s"),
        gateway_updated_at: opt_str_field(v, "gateway_updated_at"),
        shared_profile_warning: bool_field(v, "shared_profile_warning"),
        gateway_shared_with: str_list(v.get("gateway_shared_with")),
        platforms,
        hermes_home: str_field(v, "hermes_home"),
        config_path: str_field(v, "config_path"),
        config_version: u64_field(v, "config_version"),
        latest_config_version: u64_field(v, "latest_config_version"),
    }
}

pub(crate) fn parse_system_stats(v: &Value) -> GatewaySystemStats {
    let memory = v.get("memory").filter(|m| m.is_object()).map(|m| SystemMemoryStats {
        total: u64_field(m, "total"),
        available: u64_field(m, "available"),
        used: u64_field(m, "used"),
        percent: f64_field(m, "percent"),
    });
    let disk = v.get("disk").filter(|d| d.is_object()).map(|d| SystemDiskStats {
        total: u64_field(d, "total"),
        used: u64_field(d, "used"),
        free: u64_field(d, "free"),
        percent: f64_field(d, "percent"),
    });
    let process = v.get("process").filter(|p| p.is_object()).map(|p| SystemProcessStats {
        pid: u64_field(p, "pid"),
        rss: u64_field(p, "rss"),
        create_time: u64_field(p, "create_time"),
        num_threads: u64_field(p, "num_threads") as u32,
    });
    let load_avg = v
        .get("load_avg")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default();
    GatewaySystemStats {
        os: str_field(v, "os"),
        os_release: str_field(v, "os_release"),
        os_version: str_field(v, "os_version"),
        platform: str_field(v, "platform"),
        arch: str_field(v, "arch"),
        hostname: str_field(v, "hostname"),
        python_version: str_field(v, "python_version"),
        python_impl: str_field(v, "python_impl"),
        hermes_version: str_field(v, "hermes_version"),
        cpu_count: opt_u64_field(v, "cpu_count").map(|c| c as u32),
        cpu_percent: opt_f64_field(v, "cpu_percent"),
        load_avg,
        uptime_seconds: opt_u64_field(v, "uptime_seconds"),
        psutil: bool_field(v, "psutil"),
        memory,
        disk,
        process,
    }
}

pub(crate) fn parse_analytics(v: &Value, requested_days: u32) -> GatewayAnalytics {
    let totals_v = v.get("totals").unwrap_or(&Value::Null);
    let totals = AnalyticsTotals {
        total_sessions: u64_field(totals_v, "total_sessions"),
        total_api_calls: opt_u64_field(totals_v, "total_api_calls"),
        total_input: opt_u64_field(totals_v, "total_input"),
        total_output: opt_u64_field(totals_v, "total_output"),
        total_cache_read: opt_u64_field(totals_v, "total_cache_read"),
        total_reasoning: opt_u64_field(totals_v, "total_reasoning"),
        estimated_cost: f64_field(totals_v, "total_estimated_cost"),
        actual_cost: f64_field(totals_v, "total_actual_cost"),
    };
    let by_model = v
        .get("by_model")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|r| AnalyticsModelEntry {
                    model: str_field(r, "model"),
                    sessions: u64_field(r, "sessions"),
                    api_calls: u64_field(r, "api_calls"),
                    input_tokens: u64_field(r, "input_tokens"),
                    output_tokens: u64_field(r, "output_tokens"),
                    estimated_cost: f64_field(r, "estimated_cost"),
                })
                .collect()
        })
        .unwrap_or_default();
    let daily = v
        .get("daily")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|r| AnalyticsDailyEntry {
                    day: str_field(r, "day"),
                    sessions: u64_field(r, "sessions"),
                    api_calls: u64_field(r, "api_calls"),
                    input_tokens: u64_field(r, "input_tokens"),
                    output_tokens: u64_field(r, "output_tokens"),
                    cache_read_tokens: u64_field(r, "cache_read_tokens"),
                    reasoning_tokens: u64_field(r, "reasoning_tokens"),
                    estimated_cost: f64_field(r, "estimated_cost"),
                    actual_cost: f64_field(r, "actual_cost"),
                })
                .collect()
        })
        .unwrap_or_default();
    let tools = v
        .get("tools")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|r| AnalyticsToolEntry {
                    tool: str_field(r, "tool"),
                    count: u64_field(r, "count"),
                    percentage: f64_field(r, "percentage"),
                })
                .collect()
        })
        .unwrap_or_default();
    let skills_v = v.get("skills").unwrap_or(&Value::Null);
    let summary_v = skills_v.get("summary").unwrap_or(&Value::Null);
    let skills_summary = AnalyticsSkillsSummary {
        distinct_skills_used: u64_field(summary_v, "distinct_skills_used"),
        total_skill_actions: u64_field(summary_v, "total_skill_actions"),
        total_skill_edits: u64_field(summary_v, "total_skill_edits"),
        total_skill_loads: u64_field(summary_v, "total_skill_loads"),
    };
    let top_skills = skills_v
        .get("top_skills")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|r| AnalyticsSkillEntry {
                    skill: str_field(r, "skill"),
                    view_count: u64_field(r, "view_count"),
                    manage_count: u64_field(r, "manage_count"),
                    total_count: u64_field(r, "total_count"),
                    percentage: f64_field(r, "percentage"),
                    last_used_at: opt_f64_field(r, "last_used_at"),
                })
                .collect()
        })
        .unwrap_or_default();
    GatewayAnalytics {
        period_days: opt_u64_field(v, "period_days").unwrap_or(u64::from(requested_days)) as u32,
        totals,
        by_model,
        daily,
        tools,
        skills_summary,
        top_skills,
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    /// Gateway runtime/profile/channel status (`GET /api/status`, `status.py:548`).
    pub async fn gateway_status(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<GatewayStatusSummary> {
        self.require_rest(&gateway_id, "Command Center")?;
        let url = query_url("/api/status", profile.as_deref(), &[]);
        let v = self
            .http_limited(&gateway_id, "GET", &url, profile.as_deref(), None, OPS_RESPONSE_MAX_BYTES)
            .await
            .map_err(|e| map_old_gateway_error("read gateway status", e))?;
        Ok(parse_status(&v))
    }

    /// Gateway host OS/CPU/memory/disk/process stats (`GET /api/system/stats`, `status.py:656`).
    pub async fn system_stats(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<GatewaySystemStats> {
        self.require_rest(&gateway_id, "System Stats")?;
        let url = query_url("/api/system/stats", profile.as_deref(), &[]);
        let v = self
            .http_limited(&gateway_id, "GET", &url, profile.as_deref(), None, OPS_RESPONSE_MAX_BYTES)
            .await
            .map_err(|e| map_old_gateway_error("read host system stats", e))?;
        Ok(parse_system_stats(&v))
    }

    /// Tail logs from the gateway (`GET /api/logs`, `status.py:912`).
    pub async fn gateway_logs(
        &self,
        gateway_id: String,
        profile: Option<String>,
        file: Option<String>,
        level: Option<String>,
        component: Option<String>,
        lines: Option<u32>,
        search: Option<String>,
    ) -> Result<GatewayLogsResponse> {
        self.require_rest(&gateway_id, "Gateway Logs")?;
        let mut owned: Vec<(&str, String)> = Vec::new();
        if let Some(f) = file.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            owned.push(("file", f.to_owned()));
        }
        if let Some(lvl) = level
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("ALL"))
        {
            owned.push(("level", lvl.to_owned()));
        }
        if let Some(comp) = component
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"))
        {
            owned.push(("component", comp.to_owned()));
        }
        if let Some(n) = lines {
            owned.push(("lines", n.clamp(1, 5000).to_string()));
        }
        if let Some(q) = search.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            owned.push(("search", q.to_owned()));
        }
        let has_filter = owned
            .iter()
            .any(|(k, _)| matches!(*k, "level" | "component" | "search"));
        let pairs: Vec<(&str, &str)> = owned.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let url = query_url("/api/logs", profile.as_deref(), &pairs);
        let v = self
            .http_limited(&gateway_id, "GET", &url, profile.as_deref(), None, OPS_LOGS_MAX_BYTES)
            .await
            .map_err(|e| map_old_gateway_error("read gateway logs", e))?;
        let lines = str_list(v.get("lines"));
        // Upstream `GET /api/logs` (`status.py:923-924,952`) returns `{"file", "lines": []}` with no
        // `exists` field when the log file is missing on disk.
        let exists = v
            .get("exists")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| !lines.is_empty() || has_filter);
        Ok(GatewayLogsResponse {
            file: opt_str_field(&v, "file").unwrap_or_else(|| "agent".into()),
            lines,
            exists,
        })
    }

    /// Usage, token, cost, model, tool and skill analytics (`GET /api/analytics/usage`, `analytics.py:149`).
    pub async fn analytics_usage(
        &self,
        gateway_id: String,
        profile: Option<String>,
        days: u32,
    ) -> Result<GatewayAnalytics> {
        self.require_rest(&gateway_id, "Usage Analytics")?;
        let bounded = days.clamp(1, 365);
        let days_str = bounded.to_string();
        let url = query_url("/api/analytics/usage", profile.as_deref(), &[("days", &days_str)]);
        let v = self
            .http_limited(&gateway_id, "GET", &url, profile.as_deref(), None, OPS_RESPONSE_MAX_BYTES)
            .await
            .map_err(|e| map_old_gateway_error("read usage analytics", e))?;
        Ok(parse_analytics(&v, bounded))
    }

    /// List Claude Code / Codex sessions discoverable on the gateway host (`session.foreign.list`).
    pub async fn session_foreign_list(
        &self,
        gateway_id: String,
        profile: Option<String>,
        source: Option<String>,
        offset: Option<u32>,
        limit: Option<u32>,
    ) -> Result<ForeignSessionPage> {
        let normalized_source = match source.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            None => None,
            Some("claude") => Some("claude"),
            Some("codex") => Some("codex"),
            Some(other) => {
                return Err(HermesError::InvalidConfig {
                    message: format!("Unknown session import source “{other}” (expected claude or codex)."),
                })
            }
        };
        let mut p = Map::new();
        if let Some(src) = normalized_source {
            p.insert("source".into(), json!(src));
        }
        if let Some(off) = offset {
            p.insert("offset".into(), json!(off));
        }
        if let Some(lim) = limit {
            p.insert("limit".into(), json!(lim.clamp(1, 200)));
        }
        let v = self
            .call(&gateway_id, "session.foreign.list", with_profile(params(Value::Object(p)), &profile))
            .await
            .map_err(|e| map_old_gateway_error("list external sessions", e))?;
        let sessions = v
            .get("sessions")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(|r| {
                        let id = opt_str_field(r, "id")?;
                        Some(ForeignSessionRow {
                            id,
                            source: str_field(r, "source"),
                            label: str_field(r, "label"),
                            title: str_field(r, "title"),
                            cwd: opt_str_field(r, "cwd"),
                            mtime: f64_field(r, "mtime"),
                            turn_count: u64_field(r, "turn_count") as u32,
                            excerpt: str_field(r, "excerpt"),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(ForeignSessionPage {
            sessions,
            next_offset: opt_u64_field(&v, "next_offset").map(|n| n as u32),
            host: str_field(&v, "host"),
            unreadable: u64_field(&v, "unreadable") as u32,
        })
    }

    /// Preview a foreign session before importing (`session.foreign.preview`).
    pub async fn session_foreign_preview(
        &self,
        gateway_id: String,
        profile: Option<String>,
        id: String,
    ) -> Result<ForeignSessionPreview> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Foreign session id cannot be empty.".into(),
            });
        }
        let v = self
            .call(&gateway_id, "session.foreign.preview", with_profile(params(json!({"id": trimmed})), &profile))
            .await
            .map_err(|e| map_old_gateway_error("preview external session", e))?;
        let messages = v
            .get("messages")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .map(|r| ForeignTurn {
                        role: str_field(r, "role"),
                        content: str_field(r, "content"),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(ForeignSessionPreview {
            messages,
            total: u64_field(&v, "total") as u32,
            truncated: bool_field(&v, "truncated"),
            already_imported: opt_str_field(&v, "already_imported"),
            cwd: opt_str_field(&v, "cwd"),
        })
    }

    /// Import a foreign session into the selected profile (`session.foreign.import`).
    pub async fn session_foreign_import(
        &self,
        gateway_id: String,
        profile: Option<String>,
        id: String,
    ) -> Result<ForeignSessionImportOutcome> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Foreign session id cannot be empty.".into(),
            });
        }
        let v = self
            .call(&gateway_id, "session.foreign.import", with_profile(params(json!({"id": trimmed})), &profile))
            .await
            .map_err(|e| map_old_gateway_error("import external session", e))?;
        let session_id = opt_str_field(&v, "session_id").ok_or_else(|| HermesError::Protocol {
            message: "session.foreign.import returned no session_id".into(),
        })?;
        Ok(ForeignSessionImportOutcome {
            session_id,
            already_imported: bool_field(&v, "already_imported"),
        })
    }
}
