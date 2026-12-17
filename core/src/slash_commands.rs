//! How the app fulfils a typed slash command: desktop's registry
//! (`apps/desktop/src/lib/desktop-slash-commands.ts`), so every client routes `/new`, `/undo`,
//! `/model`, … the same way instead of sending them all to `slash.exec`, which the shared gateway
//! runs only for its reviewed read and control commands (`gateway/session_commands.py`).
//!
//! A command resolves to a local action, a picker, a gateway run (`slash.exec`) or a reason it has
//! no surface here. The live `commands.catalog` (its `commands` and `canon`) refines the offline
//! tables, as `specFromCatalog` does.

use std::collections::HashMap;

use crate::models::CommandEntry;

/// A command the client handles itself (`DesktopActionId`). Each client decides which it
/// supports; the others say so instead of reaching the gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum SlashAction {
    Agents,
    Background,
    Branch,
    Browser,
    Btw,
    Compress,
    Config,
    Export,
    Handoff,
    Hatch,
    Help,
    History,
    Import,
    Journey,
    New,
    Palette,
    Pet,
    Profile,
    Queue,
    Reasoning,
    Retry,
    Rollback,
    Save,
    Skin,
    Steer,
    Stop,
    Timestamps,
    Title,
    Undo,
    Wake,
    Yolo,
}

/// A command fulfilled by a picker (`DesktopPickerId`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum SlashPicker {
    Model,
    Session,
}

/// What to do with a typed command.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum SlashSurface {
    Action { action: SlashAction },
    Picker { picker: SlashPicker },
    /// Run it on the gateway (`slash.exec`). `blocked` is why this subcommand may not run from the
    /// app (`desktopSubcommandUnavailableMessage`); send nothing then.
    Exec { blocked: Option<String> },
    /// A known command with no surface in the app: the reason to show (`UNAVAILABLE_MESSAGE`).
    Unavailable { message: String },
}

/// A typed command, resolved.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SlashRoute {
    /// The canonical command, slash included (`/new` for `/clear`).
    pub name: String,
    /// What followed the command token, trimmed.
    pub arg: String,
    pub surface: SlashSurface,
}

/// A row of `/help`: an offered command and what it does.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SlashHelpRow {
    pub name: String,
    pub aliases: Vec<String>,
    pub description: String,
}

#[derive(Clone, Copy)]
enum Local {
    Action(SlashAction),
    Picker(SlashPicker),
    /// `slash.exec`; `Some` limits the subcommands the app may forward.
    Exec(Option<&'static [&'static str]>),
}

struct Spec {
    name: &'static str,
    aliases: &'static [&'static str],
    description: &'static str,
    surface: Local,
    /// Left out of completions and `/help` (the model picker lives on the composer).
    hidden: bool,
}

