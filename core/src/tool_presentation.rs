//! Presentation derived from a tool's arguments and result.

use std::{collections::HashMap, fmt::Write};

use serde_json::{value::RawValue, Map, Value};

use crate::composer::grapheme_starts;

pub const MAX_OUTPUT_CHARACTERS: usize = 64_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ToolKind {
    Shell,
    Code,
    Generic,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ToolPresentation {
    pub kind: ToolKind,
    pub title: String,
    pub command: Option<String>,
    pub code_language: Option<String>,
    pub output: Option<String>,
    pub stderr: Option<String>,
    pub full_output: Option<String>,
    pub full_stderr: Option<String>,
    pub omitted_characters: u64,
    pub exit_code: Option<i64>,
    pub error_text: Option<String>,
    pub background_process_id: Option<String>,
    pub arguments: String,
}

#[uniffi::export]
pub fn tool_presentation(
    name: String,
    arguments: String,
    context: Option<String>,
    output: Option<String>,
    running: bool,
) -> ToolPresentation {
    let args = object(&arguments).unwrap_or_default();
    let result = output.as_deref().and_then(object);
    let exit_code = output.as_deref().and_then(strict_exit_code);
    let context = context.as_deref().filter(|s| !s.is_empty());
    let (kind, command, code_language) = match name.as_str() {
        "terminal" => (
            ToolKind::Shell,
            string(&args, &["command"]).or(context),
            Some("sh"),
        ),
        "execute_code" => (
            ToolKind::Code,
            string(&args, &["code"]).or(context),
            Some(string(&args, &["language", "lang"]).unwrap_or("python")),
        ),
        _ => (ToolKind::Generic, None, None),
    };

    let (full_output, full_stderr) = match &result {
        Some(result) if kind != ToolKind::Generic => {
            let lines = result.get("lines").and_then(Value::as_array).map(|lines| {
                lines
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n")
            });
            let main = [string(result, &["output", "stdout"]), lines.as_deref()]
                .into_iter()
                .flatten()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            let stderr = string(result, &["stderr"])
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            ((!main.is_empty()).then_some(main), stderr)
        }
        _ => (
            output.filter(|s| !s.is_empty()).map(|raw| {
                if kind == ToolKind::Generic {
                    pretty_json(&raw)
                } else {
                    raw
                }
            }),
            None,
        ),
    };
    let (output, omitted_characters) = tail(full_output.as_deref());
    let (stderr, _) = tail(full_stderr.as_deref());
    let error_text = result
        .as_ref()
        .and_then(|r| failure(r, exit_code, full_output.is_some() || full_stderr.is_some()));
    let background_process_id = result
        .as_ref()
        .filter(|r| {
            name == "terminal"
                && (args.get("background").is_some_and(background_enabled)
                    || string(r, &["status"]) == Some("yielded_to_background"))
        })
        .and_then(|r| string(r, &["session_id"]))
        .map(str::to_owned);
    let title = match (kind, running) {
        (ToolKind::Shell, true) => "Running a command…",
        (ToolKind::Shell, false) if background_process_id.is_some() => {
            "Started a background command"
        }
        (ToolKind::Shell, false) => "Ran a command",
        (ToolKind::Code, true) => "Running code…",
        (ToolKind::Code, false) => "Ran code",
        (ToolKind::Generic, _) if name.is_empty() => "Tool",
        (ToolKind::Generic, _) => &name,
    };
    ToolPresentation {
        kind,
        title: title.into(),
        command: command.map(str::to_owned),
        code_language: code_language.map(str::to_owned),
        output,
        stderr,
        full_output,
        full_stderr,
        omitted_characters,
        exit_code,
        error_text,
        background_process_id,
        arguments: pretty_json(&arguments),
    }
}

/// Deprecated: the chat's one duration format is `format_duration` (rule R1: `0.8s`, not
/// `0.8 s` / `340 ms`). Kept until the desktop's tool card moves to it (its chat MR).
pub fn compact_duration(seconds: f64) -> String {
    let clamped = seconds.max(0.0);
    if clamped < 1.0 {
        return format!("{} ms", (clamped * 1000.0).round() as u64);
    }
    if clamped < 60.0 {
        return format!("{clamped:.1} s");
    }
    let seconds = clamped as u64;
    if seconds < 3600 {
        return format!("{}m {}s", seconds / 60, seconds % 60);
    }
    let minutes = seconds / 60;
    format!("{}h {}m", minutes / 60, minutes % 60)
}

fn strict_exit_code(text: &str) -> Option<i64> {
    // Decode the field as a raw JSON value to keep signed zero and reject booleans,
    // quoted numbers, decimals and exponents before converting to the signed range.
    let result: HashMap<String, &RawValue> = serde_json::from_str(text).ok()?;
    result.get("exit_code")?.get().parse().ok()
}

fn object(text: &str) -> Option<Map<String, Value>> {
    serde_json::from_str(text).ok()
}

fn string<'a>(object: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| object.get(*key).and_then(Value::as_str))
}

