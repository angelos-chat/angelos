//! The fake owner's Phase 3 surface, modelled on the real handlers:
//!
//! * `process.list` / `kill` / `stop`, `subagent.list` / `tail` / `interrupt` / `steer`:
//!   `gateway/session_ancillary.py` (`read` 226, `kill_process` 294, `stop_processes` 410,
//!   `subagent_control` 38, `subagent_row` 592, `subagent_tail` 600, `process_snapshot` 636).
//! * `rollback.list` / `diff` / `restore` / `session_diff`: `gateway/session_tui_ops.py` `rollback`
//!   (205): the field sets of `_ROLLBACK_FIELDS` (196), `session_busy` for a whole-tree restore
//!   mid-turn (229), the 4 000-character diff cut (285), the transcript rewind (339).
//! * `/api/fs/*`: `hermes_cli/web_routers/files.py` (`fs_list` 1015, `fs_read_text` 1035,
//!   `fs_read_data_url` 1200, `fs_git_root` 1386, `fs_default_cwd` 1403).
//! * `/api/git/*`: `hermes_cli/web_routers/git.py` over `hermes_cli/web_git.py` (`repo_status` 203,
//!   `review_list` 252, `review_diff` 308, `review_stage` / `unstage` / `revert` 335-350).
//!
//! Every RPC result is checked against the contract's result schema, so the fake answers in the
//! real owner's shapes.

use std::collections::HashMap;

use serde_json::{json, Value};

use super::super::contract::contract;
use super::{refusal, FakeState, Reply};

/// One changed file of the fake repository.
#[derive(Debug, Clone, Default)]
pub struct FakeRepoFile {
    pub path: String,
    /// Porcelain status letter (`M`, `A`, `D`, `?`).
    pub status: String,
    pub staged: bool,
    pub added: u32,
    pub removed: u32,
    pub diff: String,
}

#[derive(Debug, Clone, Default)]
pub struct FakeRepo {
    pub root: String,
    pub branch: String,
    pub files: Vec<FakeRepoFile>,
}

/// Batch 9 git ship state held outside `FakeRepo` so existing repo fixtures keep compact literals.
#[derive(Debug, Clone, Default)]
pub struct FakeGitShip {
    pub gh_ready: bool,
    pub head_sha: String,
    pub pr_url: Option<String>,
    pub pr_state: Option<String>,
    pub pr_number: Option<u32>,
    pub prs: Vec<Value>,
    pub recent_commits: String,
}

/// `_FS_READDIR_HIDDEN` (`files.py:72`).
const HIDDEN: &[&str] = &[".git", ".hg", ".svn", ".cache", ".next", ".turbo", ".venv", "__pycache__", "build", "dist", "node_modules", "target", "venv"];
const TEXT_PREVIEW_MAX: usize = 512 * 1024;
const DATA_URL_MAX: usize = 16 * 1024 * 1024;

fn sensitive(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == ".env" || lower.starts_with(".env.") || lower == ".envrc" || lower == "auth.json" || lower == "config.yaml"
}

fn ext(path: &str) -> String {
    path.rsplit('/').next().and_then(|n| n.rsplit_once('.')).map(|(_, e)| format!(".{}", e.to_ascii_lowercase())).unwrap_or_default()
}

fn mime(path: &str) -> &'static str {
    match ext(path).as_str() {
        ".png" => "image/png",
        ".jpg" | ".jpeg" => "image/jpeg",
        ".gif" => "image/gif",
        ".svg" => "image/svg+xml",
        ".webp" => "image/webp",
        ".html" | ".htm" => "text/html",
        ".css" => "text/css",
        ".js" | ".mjs" => "text/javascript",
        ".pdf" => "application/pdf",
        ".md" => "text/markdown",
        ".txt" => "text/plain",
        ".rs" => "text/rust",
        ".json" => "application/json",
        _ => "application/octet-stream",
    }
}

fn language(path: &str) -> &'static str {
    match ext(path).as_str() {
        ".rs" => "rust",
        ".py" => "python",
        ".md" => "markdown",
        ".json" => "json",
        ".swift" => "text",
        ".ts" => "typescript",
        _ => "text",
    }
}

