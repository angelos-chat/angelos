//! Phase 3 workspace: the right rail's Files / Review panes over the gateway's own REST API
//! (`/api/fs/*`, `/api/git/*`, `hermes_cli/web_routers/files.py` and `git.py`), and the session's
//! processes, subagents and checkpoints over the canonical owner (`process.*`, `subagent.*`,
//! `rollback.*`; `gateway/session_ancillary.py`, `gateway/session_tui_ops.py`).
//!
//! Every path the client sends is confined here first: a Files read must sit inside the root the
//! pane was opened on (the session's working directory on the gateway host), and a Review file is
//! a relative path inside its repository. `..` segments, NUL and relative roots are refused before
//! any request leaves; the server applies its own guards (`_fs_path`, `_hosted_fs_read_guard`) on
//! top. Nothing here ever reads the Mac's own filesystem.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use crate::client::{params, with_profile, HermesClient};
use crate::composer::grapheme_starts;
use crate::cron_jobs::conversation_sessions;
use crate::error::{HermesError, Result};
use crate::models::{ProfileSessions, ProjectNode, ProjectSessionsPage, ProjectTree, SessionSummary};
use crate::protocol::{opt_str_field, str_field, str_list};

/// `_FS_TEXT_PREVIEW_MAX_BYTES` (`files.py:126`): what `read-text` returns at most. The JSON
/// escaping of that text can grow it up to six times, so the response cap leaves room for that.
pub const FS_TEXT_PREVIEW_MAX_BYTES: u64 = 512 * 1024;
const FS_TEXT_RESPONSE_MAX_BYTES: usize = 4 * 1024 * 1024;
/// `_FS_TEXT_WRITE_MAX_BYTES` (`files.py:129`): largest UTF-8 edit `POST /api/fs/write-text` accepts.
pub const FS_TEXT_WRITE_MAX_BYTES: usize = 8 * 1024 * 1024;
/// `_FS_DATA_URL_MAX_BYTES` = `WEBAPP_ATTACHMENT_MAX_BYTES` (`web_server.py:663`,
/// `hermes_constants.py:29`): the largest file `read-data-url` encodes. Base64 adds a third.
pub const FS_DATA_URL_MAX_BYTES: u64 = 16 * 1024 * 1024;
const FS_DATA_RESPONSE_MAX_BYTES: usize = 23 * 1024 * 1024;
/// `/api/fs/stat` returns only `{path, size, stamp, mtimeMs?}` (`files.py:1603`).
const FS_STAT_RESPONSE_MAX_BYTES: usize = 64 * 1024;
/// Listings, git status and review lists are small; a diff is one file's.
const SMALL_RESPONSE_MAX_BYTES: usize = 8 * 1024 * 1024;
/// One transcript page of the artifact scan: desktop's `MAX_ARTIFACT_MESSAGE_PAGE_JSON_CHARS`
/// (`artifact-utils.ts:32`).
const ARTIFACT_PAGE_MAX_BYTES: usize = 32 * 1024 * 1024;
/// Desktop's `ARTIFACT_MESSAGE_PAGE_SIZE` (`artifact-utils.ts:31`).
const ARTIFACT_PAGE_SIZE: u32 = 100;
/// Pages the artifact scan reads at most (desktop reads every page; the cap keeps a huge
/// session from pinning the app, and the result says when it stopped early).
const ARTIFACT_MAX_PAGES: u32 = 50;

// MARK: - Records

/// One `/api/fs/list` entry (`files.py:1000` `_fs_list_entries`). `path` is the listed folder
/// joined with `name`, so it stays inside the pane's root.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    pub is_directory: bool,
}

/// A folder's entries: folders first, then by name (the server's order). `error` is the
/// server's errno word (`ENOENT`, `ENOTDIR`, `EACCES`, …) when it could not list the folder.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct FsListing {
    pub path: String,
    pub entries: Vec<FsEntry>,
    pub error: Option<String>,
}

/// `/api/fs/read-text` (`files.py:1035`): at most 512 KB of the file as UTF-8 (`truncated` when
/// the file is longer), its language for highlighting, and whether it looks binary.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct FsTextFile {
    pub path: String,
    pub text: String,
    pub language: String,
    pub mime_type: String,
    pub byte_size: u64,
    pub truncated: bool,
    pub binary: bool,
}

/// An image read through `/api/fs/read-data-url` (`files.py:1200`), decoded.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct FsImage {
    pub path: String,
    pub mime_type: String,
    pub data: Vec<u8>,
}

/// `POST /api/fs/write-text` (`files.py:1085`): saved path and UTF-8 byte count.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct FsWriteOutcome {
    pub ok: bool,
    pub path: String,
    pub byte_size: u64,
}

/// `GET /api/fs/stat` (`files.py:1603`): lightweight change metadata without reading bytes.
/// SSH-backed gateway responses omit `mtime_ms`, so callers compare `stamp`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct FsStat {
    pub path: String,
    pub size: u64,
    pub stamp: String,
    pub mtime_ms: Option<f64>,
}

/// Whether `err` indicates that the connected gateway does not expose `GET /api/fs/stat`
/// (older gateway returning HTTP 404 "No such API endpoint"/"Not Found" or HTTP 405).
pub fn is_fs_stat_unsupported(err: &HermesError) -> bool {
    match err {
        HermesError::Rpc { code: 405, .. } => true,
        HermesError::Rpc { code: 404, message } => {
            let lower = message.trim().to_ascii_lowercase();
            lower == "not found" || lower.contains("no such api endpoint") || lower.contains("unknown route")
        }
        _ => false,
    }
}

/// Active pull request summary returned inside `GET /api/git/review/ship-info` (`web_git.py:479`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GitShipPrRef {
    pub url: String,
    pub state: Option<String>,
    pub number: Option<u32>,
}

/// `GET /api/git/review/ship-info` (`web_git.py:479`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GitShipInfo {
    pub gh_ready: bool,
    pub pr: Option<GitShipPrRef>,
}

/// `GET /api/git/review/commit-context` (`web_git.py:420`): diff of what will commit + recent subjects.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GitCommitContext {
    pub diff: String,
    pub recent: String,
}

/// One PR returned by `POST /api/git/review/pr-list` (`web_git.py:510` `_pr_payload`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GitPullRequest {
    pub branch: String,
    pub draft: bool,
    pub number: u32,
    pub state: String,
    pub title: String,
    pub url: String,
}

/// `POST /api/git/review/pr-list` (`web_git.py:526`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GitPrListOutcome {
    pub gh_ready: bool,
    pub prs: Vec<GitPullRequest>,
}

/// `/api/fs/default-cwd` (`files.py:1403`): where a profile's new sessions start, and its branch.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DefaultCwd {
    pub cwd: String,
    pub branch: String,
}

/// One row of `/api/git/status` (`web_git.py:186` `_classify`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GitStatusFile {
    pub path: String,
    pub staged: bool,
    pub unstaged: bool,
    pub untracked: bool,
    pub conflicted: bool,
}

/// `/api/git/status` (`web_git.py:203` `repo_status`); the route answers `null` outside a repo.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GitRepoStatus {
    pub branch: Option<String>,
    pub default_branch: Option<String>,
    pub detached: bool,
    pub ahead: u32,
    pub behind: u32,
    pub staged: u32,
    pub unstaged: u32,
    pub untracked: u32,
    pub conflicted: u32,
    pub changed: u32,
    pub added: u32,
    pub removed: u32,
    pub files: Vec<GitStatusFile>,
}

/// One changed file of `/api/git/review/list` (`web_git.py:252` `review_list`): a status letter
/// (`M`, `A`, `D`, `R`, `?`, `U`), its +/- counts and whether its change is staged.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ReviewFile {
    pub path: String,
    pub added: u32,
    pub removed: u32,
    pub status: String,
    pub staged: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ReviewList {
    pub files: Vec<ReviewFile>,
    /// The merge base of the `branch` scope; `None` for `uncommitted`.
    pub base: Option<String>,
}

/// One background process of the session (`session_ancillary.py:636` `process_snapshot`).
/// The owner calls the process id `session_id`; here it is `process_id`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct GatewayProcess {
    pub process_id: String,
    pub command: String,
    /// `running` or `exited`.
    pub status: String,
    pub exit_code: Option<i64>,
    pub started_epoch: Option<f64>,
    pub exited_at: Option<f64>,
    pub completion_reason: Option<String>,
    /// The last 32 KB of its output.
    pub output_tail: String,
}

/// `process.kill` (`tools/process_registry.py::kill_process`; contract `ProcessKillResult`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ProcessKillOutcome {
    /// `killed`, `already_exited`, `not_found` or `error`.
    pub status: String,
    pub exit_code: Option<i64>,
    pub error: Option<String>,
}

/// `process.stop` (`session_ancillary.py:410`): processes stopped and async delegations interrupted.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ProcessStopOutcome {
    pub killed: u32,
    pub delegations: u32,
}

/// One live child of `subagent.list` (`session_ancillary.py:592` `subagent_row`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SubagentInfo {
    pub subagent_id: String,
    pub parent_id: Option<String>,
    pub depth: Option<u32>,
    pub goal: String,
    pub delegation_id: Option<String>,
    pub model: Option<String>,
    /// Unix seconds.
    pub started_at: Option<f64>,
    /// `queued`, `running`, `completed`, `failed`, `error`, `timeout` or `interrupted`.
    pub status: String,
    pub tool_count: Option<u32>,
    pub last_tool: Option<String>,
    pub accepting_steer: bool,
    pub child_session_id: Option<String>,
}

/// A failed task of an async delegation (contract `FailedDelegation`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct FailedDelegationInfo {
    pub delegation_id: String,
    pub task_index: u32,
    pub status: String,
    pub goal: String,
    pub error: Option<String>,
    pub dispatched_at: Option<f64>,
    pub completed_at: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SubagentRoster {
    pub subagents: Vec<SubagentInfo>,
    pub delegations: Vec<FailedDelegationInfo>,
}

/// One session entry returned by `subagent.roster` (`tui_gateway/methods_subagents.py`,
/// contract `SubagentRosterEntry`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SubagentRosterSession {
    pub session_id: String,
    pub subagents: u32,
    pub background: u32,
}

/// `subagent.tail` (`session_ancillary.py:600`): the last 16 KB of the child's live transcript.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SubagentTail {
    pub subagent_id: String,
    pub available: bool,
    pub text: String,
    pub truncated: bool,
}

/// One `rollback.list` checkpoint (`session_tui_ops.py:256`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RollbackCheckpoint {
    pub hash: String,
    pub timestamp: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RollbackListing {
    /// False when the session's checkpoint policy keeps none.
    pub enabled: bool,
    pub checkpoints: Vec<RollbackCheckpoint>,
}

/// `rollback.diff` (`session_tui_ops.py:280`): the owner cuts `diff` at 4 000 characters.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RollbackDiff {
    pub stat: String,
    pub diff: String,
}

/// `rollback.restore` (`tools/checkpoint_manager.py::restore`, contract `RollbackRestoreResult`).
/// `history_removed` is set for a whole-tree restore, which also rewound the transcript.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RollbackRestoreOutcome {
    pub success: bool,
    pub restored_to: Option<String>,
    pub reason: Option<String>,
    pub error: Option<String>,
    pub file: Option<String>,
    pub restored_files: Vec<String>,
    pub skipped_user_edits: Vec<String>,
    pub skipped_oversize: Vec<String>,
    pub failed_deletes: Vec<String>,
    pub history_removed: Option<u32>,
}

/// `rollback.session_diff` (`session_tui_ops.py:304`): the earliest checkpoint vs the tree.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SessionDiff {
    pub enabled: bool,
    pub success: bool,
    pub stat: String,
    pub diff: String,
    /// Lines of the whole diff (`diff` may be cut to fit one frame).
    pub diff_lines: u32,
    pub empty: bool,
    pub error: Option<String>,
}

// MARK: - Gateway-host paths

