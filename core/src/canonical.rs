//! Canonical session-authority adapter, a port of Hermes Desktop's
//! `apps/desktop/src/api/canonical-protocol.ts` (`CanonicalDesktopProtocol`).
//!
//! It is pure state: the connection calls [`CanonicalState::prepare`] before sending a request,
//! [`CanonicalState::result`] / [`CanonicalState::failure`] with the answer, and
//! [`CanonicalState::event`] for every session event. It tracks, per (profile, session):
//! - the CAS `revision` metadata edits must present (`session.mutate expected_revision`),
//! - the `execution_generation` controls must present (interrupt / steer / responds),
//! - open approval / clarify prompts keyed by `prompt_id`,
//! - retained mutations (a retry after a lost reply re-sends the same `request_id`),
//! - the owner's one-time model-confirm tokens, and turns recovered as `unknown`.

use std::collections::HashMap;

use serde_json::{json, Map, Value};

use crate::error::{HermesError, Result};

pub type Params = Map<String, Value>;

/// PendingControls stamps the particular prompt (including when pruning an old one),
/// while session_events.publish stamps the envelope from shared session state.
fn prompt_generation(payload: &Value, envelope: Option<i64>) -> Option<i64> {
    payload.get("execution_generation").and_then(Value::as_i64).or(envelope)
}

pub fn canonical_profile(profile: Option<&Value>) -> String {
    profile.and_then(Value::as_str).filter(|p| !p.is_empty()).unwrap_or("default").to_owned()
}

/// `canonicalSessionKey`: `[profile, id]`.
pub fn session_key(id: &str, profile: Option<&Value>) -> String {
    json!([canonical_profile(profile), id]).to_string()
}

fn unavailable(message: &str) -> HermesError {
    HermesError::Unavailable { message: message.into() }
}

fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn str_of<'a>(params: &'a Params, key: &str) -> Option<&'a str> {
    params.get(key).and_then(Value::as_str)
}

/// `slashMutation`: typed directives that are canonical mutations, not gateway slash commands.
pub fn slash_mutation(command: &str) -> Option<(String, Params)> {
    let trimmed = command.trim().trim_start_matches('/');
    let mut parts = trimmed.split_whitespace();
    let name = parts.next()?;
    let rest: Vec<&str> = parts.collect();
    let arg = rest.join(" ");
    if name == "model" {
        let kept: Vec<&str> = rest
            .iter()
            .enumerate()
            .filter(|(i, t)| **t != "--session" || (*i > 0 && rest[i - 1] == "--provider"))
            .map(|(_, t)| *t)
            .collect();
        let model = kept.first()?;
        if model.starts_with('-') {
            return None;
        }
        if kept.len() == 1 {
            return Some(("model".into(), obj(json!({"model": model}))));
        }
        let pick = picker_model_mutation(&kept.join(" "))?;
        return Some(("model".into(), pick));
    }
    let field = match name {
        "branch" => "title",
        "compress" => "focus",
        _ => return None,
    };
    let mut payload = Params::new();
    if !arg.is_empty() {
        payload.insert(field.into(), json!(arg));
    }
    Some((name.to_owned(), payload))
}

/// `pickerModelMutation`: `<model> --provider <id> [--session]` → `{model, provider}`.
pub fn picker_model_mutation(value: &str) -> Option<Params> {
    let tokens: Vec<&str> = value.split_whitespace().collect();
    let (model, flags) = tokens.split_first()?;
    let flags = if flags.last() == Some(&"--session") { &flags[..flags.len() - 1] } else { flags };
    if model.starts_with('-') || flags.len() != 2 || flags[0] != "--provider" || flags[1].starts_with('-') {
        return None;
    }
    Some(obj(json!({"model": model, "provider": flags[1]})))
}

fn obj(v: Value) -> Params {
    match v {
        Value::Object(m) => m,
        _ => Params::new(),
    }
}

/// A snapshot row that is a user turn /undo may rewind to (`isUserTurn`, desktop
/// `slash-session-commands.ts`): a live user row with a durable id, not a compaction summary.
pub fn is_user_turn(row: &Value) -> bool {
    let kind = row.get("display_kind").and_then(Value::as_str);
    let text = row.get("content").or_else(|| row.get("text")).and_then(Value::as_str).unwrap_or_default();
    row.get("role").and_then(Value::as_str) == Some("user")
        && matches!(kind, None | Some("") | Some("steer"))
        && row.get("row_id").and_then(Value::as_i64).is_some()
        && row.get("archived").and_then(Value::as_bool) != Some(true)
        && !COMPACTION_MARKERS.iter().any(|m| text.contains(m))
}

/// `config.set` keys the owner serves (`CanonicalConfigSetParams`), and those taking a `scope`.
const CANONICAL_CONFIG_KEYS: &[&str] = &[
    "busy", "verbose", "yolo", "show_reasoning", "model", "reasoning", "fast", "daybreak", "personality", "approvals.mode",
    "voice.voice_chat_mode", "display.message_reactions", "display.in_app_tips", "display.in_app_tours",
];
const SCOPED_CONFIG_KEYS: &[&str] = &["reasoning", "yolo"];
/// Levels `parse_reasoning_effort` accepts: a session `/reasoning <level>` is a mutation.
const REASONING_EFFORTS: &[&str] = &["none", "false", "disabled", "minimal", "low", "medium", "high", "xhigh", "max", "ultra"];
/// Value-setting mutations: a later acknowledged edit retires an older retained one.
const VALUE_OPERATIONS: &[&str] = &["rename", "archive", "model", "reasoning", "workspace"];
/// Desktop method names that travel as `session.mutate` (the owner refuses the legacy names with
/// -32601: `tests/hermes_cli/serve_handler_ledger.json`). `session.delete` is this port's name for
/// the owner's `delete` operation, used when a gateway gives REST no credential.
const MUTATION_METHODS: &[&str] = &[
    "session.title", "session.archive", "session.model", "session.branch", "session.compress", "session.rewind",
    "session.workspace.move", "session.delete",
];
/// Edits that present the session's revision: attach first when it is not known yet (desktop's
/// `PARENT_ATTACH_REQUIRED` and `session.rewind` in `ATTACH_REQUIRED`, `api/client.ts`).
pub const REVISION_REQUIRED: &[&str] = &[
    "session.title", "session.archive", "session.branch", "session.compress", "session.rewind", "session.workspace.move",
    "session.delete",
];
/// Rows whose text marks a compaction summary, never a user turn to rewind to.
const COMPACTION_MARKERS: &[&str] = &["[CONTEXT COMPACTION", "[CONTEXT SUMMARY]:", "[END OF PRIOR CONTEXT"];
const POLICY_EDIT_METHODS: &[&str] = &["slash.exec", "config.set"];

