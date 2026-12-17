//! Typed views of what the gateway sends: stream events → [`SessionEvent`], and the result
//! shapes of the session RPCs (snapshots, transcripts, session rows).

use std::collections::HashMap;

use serde_json::Value;

use crate::models::{
    ApprovalPrompt, ClarifyPrompt, ClarifyQuestion, PendingSubmission, SecretPrompt, SessionEvent, SessionInfoUpdate,
    SessionSummary, SubagentUpdate, SudoPrompt, TodoItem, TranscriptMessage, UsageInfo,
};
use crate::protocol::{opt_str_field, str_field, str_list, value_text, GatewayEvent};

fn opt_u64(v: &Value, key: &str) -> Option<u64> {
    let value = v.get(key)?;
    value.as_u64().or_else(|| value.as_f64().filter(|f| *f >= 0.0).map(|f| f as u64))
}

fn opt_f64(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64)
}

fn opt_bool(v: &Value, key: &str) -> Option<bool> {
    v.get(key).and_then(Value::as_bool)
}

/// Unix seconds from a JSON number (fractional seconds are truncated); zero / negative is none.
fn unix_seconds(v: &Value, key: &str) -> Option<u64> {
    opt_f64(v, key).filter(|t| *t > 0.0).map(|t| t as u64)
}

pub fn todos(v: Option<&Value>) -> Option<Vec<TodoItem>> {
    let rows = v?.as_array()?;
    Some(
        rows.iter()
            .enumerate()
            .filter_map(|(i, row)| {
                if let Some(text) = row.as_str() {
                    return Some(TodoItem { id: i.to_string(), content: text.to_owned(), status: "pending".into() });
                }
                let content = opt_str_field(row, "content").or_else(|| opt_str_field(row, "text"))?;
                Some(TodoItem {
                    id: opt_str_field(row, "id").unwrap_or_else(|| i.to_string()),
                    content,
                    status: opt_str_field(row, "status").unwrap_or_else(|| "pending".into()),
                })
            })
            .collect(),
    )
}

pub fn usage(v: &Value) -> UsageInfo {
    // `session.usage` may nest the counters under `usage`; flat keys win.
    let nested = v.get("usage").filter(|u| u.is_object());
    let pick = |key: &str| opt_u64(v, key).or_else(|| nested.and_then(|n| opt_u64(n, key)));
    UsageInfo {
        input_tokens: pick("input_tokens").or_else(|| pick("prompt_tokens")),
        output_tokens: pick("output_tokens").or_else(|| pick("completion_tokens")),
        total_tokens: pick("total_tokens"),
        reasoning_tokens: pick("reasoning_tokens"),
        context_tokens: pick("context_tokens").or_else(|| pick("last_prompt_tokens")),
        context_length: pick("context_length").or_else(|| pick("config_context_length")),
        model: opt_str_field(v, "model"),
    }
}

pub fn info(v: &Value) -> SessionInfoUpdate {
    SessionInfoUpdate {
        model: opt_str_field(v, "model"),
        provider: opt_str_field(v, "provider"),
        reasoning_effort: opt_str_field(v, "reasoning_effort"),
        fast: opt_bool(v, "fast"),
        service_tier: opt_str_field(v, "service_tier"),
        approval_mode: opt_str_field(v, "approval_mode"),
        yolo: opt_bool(v, "yolo"),
        running: opt_bool(v, "running"),
        title: opt_str_field(v, "title"),
        cwd: opt_str_field(v, "cwd"),
        profile_name: opt_str_field(v, "profile_name"),
        context_length: opt_u64(v, "context_length"),
    }
}

pub fn pending(rows: Option<&Value>) -> Option<Vec<PendingSubmission>> {
    let rows = rows?.as_array()?;
    Some(
        rows.iter()
            .filter_map(|row| {
                Some(PendingSubmission {
                    admission_id: opt_str_field(row, "admission_id")?,
                    status: str_field(row, "status"),
                    // Model-only admissions still participate in queue ordering. Keep their
                    // identity, but never expose their text to the queue or peer bubbles.
                    text: if row.get("display_kind").and_then(Value::as_str) == Some("hidden") {
                        String::new()
                    } else {
                        str_field(row, "text")
                    },
                    input_id: opt_str_field(row, "input_id"),
                    controls: str_list(row.get("controls")),
                })
            })
            .collect(),
    )
}