const fn spec(name: &'static str, aliases: &'static [&'static str], description: &'static str, surface: Local) -> Spec {
    Spec { name, aliases, description, surface, hidden: false }
}

use Local::{Action as A, Picker as P};
use SlashAction as Act;

/// `DESKTOP_COMMAND_SPECS`: the commands the client fulfils, and the two exec rows desktop curates.
/// Desktop sends `/status` to `session.status`; here it stays `slash.exec`, which answers it too.
const SPECS: &[Spec] = &[
    spec("/new", &["/reset", "/clear"], "Start a new chat", A(Act::New)),
    spec("/stop", &[], "Stop the active turn and background processes", A(Act::Stop)),
    spec("/branch", &["/fork"], "Branch this conversation into a new chat", A(Act::Branch)),
    spec("/yolo", &[], "Toggle YOLO: approve dangerous commands without asking", A(Act::Yolo)),
    spec("/reasoning", &[], "Reasoning effort [<level>]", A(Act::Reasoning)),
    spec("/wake", &[], "Control the wake-word listener [on|off|status]", A(Act::Wake)),
    spec("/handoff", &[], "Hand off this session to a messaging platform", A(Act::Handoff)),
    spec("/profile", &[], "Switch the active Hermes profile", A(Act::Profile)),
    spec("/skin", &[], "Switch the theme or cycle to the next one", A(Act::Skin)),
    spec("/title", &[], "Rename the current session", A(Act::Title)),
    spec("/help", &["/commands"], "Show slash commands", A(Act::Help)),
    spec("/browser", &[], "Manage the agent browser [connect|disconnect|status]", A(Act::Browser)),
    spec("/journey", &["/learning", "/memory-graph"], "Open the memory graph: skills and memories over time", A(Act::Journey)),
    Spec { name: "/model", aliases: &[], description: "Switch the model for this session", surface: P(SlashPicker::Model), hidden: true },
    spec("/resume", &["/sessions", "/switch"], "Resume a saved session", P(SlashPicker::Session)),
    spec("/compress", &["/compact"], "Compress this conversation's context [focus]", A(Act::Compress)),
    spec("/btw", &[], "Ask a side question without interrupting the conversation", A(Act::Btw)),
    spec("/bg", &["/background"], "Run a prompt in a background session", A(Act::Background)),
    spec("/undo", &[], "Back up N user turns and re-prompt (default 1)", A(Act::Undo)),
    spec("/retry", &[], "Retry the last message (resend it to the agent)", A(Act::Retry)),
    spec("/steer", &["/s"], "Add a message after the next tool call without interrupting", A(Act::Steer)),
    spec("/queue", &["/q"], "Queue a prompt for the next turn", A(Act::Queue)),
    spec("/pet", &[], "Toggle or adopt a mascot", A(Act::Pet)),
    spec("/hatch", &["/generate-pet"], "Generate a new pet", A(Act::Hatch)),
    spec("/rollback", &[], "List, diff or restore filesystem checkpoints", A(Act::Rollback)),
    spec("/agents", &["/tasks"], "Show active subagents and background processes", A(Act::Agents)),
    spec("/config", &[], "Show current configuration", A(Act::Config)),
    spec("/history", &[], "Show conversation history", A(Act::History)),
    spec("/save", &[], "Save the transcript to a file [json|md|html] [filename] [redact]", A(Act::Save)),
    spec("/export", &[], "Export a profile to a shareable archive", A(Act::Export)),
    spec("/import", &[], "Import a shared profile archive as a new profile", A(Act::Import)),
    spec("/timestamps", &["/ts"], "Toggle message timestamps [on|off|status]", A(Act::Timestamps)),
    spec("/palette", &[], "Open the command palette", A(Act::Palette)),
    spec("/status", &[], "Show current session status", Local::Exec(None)),
    spec("/skills", &[], "Review staged skill writes and approval mode",
         Local::Exec(Some(&["pending", "approve", "reject", "diff", "approval"]))),
];

/// `desktop-slash-registry.json` (hermes-agent 1a71782f17): every registry command's desktop
/// disposition — `None` offered, else `hidden` or why it has no desktop surface. The live catalog
/// answers first; this covers the gap before it does.
const REGISTRY: &[(&str, Option<&str>)] = &[
    ("/agents", None), ("/approvals", None), ("/approve", None), ("/autoprune", None), ("/battery", None),
    ("/bg", None), ("/blueprint", None), ("/bp", None), ("/branch", None), ("/browser", None), ("/btw", None),
    ("/bundles", None), ("/busy", Some("terminal")), ("/clear", Some("terminal")), ("/codex-runtime", None),
    ("/codex_runtime", None), ("/commands", None), ("/compact", None), ("/compose", None), ("/compress", None),
    ("/config", None), ("/context", None), ("/copy", Some("terminal")), ("/cron", Some("terminal")),
    ("/ctx", None), ("/curator", Some("advanced")), ("/debug", None), ("/deny", None), ("/diff", None),
    ("/discard", None), ("/egress", None), ("/exit", Some("terminal")), ("/export", None),
    ("/fast", Some("advanced")), ("/focus", None), ("/footer", Some("terminal")), ("/fork", None),
    ("/gateway", Some("terminal")), ("/generate-pet", None), ("/goal", None), ("/handoff", None),
    ("/hatch", None), ("/hb", None), ("/heartbeat", None), ("/help", None), ("/history", None),
    ("/image", Some("terminal")), ("/import", None), ("/indicator", Some("terminal")), ("/init", None),
    ("/insights", Some("advanced")), ("/journey", None), ("/kanban", Some("advanced")), ("/learn", None),
    ("/learning", None), ("/login", Some("settings")), ("/loop", None), ("/memory", None),
    ("/memory-graph", None), ("/moa", None), ("/model", Some("hidden")), ("/new", None), ("/palette", None),
    ("/paste", Some("terminal")), ("/pause", None), ("/personality", None), ("/pet", None), ("/plan", None),
    ("/platform", None), ("/platforms", Some("terminal")), ("/plugins", Some("terminal")),
    ("/proactive", None), ("/profile", None), ("/prompt", None), ("/q", None), ("/queue", None),
    ("/quit", Some("terminal")), ("/reasoning", None), ("/redraw", Some("terminal")), ("/refine", None),
    ("/reload", Some("terminal")), ("/reload-mcp", Some("advanced")), ("/reload-skills", Some("advanced")),
    ("/reload_mcp", Some("advanced")), ("/reload_skills", Some("advanced")), ("/reset", None),
    ("/restart", Some("terminal")), ("/resume", None), ("/retry", None), ("/review", None),
    ("/rewind", Some("terminal")), ("/rollback", None), ("/s", None), ("/save", None),
    ("/sb", Some("terminal")), ("/sessions", None), ("/set-home", Some("terminal")),
    ("/sethome", Some("terminal")), ("/skills", None), ("/skin", None), ("/snap", Some("terminal")),
    ("/snapshot", Some("terminal")), ("/start", None), ("/status", None), ("/statusbar", Some("terminal")),
    ("/steer", None), ("/stop", None), ("/subgoal", None), ("/subscription", None), ("/suggest", None),
    ("/suggestions", None), ("/tasks", None), ("/timestamps", None), ("/title", None), ("/tools", None),
    ("/toolsets", Some("terminal")), ("/topic", None), ("/topup", None), ("/ts", None), ("/undo", None),
    ("/update", Some("terminal")), ("/upgrade", None), ("/usage", None), ("/v", None),
    ("/verbose", Some("terminal")), ("/version", None), ("/voice", Some("composer-voice")), ("/wake", None),
    ("/whoami", None), ("/worktree", Some("terminal")), ("/yolo", None),
];

/// `TS_ONLY_NO_DESKTOP_SURFACE`: commands the Python registry never heard of.
const TS_ONLY: &[(&str, &str)] =
    &[("/pets", "settings"), ("/density", "terminal"), ("/details", "terminal"), ("/logs", "terminal"), ("/mouse", "terminal")];

const REASONS: &[&str] = &["advanced", "composer-voice", "messaging", "settings", "terminal"];

/// `UNAVAILABLE_MESSAGE`, worded for this app.
fn unavailable_message(reason: &str, command: &str) -> String {
    match reason {
        "advanced" => format!("{command} isn't offered in this app. Use the matching control here, or the terminal interface."),
        "composer-voice" => "Voice chat isn't available in this app yet.".to_owned(),
        "messaging" => format!("{command} is only used from messaging platforms."),
        "settings" => format!("{command} isn't available in this app yet. Use the terminal interface."),
        _ => format!("{command} is only available in the terminal interface."),
    }
}

/// `normalizeCommand`: the first token, lower case, with its slash.
fn normalize(text: &str) -> String {
    let trimmed = text.trim();
    let token = trimmed.split_whitespace().next().unwrap_or("");
    let token = token.to_lowercase();
    if token.starts_with('/') { token } else { format!("/{token}") }
}

fn local_spec(name: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|s| s.name == name)
}