fn invalid_path(path: &str, why: &str) -> HermesError {
    HermesError::InvalidConfig { message: format!("{why}: {path:?}") }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Whether one path segment stays one plain name however often it is percent-decoded. The server
/// decodes a path that does not exist literally (`web_server_files.py:99-102`); its own check only
/// refuses a decode that adds `.` / `..` segments (`_decoded_candidate`, `:39-52`). The client
/// refuses any segment that decodes to `.` / `..` or to something holding a separator or NUL.
fn plain_segment(segment: &str) -> bool {
    let mut current = segment.to_owned();
    for _ in 0..4 {
        let next = percent_decode(&current);
        if next == current {
            return true;
        }
        if next == "." || next == ".." || next.contains(['/', '\\', '\0']) {
            return false;
        }
        current = next;
    }
    false
}

fn is_drive_root(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

/// An absolute path on the gateway host, normalised: `\` read as `/` (a Windows host), repeated
/// separators and `.` segments collapsed, no trailing separator. A `..` segment, a NUL, an empty
/// or a relative path is refused: the client never asks the server to climb.
pub fn normalize_host_path(path: &str) -> Result<String> {
    let raw = path.trim();
    if raw.is_empty() {
        return Err(invalid_path(path, "A path on the gateway host is required"));
    }
    if raw.contains('\0') {
        return Err(invalid_path(path, "Not a usable path"));
    }
    let unified = raw.replace('\\', "/");
    let (prefix, rest) = if let Some(rest) = unified.strip_prefix('/') {
        (String::new(), rest.to_owned())
    } else if is_drive_root(&unified) && unified[2..].starts_with('/') {
        (unified[..2].to_ascii_uppercase(), unified[3..].to_owned())
    } else {
        return Err(invalid_path(path, "Not an absolute path on the gateway host"));
    };
    let mut parts = Vec::new();
    for segment in rest.split('/') {
        match segment {
            "" | "." => {}
            ".." => return Err(invalid_path(path, "Paths may not climb out of their folder")),
            s if !plain_segment(s) => return Err(invalid_path(path, "A path segment decodes to a folder change")),
            s => parts.push(s),
        }
    }
    Ok(format!("{prefix}/{}", parts.join("/")))
}

/// Whether normalised `path` is `root` or inside it (on a segment boundary: `/a` holds `/a/b`,
/// not `/ab`).
fn within(root: &str, path: &str) -> bool {
    let root = root.trim_end_matches('/');
    path == root || root.is_empty() || path.starts_with(&format!("{root}/"))
}

/// `path` normalised, refused unless it lies inside `root` (both on the gateway host).
pub fn confine(root: &str, path: &str) -> Result<String> {
    let root = normalize_host_path(root)?;
    let path = normalize_host_path(path)?;
    if !within(&root, &path) {
        return Err(invalid_path(&path, &format!("Outside the session's folder {root}")));
    }
    Ok(path)
}

/// A path relative to its repository (git's own spelling): no leading separator, no `..`.
pub fn repo_relative(file: &str) -> Result<String> {
    let unified = file.trim().replace('\\', "/");
    if unified.is_empty() || unified.contains('\0') || unified.starts_with('/') || is_drive_root(&unified) {
        return Err(invalid_path(file, "Not a path inside the repository"));
    }
    let mut parts = Vec::new();
    for segment in unified.split('/') {
        match segment {
            "" | "." => {}
            ".." => return Err(invalid_path(file, "Paths may not climb out of the repository")),
            s if !plain_segment(s) => return Err(invalid_path(file, "A path segment decodes to a folder change")),
            s => parts.push(s),
        }
    }
    if parts.is_empty() {
        return Err(invalid_path(file, "Not a path inside the repository"));
    }
    Ok(parts.join("/"))
}

/// Whether `path` lies inside `root` on the gateway host (both normalised first; a `..` or a
/// relative path is never inside).
#[uniffi::export]
pub fn workspace_contains(root: String, path: String) -> bool {
    confine(&root, &path).is_ok()
}

/// `path` relative to `root` (`""` for the root itself), or `None` when it is not inside it. The
/// composer's `@path` insertions use this, so a reference never names a file outside the folder.
#[uniffi::export]
pub fn workspace_relative_path(root: String, path: String) -> Option<String> {
    let root = normalize_host_path(&root).ok()?;
    let path = confine(&root, &path).ok()?;
    let rel = path.strip_prefix(root.trim_end_matches('/')).unwrap_or(&path);
    Some(rel.trim_start_matches('/').to_owned())
}

/// The composer reference to `path` (inside `root`): `@file:<relative path>` or `@folder:…`, the
/// refs the gateway resolves against the session's folder. A value with whitespace, brackets or
/// quotes is quoted with the first quote it does not contain (`tui_gateway/prompt_attachments.py:209`
/// `_format_ref_value`). A path outside `root` (an artifact written elsewhere on the host) keeps
/// its absolute spelling; `None` when `path` is not a usable absolute path.
#[uniffi::export]
pub fn workspace_reference(root: String, path: String, is_directory: bool) -> Option<String> {
    // A root of `/` (or a bare drive) is no session folder: the gateway would read a relative ref
    // against the session's real folder, so such a ref keeps its absolute spelling.
    let filesystem_root = normalize_host_path(&root).is_ok_and(|r| r == "/" || (r.len() == 3 && is_drive_root(&r)));
    let relative = if filesystem_root { None } else { workspace_relative_path(root, path.clone()) };
    let value = match relative {
        Some(rel) if rel.is_empty() => ".".to_owned(),
        Some(rel) => rel,
        None => normalize_host_path(&path).ok()?,
    };
    let needs_quotes = value.chars().any(|c| c.is_whitespace() || "()[]{}<>\"'`".contains(c));
    let value = match needs_quotes.then(|| ['`', '"', '\''].into_iter().find(|q| !value.contains(*q))).flatten() {
        Some(q) => format!("{q}{value}{q}"),
        None => value,
    };
    Some(format!("@{}:{value}", if is_directory { "folder" } else { "file" }))
}

/// The parent folder of `path` on the gateway host (`None` for a root).
#[uniffi::export]
pub fn workspace_parent(path: String) -> Option<String> {
    let path = normalize_host_path(&path).ok()?;
    let (head, _) = path.rsplit_once('/')?;
    if head.is_empty() {
        return (path != "/").then(|| "/".to_owned());
    }
    if is_drive_root(head) && head.len() == 2 {
        return (path.len() > 3).then(|| format!("{head}/"));
    }
    Some(head.to_owned())
}

/// Where the file the server actually read (`resolved`, the symlink-resolved path `read-text`
/// returns, `files.py:1080`) lies relative to the folder the client asked in.
#[derive(Debug, PartialEq, Eq)]
enum Resolved {
    /// Inside the root as the client spells it.
    Inside,
    /// Outside it: only the root's own resolved location (or a sandbox mount) can vouch for it.
    Elsewhere(String),
    /// Not a path at all.
    Invalid,
}

fn resolved_place(root: &str, resolved: &str) -> Resolved {
    match normalize_host_path(resolved) {
        Ok(resolved) if confine(root, &resolved).is_ok() => Resolved::Inside,
        Ok(resolved) => Resolved::Elsewhere(resolved),
        Err(_) => Resolved::Invalid,
    }
}

/// The two container paths a docker-backed session's files are named by (`/workspace/...`,
/// `/root/...`: `web_server_files.py:231` `_agent_container_path`, `_session_workspace:115`). A
/// session-scoped read maps them to that session's own sandbox on the host
/// (`files.py:1164-1170` `_fs_download_path` → `_agent_fs_path`), which a listing (no session,
/// `files.py:1023`) may map elsewhere, so only for these roots does the same relative tail vouch for
/// the resolved path.
fn is_container_root(root: &str) -> bool {
    ["/workspace", "/root"].iter().any(|c| root == *c || root.starts_with(&format!("{c}/")))
}

/// Whether the root's listing shows the folder served as itself from the gateway host. On POSIX
/// `_agent_fs_path` returns the host path whenever it is readable and translates a container path
/// to its sandbox mount only when that lookup misses (`web_server_files.py:282-296`), and the
/// listing resolves through the same function (`files.py:1023`). So a root that lists under its own
/// spelling (a root-run gateway's real `/root/proj`) is a host folder, and every read inside it is
/// served from the host too: a same-named file elsewhere is then a link, not a sandbox. Only a
/// root the host does not have (`ENOENT`, `files.py:993-997,1028-1031`) or one the listing itself
/// translated elsewhere can be a sandbox. An empty listing or any other error counts as a host
/// folder (fails closed).
fn root_is_host_folder(root: &str, listing: &Value) -> bool {
    if opt_str_field(listing, "error").as_deref() == Some("ENOENT") {
        return false;
    }
    listed_root_prefix(listing).map_or(true, |prefix| prefix == root)
}

/// A sandboxed root's file read from its host mount keeps its path relative to the root.
fn same_relative_tail(root: &str, file: &str, resolved: &str) -> bool {
    match workspace_relative_path(root.to_owned(), file.to_owned()) {
        Some(rel) if !rel.is_empty() => resolved.ends_with(&format!("/{rel}")),
        _ => false,
    }
}

/// The root's own resolved location, learned from its listing: `/api/fs/list` resolves the folder
/// (`files.py:1023` → `web_server_files.py:36` `Path.resolve`) and names every entry
/// `<resolved folder>/<name>` without following the entry (`files.py:1008-1009`).
fn listed_root_prefix(listing: &Value) -> Option<String> {
    listing.get("entries").and_then(Value::as_array)?.iter().find_map(|e| {
        let name = opt_str_field(e, "name")?;
        let path = normalize_host_path(&opt_str_field(e, "path")?).ok()?;
        let parent = workspace_parent(path.clone())?;
        (child_path(&parent, &name)? == path).then_some(parent)
    })
}

/// `dir` joined with one entry `name`; `None` for a name that is not a single path segment.
fn child_path(dir: &str, name: &str) -> Option<String> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\\') || name.contains('\0') {
        return None;
    }
    Some(format!("{}/{name}", dir.trim_end_matches('/')))
}

fn query(pairs: &[(&str, Option<&str>)]) -> String {
    let mut q = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in pairs {
        if let Some(value) = value {
            q.append_pair(key, value);
        }
    }
    q.finish()
}

fn profile_param(profile: &Option<String>) -> Option<&str> {
    profile.as_deref().map(str::trim).filter(|p| !p.is_empty())
}

fn opt_u32(v: &Value, key: &str) -> Option<u32> {
    v.get(key).and_then(|n| n.as_u64().or_else(|| n.as_f64().filter(|f| *f >= 0.0).map(|f| f as u64))).map(|n| n.min(u64::from(u32::MAX)) as u32)
}

fn u32_field(v: &Value, key: &str) -> u32 {
    opt_u32(v, key).unwrap_or(0)
}

fn opt_f64(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64)
}

fn bool_field(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// Standard base64 encoder (RFC 4648 with `=` padding).
pub(crate) fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 0x3f) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 0x3f) as usize] as char } else { '=' });
    }
    out
}

/// Standard base64 (RFC 4648, padding optional), for `data:` URLs.
pub(crate) fn decode_base64(text: &str) -> Option<Vec<u8>> {
    fn value(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32)
    }
    let bytes: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let body = bytes.strip_suffix(b"==").or_else(|| bytes.strip_suffix(b"=")).unwrap_or(&bytes);
    if body.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(body.len() * 3 / 4);
    for chunk in body.chunks(4) {
        let mut acc = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            acc |= value(*c)? << (18 - 6 * i);
        }
        out.push((acc >> 16) as u8);
        if chunk.len() > 2 {
            out.push((acc >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(acc as u8);
        }
    }
    Some(out)
}

/// `data:<mime>;base64,<payload>` → (mime, bytes).
pub(crate) fn decode_data_url(url: &str) -> Option<(String, Vec<u8>)> {
    let rest = url.strip_prefix("data:")?;
    let (head, payload) = rest.split_once(',')?;
    let mime = head.split(';').next().unwrap_or_default().trim().to_owned();
    if !head.split(';').any(|p| p.trim() == "base64") {
        return None;
    }
    Some((if mime.is_empty() { "application/octet-stream".into() } else { mime }, decode_base64(payload)?))
}

fn process_row(row: &Value) -> Option<GatewayProcess> {
    Some(GatewayProcess {
        process_id: opt_str_field(row, "session_id")?,
        command: str_field(row, "command"),
        status: opt_str_field(row, "status").unwrap_or_else(|| "running".into()),
        exit_code: row.get("exit_code").and_then(Value::as_i64),
        started_epoch: opt_f64(row, "started_epoch"),
        exited_at: opt_f64(row, "exited_at"),
        completion_reason: opt_str_field(row, "completion_reason"),
        output_tail: opt_str_field(row, "output_tail").or_else(|| opt_str_field(row, "output_preview")).unwrap_or_default(),
    })
}

fn subagent_row(row: &Value) -> Option<SubagentInfo> {
    Some(SubagentInfo {
        subagent_id: opt_str_field(row, "subagent_id")?,
        parent_id: opt_str_field(row, "parent_id"),
        depth: opt_u32(row, "depth"),
        goal: str_field(row, "goal"),
        delegation_id: opt_str_field(row, "delegation_id"),
        model: opt_str_field(row, "model"),
        started_at: opt_f64(row, "started_at"),
        status: opt_str_field(row, "status").unwrap_or_else(|| "running".into()),
        tool_count: opt_u32(row, "tool_count"),
        last_tool: opt_str_field(row, "last_tool"),
        accepting_steer: bool_field(row, "accepting_steer"),
        child_session_id: opt_str_field(row, "child_session_id"),
    })
}

fn delegation_row(row: &Value) -> Option<FailedDelegationInfo> {
    Some(FailedDelegationInfo {
        delegation_id: opt_str_field(row, "delegation_id")?,
        task_index: u32_field(row, "task_index"),
        status: str_field(row, "status"),
        goal: str_field(row, "goal"),
        error: opt_str_field(row, "error"),
        dispatched_at: opt_f64(row, "dispatched_at"),
        completed_at: opt_f64(row, "completed_at"),
    })
}

fn rows<T>(v: Option<&Value>, f: impl Fn(&Value) -> Option<T>) -> Vec<T> {
    v.and_then(Value::as_array).map(|rows| rows.iter().filter_map(f).collect()).unwrap_or_default()
}

/// Validate a checkpoint hash before it is sent: the owner resolves short hashes and list
/// numbers itself (`tui_gateway/checkpoints.py` `_resolve_checkpoint_hash`), so only an empty or
/// non-word value is refused here.
fn checkpoint_ref(hash: &str) -> Result<String> {
    let hash = hash.trim();
    if hash.is_empty() || !hash.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(HermesError::InvalidConfig { message: format!("not a checkpoint: {hash:?}") });
    }
    Ok(hash.to_owned())
}

impl HermesClient {
    pub(crate) fn require_rest(&self, gateway_id: &str, what: &str) -> Result<()> {
        if self.connection(gateway_id)?.has_rest_credential() {
            Ok(())
        } else {
            Err(HermesError::Unavailable {
                message: format!("{what} reads the gateway's REST API, and this gateway's credential (a ticket) gives none."),
            })
        }
    }

    async fn rest_get(&self, gateway_id: &str, route: &str, pairs: &[(&str, Option<&str>)], profile: &Option<String>, cap: usize) -> Result<Value> {
        let mut all: Vec<(&str, Option<&str>)> = pairs.to_vec();
        all.push(("profile", profile_param(profile)));
        let path = format!("{route}?{}", query(&all));
        self.http_limited(gateway_id, "GET", &path, profile_param(profile), None, cap).await
    }