/// Methods that need this socket's subscription to the session first (`ATTACH_REQUIRED`), plus
/// the uploads (`image.attach_bytes`, `file.attach`) and the side agents (`prompt.btw`,
/// `prompt.background`), which the owner refuses with `permission_denied` for an unsubscribed
/// session (`gateway/session_images.py`, `gateway/session_ancillary.py` `attach_file`,
/// `gateway/session_tui_side.py` `_admit`).
pub const ATTACH_REQUIRED: &[&str] = &[
    "prompt.submit", "approval.respond", "clarify.respond", "session.interrupt", "session.redirect", "session.steer",
    "prompt.cancel", "session.rewind", "prompt.steer_queued", "prompt.replace_queued", "image.attach_bytes",
    "file.attach", "prompt.btw", "prompt.background",
];

#[derive(Debug, Clone)]
struct PromptRecord {
    session_id: String,
    profile: String,
    kind: String,
    execution_generation: Option<i64>,
}

#[derive(Debug, Clone)]
struct Confirmation {
    token: String,
    sent: bool,
}

#[derive(Debug, Clone)]
struct LostTurn {
    session_id: String,
    profile: String,
    generation: i64,
}

/// What the owner asked the UI after a mutation (`confirmation_required`).
#[derive(Debug, Clone, PartialEq)]
pub struct ModelConfirmation {
    pub payload: Params,
    pub message: Option<String>,
}

/// Prompt delivery must agree with the state used to prepare answers.
pub enum EventEffect {
    Other,
    Confirmation(ModelConfirmation),
    Requested(Option<i64>),
    Settled { ids: Vec<String>, generation: Option<i64> },
}

#[derive(Debug, Default)]
pub struct CanonicalState {
    creates: HashMap<String, String>,
    revisions: HashMap<String, i64>,
    generations: HashMap<String, i64>,
    prompts: HashMap<String, PromptRecord>,
    /// JSON `[owner, operation, payload|null]` → the retained `session.mutate` params.
    mutations: HashMap<String, Params>,
    model_confirmations: HashMap<String, Confirmation>,
    unknown_admissions: HashMap<String, LostTurn>,
}

impl CanonicalState {
    pub fn revision(&self, session_id: &str, profile: Option<&Value>) -> Option<i64> {
        self.revisions.get(&session_key(session_id, profile)).copied()
    }

    pub fn generation(&self, session_id: &str, profile: Option<&Value>) -> Option<i64> {
        self.generations.get(&session_key(session_id, profile)).copied()
    }

    pub fn has_prompt(&self, prompt_id: &str, profile: Option<&Value>) -> bool {
        self.prompts.contains_key(&session_key(prompt_id, profile))
    }

    /// A typed /undo whose reply was lost is still retained for its exact retry.
    pub fn retains_derived_rewind(&self, session_id: &str, profile: Option<&Value>) -> bool {
        self.mutations.contains_key(&json!([session_key(session_id, profile), "rewind", Value::Null]).to_string())
    }

    /// The wire method for a prepared request.
    pub fn wire(&self, method: &str, prepared: &Params) -> String {
        if MUTATION_METHODS.contains(&method)
            || (POLICY_EDIT_METHODS.contains(&method) && prepared.get("operation").is_some_and(Value::is_string))
        {
            return "session.mutate".into();
        }
        method.to_owned()
    }

    /// Canonical params for `method`: identities, fences and closed key sets applied. Errors are
    /// refusals before the wire (a stale prompt, a session whose fences are unknown).
    pub fn prepare(&mut self, method: &str, params: &Params) -> Result<Params> {
        let mut prepared = self.prepare_payload(method, params)?;
        if method != "session.create" {
            if let Some(profile) = params.get("profile").filter(|p| !p.is_null()) {
                prepared.insert("profile".into(), profile.clone());
            }
        }
        Ok(prepared)
    }

    fn prepare_payload(&mut self, method: &str, params: &Params) -> Result<Params> {
        if let Some(mutation) = self.prepare_mutation(method, params)? {
            return Ok(mutation);
        }
        let profile = params.get("profile");
        let sid = str_of(params, "session_id").unwrap_or_default().to_owned();
        match method {
            "prompt.submit" => {
                self.retire_mutations(&session_key(&sid, profile), None);
                let mut out = params.clone();
                out.remove("profile");
                if !out.get("submission_id").is_some_and(Value::is_string) && !out.get("input_id").is_some_and(Value::is_string) {
                    out.insert("submission_id".into(), json!(new_id()));
                }
                Ok(out)
            }
            "session.create" => Ok(self.prepare_create(params)?),
            "session.interrupt" | "session.redirect" | "session.steer" => {
                let generation = params
                    .get("execution_generation")
                    .and_then(Value::as_i64)
                    .or_else(|| self.generations.get(&session_key(&sid, profile)).copied())
                    .ok_or_else(|| unavailable("Session execution identity unavailable; reconnect before controlling this turn"))?;
                let mut out = params.clone();
                out.remove("profile");
                out.insert("execution_generation".into(), json!(generation));
                Ok(out)
            }
            "prompt.resolve_unknown" => {
                let admission = str_of(params, "admission_id").unwrap_or_default();
                let lost = self
                    .unknown_admissions
                    .get(&session_key(admission, profile))
                    .filter(|l| l.session_id == sid && l.profile == canonical_profile(profile))
                    .ok_or_else(|| unavailable("Admission is not an unknown lost turn; reopen the session before acknowledging"))?;
                Ok(obj(json!({"session_id": sid, "admission_id": admission, "execution_generation": lost.generation})))
            }
            "approval.respond" | "clarify.respond" => self.prepare_prompt_response(method, params),
            "config.set" => {
                let key = str_of(params, "key").unwrap_or_default();
                let scoped = params.contains_key("scope");
                if !CANONICAL_CONFIG_KEYS.contains(&key) || (scoped && !SCOPED_CONFIG_KEYS.contains(&key)) {
                    return Err(unavailable(&format!("Changing {key} is not available on the shared gateway yet")));
                }
                let mut out = params.clone();
                out.remove("profile");
                Ok(out)
            }
            _ => {
                let mut out = params.clone();
                out.remove("profile");
                Ok(out)
            }
        }
    }