fn local_alias(name: &str) -> Option<&'static str> {
    SPECS.iter().find(|s| s.aliases.contains(&name)).map(|s| s.name)
}

fn is_local_name(name: &str) -> bool {
    local_spec(name).is_some() || local_alias(name).is_some()
}

/// The live catalog's row for a command, by name or alias (`catalogMeta`).
fn catalog_entry<'a>(catalog: &'a [CommandEntry], name: &str) -> Option<&'a CommandEntry> {
    catalog.iter().find(|e| e.name.eq_ignore_ascii_case(name))
        .or_else(|| catalog.iter().find(|e| e.aliases.iter().any(|a| a.eq_ignore_ascii_case(name))))
}

/// `canonicalDesktopSlashCommand`: a local alias, else the catalog's `canon`, else the name.
fn canonical(normalized: &str, catalog: &[CommandEntry]) -> String {
    if let Some(name) = local_alias(normalized) {
        return name.to_owned();
    }
    catalog.iter()
        .find(|e| e.aliases.iter().any(|a| a.eq_ignore_ascii_case(normalized)))
        .map(|e| e.name.to_lowercase())
        .unwrap_or_else(|| normalized.to_owned())
}

/// The offline row of a command no local spec curates (`registryDerivedSpecs`, `TS_ONLY`):
/// `Some(None)` offered (plain exec), `Some(Some(reason))` unavailable, `None` unknown or hidden.
fn offline_row(name: &str) -> Option<Option<&'static str>> {
    if is_local_name(name) {
        return None;
    }
    if let Some((_, reason)) = TS_ONLY.iter().find(|(n, _)| *n == name) {
        return Some(Some(reason));
    }
    match REGISTRY.iter().find(|(n, _)| *n == name)?.1 {
        None => Some(None),
        Some(reason) if REASONS.contains(&reason) => Some(Some(reason)),
        Some(_) => None,
    }
}

