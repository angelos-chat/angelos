//! Connector methods and helpers for Cron management (`hermes_cli/web_routers/cron.py`,
//! `apps/desktop/src/api/cron.ts`, `apps/desktop/src/app/cron/*`).

use std::collections::{BTreeMap, HashSet};

use serde_json::{json, Value};

use crate::client::HermesClient;
use crate::error::{HermesError, Result};
use crate::http::path_segment;
use crate::settings::{clean_profile, effective_profile, map_old_gateway_error, query_url};

const LIVE_EXECUTION_STATUSES: &[&str] = &["claimed", "running"];

/// Execution ledger attempt (`cron.types.CronJobExecution` / `apps/desktop/src/types/hermes.ts:1116`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CronJobExecution {
    pub id: String,
    pub status: String,
    pub claimed_at: Option<String>,
    pub error: Option<String>,
}

/// Full cron job record for the Cron Manage editor (`hermes_cli/web_routers/cron.py:116-161`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CronManageJob {
    pub id: String,
    pub name: Option<String>,
    pub title: String,
    pub prompt: String,
    pub script: Option<String>,
    pub no_agent: bool,
    pub schedule_expr: String,
    pub schedule_display: String,
    pub deliver: String,
    pub failure_deliver: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub base_url: Option<String>,
    pub timezone: Option<String>,
    pub catch_up: Option<bool>,
    pub repeat: Option<String>,
    pub enabled: bool,
    pub state: String,
    pub next_run_at: Option<String>,
    pub last_run_at: Option<String>,
    pub last_status: Option<String>,
    pub last_error: Option<String>,
    pub last_cancel_reason: Option<String>,
    pub latest_execution: Option<CronJobExecution>,
    pub live_execution: Option<CronJobExecution>,
    pub profile: Option<String>,
}

/// Delivery destination returned by `GET /api/cron/delivery-targets` (`cron.py:754`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CronDeliveryTarget {
    pub id: String,
    pub name: String,
    pub home_target_set: bool,
    pub home_env_var: Option<String>,
}

/// Form field metadata inside an automation blueprint (`hermes.ts:1176`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CronBlueprintField {
    pub name: String,
    pub field_type: String,
    pub label: String,
    pub default_value: Option<String>,
    pub options: Vec<String>,
    pub optional: bool,
    pub strict: bool,
    pub help: String,
}

/// Parameterized automation template returned by `GET /api/cron/blueprints` (`cron.py:929`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CronBlueprint {
    pub key: String,
    pub title: String,
    pub description: String,
    pub category: String,
    pub tags: Vec<String>,
    pub fields: Vec<CronBlueprintField>,
    pub source: String,
    pub plugin: Option<String>,
    pub app_url: String,
    pub command: String,
}

/// Key/value slot pair for blueprint form state and instantiation (`cron.py:948`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CronBlueprintSlotValue {
    pub name: String,
    pub value: String,
}

/// Input payload for `POST /api/cron/jobs` (`hermes_cli/web_models.py:325`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CronJobCreateInput {
    pub name: Option<String>,
    pub prompt: String,
    pub schedule: String,
    pub deliver: Option<String>,
    pub repeat: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub base_url: Option<String>,
    pub script: Option<String>,
    pub no_agent: bool,
    pub timezone: Option<String>,
    pub catch_up: Option<bool>,
    pub paused: bool,
}

/// Sparse update payload for `PUT /api/cron/jobs/{id}` (`hermes_cli/web_models.py:352`).
/// Explicit `clear_*` flags distinguish "untouched" from "clear field override".
#[derive(Debug, Clone, PartialEq, Eq, Default, uniffi::Record)]
pub struct CronJobUpdatePatch {
    pub name: Option<String>,
    pub prompt: Option<String>,
    pub schedule: Option<String>,
    pub deliver: Option<String>,
    pub failure_deliver: Option<String>,
    pub clear_failure_deliver: bool,
    pub model: Option<String>,
    pub clear_model: bool,
    pub provider: Option<String>,
    pub clear_provider: bool,
    pub base_url: Option<String>,
    pub clear_base_url: bool,
    pub script: Option<String>,
    pub clear_script: bool,
    pub no_agent: Option<bool>,
    pub timezone: Option<String>,
    pub clear_timezone: bool,
    pub catch_up: Option<bool>,
    pub clear_catch_up: bool,
    pub repeat: Option<String>,
    pub clear_repeat: bool,
    pub enabled: Option<bool>,
}