    fn prepare_mutation(&mut self, method: &str, params: &Params) -> Result<Option<Params>> {
        let sid = str_of(params, "session_id").unwrap_or_default().to_owned();
        let profile = params.get("profile").cloned();
        let profile = profile.as_ref();
        match method {
            "session.title" => {
                let payload = obj(json!({"title": params.get("title").cloned().unwrap_or(Value::Null)}));
                return self.retained_mutation(&sid, profile, "rename", payload, false, false).map(Some);
            }
            "session.archive" => {
                let payload = obj(json!({"archived": params.get("archived").cloned().unwrap_or(Value::Null)}));
                return self.retained_mutation(&sid, profile, "archive", payload, false, false).map(Some);
            }
            "session.model" => {
                let mut payload = params.get("payload").and_then(Value::as_object).cloned().unwrap_or_default();
                if let Some(token) = str_of(params, "confirm") {
                    payload.insert("confirm".into(), json!(token));
                }
                return self.retained_mutation(&sid, profile, "model", payload, true, false).map(Some);
            }
            "session.branch" => {
                // `branchBoundary`: a message-level branch keeps rows through a durable row id;
                // without one the whole active transcript is copied.
                let mut payload = Params::new();
                if let Some(through) = params.get("through_message_id").filter(|v| !v.is_null()) {
                    match through.as_i64().filter(|n| *n > 0) {
                        Some(n) => payload.insert("through_message_id".into(), json!(n)),
                        None => return Err(unavailable("This message is not saved yet; wait for it to settle, then branch from it again")),
                    };
                }
                if let Some(title) = str_of(params, "title").map(str::trim).filter(|t| !t.is_empty()) {
                    payload.insert("title".into(), json!(title));
                }
                return self.retained_mutation(&sid, profile, "branch", payload, true, false).map(Some);
            }
            "session.compress" => {
                let mut payload = Params::new();
                if let Some(focus) = str_of(params, "focus_topic").map(str::trim).filter(|t| !t.is_empty()) {
                    payload.insert("focus".into(), json!(focus));
                }
                return self.retained_mutation(&sid, profile, "compress", payload, true, false).map(Some);
            }
            "session.rewind" => {
                // A typed /undo derives its target from a snapshot: retained by operation alone, so
                // a retry after a lost reply re-presents the original target (`fencedMutation`).
                let derived = params.get("derived_target").and_then(Value::as_bool) == Some(true);
                if derived && params.get("target_message_id").is_none_or(Value::is_null) {
                    let key = json!([session_key(&sid, profile), "rewind", Value::Null]).to_string();
                    return self
                        .mutations
                        .get(&key)
                        .cloned()
                        .map(Some)
                        .ok_or_else(|| unavailable("No retained rewind to replay"));
                }
                let target = params
                    .get("target_message_id")
                    .and_then(Value::as_i64)
                    .filter(|n| *n > 0)
                    .ok_or_else(|| unavailable("This message is not saved yet; it cannot be rewound to"))?;
                let payload = obj(json!({"target_message_id": target}));
                return self.retained_mutation(&sid, profile, "rewind", payload, true, derived).map(Some);
            }
            "session.workspace.move" => {
                let cwd = str_of(params, "cwd").map(str::trim).filter(|c| !c.is_empty()).unwrap_or_default();
                if cwd.is_empty() {
                    return Err(unavailable("Choose a folder to move the session to"));
                }
                return self.retained_mutation(&sid, profile, "workspace", obj(json!({"cwd": cwd})), true, false).map(Some);
            }
            "session.delete" => return self.retained_mutation(&sid, profile, "delete", Params::new(), true, false).map(Some),
            _ => {}
        }
        if method == "config.set" {
            let key = str_of(params, "key").unwrap_or_default();
            if key == "reasoning" && str_of(params, "scope") != Some("global") {
                let effort = params.get("value").map(crate::protocol::value_text).unwrap_or_default().trim().to_lowercase();
                if REASONING_EFFORTS.contains(&effort.as_str()) {
                    return self.retained_mutation(&sid, profile, "reasoning", obj(json!({"effort": effort})), true, false).map(Some);
                }
            }
            if key == "model" {
                let value = params.get("value").map(crate::protocol::value_text).unwrap_or_default();
                if let Some(pick) = picker_model_mutation(&value) {
                    let payload = self.confirmed_model(params, pick);
                    return self.retained_mutation(&sid, profile, "model", payload, true, false).map(Some);
                }
            }
        }
        if method == "slash.exec" {
            if let Some((operation, payload)) = slash_mutation(str_of(params, "command").unwrap_or_default()) {
                let payload = if operation == "model" { self.confirmed_model(params, payload) } else { payload };
                return self.retained_mutation(&sid, profile, &operation, payload, true, false).map(Some);
            }
        }
        Ok(None)
    }

    fn retained_mutation(
        &mut self,
        sid: &str,
        profile: Option<&Value>,
        operation: &str,
        payload: Params,
        with_generation: bool,
        derived: bool,
    ) -> Result<Params> {
        let owner = session_key(sid, profile);
        let key = json!([owner, operation, if derived { Value::Null } else { Value::Object(payload.clone()) }]).to_string();
        self.retire_mutations(&owner, Some(&key));
        if let Some(retained) = self.mutations.get(&key) {
            return Ok(retained.clone());
        }
        let revision = self
            .revisions
            .get(&owner)
            .copied()
            .ok_or_else(|| unavailable("Session revision unavailable; reopen the session before editing it"))?;
        let generation = self.generations.get(&owner).copied();
        if with_generation && generation.is_none() {
            return Err(unavailable("Session execution identity unavailable; reconnect before this command"));
        }
        let mut mutation = obj(json!({
            "session_id": sid, "request_id": new_id(), "expected_revision": revision,
            "operation": operation, "payload": Value::Object(payload),
        }));
        if with_generation {
            mutation.insert("expected_generation".into(), json!(generation));
        }
        self.mutations.insert(key, mutation.clone());
        Ok(mutation)
    }