/// `_fs_looks_binary` (`files.py:157`).
fn looks_binary(data: &[u8]) -> bool {
    if data.is_empty() {
        return false;
    }
    if data.contains(&0) {
        return true;
    }
    let suspicious = data.iter().filter(|b| **b < 32 && ![9, 10, 13].contains(*b)).count();
    suspicious as f64 / data.len() as f64 > 0.12
}

fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8) | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

pub type HttpReply = (&'static str, &'static str, String);

pub(super) fn json_reply(status: &'static str, v: Value) -> HttpReply {
    (status, "application/json", v.to_string())
}

fn detail(status: &'static str, text: &str) -> HttpReply {
    json_reply(status, json!({"detail": text}))
}

impl FakeState {
    /// A Phase 3 RPC, or `None` when `method` is not one.
    pub(super) fn handle_workspace(&mut self, method: &str, p: &Value, attached: bool) -> Option<Option<Reply>> {
        if method == "subagent.roster" {
            let wanted_profile = p["profile"].as_str();
            let mut sids: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
            for sid in self.subagents.keys().chain(self.processes.keys()) {
                sids.insert(sid.clone());
            }
            let sessions: Vec<Value> = sids
                .into_iter()
                .filter_map(|sid| {
                    if let Some(target_profile) = wanted_profile {
                        let session_profile = self
                            .sessions
                            .get(&sid)
                            .map(|s| s.profile.as_str())
                            .unwrap_or("default");
                        if session_profile != target_profile {
                            return None;
                        }
                    }
                    let subagents = self
                        .subagents
                        .get(&sid)
                        .map(|rows| {
                            rows.iter()
                                .filter(|r| matches!(r["status"].as_str(), Some("running" | "queued")))
                                .count()
                        })
                        .unwrap_or(0);
                    let background = self
                        .processes
                        .get(&sid)
                        .map(|rows| {
                            rows.iter()
                                .filter(|r| r["status"].as_str() == Some("running"))
                                .count()
                        })
                        .unwrap_or(0);
                    if subagents == 0 && background == 0 {
                        return None;
                    }
                    Some(json!({
                        "session_id": sid,
                        "subagents": subagents,
                        "background": background,
                    }))
                })
                .collect();
            let result = json!({"sessions": sessions});
            let problems = contract().validate_result(method, &result);
            self.violations.extend(problems.into_iter().map(|e| format!("fake answer: {e}")));
            return Some(Some(Ok(result)));
        }
        const METHODS: &[&str] = &[
            "process.list", "process.kill", "process.stop", "subagent.list", "subagent.tail", "subagent.interrupt", "subagent.steer",
            "rollback.list", "rollback.diff", "rollback.restore", "rollback.session_diff",
        ];
        if !METHODS.contains(&method) {
            return None;
        }
        let sid = p["session_id"].as_str().unwrap_or_default().to_owned();
        // Ancillary reads and controls answer only for a live session (`authority.sessions`):
        // cold adoption belongs to `session.resume` (`session_ancillary.py:233`).
        if !self.sessions.contains_key(&sid) || !attached {
            return Some(Some(Err(refusal("not_found"))));
        }
        let reply = self.workspace_reply(method, &sid, p);
        if let Ok(result) = &reply {
            let problems = contract().validate_result(method, result);
            self.violations.extend(problems.into_iter().map(|e| format!("fake answer: {e}")));
        }
        Some(Some(reply))
    }

