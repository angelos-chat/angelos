//! Validates frames against the vendored gateway contract (`protocol/gateway-contract.openrpc.json`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{json, Value};

/// Strict session verbs whose `profile` routing key the server strips before validating
/// (`gateway/session_controls.py`, `_PROFILE_IMPLICIT`).
const PROFILE_IMPLICIT: &[&str] = &[
    "session.create", "session.list", "session.info", "session.resume", "session.detach", "prompt.submit", "prompt.receipt",
    "prompt.cancel", "prompt.resolve_unknown", "prompt.steer_queued", "prompt.replace_queued", "session.interrupt",
    "session.events.since", "session.mutate", "session.stats", "approval.respond", "clarify.respond",
];
/// Answered by the socket itself (`tui_gateway/ws.py`), not declared in the contract.
const TRANSPORT_METHODS: &[&str] = &["gateway.ping"];

pub struct Contract {
    components: Value,
    params: HashMap<String, Value>,
    results: HashMap<String, Value>,
    server_results: HashMap<String, Value>,
    server_params: HashMap<String, Value>,
    validators: Mutex<HashMap<String, Arc<jsonschema::Validator>>>,
}

pub fn contract() -> &'static Contract {
    static CONTRACT: OnceLock<Contract> = OnceLock::new();
    CONTRACT.get_or_init(|| {
        // Relative to this file, so `tools/fake-gateway` (which includes this module) finds it too.
        let mut doc: Value = serde_json::from_str(include_str!("../../../protocol/gateway-contract.openrpc.json")).expect("contract JSON");
        add_project_sessions_paging(&mut doc["components"]["schemas"]);
        let mut params = HashMap::new();
        let mut results = HashMap::new();
        // Canonical declarations win over the legacy table.
        for table in ["methods", "x-canonical-methods"] {
            for m in doc[table].as_array().into_iter().flatten() {
                let name = m["name"].as_str().unwrap().to_owned();
                let schema = m["params"].get(0).map(|p| p["schema"].clone()).unwrap_or_else(|| json!({"type": "object"}));
                params.insert(name.clone(), schema);
                if let Some(result) = m.get("result").map(|r| r["schema"].clone()).filter(|s| !s.is_null()) {
                    results.insert(name, result);
                }
            }
        }
        let server_requests = doc["x-server-requests"].as_array().cloned().unwrap_or_default();
        let server_results = server_requests
            .iter()
            .map(|r| (r["name"].as_str().unwrap().to_owned(), r["result"]["schema"].clone()))
            .collect();
        let server_params = server_requests
            .iter()
            .filter_map(|r| Some((r["name"].as_str()?.to_owned(), r["params"].get(0)?["schema"].clone())))
            .collect();
        Contract { components: doc["components"].clone(), params, results, server_results, server_params, validators: Mutex::default() }
    })
}

/// The cursor-paged `projects.project_sessions` (Sidebar Perf S4), newer than the vendored copy:
/// `limit`, `cursor` and `pinned_ids` in, `hasMore`, `nextCursor` and `shelfSessions` on the node
/// and `sessionCount` on each lane out (upstream `tui_gateway/contracts/projects_pets.py`
/// `ProjectsProjectSessionsParams`, `ProjectTreeNode`, `ProjectTreeLane`; a backend offers it when
/// `client.capabilities` answers `project_sessions_paging`). Every other key stays refused.
fn add_project_sessions_paging(schemas: &mut Value) {
    let nullable = |kind: Value| json!({"anyOf": [kind, {"type": "null"}], "default": null});
    let mut extend = |name: &str, fields: Value| {
        let properties = schemas[name]["properties"].as_object_mut().unwrap_or_else(|| panic!("{name} in the contract"));
        properties.extend(fields.as_object().unwrap().clone());
    };
    extend("ProjectsProjectSessionsParams", json!({
        "limit": nullable(json!({"type": "integer"})),
        "cursor": nullable(json!({"type": "string"})),
        "pinned_ids": nullable(json!({"type": "array", "items": {"type": "string"}})),
    }));
    extend("ProjectTreeNode", json!({
        "hasMore": nullable(json!({"type": "boolean"})),
        "nextCursor": nullable(json!({"type": "string"})),
        "shelfSessions": nullable(json!({"type": "array", "items": {"$ref": "#/components/schemas/ProjectTreeSession"}})),
    }));
    extend("ProjectTreeLane", json!({"sessionCount": nullable(json!({"type": "integer"}))}));
}

impl Contract {
    fn validator(&self, key: &str, schema: &Value) -> Arc<jsonschema::Validator> {
        let mut cache = self.validators.lock().unwrap();
        cache
            .entry(key.to_owned())
            .or_insert_with(|| {
                let root = json!({"components": self.components, "allOf": [schema]});
                Arc::new(jsonschema::validator_for(&root).unwrap_or_else(|e| panic!("schema for {key}: {e}")))
            })
            .clone()
    }

    fn check(&self, key: &str, schema: &Value, instance: &Value) -> Vec<String> {
        let validator = self.validator(key, schema);
        validator.iter_errors(instance).map(|e| format!("{key}: {e} at {}", e.instance_path)).collect()
    }