    /// Only a session's very next control may retry an ambiguous one: any other verb retires the rest.
    fn retire_mutations(&mut self, owner: &str, keep: Option<&str>) {
        self.mutations.retain(|key, _| {
            Some(key.as_str()) == keep || serde_json::from_str::<Value>(key).ok().and_then(|k| k.get(0).cloned()) != Some(json!(owner))
        });
    }

    fn forget_mutation(&mut self, request_id: Option<&Value>) {
        self.mutations.retain(|_, m| m.get("request_id") != request_id);
    }

    fn model_confirmation_key(&self, sid: &str, profile: Option<&Value>, payload: &Params) -> String {
        let mut target = payload.clone();
        target.remove("confirm");
        json!([session_key(sid, profile), Value::Object(target)]).to_string()
    }

    /// A user-confirmed resend of a guarded model carries the owner's token; a retry of a sent
    /// confirmation re-sends it verbatim.
    fn confirmed_model(&mut self, params: &Params, payload: Params) -> Params {
        let sid = str_of(params, "session_id").unwrap_or_default();
        let key = self.model_confirmation_key(sid, params.get("profile"), &payload);
        let confirmed = params.get("confirm_expensive_model").and_then(Value::as_bool) == Some(true);
        let Some(confirmation) = self.model_confirmations.get_mut(&key) else { return payload };
        if !(confirmed || confirmation.sent) {
            return payload;
        }
        confirmation.sent = true;
        let mut out = payload;
        out.insert("confirm".into(), json!(confirmation.token));
        out
    }

    fn settle_model_confirmation(&mut self, prepared: &Params) {
        if str_of(prepared, "operation") != Some("model") {
            return;
        }
        let Some(payload) = prepared.get("payload").and_then(Value::as_object) else { return };
        let Some(token) = payload.get("confirm").and_then(Value::as_str) else { return };
        let key = self.model_confirmation_key(str_of(prepared, "session_id").unwrap_or_default(), prepared.get("profile"), payload);
        if self.model_confirmations.get(&key).is_some_and(|c| c.token == token) {
            self.model_confirmations.remove(&key);
        }
    }

    /// `prepareCreate`: closed key set, `source: gui`, a retained `request_id` per intent.
    fn prepare_create(&mut self, input: &Params) -> Result<Params> {
        let mut params = input.clone();
        let effort = params.remove("reasoning_effort");
        let fast = params.remove("fast");
        let picked = params.remove("service_tier");
        let tier = picked
            .as_ref()
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .or_else(|| match fast.as_ref().and_then(Value::as_bool) {
                Some(true) => Some("priority".into()),
                Some(false) => Some("normal".into()),
                None => None,
            });
        if let Some(effort) = effort.as_ref().and_then(Value::as_str).filter(|e| !e.is_empty()) {
            params.insert("reasoning".into(), json!(effort));
        }
        if let Some(tier) = tier {
            params.insert("service_tier".into(), json!(tier));
        }
        params.retain(|_, v| !v.is_null());
        const ALLOWED: &[&str] = &[
            "request_id", "source", "cwd", "model", "provider", "toolsets", "reasoning", "profile", "cols", "title", "hidden",
            "follow_profile_config", "service_tier", "cwd_explicit", "project_id",
        ];
        let unsupported: Vec<&str> = params.keys().map(String::as_str).filter(|k| !ALLOWED.contains(k)).collect();
        if !unsupported.is_empty() {
            return Err(unavailable(&format!(
                "Canonical gateway does not support explicit session options: {}",
                unsupported.join(", ")
            )));
        }
        const KEPT: &[&str] = &[
            "request_id", "cwd", "model", "provider", "toolsets", "reasoning", "title", "hidden", "follow_profile_config",
            "service_tier", "cwd_explicit", "project_id",
        ];
        let mut result: Params = params
            .iter()
            .filter(|(k, v)| KEPT.contains(&k.as_str()) || (k.as_str() == "profile" && v.as_str().is_some_and(|p| !p.is_empty())))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let explicit = str_of(&params, "request_id")
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let request_id = match explicit {
            Some(id) => id,
            None => {
                let key = Value::Object(result.clone()).to_string();
                let id = self.creates.get(&key).cloned().unwrap_or_else(new_id);
                self.creates.insert(key, id.clone());
                id
            }
        };
        result.insert("request_id".into(), json!(request_id));
        result.insert("source".into(), json!("gui"));
        Ok(result)
    }

    /// Answer the exact projected prompt, at the generation it was raised in.
    fn prepare_prompt_response(&mut self, method: &str, params: &Params) -> Result<Params> {
        let id = str_of(params, "prompt_id").or_else(|| str_of(params, "request_id")).unwrap_or_default().to_owned();
        let profile = params.get("profile");
        let prompt = self.prompts.get(&session_key(&id, profile));
        let sid = str_of(params, "session_id").map(str::to_owned).or_else(|| prompt.map(|p| p.session_id.clone()));
        let Some((prompt, sid)) = prompt.zip(sid) else {
            return Err(unavailable("Prompt is stale or unavailable; reconnect before responding"));
        };
        if prompt.session_id != sid
            || prompt.profile != canonical_profile(profile)
            || method.strip_suffix(".respond") != Some(prompt.kind.as_str())
        {
            return Err(unavailable("Prompt is stale or unavailable; reconnect before responding"));
        }
        let current = self.generation(&sid, profile);
        if method == "approval.respond" {
            let displayed = params.get("execution_generation").and_then(Value::as_i64);
            if displayed != prompt.execution_generation || displayed != current {
                return Err(crate::error::stale_prompt());
            }
        } else if prompt.execution_generation != current {
            return Err(unavailable("Prompt is stale or unavailable; reconnect before responding"));
        }
        let field = if method == "approval.respond" { "choice" } else { "answer" };
        let value = params.get(field).cloned().unwrap_or_else(|| json!(""));
        Ok(obj(json!({"session_id": sid, "execution_generation": prompt.execution_generation, "prompt_id": id, field: value})))
    }

