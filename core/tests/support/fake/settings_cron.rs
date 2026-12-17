//! Fake owner's Cron Manage REST handlers (`hermes_cli/web_routers/cron.py`).

use serde_json::{json, Value};

use super::super::FakeState;
use super::{detail, ok, Rest};

fn clean_opt(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn blueprints_catalog(profile: &str) -> Vec<Value> {
    vec![
        json!({
            "key": "morning-brief",
            "title": "Morning Brief",
            "description": "Summarize calendar, mail, and overnight repo activity.",
            "category": "Daily",
            "tags": ["brief", "daily"],
            "source": "builtin",
            "plugin": Value::Null,
            "appUrl": "",
            "command": format!("hermes cron blueprint morning-brief --profile {profile}"),
            "fields": [
                {
                    "name": "time",
                    "type": "time",
                    "label": "Run time (HH:MM)",
                    "default": "08:00",
                    "options": [],
                    "optional": false,
                    "strict": true,
                    "help": "24-hour local time"
                },
                {
                    "name": "deliver",
                    "type": "enum",
                    "label": "Delivery target",
                    "default": "origin",
                    "options": ["origin", "local", "telegram", "slack"],
                    "optional": false,
                    "strict": true,
                    "help": "Where to post the summary"
                }
            ]
        }),
        json!({
            "key": "digest:weekly",
            "title": "Weekly Digest",
            "description": "Plugin-registered digest template.",
            "category": "Reports",
            "tags": ["plugin"],
            "source": "plugin",
            "plugin": "digest",
            "appUrl": "",
            "command": "",
            "fields": [
                {
                    "name": "weekdays",
                    "type": "weekdays",
                    "label": "Weekdays",
                    "default": "mon,fri",
                    "options": ["mon", "tue", "wed", "thu", "fri"],
                    "optional": false,
                    "strict": false,
                    "help": "Comma-separated days"
                }
            ]
        }),
    ]
}

impl FakeState {
    fn ensure_cron_jobs_mut(&mut self) -> &mut Vec<Value> {
        if !self.cron_jobs.is_array() {
            self.cron_jobs = Value::Array(Vec::new());
        }
        self.cron_jobs.as_array_mut().expect("cron_jobs array")
    }

    pub(super) fn rest_settings_cron(
        &mut self,
        verb: &str,
        path: &str,
        query: &std::collections::HashMap<String, String>,
        body: &Value,
        profile: &str,
    ) -> Option<Rest> {
        let effective = if profile.is_empty() { "default" } else { profile };
        match (verb, path) {
            ("GET", "/api/cron/jobs") => {
                if self.options.no_settings_routes {
                    return None;
                }
                let wanted = query.get("profile").map(String::as_str).unwrap_or("all");
                if wanted.is_empty() || wanted == "all" {
                    return None;
                }
                if !self.profile_known_settings(wanted) {
                    return Some(detail("404 Not Found", &format!("Profile '{wanted}' not found")));
                }
                let list: Vec<Value> = self
                    .cron_jobs
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter(|j| j["profile"].as_str().unwrap_or("default") == wanted)
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default();
                Some(ok(Value::Array(list)))
            }
            ("GET", "/api/cron/delivery-targets") => {
                if self.options.no_settings_routes {
                    return None;
                }
                if !self.profile_known_settings(effective) {
                    return Some(detail("404 Not Found", &format!("Profile '{effective}' not found")));
                }
                Some(ok(json!({
                    "targets": [
                        {
                            "id": "local",
                            "name": "Local (save only)",
                            "home_target_set": true,
                            "home_env_var": Value::Null
                        },
                        {
                            "id": "telegram",
                            "name": "Telegram",
                            "home_target_set": true,
                            "home_env_var": "TELEGRAM_HOME_CHANNEL"
                        },
                        {
                            "id": "slack",
                            "name": "Slack",
                            "home_target_set": false,
                            "home_env_var": "SLACK_HOME_CHANNEL"
                        }
                    ]
                })))
            }
            ("GET", "/api/cron/blueprints") => {
                if self.options.no_settings_routes {
                    return None;
                }
                if !self.profile_known_settings(effective) {
                    return Some(detail("404 Not Found", &format!("Profile '{effective}' not found")));
                }
                Some(ok(json!({ "blueprints": blueprints_catalog(effective) })))
            }
            ("POST", "/api/cron/blueprints/instantiate") => {
                if self.options.no_settings_routes {
                    return None;
                }
                if !self.profile_known_settings(effective) {
                    return Some(detail("404 Not Found", &format!("Profile '{effective}' not found")));
                }
                let key = clean_opt(body.get("blueprint")).unwrap_or_default();
                let catalog = blueprints_catalog(effective);
                let Some(bp) = catalog.into_iter().find(|b| b["key"].as_str() == Some(key.as_str())) else {
                    return Some(detail("404 Not Found", &format!("Unknown blueprint: {key}")));
                };
                let values = body.get("values").and_then(Value::as_object);
                if let Some(fields) = bp.get("fields").and_then(Value::as_array) {
                    for f in fields {
                        let fname = f["name"].as_str().unwrap_or("");
                        let optional = f["optional"].as_bool().unwrap_or(false);
                        let supplied = values
                            .and_then(|m| m.get(fname))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or("");
                        if !optional && supplied.is_empty() {
                            return Some(detail(
                                "422 Unprocessable Entity",
                                &format!("422: Field '{fname}' is required"),
                            ));
                        }
                    }
                }
                let next_idx = self.ensure_cron_jobs_mut().len() + 1;
                let id = format!("bp-job-{next_idx}");
                let deliver = values
                    .and_then(|m| m.get("deliver"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != "origin")
                    .unwrap_or("local")
                    .to_owned();
                let job = json!({
                    "id": id,
                    "name": bp["title"],
                    "prompt": format!("Run blueprint {}", bp["key"].as_str().unwrap_or("")),
                    "schedule": {"expr": "0 8 * * *", "display": "Daily at 08:00"},
                    "deliver": deliver,
                    "no_agent": false,
                    "enabled": true,
                    "state": "scheduled",
                    "profile": effective,
                });
                self.ensure_cron_jobs_mut().push(job.clone());
                Some(ok(job))
            }
            ("POST", "/api/cron/jobs") => {
                if self.options.no_settings_routes {
                    return None;
                }
                if !self.profile_known_settings(effective) {
                    return Some(detail("404 Not Found", &format!("Profile '{effective}' not found")));
                }
                let schedule = clean_opt(body.get("schedule")).unwrap_or_default();
                if schedule.is_empty() || schedule == "bad cron" {
                    return Some(detail("400 Bad Request", "Invalid cron schedule"));
                }
                let no_agent = body.get("no_agent").and_then(Value::as_bool).unwrap_or(false);
                let script = clean_opt(body.get("script"));
                let prompt = body.get("prompt").and_then(Value::as_str).unwrap_or("").to_owned();
                if !no_agent && prompt.trim().is_empty() {
                    return Some(detail("400 Bad Request", "Prompt is required"));
                }
                if no_agent && script.is_none() {
                    return Some(detail("400 Bad Request", "Script is required when no_agent is true"));
                }
                let paused = body.get("paused").and_then(Value::as_bool).unwrap_or(false);
                let next_idx = self.ensure_cron_jobs_mut().len() + 1;
                let id = format!("job-{next_idx}");
                let deliver = clean_opt(body.get("deliver")).unwrap_or_else(|| "local".to_owned());
                let job = json!({
                    "id": id,
                    "name": clean_opt(body.get("name")),
                    "prompt": prompt,
                    "script": script,
                    "no_agent": no_agent,
                    "schedule": {"expr": schedule, "display": schedule},
                    "deliver": deliver,
                    "failure_deliver": Value::Null,
                    "model": clean_opt(body.get("model")),
                    "provider": clean_opt(body.get("provider")),
                    "base_url": clean_opt(body.get("base_url")).map(|u| u.trim_end_matches('/').to_owned()),
                    "timezone": clean_opt(body.get("timezone")),
                    "catch_up": body.get("catch_up").cloned().unwrap_or(Value::Null),
                    "repeat": body.get("repeat").cloned().unwrap_or(Value::Null),
                    "enabled": !paused,
                    "state": if paused { "paused" } else { "scheduled" },
                    "profile": effective,
                });
                self.ensure_cron_jobs_mut().push(job.clone());
                Some(ok(job))
            }
            ("GET", p) if p.starts_with("/api/cron/jobs/") && !p.ends_with("/runs") => {
                if self.options.no_settings_routes {
                    return None;
                }
                let job_id = p.trim_start_matches("/api/cron/jobs/");
                if job_id.contains('/') {
                    return None;
                }
                let found = self
                    .cron_jobs
                    .as_array()
                    .and_then(|list| list.iter().find(|j| j["id"] == job_id))
                    .cloned();
                Some(match found {
                    Some(job) => ok(job),
                    None => detail("404 Not Found", "Job not found"),
                })
            }
            ("PUT", p) if p.starts_with("/api/cron/jobs/") => {
                if self.options.no_settings_routes {
                    return None;
                }
                let job_id = p.trim_start_matches("/api/cron/jobs/");
                if job_id.contains('/') {
                    return None;
                }
                let Some(updates) = body.get("updates").and_then(Value::as_object).cloned() else {
                    return Some(detail("400 Bad Request", "Missing updates object"));
                };
                let list = self.ensure_cron_jobs_mut();
                let Some(job) = list.iter_mut().find(|j| j["id"] == job_id) else {
                    return Some(detail("404 Not Found", "Job not found"));
                };
                if let Some(obj) = job.as_object_mut() {
                    for (k, v) in updates {
                        match k.as_str() {
                            "deliver" => {
                                let d = v
                                    .as_str()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or("local");
                                obj.insert("deliver".into(), Value::String(d.to_owned()));
                            }
                            "schedule" => {
                                let expr = v.as_str().map(str::trim).unwrap_or("");
                                obj.insert(
                                    "schedule".into(),
                                    json!({"expr": expr, "display": expr}),
                                );
                            }
                            "base_url" => {
                                let clean = v
                                    .as_str()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(|s| Value::String(s.trim_end_matches('/').to_owned()))
                                    .unwrap_or(Value::Null);
                                obj.insert("base_url".into(), clean);
                            }
                            "enabled" => {
                                let en = v.as_bool().unwrap_or(true);
                                obj.insert("enabled".into(), Value::Bool(en));
                                obj.insert(
                                    "state".into(),
                                    Value::String(if en { "scheduled" } else { "paused" }.into()),
                                );
                            }
                            _ => {
                                obj.insert(k, v);
                            }
                        }
                    }
                }
                Some(ok(job.clone()))
            }
            ("POST", p) if p.starts_with("/api/cron/jobs/") && p.ends_with("/cancel") => {
                if self.options.no_settings_routes {
                    return None;
                }
                let job_id = p
                    .trim_start_matches("/api/cron/jobs/")
                    .trim_end_matches("/cancel");
                if job_id.contains('/') || job_id.is_empty() {
                    return None;
                }
                let list = self.ensure_cron_jobs_mut();
                let Some(job) = list.iter_mut().find(|j| j["id"] == job_id) else {
                    return Some(detail("404 Not Found", "Job not found"));
                };
                let live_id = job
                    .get("live_execution")
                    .or_else(|| job.get("latest_execution"))
                    .and_then(|e| {
                        let st = e["status"].as_str().unwrap_or("").to_ascii_lowercase();
                        (st == "claimed" || st == "running")
                            .then(|| e["id"].as_str().map(ToOwned::to_owned))
                            .flatten()
                    });
                match live_id {
                    Some(exec_id) => {
                        if let Some(obj) = job.as_object_mut() {
                            obj.insert("live_execution".into(), Value::Null);
                            obj.insert(
                                "latest_execution".into(),
                                json!({"id": exec_id, "status": "cancelled"}),
                            );
                            obj.insert(
                                "last_cancel_reason".into(),
                                json!("cancelled on request (Stop)"),
                            );
                        }
                        Some(ok(json!({
                            "cancelled": true,
                            "execution_id": exec_id,
                            "job_id": job_id,
                        })))
                    }
                    None => Some(ok(json!({
                        "cancelled": false,
                        "detail": "No execution in flight",
                        "job_id": job_id,
                    }))),
                }
            }
            _ => None,
        }
    }
}
