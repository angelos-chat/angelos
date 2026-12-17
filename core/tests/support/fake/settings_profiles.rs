//! Fake gateway REST handlers for Profile Admin endpoints (`hermes_cli/web_routers/profiles.py`).

use serde_json::{json, Value};

use super::{detail, ok, Rest};
use super::super::{FakeProfile, FakeState};

fn valid_slug(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

fn profile_to_json(p: &FakeProfile) -> Value {
    let bot_title = p
        .ui_meta
        .get("hermes-bots")
        .and_then(|v| v.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    json!({
        "name": p.name,
        "path": p.path(),
        "is_default": p.is_default,
        "model": p.model,
        "provider": p.provider,
        "has_env": p.has_env,
        "skill_count": p.skill_count,
        "gateway_running": false,
        "description": p.description,
        "description_auto": p.description_auto,
        "display_name": p.display_name,
        "bot_title": bot_title,
        "distribution_name": Value::Null,
        "distribution_version": Value::Null,
        "distribution_source": Value::Null,
        "has_alias": !p.is_default,
    })
}

impl FakeState {
    pub(super) fn rest_settings_profiles(
        &mut self,
        verb: &str,
        path: &str,
        body: &Value,
    ) -> Option<Rest> {
        if path == "/api/profiles/sessions"
            || path.starts_with("/api/profiles/sessions/")
        {
            return None;
        }
        if path != "/api/profiles" && !path.starts_with("/api/profiles/") {
            return None;
        }

        // Preserve existing `rest_profiles` behavior for `DELETE /api/profiles/{name}`
        // unless `no_settings_routes` is enabled (DELETE existed before Batch 8).
        if verb == "DELETE"
            && path
                .strip_prefix("/api/profiles/")
                .is_some_and(|n| !n.is_empty() && !n.contains('/'))
        {
            return None;
        }

        if self.options.no_settings_routes {
            return None;
        }

        match (verb, path) {
            ("GET", "/api/profiles") => {
                let list: Vec<Value> = self.profiles_mut().iter().map(profile_to_json).collect();
                Some(ok(json!({ "profiles": list })))
            }
            ("POST", "/api/profiles") => {
                let name = body["name"].as_str().unwrap_or_default().trim().to_owned();
                if name.is_empty() || name == "default" || !valid_slug(&name) {
                    return Some(detail("400 Bad Request", "Invalid profile name"));
                }
                if self.profiles_mut().iter().any(|p| p.name == name) {
                    return Some(detail("409 Conflict", &format!("Profile '{name}' already exists.")));
                }
                let mut created = FakeProfile::new(&name);
                if let Some(cf) = body.get("clone_from").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                    let Some(src) = self.profiles_mut().iter().find(|p| p.name == cf).cloned() else {
                        return Some(detail("404 Not Found", &format!("Source profile '{cf}' not found.")));
                    };
                    if body.get("clone_config").and_then(Value::as_bool).unwrap_or(true) {
                        created.model = src.model;
                        created.provider = src.provider;
                    }
                }
                if let Some(m) = body.get("model").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    created.model = Some(m.to_owned());
                }
                if let Some(pr) = body.get("provider").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    created.provider = Some(pr.to_owned());
                }
                let soul_text = body.get("soul").and_then(Value::as_str).map(str::to_owned);
                let mut soul_set = false;
                let mut warning = Value::Null;
                if let Some(ref s) = soul_text {
                    if !s.is_empty() {
                        if self.settings.force_create_soul_fallback {
                            warning = Value::String("Profile created without SOUL.md; fallback required".to_owned());
                        } else {
                            created.soul = s.clone();
                            created.soul_exists = true;
                            soul_set = true;
                        }
                    }
                }
                let path = created.path();
                self.profiles.push(created);
                Some(ok(json!({
                    "ok": true,
                    "name": name,
                    "path": path,
                    "soul_set": soul_set,
                    "warning": warning,
                })))
            }
            ("POST", "/api/profiles/import") => {
                let archive = body["archive"].as_str().unwrap_or_default().trim().to_owned();
                if archive.is_empty() {
                    return Some(detail("400 Bad Request", "Archive path is required."));
                }
                let name = body
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("imported-profile")
                    .to_owned();
                if name == "default" || !valid_slug(&name) {
                    return Some(detail("400 Bad Request", "Invalid target profile name."));
                }
                if self.profiles_mut().iter().any(|p| p.name == name) {
                    return Some(detail("409 Conflict", &format!("Profile '{name}' already exists.")));
                }
                let mut imported = FakeProfile::new(&name);
                imported.description = format!("Imported from {archive}");
                let path = imported.path();
                self.profiles.push(imported);
                Some(ok(json!({ "ok": true, "name": name, "path": path, "desktop": {} })))
            }
            _ => self.rest_single_profile_subroute(verb, path, body),
        }
    }

    fn rest_single_profile_subroute(
        &mut self,
        verb: &str,
        path: &str,
        body: &Value,
    ) -> Option<Rest> {
        let rest = path.strip_prefix("/api/profiles/")?;
        let (name, sub) = match rest.split_once('/') {
            Some((n, s)) => (n, Some(s)),
            None => (rest, None),
        };
        if name.is_empty() {
            return None;
        }
        // Only handle recognized sub-routes so unknown routes still return None (404 Not Found).
        match (verb, sub) {
            ("PATCH", None) => {
                let new_name = body["new_name"].as_str().unwrap_or_default().trim().to_owned();
                let Some(idx) = self.profiles_mut().iter().position(|p| p.name == name) else {
                    return Some(detail("404 Not Found", &format!("Profile '{name}' not found.")));
                };
                if name == "default" {
                    self.profiles[idx].display_name = new_name.clone();
                    let p = &self.profiles[idx];
                    return Some(ok(json!({
                        "ok": true,
                        "name": "default",
                        "old_name": "default",
                        "new_name": "default",
                        "display_name": p.display_name,
                        "path": p.path(),
                    })));
                }
                if new_name == "default" || !valid_slug(&new_name) {
                    return Some(detail("400 Bad Request", "Invalid target profile slug."));
                }
                if self.profiles.iter().any(|p| p.name == new_name) {
                    return Some(detail("409 Conflict", &format!("Profile '{new_name}' already exists.")));
                }
                self.profiles[idx].previous_names.push(name.to_owned());
                self.profiles[idx].name = new_name.clone();
                let p_path = self.profiles[idx].path();
                for s in self.sessions.values_mut() {
                    if s.profile == name {
                        s.profile = new_name.clone();
                    }
                }
                Some(ok(json!({
                    "ok": true,
                    "name": new_name,
                    "old_name": name,
                    "new_name": new_name,
                    "display_name": "",
                    "path": p_path,
                })))
            }
            ("GET", Some("soul")) => {
                let Some(p) = self.profiles_mut().iter().find(|p| p.name == name) else {
                    return Some(detail("404 Not Found", &format!("Profile '{name}' not found.")));
                };
                Some(ok(json!({
                    "content": p.soul,
                    "exists": p.soul_exists || !p.soul.is_empty(),
                })))
            }
            ("PUT", Some("soul")) => {
                let content = body["content"].as_str().unwrap_or_default().to_owned();
                let Some(p) = self.profiles_mut().iter_mut().find(|p| p.name == name) else {
                    return Some(detail("404 Not Found", &format!("Profile '{name}' not found.")));
                };
                p.soul = content;
                p.soul_exists = true;
                Some(ok(json!({ "ok": true })))
            }
            ("PUT", Some("description")) => {
                let desc = body["description"].as_str().unwrap_or_default().to_owned();
                let Some(p) = self.profiles_mut().iter_mut().find(|p| p.name == name) else {
                    return Some(detail("404 Not Found", &format!("Profile '{name}' not found.")));
                };
                p.description = desc;
                p.description_auto = false;
                Some(ok(json!({ "ok": true })))
            }
            ("PUT", Some("model")) => {
                let Some(p) = self.profiles_mut().iter_mut().find(|p| p.name == name) else {
                    return Some(detail("404 Not Found", &format!("Profile '{name}' not found.")));
                };
                p.provider = body.get("provider").and_then(Value::as_str).map(str::to_owned);
                p.model = body.get("model").and_then(Value::as_str).map(str::to_owned);
                Some(ok(json!({ "ok": true })))
            }
            ("POST", Some("describe-auto")) => {
                let overwrite = body.get("overwrite").and_then(Value::as_bool).unwrap_or(false);
                let Some(p) = self.profiles_mut().iter_mut().find(|p| p.name == name) else {
                    return Some(detail("404 Not Found", &format!("Profile '{name}' not found.")));
                };
                if !p.description.is_empty() && !overwrite {
                    return Some(ok(json!({
                        "ok": false,
                        "reason": "already_has_description",
                        "description": p.description,
                        "description_auto": p.description_auto,
                    })));
                }
                if p.soul.trim().is_empty() {
                    return Some(ok(json!({
                        "ok": false,
                        "reason": "no_identity_files",
                        "description": p.description,
                        "description_auto": p.description_auto,
                    })));
                }
                let summary = format!("Auto summary for {} ({})", p.name, p.soul.chars().take(24).collect::<String>());
                p.description = summary.clone();
                p.description_auto = true;
                Some(ok(json!({
                    "ok": true,
                    "reason": Value::Null,
                    "description": summary,
                    "description_auto": true,
                })))
            }
            ("POST", Some("export")) => {
                if !self.profiles_mut().iter().any(|p| p.name == name) {
                    return Some(detail("404 Not Found", &format!("Profile '{name}' not found.")));
                }
                // `ProfileExport.extra_files: dict[str, str]` (`web_models.py:480-482`).
                let extra_ok = body.get("extra_files").map_or(true, |v| {
                    v.as_object().is_some_and(|m| m.values().all(Value::is_string))
                });
                if !extra_ok {
                    return Some(detail("422 Unprocessable Entity", "extra_files: Input should be a valid dictionary"));
                }
                let archive = body
                    .get("output")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("/tmp/{name}.hermes-profile.tar.gz"));
                Some(ok(json!({ "ok": true, "archive": archive })))
            }
            ("GET", Some("setup-command")) => {
                if !self.profiles_mut().iter().any(|p| p.name == name) {
                    return Some(detail("404 Not Found", &format!("Profile '{name}' not found.")));
                }
                let command = if name == "default" {
                    "hermes setup".to_owned()
                } else {
                    format!("{name} setup")
                };
                Some(ok(json!({ "command": command })))
            }
            _ => None,
        }
    }
}