    /// A refusal of a value pick (model / reasoning) naming fresh fences is retried once at them.
    pub fn retryable_fence(&self, prepared: &Params, data: Option<&Value>) -> bool {
        let Some(data) = data else { return false };
        let current = self.mutations.values().any(|m| m.get("request_id") == prepared.get("request_id"));
        let reason = data.get("reason").and_then(Value::as_str);
        current
            && matches!(str_of(prepared, "operation"), Some("model" | "reasoning"))
            && data.get("revision").is_some_and(Value::is_i64)
            && matches!(reason, Some("revision_conflict" | "stale_generation"))
    }

    /// The request failed. `data` is the owner's refusal data (`None` for a transport failure,
    /// whose outcome is unknown: retained ids and tokens stay for an exact retry).
    pub fn failure(&mut self, prepared: &Params, data: Option<&Value>) {
        let reason = data.and_then(|d| d.get("reason")).and_then(Value::as_str);
        if reason.is_some() {
            self.settle_model_confirmation(prepared);
        }
        let operation = str_of(prepared, "operation");
        if reason.is_some() && operation == Some("rewind") {
            self.forget_mutation(prepared.get("request_id"));
        }
        let fence = matches!(reason, Some("revision_conflict" | "stale_generation"))
            || (reason == Some("session_busy") && matches!(operation, Some("rewind" | "workspace")));
        if !fence {
            return;
        }
        self.forget_mutation(prepared.get("request_id"));
        let owner = session_key(str_of(prepared, "session_id").unwrap_or_default(), prepared.get("profile"));
        let data = data.unwrap_or(&Value::Null);
        if let Some(revision) = data.get("revision").and_then(Value::as_i64) {
            if revision > self.revisions.get(&owner).copied().unwrap_or(-1) {
                self.revisions.insert(owner.clone(), revision);
            }
        }
        if let Some(generation) = data.get("execution_generation").and_then(Value::as_i64) {
            if generation > self.generations.get(&owner).copied().unwrap_or(-1) {
                self.generations.insert(owner, generation);
            }
        }
    }

    /// A session event (`profile` is the route the connection resolved).
    pub fn event(
        &mut self,
        event_type: &str,
        sid: &str,
        profile: Option<&Value>,
        envelope_generation: Option<i64>,
        payload: &Value,
    ) -> EventEffect {
        let owner = session_key(sid, profile);
        let generation = if matches!(event_type, "approval.request" | "clarify.request") || event_type.ends_with(".settled") {
            prompt_generation(payload, envelope_generation)
        } else {
            envelope_generation.or_else(|| payload.get("execution_generation").and_then(Value::as_i64))
        };
        // The session may have moved on while this exact prompt was still displayed.
        // Fence withdrawals against each prompt, including across socket changes.
        if event_type.ends_with(".settled") {
            let mut ids = match payload.get("prompt_id").and_then(Value::as_str) {
                Some(id) => vec![id.to_owned()],
                None => crate::protocol::str_list(payload.get("request_ids")),
            };
            ids.retain(|id| {
                let key = session_key(id, profile);
                if self.prompts.get(&key).is_some_and(|p| {
                    p.session_id != sid || (generation.is_some() && generation < p.execution_generation)
                }) {
                    return false;
                }
                self.prompts.remove(&key);
                true
            });
            if let Some(g) = generation {
                self.generations.entry(owner).and_modify(|current| *current = (*current).max(g)).or_insert(g);
            }
            return EventEffect::Settled { ids, generation };
        }
        if event_type == "approval.request" && generation.is_none() && self.generations.contains_key(&owner) {
            return EventEffect::Other;
        }
        if let Some(generation) = generation {
            if generation < self.generations.get(&owner).copied().unwrap_or(-1) {
                return EventEffect::Other;
            }
            self.generations.insert(owner.clone(), generation);
        }
        if let Some(rows) = payload.get("pending").and_then(Value::as_array) {
            self.reconcile_unknown_admissions(sid, &canonical_profile(profile), rows);
        }
        if let Some(revision) = payload.get("revision").and_then(Value::as_i64) {
            if event_type == "session.info" {
                self.revisions.insert(owner.clone(), revision);
            }
            if event_type == "session.updated"
                && payload.get("session_id").and_then(Value::as_str).unwrap_or(sid) == sid
                && revision > self.revisions.get(&owner).copied().unwrap_or(-1)
            {
                self.revisions.insert(owner.clone(), revision);
                self.retire_superseded(&owner, revision);
            }
        }
        let mut effect = EventEffect::Other;
        if event_type == "session.updated"
            && payload.get("operation").and_then(Value::as_str) == Some("model")
            && payload.get("status").and_then(Value::as_str) == Some("confirmation_required")
        {
            if let (Some(token), Some(target)) =
                (payload.get("confirm").and_then(Value::as_str), payload.get("payload").and_then(Value::as_object))
            {
                let key = self.model_confirmation_key(sid, profile, target);
                self.model_confirmations.insert(key, Confirmation { token: token.into(), sent: false });
                effect = EventEffect::Confirmation(ModelConfirmation {
                    payload: target.clone(),
                    message: payload.get("confirm_message").and_then(Value::as_str).map(str::to_owned),
                });
            }
        }
        if let Some(prompt_id) = payload.get("prompt_id").and_then(Value::as_str) {
            let key = session_key(prompt_id, profile);
            if event_type == "approval.request" || event_type == "clarify.request" {
                self.prompts.insert(
                    key,
                    PromptRecord {
                        session_id: sid.to_owned(),
                        profile: canonical_profile(profile),
                        kind: event_type.trim_end_matches(".request").to_owned(),
                        execution_generation: generation,
                    },
                );
                return EventEffect::Requested(generation);
            }
        }
        effect
    }

    pub fn prompt_kind(&self, prompt_id: &str, profile: Option<&Value>) -> Option<String> {
        self.prompts.get(&session_key(prompt_id, profile)).map(|p| p.kind.clone())
    }

    fn reconcile_unknown_admissions(&mut self, sid: &str, profile: &str, rows: &[Value]) {
        self.unknown_admissions.retain(|_, l| !(l.session_id == sid && l.profile == profile));
        for row in rows {
            if row.get("status").and_then(Value::as_str) != Some("unknown") {
                continue;
            }
            if let (Some(admission), Some(generation)) =
                (row.get("admission_id").and_then(Value::as_str), row.get("execution_generation").and_then(Value::as_i64))
            {
                self.unknown_admissions.insert(
                    session_key(admission, Some(&json!(profile))),
                    LostTurn { session_id: sid.to_owned(), profile: profile.to_owned(), generation },
                );
            }
        }
    }