    /// A file read naming its session (`session_id` resolves a sandboxed session's `/workspace`).
    /// The route answers 404 `Session not found` for an id that is not a stored session of the
    /// profile (`files.py:1174` `_fs_owned_session`); desktop then names no session
    /// (`desktop-fs.ts` `fsRoute`), so the read is made once more without it.
    /// Also answers whether the answer came from the session-scoped read (`false` without a
    /// session, or after the retry without one).
    async fn read_file(&self, gateway_id: &str, route: &str, file: &str, session_id: Option<String>, profile: &Option<String>, cap: usize) -> Result<(Value, bool)> {
        let sid = session_id.filter(|s| !s.trim().is_empty());
        match self.rest_get(gateway_id, route, &[("path", Some(file)), ("session_id", sid.as_deref())], profile, cap).await {
            Err(HermesError::Rpc { code: 404, message }) if sid.is_some() && message == "Session not found" => {
                Ok((self.rest_get(gateway_id, route, &[("path", Some(file))], profile, cap).await?, false))
            }
            outcome => Ok((outcome?, sid.is_some())),
        }
    }

    /// Refuse a read whose resolved path is not the file the client asked for inside `root`. Inside
    /// the root is fine. Outside it, the read is still the asked-for file when the root itself
    /// resolves elsewhere (a root that is a link) and the file lies inside that location, which the
    /// root's listing names (`listed_root_prefix`); or, for a sandboxed root only, when the path
    /// relative to the root is kept (`is_container_root`), the read named the session (a session
    /// read maps container paths into that session's own sandbox, `files.py:1159-1170`; a read
    /// retried without it did not), and the root is not a host folder (`root_is_host_folder`). A
    /// link inside the folder to a file elsewhere, even one with the same name
    /// (`/srv/app/.env → /home/u/shared/.env`, `/root/proj/.env → /root/secrets/.env`), is neither.
    ///
    /// The sandbox case also needs the resolved path inside the profile's Docker sandbox storage,
    /// `<sandbox dir>/docker/<name>` (`web_server_files.py:172-178`), where the sandbox dir is
    /// `{HERMES_HOME}/sandboxes` (`tools/environments/base.py:187-193`) and HERMES_HOME is the
    /// profile's `path` from `profiles.list` (`tui_gateway/methods_profiles.py:284`): a link the
    /// agent planted in its sandbox (`/workspace/id_rsa → /home/u/.ssh/id_rsa`) keeps the tail but
    /// leaves that folder. A `TERMINAL_SANDBOX_DIR` override or a configured `docker_volumes` mount
    /// (`gateway/platforms/base.py:1016`) is not visible to the client, so reads served from those
    /// are refused (fails safe).
    async fn ensure_resolved_inside(
        &self, gateway_id: &str, profile: &Option<String>, root: &str, file: &str, resolved: &str, session_scoped: bool,
    ) -> Result<()> {
        let refused = || HermesError::Unavailable { message: format!("{file} is a link to {resolved}, outside the session's folder; it is not shown.") };
        // The folder as the session reported it may be spelled `/root/proj/` or `/root//proj`;
        // every comparison below uses its normalised form (the listing's prefix is normalised).
        let Ok(root) = normalize_host_path(root) else { return Err(refused()) };
        let root = root.as_str();
        let resolved = match resolved_place(root, resolved) {
            Resolved::Inside => return Ok(()),
            Resolved::Invalid => return Err(refused()),
            Resolved::Elsewhere(resolved) => resolved,
        };
        // Exact-file confinement (`root == file`): if the file's parent directory is itself a
        // symlink (e.g. `/tmp` -> `/private/tmp` on macOS), allow only the exact same child inside
        // the parent's resolved path; refuse symlinks pointing elsewhere.
        if root == file {
            if let Some(parent) = workspace_parent(root.to_owned()) {
                let name = file.rsplit('/').next().unwrap_or_default();
                let listing = self.rest_get(gateway_id, "/api/fs/list", &[("path", Some(&parent))], profile, SMALL_RESPONSE_MAX_BYTES).await?;
                if let Some(prefix) = listed_root_prefix(&listing) {
                    if prefix != parent && child_path(&prefix, name).as_deref() == Some(resolved.as_str()) {
                        return Ok(());
                    }
                }
                if session_scoped && is_container_root(&parent) && !root_is_host_folder(&parent, &listing) && same_relative_tail(&parent, file, &resolved) {
                    let sandboxes = self.docker_sandbox_dirs(gateway_id, profile).await;
                    if sandboxes.iter().any(|dir| confine(dir, &resolved).is_ok()) {
                        return Ok(());
                    }
                }
            }
            return Err(refused());
        }
        let listing = self.rest_get(gateway_id, "/api/fs/list", &[("path", Some(root))], profile, SMALL_RESPONSE_MAX_BYTES).await?;
        if let Some(prefix) = listed_root_prefix(&listing) {
            // Re-check D4's forbidden-root policy on the resolved root so a symlinked project
            // alias pointing to home / `/` / `.hermes` / `/tmp` never gains multi-file access.
            let allowed_resolved_root = crate::preview::is_forbidden_root_path(root, &[])
                || !crate::preview::is_forbidden_root_path(&prefix, &[]);
            if prefix != root && allowed_resolved_root && confine(&prefix, &resolved).is_ok() {
                return Ok(());
            }
        }
        if session_scoped && is_container_root(root) && !root_is_host_folder(root, &listing) && same_relative_tail(root, file, &resolved) {
            let sandboxes = self.docker_sandbox_dirs(gateway_id, profile).await;
            if sandboxes.iter().any(|dir| confine(dir, &resolved).is_ok()) {
                return Ok(());
            }
        }
        Err(refused())
    }

    /// `<profile home>/sandboxes/docker` of the profile read (`ensure_resolved_inside`); for an
    /// unnamed profile (the launch profile, which `profiles.list` does not mark) every listed
    /// profile's. Nothing when the list cannot be read.
    async fn docker_sandbox_dirs(&self, gateway_id: &str, profile: &Option<String>) -> Vec<String> {
        let Ok(v) = self.call(gateway_id, "profiles.list", params(json!({"include_sessions": false}))).await else { return Vec::new() };
        let wanted = profile_param(profile);
        rows(v.get("profiles"), |row| {
            let name = opt_str_field(row, "name")?;
            if wanted.is_some_and(|w| w != name && !(w == "default" && bool_field(row, "is_default"))) {
                return None;
            }
            let home = normalize_host_path(&opt_str_field(row, "path")?).ok()?;
            Some(format!("{}/sandboxes/docker", home.trim_end_matches('/')))
        })
    }

    /// A `/api/git/review/*` mutation (`git.py:172-185`): body `{path, file}` (`web_models.py:193`
    /// `GitFileBody`); `file: None` acts on every change.
    async fn git_post(&self, gateway_id: &str, profile: &Option<String>, route: &str, repo: &str, file: Option<String>) -> Result<()> {
        self.require_rest(gateway_id, "Review")?;
        let repo = normalize_host_path(repo)?;
        let file = file.as_deref().map(repo_relative).transpose()?;
        let path = match profile_param(profile) {
            Some(p) => format!("/api/git/review/{route}?{}", query(&[("profile", Some(p))])),
            None => format!("/api/git/review/{route}"),
        };
        self.http_limited(gateway_id, "POST", &path, profile_param(profile), Some(json!({"path": repo, "file": file})), SMALL_RESPONSE_MAX_BYTES).await?;
        Ok(())
    }