    fn workspace_reply(&mut self, method: &str, sid: &str, p: &Value) -> Reply {
        match method {
            "process.list" => Ok(json!({"processes": self.processes.get(sid).cloned().unwrap_or_default()})),
            "process.kill" => {
                let id = p["process_id"].clone();
                // Only a process THIS session owns; never `not_found` (`session_ancillary.py:303`).
                let Some(proc_) = self.processes.get_mut(sid).and_then(|rows| rows.iter_mut().find(|r| r["session_id"] == id)) else {
                    return Err(refusal("process_not_found"));
                };
                let status = if proc_["status"] == "running" { "killed" } else { "already_exited" };
                proc_["status"] = json!("exited");
                proc_["exit_code"] = json!(-15);
                proc_["completion_reason"] = json!("killed");
                Ok(json!({"status": status, "session_id": id, "command": proc_["command"], "exit_code": -15}))
            }
            "process.stop" => {
                let mut killed = 0;
                for row in self.processes.get_mut(sid).into_iter().flatten().filter(|r| r["status"] == "running") {
                    row["status"] = json!("exited");
                    row["exit_code"] = json!(-15);
                    killed += 1;
                }
                Ok(json!({"killed": killed, "delegations": 0}))
            }
            "subagent.list" => Ok(json!({"subagents": self.subagents.get(sid).cloned().unwrap_or_default(), "delegations": []})),
            "subagent.tail" => {
                let id = p["subagent_id"].as_str().unwrap_or_default().to_owned();
                let owned = self.subagents.get(sid).is_some_and(|rows| rows.iter().any(|r| r["subagent_id"] == id.as_str()));
                Ok(match self.subagent_tails.get(&id).filter(|_| owned) {
                    Some(text) => {
                        let start = text.len().saturating_sub(16384);
                        json!({"subagent_id": id, "available": true, "text": &text[start..], "truncated": text.len() > 16384})
                    }
                    None => json!({"subagent_id": id, "available": false, "text": "", "truncated": false}),
                })
            }
            "subagent.interrupt" | "subagent.steer" => {
                let id = p["subagent_id"].as_str().unwrap_or_default().to_owned();
                let row = self.subagents.get_mut(sid).and_then(|rows| rows.iter_mut().find(|r| r["subagent_id"] == id.as_str()));
                if method == "subagent.interrupt" {
                    let found = row.is_some_and(|r| {
                        r["status"] = json!("interrupted");
                        true
                    });
                    Ok(json!({"found": found, "subagent_id": id}))
                } else {
                    let queued = row.is_some_and(|r| r["accepting_steer"] == true);
                    Ok(json!({"status": if queued { "queued" } else { "rejected" }, "subagent_id": id, "text": p["text"]}))
                }
            }
            "rollback.list" => {
                if self.checkpoints_disabled {
                    return Ok(json!({"enabled": false, "checkpoints": []}));
                }
                let rows: Vec<Value> = self
                    .checkpoints
                    .get(sid)
                    .into_iter()
                    .flatten()
                    .map(|c| json!({"hash": c["hash"], "timestamp": c["timestamp"], "message": c["message"]}))
                    .collect();
                Ok(json!({"enabled": true, "checkpoints": rows}))
            }
            "rollback.diff" => {
                let hash = p["hash"].as_str().unwrap_or_default();
                let Some(cp) = self.checkpoint(sid, hash) else { return Err(refusal("invalid_checkpoint")) };
                let diff: String = cp["_diff"].as_str().unwrap_or_default().chars().take(4000).collect();
                Ok(json!({"stat": cp["_stat"], "diff": diff}))
            }
            "rollback.restore" => {
                let hash = p["hash"].as_str().unwrap_or_default().to_owned();
                let file = p["file_path"].as_str().filter(|f| !f.is_empty()).map(str::to_owned);
                if file.is_none() && self.sessions[sid].running {
                    return Err(refusal("session_busy"));
                }
                let Some(cp) = self.checkpoint(sid, &hash) else {
                    return Ok(json!({"success": false, "error": format!("Checkpoint {hash} not found")}));
                };
                let short: String = cp["hash"].as_str().unwrap_or_default().chars().take(8).collect();
                let mut result = json!({"success": true, "restored_to": short, "reason": cp["message"], "directory": "/srv/app"});
                if let Some(file) = file {
                    result["file"] = json!(file);
                    return Ok(result);
                }
                result["restored_files"] = cp["_files"].clone();
                result["skipped_user_edits"] = if p["all"] == true { json!([]) } else { cp["_user_edits"].clone() };
                self.restores.push(p.clone());
                // The owner rewinds the newest user turn through its fenced `rewind` (`_rewind_last_turn`).
                let s = self.sessions.get_mut(sid).unwrap();
                let removed = match s.messages.iter().rposition(|m| m["role"] == "user") {
                    Some(at) => {
                        s.messages.truncate(at);
                        s.revision += 1;
                        1
                    }
                    None => 0,
                };
                result["history_removed"] = json!(removed);
                Ok(result)
            }
            "rollback.session_diff" => {
                if self.checkpoints_disabled {
                    return Ok(json!({"enabled": false}));
                }
                let diff = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\n+new\n";
                Ok(json!({"enabled": true, "success": true, "stat": " a.txt | 2 +-", "diff": diff, "diff_lines": 6, "empty": false}))
            }
            _ => unreachable!(),
        }
    }