/// One transcript row. Content may be a string or a list of parts (`{type: text, text}`).
pub fn transcript_message(row: &Value) -> Option<TranscriptMessage> {
    let role = opt_str_field(row, "role")?;
    let role_is_tool = role == "tool";
    let text = match row.get("text").filter(|t| !t.is_null()) {
        Some(t) => value_text(t),
        None => match row.get("content") {
            Some(Value::Array(parts)) => parts
                .iter()
                .filter_map(|p| p.as_str().map(str::to_owned).or_else(|| opt_str_field(p, "text")))
                .collect::<Vec<_>>()
                .join(""),
            Some(other) => value_text(other),
            None => String::new(),
        },
    };
    Some(TranscriptMessage {
        role,
        text,
        reasoning: opt_str_field(row, "reasoning"),
        // The gateway's projection names the tool `name`; a REST row keeps the stored `tool_name`.
        tool_name: opt_str_field(row, "name").or_else(|| opt_str_field(row, "tool_name")),
        tool_call_id: opt_str_field(row, "tool_call_id"),
        tool_args: row.get("args").and_then(arguments_object),
        timestamp: opt_f64(row, "timestamp"),
        row_id: row.get("row_id").and_then(Value::as_i64),
        display_kind: opt_str_field(row, "display_kind").or_else(|| {
            (row.get("row_kind").and_then(Value::as_str) == Some("compaction")).then(|| "compaction".to_owned())
        }),
        tool_context: if role_is_tool { opt_str_field(row, "context") } else { None },
        inline_diff: if role_is_tool { stored_inline_diff(row) } else { None },
    })
}

/// Transcript rows in order. A tool row the gateway sent without its call's name or arguments
/// (a REST row: `tool_call_id` and `content` only) takes them from the assistant row that made the
/// call (`tool_calls[].function`), as the gateway's own projection labels them
/// (`tui_gateway/session_history.py:285-295,333-336`) and desktop's hydration does
/// (`apps/desktop/src/lib/chat-messages/tool-parts.ts:1033-1059`).
pub fn transcript(rows: Option<&Value>) -> Vec<TranscriptMessage> {
    let Some(rows) = rows.and_then(Value::as_array) else { return Vec::new() };
    let mut calls: HashMap<String, (String, Option<String>)> = HashMap::new();
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        if let Some(list) = row.get("tool_calls").and_then(Value::as_array) {
            for call in list {
                let function = call.get("function");
                let Some(id) = opt_str_field(call, "id") else { continue };
                let name = function.and_then(|f| opt_str_field(f, "name")).or_else(|| opt_str_field(call, "name"));
                let args = function.and_then(|f| f.get("arguments")).or_else(|| call.get("arguments")).and_then(arguments_object);
                if let Some(name) = name {
                    calls.insert(id, (name, args));
                }
            }
        }
        let Some(mut message) = transcript_message(row) else { continue };
        if message.role == "tool" {
            if let Some((name, args)) = message.tool_call_id.as_ref().and_then(|id| calls.get(id)) {
                if message.tool_name.is_none() {
                    message.tool_name = Some(name.clone());
                }
                if message.tool_args.is_none() {
                    message.tool_args = args.clone();
                }
            }
        }
        out.push(message);
    }
    out
}

/// A call's arguments as JSON object text: stored as an object or as JSON text of one.
fn arguments_object(v: &Value) -> Option<String> {
    match v {
        Value::Object(_) => Some(v.to_string()),
        Value::String(text) => serde_json::from_str::<Value>(text).ok().filter(Value::is_object).map(|o| o.to_string()),
        _ => None,
    }
}

/// `display_metadata.tool_result_metadata.inline_diff` (`tool-parts.ts:1062-1067`); the metadata
/// may arrive as an object or as JSON text (an older gateway, `hydration.ts:200`).
fn stored_inline_diff(row: &Value) -> Option<String> {
    let object = |v: &Value| match v {
        Value::String(text) => serde_json::from_str::<Value>(text).ok(),
        other => Some(other.clone()),
    };
    let display = object(row.get("display_metadata")?)?;
    let metadata = object(display.get("tool_result_metadata")?)?;
    metadata.get("inline_diff").and_then(Value::as_str).filter(|d| !d.is_empty()).map(str::to_owned)
}

