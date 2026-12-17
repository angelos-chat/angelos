//! The fake owner's Hermes Bots surface, modelled on the real handlers:
//!
//! * `profiles.list` / `create` / `describe` / `configure` / `set_asset` / `get_asset`:
//!   `tui_gateway/methods_profiles.py` (`_resolve_profile` 66: 4063 name required, 4064 not found;
//!   `profiles.list` 275 with `_canonical_session_row` 155 and `_profile_ui_meta_fields` 250;
//!   `profiles.create` 299: 4061 empty name, 4062 refusals with `data.type` / `message_parts`;
//!   `_configure_ui_meta` 499: per-key CAS, the 64 KB cap, `None` deletes, revisions survive a
//!   delete; `_configure_model` 553: a guarded pick answers `confirm_required` and writes nothing;
//!   `profiles.set_asset` 416: 4066 unknown asset, 4067 no data, 4068 bad base64, 4069 over 2 MB,
//!   4070 not PNG / JPEG / WebP, `clear` answers `removed`).
//! * `DELETE /api/profiles/{name}`: `hermes_cli/web_routers/profiles.py:885-902` (404 for an absent
//!   profile, 400 for `default`, `settlement_pending` partial success).
//! * `cron.manage`: `tui_gateway/methods_tools.py:1311-1338` over `tools/cronjob_tools.py`
//!   (`_action_list` 750, `_action_remove` 762, `_resolve_job_or_error` 1025: a tool-level failure is
//!   `success: false` + `error`, never an RPC error; `scoped` names the profile).
//! * `session.info`: `gateway/session_controls.py:569-574` (`{session_id}` only; `not_found`).
//!
//! Every RPC result is checked against the contract's result schema.

use serde_json::{json, Map, Value};

use super::super::contract::contract;
use super::{refusal, FakeState, Reply};

/// A profile on the fake gateway host.
#[derive(Debug, Clone, Default)]
pub struct FakeProfile {
    pub name: String,
    pub is_default: bool,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub description: String,
    pub display_name: String,
    pub soul: String,
    pub soul_exists: bool,
    pub description_auto: bool,
    pub has_env: bool,
    pub skill_count: u32,
    /// `profile.yaml`'s `ui_meta` mapping and `_ui_meta_revisions`.
    pub ui_meta: Map<String, Value>,
    pub revisions: Map<String, Value>,
    /// `assets/avatar.<ext>`: (ext, bytes).
    pub avatar: Option<(String, Vec<u8>)>,
    pub previous_names: Vec<String>,
}

impl FakeProfile {
    pub fn new(name: &str) -> Self {
        Self { name: name.into(), is_default: name == "default", ..Self::default() }
    }