    /// A checkpoint by full or short hash, or by its 1-based list number (`_resolve_checkpoint_hash`).
    fn checkpoint(&self, sid: &str, hash: &str) -> Option<Value> {
        let rows = self.checkpoints.get(sid)?;
        if let Ok(n) = hash.parse::<usize>() {
            if n >= 1 && n <= rows.len() && hash.len() < 4 {
                return rows.get(n - 1).cloned();
            }
        }
        rows.iter().find(|c| c["hash"].as_str().is_some_and(|h| h.starts_with(hash))).cloned()
    }

    /// `path` with every symlink on it followed (`Path.resolve`, `web_server_files.py:36`): a link
    /// may name a file, or a folder some of the path lies under.
    fn resolve(&self, path: &str) -> String {
        let mut path = path.to_owned();
        for _ in 0..8 {
            let hit = self
                .links
                .iter()
                .filter(|(link, _)| path == **link || path.starts_with(&format!("{link}/")))
                .max_by_key(|(link, _)| link.len());
            let Some((link, target)) = hit else { break };
            path = format!("{target}{}", &path[link.len()..]);
        }
        path
    }

    fn is_dir(&self, path: &str) -> bool {
        self.dirs.contains(path) || self.files.keys().any(|f| f.starts_with(&format!("{}/", path.trim_end_matches('/'))))
    }