/// A stored row's `origin_json` (the gateway's `SessionSource`), as JSON text or an object.
fn origin_object(row: &Value) -> Option<Value> {
    match row.get("origin_json").or_else(|| row.get("origin"))? {
        Value::String(text) => serde_json::from_str::<Value>(text).ok().filter(Value::is_object),
        other @ Value::Object(_) => Some(other.clone()),
        _ => None,
    }
}

/// A chat / thread id stored as text or as a number; blank is none.
fn id_text(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.trim().to_owned()).filter(|s| !s.is_empty()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Rows of a `session.list` result (`SessionListResult.sessions[]`).
pub fn session_list(result: &Value, profile: &str) -> Vec<SessionSummary> {
    let Some(rows) = result.get("sessions").and_then(Value::as_array) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| {
            let id = opt_str_field(row, "session_id").or_else(|| opt_str_field(row, "id"))?;
            let started_at = unix_seconds(row, "started_at");
            let lineage_root_id = opt_str_field(row, "_lineage_root_id").filter(|root| *root != id);
            let origin = origin_object(row);
            let origin_str = |key: &str| origin.as_ref().and_then(|o| id_text(o.get(key)));
            Some(SessionSummary {
                lineage_root_id,
                chat_id: id_text(row.get("chat_id")).or_else(|| origin_str("chat_id")),
                chat_type: opt_str_field(row, "chat_type").or_else(|| origin_str("chat_type")),
                chat_name: opt_str_field(row, "display_name").or_else(|| origin_str("chat_name")),
                thread_id: id_text(row.get("thread_id")).or_else(|| origin_str("thread_id")),
                thread_name: origin_str("chat_topic"),
                session_id: id,
                profile: opt_str_field(row, "profile").unwrap_or_else(|| profile.to_owned()),
                title: opt_str_field(row, "title").or_else(|| opt_str_field(row, "root_title")),
                updated_at: unix_seconds(row, "last_active_at")
                    .or_else(|| unix_seconds(row, "last_active"))
                    .or(started_at),
                started_at,
                message_count: opt_u64(row, "message_count").unwrap_or(0) as u32,
                // Not REST's `is_active`: that is "active in the last 300 s" (`web_routers/sessions.py`
                // `_is_active`), true long after a turn ends; desktop doesn't read it as running.
                running: opt_bool(row, "running").unwrap_or(false),
                preview: opt_str_field(row, "preview").or_else(|| opt_str_field(row, "last_reply")),
                model: opt_str_field(row, "model"),
                source: opt_str_field(row, "source"),
                pinned: opt_bool(row, "pinned").unwrap_or(false),
                unread: opt_bool(row, "unread").unwrap_or(false),
                ended: row.get("ended_at").is_some_and(|ended| !ended.is_null()),
                archived: opt_bool(row, "archived").unwrap_or(false),
            })
        })
        .collect()
}

/// Questions of a canonical prompt (`clarify.request` event / snapshot prompt) or a batch
/// server request (`questions[]`).
pub fn clarify_questions(p: &Value, fallback_qid: &str) -> Vec<ClarifyQuestion> {
    if let Some(rows) = p.get("questions").and_then(Value::as_array) {
        return rows
            .iter()
            .enumerate()
            .map(|(i, q)| ClarifyQuestion {
                qid: opt_str_field(q, "qid").unwrap_or_else(|| format!("q{i}")),
                question: str_field(q, "question"),
                choices: str_list(q.get("choices")),
                multi_select: opt_bool(q, "multi_select").unwrap_or(false),
            })
            .collect();
    }
    vec![ClarifyQuestion {
        qid: fallback_qid.to_owned(),
        question: str_field(p, "question"),
        choices: str_list(p.get("choices")),
        multi_select: opt_bool(p, "multi_select").unwrap_or(false),
    }]
}

pub fn locked_answers(p: &Value) -> HashMap<String, String> {
    p.get("answers")
        .and_then(Value::as_object)
        .map(|m| m.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned()))).collect())
        .unwrap_or_default()
}

pub fn approval_prompt(p: &Value, prompt_id: String, generation: Option<i64>, replayed: bool) -> ApprovalPrompt {
    let choices = str_list(p.get("choices"));
    ApprovalPrompt {
        prompt_id,
        execution_generation: generation,
        command: str_field(p, "command"),
        description: str_field(p, "description"),
        choices: if choices.is_empty() { vec!["once".into(), "deny".into()] } else { choices },
        replayed,
    }
}

