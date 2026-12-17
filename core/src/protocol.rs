//! JSON-RPC 2.0 wire contract for the Hermes gateway
//! (`apps/shared/src/gateway-contract.openrpc.json` in hermes-agent).
//!
//! Frame shapes on the socket:
//! - client request:      `{"jsonrpc":"2.0","id":..,"method":..,"params":{..}}`
//! - response:            `{"jsonrpc":"2.0","id":..,"result":..}` / `{"..","error":{code,message,data}}`
//! - event notification:  `{"jsonrpc":"2.0","method":"event","params":{"type":..,"session_id":..,"payload":{..}}}`
//! - server→client request (`clarify` batches, `approval`, ..): an `id` + a `method` other than `event`.
//!
//! Canonical owners (`gateway.ready.session_authority`) deliver approval and single clarify
//! prompts as `approval.request` / `clarify.request` *events* keyed by `prompt_id`; see `canonical`.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};


pub const JSONRPC_VERSION: &str = "2.0";
/// Canonical gateway WebSocket subprotocol.
pub const GATEWAY_SUBPROTOCOL: &str = "hermes-gateway-v1";
/// Prefix of the subprotocol entry that carries the dial ticket.
pub const TICKET_SUBPROTOCOL_PREFIX: &str = "hermes-gateway-ticket.";

pub const JSON_RPC_METHOD_NOT_FOUND: i64 = -32601;
pub const JSON_RPC_INTERNAL_ERROR: i64 = -32603;

/// JSON-RPC request id (the gateway accepts numbers or strings).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId {
    Num(u64),
    Str(String),
}

