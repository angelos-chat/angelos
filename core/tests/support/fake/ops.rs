//! Fake handlers for Batch 9 Slice 3: Command Center (`/api/status`, `/api/system/stats`,
//! `/api/logs`, `/api/analytics/usage`) and Session Import (`session.foreign.*`).

use std::collections::HashMap;

use serde_json::{json, Value};

use super::{workspace::json_reply, FakeState, Reply};

#[derive(Default)]
pub struct FakeOps {
    pub status: Option<Value>,
    pub system_stats: Option<Value>,
    pub analytics: Option<Value>,
    pub logs_by_file: HashMap<String, Vec<String>>,
    pub logs_requests: Vec<HashMap<String, String>>,
    pub analytics_days_requested: Vec<String>,
    pub foreign_sessions: Vec<Value>,
    pub foreign_previews: HashMap<String, Value>,
    pub imported_ids: HashMap<String, String>,
    pub foreign_unreadable: u32,
}

impl FakeState {
    pub(super) fn rest_ops(
        &mut self,
        verb: &str,
        path: &str,
        query: &HashMap<String, String>,
        _body: &Value,
    ) -> Option<(&'static str, &'static str, String)> {
        if self.disabled_rest_routes.contains(path) {
            return None;
        }
        match (verb, path) {
            ("GET", "/api/status") => {
                let body = self.ops.status.clone().unwrap_or_else(|| {
                    json!({
                        "version": "1.9.0",
                        "release_date": "2026-11-12",
                        "active_sessions": self.sessions.len(),
                        "gateway_running": true,
                        "gateway_state": "running",
                        "gateway_pid": 4242,
                        "gateway_exit_reason": Value::Null,
                        "gateway_health_url": "http://127.0.0.1:9119/health",
                        "gateway_heartbeat_stale_s": Value::Null,
                        "gateway_updated_at": "2026-11-14T00:00:00Z",
                        "shared_profile_warning": false,
                        "gateway_shared_with": ["default"],
                        "gateway_platforms": {
                            "telegram": {
                                "state": "connected",
                                "updated_at": "2026-11-14T00:00:00Z"
                            },
                            "discord": {
                                "state": "error",
                                "error_code": "token_revoked",
                                "error_message": "401 Unauthorized",
                                "updated_at": "2026-11-14T00:00:00Z"
                            }
                        },
                        "hermes_home": "/srv/hermes",
                        "config_path": "/srv/hermes/config.yaml",
                        "config_version": 12,
                        "latest_config_version": 12
                    })
                });
                Some(json_reply("200 OK", body))
            }
            ("GET", "/api/system/stats") => {
                let body = self.ops.system_stats.clone().unwrap_or_else(|| {
                    json!({
                        "os": "Linux",
                        "os_release": "6.8.0",
                        "os_version": "#1 SMP",
                        "platform": "Linux-6.8.0-x86_64",
                        "arch": "x86_64",
                        "hostname": "hermes-box",
                        "python_version": "3.12.7",
                        "python_impl": "CPython",
                        "hermes_version": "1.9.0",
                        "cpu_count": 8,
                        "cpu_percent": 14.5,
                        "load_avg": [0.42, 0.35, 0.28],
                        "uptime_seconds": 86400,
                        "psutil": true,
                        "memory": {"total": 17179869184u64, "available": 8589934592u64, "used": 8589934592u64, "percent": 50.0},
                        "disk": {"total": 100000000000u64, "used": 40000000000u64, "free": 60000000000u64, "percent": 40.0},
                        "process": {"pid": 4242, "rss": 268435456u64, "create_time": 1731500000u64, "num_threads": 12}
                    })
                });
                Some(json_reply("200 OK", body))
            }
            ("GET", "/api/logs") => {
                self.ops.logs_requests.push(query.clone());
                let file = query.get("file").cloned().unwrap_or_else(|| "agent".into());
                let all_lines = self.ops.logs_by_file.get(&file).cloned().unwrap_or_else(|| {
                    vec![
                        "2026-11-14T00:00:01 INFO gateway started".into(),
                        "2026-11-14T00:00:02 ERROR gateway failed to reach peer".into(),
                    ]
                });
                let limit = query
                    .get("lines")
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(100);
                let level = query.get("level").map(|s| s.to_ascii_uppercase());
                let search = query.get("search").map(|s| s.to_ascii_lowercase());
                let component = query.get("component").map(|s| s.to_ascii_lowercase());
                let filtered: Vec<String> = all_lines
                    .into_iter()
                    .filter(|line| {
                        let lower = line.to_ascii_lowercase();
                        level.as_ref().is_none_or(|l| line.contains(l))
                            && search.as_ref().is_none_or(|q| lower.contains(q))
                            && component.as_ref().is_none_or(|c| lower.contains(c))
                    })
                    .collect();
                let start = filtered.len().saturating_sub(limit);
                let tail = filtered[start..].to_vec();
                Some(json_reply("200 OK", json!({"file": file, "lines": tail})))
            }
            ("GET", "/api/analytics/usage") => {
                let days_str = query.get("days").cloned().unwrap_or_else(|| "30".into());
                self.ops.analytics_days_requested.push(days_str.clone());
                let days = days_str.parse::<u64>().unwrap_or(30);
                let body = self.ops.analytics.clone().unwrap_or_else(|| {
                    json!({
                        "period_days": days,
                        "totals": {
                            "total_sessions": 4,
                            "total_api_calls": 18,
                            "total_input": 12000,
                            "total_output": 3400,
                            "total_cache_read": 5000,
                            "total_reasoning": 800,
                            "total_estimated_cost": 1.25,
                            "total_actual_cost": 1.18
                        },
                        "by_model": [
                            {"model": "claude-opus", "sessions": 3, "api_calls": 14, "input_tokens": 10000, "output_tokens": 2800, "estimated_cost": 1.10}
                        ],
                        "daily": [
                            {"day": "2026-11-14", "sessions": 2, "api_calls": 8, "input_tokens": 6000, "output_tokens": 1500, "cache_read_tokens": 2500, "reasoning_tokens": 400, "estimated_cost": 0.65, "actual_cost": 0.60}
                        ],
                        "tools": [
                            {"tool": "terminal", "count": 9, "percentage": 50.0}
                        ],
                        "skills": {
                            "summary": {"distinct_skills_used": 2, "total_skill_actions": 5, "total_skill_edits": 1, "total_skill_loads": 4},
                            "top_skills": [
                                {"skill": "git-ship", "view_count": 4, "manage_count": 1, "total_count": 5, "percentage": 100.0, "last_used_at": 1731500000.0}
                            ]
                        }
                    })
                });
                Some(json_reply("200 OK", body))
            }
            _ => None,
        }
    }