    async fn git_review_post(&self, gateway_id: &str, profile: &Option<String>, suffix: &str, feature: &str, body: Value) -> Result<Value> {
        self.require_rest(gateway_id, "Review")?;
        let route = match profile_param(profile) {
            Some(p) => format!("/api/git/review/{suffix}?{}", query(&[("profile", Some(p))])),
            None => format!("/api/git/review/{suffix}"),
        };
        self.http_limited(gateway_id, "POST", &route, profile_param(profile), Some(body), SMALL_RESPONSE_MAX_BYTES)
            .await
            .map_err(|e| crate::settings::map_old_gateway_error(feature, e))
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl HermesClient {
    // MARK: Files (`/api/fs`)

    /// Where `profile`'s sessions start on the gateway host (`GET /api/fs/default-cwd`): the
    /// Files pane's root when the session reports no working directory.
    pub async fn fs_default_cwd(&self, gateway_id: String, profile: Option<String>) -> Result<DefaultCwd> {
        self.require_rest(&gateway_id, "Files")?;
        let v = self.rest_get(&gateway_id, "/api/fs/default-cwd", &[], &profile, SMALL_RESPONSE_MAX_BYTES).await?;
        Ok(DefaultCwd { cwd: str_field(&v, "cwd"), branch: str_field(&v, "branch") })
    }

    /// One folder of the session's tree (`GET /api/fs/list`, `files.py:1015`). `path` must lie
    /// inside `root`. Entries come back as `path/<name>`, so the tree never leaves the root even
    /// when the server translated a container path to its host mount.
    pub async fn fs_list(&self, gateway_id: String, profile: Option<String>, root: String, path: String) -> Result<FsListing> {
        self.require_rest(&gateway_id, "Files")?;
        let dir = confine(&root, &path)?;
        let v = self.rest_get(&gateway_id, "/api/fs/list", &[("path", Some(&dir))], &profile, SMALL_RESPONSE_MAX_BYTES).await?;
        let entries = rows(v.get("entries"), |e| {
            let name = opt_str_field(e, "name")?;
            Some(FsEntry { path: child_path(&dir, &name)?, name, is_directory: bool_field(e, "isDirectory") })
        });
        Ok(FsListing { path: dir, entries, error: opt_str_field(&v, "error") })
    }

    /// A file for the read-only viewer (`GET /api/fs/read-text`, `files.py:1035`): the first
    /// 512 KB. `session_id` names the session the file belongs to, so a sandboxed session's
    /// `/workspace` resolves to its own sandbox (`_fs_download_path`).
    pub async fn fs_read_text(&self, gateway_id: String, profile: Option<String>, session_id: Option<String>, root: String, path: String) -> Result<FsTextFile> {
        self.require_rest(&gateway_id, "Files")?;
        let file = confine(&root, &path)?;
        let (v, scoped) = match self.read_file(&gateway_id, "/api/fs/read-text", &file, session_id, &profile, FS_TEXT_RESPONSE_MAX_BYTES).await {
            // A directory symlink lists as a file (`files.py:1009`, `follow_symlinks=False`).
            Err(HermesError::Rpc { code: 400, message }) if message == "Path points to a directory" => {
                return Err(HermesError::Unavailable { message: format!("{file} is a link to a folder; the tree does not follow links.") })
            }
            outcome => outcome?,
        };
        if let Some(resolved) = opt_str_field(&v, "path") {
            self.ensure_resolved_inside(&gateway_id, &profile, &root, &file, &resolved, scoped).await?;
        }
        Ok(FsTextFile {
            path: file,
            text: str_field(&v, "text"),
            language: opt_str_field(&v, "language").unwrap_or_else(|| "text".into()),
            mime_type: opt_str_field(&v, "mimeType").unwrap_or_else(|| "application/octet-stream".into()),
            byte_size: v.get("byteSize").and_then(Value::as_u64).unwrap_or(0),
            truncated: bool_field(&v, "truncated"),
            binary: bool_field(&v, "binary"),
        })
    }

    /// An image for the viewer (`GET /api/fs/read-data-url`, `files.py:1200`; files over 16 MB
    /// are refused by the server with 413). Anything that is not an image is refused here.
    /// `read-data-url` answers no path (`files.py:1215/1233`), so the same file is first read with
    /// `read-text`, which resolves it the same way (`_fs_download_path`, `files.py:1064/1216`) and
    /// names where it landed (at most its 512 KB preview travels); a link out of the folder is
    /// refused before the image bytes are fetched. The link could still change between the two
    /// reads.
    pub async fn fs_read_image(&self, gateway_id: String, profile: Option<String>, session_id: Option<String>, root: String, path: String) -> Result<FsImage> {
        let file = self.fs_read_file(gateway_id, profile, session_id, root, path).await?;
        if !file.mime_type.starts_with("image/") {
            return Err(HermesError::Unavailable { message: format!("{} is not an image ({})", file.path, file.mime_type) });
        }
        Ok(file)
    }

    /// Lightweight confined file metadata (`GET /api/fs/stat`, `files.py:1603`), used for live
    /// preview polling and as the zero-body confinement probe for `fs_read_file`.
    pub async fn fs_stat(
        &self, gateway_id: String, profile: Option<String>, session_id: Option<String>, root: String, path: String,
    ) -> Result<FsStat> {
        self.require_rest(&gateway_id, "Files")?;
        let file = confine(&root, &path)?;
        let (v, scoped) = match self.read_file(&gateway_id, "/api/fs/stat", &file, session_id, &profile, FS_STAT_RESPONSE_MAX_BYTES).await {
            Err(HermesError::Rpc { code: 400, message }) if message == "Path points to a directory" => {
                return Err(HermesError::Unavailable { message: format!("{file} is a link to a folder; the tree does not follow links.") });
            }
            outcome => outcome?,
        };
        if let Some(resolved) = opt_str_field(&v, "path") {
            self.ensure_resolved_inside(&gateway_id, &profile, &root, &file, &resolved, scoped).await?;
        }
        let stamp = opt_str_field(&v, "stamp").ok_or_else(|| HermesError::Protocol {
            message: "The gateway did not return a file change stamp".into(),
        })?;
        Ok(FsStat {
            path: file,
            size: v.get("size").and_then(Value::as_u64).unwrap_or(0),
            stamp,
            mtime_ms: opt_f64(&v, "mtimeMs"),
        })
    }

    /// Any file's bytes, read as `fs_read_image` reads an image (at most 16 MB), for a file the
    /// viewer cannot show (a PDF, an archive) that the app opens on the Mac instead.
    pub async fn fs_read_file(&self, gateway_id: String, profile: Option<String>, session_id: Option<String>, root: String, path: String) -> Result<FsImage> {
        // Probes `/api/fs/stat` first for the resolved path (zero file bytes transferred, falling
        // back to `/api/fs/read-text` on older gateways without `/api/fs/stat`) and refuses links
        // escaping `root` before requesting `/api/fs/read-data-url`. Residual race: `read-data-url`
        // returns no resolved path (`files.py:1474`), so a concurrent symlink swap between the
        // confinement probe and `read-data-url` remains possible until the gateway returns the
        // resolved path alongside the bytes.
        self.require_rest(&gateway_id, "Files")?;
        let file = confine(&root, &path)?;
        let (resolved, scoped) = match self.read_file(&gateway_id, "/api/fs/stat", &file, session_id.clone(), &profile, FS_STAT_RESPONSE_MAX_BYTES).await {
            Ok((stat, scoped)) => {
                if stat.get("size").and_then(Value::as_u64).is_some_and(|size| size > FS_DATA_URL_MAX_BYTES) {
                    return Err(HermesError::Rpc { code: 413, message: "The file is larger than 16 MB".into() });
                }
                (opt_str_field(&stat, "path").unwrap_or_else(|| file.clone()), scoped)
            }
            Err(err) if is_fs_stat_unsupported(&err) => {
                let (probe, scoped) =
                    self.read_file(&gateway_id, "/api/fs/read-text", &file, session_id.clone(), &profile, FS_TEXT_RESPONSE_MAX_BYTES).await?;
                (opt_str_field(&probe, "path").unwrap_or_else(|| file.clone()), scoped)
            }
            Err(err) => return Err(err),
        };
        self.ensure_resolved_inside(&gateway_id, &profile, &root, &file, &resolved, scoped).await?;
        // The bytes are read as the probe was: without the session when the probe had to drop it.
        let (v, _) = self.read_file(&gateway_id, "/api/fs/read-data-url", &file, session_id.filter(|_| scoped), &profile, FS_DATA_RESPONSE_MAX_BYTES).await?;
        let url = v.as_str().map(str::to_owned).or_else(|| opt_str_field(&v, "dataUrl")).unwrap_or_default();
        let (mime_type, data) =
            decode_data_url(&url).ok_or_else(|| HermesError::Protocol { message: "The gateway did not return the file's data".into() })?;
        if data.len() as u64 > FS_DATA_URL_MAX_BYTES {
            return Err(HermesError::Unavailable { message: "The file is larger than 16 MB".into() });
        }
        Ok(FsImage { path: file, mime_type, data })
    }

    /// Save a copy of a file on the gateway host to `destination` on this Mac, a file the user
    /// picked (`GET /api/fs/download`, `files.py:1356`). The body is written as it arrives, so
    /// there is no 16 MB cap as with `fs_read_file` (the server streams the file as is). Under a
    /// root other than `/`, the file is first resolved with `read-text`, as `fs_read_file` does,
    /// and a link out of the folder is refused. Answers the number of bytes written.
    pub async fn fs_download(
        &self, gateway_id: String, profile: Option<String>, session_id: Option<String>, root: String, path: String, destination: String,
    ) -> Result<u64> {
        self.require_rest(&gateway_id, "Files")?;
        let file = confine(&root, &path)?;
        let mut sid = session_id.filter(|s| !s.trim().is_empty());
        if normalize_host_path(&root)? != "/" {
            let (probe, scoped) = self.read_file(&gateway_id, "/api/fs/read-text", &file, sid.clone(), &profile, FS_TEXT_RESPONSE_MAX_BYTES).await?;
            let resolved = opt_str_field(&probe, "path").unwrap_or_else(|| file.clone());
            self.ensure_resolved_inside(&gateway_id, &profile, &root, &file, &resolved, scoped).await?;
            sid = sid.filter(|_| scoped);
        }
        let target = self.connection(&gateway_id)?.http_target().ok_or(HermesError::NotConnected)?;
        let destination = std::path::PathBuf::from(destination);
        let route = |sid: Option<&str>| {
            format!("/api/fs/download?{}", query(&[("path", Some(&file)), ("session_id", sid), ("profile", profile_param(&profile))]))
        };
        match crate::http::download_to_file(&target, &route(sid.as_deref()), profile_param(&profile), &destination).await {
            // Not a stored session of the profile: read without it, as `read_file` does.
            Err(HermesError::Rpc { code: 404, message }) if sid.is_some() && message == "Session not found" => {
                crate::http::download_to_file(&target, &route(None), profile_param(&profile), &destination).await
            }
            outcome => outcome,
        }
    }

    /// Save UTF-8 text to an existing (or new, inside existing parent) file on the gateway host
    /// (`POST /api/fs/write-text`, `files.py:1085`). Confined to `root` on the client first; never
    /// writes local disk.
    pub async fn fs_write_text(
        &self, gateway_id: String, profile: Option<String>, session_id: Option<String>, root: String, path: String, content: String,
    ) -> Result<FsWriteOutcome> {
        self.require_rest(&gateway_id, "Files")?;
        let file = confine(&root, &path)?;
        if content.len() > FS_TEXT_WRITE_MAX_BYTES {
            return Err(HermesError::Unavailable {
                message: format!("Content exceeds the {} MB edit limit.", FS_TEXT_WRITE_MAX_BYTES / (1024 * 1024)),
            });
        }
        let sid = session_id.filter(|s| !s.trim().is_empty());
        let route = match profile_param(&profile) {
            Some(p) => format!("/api/fs/write-text?{}", query(&[("profile", Some(p))])),
            None => "/api/fs/write-text".into(),
        };
        let body = json!({"path": file, "content": content, "session_id": sid});
        let v = self
            .http_limited(&gateway_id, "POST", &route, profile_param(&profile), Some(body), SMALL_RESPONSE_MAX_BYTES)
            .await
            .map_err(|e| crate::settings::map_old_gateway_error("save edited files", e))?;
        Ok(FsWriteOutcome {
            ok: v.get("ok").and_then(Value::as_bool).unwrap_or(true),
            path: opt_str_field(&v, "path").unwrap_or(file),
            byte_size: v.get("byteSize").and_then(Value::as_u64).unwrap_or(0),
        })
    }

    /// The repository root holding `path` on the gateway host (`GET /api/fs/git-root`), or `None`.
    pub async fn fs_git_root(&self, gateway_id: String, profile: Option<String>, path: String) -> Result<Option<String>> {
        self.require_rest(&gateway_id, "Review")?;
        let path = normalize_host_path(&path)?;
        let v = self.rest_get(&gateway_id, "/api/fs/git-root", &[("path", Some(&path))], &profile, SMALL_RESPONSE_MAX_BYTES).await?;
        Ok(opt_str_field(&v, "root"))
    }

    // MARK: Review (`/api/git`)

    /// Working-tree status of the repository at `repo` (`GET /api/git/status`, `git.py:50`);
    /// `None` when it is not a repository.
    pub async fn git_status(&self, gateway_id: String, profile: Option<String>, repo: String) -> Result<Option<GitRepoStatus>> {
        self.require_rest(&gateway_id, "Review")?;
        let repo = normalize_host_path(&repo)?;
        let v = self.rest_get(&gateway_id, "/api/git/status", &[("path", Some(&repo))], &profile, SMALL_RESPONSE_MAX_BYTES).await?;
        if !v.is_object() {
            return Ok(None);
        }
        Ok(Some(GitRepoStatus {
            branch: opt_str_field(&v, "branch"),
            default_branch: opt_str_field(&v, "defaultBranch"),
            detached: bool_field(&v, "detached"),
            ahead: u32_field(&v, "ahead"),
            behind: u32_field(&v, "behind"),
            staged: u32_field(&v, "staged"),
            unstaged: u32_field(&v, "unstaged"),
            untracked: u32_field(&v, "untracked"),
            conflicted: u32_field(&v, "conflicted"),
            changed: u32_field(&v, "changed"),
            added: u32_field(&v, "added"),
            removed: u32_field(&v, "removed"),
            files: rows(v.get("files"), |f| {
                Some(GitStatusFile {
                    path: opt_str_field(f, "path")?,
                    staged: bool_field(f, "staged"),
                    unstaged: bool_field(f, "unstaged"),
                    untracked: bool_field(f, "untracked"),
                    conflicted: bool_field(f, "conflicted"),
                })
            }),
        }))
    }

    /// Changed files (`GET /api/git/review/list`, `git.py:125`). `scope` is `uncommitted`
    /// (staged, unstaged and untracked; the default) or `branch` (committed work since the trunk's
    /// merge base). Desktop's `lastTurn` needs a HEAD captured when the turn began and is not offered.
    pub async fn git_review_list(&self, gateway_id: String, profile: Option<String>, repo: String, scope: String) -> Result<ReviewList> {
        self.require_rest(&gateway_id, "Review")?;
        let repo = normalize_host_path(&repo)?;
        let scope = review_scope(&scope)?;
        let v = self
            .rest_get(&gateway_id, "/api/git/review/list", &[("path", Some(&repo)), ("scope", Some(scope))], &profile, SMALL_RESPONSE_MAX_BYTES)
            .await?;
        Ok(ReviewList {
            files: rows(v.get("files"), |f| {
                Some(ReviewFile {
                    path: opt_str_field(f, "path")?,
                    added: u32_field(f, "added"),
                    removed: u32_field(f, "removed"),
                    status: opt_str_field(f, "status").unwrap_or_else(|| "M".into()),
                    staged: bool_field(f, "staged"),
                })
            }),
            base: opt_str_field(&v, "base"),
        })
    }

    /// One file's diff (`GET /api/git/review/diff`, `git.py:130`; `web_git.py:308`): the index
    /// diff when `staged`, else the working tree's (an untracked file as all additions).
    pub async fn git_review_diff(&self, gateway_id: String, profile: Option<String>, repo: String, file: String, scope: String, staged: bool) -> Result<String> {
        self.require_rest(&gateway_id, "Review")?;
        let repo = normalize_host_path(&repo)?;
        let file = repo_relative(&file)?;
        let scope = review_scope(&scope)?;
        let staged = if staged { "true" } else { "false" };
        let v = self
            .rest_get(
                &gateway_id,
                "/api/git/review/diff",
                &[("path", Some(&repo)), ("file", Some(&file)), ("scope", Some(scope)), ("staged", Some(staged))],
                &profile,
                SMALL_RESPONSE_MAX_BYTES,
            )
            .await?;
        Ok(str_field(&v, "diff"))
    }

    /// Stage one file (or every change with `file: None`): `POST /api/git/review/stage`
    /// (`git.py:172`, `git add`). Desktop offers it in the Review pane; the app confirms first.
    pub async fn git_stage(&self, gateway_id: String, profile: Option<String>, repo: String, file: Option<String>) -> Result<()> {
        self.git_post(&gateway_id, &profile, "stage", &repo, file).await
    }

    /// Unstage (`POST /api/git/review/unstage`, `git.py:177`, `git reset -q HEAD`).
    pub async fn git_unstage(&self, gateway_id: String, profile: Option<String>, repo: String, file: Option<String>) -> Result<()> {
        self.git_post(&gateway_id, &profile, "unstage", &repo, file).await
    }

    /// Discard changes back to HEAD, untracked files included (`POST /api/git/review/revert`,
    /// `git.py:182`; `web_git.py:345` runs `git checkout HEAD` and `git clean -fd`). Destructive:
    /// desktop and the app confirm first.
    pub async fn git_revert(&self, gateway_id: String, profile: Option<String>, repo: String, file: Option<String>) -> Result<()> {
        self.git_post(&gateway_id, &profile, "revert", &repo, file).await
    }

    /// GitHub CLI readiness & active branch PR (`GET /api/git/review/ship-info`, `git.py:162`).
    pub async fn git_ship_info(&self, gateway_id: String, profile: Option<String>, repo: String) -> Result<GitShipInfo> {
        self.require_rest(&gateway_id, "Review")?;
        let repo = normalize_host_path(&repo)?;
        let v = self
            .rest_get(&gateway_id, "/api/git/review/ship-info", &[("path", Some(&repo))], &profile, SMALL_RESPONSE_MAX_BYTES)
            .await
            .map_err(|e| crate::settings::map_old_gateway_error("read pull request status", e))?;
        let pr = v.get("pr").filter(|p| p.is_object()).and_then(|p| {
            let url = opt_str_field(p, "url")?;
            Some(GitShipPrRef { url, state: opt_str_field(p, "state"), number: opt_u32(p, "number") })
        });
        Ok(GitShipInfo { gh_ready: bool_field(&v, "ghReady"), pr })
    }

    /// Staged / working diff + recent commit subjects for drafting a commit (`GET /api/git/review/commit-context`, `git.py:150`).
    pub async fn git_commit_context(&self, gateway_id: String, profile: Option<String>, repo: String) -> Result<GitCommitContext> {
        self.require_rest(&gateway_id, "Review")?;
        let repo = normalize_host_path(&repo)?;
        let v = self
            .rest_get(&gateway_id, "/api/git/review/commit-context", &[("path", Some(&repo))], &profile, SMALL_RESPONSE_MAX_BYTES)
            .await
            .map_err(|e| crate::settings::map_old_gateway_error("read commit context", e))?;
        Ok(GitCommitContext { diff: str_field(&v, "diff"), recent: str_field(&v, "recent") })
    }

    /// Resolve a git revision (`GET /api/git/review/rev-parse`, `git.py:158`).
    pub async fn git_rev_parse(&self, gateway_id: String, profile: Option<String>, repo: String, git_ref: Option<String>) -> Result<String> {
        self.require_rest(&gateway_id, "Review")?;
        let repo = normalize_host_path(&repo)?;
        let clean_ref = git_ref.as_deref().map(str::trim).filter(|r| !r.is_empty());
        let v = self
            .rest_get(&gateway_id, "/api/git/review/rev-parse", &[("path", Some(&repo)), ("ref", clean_ref)], &profile, SMALL_RESPONSE_MAX_BYTES)
            .await
            .map_err(|e| crate::settings::map_old_gateway_error("resolve git revision", e))?;
        Ok(str_field(&v, "sha"))
    }

    /// Commit working tree / index changes (`POST /api/git/review/commit`, `git.py:188`), optionally pushing.
    pub async fn git_commit(&self, gateway_id: String, profile: Option<String>, repo: String, message: String, push: bool) -> Result<()> {
        let repo = normalize_host_path(&repo)?;
        let msg = message.trim();
        if msg.is_empty() {
            return Err(HermesError::InvalidConfig { message: "Commit message cannot be empty.".into() });
        }
        self.git_review_post(&gateway_id, &profile, "commit", "commit changes", json!({"path": repo, "message": msg, "push": push})).await?;
        Ok(())
    }

    /// Push the current branch (`POST /api/git/review/push`, `git.py:193`).
    pub async fn git_push(&self, gateway_id: String, profile: Option<String>, repo: String) -> Result<()> {
        let repo = normalize_host_path(&repo)?;
        self.git_review_post(&gateway_id, &profile, "push", "push commits", json!({"path": repo})).await?;
        Ok(())
    }

    /// Push & open a pull request with `gh pr create --fill` (`POST /api/git/review/create-pr`, `git.py:198`).
    pub async fn git_create_pr(&self, gateway_id: String, profile: Option<String>, repo: String) -> Result<String> {
        let repo = normalize_host_path(&repo)?;
        let v = self.git_review_post(&gateway_id, &profile, "create-pr", "create a pull request", json!({"path": repo})).await?;
        Ok(str_field(&v, "url"))
    }

    /// Fetch pull requests for `branches` / `numbers` (`POST /api/git/review/pr-list`, `git.py:168`).
    pub async fn git_pr_list(&self, gateway_id: String, profile: Option<String>, repo: String, branches: Vec<String>, numbers: Vec<u32>) -> Result<GitPrListOutcome> {
        let repo = normalize_host_path(&repo)?;
        let v = self
            .git_review_post(&gateway_id, &profile, "pr-list", "list pull requests", json!({"path": repo, "branches": branches, "numbers": numbers}))
            .await?;
        Ok(GitPrListOutcome {
            gh_ready: bool_field(&v, "ghReady"),
            prs: rows(v.get("prs"), |pr| {
                Some(GitPullRequest {
                    branch: opt_str_field(pr, "branch")?,
                    draft: bool_field(pr, "draft"),
                    number: u32_field(pr, "number"),
                    state: str_field(pr, "state"),
                    title: str_field(pr, "title"),
                    url: str_field(pr, "url"),
                })
            }),
        })
    }

    // MARK: Processes (`process.*`, `gateway/session_ancillary.py`)

    /// The session's background processes (`process.list`, `session_ancillary.py:226/636`).
    pub async fn process_list(&self, gateway_id: String, session_id: String, profile: Option<String>) -> Result<Vec<GatewayProcess>> {
        let v = self.call(&gateway_id, "process.list", with_profile(params(json!({"session_id": session_id})), &profile)).await?;
        Ok(rows(v.get("processes"), process_row))
    }

    /// Kill one process this session owns (`process.kill`, `session_ancillary.py:294`); another
    /// session's id is the owner's `process_not_found` refusal.
    pub async fn process_kill(&self, gateway_id: String, session_id: String, profile: Option<String>, process_id: String) -> Result<ProcessKillOutcome> {
        if process_id.trim().is_empty() {
            return Err(HermesError::InvalidConfig { message: "process_id is required".into() });
        }
        let p = with_profile(params(json!({"session_id": session_id, "process_id": process_id})), &profile);
        let v = self.call(&gateway_id, "process.kill", p).await?;
        Ok(ProcessKillOutcome {
            status: opt_str_field(&v, "status").unwrap_or_else(|| "killed".into()),
            exit_code: v.get("exit_code").and_then(Value::as_i64),
            error: opt_str_field(&v, "error"),
        })
    }

    /// Stop every background process of the session and interrupt its async delegations
    /// (`process.stop`, `session_ancillary.py:410`; never another chat's).
    pub async fn process_stop_all(&self, gateway_id: String, session_id: String, profile: Option<String>) -> Result<ProcessStopOutcome> {
        let v = self.call(&gateway_id, "process.stop", with_profile(params(json!({"session_id": session_id})), &profile)).await?;
        Ok(ProcessStopOutcome { killed: u32_field(&v, "killed"), delegations: u32_field(&v, "delegations") })
    }

    // MARK: Subagents (`subagent.*`)

    /// Cross-session counts of live children and background processes (`subagent.roster`,
    /// `tui_gateway/methods_subagents.py`). Needs no attached session.
    pub async fn subagent_global_roster(&self, gateway_id: String, profile: Option<String>) -> Result<Vec<SubagentRosterSession>> {
        let v = self
            .call(&gateway_id, "subagent.roster", with_profile(params(json!({})), &profile))
            .await
            .map_err(|e| crate::settings::map_old_gateway_error("list the global agent roster", e))?;
        Ok(rows(v.get("sessions"), |row| {
            Some(SubagentRosterSession {
                session_id: opt_str_field(row, "session_id")?,
                subagents: opt_u32(row, "subagents").unwrap_or(0),
                background: opt_u32(row, "background").unwrap_or(0),
            })
        }))
    }

    /// The session's live children and recently failed async delegations (`subagent.list`).
    pub async fn subagent_list(&self, gateway_id: String, session_id: String, profile: Option<String>) -> Result<SubagentRoster> {
        let v = self.call(&gateway_id, "subagent.list", with_profile(params(json!({"session_id": session_id})), &profile)).await?;
        Ok(SubagentRoster { subagents: rows(v.get("subagents"), subagent_row), delegations: rows(v.get("delegations"), delegation_row) })
    }

    /// The last 16 KB of one child's live transcript (`subagent.tail`).
    pub async fn subagent_tail(&self, gateway_id: String, session_id: String, profile: Option<String>, subagent_id: String) -> Result<SubagentTail> {
        let p = with_profile(params(json!({"session_id": session_id, "subagent_id": subagent_id})), &profile);
        let v = self.call(&gateway_id, "subagent.tail", p).await?;
        Ok(SubagentTail {
            subagent_id: opt_str_field(&v, "subagent_id").unwrap_or(subagent_id),
            available: bool_field(&v, "available"),
            text: str_field(&v, "text"),
            truncated: bool_field(&v, "truncated"),
        })
    }

    /// Stop one child (`subagent.interrupt`, `session_ancillary.py:38`); `false` when the owner
    /// no longer holds it.
    pub async fn subagent_interrupt(&self, gateway_id: String, session_id: String, profile: Option<String>, subagent_id: String) -> Result<bool> {
        let p = with_profile(params(json!({"session_id": session_id, "subagent_id": subagent_id})), &profile);
        let v = self.call(&gateway_id, "subagent.interrupt", p).await?;
        Ok(bool_field(&v, "found"))
    }

    /// Steer one child (`subagent.steer`): `queued` or `rejected` (it no longer takes steers).
    pub async fn subagent_steer(&self, gateway_id: String, session_id: String, profile: Option<String>, subagent_id: String, text: String) -> Result<String> {
        let text = text.trim().to_owned();
        if text.is_empty() {
            return Err(HermesError::InvalidConfig { message: "Steer text is empty".into() });
        }
        let p = with_profile(params(json!({"session_id": session_id, "subagent_id": subagent_id, "text": text})), &profile);
        let v = self.call(&gateway_id, "subagent.steer", p).await?;
        Ok(opt_str_field(&v, "status").unwrap_or_else(|| "rejected".into()))
    }

    // MARK: Rollback (`rollback.*`, `gateway/session_tui_ops.py`)

    /// The session's checkpoints, newest first (`rollback.list`, `session_tui_ops.py:254`).
    pub async fn rollback_list(&self, gateway_id: String, session_id: String, profile: Option<String>) -> Result<RollbackListing> {
        let v = self.call(&gateway_id, "rollback.list", with_profile(params(json!({"session_id": session_id})), &profile)).await?;
        Ok(RollbackListing {
            enabled: bool_field(&v, "enabled"),
            checkpoints: rows(v.get("checkpoints"), |c| {
                Some(RollbackCheckpoint { hash: opt_str_field(c, "hash")?, timestamp: str_field(c, "timestamp"), message: str_field(c, "message") })
            }),
        })
    }

    /// What restoring `hash` would change (`rollback.diff`; the owner cuts the diff at 4 000 chars).
    pub async fn rollback_diff(&self, gateway_id: String, session_id: String, profile: Option<String>, hash: String) -> Result<RollbackDiff> {
        let p = with_profile(params(json!({"session_id": session_id, "hash": checkpoint_ref(&hash)?})), &profile);
        let v = self.call(&gateway_id, "rollback.diff", p).await?;
        Ok(RollbackDiff { stat: str_field(&v, "stat"), diff: str_field(&v, "diff") })
    }

    /// Restore checkpoint `hash` (`rollback.restore`, `session_tui_ops.py:205`). With `file_path`
    /// only that file is restored (allowed mid-turn). Without it the whole tree is restored, the
    /// owner refuses that mid-turn (`session_busy`), keeps the user's own edits unless `all`, and
    /// rewinds the newest user turn through its fenced `rewind` mutation (`history_removed`).
    pub async fn rollback_restore(&self, gateway_id: String, session_id: String, profile: Option<String>, hash: String, file_path: Option<String>, all: bool) -> Result<RollbackRestoreOutcome> {
        let mut p = params(json!({"session_id": session_id, "hash": checkpoint_ref(&hash)?}));
        if let Some(file) = file_path.map(|f| f.trim().to_owned()).filter(|f| !f.is_empty()) {
            if file.contains('\0') || file.replace('\\', "/").split('/').any(|s| s == "..") {
                return Err(invalid_path(&file, "Paths may not climb out of the session's folder"));
            }
            p.insert("file_path".into(), json!(file));
        } else if all {
            // Desktop sends `all` only when set (`slash-desktop-commands.ts:137`); null is omitted.
            p.insert("all".into(), json!(true));
        }
        let v = self.call(&gateway_id, "rollback.restore", with_profile(p, &profile)).await?;
        Ok(RollbackRestoreOutcome {
            success: bool_field(&v, "success"),
            restored_to: opt_str_field(&v, "restored_to"),
            reason: opt_str_field(&v, "reason"),
            error: opt_str_field(&v, "error"),
            file: opt_str_field(&v, "file"),
            restored_files: str_list(v.get("restored_files")),
            skipped_user_edits: str_list(v.get("skipped_user_edits")),
            skipped_oversize: str_list(v.get("skipped_oversize")),
            failed_deletes: str_list(v.get("failed_deletes")),
            history_removed: opt_u32(&v, "history_removed"),
        })
    }

    /// Everything the session changed on disk: its earliest checkpoint vs the tree
    /// (`rollback.session_diff`, the classic CLI's `/diff session`).
    pub async fn rollback_session_diff(&self, gateway_id: String, session_id: String, profile: Option<String>) -> Result<SessionDiff> {
        let v = self.call(&gateway_id, "rollback.session_diff", with_profile(params(json!({"session_id": session_id})), &profile)).await?;
        Ok(SessionDiff {
            enabled: bool_field(&v, "enabled"),
            success: bool_field(&v, "success"),
            stat: str_field(&v, "stat"),
            diff: str_field(&v, "diff"),
            diff_lines: u32_field(&v, "diff_lines"),
            empty: bool_field(&v, "empty"),
            error: opt_str_field(&v, "error"),
        })
    }

    // MARK: Artifacts

    /// Files, images and links the session produced, found in its transcript the way desktop's
    /// Artifacts view finds them (`artifact-utils.ts:497` `collectArtifactsForSession`). Pages
    /// come oldest first, as desktop pages them (`artifact-utils.ts:557`; an offset from the
    /// oldest row does not drift while the session grows), from
    /// `GET /api/sessions/{id}/messages?order=oldest&inline_images=false` (`sessions.py:749`: inline
    /// images default to on and would each become a `data:` artifact), or from `session.transcript`
    /// (its `inline_images` defaults to off) on a gateway whose credential gives REST nothing.
    pub async fn session_artifacts(&self, gateway_id: String, session_id: String, profile: Option<String>) -> Result<crate::artifacts::ArtifactScan> {
        let rest = self.connection(&gateway_id)?.has_rest_credential();
        let mut scan = crate::artifacts::Scanner::default();
        let mut complete = false;
        if rest {
            let mut offset = 0u32;
            for _ in 0..ARTIFACT_MAX_PAGES {
                let path = format!(
                    "/api/sessions/{}/messages?{}",
                    crate::http::path_segment(&session_id)?,
                    query(&[
                        ("profile", profile_param(&profile)),
                        ("limit", Some(&ARTIFACT_PAGE_SIZE.to_string())),
                        ("offset", Some(&offset.to_string())),
                        ("order", Some("oldest")),
                        ("inline_images", Some("false")),
                    ])
                );
                let v = self.http_limited(&gateway_id, "GET", &path, profile_param(&profile), None, ARTIFACT_PAGE_MAX_BYTES).await?;
                let messages = v.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
                for message in &messages {
                    scan.message(message);
                }
                let limit = v.get("pagination").and_then(|p| p.get("limit")).and_then(Value::as_u64).unwrap_or(u64::from(ARTIFACT_PAGE_SIZE));
                if messages.is_empty() || v.get("pagination").is_none() || (messages.len() as u64) < limit {
                    complete = true;
                    break;
                }
                offset += messages.len() as u32;
            }
        } else {
            // A page is bounded by rows *and* by 2 MiB of projected JSON (`session_stored_reads.py:9-10,44`),
            // and may carry up to 64 tool results past `limit` (`:46`), so its length says nothing
            // about the end. Oldest order always answers a cursor (`:488`); an empty page is the end
            // (`:27`, `read_page` reads past hidden rows, `:381`). A `reset` answer to a cursor means
            // the transcript changed under it (compaction, rewind, rewrite: `:20-27`) and the page is
            // the first one again: the scan starts over once, and a second reset ends it incomplete.
            let mut cursor: Option<String> = None;
            let mut restarted = false;
            for _ in 0..ARTIFACT_MAX_PAGES {
                let mut p = params(json!({"session_id": session_id, "limit": ARTIFACT_PAGE_SIZE, "order": "oldest"}));
                let continuing = cursor.is_some();
                if let Some(c) = &cursor {
                    p.insert("cursor".into(), json!(c));
                }
                let v = self.call(&gateway_id, "session.transcript", with_profile(p, &profile)).await?;
                if continuing && v.get("reset").and_then(Value::as_bool) == Some(true) {
                    if restarted {
                        break;
                    }
                    restarted = true;
                    scan = crate::artifacts::Scanner::default();
                }
                let rows = v.get("rows").and_then(Value::as_array).cloned().unwrap_or_default();
                for row in &rows {
                    scan.message(row);
                }
                let next = opt_str_field(&v, "next_cursor");
                if rows.is_empty() || next.is_none() {
                    complete = true;
                    break;
                }
                cursor = next;
            }
        }
        Ok(scan.finish(complete))
    }
}

fn review_scope(scope: &str) -> Result<&'static str> {
    match scope.trim() {
        "" | "uncommitted" => Ok("uncommitted"),
        "branch" => Ok("branch"),
        other => Err(HermesError::InvalidConfig { message: format!("unknown review scope {other:?}") }),
    }
}

// MARK: - ProjectGroup, PinnedRow & PendingConfirmation (`apps/ios/Angelos/Model/WorkspaceModels.swift:127-279,359-384`, `HermesAppModel+SessionExtras.swift:34-93,266-268`)

/// One profile's sessions grouped under its projects (the sessions pane's "By Project" view;
/// `WorkspaceModels.swift:359-384`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ProjectGroup {
    pub id: String,
    pub title: String,
    /// The project node, or `None` for sessions in no project when the tree carries no `is_no_project` node.
    pub project: Option<ProjectNode>,
    pub sessions: Vec<SessionSummary>,
    /// The project's own list has older chats than `sessions` (its last page's `has_more`):
    /// "Load older" reads the next page.
    #[uniffi(default = false)]
    pub has_more: bool,
}