pub fn clarify_prompt(p: &Value, request_id: String, batch: bool, replayed: bool) -> ClarifyPrompt {
    ClarifyPrompt {
        questions: clarify_questions(p, &request_id),
        request_id,
        batch,
        answers: locked_answers(p),
        replayed,
    }
}

pub fn sudo_prompt(p: &Value, request_id: String, replayed: bool) -> SudoPrompt {
    SudoPrompt { request_id, command: str_field(p, "command"), replayed }
}

pub fn secret_prompt(p: &Value, request_id: String, replayed: bool) -> SecretPrompt {
    SecretPrompt { request_id, env_var: str_field(p, "env_var"), prompt: str_field(p, "prompt"), replayed }
}

/// Map a session event onto a [`SessionEvent`]. Prompt events (`approval.request`,
/// `clarify.request`, `*.settled`) are delivered by the connection, which deduplicates them;
/// `None` = nothing to tell the UI (an empty `message.delta` segment boundary, `thinking.delta`).
pub fn session_event(event: &GatewayEvent) -> Option<SessionEvent> {
    let p = &event.payload;
    Some(match event.event_type.as_str() {
        "message.start" => SessionEvent::MessageStart { turn_id: opt_str_field(p, "turn_id") },
        "message.delta" => {
            let text = p.get("text").and_then(Value::as_str).filter(|t| !t.is_empty())?;
            SessionEvent::MessageDelta { text: text.to_owned() }
        }
        "message.interim" => SessionEvent::MessageInterim {
            text: str_field(p, "text"),
            already_streamed: opt_bool(p, "already_streamed").unwrap_or(false),
        },
        "message.complete" => SessionEvent::MessageComplete {
            text: p.get("text").filter(|t| !t.is_null()).map(value_text),
            status: opt_str_field(p, "status"),
            reasoning: opt_str_field(p, "reasoning"),
            error: opt_str_field(p, "error").or_else(|| opt_str_field(p, "failure_reason")),
            recoverable: opt_bool(p, "recoverable"),
            failure_reason: opt_str_field(p, "failure_reason")
                .or_else(|| p.get("billing").filter(|b| b.is_object()).map(|_| "billing".into())),
            error_surface: p.get("error_surface").filter(|v| v.is_object()).map(|v| crate::ErrorSurface {
                layer: opt_str_field(v, "layer"),
                message: opt_str_field(v, "message"),
                code: opt_str_field(v, "code"),
                retryable: opt_bool(v, "retryable"),
                resets_at: opt_f64(v, "resets_at").map(|n| n.ceil() as i64),
                provider: opt_str_field(v, "provider_label").or_else(|| opt_str_field(v, "provider")),
                model: opt_str_field(v, "model"),
            }),
        },
        kind @ ("reasoning.delta" | "reasoning.available") => {
            let text = p.get("text").and_then(Value::as_str).filter(|t| !t.is_empty())?;
            let channel = if kind == "reasoning.available" { "available" } else { "reasoning" };
            SessionEvent::Reasoning { channel: channel.into(), text: text.to_owned() }
        }
        // The agent's live status line, not reasoning: the CLI's spinner (`"(⊙_⊙) formulating..."`,
        // `agent/turn_iteration_prep.py`), provider-wait notices, `""` to clear it
        // (`agent/status_output.py` `_emit_wait_notice`). A chat's Thinking row is always the word
        // and its seconds, so it never reaches the apps.
        "thinking.delta" => return None,
        "tool.generating" => SessionEvent::ToolGenerating { name: str_field(p, "name") },
        "tool.start" => SessionEvent::ToolStart {
            tool_id: str_field(p, "tool_id"),
            name: str_field(p, "name"),
            context: opt_str_field(p, "context"),
            arguments: match p.get("args") {
                Some(args @ Value::Object(_)) => args.to_string(),
                _ => opt_str_field(p, "args_text").unwrap_or_else(|| "{}".into()),
            },
            preview: opt_str_field(p, "preview"),
        },
        "tool.progress" => SessionEvent::ToolProgress {
            tool_id: str_field(p, "tool_id"),
            name: str_field(p, "name"),
            message: opt_str_field(p, "message"),
            percent: opt_f64(p, "percent").or_else(|| {
                let (done, total) = (opt_f64(p, "progress")?, opt_f64(p, "total")?);
                (total > 0.0).then(|| done / total * 100.0)
            }),
        },
        "tool.complete" => SessionEvent::ToolComplete {
            tool_id: str_field(p, "tool_id"),
            name: str_field(p, "name"),
            // The whole `result` (parsed JSON or text), as desktop renders it; `result_text` is only
            // the TUI's redacted 1 000-char verbose tail (`tool_progress.py:14-39,360`), kept as a
            // fallback for a payload without `result`.
            output: p
                .get("result")
                .filter(|r| !r.is_null())
                .map(value_text)
                .or_else(|| opt_str_field(p, "result_text"))
                .unwrap_or_default(),
            summary: opt_str_field(p, "summary"),
            inline_diff: opt_str_field(p, "inline_diff"),
            duration_s: opt_f64(p, "duration_s"),
            todos: todos(p.get("todos")),
        },
        "todo.updated" => SessionEvent::TodoUpdated { todos: todos(p.get("todos")).unwrap_or_default() },
        "status.update" => SessionEvent::Status { kind: str_field(p, "kind"), text: str_field(p, "text") },
        "session.title" => SessionEvent::Title { title: str_field(p, "title") },
        "session.usage" => SessionEvent::Usage { usage: usage(p) },
        "session.info" => SessionEvent::Info { info: info(p) },
        "session.replay_gap" => SessionEvent::ReplayGap,
        "notice" | "agent.print" | "review.summary" => {
            SessionEvent::Notice { level: event.event_type.clone(), text: opt_str_field(p, "message").unwrap_or_else(|| str_field(p, "text")) }
        }
        "notification.show" => SessionEvent::Notice {
            level: opt_str_field(p, "level").unwrap_or_else(|| "info".into()),
            text: str_field(p, "text"),
        },
        "error" => SessionEvent::Error { message: str_field(p, "message") },
        kind if kind.starts_with("subagent.") => SessionEvent::Subagent { event_type: kind.to_owned(), update: subagent_update(p) },
        "preview.open" => {
            let url = p.get("url").and_then(Value::as_str).map(str::trim).filter(|u| !u.is_empty())?;
            SessionEvent::PreviewOpen { url: url.to_owned(), label: str_field(p, "label") }
        }
        "preview.close" => SessionEvent::PreviewClose { url: str_field(p, "url").trim().to_owned() },
        // Desktop shows only an answer with text (`gateway-event/status.ts:183-185,252-254`).
        kind @ ("btw.complete" | "background.complete") => {
            let text = value_text(p.get("text").unwrap_or(&Value::Null)).trim().to_owned();
            if text.is_empty() {
                return None;
            }
            SessionEvent::SideTaskComplete {
                kind: kind.trim_end_matches(".complete").to_owned(),
                task_id: p.get("task_id").map(value_text).unwrap_or_default().trim().to_owned(),
                question: opt_str_field(p, "question").map(|q| q.trim().to_owned()).filter(|q| !q.is_empty()),
                text,
            }
        }
        "agent.terminal.output" => {
            let process_id = str_field(p, "process_id");
            if process_id.is_empty() {
                return None;
            }
            SessionEvent::AgentTerminalOutput {
                process_id,
                chunk: str_field(p, "chunk"),
            }
        }
        "terminal.close" => {
            let process_id = str_field(p, "process_id");
            if process_id.is_empty() {
                return None;
            }
            SessionEvent::TerminalClose { process_id }
        }
        other => SessionEvent::Other { event_type: other.to_owned(), payload_json: p.to_string() },
    })
}