/// What the app does with a command: local spec, live catalog, offline registry, in that order
/// of authority (`resolveDesktopCommand`). `None` for a command nobody lists (a skill or plugin
/// command the gateway owns), which runs on the gateway.
enum Resolved {
    Local(&'static Spec, Option<Vec<String>>),
    Exec { hidden: bool, subcommands: Option<Vec<String>> },
    Unavailable(String),
}

fn resolve(name: &str, catalog: &[CommandEntry]) -> Option<Resolved> {
    let from_catalog = catalog_entry(catalog, name).filter(|e| e.in_registry).map(|e| {
        match e.desktop.as_deref().filter(|d| REASONS.contains(d)) {
            Some(reason) => Resolved::Unavailable(reason.to_owned()),
            None => Resolved::Exec {
                hidden: e.desktop.as_deref() == Some("hidden"),
                subcommands: e.desktop_subcommands.clone(),
            },
        }
    });
    if let Some(spec) = local_spec(name) {
        // The catalog may narrow a local exec row's subcommands; a local spec otherwise wins.
        let subcommands = match &from_catalog {
            Some(Resolved::Exec { subcommands: Some(list), .. }) => Some(list.clone()),
            _ => None,
        };
        return Some(Resolved::Local(spec, subcommands));
    }
    if let Some(found) = from_catalog {
        return Some(found);
    }
    match offline_row(name)? {
        None => Some(Resolved::Exec { hidden: false, subcommands: None }),
        Some(reason) => Some(Resolved::Unavailable(reason.to_owned())),
    }
}

/// `desktopSubcommandUnavailableMessage`: why `arg`'s first token may not run from the app.
fn subcommand_block(command: &str, allowed: &[String], arg: &str) -> Option<String> {
    if allowed.is_empty() {
        return Some(format!("{command} is not available in this app. Use the terminal for it."));
    }
    let list = allowed.join(", ");
    let first = arg.split_whitespace().next().unwrap_or("").to_lowercase();
    if first.is_empty() {
        return Some(format!("{command} needs a subcommand here: {list}."));
    }
    if !allowed.iter().any(|s| s.eq_ignore_ascii_case(&first)) {
        return Some(format!("{command} {first} is not available in this app. Use the terminal for it. Available here: {list}."));
    }
    None
}

/// Resolve a typed slash command against the gateway's catalog (empty when not loaded yet).
/// `None` for text that names no command (`/` alone, `/ text`).
#[uniffi::export]
pub fn resolve_slash_command(text: String, catalog: Vec<CommandEntry>) -> Option<SlashRoute> {
    let trimmed = text.trim();
    let name = normalize(trimmed);
    if name == "/" {
        return None;
    }
    let token_len = trimmed.split_whitespace().next().map(str::len).unwrap_or(0);
    let arg = trimmed[token_len..].trim().to_owned();
    let canonical = canonical(&name, &catalog);
    let surface = match resolve(&canonical, &catalog) {
        Some(Resolved::Local(spec, narrowed)) => match spec.surface {
            Local::Action(action) => SlashSurface::Action { action },
            Local::Picker(picker) => SlashSurface::Picker { picker },
            Local::Exec(list) => {
                let allowed = narrowed.or_else(|| list.map(|l| l.iter().map(|s| (*s).to_owned()).collect()));
                SlashSurface::Exec { blocked: allowed.and_then(|a| subcommand_block(&canonical, &a, &arg)) }
            }
        },
        Some(Resolved::Exec { subcommands, .. }) => {
            SlashSurface::Exec { blocked: subcommands.and_then(|a| subcommand_block(&canonical, &a, &arg)) }
        }
        Some(Resolved::Unavailable(reason)) => SlashSurface::Unavailable { message: unavailable_message(&reason, &canonical) },
        None => SlashSurface::Exec { blocked: None },
    };
    Some(SlashRoute { name: canonical, arg, surface })
}

/// Whether completions should offer `command` (`/name` or `name`): not one without a surface here,
/// nor one the registry hides (`/model`, whose picker is on the composer).
#[uniffi::export]
pub fn slash_command_offered(command: String, catalog: Vec<CommandEntry>) -> bool {
    let canonical = canonical(&normalize(&command), &catalog);
    match resolve(&canonical, &catalog) {
        Some(Resolved::Local(spec, _)) => !spec.hidden,
        Some(Resolved::Exec { hidden, .. }) => !hidden,
        Some(Resolved::Unavailable(_)) => false,
        None => true,
    }
}

/// `/help`: the app's own commands and the gateway's offered ones, by name.
#[uniffi::export]
pub fn slash_help(catalog: Vec<CommandEntry>) -> Vec<SlashHelpRow> {
    let mut rows: HashMap<String, SlashHelpRow> = HashMap::new();
    for spec in SPECS.iter().filter(|s| !s.hidden) {
        rows.insert(spec.name.to_owned(), SlashHelpRow {
            name: spec.name.to_owned(),
            aliases: spec.aliases.iter().map(|a| (*a).to_owned()).collect(),
            description: spec.description.to_owned(),
        });
    }
    for entry in &catalog {
        let name = entry.name.to_lowercase();
        if rows.contains_key(&name) || local_alias(&name).is_some() || !slash_command_offered(name.clone(), catalog.clone()) {
            continue;
        }
        rows.insert(name.clone(), SlashHelpRow { name, aliases: entry.aliases.clone(), description: entry.description.clone() });
    }
    let mut out: Vec<SlashHelpRow> = rows.into_values().collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, desktop: Option<&str>, aliases: &[&str]) -> CommandEntry {
        CommandEntry {
            name: name.into(),
            description: format!("{name} from the catalog"),
            category: None,
            desktop: desktop.map(Into::into),
            argument_mode: None,
            desktop_subcommands: None,
            aliases: aliases.iter().map(|a| (*a).to_owned()).collect(),
            in_registry: true,
        }
    }