// Foundation bridges NSNumber's zero and one as Bool, except for the typed exit-code decoder.
fn boolean(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(flag) => Some(*flag),
        Value::Number(n) if n.as_f64() == Some(0.0) => Some(false),
        Value::Number(n) if n.as_f64() == Some(1.0) => Some(true),
        _ => None,
    }
}

fn background_enabled(value: &Value) -> bool {
    boolean(value).unwrap_or_else(|| {
        value
            .as_str()
            .is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "true" | "1" | "yes"))
    })
}

fn failure(
    result: &Map<String, Value>,
    exit_code: Option<i64>,
    has_output: bool,
) -> Option<String> {
    if let Some(error) = string(result, &["error"]).filter(|s| !s.trim().is_empty()) {
        return Some(error.into());
    }
    if ["success", "ok"]
        .iter()
        .any(|key| result.get(*key).and_then(boolean) == Some(false))
    {
        return Some(
            string(result, &["message", "summary"])
                .unwrap_or("The tool reported a failure.")
                .into(),
        );
    }
    exit_code
        .filter(|code| *code != 0 && !has_output)
        .map(|code| format!("Exited with code {code}."))
}

fn tail(text: Option<&str>) -> (Option<String>, u64) {
    let Some(text) = text else { return (None, 0) };
    let (start, omitted) = if text.len() <= MAX_OUTPUT_CHARACTERS {
        (0, 0)
    } else if text.is_ascii() && !text.contains('\r') {
        let omitted = text.len() - MAX_OUTPUT_CHARACTERS;
        (omitted, omitted)
    } else {
        let omitted = grapheme_starts(text)
            .count()
            .saturating_sub(MAX_OUTPUT_CHARACTERS);
        (
            grapheme_starts(text).nth(omitted).unwrap_or_default(),
            omitted,
        )
    };
    (Some(text[start..].into()), omitted as u64)
}

/// Foundation's object/array formatting uses two-space indentation, spaces around colons
/// and unescaped slashes. Scalars, plain text and malformed JSON are passed through.
fn pretty_json(text: &str) -> String {
    fn pretty(value: &Value, depth: usize, out: &mut String) {
        let indent = "  ".repeat(depth + 1);
        let close_indent = "  ".repeat(depth);
        match value {
            Value::Object(fields) => {
                out.push_str("{\n");
                let mut fields: Vec<_> = fields.iter().collect();
                fields.sort_by(|(left, _), (right, _)| compare_keys(left, right));
                for (index, (key, value)) in fields.into_iter().enumerate() {
                    if index > 0 {
                        out.push_str(",\n");
                    }
                    write!(out, "{indent}{} : ", Value::String(key.clone())).unwrap();
                    pretty(value, depth + 1, out);
                }
                write!(out, "\n{close_indent}}}").unwrap();
            }
            Value::Array(items) => {
                out.push_str("[\n");
                for (index, value) in items.iter().enumerate() {
                    if index > 0 {
                        out.push_str(",\n");
                    }
                    out.push_str(&indent);
                    pretty(value, depth + 1, out);
                }
                write!(out, "\n{close_indent}]").unwrap();
            }
            _ => write!(out, "{value}").unwrap(),
        }
    }
    match serde_json::from_str(text) {
        Ok(value @ (Value::Array(_) | Value::Object(_))) => {
            let mut out = String::new();
            pretty(&value, 0, &mut out);
            out
        }
        _ => text.into(),
    }
}