/// Result of `POST /api/cron/jobs/{id}/cancel` (`cron.py:708-714`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CronCancelOutcome {
    pub job_id: String,
    pub cancelled: bool,
    pub execution_id: Option<String>,
    pub detail: Option<String>,
}

fn opt_trimmed(raw: &Value, key: &str) -> Option<String> {
    raw.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn opt_text_param(raw: Option<String>) -> Option<String> {
    raw.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned)
}

fn parse_execution(raw: Option<&Value>) -> Option<CronJobExecution> {
    let obj = raw.filter(|v| v.is_object())?;
    let id = opt_trimmed(obj, "id")?;
    Some(CronJobExecution {
        id,
        status: opt_trimmed(obj, "status").unwrap_or_default(),
        claimed_at: opt_trimmed(obj, "claimed_at"),
        error: opt_trimmed(obj, "error"),
    })
}

fn parse_repeat_value(raw: Option<&Value>) -> Option<String> {
    match raw {
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(Value::Object(map)) => map.get("times").and_then(|v| match v {
            Value::Number(n) => Some(n.to_string()),
            Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
            _ => None,
        }),
        _ => None,
    }
}

fn serialize_repeat_input(raw: &str) -> Value {
    let trimmed = raw.trim();
    if let Ok(n) = trimmed.parse::<i64>() {
        Value::from(n)
    } else {
        Value::String(trimmed.to_owned())
    }
}

fn parse_schedule(raw: &Value) -> (String, String) {
    let top_display = opt_trimmed(raw, "schedule_display");
    match raw.get("schedule") {
        Some(Value::Object(map)) => {
            let expr = map
                .get("expr")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_owned();
            let display = map
                .get("display")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or(top_display)
                .unwrap_or_else(|| expr.clone());
            (expr, display)
        }
        Some(Value::String(s)) => {
            let expr = s.trim().to_owned();
            let display = top_display.unwrap_or_else(|| expr.clone());
            (expr, display)
        }
        _ => {
            let expr = opt_trimmed(raw, "schedule_expr").unwrap_or_default();
            let display = top_display.unwrap_or_else(|| expr.clone());
            (expr, display)
        }
    }
}

fn first_line_or(text: &str, fallback: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or(fallback)
        .to_owned()
}