    fn route(text: &str, catalog: &[CommandEntry]) -> SlashRoute {
        resolve_slash_command(text.into(), catalog.to_vec()).expect("a command")
    }

    #[test]
    fn local_commands_and_their_aliases_are_actions_or_pickers() {
        let r = route("/clear", &[]);
        assert_eq!((r.name.as_str(), r.surface), ("/new", SlashSurface::Action { action: SlashAction::New }));
        assert_eq!(route("/UNDO 2", &[]).surface, SlashSurface::Action { action: SlashAction::Undo });
        assert_eq!(route("/undo 2", &[]).arg, "2");
        assert_eq!(route("/s  go left ", &[]).arg, "go left");
        assert_eq!(route("/s go left", &[]).surface, SlashSurface::Action { action: SlashAction::Steer });
        assert_eq!(route("/model gpt-5", &[]).surface, SlashSurface::Picker { picker: SlashPicker::Model });
        assert_eq!(route("/sessions", &[]).surface, SlashSurface::Picker { picker: SlashPicker::Session });
        assert_eq!(route("compact keep the plan", &[]).name, "/compress", "the slash is optional");
    }

    #[test]
    fn the_offline_registry_routes_known_commands_before_the_catalog_answers() {
        assert_eq!(route("/tools", &[]).surface, SlashSurface::Exec { blocked: None });
        assert_eq!(route("/usage", &[]).surface, SlashSurface::Exec { blocked: None });
        let SlashSurface::Unavailable { message } = route("/toolsets", &[]).surface else { panic!("terminal-only") };
        assert_eq!(message, "/toolsets is only available in the terminal interface.");
        assert!(matches!(route("/voice", &[]).surface, SlashSurface::Unavailable { .. }));
        assert!(matches!(route("/logs", &[]).surface, SlashSurface::Unavailable { .. }), "a TS-only terminal toggle");
        assert_eq!(route("/my-skill do it", &[]).surface, SlashSurface::Exec { blocked: None }, "unknown: the gateway owns it");
        assert!(resolve_slash_command("/".into(), vec![]).is_none());
        assert!(resolve_slash_command("/ text".into(), vec![]).is_none());
    }