impl ProjectGroup {
    pub fn new(project: Option<ProjectNode>, sessions: Vec<SessionSummary>) -> Self {
        let id = project
            .as_ref()
            .map(|p| p.id.clone())
            .unwrap_or_else(|| "__none__".to_owned());
        let title = project
            .as_ref()
            .map(|p| {
                if p.is_no_project {
                    "No Project".to_owned()
                } else {
                    p.label.clone()
                }
            })
            .unwrap_or_else(|| "Other Sessions".to_owned());
        Self {
            id,
            title,
            project,
            sessions,
            has_more: false,
        }
    }
}

/// Group `sessions` (newest first, as listed) by `tree`: each project in the tree's order, then
/// the sessions no project holds. Empty projects are kept (a fresh project shows up at once;
/// `ProjectGroup.group(_:by:)`, `WorkspaceModels.swift:369-383`).
#[uniffi::export]
pub fn group_sessions_by_project(sessions: Vec<SessionSummary>, tree: ProjectTree) -> Vec<ProjectGroup> {
    let mut placed = HashSet::new();
    let mut groups = Vec::new();
    for node in tree.projects.iter().filter(|n| !n.is_no_project) {
        let ids: HashSet<&str> = node.session_ids.iter().map(String::as_str).collect();
        let members: Vec<SessionSummary> = sessions
            .iter()
            .filter(|s| ids.contains(s.session_id.as_str()) && !placed.contains(s.session_id.as_str()))
            .cloned()
            .collect();
        for member in &members {
            placed.insert(member.session_id.clone());
        }
        groups.push(ProjectGroup::new(Some(node.clone()), members));
    }
    let rest: Vec<SessionSummary> = sessions
        .into_iter()
        .filter(|s| !placed.contains(s.session_id.as_str()))
        .collect();
    if !rest.is_empty() {
        let no_project = tree.projects.into_iter().find(|n| n.is_no_project);
        groups.push(ProjectGroup::new(no_project, rest));
    }
    groups
}