    pub(super) fn handle_ops_rpc(&mut self, method: &str, p: &Value) -> Option<Reply> {
        match method {
            "session.foreign.list" => {
                if self.ops.foreign_sessions.is_empty() {
                    self.ops.foreign_sessions = vec![
                        json!({
                            "id": "claude:abc-1",
                            "source": "claude",
                            "label": "Claude Code · repo-a",
                            "title": "Fix migration script",
                            "cwd": "/srv/repo-a",
                            "mtime": 1731500100.0,
                            "turn_count": 6,
                            "excerpt": "Let's inspect the migration logs."
                        }),
                        json!({
                            "id": "codex:xyz-2",
                            "source": "codex",
                            "label": "Codex · repo-b",
                            "title": "Refactor client cache",
                            "cwd": "/srv/repo-b",
                            "mtime": 1731500050.0,
                            "turn_count": 4,
                            "excerpt": "Added TTL check to cache."
                        }),
                    ];
                }
                let src = p["source"].as_str();
                let filtered: Vec<Value> = self
                    .ops
                    .foreign_sessions
                    .iter()
                    .filter(|row| src.is_none_or(|wanted| row["source"].as_str() == Some(wanted)))
                    .cloned()
                    .collect();
                let offset = p["offset"].as_u64().unwrap_or(0) as usize;
                let limit = p["limit"].as_u64().unwrap_or(50) as usize;
                let end = (offset + limit).min(filtered.len());
                let page = if offset < filtered.len() { filtered[offset..end].to_vec() } else { vec![] };
                let next_offset = if end < filtered.len() { Some(end as u64) } else { None };
                Some(self.checked(
                    method,
                    json!({
                        "sessions": page,
                        "next_offset": next_offset,
                        "host": "hermes-box",
                        "unreadable": self.ops.foreign_unreadable
                    }),
                ))
            }
            "session.foreign.preview" => {
                let id = p["id"].as_str().unwrap_or_default().to_owned();
                let already = self.ops.imported_ids.get(&id).cloned();
                let preview = self.ops.foreign_previews.get(&id).cloned().unwrap_or_else(|| {
                    json!({
                        "messages": [
                            {"role": "user", "content": "Inspect migration logs"},
                            {"role": "assistant", "content": "Checked 3 migrations."}
                        ],
                        "total": 2,
                        "truncated": false,
                        "already_imported": already,
                        "cwd": "/srv/repo-a"
                    })
                });
                Some(self.checked(method, preview))
            }
            "session.foreign.import" => {
                let id = p["id"].as_str().unwrap_or_default().to_owned();
                if let Some(existing) = self.ops.imported_ids.get(&id).cloned() {
                    return Some(self.checked(method, json!({"session_id": existing, "already_imported": true})));
                }
                let sid = format!("imported-{}", self.ops.imported_ids.len() + 1);
                self.ops.imported_ids.insert(id, sid.clone());
                Some(self.checked(method, json!({"session_id": sid, "already_imported": false})))
            }
            _ => None,
        }
    }
}