    /// `/api/fs/*` and `/api/git/*`.
    pub(super) fn rest_workspace(&mut self, verb: &str, route: &str, query: &HashMap<String, String>, body: &Value) -> Option<HttpReply> {
        if self.disabled_rest_routes.contains(route) {
            return Some(detail("404 Not Found", "No such API endpoint"));
        }
        let path = query.get("path").cloned().unwrap_or_default();
        Some(match (verb, route) {
            ("GET", "/api/fs/default-cwd") => json_reply("200 OK", json!({"cwd": self.default_cwd, "branch": "main"})),
            ("GET", "/api/fs/list") => {
                if path.is_empty() {
                    return Some(detail("400 Bad Request", "Path is required"));
                }
                // The folder is resolved, and entries are named under the resolved folder
                // (`files.py:1023` → `Path.resolve`; `:1008` `str(target / entry.name)`).
                let path = self.resolve(&path);
                if self.files.contains_key(&path) {
                    return Some(json_reply("200 OK", json!({"entries": [], "error": "ENOTDIR"})));
                }
                if !self.is_dir(&path) {
                    return Some(json_reply("200 OK", json!({"entries": [], "error": "ENOENT"})));
                }
                let prefix = format!("{}/", path.trim_end_matches('/'));
                let mut names: HashMap<String, bool> = HashMap::new();
                // Links list as files: `entry.is_dir(follow_symlinks=False)` (`files.py:1009`).
                for candidate in self.files.keys().chain(self.dirs.iter()).chain(self.links.keys()) {
                    if let Some(rest) = candidate.strip_prefix(&prefix) {
                        let (name, deeper) = match rest.split_once('/') {
                            Some((name, _)) => (name, true),
                            None => (rest, self.dirs.contains(candidate)),
                        };
                        if !name.is_empty() {
                            *names.entry(name.to_owned()).or_default() |= deeper;
                        }
                    }
                }
                let mut entries: Vec<Value> = names
                    .into_iter()
                    .filter(|(name, _)| !HIDDEN.contains(&name.as_str()) && !sensitive(name))
                    .map(|(name, dir)| json!({"name": name, "path": format!("{prefix}{name}"), "isDirectory": dir}))
                    .collect();
                entries.sort_by_key(|e| (e["isDirectory"] != true, e["name"].as_str().unwrap().to_lowercase()));
                json_reply("200 OK", json!({"entries": entries}))
            }
            ("GET", "/api/fs/stat") | ("GET", "/api/fs/read-text") | ("GET", "/api/fs/read-data-url") | ("GET", "/api/fs/download") => {
                if let Some(sid) = query.get("session_id") {
                    if !self.sessions.contains_key(sid) {
                        return Some(detail("404 Not Found", "Session not found"));
                    }
                }
                // A symlink is followed and the resolved path answered (`files.py:1080`, `Path.resolve`
                // in `web_server_files.py:36`).
                let mut path = self.resolve(&path);
                if let Some(mount) = query.get("session_id").and_then(|sid| self.sandboxes.get(sid)) {
                    if let Some(rest) = path.strip_prefix("/workspace").filter(|r| r.is_empty() || r.starts_with('/')) {
                        if !self.files.contains_key(&path) {
                            path = self.resolve(&format!("{mount}{rest}"));
                        }
                    }
                }
                if self.is_dir(&path) && !self.files.contains_key(&path) {
                    return Some(detail("400 Bad Request", "Path points to a directory"));
                }
                let Some(data) = self.files.get(&path).cloned() else { return Some(detail("404 Not Found", "File not found")) };
                if sensitive(path.rsplit('/').next().unwrap_or_default()) {
                    return Some(detail("403 Forbidden", "Access to sensitive files is not allowed"));
                }
                if route.ends_with("/stat") {
                    use std::hash::{DefaultHasher, Hash, Hasher};
                    let mut h = DefaultHasher::new();
                    path.hash(&mut h);
                    data.len().hash(&mut h);
                    data.hash(&mut h);
                    let stamp = format!("{:016x}-{}", h.finish(), data.len());
                    let body = if self.omit_stat_mtime {
                        json!({"path": path, "size": data.len(), "stamp": stamp})
                    } else {
                        json!({"path": path, "size": data.len(), "stamp": stamp, "mtimeMs": 1_700_000_000_000.0})
                    };
                    return Some(json_reply("200 OK", body));
                }
                if route.ends_with("download") {
                    // The file as is, any size (`files.py:1356`, a `FileResponse`). The fake's bodies
                    // are text, so tests download UTF-8 files.
                    return Some(("200 OK", "application/octet-stream", String::from_utf8_lossy(&data).into_owned()));
                }
                if route.ends_with("read-text") {
                    let head = &data[..data.len().min(TEXT_PREVIEW_MAX)];
                    json_reply("200 OK", json!({"binary": looks_binary(&head[..head.len().min(4096)]), "byteSize": data.len(),
                        "language": language(&path), "mimeType": mime(&path), "path": path,
                        "text": String::from_utf8_lossy(head), "truncated": data.len() > TEXT_PREVIEW_MAX}))
                } else {
                    if data.len() > DATA_URL_MAX {
                        return Some(detail("413 Payload Too Large", "File too large"));
                    }
                    json_reply("200 OK", json!({"dataUrl": format!("data:{};base64,{}", mime(&path), base64(&data))}))
                }
            }
            ("GET", "/api/fs/git-root") => {
                let root = self.repo.as_ref().map(|r| r.root.clone()).filter(|r| path == *r || path.starts_with(&format!("{r}/")));
                json_reply("200 OK", json!({"root": root}))
            }
            ("POST", "/api/fs/write-text") => {
                if let Some(sid) = body["session_id"].as_str() {
                    if !self.sessions.contains_key(sid) {
                        return Some(detail("404 Not Found", "Session not found"));
                    }
                }
                let raw_path = body["path"].as_str().unwrap_or_default();
                let mut target = self.resolve(raw_path);
                if let Some(sid) = body["session_id"].as_str() {
                    if let Some(rest) = raw_path.strip_prefix("/workspace").filter(|r| r.is_empty() || r.starts_with('/')) {
                        if let Some(mount) = self.sandboxes.get(sid) {
                            target = self.resolve(&format!("{mount}{rest}"));
                        } else if !self.files.contains_key(&target) {
                            return Some(detail("409 Conflict", "Session sandbox unavailable"));
                        }
                    }
                }
                if sensitive(target.rsplit('/').next().unwrap_or_default()) {
                    return Some(detail("403 Forbidden", "Access to sensitive files is not allowed"));
                }
                if self.is_dir(&target) && !self.files.contains_key(&target) {
                    return Some(detail("400 Bad Request", "Path points to a directory"));
                }
                let text = body["content"].as_str().unwrap_or_default();
                if text.len() > 8 * 1024 * 1024 {
                    return Some(detail("413 Payload Too Large", "Content too large"));
                }
                let bytes = text.as_bytes().to_vec();
                let size = bytes.len();
                self.files.insert(target.clone(), bytes);
                json_reply("200 OK", json!({"ok": true, "path": target, "byteSize": size}))
            }
            (_, r) if r.starts_with("/api/git/") => return self.rest_git(verb, r, &path, query, body),
            _ => return None,
        })
    }