/// One chat under two names: a compressed lineage is listed by its root, or by a later segment
/// that names the root (`_lineage_root_id`); two segments naming the same root are one chat too
/// (it compressed again between two reads).
fn same_chat(a: &SessionSummary, b: &SessionSummary) -> bool {
    a.session_id == b.session_id
        || a.lineage_root_id.as_deref() == Some(b.session_id.as_str())
        || b.lineage_root_id.as_deref() == Some(a.session_id.as_str())
        || a.lineage_root_id.is_some() && a.lineage_root_id == b.lineage_root_id
}

/// A project's row with what the recents feed knows of the same chat. The newer of the two reads
/// (by last activity; the feed's on a tie, as the app keeps it live between reads) gives the turn
/// state, the pin, the title and the preview; the older one only fills a title or preview the newer
/// lacks. So a feed read before a turn started never clears the project row's running mark, nor
/// the other way round. Unread comes from the feed whichever is newer: the project's rows do not
/// carry it.
fn with_live_state(mut row: SessionSummary, live: &SessionSummary) -> SessionSummary {
    let live_is_newer = live.updated_at >= row.updated_at;
    let title = live.title.clone().filter(|t| !t.trim().is_empty());
    row.unread = live.unread;
    if live_is_newer {
        row.running = live.running;
        row.pinned = live.pinned;
        row.title = title.or(row.title);
        row.preview = live.preview.clone().or(row.preview);
    } else {
        row.title = row.title.filter(|t| !t.trim().is_empty()).or(title);
        row.preview = row.preview.or_else(|| live.preview.clone());
    }
    row.updated_at = row.updated_at.max(live.updated_at);
    row.message_count = row.message_count.max(live.message_count);
    row
}

/// `loaded` with the next, older page "Load older" read: each chat once, newest first, and the
/// older page's cursor.
#[uniffi::export]
pub fn append_project_sessions(loaded: ProjectSessionsPage, older: ProjectSessionsPage) -> ProjectSessionsPage {
    let mut seen: HashSet<String> = loaded.sessions.iter().map(|s| s.session_id.clone()).collect();
    let mut sessions = loaded.sessions;
    sessions.extend(older.sessions.into_iter().filter(|s| seen.insert(s.session_id.clone())));
    sessions.sort_by(|a, b| (b.updated_at, &b.session_id).cmp(&(a.updated_at, &a.session_id)));
    ProjectSessionsPage { sessions, next_cursor: older.next_cursor, has_more: older.has_more }
}

/// The Projects view's groups: [`group_sessions_by_project`], except that a project whose own
/// list was read (`pages`, by project id; `HermesClient::project_sessions`) lists those chats,
/// not only the ones the recents feed `sessions` happens to hold. The feed leaves chats out (it
/// is cut at a limit, and an open chat the gateway retired without ending it is in neither of its
/// feeds), so a project grouped from it alone can miss its newest chat.
///
/// A project's row takes the live state of the same chat in `sessions` (running, unread, pinned,
/// a newer title or activity). A feed row the tree places in the project but its pages have not
/// listed yet (made since they were read) is kept, unless older pages are still to come and it
/// is older than the last row read: "Load older" brings it. A project with no page (not read
/// yet, or a gateway that cannot page) is grouped from the feed as before, as are the chats in
/// no project. Without `include_pinned`, pinned chats stay out of the projects (they are in the
/// Pinned block), as the feed the caller passes leaves them out.
#[uniffi::export]
pub fn group_project_sessions(
    sessions: Vec<SessionSummary>,
    tree: ProjectTree,
    pages: HashMap<String, ProjectSessionsPage>,
    include_pinned: bool,
) -> Vec<ProjectGroup> {
    // Feed rows already under a project, and the chats a project's own list showed.
    let mut placed: HashSet<String> = HashSet::new();
    let mut shown: HashSet<String> = HashSet::new();
    let mut groups = Vec::new();
    for node in tree.projects.iter().filter(|n| !n.is_no_project) {
        let ids: HashSet<&str> = node.session_ids.iter().map(String::as_str).collect();
        let in_tree = |s: &SessionSummary| ids.contains(s.session_id.as_str());
        let Some(page) = pages.get(&node.id) else {
            let members: Vec<SessionSummary> = sessions
                .iter()
                .filter(|s| in_tree(s) && !placed.contains(&s.session_id) && !shown.contains(&s.session_id))
                .cloned()
                .collect();
            placed.extend(members.iter().map(|s| s.session_id.clone()));
            groups.push(ProjectGroup::new(Some(node.clone()), members));
            continue;
        };
        let mut members: Vec<SessionSummary> = Vec::new();
        for row in &page.sessions {
            if shown.contains(&row.session_id) {
                continue;
            }
            let row = match sessions.iter().find(|s| same_chat(s, row)) {
                Some(live) => {
                    placed.insert(live.session_id.clone());
                    with_live_state(row.clone(), live)
                }
                None => row.clone(),
            };
            if include_pinned || !row.pinned {
                shown.insert(row.session_id.clone());
                members.push(row);
            }
        }
        let oldest_read = page.has_more.then(|| page.sessions.iter().filter_map(|s| s.updated_at).min()).flatten();
        for s in &sessions {
            if !in_tree(s) || placed.contains(&s.session_id) || shown.contains(&s.session_id) {
                continue;
            }
            placed.insert(s.session_id.clone());
            let older_than_read = oldest_read.is_some_and(|floor| s.updated_at.is_none_or(|t| t < floor));
            if !older_than_read && !members.iter().any(|m| same_chat(m, s)) {
                members.push(s.clone());
            }
        }
        // Last activity first; a stable sort keeps the owner's order between equal times.
        members.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        let mut group = ProjectGroup::new(Some(node.clone()), members);
        group.has_more = page.has_more;
        groups.push(group);
    }
    let rest: Vec<SessionSummary> = sessions
        .into_iter()
        .filter(|s| !placed.contains(&s.session_id) && !shown.contains(&s.session_id))
        .collect();
    if !rest.is_empty() {
        let no_project = tree.projects.into_iter().find(|n| n.is_no_project);
        groups.push(ProjectGroup::new(no_project, rest));
    }
    groups
}

/// A pinned conversation in a gateway's Pinned block: one of a profile's own sessions or a
/// messaging conversation (`HermesAppModel+SessionExtras.swift:34-39`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PinnedRow {
    pub id: String,
    pub profile: String,
    pub session: SessionSummary,
    pub is_messaging: bool,
}

/// A gateway's pinned rows, newest activity first (`HermesAppModel+SessionExtras.swift:86-93`).
#[uniffi::export]
pub fn pinned_rows(groups: Vec<ProfileSessions>) -> Vec<PinnedRow> {
    let mut rows = Vec::new();
    for group in groups {
        let profile = group.profile.name.clone();
        for session in conversation_sessions(group.clone()) {
            if session.pinned {
                rows.push(PinnedRow {
                    id: session.session_id.clone(),
                    profile: profile.clone(),
                    session,
                    is_messaging: false,
                });
            }
        }
        for session in group.messaging {
            if session.pinned {
                rows.push(PinnedRow {
                    id: session.session_id.clone(),
                    profile: profile.clone(),
                    session,
                    is_messaging: true,
                });
            }
        }
    }
    rows.sort_by(|a, b| {
        b.session
            .updated_at
            .unwrap_or(0)
            .cmp(&a.session.updated_at.unwrap_or(0))
    });
    rows
}

/// An action that changes or destroys something on the gateway, waiting for the user's yes
/// (`PendingConfirmation.Kind`, `WorkspaceModels.swift:128-167`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ConfirmationKind {
    DeleteSession { title: String },
    Compress { title: String },
    Undo,
    Rewind { preview: String },
    DeleteProject { name: String },
    KillProcess { command: String },
    StopAllProcesses { running: u32 },
    InterruptSubagent { goal: String },
    GitStage { repo: String, file: Option<String> },
    GitUnstage { repo: String, file: Option<String> },
    GitRevert { repo: String, file: Option<String> },
    WriteFile { path: String },
    GitCommit { repo: String, message: String, push: bool },
    GitPush { repo: String, branch: Option<String> },
    GitCreatePr { repo: String, branch: Option<String> },
    RollbackRestore { label: String, file: Option<String>, all: bool },
    DeleteCronJob { title: String },
    DeleteBot { profile: String, title: String },
    DeleteRoutine { title: String },
}

/// Wording and behaviour of a confirmation dialog (`PendingConfirmation`, `WorkspaceModels.swift:172-279`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ConfirmationText {
    pub heading: String,
    pub message: String,
    pub confirm_label: String,
    pub is_destructive: bool,
    /// Return confirms only what can't destroy anything.
    pub return_confirms: bool,
    /// Compress takes an optional focus topic.
    pub accepts_focus: bool,
}

fn prefix_graphemes(text: &str, max: usize) -> &str {
    match grapheme_starts(text).nth(max) {
        Some(end) => &text[..end],
        None => text,
    }
}