    #[test]
    fn the_live_catalog_overrides_the_offline_rows_and_resolves_its_aliases() {
        let catalog = vec![entry("/tools", Some("terminal"), &[]), entry("/version", None, &["/v"]), entry("/clear", Some("terminal"), &[])];
        assert!(matches!(route("/tools", &catalog).surface, SlashSurface::Unavailable { .. }), "the catalog answers first");
        let v = route("/v", &catalog);
        assert_eq!((v.name.as_str(), v.surface), ("/version", SlashSurface::Exec { blocked: None }));
        assert_eq!(route("/clear", &catalog).surface, SlashSurface::Action { action: SlashAction::New }, "a local alias wins");
    }

    #[test]
    fn a_narrowed_command_forwards_only_its_allowed_subcommands() {
        assert_eq!(route("/skills pending", &[]).surface, SlashSurface::Exec { blocked: None });
        let SlashSurface::Exec { blocked: Some(why) } = route("/skills", &[]).surface else { panic!("bare /skills is gated") };
        assert_eq!(why, "/skills needs a subcommand here: pending, approve, reject, diff, approval.");
        let SlashSurface::Exec { blocked: Some(why) } = route("/skills install x", &[]).surface else { panic!("gated") };
        assert!(why.starts_with("/skills install is not available in this app."));
        let mut narrowed = entry("/skills", None, &[]);
        narrowed.desktop_subcommands = Some(vec!["pending".into()]);
        let SlashSurface::Exec { blocked: Some(why) } = route("/skills approve", &[narrowed]).surface else { panic!("catalog narrows") };
        assert!(why.ends_with("Available here: pending."));
    }