pub(crate) fn parse_cron_manage_job(raw: &Value) -> CronManageJob {
    let id = raw
        .get("id")
        .or_else(|| raw.get("job_id"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let name = opt_trimmed(raw, "name");
    let prompt = raw.get("prompt").and_then(Value::as_str).unwrap_or("").to_owned();
    let script = opt_trimmed(raw, "script");
    let no_agent = raw.get("no_agent").and_then(Value::as_bool).unwrap_or(false);
    let (schedule_expr, schedule_display) = parse_schedule(raw);
    let enabled_raw = raw.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let state = opt_trimmed(raw, "state")
        .unwrap_or_else(|| if enabled_raw { "scheduled" } else { "paused" }.to_owned());
    let enabled = match state.as_str() {
        "paused" | "disabled" | "completed" => false,
        _ => enabled_raw,
    };
    let title = name.clone().unwrap_or_else(|| {
        if !prompt.trim().is_empty() {
            first_line_or(&prompt, &id)
        } else if let Some(ref sc) = script {
            first_line_or(sc, &id)
        } else {
            id.clone()
        }
    });
    let deliver = opt_trimmed(raw, "deliver").unwrap_or_else(|| "local".to_owned());

    CronManageJob {
        id,
        name,
        title,
        prompt,
        script,
        no_agent,
        schedule_expr,
        schedule_display,
        deliver,
        failure_deliver: opt_trimmed(raw, "failure_deliver"),
        model: opt_trimmed(raw, "model"),
        provider: opt_trimmed(raw, "provider"),
        base_url: opt_trimmed(raw, "base_url"),
        timezone: opt_trimmed(raw, "timezone"),
        catch_up: raw.get("catch_up").and_then(Value::as_bool),
        repeat: parse_repeat_value(raw.get("repeat")),
        enabled,
        state,
        next_run_at: opt_trimmed(raw, "next_run_at"),
        last_run_at: opt_trimmed(raw, "last_run_at"),
        last_status: opt_trimmed(raw, "last_status"),
        last_error: opt_trimmed(raw, "last_error"),
        last_cancel_reason: opt_trimmed(raw, "last_cancel_reason"),
        latest_execution: parse_execution(raw.get("latest_execution")),
        live_execution: parse_execution(raw.get("live_execution")),
        profile: opt_trimmed(raw, "profile"),
    }
}

fn parse_delivery_target(raw: &Value) -> Option<CronDeliveryTarget> {
    let id = opt_trimmed(raw, "id")?;
    Some(CronDeliveryTarget {
        name: opt_trimmed(raw, "name").unwrap_or_else(|| id.clone()),
        id,
        home_target_set: raw.get("home_target_set").and_then(Value::as_bool).unwrap_or(false),
        home_env_var: opt_trimmed(raw, "home_env_var"),
    })
}

fn parse_blueprint_field(raw: &Value) -> Option<CronBlueprintField> {
    let name = opt_trimmed(raw, "name")?;
    let options = raw
        .get("options")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Some(CronBlueprintField {
        name,
        field_type: opt_trimmed(raw, "type").unwrap_or_else(|| "text".to_owned()),
        label: opt_trimmed(raw, "label").unwrap_or_default(),
        default_value: raw.get("default").and_then(Value::as_str).map(ToOwned::to_owned),
        options,
        optional: raw.get("optional").and_then(Value::as_bool).unwrap_or(false),
        strict: raw.get("strict").and_then(Value::as_bool).unwrap_or(true),
        help: raw.get("help").and_then(Value::as_str).unwrap_or("").to_owned(),
    })
}

fn parse_blueprint(raw: &Value) -> Option<CronBlueprint> {
    let key = opt_trimmed(raw, "key")?;
    let tags = raw
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let fields = raw
        .get("fields")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(parse_blueprint_field).collect())
        .unwrap_or_default();
    Some(CronBlueprint {
        key,
        title: opt_trimmed(raw, "title").unwrap_or_default(),
        description: raw.get("description").and_then(Value::as_str).unwrap_or("").to_owned(),
        category: opt_trimmed(raw, "category").unwrap_or_else(|| "General".to_owned()),
        tags,
        fields,
        source: opt_trimmed(raw, "source").unwrap_or_else(|| "builtin".to_owned()),
        plugin: opt_trimmed(raw, "plugin"),
        app_url: opt_trimmed(raw, "appUrl").or_else(|| opt_trimmed(raw, "app_url")).unwrap_or_default(),
        command: raw.get("command").and_then(Value::as_str).unwrap_or("").to_owned(),
    })
}

fn apply_string_patch(
    updates: &mut serde_json::Map<String, Value>,
    key: &str,
    value: Option<String>,
    clear: bool,
    strip_trailing_slash: bool,
) {
    if clear {
        updates.insert(key.to_owned(), Value::Null);
    } else if let Some(v) = opt_text_param(value) {
        let final_v = if strip_trailing_slash {
            v.trim_end_matches('/').to_owned()
        } else {
            v
        };
        updates.insert(key.to_owned(), Value::String(final_v));
    }
}

fn is_live_status(status: &str) -> bool {
    let lower = status.trim().to_ascii_lowercase();
    LIVE_EXECUTION_STATUSES.iter().any(|s| *s == lower)
}

/// Seed blueprint slot form state: rewrites empty or `"origin"` defaults on the
/// `"deliver"` field to `"local"` (`apps/desktop/src/app/cron/blueprints.tsx:initialBlueprintValues`).
#[uniffi::export]
pub fn cron_blueprint_initial_values(fields: Vec<CronBlueprintField>) -> Vec<CronBlueprintSlotValue> {
    fields
        .into_iter()
        .map(|field| {
            let raw_default = field.default_value.unwrap_or_default();
            let value = if field.name == "deliver"
                && (raw_default.trim().is_empty() || raw_default.trim() == "origin")
            {
                "local".to_owned()
            } else {
                raw_default
            };
            CronBlueprintSlotValue {
                name: field.name,
                value,
            }
        })
        .collect()
}

/// Strip leading `"422: "` / `"HTTP 422: "` prefix from blueprint instantiation errors
/// (`apps/desktop/src/app/cron/blueprints.tsx:cleanBlueprintFieldError`).
#[uniffi::export]
pub fn clean_blueprint_field_error(detail: String) -> String {
    let trimmed = detail.trim();
    for prefix in ["Gateway error 422:", "HTTP 422:", "422:"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return rest.trim().to_owned();
        }
    }
    trimmed.to_owned()
}