/// Exact confirmation wording for `kind` (`WorkspaceModels.swift:172-279`).
#[uniffi::export]
pub fn confirmation_text(kind: ConfirmationKind) -> ConfirmationText {
    use ConfirmationKind::*;
    let heading = match &kind {
        DeleteSession { title } => format!("Delete “{title}”?"),
        Compress { title } => format!("Compress “{title}”?"),
        Undo => "Undo the last turn?".into(),
        Rewind { .. } => "Rewind to this message?".into(),
        DeleteProject { name } => format!("Delete the project “{name}”?"),
        KillProcess { command } => format!("Kill “{}”?", prefix_graphemes(command, 60)),
        StopAllProcesses { running } => {
            if *running == 1 {
                "Stop the running process?".into()
            } else {
                format!("Stop all {running} running processes?")
            }
        }
        InterruptSubagent { goal } => format!("Stop the subagent “{}”?", prefix_graphemes(goal, 60)),
        GitStage { file, .. } => file
            .as_ref()
            .map(|f| format!("Stage “{f}”?"))
            .unwrap_or_else(|| "Stage all changes?".into()),
        GitUnstage { file, .. } => file
            .as_ref()
            .map(|f| format!("Unstage “{f}”?"))
            .unwrap_or_else(|| "Unstage all changes?".into()),
        GitRevert { file, .. } => file
            .as_ref()
            .map(|f| format!("Discard the changes to “{f}”?"))
            .unwrap_or_else(|| "Discard all changes?".into()),
        WriteFile { path } => {
            let basename = path.split('/').filter(|s| !s.is_empty()).next_back().unwrap_or(path);
            format!("Save changes to “{basename}”?")
        }
        GitCommit { push, .. } => {
            if *push {
                "Commit and push changes?".into()
            } else {
                "Commit changes?".into()
            }
        }
        GitPush { branch, .. } => format!("Push commits on “{}”?", branch.as_deref().unwrap_or("HEAD")),
        GitCreatePr { branch, .. } => {
            format!("Create pull request for “{}”?", branch.as_deref().unwrap_or("current branch"))
        }
        RollbackRestore { label, file, .. } => file
            .as_ref()
            .map(|f| format!("Restore “{f}” from “{label}”?"))
            .unwrap_or_else(|| format!("Restore the checkpoint “{label}”?")),
        DeleteCronJob { title } => format!("Delete the cron job “{title}”?"),
        DeleteBot { title, .. } => format!("Delete the bot “{title}”?"),
        DeleteRoutine { title } => format!("Delete the routine “{title}”?"),
    };

    let message = match &kind {
        DeleteSession { .. } => {
            "The session and its whole history are removed from the gateway. This cannot be undone.".into()
        }
        Compress { .. } => {
            "Hermes summarises the earlier conversation to free context. The summary replaces those messages for the model; it cannot be reversed.".into()
        }
        Undo => {
            "Your last message and Hermes’s reply are removed from the session. The message goes back into the composer. Files the turn changed are not restored.".into()
        }
        Rewind { preview } => {
            format!("“{preview}” and everything after it are removed from the session. The message goes back into the composer. Files are not restored.")
        }
        DeleteProject { .. } => {
            "The project is removed from this profile. Its sessions and folders stay; the sessions are no longer grouped under it.".into()
        }
        KillProcess { .. } => "The process is killed on the gateway host. Its unsaved work is lost.".into(),
        StopAllProcesses { .. } => {
            "Every background process this session started is stopped on the gateway host, and its background delegations are interrupted.".into()
        }
        InterruptSubagent { .. } => {
            "The delegated agent stops where it is. What it already changed stays.".into()
        }
        GitStage { repo, .. } => {
            format!("The change is added to the index of the repository at {repo} on the gateway host.")
        }
        GitUnstage { repo, .. } => {
            format!("The change is taken out of the index of {repo}; the file itself stays as it is.")
        }
        GitRevert { repo, file } => {
            let prefix = if file.is_none() {
                format!("Every uncommitted change in {repo} is discarded, untracked files included.")
            } else {
                "The file goes back to its committed state; if it is untracked, it is deleted.".to_owned()
            };
            format!("{prefix} This happens on the gateway host and cannot be undone.")
        }
        WriteFile { path } => {
            format!("Overwrites {path} on the gateway host through the workspace file API.")
        }
        GitCommit { repo, message, push } => {
            let suffix = if *push { " and pushes to the remote." } else { "." };
            format!(
                "Commits changes in {repo} with message “{}”{suffix}",
                prefix_graphemes(message, 80)
            )
        }
        GitPush { repo, .. } => {
            format!("Pushes committed changes in {repo} to the configured remote.")
        }
        GitCreatePr { repo, .. } => {
            format!("Pushes the branch in {repo} if needed and runs `gh pr create --fill` on the gateway host.")
        }
        RollbackRestore { file, all, .. } => {
            if file.is_some() {
                "The file goes back to how it was at this checkpoint. Other files and the conversation stay as they are.".into()
            } else {
                let edits = if *all {
                    ", your own edits included"
                } else {
                    "; files you edited yourself are kept"
                };
                format!("Files go back to how they were at this checkpoint{edits}. The newest turn is removed from the conversation. This cannot be undone here; the gateway refuses it while a turn runs.")
            }
        }
        DeleteCronJob { .. } => {
            "The job is removed from Hermes on the server for good and stops firing at once.".into()
        }
        DeleteBot { profile, .. } => {
            format!("The “{profile}” profile is deleted on the gateway with its Bot Chat, sessions, memory, skills and routines. This cannot be undone.")
        }
        DeleteRoutine { .. } => {
            "The routine is removed from the bot’s schedule on the gateway and stops firing.".into()
        }
    };

    let confirm_label = match &kind {
        DeleteSession { .. }
        | DeleteProject { .. }
        | DeleteCronJob { .. }
        | DeleteBot { .. }
        | DeleteRoutine { .. } => "Delete",
        Compress { .. } => "Compress",
        Undo => "Undo Turn",
        Rewind { .. } => "Rewind",
        KillProcess { .. } => "Kill",
        StopAllProcesses { .. } | InterruptSubagent { .. } => "Stop",
        GitStage { .. } => "Stage",
        GitUnstage { .. } => "Unstage",
        GitRevert { .. } => "Discard",
        WriteFile { .. } => "Save",
        GitCommit { push, .. } => {
            if *push {
                "Commit & Push"
            } else {
                "Commit"
            }
        }
        GitPush { .. } => "Push",
        GitCreatePr { .. } => "Create PR",
        RollbackRestore { .. } => "Restore",
    }
    .to_owned();

    let is_destructive = !matches!(kind, Compress { .. } | GitStage { .. } | GitUnstage { .. });
    let return_confirms = !is_destructive;
    let accepts_focus = matches!(kind, Compress { .. });

    ConfirmationText {
        heading,
        message,
        confirm_label,
        is_destructive,
        return_confirms,
        accepts_focus,
    }
}

/// Convenience helper for project deletion confirmation wording (`WorkspaceModels.swift:178,206-207,248`).
#[uniffi::export]
pub fn delete_project_confirmation(name: String) -> ConfirmationText {
    confirmation_text(ConfirmationKind::DeleteProject { name })
}