    pub(super) fn path(&self) -> String {
        if self.is_default { "/home/ana/.hermes".into() } else { format!("/home/ana/.hermes/profiles/{}", self.name) }
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8) | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B64[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// `base64.b64decode(..., validate=True)`: the standard alphabet only, padded to a multiple of 4.
fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if bytes.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::new();
    for quad in bytes.chunks(4) {
        let mut n = 0u32;
        let mut pad = 0;
        for (i, &c) in quad.iter().enumerate() {
            let v = if c == b'=' && i >= 2 {
                pad += 1;
                0
            } else if pad > 0 {
                return None;
            } else {
                B64.iter().position(|&b| b == c)? as u32
            };
            n = (n << 6) | v;
        }
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Some(out)
}

/// `_ASSET_MAGIC`: the format is sniffed, never the declared mime.
fn sniff(blob: &[u8]) -> Option<&'static str> {
    if blob.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if blob.starts_with(b"\xff\xd8\xff") {
        Some("jpg")
    } else if blob.len() >= 12 && &blob[0..4] == b"RIFF" && &blob[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

fn mime_of(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "jpg" => "image/jpeg",
        _ => "image/webp",
    }
}

fn err(code: i64, message: &str) -> Reply {
    Err((code, message.into(), Value::Null))
}

/// `len(json.dumps(value))` as the owner measures the 64 KB cap (`methods_profiles.py:506`): the
/// default separators `", "` / `": "` and `ensure_ascii` (anything outside space..`~` escaped,
/// `\uXXXX`, an astral character as two).
pub fn python_dumps_len(value: &Value) -> usize {
    fn string_len(s: &str) -> usize {
        2 + s.chars().map(|c| match c {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            // Only ' '..='~' is written raw: `ESCAPE_ASCII = r'([\\"]|[^\ -~])'` (CPython
            // `json/encoder.py`, and `S_CHAR` in `_json.c`), so DEL (0x7F) is `\u007f`, 6 bytes
            // (Batch 5 residual 8 checked: no change).
            ' '..='~' => 1,
            c if (c as u32) > 0xFFFF => 12,
            _ => 6,
        }).sum::<usize>()
    }
    match value {
        Value::Null => 4,
        Value::Bool(b) => if *b { 4 } else { 5 },
        Value::Number(n) => n.to_string().len(),
        Value::String(s) => string_len(s),
        Value::Array(items) => 2 + items.iter().map(python_dumps_len).sum::<usize>() + 2 * items.len().saturating_sub(1),
        Value::Object(map) => {
            2 + map.iter().map(|(k, v)| string_len(k) + 2 + python_dumps_len(v)).sum::<usize>() + 2 * map.len().saturating_sub(1)
        }
    }
}

impl FakeState {
    /// The host's profiles, seeded on first use with the two every older test expects.
    pub fn profiles_mut(&mut self) -> &mut Vec<FakeProfile> {
        if !self.profiles_seeded {
            self.profiles_seeded = true;
            let mut work = FakeProfile::new("work");
            work.model = Some("m2".into());
            let mut default = FakeProfile::new("default");
            default.model = Some("m1".into());
            self.profiles = vec![work, default];
        }
        &mut self.profiles
    }

    pub(super) fn checked(&mut self, method: &str, result: Value) -> Reply {
        let problems = contract().validate_result(method, &result);
        self.violations.extend(problems.into_iter().map(|p| format!("fake answer: {p}")));
        Ok(result)
    }

    /// `_resolve_profile`.
    fn resolve_profile(&mut self, p: &Value) -> Result<usize, Reply> {
        let name = p["name"].as_str().unwrap_or_default().trim().to_owned();
        if name.is_empty() {
            return Err(err(4063, "name required"));
        }
        self.profiles_mut().iter().position(|x| x.name == name).ok_or_else(|| err(4064, &format!("profile '{name}' not found")))
    }

    /// `_canonical_session_row`: the profile's session titled exactly "Bot Chat", archived = absent.
    fn canonical_session_row(&self, profile: &str) -> Value {
        let found = self.sessions.iter().find(|(_, s)| s.profile == profile && s.title.as_deref() == Some("Bot Chat") && !s.archived);
        match found {
            Some((id, s)) => json!({"id": id, "resolved_id": id, "root_title": "Bot Chat", "title": "Bot Chat",
                "preview": s.messages.last().and_then(|m| m["content"].as_str()).unwrap_or_default(),
                "started_at": 1000.0, "last_active": 2000.0 + s.seq as f64, "message_count": s.messages.len(),
                "live_message_count": s.messages.len()}),
            None => Value::Null,
        }
    }

    fn last_session_row(&self, profile: &str) -> Value {
        let mut rows: Vec<(&String, &super::FakeSession)> =
            self.sessions.iter().filter(|(_, s)| s.profile == profile && !s.hidden).collect();
        rows.sort_by(|a, b| b.1.seq.cmp(&a.1.seq).then(a.0.cmp(b.0)));
        match rows.first() {
            Some((id, s)) => json!({"id": id, "resolved_id": id, "title": s.title.clone().unwrap_or_default(), "started_at": 1000.0,
                "last_active": 2000.0 + s.seq as f64, "message_count": s.messages.len(), "live_message_count": s.messages.len(),
                "preview": s.messages.last().and_then(|m| m["content"].as_str()).unwrap_or_default()}),
            None => Value::Null,
        }
    }

    pub(super) fn handle_bots(&mut self, method: &str, p: &Value) -> Option<Reply> {
        Some(match method {
            "profiles.list" => {
                let sessions = p.get("include_sessions").and_then(Value::as_bool) != Some(false);
                let profiles = self.profiles_mut().clone();
                let rows: Vec<Value> = profiles
                    .iter()
                    .map(|x| {
                        let mut row = json!({"name": x.name, "path": x.path(), "is_default": x.is_default, "model": x.model,
                            "provider": x.provider, "description": x.description, "display_name": x.display_name,
                            "skill_count": 0, "previous_names": x.previous_names, "ui_meta_revisions": x.revisions,
                            "has_avatar": x.avatar.is_some()});
                        if !x.ui_meta.is_empty() {
                            row["ui_meta"] = Value::Object(x.ui_meta.clone());
                        }
                        if sessions {
                            row["last_session"] = self.last_session_row(&x.name);
                            row["worker_session"] = Value::Null;
                            row["canonical_session"] = self.canonical_session_row(&x.name);
                        }
                        row
                    })
                    .collect();
                self.checked(method, json!({"profiles": rows, "bot_mode_protocol": true, "install_id": "inst-1"}))
            }
            "profiles.describe" => {
                let i = match self.resolve_profile(p) { Ok(i) => i, Err(e) => return Some(e) };
                let x = self.profiles[i].clone();
                let (skills, toolsets, pinned, mcp) = self.describe_capabilities(&x.name);
                self.checked(method, json!({"name": x.name, "description": x.description, "soul": x.soul,
                    "model": {"provider": x.provider.unwrap_or_default(), "default": x.model.unwrap_or_default()},
                    "skills": skills, "toolsets": toolsets, "toolsets_pinned": pinned, "mcp_servers": mcp}))
            }
            "profiles.configure" => {
                let i = match self.resolve_profile(p) { Ok(i) => i, Err(e) => return Some(e) };
                let mut applied = Map::new();
                if let Some(incoming) = p["ui_meta"].as_object() {
                    // Another writer lands between this client's read and its write.
                    if self.options.meta_races > 0 {
                        self.options.meta_races -= 1;
                        let x = &mut self.profiles[i];
                        let mut theirs = x.ui_meta.get("hermes-bots").cloned().unwrap_or_else(|| json!({}));
                        theirs["groups"] = json!(["their-room"]);
                        x.ui_meta.insert("hermes-bots".into(), theirs);
                        let next = x.revisions.get("hermes-bots").and_then(Value::as_i64).unwrap_or(0) + 1;
                        x.revisions.insert("hermes-bots".into(), json!(next));
                    }
                    applied.insert("ui_meta".into(), json!(false));
                    let x = &mut self.profiles[i];
                    if python_dumps_len(&Value::Object(incoming.clone())) <= 65536 {
                        let expected = p["ui_meta_expected_revisions"].as_object();
                        let mut conflicts = Map::new();
                        for key in incoming.keys().filter(|_| expected.is_some()) {
                            let wanted = expected.and_then(|e| e.get(key)).cloned().unwrap_or(Value::Null);
                            let actual = x.revisions.get(key).and_then(Value::as_i64).unwrap_or(0);
                            if wanted.as_i64() != Some(actual) {
                                conflicts.insert(key.clone(), json!({"expected": wanted, "actual": actual}));
                            }
                        }
                        if conflicts.is_empty() {
                            let mut revisions = Map::new();
                            for (key, value) in incoming {
                                if value.is_null() {
                                    x.ui_meta.remove(key);
                                } else {
                                    x.ui_meta.insert(key.clone(), value.clone());
                                }
                                let next = x.revisions.get(key).and_then(Value::as_i64).unwrap_or(0) + 1;
                                x.revisions.insert(key.clone(), json!(next));
                                revisions.insert(key.clone(), json!(next));
                            }
                            applied.insert("ui_meta".into(), json!(true));
                            applied.insert("ui_meta_revisions".into(), Value::Object(revisions));
                        } else {
                            let current: Map<String, Value> = incoming.keys().map(|k| (k.clone(), json!(x.revisions.get(k).and_then(Value::as_i64).unwrap_or(0)))).collect();
                            applied.insert("ui_meta_conflicts".into(), Value::Object(conflicts));
                            applied.insert("ui_meta_revisions".into(), Value::Object(current));
                        }
                    }
                }
                let name = self.profiles[i].name.clone();
                self.configure_capabilities(&name, p, &mut applied);
                let x = &mut self.profiles[i];
                if let Some(soul) = p["soul"].as_str() {
                    x.soul = soul.to_owned();
                    applied.insert("soul".into(), json!(true));
                }
                if let Some(description) = p["description"].as_str() {
                    x.description = description.trim().to_owned();
                    applied.insert("description".into(), json!(true));
                }
                let mut confirm = None;
                if let (Some(model), Some(provider)) = (p["model"].as_str().filter(|m| !m.is_empty()), p["provider"].as_str().filter(|m| !m.is_empty())) {
                    if self.options.guarded_models.iter().any(|g| g == model) && p["confirm_expensive_model"] != true {
                        confirm = Some(format!("{model} is expensive. Switch anyway?"));
                    } else {
                        let x = &mut self.profiles[i];
                        x.model = Some(model.to_owned());
                        x.provider = Some(provider.to_owned());
                        applied.insert("model".into(), json!(true));
                    }
                }
                let ok = applied.iter().all(|(k, v)| k.starts_with("ui_meta_") || v.as_bool() != Some(false));
                let mut out = json!({"ok": ok, "applied": applied});
                if let Some(message) = confirm {
                    out["confirm_required"] = json!(true);
                    out["confirm_message"] = json!(message);
                }
                self.checked(method, out)
            }
            "profiles.create" => {
                let name = p["name"].as_str().unwrap_or_default().trim().to_owned();
                let refuse = |message: String| -> Reply {
                    Err((4062, message.clone(), json!({"type": "ValueError", "message_parts": [message]})))
                };
                if name.is_empty() {
                    return Some(Err((4061, "name required".into(), json!({"type": "ValueError", "message_parts": ["profile name cannot be empty"]}))));
                }
                let valid = name.len() <= 64
                    && name.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                    && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
                if !valid || name == "default" {
                    return Some(refuse(format!("Invalid profile name '{name}'.")));
                }
                if self.profiles_mut().iter().any(|x| x.name == name) {
                    return Some(refuse(format!("Profile '{name}' already exists.")));
                }
                let mut made = FakeProfile::new(&name);
                if let Some(source) = p["clone_from"].as_str().filter(|s| !s.is_empty()) {
                    let Some(from) = self.profiles_mut().iter().find(|x| x.name == source).cloned() else {
                        return Some(refuse(format!("Source profile '{source}' does not exist.")));
                    };
                    made.soul = from.soul;
                    made.model = from.model;
                    made.provider = from.provider;
                }
                if let Some(d) = p["description"].as_str() {
                    made.description = d.trim().to_owned();
                }
                let soul_written = p["soul"].as_str().is_some_and(|s| !s.trim().is_empty());
                if soul_written {
                    made.soul = p["soul"].as_str().unwrap().to_owned();
                }
                let model_set = p["model"].as_str().is_some_and(|m| !m.is_empty()) && p["provider"].as_str().is_some_and(|m| !m.is_empty());
                if model_set {
                    made.model = p["model"].as_str().map(str::to_owned);
                    made.provider = p["provider"].as_str().map(str::to_owned);
                }
                let path = made.path();
                self.profiles_mut().push(made);
                let mut out = json!({"ok": true, "name": name, "path": path, "soul_written": soul_written, "model_set": model_set,
                    "mirrored": {"env": true, "auth": "shared", "model_inherited": !model_set, "voice": false}, "warnings": []});
                if p["report"] == true {
                    out["receipt"] = json!({"path": path, "display_path": format!("~/.hermes/profiles/{name}"), "launch_label": "default",
                        "source_label": p["clone_from"].as_str().map(|s| format!("cloned from {s}")).unwrap_or_else(|| "fresh".into()),
                        "skills_synced": 12, "skills_opted_out": false, "alias_path": null, "alias_collision": null,
                        "mirrored": {"env": true, "auth": "shared"}, "warnings": [], "cloned_plugins": [], "memory_provider": null,
                        "channels_left_behind": [], "shared_channels": [], "served_now": true});
                }
                self.checked(method, out)
            }
            "profiles.set_asset" => {
                let asset = p["asset"].as_str().unwrap_or("avatar").trim().to_lowercase();
                if p["name"].as_str().unwrap_or_default().trim().is_empty() {
                    return Some(err(4063, "name required"));
                }
                if asset != "avatar" {
                    return Some(err(4066, &format!("unknown asset '{asset}' (supported: avatar)")));
                }
                let i = match self.resolve_profile(p) { Ok(i) => i, Err(e) => return Some(e) };
                if p["clear"] == true {
                    let removed = u64::from(self.profiles[i].avatar.take().is_some());
                    return Some(self.checked(method, json!({"ok": true, "asset": asset, "size": 0, "removed": removed})));
                }
                let data = p["data"].as_str().unwrap_or_default();
                if data.is_empty() {
                    return Some(err(4067, "data required (data URL or base64)"));
                }
                let body = ["image/png", "image/jpeg", "image/webp"]
                    .iter()
                    .find_map(|m| data.strip_prefix(&format!("data:{m};base64,")))
                    .unwrap_or(data);
                let Some(blob) = base64_decode(body) else { return Some(err(4068, "data is not valid base64")) };
                if blob.len() > 2_000_000 {
                    return Some(err(4069, &format!("asset too large ({} bytes; max 2MB)", blob.len())));
                }
                let Some(ext) = sniff(&blob) else { return Some(err(4070, "unsupported image format (PNG/JPEG/WebP only)")) };
                let size = blob.len();
                self.profiles[i].avatar = Some((ext.into(), blob));
                self.checked(method, json!({"ok": true, "asset": asset, "size": size}))
            }
            "profiles.get_asset" => {
                let i = match self.resolve_profile(p) { Ok(i) => i, Err(e) => return Some(e) };
                let out = match &self.profiles[i].avatar {
                    Some((ext, blob)) => json!({"found": true, "mime": mime_of(ext), "size": blob.len(),
                        "data": format!("data:{};base64,{}", mime_of(ext), base64_encode(blob))}),
                    None => json!({"found": false}),
                };
                self.checked(method, out)
            }
            "cron.manage" => {
                let profile = p["profile"].as_str().filter(|x| !x.is_empty()).map(str::to_owned)
                    .or_else(|| self.options.launch_profile.clone()).unwrap_or_else(|| "default".into());
                let action = p["action"].as_str().unwrap_or("list").to_owned();
                let jobs = self.routines.entry(profile.clone()).or_default();
                let out = match action.as_str() {
                    "list" => {
                        let all = p["include_disabled"] == true;
                        let rows: Vec<Value> = jobs.iter().filter(|j| all || j["enabled"] != false).cloned().collect();
                        let mut out = json!({"success": true, "count": rows.len(), "jobs": rows});
                        if p["profile"].as_str().is_some_and(|x| !x.is_empty()) {
                            out["scoped"] = json!(profile);
                        }
                        out
                    }
                    "pause" | "resume" | "remove" => {
                        let reference = p["name"].as_str().unwrap_or_default();
                        match jobs.iter().position(|j| j["job_id"] == reference || j["name"] == reference) {
                            None => json!({"success": false, "error": format!("Job with ID or name '{reference}' not found. Use cronjob(action='list') to inspect jobs.")}),
                            Some(at) if action == "remove" => {
                                let job = jobs.remove(at);
                                json!({"success": true, "message": format!("Cron job '{}' removed.", job["name"].as_str().unwrap_or_default()),
                                    "removed_job": {"id": job["job_id"], "name": job["name"], "schedule": job["schedule"]}})
                            }
                            Some(at) => {
                                let resume = action == "resume";
                                jobs[at]["enabled"] = json!(resume);
                                jobs[at]["state"] = json!(if resume { "scheduled" } else { "paused" });
                                json!({"success": true, "job": jobs[at].clone()})
                            }
                        }
                    }
                    _ => return Some(err(4016, &format!("unknown cron action: {action}"))),
                };
                self.checked(method, out)
            }
            // `gateway/session_readiness.py` (`readiness(runtime=True)`): a profile without a usable
            // provider answers `ok: false` with why.
            "setup.runtime_check" => {
                let profile = p["profile"].as_str().unwrap_or("default").to_owned();
                let ready = self.profiles_mut().iter().any(|x| x.name == profile && x.provider.as_deref() != Some("none"));
                let out = if ready { json!({"ok": true, "profile": profile}) }
                    else { json!({"ok": false, "profile": profile, "error": "No LLM provider configured for this profile."}) };
                self.checked(method, out)
            }
            "session.info" => {
                let sid = p["session_id"].as_str().unwrap_or_default().to_owned();
                let Some(s) = self.sessions.get(&sid) else { return Some(Err(refusal("not_found"))) };
                let out = json!({"source": s.source, "lazy": s.messages.is_empty(), "profile_id": "/home/ana/.hermes",
                    "desktop_protocol": "canonical-v1", "profile_name": s.profile, "title": s.title, "archived": s.archived, "model": s.model});
                self.checked(method, out)
            }
            _ => return None,
        })
    }

    /// `DELETE /api/profiles/{name}`.
    pub(super) fn rest_profiles(&mut self, verb: &str, path: &str) -> Option<(&'static str, &'static str, String)> {
        let name = path.strip_prefix("/api/profiles/").filter(|n| !n.is_empty() && !n.contains('/'))?;
        if verb != "DELETE" {
            return None;
        }
        let reply = |status: &'static str, v: Value| (status, "application/json", v.to_string());
        if name == "default" {
            return Some(reply("400 Bad Request", json!({"detail": "Cannot delete the default profile."})));
        }
        let Some(at) = self.profiles_mut().iter().position(|x| x.name == name) else {
            return Some(reply("404 Not Found", json!({"detail": format!("Profile '{name}' does not exist.")})));
        };
        let gone = self.profiles.remove(at);
        self.sessions.retain(|_, s| s.profile != name);
        self.routines.remove(name);
        if self.options.profile_delete_pending {
            return Some(reply("200 OK", json!({"ok": true, "path": gone.path(), "identity_settled": false, "settlement_pending": true,
                "retry_command": format!("hermes profile delete {name} --yes")})));
        }
        Some(reply("200 OK", json!({"ok": true, "path": gone.path()})))
    }
}