    #[test]
    fn completions_leave_out_hidden_and_unavailable_commands() {
        assert!(slash_command_offered("new".into(), vec![]));
        assert!(slash_command_offered("/tools".into(), vec![]));
        assert!(slash_command_offered("/some-skill".into(), vec![]));
        assert!(!slash_command_offered("/model".into(), vec![]));
        assert!(!slash_command_offered("redraw".into(), vec![]));
        assert!(!slash_command_offered("/usage".into(), vec![entry("/usage", Some("hidden"), &[])]));
    }

    #[test]
    fn help_lists_local_and_offered_gateway_commands_once() {
        let catalog = vec![entry("/usage", None, &[]), entry("/redraw", Some("terminal"), &[]), entry("/new", None, &["/reset"])];
        let rows = slash_help(catalog);
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert!(names.contains(&"/usage") && names.contains(&"/undo") && names.contains(&"/new"));
        assert!(!names.contains(&"/redraw") && !names.contains(&"/model") && !names.contains(&"/reset"));
        assert_eq!(names.iter().filter(|n| **n == "/new").count(), 1);
        assert_eq!(rows.iter().find(|r| r.name == "/new").map(|r| r.description.as_str()), Some("Start a new chat"));
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted);
    }
}

/// A /usage reply retains the original markdown alongside its presentation rows.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageReport {
    pub text: String,
    pub rows: Vec<UsageRow>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum UsageRow {
    Markdown(String),
    Quota(Quota),
}

#[derive(Debug, Clone, PartialEq)]
pub enum UsageSegment {
    Markdown(Vec<String>),
    Quota(Quota),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Quota {
    pub label: String,
    pub remaining: String,
    pub remaining_fraction: f64,
    pub used: String,
    pub reset: Option<String>,
}

impl Quota {
    fn parse(line: &str) -> Option<Self> {
        use std::sync::LazyLock;
        static QUOTA: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(r"\A(.+):\s+([0-9]+(?:\.[0-9]+)?)% remaining\s+\(([0-9]+(?:\.[0-9]+)?)% used\)(?:\s*[·•]\s*(.+))?\z").unwrap()
        });
        let fields = QUOTA
            .captures(line.trim_matches(|c: char| c.is_whitespace() && c != '\n' && c != '\r'))?;
        let remaining = fields[2].parse::<f64>().ok()?;
        let used = fields[3].parse::<f64>().ok()?;
        if !(0.0..=100.0).contains(&remaining) || !(0.0..=100.0).contains(&used) {
            return None;
        }
        Some(Self {
            label: fields[1].into(),
            remaining: format!("{}%", &fields[2]),
            remaining_fraction: remaining / 100.0,
            used: format!("{}%", &fields[3]),
            reset: fields.get(4).map(|value| value.as_str().into()),
        })
    }
}

impl UsageReport {
    pub fn parse(text: &str) -> Self {
        fn flush(rows: &mut Vec<UsageRow>, paragraph: &mut Vec<&str>) {
            if !paragraph.is_empty() {
                rows.push(UsageRow::Markdown(paragraph.join("\n")));
                paragraph.clear();
            }
        }

        // Blank lines delimit paragraphs. Markdown syntax stays in the raw text until
        // a shared block parser can identify headings, lists, code fences and other blocks.
        let mut rows = Vec::new();
        let lines: Vec<_> = text.lines().collect();
        for paragraph in lines.split(|line| line.trim().is_empty()) {
            let paragraph = paragraph.join("\n");
            let mut markdown = Vec::new();
            for line in paragraph.trim().lines() {
                if let Some(quota) = Quota::parse(line) {
                    flush(&mut rows, &mut markdown);
                    rows.push(UsageRow::Quota(quota));
                } else {
                    markdown.push(line);
                }
            }
            flush(&mut rows, &mut markdown);
        }
        Self {
            text: text.into(),
            rows,
        }
    }