/// Client-side form validation for creating/editing a cron job before hitting the gateway.
#[uniffi::export]
pub fn validate_cron_editor(
    prompt: String,
    schedule: String,
    script: Option<String>,
    no_agent: bool,
) -> Option<String> {
    if schedule.trim().is_empty() {
        return Some("Schedule is required.".to_owned());
    }
    let has_script = opt_text_param(script).is_some();
    if no_agent {
        if !has_script {
            return Some("Script path is required for script-only jobs.".to_owned());
        }
    } else if prompt.trim().is_empty() {
        return Some("Prompt is required for agent jobs.".to_owned());
    }
    None
}

/// True when the job currently has a live claimed/running execution (`cron-job-model.ts`).
#[uniffi::export]
pub fn cron_job_is_live_running(job: CronManageJob) -> bool {
    if job.live_execution.as_ref().is_some_and(|e| is_live_status(&e.status)) {
        return true;
    }
    job.latest_execution
        .as_ref()
        .is_some_and(|e| is_live_status(&e.status))
}

/// Active live execution ID when `claimed` or `running`, else `None`.
#[uniffi::export]
pub fn cron_job_active_execution_id(job: CronManageJob) -> Option<String> {
    if let Some(exec) = job.live_execution.filter(|e| is_live_status(&e.status)) {
        return Some(exec.id);
    }
    job.latest_execution
        .filter(|e| is_live_status(&e.status))
        .map(|e| e.id)
}

/// Warning when the chosen delivery platform has no home channel set (`cron.py:756-759`).
#[uniffi::export]
pub fn cron_delivery_target_warning(
    target_id: String,
    targets: Vec<CronDeliveryTarget>,
) -> Option<String> {
    let trimmed = target_id.trim();
    if trimmed.is_empty() || trimmed == "local" || trimmed == "origin" {
        return None;
    }
    let target = targets.into_iter().find(|t| t.id == trimmed)?;
    if target.home_target_set {
        return None;
    }
    Some(match target.home_env_var {
        Some(var) => format!("{} has no cron home channel configured ({var}).", target.name),
        None => format!("{} has no cron home channel configured.", target.name),
    })
}