/// Desktop's archived-chat permanent deletion question (`HermesAppModel+SessionExtras.swift:266-268`).
#[uniffi::export]
pub fn archived_deletion_question(title: String) -> String {
    format!("Permanently delete “{title}”? This cannot be undone.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_paths_are_normalised_and_never_climb() {
        assert_eq!(normalize_host_path("/srv//app/./src/").unwrap(), "/srv/app/src");
        assert_eq!(normalize_host_path("/").unwrap(), "/");
        assert_eq!(normalize_host_path("c:\\Users\\ana\\repo").unwrap(), "C:/Users/ana/repo");
        for bad in ["", "src/main.rs", "/srv/../etc/passwd", "/srv/app/..", "/a\0b", "..", "C:repo", "~/x"] {
            assert!(normalize_host_path(bad).is_err(), "{bad:?} must be refused");
        }
        assert_eq!(normalize_host_path("/srv/..hidden").unwrap(), "/srv/..hidden", "a name that starts with dots is a name");
    }

    /// P2-1: the server decodes a path that does not exist literally (`web_server_files.py:99`).
    #[test]
    fn percent_encoded_folder_changes_are_refused() {
        for bad in ["/srv/app/%2e%2e/%2e%2e/etc/x", "/srv/app/%2E%2E", "/srv/app/a%2f..%2fb", "/srv/app/%252e%252e/x", "/srv/app/%2e", "/srv/a%00b", "/srv/a%5cb"] {
            assert!(normalize_host_path(bad).is_err(), "{bad:?} must be refused");
            assert!(confine("/srv/app", bad).is_err(), "{bad:?}");
        }
        for bad in ["%2e%2e/x", "src/%2e%2e/%2e%2e/etc", "a%2fb"] {
            assert!(repo_relative(bad).is_err(), "{bad:?} must be refused");
        }
        assert_eq!(normalize_host_path("/srv/app/100%25 done.txt").unwrap(), "/srv/app/100%25 done.txt", "a plain % stays a name");
        assert_eq!(normalize_host_path("/srv/app/a%20b").unwrap(), "/srv/app/a%20b");
    }

    #[test]
    fn confinement_is_on_segment_boundaries() {
        assert!(confine("/srv/app", "/srv/app").is_ok());
        assert!(confine("/srv/app", "/srv/app/src/a.rs").is_ok());
        assert!(confine("/srv/app", "/srv/apple/a.rs").is_err());
        assert!(confine("/srv/app", "/srv").is_err());
        assert!(confine("/srv/app", "/srv/app/../other").is_err());
        assert!(confine("/", "/etc/hosts").is_ok());
        assert_eq!(workspace_relative_path("/srv/app/".into(), "/srv/app/src/a.rs".into()).as_deref(), Some("src/a.rs"));
        assert_eq!(workspace_relative_path("/srv/app".into(), "/srv/app".into()).as_deref(), Some(""));
        assert_eq!(workspace_relative_path("/srv/app".into(), "/etc/hosts".into()), None);
        assert_eq!(workspace_parent("/srv/app/a.rs".into()).as_deref(), Some("/srv/app"));
        assert_eq!(workspace_parent("/srv".into()).as_deref(), Some("/"));
        assert_eq!(workspace_parent("/".into()), None);
        assert_eq!(workspace_parent("C:/x".into()).as_deref(), Some("C:/"));
    }

    #[test]
    fn composer_references_are_relative_and_quoted_like_the_servers() {
        let r = |p: &str, dir: bool| workspace_reference("/srv/app".into(), p.into(), dir);
        assert_eq!(r("/srv/app/src/a.rs", false).as_deref(), Some("@file:src/a.rs"));
        assert_eq!(r("/srv/app/src", true).as_deref(), Some("@folder:src"));
        assert_eq!(r("/srv/app", true).as_deref(), Some("@folder:."));
        assert_eq!(r("/srv/app/my notes.md", false).as_deref(), Some("@file:`my notes.md`"));
        assert_eq!(r("/srv/app/a`b c.md", false).as_deref(), Some("@file:\"a`b c.md\""));
        assert_eq!(r("/tmp/out.png", false).as_deref(), Some("@file:/tmp/out.png"), "outside the folder: absolute");
        // P2-3: with no session folder known (root `/`), a relative ref would name another file.
        assert_eq!(workspace_reference("/".into(), "/tmp/out.png".into(), false).as_deref(), Some("@file:/tmp/out.png"));
        assert_eq!(workspace_reference("C:/".into(), "C:/x/y.txt".into(), false).as_deref(), Some("@file:C:/x/y.txt"));
        assert_eq!(r("/srv/app/../etc", false), None);
        assert_eq!(r("relative.txt", false), None);
    }

    #[test]
    fn repository_paths_stay_relative() {
        assert_eq!(repo_relative("src//a.rs").unwrap(), "src/a.rs");
        assert_eq!(repo_relative("./README.md").unwrap(), "README.md");
        for bad in ["", "/etc/passwd", "../x", "a/../../x", "C:/x", "."] {
            assert!(repo_relative(bad).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn a_read_resolving_outside_the_folder_is_caught() {
        assert_eq!(resolved_place("/srv/app", "/srv/app/a.txt"), Resolved::Inside);
        assert_eq!(resolved_place("/srv/app", "/etc/hostname"), Resolved::Elsewhere("/etc/hostname".into()));
        assert_eq!(resolved_place("/srv/app", "relative"), Resolved::Invalid);
        assert!(same_relative_tail("/workspace", "/workspace/src/a.rs", "/home/ana/.hermes/sandboxes/s1/src/a.rs"));
        assert!(!same_relative_tail("/srv/app", "/srv/app/src/a.rs", "/other/a.rs"), "the whole relative tail must match");
        assert!(is_container_root("/workspace") && is_container_root("/root/proj"));
        assert!(!is_container_root("/srv/app") && !is_container_root("/workspaces") && !is_container_root("/rooted"));
    }

    #[test]
    fn only_a_root_the_host_does_not_serve_as_itself_can_be_a_sandbox() {
        let host = json!({"entries": [{"name": "a.rs", "path": "/root/proj/a.rs", "isDirectory": false}]});
        assert!(root_is_host_folder("/root/proj", &host), "a root-run gateway's real /root/proj");
        assert!(root_is_host_folder("/root/proj", &json!({"entries": []})), "empty: fails closed");
        assert!(root_is_host_folder("/root/proj", &json!({"entries": [], "error": "EACCES"})), "unreadable: fails closed");
        assert!(!root_is_host_folder("/workspace", &json!({"entries": [], "error": "ENOENT"})));
        let mounted = json!({"entries": [{"name": "a.rs", "path": "/home/ana/.hermes/sandboxes/x/a.rs"}]});
        assert!(!root_is_host_folder("/workspace", &mounted), "the listing itself was translated");
    }

    #[test]
    fn the_roots_resolved_location_comes_from_its_listing() {
        let listing = json!({"entries": [{"name": "a.rs", "path": "/data/app/a.rs", "isDirectory": false}]});
        assert_eq!(listed_root_prefix(&listing).as_deref(), Some("/data/app"));
        let odd = json!({"entries": [{"name": "a.rs", "path": "/data/app/b.rs"}, {"name": "c", "path": "relative/c"}]});
        assert_eq!(listed_root_prefix(&odd), None, "an entry whose path does not end in its name names nothing");
        assert_eq!(listed_root_prefix(&json!({"entries": []})), None);
        assert_eq!(listed_root_prefix(&json!({"entries": [{"name": "x", "path": "/x"}]})).as_deref(), Some("/"));
    }

    #[test]
    fn entries_are_single_segments_of_their_folder() {
        assert_eq!(child_path("/srv/app", "a.rs").as_deref(), Some("/srv/app/a.rs"));
        assert_eq!(child_path("/", "etc").as_deref(), Some("/etc"));
        for bad in ["", ".", "..", "a/b", "a\\b"] {
            assert_eq!(child_path("/srv", bad), None);
        }
    }

    #[test]
    fn data_urls_decode() {
        assert_eq!(decode_base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(decode_base64("aGVsbG8").unwrap(), b"hello");
        assert_eq!(decode_base64("").unwrap(), b"");
        assert!(decode_base64("a").is_none());
        assert!(decode_base64("a*bc").is_none());
        let (mime, bytes) = decode_data_url("data:image/png;base64,iVBORw0KGgo=").unwrap();
        assert_eq!((mime.as_str(), &bytes[..4]), ("image/png", &[0x89, b'P', b'N', b'G'][..]));
        assert!(decode_data_url("data:text/plain,hello").is_none(), "only base64 payloads");
        assert!(decode_data_url("https://x/a.png").is_none());
    }

    #[test]
    fn checkpoints_and_scopes_are_checked() {
        assert!(checkpoint_ref("ab12cd").is_ok());
        assert!(checkpoint_ref("2").is_ok());
        assert!(checkpoint_ref("").is_err());
        assert!(checkpoint_ref("a b").is_err());
        assert_eq!(review_scope("").unwrap(), "uncommitted");
        assert_eq!(review_scope("branch").unwrap(), "branch");
        assert!(review_scope("lastTurn").is_err());
    }

    fn summary(id: &str, updated: u64, pinned: bool, source: Option<&str>) -> SessionSummary {
        SessionSummary {
            session_id: id.into(),
            profile: "default".into(),
            title: Some(id.into()),
            updated_at: Some(updated),
            started_at: Some(1000),
            message_count: 2,
            running: false,
            preview: None,
            model: None,
            source: source.map(str::to_owned),
            lineage_root_id: None,
            chat_id: None,
            chat_type: None,
            chat_name: None,
            thread_id: None,
            thread_name: None,
            pinned,
            unread: false,
            archived: false,
            ended: false,
        }
    }

    fn node(id: &str, label: &str, path: Option<&str>, sessions: &[&str], no_project: bool) -> ProjectNode {
        ProjectNode {
            id: id.into(),
            label: label.into(),
            path: path.map(str::to_owned),
            color: None,
            icon: None,
            is_auto: false,
            is_no_project: no_project,
            session_count: sessions.len() as u32,
            last_active: None,
            session_ids: sessions.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    #[test]
    fn sessions_group_by_project_in_the_trees_order() {
        let rows: Vec<SessionSummary> = ["a", "b", "c", "d"]
            .into_iter()
            .map(|id| summary(id, 2000, false, None))
            .collect();
        let tree = ProjectTree {
            projects: vec![
                node("p1", "API", Some("/srv/api"), &["c", "a"], false),
                node("p2", "Empty", Some("/srv/e"), &[], false),
                node("home", "Home", None, &["d"], true),
            ],
            active_id: Some("p1".into()),
        };
        let groups = group_sessions_by_project(rows, tree);
        assert_eq!(
            groups.iter().map(|g| g.title.as_str()).collect::<Vec<_>>(),
            vec!["API", "Empty", "No Project"]
        );
        assert_eq!(
            groups[0]
                .sessions
                .iter()
                .map(|s| s.session_id.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "c"],
            "listing order kept inside a project"
        );
        assert_eq!(
            groups[2]
                .sessions
                .iter()
                .map(|s| s.session_id.as_str())
                .collect::<Vec<_>>(),
            vec!["b", "d"],
            "everything else lands outside any project"
        );
    }

    fn ids(rows: &[SessionSummary]) -> Vec<&str> {
        rows.iter().map(|s| s.session_id.as_str()).collect()
    }

    fn page(rows: Vec<SessionSummary>, next_cursor: Option<&str>) -> ProjectSessionsPage {
        ProjectSessionsPage { sessions: rows, has_more: next_cursor.is_some(), next_cursor: next_cursor.map(str::to_owned) }
    }

    fn api_tree(api_ids: &[&str]) -> ProjectTree {
        ProjectTree {
            projects: vec![
                node("p1", "API", Some("/srv/api"), api_ids, false),
                node("p2", "Site", Some("/srv/site"), &["s1"], false),
                node("home", "Home", None, &["x"], true),
            ],
            active_id: None,
        }
    }

    /// The live case: the project's newest chat is in neither recents feed, so grouping the feed
    /// alone loses it; the project's own list keeps it, and a project without a page (not read,
    /// or an older gateway) is grouped from the feed as before.
    #[test]
    fn a_chat_only_the_project_lists_is_grouped_under_it() {
        let feed = vec![summary("b", 2000, false, None), summary("s1", 1900, false, None), summary("x", 1800, false, None)];
        let pages = HashMap::from([("p1".to_owned(), page(vec![summary("retired", 3000, false, None), summary("b", 2000, false, None)], None))]);
        let tree = api_tree(&["retired", "b"]);

        let before = group_sessions_by_project(feed.clone(), tree.clone());
        assert_eq!(ids(&before[0].sessions), vec!["b"], "the feed alone loses the retired chat");

        let groups = group_project_sessions(feed.clone(), tree.clone(), pages, false);
        assert_eq!(groups.iter().map(|g| g.title.as_str()).collect::<Vec<_>>(), vec!["API", "Site", "No Project"]);
        assert_eq!(ids(&groups[0].sessions), vec!["retired", "b"], "the project's own rows, newest first");
        assert!(!groups[0].has_more);
        assert_eq!(ids(&groups[1].sessions), vec!["s1"], "no page: the feed's rows, as before");
        assert_eq!(ids(&groups[2].sessions), vec!["x"], "each chat once: none of the project's leak into No Project");

        let none = group_project_sessions(feed.clone(), tree.clone(), HashMap::new(), false);
        assert_eq!(none, group_sessions_by_project(feed, tree), "without pages it is today's grouping");
    }

    #[test]
    fn a_projects_rows_take_the_feeds_live_state() {
        let mut stale = summary("a", 1000, false, None);
        stale.title = Some("Old title".into());
        stale.message_count = 4;
        let mut live = summary("a", 2500, false, None);
        live.title = Some("Renamed".into());
        live.running = true;
        live.unread = true;
        live.preview = Some("newest reply".into());
        live.message_count = 6;
        // A feed row older than the page's keeps the page's title and activity.
        let mut fresh = summary("c", 3000, false, None);
        fresh.title = Some("Page title".into());
        let mut behind = summary("c", 1500, false, None);
        behind.title = Some("Feed title".into());
        let pages = HashMap::from([("p1".to_owned(), page(vec![fresh, stale], None))]);
        let groups = group_project_sessions(vec![live, behind], api_tree(&["a", "c"]), pages, false);
        let rows = &groups[0].sessions;
        assert_eq!(ids(rows), vec!["c", "a"]);
        let a = &rows[1];
        assert_eq!((a.title.as_deref(), a.updated_at, a.running, a.unread), (Some("Renamed"), Some(2500), true, true));
        assert_eq!((a.preview.as_deref(), a.message_count), (Some("newest reply"), 6));
        assert_eq!((rows[0].title.as_deref(), rows[0].updated_at), (Some("Page title"), Some(3000)));
        assert!(groups.iter().all(|g| g.project.as_ref().is_some_and(|p| !p.is_no_project)), "nothing left over");
    }

    /// A chat made since the page was read is shown at once; an older one the tree places here waits
    /// for "Load older", so the list never skips the chats in between.
    #[test]
    fn feed_rows_the_pages_have_not_reached_wait_for_load_older() {
        let feed = vec![summary("new", 9000, false, None), summary("old", 100, false, None)];
        let pages = HashMap::from([(
            "p1".to_owned(),
            page(vec![summary("p-500", 500, false, None), summary("p-400", 400, false, None)], Some("cur-1")),
        )]);
        let groups = group_project_sessions(feed, api_tree(&["new", "old", "p-500", "p-400"]), pages, false);
        assert_eq!(ids(&groups[0].sessions), vec!["new", "p-500", "p-400"]);
        assert!(groups[0].has_more);
        assert!(groups.iter().all(|g| !ids(&g.sessions).contains(&"old")), "older than the pages: not shown, nor in No Project");
    }

    #[test]
    fn pinned_chats_stay_out_of_projects_unless_asked() {
        let pages = HashMap::from([("p1".to_owned(), page(vec![summary("pin", 2000, true, None), summary("a", 1000, false, None)], None))]);
        let without = group_project_sessions(Vec::new(), api_tree(&["pin", "a"]), pages.clone(), false);
        assert_eq!(ids(&without[0].sessions), vec!["a"]);
        let with = group_project_sessions(Vec::new(), api_tree(&["pin", "a"]), pages, true);
        assert_eq!(ids(&with[0].sessions), vec!["pin", "a"]);
    }

    /// The feed names a compressed chat by its root, the project by its newest segment: one row.
    #[test]
    fn a_compressed_chat_named_by_its_root_in_the_feed_is_one_row() {
        let mut tip = summary("tip", 2000, false, None);
        tip.lineage_root_id = Some("root".into());
        let mut live = summary("root", 2100, false, None);
        live.running = true;
        let pages = HashMap::from([("p1".to_owned(), page(vec![tip], None))]);
        let groups = group_project_sessions(vec![live], api_tree(&["root"]), pages, false);
        assert_eq!(ids(&groups[0].sessions), vec!["tip"]);
        assert!(groups[0].sessions[0].running);
        assert_eq!(groups.len(), 2, "API and Site; no leftover row for the root");
    }

    /// The newer read gives the turn state: a feed read before the turn started does not clear the
    /// project row's running mark, and a project row read before it ended does not keep it. Unread
    /// always comes from the feed.
    #[test]
    fn the_newer_read_gives_the_turn_state_and_the_feed_the_unread_mark() {
        let mut page_row = summary("a", 2000, false, None);
        page_row.running = true;
        page_row.title = Some("Page title".into());
        let mut older_feed = summary("a", 1000, false, None);
        older_feed.unread = true;
        older_feed.pinned = true;
        older_feed.title = Some("Old feed title".into());
        let pages = HashMap::from([("p1".to_owned(), page(vec![page_row.clone()], None))]);
        let groups = group_project_sessions(vec![older_feed.clone()], api_tree(&["a"]), pages, true);
        let a = &groups[0].sessions[0];
        assert_eq!((a.running, a.pinned, a.unread, a.title.as_deref(), a.updated_at), (true, false, true, Some("Page title"), Some(2000)));

        let mut newer_feed = older_feed;
        newer_feed.updated_at = Some(3000);
        newer_feed.running = false;
        newer_feed.title = Some("Renamed".into());
        let pages = HashMap::from([("p1".to_owned(), page(vec![page_row], None))]);
        let groups = group_project_sessions(vec![newer_feed], api_tree(&["a"]), pages, true);
        let a = &groups[0].sessions[0];
        assert_eq!((a.running, a.pinned, a.unread, a.title.as_deref(), a.updated_at), (false, true, true, Some("Renamed"), Some(3000)));
    }

    /// The chat compressed again between the feed's read and the project's: two segments naming
    /// the same root are one row.
    #[test]
    fn two_segments_of_one_compressed_chat_are_one_row() {
        let mut new_tip = summary("seg-2", 3000, false, None);
        new_tip.lineage_root_id = Some("root".into());
        let mut old_tip = summary("seg-1", 2000, false, None);
        old_tip.lineage_root_id = Some("root".into());
        old_tip.unread = true;
        let pages = HashMap::from([("p1".to_owned(), page(vec![new_tip], None))]);
        let groups = group_project_sessions(vec![old_tip], api_tree(&["seg-1"]), pages, false);
        assert_eq!(ids(&groups[0].sessions), vec!["seg-2"]);
        assert!(groups[0].sessions[0].unread, "the feed's mark on the same chat");
        assert_eq!(groups.len(), 2, "API and Site; no leftover row for the older segment");
    }

    #[test]
    fn load_older_appends_each_chat_once_and_takes_the_older_pages_cursor() {
        let first = page(vec![summary("c", 300, false, None), summary("b", 200, false, None)], Some("cur-1"));
        let second = page(vec![summary("b", 200, false, None), summary("a", 100, false, None)], None);
        let all = append_project_sessions(first, second);
        assert_eq!(ids(&all.sessions), vec!["c", "b", "a"]);
        assert_eq!((all.has_more, all.next_cursor), (false, None));
    }

    #[test]
    fn return_confirms_only_non_destructive_actions_and_project_confirmation_wording_is_exact() {
        assert!(!confirmation_text(ConfirmationKind::DeleteSession { title: "S1".into() }).return_confirms);
        assert!(!confirmation_text(ConfirmationKind::Undo).return_confirms);
        let project_confirm = delete_project_confirmation("API v2".into());
        assert!(!project_confirm.return_confirms);
        assert!(project_confirm.is_destructive);
        assert_eq!(project_confirm.heading, "Delete the project “API v2”?");
        assert_eq!(
            project_confirm.message,
            "The project is removed from this profile. Its sessions and folders stay; the sessions are no longer grouped under it."
        );
        assert_eq!(project_confirm.confirm_label, "Delete");
        assert!(confirmation_text(ConfirmationKind::Compress { title: "S1".into() }).return_confirms);
        assert!(confirmation_text(ConfirmationKind::Compress { title: "S1".into() }).accepts_focus);
        assert_eq!(
            archived_deletion_question("Older".into()),
            "Permanently delete “Older”? This cannot be undone."
        );
    }

    #[test]
    fn pinned_rows_collect_own_and_messaging_sessions_newest_first() {
        use crate::models::ProfileSummary;
        let groups = vec![ProfileSessions {
            profile: ProfileSummary::named("default", true),
            sessions: vec![
                summary("a", 1500, true, None),
                summary("b", 2000, false, None),
                summary("cron1", 4000, true, Some("cron")),
            ],
            error: None,
            messaging: vec![
                summary("tg1", 3000, true, Some("telegram")),
                summary("tg2", 2500, false, Some("telegram")),
            ],
            messaging_error: None,
        }];
        let pinned = pinned_rows(groups);
        assert_eq!(
            pinned.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            vec!["tg1", "a"]
        );
        assert_eq!(
            pinned.iter().map(|r| r.is_messaging).collect::<Vec<_>>(),
            vec![true, false]
        );
    }
}