    pub fn segments(&self) -> Vec<UsageSegment> {
        let mut segments = Vec::new();
        for row in &self.rows {
            match row {
                UsageRow::Markdown(block) => match segments.last_mut() {
                    Some(UsageSegment::Markdown(blocks)) => blocks.push(block.clone()),
                    _ => segments.push(UsageSegment::Markdown(vec![block.clone()])),
                },
                UsageRow::Quota(quota) => segments.push(UsageSegment::Quota(quota.clone())),
            }
        }
        segments
    }
}

#[cfg(test)]
mod usage_tests {
    use super::*;

    #[test]
    fn keeps_gateway_details_and_extracts_only_quota_rows() {
        let text =
            "📊 **Session Info**\n_(Detailed usage available after the first agent response)_\n\n\
            Provider: antigravity-subscription-directsdk\n\
            Gemini (Weekly): 88% remaining (12% used) · resets in 2d 0h (2026-11-14 00:52 WET)\n\
            Claude/GPT (5h): 100% remaining (0% used)\n\
            Gemini 4 Argon (Weekly): 0% remaining (100% used)\nUnavailable: unknown";
        let report = UsageReport::parse(text);
        assert_eq!(report.text, text);
        assert_eq!(report.rows.len(), 6);
        assert_eq!(
            report.rows[0],
            UsageRow::Markdown(
                "📊 **Session Info**\n_(Detailed usage available after the first agent response)_"
                    .into()
            )
        );
        assert_eq!(
            report.rows[1],
            UsageRow::Markdown("Provider: antigravity-subscription-directsdk".into())
        );
        assert_eq!(
            report.rows[5],
            UsageRow::Markdown("Unavailable: unknown".into())
        );
        let quotas: Vec<_> = report
            .rows
            .iter()
            .filter_map(|row| match row {
                UsageRow::Quota(quota) => Some(quota),
                _ => None,
            })
            .collect();
        assert_eq!(
            quotas
                .iter()
                .map(|q| q.remaining_fraction)
                .collect::<Vec<_>>(),
            [0.88, 1.0, 0.0]
        );
        assert_eq!(quotas[0].label, "Gemini (Weekly)");
        assert_eq!(quotas[0].used, "12%");
        assert_eq!(
            quotas[0].reset.as_deref(),
            Some("resets in 2d 0h (2026-11-14 00:52 WET)")
        );
        assert_eq!(quotas[2].reset, None);
    }

    #[test]
    fn groups_adjacent_markdown_into_continuous_segments() {
        let report = UsageReport::parse(
            "# Usage\n\nProvider: test-provider\n- Model A\n- Model B\n\n\
            Gemini (Weekly): 80% remaining (20% used)\n\nTail note\nTail second line",
        );
        let segments = report.segments();
        assert_eq!(segments.len(), 3);
        assert_eq!(
            segments[0],
            UsageSegment::Markdown(vec![
                "# Usage".into(),
                "Provider: test-provider\n- Model A\n- Model B".into()
            ])
        );
        assert!(
            matches!(&segments[1], UsageSegment::Quota(quota) if quota.label == "Gemini (Weekly)")
        );
        assert_eq!(
            segments[2],
            UsageSegment::Markdown(vec!["Tail note\nTail second line".into()])
        );
    }

    #[test]
    fn quota_lines_require_full_matches_and_bounded_percentages() {
        let quota =
            Quota::parse("  Group: Window: 02.50% remaining (98.1% used) • next week\t").unwrap();
        assert_eq!(quota.label, "Group: Window");
        assert_eq!(quota.remaining, "02.50%");
        assert_eq!(quota.used, "98.1%");
        assert_eq!(quota.reset.as_deref(), Some("next week"));
        for invalid in [
            "Window: 101% remaining (0% used)",
            "Window: 0% remaining (101% used)",
            "Window: 80% remaining (20% used) extra",
            "Window: 80% remaining (20% used) ·",
        ] {
            assert!(Quota::parse(invalid).is_none());
        }
    }
}