    fn retire_superseded(&mut self, owner: &str, revision: i64) {
        let superseded: Vec<String> = self
            .mutations
            .iter()
            .filter(|(key, m)| {
                let k: Value = serde_json::from_str(key).unwrap_or(Value::Null);
                k.get(0) == Some(&json!(owner))
                    && k.get(1).and_then(Value::as_str).is_some_and(|op| VALUE_OPERATIONS.contains(&op))
                    && m.get("expected_revision").and_then(Value::as_i64).is_some_and(|r| r < revision)
            })
            .map(|(k, _)| k.clone())
            .collect();
        for key in superseded {
            if let Some(m) = self.mutations.remove(&key) {
                self.settle_model_confirmation(&m);
            }
        }
    }

    /// Adopt fences from a result, and project it the way callers read it. `wire_method` is what
    /// was sent; `method` is the caller's name for it.
    pub fn result(&mut self, method: &str, prepared: &Params, value: Value) -> Result<Value> {
        let Value::Object(mut value) = value else { return Ok(value) };
        let mutation = MUTATION_METHODS.contains(&method)
            || (POLICY_EDIT_METHODS.contains(&method) && prepared.get("operation").is_some_and(Value::is_string));
        if let (Some(sid), Some(revision)) = (value.get("session_id").and_then(Value::as_str), value.get("revision").and_then(Value::as_i64)) {
            let owner = session_key(sid, prepared.get("profile"));
            if !mutation || revision >= self.revisions.get(&owner).copied().unwrap_or(-1) {
                self.revisions.insert(owner, revision);
            }
        }
        if mutation {
            return self.mutation_receipt(method, prepared, value).map(Value::Object);
        }
        match method {
            "session.create" => {
                if let Some(id) = prepared.get("request_id") {
                    self.creates.retain(|_, v| Some(&json!(v)) != Some(id));
                }
                self.snapshot(&value, prepared.get("profile"));
            }
            "session.resume" => self.snapshot(&value, prepared.get("profile")),
            "prompt.submit" => {
                if value.get("voice_stopped").and_then(Value::as_bool) == Some(true) {
                    return Ok(Value::Object(value));
                }
                let destination = value.get("ref").and_then(|r| r.get("session_id")).cloned();
                if destination.as_ref() != prepared.get("session_id") || !value.get("admission_id").is_some_and(Value::is_string) {
                    return Err(HermesError::Protocol { message: "Canonical admission receipt destination mismatch".into() });
                }
                let submission = prepared.get("submission_id").or_else(|| prepared.get("input_id")).cloned().unwrap_or(Value::Null);
                value.insert("submission_id".into(), submission);
                if let Some(sid) = destination {
                    value.insert("session_id".into(), sid);
                }
            }
            "prompt.resolve_unknown" => {
                if let Some(admission) = str_of(prepared, "admission_id") {
                    self.unknown_admissions.remove(&session_key(admission, prepared.get("profile")));
                }
            }
            _ => {}
        }
        Ok(Value::Object(value))
    }