fn opt_u32(v: &Value, key: &str) -> Option<u32> {
    v.get(key).and_then(Value::as_u64).map(|n| n.min(u64::from(u32::MAX)) as u32)
}

/// A `subagent.*` payload (contract `SubagentEventPayload`).
pub fn subagent_update(p: &Value) -> SubagentUpdate {
    SubagentUpdate {
        subagent_id: opt_str_field(p, "subagent_id"),
        parent_id: opt_str_field(p, "parent_id"),
        delegation_id: opt_str_field(p, "delegation_id"),
        child_session_id: opt_str_field(p, "child_session_id"),
        goal: str_field(p, "goal"),
        task_index: opt_u32(p, "task_index").unwrap_or(0),
        task_count: opt_u32(p, "task_count").unwrap_or(1),
        depth: opt_u32(p, "depth"),
        model: opt_str_field(p, "model"),
        status: opt_str_field(p, "status"),
        tool_name: opt_str_field(p, "tool_name"),
        tool_preview: opt_str_field(p, "tool_preview"),
        text: opt_str_field(p, "text"),
        summary: opt_str_field(p, "summary"),
        tool_count: opt_u32(p, "tool_count"),
        duration_seconds: opt_f64(p, "duration_seconds"),
        files_written: str_list(p.get("files_written")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(t: &str, p: Value) -> GatewayEvent {
        GatewayEvent::new(t, Some("s".into()), p)
    }

    #[test]
    fn a_stored_row_with_an_end_time_is_ended() {
        let rows = session_list(
            &json!({"sessions": [
                {"id": "old", "source": "telegram", "ended_at": 1_700_000_000.5},
                {"id": "new", "source": "telegram", "ended_at": null},
                {"id": "feed", "source": "telegram"},
            ]}),
            "default",
        );
        let ended: Vec<_> = rows.iter().map(|row| (row.session_id.as_str(), row.ended)).collect();
        assert_eq!(ended, [("old", true), ("new", false), ("feed", false)]);
    }

    #[test]
    fn turn_failure_surface_message() {
        let payload = json!({"status":"error", "error_surface":{
            "layer":"provider","code":"free_tier_rate_limited","message":"Visit https://example.invalid/account"
        }});
        let Some(SessionEvent::MessageComplete { error_surface, .. }) =
            session_event(&ev("message.complete", payload)) else { panic!() };
        let card = crate::turn_failure(None, error_surface, None, None);
        assert_eq!(card.body.as_deref(), Some("Visit <redacted>"));
    }

    #[test]
    fn turn_failure_frames() {
        for (payload, kind) in [
            (json!({"status":"error","billing":{"provider":"nous"},"error":"payment required"}), crate::TurnFailureKind::Billing),
            (json!({"status":"error","error":"provider failed","recoverable":true,
                "text":"Limit resets at 19:23 (in 1h 27m)", "error_surface":{"layer":"provider","code":"rate_limit",
                "retryable":false,"resets_at":1700000000.5,"provider_label":"Example","model":"Mini"}}), crate::TurnFailureKind::RateLimit),
        ] {
            let Some(SessionEvent::MessageComplete { text, error, error_surface, recoverable, failure_reason, .. }) =
                session_event(&ev("message.complete", payload)) else { panic!() };
            let card = crate::turn_failure(error, error_surface, failure_reason, text);
            assert_eq!(card.kind, kind);
            assert!(!card.retryable);
            if kind == crate::TurnFailureKind::RateLimit {
                assert_eq!(recoverable, Some(true));
                assert_eq!(card.resets_at, Some(1700000001));
                assert_eq!(card.body.as_deref(), Some("Example · Mini"));
            }
        }
    }

    #[test]
    fn maps_streaming_events() {
        assert_eq!(session_event(&ev("message.delta", json!({"text": "tok"}))), Some(SessionEvent::MessageDelta { text: "tok".into() }));
        assert_eq!(session_event(&ev("message.delta", json!({"text": null}))), None, "segment boundary");
        let Some(SessionEvent::ToolStart { name, tool_id, arguments, .. }) =
            session_event(&ev("tool.start", json!({"tool_id": "t1", "name": "shell", "args": {"cmd": "ls"}})))
        else {
            panic!()
        };
        assert_eq!((name.as_str(), tool_id.as_str()), ("shell", "t1"));
        assert_eq!(serde_json::from_str::<Value>(&arguments).unwrap(), json!({"cmd": "ls"}));
        assert!(matches!(
            session_event(&ev("tool.complete", json!({"tool_id": "t2", "name": "x", "result": {"ok": 1}, "inline_diff": "-a\n+b"}))),
            Some(SessionEvent::ToolComplete { output, inline_diff: Some(d), .. }) if output == r#"{"ok":1}"# && d == "-a\n+b"
        ));
        assert_eq!(
            session_event(&ev("tool.progress", json!({"tool_id": "t", "name": "n", "progress": 1, "total": 4}))),
            Some(SessionEvent::ToolProgress { tool_id: "t".into(), name: "n".into(), message: None, percent: Some(25.0) })
        );
        assert_eq!(session_event(&ev("thinking.delta", json!({"text": "(⊙_⊙) formulating..."}))), None);
        assert_eq!(session_event(&ev("thinking.delta", json!({"text": ""}))), None);
        assert_eq!(
            session_event(&ev("reasoning.delta", json!({"text": "r"}))),
            Some(SessionEvent::Reasoning { channel: "reasoning".into(), text: "r".into() })
        );
        assert_eq!(
            session_event(&ev("reasoning.available", json!({"text": "all"}))),
            Some(SessionEvent::Reasoning { channel: "available".into(), text: "all".into() })
        );
        assert_eq!(
            session_event(&ev("todo.updated", json!({"todos": [{"id": "1", "content": "a", "status": "completed"}, "b"]}))),
            Some(SessionEvent::TodoUpdated { todos: vec![
                TodoItem { id: "1".into(), content: "a".into(), status: "completed".into() },
                TodoItem { id: "1".into(), content: "b".into(), status: "pending".into() },
            ] })
        );
        assert!(matches!(
            session_event(&ev("session.usage", json!({"usage": {"input_tokens": 5}, "context_tokens": 9, "context_length": 100}))),
            Some(SessionEvent::Usage { usage: UsageInfo { input_tokens: Some(5), context_tokens: Some(9), context_length: Some(100), .. } })
        ));
        assert!(matches!(session_event(&ev("skin.changed", json!({}))), Some(SessionEvent::Other { event_type, .. }) if event_type == "skin.changed"));
    }

    #[test]
    fn subagent_and_preview_events_are_typed() {
        let p = json!({"goal": "Write tests", "task_count": 2, "task_index": 1, "subagent_id": "sa-1", "status": "running",
            "tool_name": "read_file", "tool_preview": "src/a.rs", "files_written": ["a.rs"], "duration_seconds": 1.5});
        let Some(SessionEvent::Subagent { event_type, update }) = session_event(&ev("subagent.tool", p)) else { panic!("not a subagent event") };
        assert_eq!(event_type, "subagent.tool");
        assert_eq!((update.subagent_id.as_deref(), update.task_index, update.task_count, update.tool_name.as_deref()), (Some("sa-1"), 1, 2, Some("read_file")));
        assert_eq!(update.files_written, vec!["a.rs".to_owned()]);
        assert_eq!(session_event(&ev("preview.open", json!({"url": " http://localhost:5173 ", "label": "App"}))),
            Some(SessionEvent::PreviewOpen { url: "http://localhost:5173".into(), label: "App".into() }));
        assert_eq!(session_event(&ev("preview.open", json!({"url": ""}))), None, "an open naming nothing is dropped");
        assert_eq!(session_event(&ev("preview.close", json!({}))), Some(SessionEvent::PreviewClose { url: String::new() }));
    }

    #[test]
    fn stored_session_rows_use_last_activity() {
        let rows = session_list(
            &json!({"scope": "stored", "sessions": [
                {"session_id": "a", "id": "a", "title": "Fix CI", "started_at": 100.5, "last_active_at": 300.0,
                 "message_count": 3, "running": true, "source": "gui"},
                {"session_id": "b", "id": "b", "title": null, "started_at": 0, "message_count": 0, "running": false},
                {"session_id": "c", "id": "c", "started_at": 200, "is_active": true},
            ]}),
            "work",
        );
        assert_eq!(rows[0].updated_at, Some(300));
        assert_eq!(rows[0].started_at, Some(100));
        assert!(rows[0].running);
        assert_eq!((rows[1].title.clone(), rows[1].updated_at, rows[1].profile.as_str()), (None, None, "work"));
        assert!(!rows[2].running, "REST's is_active is recent activity, not a running turn");
    }

    #[test]
    fn a_completed_command_carries_its_whole_result_not_the_verbose_tail() {
        let complete = session_event(&ev("tool.complete", json!({"tool_id": "t1", "name": "terminal",
            "args": {"command": "seq 1 3000"},
            "result": {"output": "1\n2\n3", "exit_code": 0, "error": null},
            "result_text": "[showing verbose tail; omitted 2990 lines / 14000 chars]\n2999\n3000"})));
        let Some(SessionEvent::ToolComplete { output, .. }) = complete else { panic!("{complete:?}") };
        let result: Value = serde_json::from_str(&output).unwrap();
        assert_eq!((result["output"].as_str(), result["exit_code"].as_i64()), (Some("1\n2\n3"), Some(0)));
        let only_text = session_event(&ev("tool.complete", json!({"tool_id": "t2", "name": "x", "result_text": "tail"})));
        assert!(matches!(only_text, Some(SessionEvent::ToolComplete { output, .. }) if output == "tail"));
        let start = session_event(&ev("tool.start", json!({"tool_id": "t1", "name": "terminal", "context": "seq 1 3000",
            "args": {"command": "seq 1 3000", "background": true}})));
        let Some(SessionEvent::ToolStart { arguments, context, .. }) = start else { panic!() };
        assert_eq!(serde_json::from_str::<Value>(&arguments).unwrap()["command"], "seq 1 3000");
        assert_eq!(context.as_deref(), Some("seq 1 3000"));
    }

    #[test]
    fn stored_tool_rows_take_their_calls_name_and_arguments_and_their_stored_diff() {
        // REST rows: the assistant's call names the tool; the tool row holds the whole result.
        let rows = json!([
            {"role": "assistant", "content": "", "tool_calls": [
                {"id": "c1", "function": {"name": "terminal", "arguments": "{\"command\": \"ls -la\", \"background\": false}"}}]},
            {"role": "tool", "tool_call_id": "c1", "content": "{\"output\": \"total 0\", \"exit_code\": 0}"},
            {"role": "tool", "tool_call_id": "c2", "tool_name": "patch", "content": "{\"success\": true}",
             "display_metadata": "{\"tool_result_metadata\": {\"inline_diff\": \"-a\\n+b\"}}"},
            // The socket's projection: name, context and args, no result.
            {"role": "tool", "name": "terminal", "context": "npm test", "tool_call_id": "c3", "args": {"command": "npm test"}},
        ]);
        let out = transcript(Some(&rows));
        let terminal = &out[1];
        assert_eq!((terminal.tool_name.as_deref(), terminal.text.as_str()), (Some("terminal"), "{\"output\": \"total 0\", \"exit_code\": 0}"));
        let args: Value = serde_json::from_str(terminal.tool_args.as_deref().unwrap()).unwrap();
        assert_eq!(args["command"], "ls -la");
        assert_eq!((out[2].tool_name.as_deref(), out[2].inline_diff.as_deref()), (Some("patch"), Some("-a\n+b")));
        assert_eq!((out[3].tool_context.as_deref(), out[3].text.as_str()), (Some("npm test"), ""));
        assert_eq!(out[0].tool_context, None, "only tool rows carry a tool context");
    }

    #[test]
    fn transcript_rows_flatten_parts() {
        let rows = transcript(Some(&json!([
            {"role": "user", "content": [{"type": "text", "text": "hi "}, {"type": "text", "text": "there"}]},
            {"role": "tool", "name": "shell", "content": "ok", "tool_call_id": "c1", "args": {"cmd": "ls"}},
            {"role": "assistant", "text": "done", "reasoning": "because", "row_id": 7},
        ])));
        assert_eq!(rows[0].text, "hi there");
        assert_eq!((rows[1].tool_name.as_deref(), rows[1].tool_call_id.as_deref()), (Some("shell"), Some("c1")));
        assert_eq!((rows[2].reasoning.as_deref(), rows[2].row_id), (Some("because"), Some(7)));
    }

    #[test]
    fn agent_terminal_output_and_close_are_typed_and_require_process_id() {
        assert_eq!(
            session_event(&ev("agent.terminal.output", json!({"process_id": "p1", "chunk": "hello\n"}))),
            Some(SessionEvent::AgentTerminalOutput {
                process_id: "p1".into(),
                chunk: "hello\n".into(),
            })
        );
        assert_eq!(session_event(&ev("agent.terminal.output", json!({"chunk": "orphan"}))), None);
        assert_eq!(
            session_event(&ev("terminal.close", json!({"process_id": "p1"}))),
            Some(SessionEvent::TerminalClose { process_id: "p1".into() })
        );
        assert_eq!(session_event(&ev("terminal.close", json!({}))), None);
    }
}