/// Helper for building the `PUT /api/cron/jobs/{id}` `{"updates": ...}` body cleanly.
fn build_cron_update_body(patch: CronJobUpdatePatch) -> Value {
    let mut updates = serde_json::Map::new();
    if let Some(name) = patch.name {
        updates.insert("name".into(), Value::String(name.trim().to_owned()));
    }
    if let Some(prompt) = patch.prompt {
        updates.insert("prompt".into(), Value::String(prompt));
    }
    if let Some(schedule) = opt_text_param(patch.schedule) {
        updates.insert("schedule".into(), Value::String(schedule));
    }
    if let Some(raw_deliver) = patch.deliver {
        let deliver = opt_text_param(Some(raw_deliver)).unwrap_or_else(|| "local".to_owned());
        updates.insert("deliver".into(), Value::String(deliver));
    }
    apply_string_patch(
        &mut updates,
        "failure_deliver",
        patch.failure_deliver,
        patch.clear_failure_deliver,
        false,
    );
    apply_string_patch(&mut updates, "model", patch.model, patch.clear_model, false);
    apply_string_patch(&mut updates, "provider", patch.provider, patch.clear_provider, false);
    apply_string_patch(&mut updates, "base_url", patch.base_url, patch.clear_base_url, true);
    apply_string_patch(&mut updates, "script", patch.script, patch.clear_script, false);
    apply_string_patch(&mut updates, "timezone", patch.timezone, patch.clear_timezone, false);
    if let Some(no_agent) = patch.no_agent {
        updates.insert("no_agent".into(), Value::Bool(no_agent));
    }
    if patch.clear_catch_up {
        updates.insert("catch_up".into(), Value::Null);
    } else if let Some(catch_up) = patch.catch_up {
        updates.insert("catch_up".into(), Value::Bool(catch_up));
    }
    if patch.clear_repeat {
        updates.insert("repeat".into(), Value::Null);
    } else if let Some(repeat) = opt_text_param(patch.repeat) {
        updates.insert("repeat".into(), serialize_repeat_input(&repeat));
    }
    if let Some(enabled) = patch.enabled {
        updates.insert("enabled".into(), Value::Bool(enabled));
    }
    json!({ "updates": Value::Object(updates) })
}

/// `GET /api/cron/jobs?profile=<query>`, the ticket minted for `profile`.
async fn list_cron_manage_jobs(
    client: &HermesClient,
    gateway_id: &str,
    query: &str,
    profile: Option<&str>,
) -> Result<Vec<CronManageJob>> {
    let path = query_url("/api/cron/jobs", Some(query), &[]);
    let value = client
        .http(gateway_id, "GET", &path, profile, None)
        .await
        .map_err(|e| map_old_gateway_error("list cron jobs", e))?;
    let items = value
        .as_array()
        .or_else(|| value.get("jobs").and_then(Value::as_array))
        .ok_or_else(|| HermesError::Protocol {
            message: "Unexpected /api/cron/jobs response".into(),
        })?;
    Ok(items.iter().map(parse_cron_manage_job).collect())
}