    fn rest_git(&mut self, verb: &str, route: &str, query_path: &str, query: &HashMap<String, String>, body: &Value) -> Option<HttpReply> {
        let repo_path = if verb == "POST" { body["path"].as_str().unwrap_or_default().to_owned() } else { query_path.to_owned() };
        let Some(repo) = self.repo.as_mut().filter(|r| repo_path == r.root || repo_path.starts_with(&format!("{}/", r.root))) else {
            // Outside a repository: status is `null`, lists are empty (`web_git.py:203/252`).
            return Some(match route {
                "/api/git/status" => json_reply("200 OK", Value::Null),
                "/api/git/review/list" => json_reply("200 OK", json!({"files": [], "base": null})),
                "/api/git/review/diff" => json_reply("200 OK", json!({"diff": ""})),
                _ => detail("400 Bad Request", "not a git repository"),
            });
        };
        Some(match (verb, route) {
            ("GET", "/api/git/status") => {
                let files: Vec<Value> = repo
                    .files
                    .iter()
                    .map(|f| json!({"path": f.path, "staged": f.staged && f.status != "?", "unstaged": !f.staged || f.status == "?",
                        "untracked": f.status == "?", "conflicted": f.status == "U"}))
                    .collect();
                let count = |key: &str| files.iter().filter(|f| f[key] == true).count();
                json_reply("200 OK", json!({"branch": repo.branch, "defaultBranch": "main", "detached": false, "ahead": 1, "behind": 0,
                    "staged": count("staged"), "unstaged": count("unstaged"), "untracked": count("untracked"), "conflicted": count("conflicted"),
                    "changed": files.len(), "added": repo.files.iter().map(|f| f.added).sum::<u32>(),
                    "removed": repo.files.iter().map(|f| f.removed).sum::<u32>(), "files": files}))
            }
            ("GET", "/api/git/review/list") => {
                let scope = query.get("scope").map(String::as_str).unwrap_or("uncommitted");
                if !matches!(scope, "uncommitted" | "branch" | "lastTurn") {
                    return Some(detail("400 Bad Request", "unknown scope"));
                }
                let mut files: Vec<Value> = repo
                    .files
                    .iter()
                    .map(|f| json!({"path": f.path, "added": f.added, "removed": f.removed, "status": f.status, "staged": f.staged}))
                    .collect();
                files.sort_by_key(|f| f["path"].as_str().unwrap().to_owned());
                json_reply("200 OK", json!({"files": files, "base": if scope == "branch" { json!("abc1234") } else { Value::Null }}))
            }
            ("GET", "/api/git/review/diff") => {
                let raw = query.get("file").cloned().unwrap_or_default();
                if raw.starts_with('/') || raw.split('/').any(|s| s == "..") {
                    return Some(detail("403 Forbidden", "Path is outside the managed read boundary"));
                }
                let sub = repo_path.strip_prefix(&repo.root).unwrap_or_default().trim_start_matches('/');
                let file = if sub.is_empty() { raw } else { format!("{sub}/{raw}") };
                let staged = query.get("staged").map(String::as_str) == Some("true");
                let diff = repo.files.iter().find(|f| f.path == file && f.staged == staged).map(|f| f.diff.clone()).unwrap_or_default();
                json_reply("200 OK", json!({"diff": diff}))
            }
            ("POST", r @ ("/api/git/review/stage" | "/api/git/review/unstage" | "/api/git/review/revert")) => {
                let sub = repo_path.strip_prefix(&repo.root).unwrap_or_default().trim_start_matches('/').to_owned();
                self_git_op(repo, r, &sub, body["file"].as_str());
                self.git_ops.push((r.to_owned(), body.clone()));
                json_reply("200 OK", json!({"ok": true}))
            }
            ("GET", "/api/git/review/ship-info") => {
                let pr = self.git_ship.pr_url.as_ref().map(|url| {
                    json!({
                        "url": url,
                        "state": self.git_ship.pr_state.as_deref().unwrap_or("OPEN"),
                        "number": self.git_ship.pr_number.unwrap_or(1),
                    })
                });
                json_reply("200 OK", json!({"ghReady": self.git_ship.gh_ready, "pr": pr}))
            }
            ("GET", "/api/git/review/commit-context") => {
                let diff = repo.files.iter().map(|f| f.diff.as_str()).collect::<Vec<_>>().join("\n");
                json_reply("200 OK", json!({"diff": diff, "recent": self.git_ship.recent_commits}))
            }
            ("GET", "/api/git/review/rev-parse") => {
                let sha = if self.git_ship.head_sha.is_empty() { "deadbeef1234" } else { self.git_ship.head_sha.as_str() };
                json_reply("200 OK", json!({"sha": sha}))
            }
            ("POST", "/api/git/review/commit") => {
                let msg = body["message"].as_str().unwrap_or_default().trim();
                if msg.is_empty() {
                    return Some(detail("400 Bad Request", "git commit failed"));
                }
                repo.files.clear();
                self.git_ops.push(("/api/git/review/commit".to_owned(), body.clone()));
                json_reply("200 OK", json!({"ok": true}))
            }
            ("POST", "/api/git/review/push") => {
                self.git_ops.push(("/api/git/review/push".to_owned(), body.clone()));
                json_reply("200 OK", json!({"ok": true}))
            }
            ("POST", "/api/git/review/create-pr") => {
                let branch = repo.branch.clone();
                self.git_ops.push(("/api/git/review/create-pr".to_owned(), body.clone()));
                if !self.git_ship.gh_ready {
                    return Some(detail("400 Bad Request", "gh pr create failed: is gh installed and authenticated?"));
                }
                let url = self
                    .git_ship
                    .pr_url
                    .get_or_insert_with(|| format!("https://github.com/org/repo/pull/{}", self.git_ship.pr_number.unwrap_or(42)))
                    .clone();
                if self.git_ship.pr_number.is_none() {
                    self.git_ship.pr_number = Some(42);
                }
                self.git_ship.pr_state.get_or_insert_with(|| "OPEN".into());
                if !self.git_ship.prs.iter().any(|p| p["url"] == url) {
                    self.git_ship.prs.push(json!({
                        "branch": branch,
                        "draft": false,
                        "number": self.git_ship.pr_number.unwrap_or(42),
                        "state": "open",
                        "title": "Ship changes",
                        "url": url,
                    }));
                }
                json_reply("200 OK", json!({"url": url}))
            }
            ("POST", "/api/git/review/pr-list") => {
                let branches: std::collections::HashSet<&str> = body["branches"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str())
                    .collect();
                let numbers: std::collections::HashSet<u64> = body["numbers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_u64())
                    .collect();
                let prs: Vec<Value> = self
                    .git_ship
                    .prs
                    .iter()
                    .filter(|p| {
                        branches.contains(p["branch"].as_str().unwrap_or_default())
                            || p["number"].as_u64().is_some_and(|n| numbers.contains(&n))
                    })
                    .cloned()
                    .collect();
                json_reply("200 OK", json!({"ghReady": self.git_ship.gh_ready, "prs": prs}))
            }
            _ => detail("404 Not Found", "No such API endpoint"),
        })
    }
}

/// `review_stage` / `review_unstage` / `review_revert`: one file (resolved relative to `cwd` as
/// `git.py:136` `_fs_path(file, cwd=cwd)` does), or every change under `cwd` with `file: null`.
fn self_git_op(repo: &mut FakeRepo, route: &str, sub: &str, file: Option<&str>) {
    let resolved = file.map(|f| if sub.is_empty() { f.to_owned() } else { format!("{sub}/{f}") });
    let hit = |f: &FakeRepoFile| match &resolved {
        Some(p) => f.path == *p,
        None => sub.is_empty() || f.path.starts_with(&format!("{sub}/")),
    };
    match route.rsplit('/').next() {
        Some("stage") => repo.files.iter_mut().filter(|f| hit(f)).for_each(|f| f.staged = true),
        Some("unstage") => repo.files.iter_mut().filter(|f| hit(f)).for_each(|f| f.staged = false),
        _ => repo.files.retain(|f| !hit(f)),
    }
}