    /// Problems with one client→server request frame (empty = valid).
    pub fn validate_request(&self, frame: &Value) -> Vec<String> {
        let mut problems = Vec::new();
        if frame["jsonrpc"] != "2.0" {
            problems.push(format!("not JSON-RPC 2.0: {frame}"));
        }
        if !(frame["id"].is_string() || frame["id"].is_u64()) {
            problems.push(format!("request without an id: {frame}"));
        }
        let Some(method) = frame["method"].as_str() else {
            problems.push(format!("request without a method: {frame}"));
            return problems;
        };
        if TRANSPORT_METHODS.contains(&method) {
            return problems;
        }
        let Some(schema) = self.params.get(method) else {
            problems.push(format!("{method} is not in the contract"));
            return problems;
        };
        let mut params = frame.get("params").cloned().unwrap_or_else(|| json!({}));
        if PROFILE_IMPLICIT.contains(&method) && params.get("profile").is_some_and(Value::is_string) {
            params.as_object_mut().unwrap().remove("profile");
        }
        problems.extend(self.check(&format!("params:{method}"), schema, &params));
        problems
    }

    /// Problems with a result the fake owner answers `method` with (empty = it has the shape the
    /// contract declares for the real owner's answer). Keeps the fake's payloads honest.
    pub fn validate_result(&self, method: &str, result: &Value) -> Vec<String> {
        match self.results.get(method) {
            Some(schema) => self.check(&format!("result:{method}"), schema, result),
            None => vec![format!("{method} declares no result in the contract")],
        }
    }

    /// Problems with the params of a server request the fake owner sends (the real sidecar
    /// validates its own, `tui_gateway/server_requests.py:186-188`), so the fake's frames stay real.
    pub fn validate_server_request(&self, method: &str, params: &Value) -> Vec<String> {
        match self.server_params.get(method) {
            Some(schema) => self.check(&format!("server-params:{method}"), schema, params),
            None => vec![format!("server request {method} is not in the contract")],
        }
    }

    /// Problems with a client's response to the server request `method`.
    pub fn validate_server_response(&self, method: &str, frame: &Value) -> Vec<String> {
        let Some(schema) = self.server_results.get(method) else {
            return vec![format!("server request {method} is not in the contract")];
        };
        match frame.get("result") {
            Some(result) => self.check(&format!("result:{method}"), schema, result),
            None => Vec::new(),
        }
    }
}

#[test]
fn the_validator_enforces_closed_key_sets_and_required_fields() {
    let c = contract();
    let ok = json!({"jsonrpc": "2.0", "id": "1", "method": "session.interrupt", "params": {"session_id": "s", "execution_generation": 2}});
    assert!(c.validate_request(&ok).is_empty(), "{:?}", c.validate_request(&ok));
    let missing = json!({"jsonrpc": "2.0", "id": "1", "method": "session.interrupt", "params": {"session_id": "s"}});
    assert!(!c.validate_request(&missing).is_empty(), "execution_generation is required");
    let extra = json!({"jsonrpc": "2.0", "id": "1", "method": "approval.respond", "params": {"session_id": "s", "execution_generation": 1, "prompt_id": "p", "choice": "once", "rpc_id": "x"}});
    assert!(!c.validate_request(&extra).is_empty(), "additionalProperties: false");
    let string_author = json!({"jsonrpc": "2.0", "id": "1", "method": "prompt.submit", "params": {"session_id": "s", "text": "t", "turn_author": "Ana"}});
    assert!(!c.validate_request(&string_author).is_empty(), "turn_author is an object");
    let routed = json!({"jsonrpc": "2.0", "id": 2, "method": "clarify.respond", "params": {"session_id": "s", "execution_generation": 1, "prompt_id": "p", "answer": "", "profile": "work"}});
    assert!(c.validate_request(&routed).is_empty(), "profile is a routing key on strict verbs");
    let paged = json!({"jsonrpc": "2.0", "id": 3, "method": "projects.project_sessions", "params": {"project_id": "p", "limit": 25, "cursor": "c", "profile": "work"}});
    assert!(c.validate_request(&paged).is_empty(), "{:?}", c.validate_request(&paged));
    let unknown = json!({"jsonrpc": "2.0", "id": 3, "method": "projects.project_sessions", "params": {"project_id": "p", "page": 2}});
    assert!(!c.validate_request(&unknown).is_empty(), "paging adds limit and cursor, nothing else");
    // The fake's own answers are held to the contract's result schemas.
    assert!(c.validate_result("rollback.list", &json!({"enabled": true, "checkpoints": [{"hash": "a", "timestamp": "t", "message": "m"}]})).is_empty());
    assert!(!c.validate_result("rollback.list", &json!({"enabled": true, "checkpoints": [{"hash": "a", "_diff": "x"}]})).is_empty(), "closed rows");
    assert!(!c.validate_result("subagent.list", &json!({"subagents": [{"subagent_id": "a", "status": "busy"}]})).is_empty(), "status is an enum");
    assert!(!c.validate_result("process.stop", &json!({"delegations": 0})).is_empty(), "killed is required");
    // And the fake's server requests to the contract's request params.
    assert!(c.validate_server_request("sudo", &json!({"session_id": "s", "command": "sudo ls"})).is_empty());
    assert!(!c.validate_server_request("preview.read", &json!({"session_id": "s", "limit": 100})).is_empty(), "the field is count");
}