/// Every profile's jobs through a ticket-authenticated gateway (SSH or P2P), one request per
/// profile. Its tickets reach one profile each and it refuses `?profile=all`
/// (`dashboard_auth/native_http.py:79-82`), so this is upstream's own aggregate (`cron.py:116-156`)
/// done here: a profile that fails (one the gateway does not serve, for one) is left out, and a job
/// id two profiles hold keeps the default profile's copy (a missing id, or the `unknown` sentinel,
/// is never merged).
async fn list_cron_manage_jobs_per_profile(client: &HermesClient, gateway_id: &str) -> Result<Vec<CronManageJob>> {
    let profiles = client.profiles_list_rest(gateway_id.to_owned()).await?;
    let mut jobs: Vec<CronManageJob> = Vec::new();
    let mut first_error = None;
    let mut listed_any = false;
    for name in profiles.iter().map(|p| p.name.as_str()).filter(|n| !n.is_empty()) {
        match list_cron_manage_jobs(client, gateway_id, name, Some(name)).await {
            Ok(listed) => {
                listed_any = true;
                for job in listed {
                    let keyed = !job.id.is_empty() && job.id != "unknown";
                    match jobs.iter().position(|j| keyed && j.id == job.id) {
                        Some(at) if job.profile.as_deref() == Some("default") => jobs[at] = job,
                        Some(_) => {}
                        None => jobs.push(job),
                    }
                }
            }
            Err(e) => {
                first_error.get_or_insert(e);
            }
        }
    }
    match first_error {
        Some(e) if !listed_any => Err(e),
        _ => Ok(jobs),
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    /// Rich cron job list for Cron Manage (`GET /api/cron/jobs?profile=…`, `cron.py:734`).
    /// Pass `None` to query `"all"` profiles (`hermes_cli/web_routers/cron.py:116`); an SSH or P2P
    /// gateway lists them one profile at a time (`list_cron_manage_jobs_per_profile`).
    pub async fn cron_manage_jobs(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<Vec<CronManageJob>> {
        if let Some(profile) = clean_profile(profile.as_deref()) {
            return list_cron_manage_jobs(self, &gateway_id, profile, Some(profile)).await;
        }
        if self.connection(&gateway_id)?.http_target().is_some_and(|t| crate::http::mints_tickets(&t)) {
            return list_cron_manage_jobs_per_profile(self, &gateway_id).await;
        }
        list_cron_manage_jobs(self, &gateway_id, "all", None).await
    }

    /// Fetch a single cron job (`GET /api/cron/jobs/{id}`, `cron.py:739`).
    pub async fn cron_manage_job(
        &self,
        gateway_id: String,
        profile: Option<String>,
        job_id: String,
    ) -> Result<CronManageJob> {
        let prof = clean_profile(profile.as_deref());
        let seg = path_segment(&job_id)?;
        let path = query_url(&format!("/api/cron/jobs/{seg}"), prof, &[]);
        let value = self
            .http(&gateway_id, "GET", &path, prof, None)
            .await
            .map_err(|e| map_old_gateway_error("read cron job details", e))?;
        Ok(parse_cron_manage_job(&value))
    }

    /// Create a cron job (`POST /api/cron/jobs`, `cron.py:749`).
    pub async fn cron_job_create(
        &self,
        gateway_id: String,
        profile: Option<String>,
        input: CronJobCreateInput,
    ) -> Result<CronManageJob> {
        if let Some(err) = validate_cron_editor(
            input.prompt.clone(),
            input.schedule.clone(),
            input.script.clone(),
            input.no_agent,
        ) {
            return Err(HermesError::InvalidConfig { message: err });
        }
        let prof = effective_profile(profile.as_deref());
        let path = query_url("/api/cron/jobs", Some(&prof), &[]);
        let mut body = serde_json::Map::new();
        body.insert("schedule".into(), Value::String(input.schedule.trim().to_owned()));
        body.insert("prompt".into(), Value::String(input.prompt));
        body.insert(
            "deliver".into(),
            Value::String(opt_text_param(input.deliver).unwrap_or_else(|| "local".to_owned())),
        );
        body.insert("no_agent".into(), Value::Bool(input.no_agent));
        body.insert("paused".into(), Value::Bool(input.paused));
        if let Some(name) = opt_text_param(input.name) {
            body.insert("name".into(), Value::String(name));
        }
        if let Some(repeat) = opt_text_param(input.repeat) {
            body.insert("repeat".into(), serialize_repeat_input(&repeat));
        }
        if let Some(model) = opt_text_param(input.model) {
            body.insert("model".into(), Value::String(model));
        }
        if let Some(provider) = opt_text_param(input.provider) {
            body.insert("provider".into(), Value::String(provider));
        }
        if let Some(base_url) = opt_text_param(input.base_url) {
            body.insert(
                "base_url".into(),
                Value::String(base_url.trim_end_matches('/').to_owned()),
            );
        }
        if let Some(script) = opt_text_param(input.script) {
            body.insert("script".into(), Value::String(script));
        }
        if let Some(tz) = opt_text_param(input.timezone) {
            body.insert("timezone".into(), Value::String(tz));
        }
        if let Some(catch_up) = input.catch_up {
            body.insert("catch_up".into(), Value::Bool(catch_up));
        }
        let value = self
            .http(&gateway_id, "POST", &path, Some(&prof), Some(Value::Object(body)))
            .await
            .map_err(|e| map_old_gateway_error("create cron jobs", e))?;
        Ok(parse_cron_manage_job(&value))
    }

    /// Update an existing cron job (`PUT /api/cron/jobs/{id}`, `cron.py:780`).
    pub async fn cron_job_update(
        &self,
        gateway_id: String,
        profile: Option<String>,
        job_id: String,
        patch: CronJobUpdatePatch,
    ) -> Result<CronManageJob> {
        let prof = clean_profile(profile.as_deref());
        let seg = path_segment(&job_id)?;
        let path = query_url(&format!("/api/cron/jobs/{seg}"), prof, &[]);
        let body = build_cron_update_body(patch);
        let value = self
            .http(&gateway_id, "PUT", &path, prof, Some(body))
            .await
            .map_err(|e| map_old_gateway_error("update cron jobs", e))?;
        Ok(parse_cron_manage_job(&value))
    }

    /// Configured delivery destinations (`GET /api/cron/delivery-targets`, `cron.py:754`).
    pub async fn cron_delivery_targets(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<Vec<CronDeliveryTarget>> {
        let prof = effective_profile(profile.as_deref());
        let path = query_url("/api/cron/delivery-targets", Some(&prof), &[]);
        let value = self
            .http(&gateway_id, "GET", &path, Some(&prof), None)
            .await
            .map_err(|e| map_old_gateway_error("list cron delivery targets", e))?;
        let arr = value
            .get("targets")
            .and_then(Value::as_array)
            .or_else(|| value.as_array())
            .ok_or_else(|| HermesError::Protocol {
                message: "Unexpected /api/cron/delivery-targets response".into(),
            })?;
        Ok(arr.iter().filter_map(parse_delivery_target).collect())
    }

    /// Available automation blueprints (`GET /api/cron/blueprints`, `cron.py:929`).
    pub async fn cron_blueprints(
        &self,
        gateway_id: String,
        profile: Option<String>,
    ) -> Result<Vec<CronBlueprint>> {
        let prof = effective_profile(profile.as_deref());
        let path = query_url("/api/cron/blueprints", Some(&prof), &[]);
        let value = self
            .http(&gateway_id, "GET", &path, Some(&prof), None)
            .await
            .map_err(|e| map_old_gateway_error("list automation blueprints", e))?;
        let arr = value
            .get("blueprints")
            .and_then(Value::as_array)
            .or_else(|| value.as_array())
            .ok_or_else(|| HermesError::Protocol {
                message: "Unexpected /api/cron/blueprints response".into(),
            })?;
        Ok(arr.iter().filter_map(parse_blueprint).collect())
    }

    /// Instantiate an automation blueprint into a real cron job (`POST /api/cron/blueprints/instantiate`).
    pub async fn cron_blueprint_instantiate(
        &self,
        gateway_id: String,
        profile: Option<String>,
        blueprint_key: String,
        values: Vec<CronBlueprintSlotValue>,
    ) -> Result<CronManageJob> {
        let key = blueprint_key.trim().to_owned();
        if key.is_empty() {
            return Err(HermesError::InvalidConfig {
                message: "Blueprint key is required.".into(),
            });
        }
        let prof = effective_profile(profile.as_deref());
        let path = query_url("/api/cron/blueprints/instantiate", Some(&prof), &[]);
        let mut map = BTreeMap::new();
        for slot in values {
            map.insert(slot.name, Value::String(slot.value));
        }
        let body = json!({
            "blueprint": key,
            "values": map,
        });
        let value = self
            .http(&gateway_id, "POST", &path, Some(&prof), Some(body))
            .await
            .map_err(|e| match map_old_gateway_error("instantiate automation blueprints", e) {
                HermesError::Rpc { code: 422, message } => HermesError::Rpc {
                    code: 422,
                    message: clean_blueprint_field_error(message),
                },
                other => other,
            })?;
        Ok(parse_cron_manage_job(&value))
    }

    /// Ask a live cron execution to stop without touching the schedule (`POST /api/cron/jobs/{id}/cancel`).
    pub async fn cron_job_cancel(
        &self,
        gateway_id: String,
        profile: Option<String>,
        job_id: String,
    ) -> Result<CronCancelOutcome> {
        let prof = clean_profile(profile.as_deref());
        let seg = path_segment(&job_id)?;
        let path = query_url(&format!("/api/cron/jobs/{seg}/cancel"), prof, &[]);
        let value = self
            .http(&gateway_id, "POST", &path, prof, None)
            .await
            .map_err(|e| map_old_gateway_error("cancel running cron jobs", e))?;
        Ok(CronCancelOutcome {
            job_id: opt_trimmed(&value, "job_id").unwrap_or(job_id),
            cancelled: value.get("cancelled").and_then(Value::as_bool).unwrap_or(false),
            execution_id: opt_trimmed(&value, "execution_id"),
            detail: opt_trimmed(&value, "detail"),
        })
    }
}

/// Settle-check helper mirroring desktop `useCronRunStop`: returns the subset of
/// `stopping_ids` that are still live-running in `jobs`.
#[uniffi::export]
pub fn cron_remaining_stopping_ids(
    stopping_ids: Vec<String>,
    jobs: Vec<CronManageJob>,
) -> Vec<String> {
    let live: HashSet<String> = jobs
        .into_iter()
        .filter(|j| cron_job_is_live_running(j.clone()))
        .map(|j| j.id)
        .collect();
    stopping_ids.into_iter().filter(|id| live.contains(id)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_field(name: &str, default_value: Option<&str>) -> CronBlueprintField {
        CronBlueprintField {
            name: name.into(),
            field_type: "text".into(),
            label: name.into(),
            default_value: default_value.map(Into::into),
            options: vec![],
            optional: false,
            strict: true,
            help: String::new(),
        }
    }

    #[test]
    fn blueprint_initial_values_rewrites_origin_and_empty_deliver_to_local() {
        let vals = cron_blueprint_initial_values(vec![
            sample_field("deliver", Some("origin")),
            sample_field("time", Some("08:30")),
        ]);
        assert_eq!(vals[0].value, "local");
        assert_eq!(vals[1].value, "08:30");

        let vals_empty = cron_blueprint_initial_values(vec![sample_field("deliver", Some(""))]);
        assert_eq!(vals_empty[0].value, "local");

        let vals_tg = cron_blueprint_initial_values(vec![sample_field("deliver", Some("telegram"))]);
        assert_eq!(vals_tg[0].value, "telegram");
    }

    #[test]
    fn clean_blueprint_error_strips_422_prefix() {
        assert_eq!(clean_blueprint_field_error("422: time must be HH:MM".into()), "time must be HH:MM");
        assert_eq!(clean_blueprint_field_error("HTTP 422: bad slot".into()), "bad slot");
        assert_eq!(clean_blueprint_field_error("Gateway error 422: missing field".into()), "missing field");
        assert_eq!(clean_blueprint_field_error("Unknown failure".into()), "Unknown failure");
    }

    #[test]
    fn editor_validation_covers_agent_and_script_only_jobs() {
        assert!(validate_cron_editor("".into(), "".into(), None, false).is_some());
        assert!(validate_cron_editor("".into(), "0 9 * * *".into(), None, false).is_some());
        assert_eq!(validate_cron_editor("Check mail".into(), "0 9 * * *".into(), None, false), None);
        assert!(validate_cron_editor("".into(), "0 9 * * *".into(), None, true).is_some());
        assert_eq!(
            validate_cron_editor("".into(), "0 9 * * *".into(), Some("~/bin/check.sh".into()), true),
            None
        );
    }

    #[test]
    fn live_running_and_target_warning_helpers() {
        let running_job = parse_cron_manage_job(&json!({
            "id": "j1",
            "name": "Digest",
            "schedule": "0 8 * * *",
            "live_execution": {"id": "ex-9", "status": "running"}
        }));
        assert!(cron_job_is_live_running(running_job.clone()));
        assert_eq!(cron_job_active_execution_id(running_job.clone()), Some("ex-9".into()));
        assert_eq!(cron_remaining_stopping_ids(vec!["j1".into(), "j2".into()], vec![running_job]), vec!["j1"]);

        let targets = vec![
            CronDeliveryTarget {
                id: "local".into(),
                name: "Local".into(),
                home_target_set: true,
                home_env_var: None,
            },
            CronDeliveryTarget {
                id: "slack".into(),
                name: "Slack".into(),
                home_target_set: false,
                home_env_var: Some("SLACK_CRON_HOME".into()),
            },
        ];
        assert_eq!(cron_delivery_target_warning("local".into(), targets.clone()), None);
        let warn = cron_delivery_target_warning("slack".into(), targets).unwrap();
        assert!(warn.contains("SLACK_CRON_HOME"), "{warn}");
    }
}