// Foundation sorts keys case-insensitively and treats runs of digits as numbers.
fn compare_keys(left: &str, right: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let a = left.to_lowercase();
    let b = right.to_lowercase();
    let (mut l, mut r) = (a.as_str(), b.as_str());
    while let (Some(x), Some(y)) = (l.chars().next(), r.chars().next()) {
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let x_end = l.bytes().take_while(u8::is_ascii_digit).count();
            let y_end = r.bytes().take_while(u8::is_ascii_digit).count();
            let x_number = l[..x_end].trim_start_matches('0');
            let y_number = r[..y_end].trim_start_matches('0');
            let order = x_number
                .len()
                .cmp(&y_number.len())
                .then_with(|| x_number.cmp(y_number));
            if order != Ordering::Equal {
                return order;
            }
            (l, r) = (&l[x_end..], &r[y_end..]);
        } else {
            if x != y {
                return x.cmp(&y);
            }
            (l, r) = (&l[x.len_utf8()..], &r[y.len_utf8()..]);
        }
    }
    l.is_empty()
        .cmp(&r.is_empty())
        .reverse()
        .then_with(|| left.cmp(right))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str, args: &str, output: Option<&str>) -> ToolPresentation {
        tool_presentation(
            name.into(),
            args.into(),
            None,
            output.map(str::to_owned),
            false,
        )
    }

    #[test]
    fn a_command_shows_what_ran_its_output_and_exit_code() {
        let ran = tool(
            "terminal",
            r#"{"command":"ls -la /srv/app","timeout":30}"#,
            Some(r#"{"output":"total 8\na.txt","exit_code":0,"error":null}"#),
        );
        assert_eq!(ran.kind, ToolKind::Shell);
        assert_eq!(ran.title, "Ran a command");
        assert_eq!(ran.command.as_deref(), Some("ls -la /srv/app"));
        assert_eq!(ran.output.as_deref(), Some("total 8\na.txt"));
        assert_eq!(ran.exit_code, Some(0));
        assert_eq!(ran.error_text, None);
        assert_eq!(ran.background_process_id, None);
        assert_eq!(
            ran.arguments,
            "{\n  \"command\" : \"ls -la /srv/app\",\n  \"timeout\" : 30\n}"
        );
        let grep = tool(
            "terminal",
            r#"{"command":"grep x f"}"#,
            Some(r#"{"output":"f: no match","exit_code":1}"#),
        );
        assert_eq!(grep.exit_code, Some(1));
        assert_eq!(grep.error_text, None);
        let failed = tool(
            "terminal",
            r#"{"command":"false"}"#,
            Some(r#"{"output":"","exit_code":2,"error":null}"#),
        );
        assert_eq!(failed.error_text.as_deref(), Some("Exited with code 2."));
        let refused = tool(
            "terminal",
            "{}",
            Some(r#"{"output":"","exit_code":-1,"error":"Command denied"}"#),
        );
        assert_eq!(refused.error_text.as_deref(), Some("Command denied"));
        assert_eq!(strict_exit_code(r#"{"exit_code":-0}"#), Some(0));
        for invalid in [
            "true",
            "false",
            "\"1\"",
            "1.0",
            "1e0",
            "1.5",
            "9223372036854775808",
            "null",
        ] {
            let result = format!(r#"{{"output":"x","exit_code":{invalid}}}"#);
            assert_eq!(tool("terminal", "{}", Some(&result)).exit_code, None);
        }
        let running = tool_presentation(
            "terminal".into(),
            r#"{"command":"npm test"}"#.into(),
            None,
            None,
            true,
        );
        assert_eq!(running.title, "Running a command…");
        assert_eq!(running.command.as_deref(), Some("npm test"));
        assert_eq!(running.output, None);
        let history = tool_presentation(
            "terminal".into(),
            "{}".into(),
            Some("make build".into()),
            None,
            false,
        );
        assert_eq!(history.command.as_deref(), Some("make build"));
    }

    #[test]
    fn code_and_background_processes_are_recognised() {
        let code = tool(
            "execute_code",
            r#"{"code":"print(1+1)"}"#,
            Some(r#"{"stdout":"2\n","stderr":"warn"}"#),
        );
        assert_eq!(code.kind, ToolKind::Code);
        assert_eq!(code.title, "Ran code");
        assert_eq!(code.command.as_deref(), Some("print(1+1)"));
        assert_eq!(code.code_language.as_deref(), Some("python"));
        assert_eq!(code.output.as_deref(), Some("2\n"));
        assert_eq!(code.stderr.as_deref(), Some("warn"));
        let spawned = tool(
            "terminal",
            r#"{"command":"npm run dev","background":true}"#,
            Some(
                r#"{"output":"Background process started","session_id":"proc_42","pid":7,"exit_code":0}"#,
            ),
        );
        assert_eq!(spawned.background_process_id.as_deref(), Some("proc_42"));
        assert_eq!(spawned.title, "Started a background command");
        let yielded = tool(
            "terminal",
            r#"{"command":"make all"}"#,
            Some(
                r#"{"output":"…","status":"yielded_to_background","session_id":"proc_7","exit_code":null}"#,
            ),
        );
        assert_eq!(yielded.background_process_id.as_deref(), Some("proc_7"));
        assert_eq!(
            tool(
                "process_manage",
                r#"{"session_id":"proc_42"}"#,
                Some(r#"{"session_id":"proc_42"}"#)
            )
            .background_process_id,
            None
        );
        let generic = tool(
            "web_search",
            r#"{"query":"swift"}"#,
            Some(r#"{"data":{"web":[]}}"#),
        );
        assert_eq!(generic.kind, ToolKind::Generic);
        assert!(generic.output.unwrap().contains("\"web\""));
    }

    #[test]
    fn a_long_output_shows_its_tail_and_copy_keeps_all() {
        let body = (1..=20_000)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let result = serde_json::json!({"output": body, "exit_code": 0}).to_string();
        let view = tool("terminal", r#"{"command":"seq"}"#, Some(&result));
        let output = view.output.unwrap();
        assert_eq!(output.len(), MAX_OUTPUT_CHARACTERS);
        assert!(output.ends_with("line 20000"));
        assert_eq!(
            view.omitted_characters,
            (body.len() - MAX_OUTPUT_CHARACTERS) as u64
        );
        assert_eq!(view.full_output.as_deref(), Some(body.as_str()));
    }

    #[test]
    fn a_long_stderr_shows_its_tail_and_copy_keeps_all() {
        let noise = "warning: deprecated\n".repeat(5_000);
        let result = serde_json::json!({"stdout": "ok", "stderr": noise}).to_string();
        let view = tool("execute_code", r#"{"code":"run()"}"#, Some(&result));
        assert_eq!(view.stderr.unwrap().len(), MAX_OUTPUT_CHARACTERS);
        assert_eq!(view.full_stderr.as_deref(), Some(noise.as_str()));
        let clusters = "👩‍💻".repeat(MAX_OUTPUT_CHARACTERS);
        assert_eq!(
            tail(Some(&format!("e\u{301}{clusters}"))),
            (Some(clusters), 1)
        );
    }

    #[test]
    fn optional_result_fields_follow_swifts_precedence() {
        let view = tool(
            "execute_code",
            r#"{"code":"","lang":"js"}"#,
            Some(
                r#"{"output":"","stdout":"ignored","lines":["a",1,"b"],"stderr":"no","success":false,"message":"failed","exit_code":3}"#,
            ),
        );
        assert_eq!(view.command.as_deref(), Some(""));
        assert_eq!(view.code_language.as_deref(), Some("js"));
        assert_eq!(view.output.as_deref(), Some("a\nb"));
        assert_eq!(view.stderr.as_deref(), Some("no"));
        assert_eq!(view.error_text.as_deref(), Some("failed"));
        assert_eq!(
            tool("terminal", "{}", Some("[1,2]")).output.as_deref(),
            Some("[1,2]")
        );
        assert_eq!(tool("", "4", Some("plain")).arguments, "4");
    }

    #[test]
    fn durations_follow_swift_thresholds() {
        for (seconds, expected) in [
            (-1.0, "0 ms"),
            (0.0005, "1 ms"),
            (0.9999, "1000 ms"),
            (1.25, "1.2 s"),
            (59.99, "60.0 s"),
            (60.99, "1m 0s"),
            (3661.0, "1h 1m"),
        ] {
            assert_eq!(compact_duration(seconds), expected);
        }
    }
}