impl RequestId {
    /// Stable string key used by the dispatcher (`1` and `"1"` intentionally collide).
    pub fn key(&self) -> String {
        match self {
            RequestId::Num(n) => n.to_string(),
            RequestId::Str(s) => s.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: RequestId,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

impl JsonRpcRequest {
    pub fn new(id: RequestId, method: impl Into<String>, params: Value) -> Self {
        Self { jsonrpc: JSONRPC_VERSION.into(), id, method: method.into(), params }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// A response we receive, or one we send back to a server→client request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: RequestId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

impl JsonRpcResponse {
    pub fn success(id: RequestId, result: Value) -> Self {
        Self { jsonrpc: JSONRPC_VERSION.into(), id, result: Some(result), error: None }
    }

    pub fn failure(id: RequestId, code: i64, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.into(),
            id,
            result: None,
            error: Some(JsonRpcError { code, message: message.into(), data: None }),
        }
    }
}

/// `params` of a `method: "event"` notification. Canonical authorities stamp the execution
/// identity (`execution_generation`, `authority_epoch`, `admission_id`) and the session's own
/// `replay_epoch` on the envelope, beside `seq`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GatewayEvent {
    #[serde(rename = "type")]
    pub event_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_epoch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_generation: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authority_epoch: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission_id: Option<String>,
    #[serde(default)]
    pub payload: Value,
}

impl GatewayEvent {
    pub fn new(event_type: impl Into<String>, session_id: Option<String>, payload: Value) -> Self {
        Self {
            event_type: event_type.into(),
            session_id,
            seq: None,
            replay_epoch: None,
            execution_generation: None,
            authority_epoch: None,
            admission_id: None,
            payload,
        }
    }
}

/// Inbound socket frame, classified the same way `json-rpc-channel.ts` does.
#[derive(Debug, Clone, PartialEq)]
pub enum IncomingFrame {
    Response(JsonRpcResponse),
    ServerRequest(JsonRpcRequest),
    Event(GatewayEvent),
    /// Well-formed JSON that matches none of the above (ignored by the client).
    Unknown(Value),
}

pub fn parse_frame(text: &str) -> Result<IncomingFrame, serde_json::Error> {
    let value: Value = serde_json::from_str(text)?;
    let Some(obj) = value.as_object() else {
        return Ok(IncomingFrame::Unknown(value));
    };
    let method = obj.get("method").and_then(Value::as_str);
    let has_id = obj.get("id").is_some_and(|v| !v.is_null());

    match method {
        Some("event") => match obj.get("params") {
            Some(p) if p.get("type").and_then(Value::as_str).is_some() => {
                Ok(IncomingFrame::Event(serde_json::from_value(p.clone())?))
            }
            _ => Ok(IncomingFrame::Unknown(value)),
        },
        Some(_) if has_id => Ok(IncomingFrame::ServerRequest(serde_json::from_value(value)?)),
        None if has_id => Ok(IncomingFrame::Response(serde_json::from_value(value)?)),
        _ => Ok(IncomingFrame::Unknown(value)),
    }
}

/// The canonical `turn_author` object (`CanonicalTurnAuthor`) for this Mac's operator. The prompt
/// text is sent verbatim: like Hermes Desktop, no `[Name] ` prefix.
pub fn turn_author(operator_name: &str) -> Option<Value> {
    let name = operator_name.trim();
    (!name.is_empty()).then(|| json!({"name": name}))
}

/// Request timeout for `method`, as Hermes Desktop budgets it: `prompt.submit` waits for the
/// agent-turn ceiling (`agent.gateway_timeout`), prompt answers for the approval window.
pub fn request_timeout_ms(method: &str, policy: &crate::models::ConnectionPolicy) -> u64 {
    match method {
        "prompt.submit" => policy.prompt_submit_timeout_ms,
        "approval.respond" | "clarify.respond" | "clarify.lock" | "billing.step_up" => APPROVAL_RESPOND_TIMEOUT_MS.max(policy.request_timeout_ms),
        "session.events.since" => policy.replay_timeout_ms,
        // A probe connects for real (`api/mcp.ts:27-33`); connector calls get desktop's 45 s
        // (`connectors/data/rpc.ts:66`), a hub install the hub's (`api/skills.ts:111`).
        "mcp.servers.test" => crate::capabilities::MCP_TEST_TIMEOUT_MS.max(policy.request_timeout_ms),
        m if m.starts_with("connectors.") || m == "connection.respond" => crate::capabilities::CONNECTOR_TIMEOUT_MS.max(policy.request_timeout_ms),
        "skills.manage" => 45_000u64.max(policy.request_timeout_ms),
        _ => policy.request_timeout_ms,
    }
}

/// `json-rpc-gateway.ts` `APPROVAL_RESPOND_TIMEOUT_MS`.
pub const APPROVAL_RESPOND_TIMEOUT_MS: u64 = 300_000;

/// Typed refusal code of a canonical owner (`{code: 4001, message: reason, data: {reason, ..}}`).
pub const CANONICAL_REFUSAL: i64 = 4001;

pub(crate) fn str_field(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

pub(crate) fn opt_str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

pub(crate) fn str_list(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|c| c.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default()
}

pub(crate) fn u64_field(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

pub(crate) fn opt_u64_field(v: &Value, key: &str) -> Option<u64> {
    v.get(key).and_then(Value::as_u64)
}

pub(crate) fn opt_u32_field(v: &Value, key: &str) -> Option<u32> {
    opt_u64_field(v, key).map(|n| n.min(u64::from(u32::MAX)) as u32)
}

pub(crate) fn f64_field(v: &Value, key: &str) -> f64 {
    v.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

pub(crate) fn opt_f64_field(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64)
}

/// Text form of a JSON value: strings verbatim, everything else serialised.
pub(crate) fn value_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_serializes_to_jsonrpc_2() {
        let req = JsonRpcRequest::new(RequestId::Num(7), "ping", json!({}));
        let v: Value = serde_json::to_value(&req).unwrap();
        assert_eq!(v, json!({"jsonrpc": "2.0", "id": 7, "method": "ping", "params": {}}));
    }

    #[test]
    fn request_roundtrips_with_string_id() {
        let req = JsonRpcRequest::new(RequestId::Str("hn-1".into()), "session.list", json!({"limit": 5}));
        let back: JsonRpcRequest = serde_json::from_str(&serde_json::to_string(&req).unwrap()).unwrap();
        assert_eq!(back, req);
    }

    #[test]
    fn parses_success_response() {
        let f = parse_frame(r#"{"jsonrpc":"2.0","id":"hn-3","result":{"pong":true}}"#).unwrap();
        let IncomingFrame::Response(r) = f else { panic!("expected response, got {f:?}") };
        assert_eq!(r.id, RequestId::Str("hn-3".into()));
        assert_eq!(r.result, Some(json!({"pong": true})));
        assert!(r.error.is_none());
    }

    #[test]
    fn parses_error_response_with_numeric_id() {
        let f = parse_frame(r#"{"jsonrpc":"2.0","id":4,"error":{"code":-32601,"message":"unknown method"}}"#).unwrap();
        let IncomingFrame::Response(r) = f else { panic!("expected response") };
        assert_eq!(r.id.key(), "4");
        let e = r.error.unwrap();
        assert_eq!((e.code, e.message.as_str()), (-32601, "unknown method"));
    }

    #[test]
    fn parses_event_notification() {
        let f = parse_frame(
            r#"{"jsonrpc":"2.0","method":"event","params":{"type":"message.delta","session_id":"s1","seq":9,"payload":{"text":"Hi"}}}"#,
        )
        .unwrap();
        let IncomingFrame::Event(e) = f else { panic!("expected event") };
        assert_eq!(e.event_type, "message.delta");
        assert_eq!(e.session_id.as_deref(), Some("s1"));
        assert_eq!(e.seq, Some(9));
        assert_eq!(e.payload, json!({"text": "Hi"}));
    }

    #[test]
    fn parses_server_request_and_canonical_envelope() {
        let f = parse_frame(r#"{"jsonrpc":"2.0","id":"srv-1","method":"clarify","params":{"session_id":"s1","questions":[]}}"#).unwrap();
        let IncomingFrame::ServerRequest(req) = f else { panic!("expected server request") };
        assert_eq!((req.method.as_str(), req.id.key()), ("clarify", "srv-1".to_owned()));

        let f = parse_frame(
            r#"{"jsonrpc":"2.0","method":"event","params":{"type":"approval.request","session_id":"s1","seq":4,"replay_epoch":"e1","execution_generation":3,"authority_epoch":1,"payload":{"prompt_id":"p1"}}}"#,
        )
        .unwrap();
        let IncomingFrame::Event(e) = f else { panic!("expected event") };
        assert_eq!((e.replay_epoch.as_deref(), e.execution_generation, e.authority_epoch), (Some("e1"), Some(3), Some(1)));
    }

    #[test]
    fn turn_author_is_the_canonical_object_and_text_is_verbatim() {
        assert_eq!(turn_author(" Ana "), Some(json!({"name": "Ana"})));
        assert_eq!(turn_author("  "), None);
    }

    #[test]
    fn unknown_frames_are_not_errors() {
        assert!(matches!(parse_frame(r#"{"jsonrpc":"2.0","method":"event","params":{}}"#), Ok(IncomingFrame::Unknown(_))));
        assert!(matches!(parse_frame("[1,2]"), Ok(IncomingFrame::Unknown(_))));
        assert!(parse_frame("not json").is_err());
    }

    #[test]
    fn response_to_server_request_serializes() {
        let ok = JsonRpcResponse::success(RequestId::Str("srv-1".into()), json!({"choice": "once"}));
        assert_eq!(
            serde_json::to_value(&ok).unwrap(),
            json!({"jsonrpc": "2.0", "id": "srv-1", "result": {"choice": "once"}})
        );
        let err = JsonRpcResponse::failure(RequestId::Str("srv-2".into()), JSON_RPC_METHOD_NOT_FOUND, "nope");
        assert_eq!(
            serde_json::to_value(&err).unwrap(),
            json!({"jsonrpc": "2.0", "id": "srv-2", "error": {"code": -32601, "message": "nope"}})
        );
    }

}