    fn mutation_receipt(&mut self, method: &str, prepared: &Params, mut value: Params) -> Result<Params> {
        if value.get("session_id") != prepared.get("session_id") {
            return Err(HermesError::Protocol { message: "Metadata receipt destination mismatch".into() });
        }
        self.forget_mutation(prepared.get("request_id"));
        self.settle_model_confirmation(prepared);
        if let Some(revision) = value.get("revision").and_then(Value::as_i64) {
            let owner = session_key(str_of(prepared, "session_id").unwrap_or_default(), prepared.get("profile"));
            self.retire_superseded(&owner, revision);
        }
        let operation = str_of(prepared, "operation").unwrap_or_default().to_owned();
        if operation == "model"
            && value.get("status").and_then(Value::as_str) == Some("confirmation_required")
            && value.get("confirm").is_some_and(Value::is_string)
        {
            let payload = prepared.get("payload").and_then(Value::as_object).cloned().unwrap_or_default();
            let key = self.model_confirmation_key(str_of(prepared, "session_id").unwrap_or_default(), prepared.get("profile"), &payload);
            let token = value.get("confirm").and_then(Value::as_str).unwrap_or_default().to_owned();
            self.model_confirmations.insert(key, Confirmation { token, sent: false });
            value.insert("confirm_required".into(), json!(true));
            if method == "slash.exec" {
                let message = value.get("confirm_message").cloned().unwrap_or(Value::Null);
                value.insert("type".into(), json!("exec"));
                value.insert("output".into(), message);
            }
            return Ok(value);
        }
        if method == "slash.exec" {
            let summary = match operation.as_str() {
                "model" => value.get("note").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| {
                    let model = value.get("model").map(crate::protocol::value_text).unwrap_or_default();
                    match value.get("provider").and_then(Value::as_str) {
                        Some(p) => format!("model: {model} ({p})"),
                        None => format!("model: {model}"),
                    }
                }),
                "branch" => format!("branch: {}", value.get("branched_session_id").map(crate::protocol::value_text).unwrap_or_default()),
                "compress" => format!(
                    "compress: {}",
                    value.get("target_session_id").or_else(|| value.get("session_id")).map(crate::protocol::value_text).unwrap_or_default()
                ),
                other => format!("{other}: ok"),
            };
            value.insert("type".into(), json!("exec"));
            value.insert("output".into(), json!(summary));
            return Ok(value);
        }
        if operation == "model" && value.get("status").and_then(Value::as_str) == Some("deferred") {
            value.insert("deferred".into(), json!(true));
        }
        if operation == "reasoning" {
            let effort = value.get("effort").cloned().unwrap_or(Value::Null);
            value.insert("value".into(), effort);
        }
        value.insert("ok".into(), json!(true));
        Ok(value)
    }

    /// Adopt a snapshot's fences (`session.info` semantics) and its open prompts.
    fn snapshot(&mut self, value: &Params, profile: Option<&Value>) {
        let Some(sid) = value.get("session_id").and_then(Value::as_str).map(str::to_owned) else { return };
        let as_value = Value::Object(value.clone());
        self.event("session.info", &sid, profile, None, &as_value);
        for prompt in value.get("prompts").and_then(Value::as_array).cloned().unwrap_or_default() {
            let kind = prompt.get("kind").and_then(Value::as_str).unwrap_or("approval").to_owned();
            self.event(&format!("{kind}.request"), &sid, profile, value.get("execution_generation").and_then(Value::as_i64), &prompt);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(v: Value) -> Params {
        obj(v)
    }

    fn attached(state: &mut CanonicalState, revision: i64, generation: i64) {
        state
            .result("session.resume", &p(json!({"session_id": "s"})), json!({"session_id": "s", "revision": revision, "execution_generation": generation, "prompts": []}))
            .unwrap();
    }

    #[test]
    fn submit_gets_a_submission_id_and_keeps_the_text_verbatim() {
        let mut s = CanonicalState::default();
        let out = s.prepare("prompt.submit", &p(json!({"session_id": "s", "text": "hi", "profile": "work"}))).unwrap();
        assert_eq!(out["text"], "hi");
        assert!(out["submission_id"].as_str().is_some_and(|id| id.len() == 36));
        assert_eq!(out["profile"], "work", "routing rides on the envelope");
        let kept = s.prepare("prompt.submit", &p(json!({"session_id": "s", "text": "x", "submission_id": "mine"}))).unwrap();
        assert_eq!(kept["submission_id"], "mine");
    }

    #[test]
    fn interrupt_needs_and_carries_the_generation() {
        let mut s = CanonicalState::default();
        assert!(matches!(s.prepare("session.interrupt", &p(json!({"session_id": "s"}))), Err(HermesError::Unavailable { .. })));
        attached(&mut s, 1, 4);
        assert_eq!(s.prepare("session.interrupt", &p(json!({"session_id": "s"}))).unwrap(), p(json!({"session_id": "s", "execution_generation": 4})));
        s.event("message.delta", "s", None, Some(5), &json!({}));
        assert_eq!(s.prepare("session.interrupt", &p(json!({"session_id": "s"}))).unwrap()["execution_generation"], 5);
        s.event("message.delta", "s", None, Some(3), &json!({}));
        assert_eq!(s.generation("s", None), Some(5), "generations never move backwards");
    }

    #[test]
    fn approvals_use_the_prompt_stamp_or_inherit_the_snapshot_stamp() {
        let mut state = CanonicalState::default();
        state.snapshot(&p(json!({
            "session_id": "s", "execution_generation": 4,
            "prompts": [{"kind": "approval", "prompt_id": "p"}]
        })), None);
        let answer = |generation: Option<i64>| p(json!({
            "session_id": "s", "prompt_id": "p", "choice": "once", "execution_generation": generation
        }));
        assert!(matches!(state.prepare("approval.respond", &answer(None)), Err(HermesError::StalePrompt { .. })));
        assert_eq!(state.prepare("approval.respond", &answer(Some(4))).unwrap(), answer(Some(4)));
        state.event("approval.request", "s", None, Some(4), &json!({"prompt_id":"p", "execution_generation":5}));
        state.event("approval.settled", "s", None, Some(5), &json!({"prompt_id":"p", "execution_generation":4}));
        assert_eq!(state.prepare("approval.respond", &answer(Some(5))).unwrap(), answer(Some(5)));
        state.event("message.start", "s", None, Some(6), &json!({}));
        assert!(matches!(state.prepare("approval.respond", &answer(Some(5))), Err(HermesError::StalePrompt { .. })));
        state.event("approval.settled", "s", None, Some(6), &json!({"prompt_id":"p", "execution_generation":5}));
        assert!(!state.has_prompt("p", None));
    }

    #[test]
    fn prompt_responses_name_the_exact_prompt() {
        let mut s = CanonicalState::default();
        attached(&mut s, 1, 2);
        s.event("approval.request", "s", None, Some(2), &json!({"prompt_id": "p1", "execution_generation": 2, "choices": ["once", "deny"]}));
        assert_eq!(
            s.prepare("approval.respond", &p(json!({"session_id": "s", "request_id": "p1", "choice": "once", "execution_generation": 2}))).unwrap(),
            p(json!({"session_id": "s", "execution_generation": 2, "prompt_id": "p1", "choice": "once"}))
        );
        // A newer generation makes the old prompt stale.
        s.event("message.start", "s", None, Some(3), &json!({}));
        assert!(s.prepare("approval.respond", &p(json!({"session_id": "s", "prompt_id": "p1", "choice": "once", "execution_generation": 2}))).is_err());
        s.event("clarify.request", "s", None, Some(3), &json!({"prompt_id": "c1", "execution_generation": 3, "question": "?"}));
        assert_eq!(s.prepare("clarify.respond", &p(json!({"prompt_id": "c1", "answer": "yes"}))).unwrap()["answer"], "yes");
        s.event("clarify.settled", "s", None, None, &json!({"prompt_id": "c1"}));
        assert!(!s.has_prompt("c1", None));
    }

    #[test]
    fn model_pick_is_a_fenced_mutation_and_the_confirm_token_rides_the_confirmed_resend() {
        let mut s = CanonicalState::default();
        attached(&mut s, 7, 2);
        let params = p(json!({"session_id": "s", "key": "model", "value": "big --provider acme"}));
        let first = s.prepare("config.set", &params).unwrap();
        assert_eq!(s.wire("config.set", &first), "session.mutate");
        assert_eq!(first["operation"], "model");
        assert_eq!((first["expected_revision"].clone(), first["expected_generation"].clone()), (json!(7), json!(2)));
        assert_eq!(first["payload"], json!({"model": "big", "provider": "acme"}));
        // A lost reply: the retry re-presents the same request id.
        assert_eq!(s.prepare("config.set", &params).unwrap()["request_id"], first["request_id"]);

        let refusal = s
            .result("config.set", &first, json!({"session_id": "s", "operation": "model", "status": "confirmation_required", "confirm": "tok", "confirm_message": "Costly", "revision": 7}))
            .unwrap();
        assert_eq!(refusal["confirm_required"], true);
        // Unconfirmed retry: no token. Confirmed: the token, on a fresh request id.
        assert!(s.prepare("config.set", &params).unwrap()["payload"].get("confirm").is_none());
        let mut confirmed = params.clone();
        confirmed.insert("confirm_expensive_model".into(), json!(true));
        let resend = s.prepare("config.set", &confirmed).unwrap();
        assert_eq!(resend["payload"]["confirm"], "tok");
        assert_ne!(resend["request_id"], first["request_id"]);
        let applied = s.result("config.set", &resend, json!({"session_id": "s", "operation": "model", "status": "applied", "revision": 8})).unwrap();
        assert_eq!(applied["ok"], true);
        assert_eq!(s.revision("s", None), Some(8));
    }

    #[test]
    fn fence_refusals_adopt_the_owners_fences_and_are_retryable_once() {
        let mut s = CanonicalState::default();
        attached(&mut s, 3, 1);
        let params = p(json!({"session_id": "s", "key": "reasoning", "value": "high"}));
        let first = s.prepare("config.set", &params).unwrap();
        assert_eq!(first["payload"], json!({"effort": "high"}));
        let data = json!({"reason": "revision_conflict", "revision": 5, "execution_generation": 2});
        assert!(s.retryable_fence(&first, Some(&data)));
        s.failure(&first, Some(&data));
        let retry = s.prepare("config.set", &params).unwrap();
        assert_eq!((retry["expected_revision"].clone(), retry["expected_generation"].clone()), (json!(5), json!(2)));
        assert_ne!(retry["request_id"], first["request_id"]);
        assert!(!s.retryable_fence(&first, Some(&data)), "the refused request is no longer current");
    }

    #[test]
    fn transport_failures_keep_the_retained_request() {
        let mut s = CanonicalState::default();
        attached(&mut s, 3, 1);
        let params = p(json!({"session_id": "s", "title": "New", "profile": "work"}));
        assert!(s.prepare("session.title", &params).is_err(), "the work profile's revision is unknown");
        let params = p(json!({"session_id": "s", "title": "New"}));
        let first = s.prepare("session.title", &params).unwrap();
        s.failure(&first, None);
        assert_eq!(s.prepare("session.title", &params).unwrap()["request_id"], first["request_id"]);
    }

    #[test]
    fn create_uses_gui_source_and_retains_its_request_id() {
        let mut s = CanonicalState::default();
        let params = p(json!({"profile": "work", "model": "m", "fast": true, "reasoning_effort": "low"}));
        let a = s.prepare("session.create", &params).unwrap();
        assert_eq!(a["source"], "gui");
        assert_eq!((a["service_tier"].clone(), a["reasoning"].clone(), a["profile"].clone()), (json!("priority"), json!("low"), json!("work")));
        assert_eq!(s.prepare("session.create", &params).unwrap()["request_id"], a["request_id"], "an uncertain ACK retries the same intent");
        let with_project = p(json!({"profile": "work", "project_id": "proj-1", "cwd": "/srv/proj"}));
        let b = s.prepare("session.create", &with_project).unwrap();
        assert_eq!(b["project_id"], "proj-1");
        assert_eq!(b["cwd"], "/srv/proj");
        assert_eq!(s.prepare("session.create", &with_project).unwrap()["request_id"], b["request_id"]);
        assert!(s.prepare("session.create", &p(json!({"yolo": true}))).is_err());
    }

    #[test]
    fn explicit_create_request_id_is_preserved_across_restarts_and_isolated_per_draft() {
        let mut before_restart = CanonicalState::default();
        let draft_a = p(json!({"profile": "default", "request_id": "draft-a-intent"}));
        let draft_b = p(json!({"profile": "default", "request_id": "draft-b-intent"}));
        let a1 = before_restart.prepare("session.create", &draft_a).unwrap();
        let b1 = before_restart.prepare("session.create", &draft_b).unwrap();
        assert_eq!(a1["request_id"], "draft-a-intent");
        assert_eq!(b1["request_id"], "draft-b-intent");
        assert_ne!(a1["request_id"], b1["request_id"]);

        // Fresh CanonicalState simulates an app restart: reusing draft_a's persisted request_id
        // produces the exact same request_id on the wire.
        let mut after_restart = CanonicalState::default();
        let a2 = after_restart.prepare("session.create", &draft_a).unwrap();
        assert_eq!(a2["request_id"], "draft-a-intent");
    }

    #[test]
    fn slash_directives_become_mutations() {
        assert_eq!(slash_mutation("/model big"), Some(("model".into(), p(json!({"model": "big"})))));
        assert_eq!(slash_mutation("/model big --provider acme --session"), Some(("model".into(), p(json!({"model": "big", "provider": "acme"})))));
        assert_eq!(slash_mutation("/model big --global"), None);
        assert_eq!(slash_mutation("/branch Try two"), Some(("branch".into(), p(json!({"title": "Try two"})))));
        assert_eq!(slash_mutation("/help"), None);
    }

    #[test]
    fn unsupported_config_keys_are_refused_by_name() {
        let mut s = CanonicalState::default();
        assert!(matches!(s.prepare("config.set", &p(json!({"key": "theme", "value": "x"}))), Err(HermesError::Unavailable { .. })));
        assert!(s.prepare("config.set", &p(json!({"key": "approvals.mode", "value": "smart", "session_id": "s"}))).is_ok());
        assert!(s.prepare("config.set", &p(json!({"key": "fast", "value": true, "scope": "global"}))).is_err());
        // A chat's own "Show reasoning": the session control, never with a scope (the owner
        // refuses one for it) and never the global `display.show_reasoning`.
        assert!(s.prepare("config.set", &p(json!({"key": "show_reasoning", "value": "on", "session_id": "s"}))).is_ok());
        assert!(s.prepare("config.set", &p(json!({"key": "show_reasoning", "value": "on", "session_id": "s", "scope": "session"}))).is_err());
        assert!(s.prepare("config.set", &p(json!({"key": "display.show_reasoning", "value": true}))).is_err());
    }

    #[test]
    fn unknown_admissions_are_acknowledged_at_their_own_generation() {
        let mut s = CanonicalState::default();
        s.event("session.info", "s", None, Some(9), &json!({"pending": [{"admission_id": "a1", "status": "unknown", "execution_generation": 4}]}));
        assert_eq!(
            s.prepare("prompt.resolve_unknown", &p(json!({"session_id": "s", "admission_id": "a1"}))).unwrap()["execution_generation"],
            4
        );
        assert!(s.prepare("prompt.resolve_unknown", &p(json!({"session_id": "s", "admission_id": "zz"}))).is_err());
    }
}
