//! Settings ▸ Status & usage without GPUI (so `portable/` tests it on Linux against the core's fake
//! gateway): the selected gateway profile's runtime, usage, host and logs, one tab at a time. The
//! reads and their state follow the Swift app's Command Center model (`HermesAppModel+Ops.swift`);
//! the tabs, filters and fields follow Android's screen (`CommandCenterScreen.kt`), as iOS shows
//! none. Its Curator tab is Memory & curator's; Import is not part of this page.

use hermes_core::{
    HermesClient,
    ops::{GatewayAnalytics, GatewayLogsResponse, GatewayStatusSummary, GatewaySystemStats},
};

/// The page's tabs, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusTab {
    Overview,
    Usage,
    System,
    Logs,
}

impl StatusTab {
    pub const ALL: [Self; 4] = [Self::Overview, Self::Usage, Self::System, Self::Logs];

    pub fn title(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Usage => "Usage",
            Self::System => "System",
            Self::Logs => "Logs",
        }
    }
}

/// The usage windows offered, in days; 30 at first.
pub const USAGE_WINDOWS: [u32; 3] = [7, 30, 90];
pub const DEFAULT_USAGE_DAYS: u32 = 30;
/// The log files the gateway keeps, with their names.
pub const LOG_FILES: [(&str, &str); 4] = [
    ("agent", "Agent"),
    ("gateway", "Gateway"),
    ("errors", "Errors"),
    ("mcp", "MCP"),
];
/// The levels a log can be narrowed to; `ALL` sends none.
pub const LOG_LEVELS: [&str; 4] = ["ALL", "ERROR", "WARNING", "INFO"];
/// The newest lines read from a log.
pub const LOG_LINES: u32 = 200;
/// The tools listed under Usage.
pub const TOP_TOOLS: usize = 12;

/// What the Logs tab reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogFilter {
    pub file: String,
    pub level: String,
    pub search: String,
}

impl Default for LogFilter {
    fn default() -> Self {
        Self {
            file: LOG_FILES[0].0.into(),
            level: LOG_LEVELS[0].into(),
            search: String::new(),
        }
    }
}

/// One read of the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusRead {
    Overview,
    System,
    Usage(u32),
    Logs(LogFilter),
}

impl StatusRead {
    pub fn tab(&self) -> StatusTab {
        match self {
            Self::Overview => StatusTab::Overview,
            Self::System => StatusTab::System,
            Self::Usage(_) => StatusTab::Usage,
            Self::Logs(_) => StatusTab::Logs,
        }
    }
}

/// What a read brought back.
#[derive(Clone, Debug, PartialEq)]
pub enum StatusData {
    Overview(GatewayStatusSummary),
    System(GatewaySystemStats),
    Usage(GatewayAnalytics),
    Logs(GatewayLogsResponse),
}

/// Reads `read` for `profile` on `gateway`, through the core's Command Center calls.
pub async fn read(
    client: &HermesClient,
    gateway: String,
    profile: String,
    read: StatusRead,
) -> Result<StatusData, String> {
    let profile = Some(profile);
    let result = match read {
        StatusRead::Overview => client
            .gateway_status(gateway, profile)
            .await
            .map(StatusData::Overview),
        StatusRead::System => client
            .system_stats(gateway, profile)
            .await
            .map(StatusData::System),
        StatusRead::Usage(days) => client
            .analytics_usage(gateway, profile, days)
            .await
            .map(StatusData::Usage),
        StatusRead::Logs(filter) => {
            let search = filter.search.trim().to_owned();
            client
                .gateway_logs(
                    gateway,
                    profile,
                    Some(filter.file),
                    (filter.level != LOG_LEVELS[0]).then_some(filter.level),
                    None,
                    Some(LOG_LINES),
                    (!search.is_empty()).then_some(search),
                )
                .await
                .map(StatusData::Logs)
        }
    };
    result.map_err(|error| error.to_string())
}

/// A tab's read: under way, done, or failed with the gateway's words.
#[derive(Clone, Debug, PartialEq)]
pub enum Load<T> {
    Loading,
    Loaded(T),
    Failed(String),
}

/// The gateway profile the page reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusScope {
    pub gateway: String,
    pub profile: String,
}

/// A read under way: whose it is. Its answer is kept only while the page still reads that scope
/// and nothing has reset it since (iOS's `ccGeneration` and scope checks).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusTicket {
    generation: u64,
    scope: StatusScope,
    pub read: StatusRead,
}

/// The page's state: the tab shown, each tab's read for the current scope, and the usage window
/// and log filter the next reads use.
#[derive(Clone, Debug, PartialEq)]
pub struct StatusPage {
    pub tab: StatusTab,
    pub scope: Option<StatusScope>,
    generation: u64,
    pub overview: Option<Load<GatewayStatusSummary>>,
    pub system: Option<Load<GatewaySystemStats>>,
    pub usage: Option<Load<GatewayAnalytics>>,
    pub logs: Option<Load<GatewayLogsResponse>>,
    pub days: u32,
    pub filter: LogFilter,
}

impl Default for StatusPage {
    fn default() -> Self {
        Self {
            tab: StatusTab::Overview,
            scope: None,
            generation: 0,
            overview: None,
            system: None,
            usage: None,
            logs: None,
            days: DEFAULT_USAGE_DAYS,
            filter: LogFilter::default(),
        }
    }
}

impl StatusPage {
    /// Reads `scope` from now on (or nothing, with no gateway connected). Anything read for
    /// another scope, or under way, is dropped; the tab, window and filter stay.
    pub fn set_scope(&mut self, scope: Option<StatusScope>) {
        self.generation = self.generation.wrapping_add(1);
        self.scope = scope;
        self.overview = None;
        self.system = None;
        self.usage = None;
        self.logs = None;
    }

    /// The read that fills the shown tab with the current window and filter.
    pub fn read_for(&self, tab: StatusTab) -> StatusRead {
        match tab {
            StatusTab::Overview => StatusRead::Overview,
            StatusTab::System => StatusRead::System,
            StatusTab::Usage => StatusRead::Usage(self.days),
            StatusTab::Logs => StatusRead::Logs(self.filter.clone()),
        }
    }

    /// Shows `tab`; the read it needs when it has none yet (a tab read once is kept until Reload
    /// or a scope change, as iOS keeps it).
    pub fn select(&mut self, tab: StatusTab) -> Option<StatusRead> {
        self.tab = tab;
        let empty = match tab {
            StatusTab::Overview => self.overview.is_none(),
            StatusTab::System => self.system.is_none(),
            StatusTab::Usage => self.usage.is_none(),
            StatusTab::Logs => self.logs.is_none(),
        };
        empty.then(|| self.read_for(tab))
    }

    /// Starts `read`: its tab shows a spinner. None with no scope.
    pub fn begin(&mut self, read: StatusRead) -> Option<StatusTicket> {
        let scope = self.scope.clone()?;
        match &read {
            StatusRead::Overview => self.overview = Some(Load::Loading),
            StatusRead::System => self.system = Some(Load::Loading),
            StatusRead::Usage(days) => {
                self.days = (*days).clamp(1, 365);
                self.usage = Some(Load::Loading);
            }
            StatusRead::Logs(filter) => {
                self.filter = filter.clone();
                self.logs = Some(Load::Loading);
            }
        }
        Some(StatusTicket {
            generation: self.generation,
            scope,
            read,
        })
    }

    /// The answer to `ticket`: kept, unless the page has moved to another scope (or was reset)
    /// since it was asked. Returns whether it was kept.
    pub fn finish(&mut self, ticket: StatusTicket, result: Result<StatusData, String>) -> bool {
        if ticket.generation != self.generation || self.scope.as_ref() != Some(&ticket.scope) {
            return false;
        }
        match (ticket.read.tab(), result) {
            (_, Ok(StatusData::Overview(data))) => self.overview = Some(Load::Loaded(data)),
            (_, Ok(StatusData::System(data))) => self.system = Some(Load::Loaded(data)),
            (_, Ok(StatusData::Usage(data))) => self.usage = Some(Load::Loaded(data)),
            (_, Ok(StatusData::Logs(data))) => self.logs = Some(Load::Loaded(data)),
            (StatusTab::Overview, Err(error)) => self.overview = Some(Load::Failed(error)),
            (StatusTab::System, Err(error)) => self.system = Some(Load::Failed(error)),
            (StatusTab::Usage, Err(error)) => self.usage = Some(Load::Failed(error)),
            (StatusTab::Logs, Err(error)) => self.logs = Some(Load::Failed(error)),
        }
        true
    }
}

// MARK: - Words

/// The host actions this app leaves to the gateway host (iOS `CommandCenterState
/// .droppedCapabilities`), said on Overview.
pub const OMITTED_HOST_ACTIONS: [(&str, &str); 3] = [
    (
        "Gateway start, stop and restart",
        "This app is a pure connector; manage gateway process lifecycle on the gateway host.",
    ),
    (
        "Doctor, security audit and backup",
        "Local CLI ops and raw shell commands (`cli.exec`) are intentionally omitted from the native client.",
    ),
    (
        "Hermes self-update and local models",
        "Host runtime upgrades, llama.cpp management, and web-access server controls stay on the gateway host.",
    ),
];

/// Overview's runtime rows, as Android lists them; the rows the gateway left out are left out.
pub fn overview_rows(status: &GatewayStatusSummary) -> Vec<(&'static str, String)> {
    let mut rows = vec![
        (
            "Status",
            if status.gateway_running {
                "Running".into()
            } else {
                status
                    .gateway_state
                    .clone()
                    .unwrap_or_else(|| "Stopped".into())
            },
        ),
        (
            "Hermes version",
            if status.release_date.is_empty() {
                status.version.clone()
            } else {
                format!("{} ({})", status.version, status.release_date)
            },
        ),
        ("Active sessions", status.active_sessions.to_string()),
    ];
    if let Some(pid) = status.gateway_pid {
        rows.push(("PID", pid.to_string()));
    }
    if let Some(stale) = status.gateway_heartbeat_stale_s {
        rows.push(("Heartbeat stale", format!("{stale:.1} s")));
    }
    rows.push(("Home", status.hermes_home.clone()));
    rows.push((
        "Config",
        format!(
            "{} (v{}/v{})",
            status.config_path, status.config_version, status.latest_config_version
        ),
    ));
    if let Some(reason) = &status.gateway_exit_reason {
        rows.push(("Last exit reason", reason.clone()));
    }
    rows
}

/// A messaging platform's name as a title (`telegram` → `Telegram`).
pub fn platform_title(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The note when the profile shares its gateway process with others.
pub fn shared_profile_note(status: &GatewayStatusSummary) -> Option<String> {
    status.shared_profile_warning.then(|| {
        format!(
            "This profile shares a multiplexed gateway process with: {}.",
            status.gateway_shared_with.join(", ")
        )
    })
}

/// System's host rows; the rows the gateway left out are left out.
pub fn system_rows(stats: &GatewaySystemStats) -> Vec<(&'static str, String)> {
    let mut rows = vec![
        ("Hostname", stats.hostname.clone()),
        (
            "Platform",
            format!("{} {} ({})", stats.os, stats.os_release, stats.arch),
        ),
        ("Hermes", stats.hermes_version.clone()),
        (
            "Python",
            format!("{} ({})", stats.python_version, stats.python_impl),
        ),
    ];
    if let Some(cores) = stats.cpu_count {
        rows.push(("CPU cores", cores.to_string()));
    }
    if let Some(load) = stats.cpu_percent {
        rows.push(("CPU load", format!("{load:.1}%")));
    }
    if !stats.load_avg.is_empty() {
        let averages: Vec<String> = stats.load_avg.iter().map(|v| format!("{v:.2}")).collect();
        rows.push(("Load average", averages.join(", ")));
    }
    if let Some(seconds) = stats.uptime_seconds {
        rows.push(("Host uptime", uptime(seconds)));
    }
    rows
}

/// `used / total (percent)` in binary units, for memory and disk.
pub fn usage_line(used: u64, total: u64, percent: f64) -> String {
    format!(
        "{} / {} ({percent:.1}%)",
        memory_bytes(used),
        memory_bytes(total)
    )
}

/// Binary units, as macOS's `ByteCountFormatter` memory style: `512 bytes`, `1.5 GB`.
pub fn memory_bytes(value: u64) -> String {
    const UNITS: [&str; 6] = ["bytes", "KB", "MB", "GB", "TB", "PB"];
    let mut amount = value as f64;
    let mut unit = 0;
    while amount >= 1024. && unit < UNITS.len() - 1 {
        amount /= 1024.;
        unit += 1;
    }
    if unit == 0 {
        format!("{value} bytes")
    } else {
        format!("{amount:.1} {}", UNITS[unit])
    }
}

pub fn uptime(seconds: u64) -> String {
    format!("{}h {}m", seconds / 3600, (seconds % 3600) / 60)
}

pub fn money(value: f64) -> String {
    format!("${value:.2}")
}

/// Usage's four totals.
pub fn usage_totals(usage: &GatewayAnalytics) -> [(&'static str, String); 4] {
    let totals = &usage.totals;
    [
        ("Sessions", totals.total_sessions.to_string()),
        (
            "API calls",
            totals
                .total_api_calls
                .map_or_else(|| "—".into(), |calls| calls.to_string()),
        ),
        ("Estimated cost", money(totals.estimated_cost)),
        ("Actual cost", money(totals.actual_cost)),
    ]
}

/// What the Logs tab says instead of lines: the file is not there yet, or nothing matched.
pub fn logs_empty_note(logs: &GatewayLogsResponse) -> Option<(&'static str, String)> {
    if !logs.exists {
        Some((
            "Log file not present",
            format!("No entries found yet for “{}”.", logs.file),
        ))
    } else if logs.lines.is_empty() {
        Some((
            "No matching lines",
            "Try widening the level or search filter.".into(),
        ))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hermes_core::ops::{
        AnalyticsSkillsSummary, AnalyticsTotals, GatewayPlatformStatus, SystemMemoryStats,
    };

    fn scope(gateway: &str, profile: &str) -> Option<StatusScope> {
        Some(StatusScope {
            gateway: gateway.into(),
            profile: profile.into(),
        })
    }

    fn logs(file: &str, lines: &[&str], exists: bool) -> GatewayLogsResponse {
        GatewayLogsResponse {
            file: file.into(),
            lines: lines.iter().map(|line| (*line).into()).collect(),
            exists,
        }
    }

    #[test]
    fn a_tab_is_read_once_and_kept_until_the_scope_changes() {
        let mut page = StatusPage::default();
        page.set_scope(scope("casa", "default"));
        assert_eq!(
            page.select(StatusTab::Logs),
            Some(StatusRead::Logs(LogFilter::default()))
        );
        let ticket = page.begin(page.read_for(StatusTab::Logs)).unwrap();
        assert_eq!(page.logs, Some(Load::Loading));
        assert!(page.finish(ticket, Ok(StatusData::Logs(logs("agent", &["a"], true)))));
        assert_eq!(page.select(StatusTab::Overview), Some(StatusRead::Overview));
        assert_eq!(page.select(StatusTab::Logs), None);
        assert_eq!(page.tab, StatusTab::Logs);

        // Another profile: what the old one read goes; the tab and filter stay.
        page.set_scope(scope("casa", "work"));
        assert_eq!(page.logs, None);
        assert_eq!(page.tab, StatusTab::Logs);
        assert_eq!(
            page.select(StatusTab::Logs),
            Some(StatusRead::Logs(LogFilter::default()))
        );
    }

    #[test]
    fn an_answer_for_another_scope_is_dropped() {
        let mut page = StatusPage::default();
        page.set_scope(scope("casa", "default"));
        let late = page.begin(StatusRead::Logs(LogFilter::default())).unwrap();
        page.set_scope(scope("casa", "work"));
        let current = page.begin(StatusRead::Logs(LogFilter::default())).unwrap();
        assert!(!page.finish(late, Ok(StatusData::Logs(logs("agent", &["old"], true)))));
        assert_eq!(page.logs, Some(Load::Loading));
        assert!(page.finish(current, Err("Gateway is not connected.".into())));
        assert_eq!(
            page.logs,
            Some(Load::Failed("Gateway is not connected.".into()))
        );

        // The same scope chosen again is a new read: an answer from before still goes.
        let before = page.begin(StatusRead::Overview).unwrap();
        page.set_scope(scope("casa", "work"));
        assert!(!page.finish(before, Err("late".into())));
        assert_eq!(page.overview, None);

        // No gateway: nothing to read.
        page.set_scope(None);
        assert_eq!(page.begin(StatusRead::System), None);
    }

    #[test]
    fn a_read_remembers_its_window_and_filter_for_the_next_one() {
        let mut page = StatusPage::default();
        page.set_scope(scope("casa", "default"));
        assert_eq!(page.read_for(StatusTab::Usage), StatusRead::Usage(30));
        page.begin(StatusRead::Usage(90)).unwrap();
        assert_eq!(page.read_for(StatusTab::Usage), StatusRead::Usage(90));
        page.begin(StatusRead::Usage(4000)).unwrap();
        assert_eq!(page.days, 365);
        let filter = LogFilter {
            file: "gateway".into(),
            level: "ERROR".into(),
            search: "disk".into(),
        };
        page.begin(StatusRead::Logs(filter.clone())).unwrap();
        assert_eq!(page.read_for(StatusTab::Logs), StatusRead::Logs(filter));
    }

    fn summary() -> GatewayStatusSummary {
        GatewayStatusSummary {
            version: "1.9.0".into(),
            release_date: "2026-11-01".into(),
            active_sessions: 3,
            gateway_running: false,
            gateway_state: Some("starting".into()),
            gateway_pid: None,
            gateway_exit_reason: Some("signal 15".into()),
            gateway_health_url: None,
            gateway_heartbeat_stale_s: Some(2.25),
            gateway_updated_at: None,
            shared_profile_warning: true,
            gateway_shared_with: vec!["work".into(), "lab".into()],
            platforms: vec![GatewayPlatformStatus {
                name: "telegram".into(),
                state: "connected".into(),
                error_code: None,
                error_message: None,
                updated_at: String::new(),
            }],
            hermes_home: "/home/ana/.hermes".into(),
            config_path: "/home/ana/.hermes/config.yaml".into(),
            config_version: 7,
            latest_config_version: 8,
        }
    }

    #[test]
    fn overview_lists_what_the_gateway_said() {
        let rows = overview_rows(&summary());
        assert_eq!(
            rows,
            vec![
                ("Status", "starting".into()),
                ("Hermes version", "1.9.0 (2026-11-01)".into()),
                ("Active sessions", "3".into()),
                ("Heartbeat stale", "2.2 s".into()),
                ("Home", "/home/ana/.hermes".into()),
                ("Config", "/home/ana/.hermes/config.yaml (v7/v8)".into()),
                ("Last exit reason", "signal 15".into()),
            ]
        );
        assert_eq!(
            shared_profile_note(&summary()).as_deref(),
            Some("This profile shares a multiplexed gateway process with: work, lab.")
        );
        assert_eq!(platform_title("telegram"), "Telegram");
        assert_eq!(platform_title(""), "");
    }

    #[test]
    fn system_and_usage_read_in_the_units_android_shows() {
        let stats = GatewaySystemStats {
            os: "Linux".into(),
            os_release: "6.8".into(),
            os_version: String::new(),
            platform: String::new(),
            arch: "x86_64".into(),
            hostname: "casa".into(),
            python_version: "3.12.1".into(),
            python_impl: "CPython".into(),
            hermes_version: "1.9.0".into(),
            cpu_count: Some(8),
            cpu_percent: None,
            load_avg: vec![0.5, 0.25],
            uptime_seconds: Some(3 * 3600 + 7 * 60 + 5),
            psutil: true,
            memory: Some(SystemMemoryStats {
                total: 8 * 1024 * 1024 * 1024,
                available: 0,
                used: 4 * 1024 * 1024 * 1024,
                percent: 50.,
            }),
            disk: None,
            process: None,
        };
        assert_eq!(
            system_rows(&stats),
            vec![
                ("Hostname", "casa".into()),
                ("Platform", "Linux 6.8 (x86_64)".into()),
                ("Hermes", "1.9.0".into()),
                ("Python", "3.12.1 (CPython)".into()),
                ("CPU cores", "8".into()),
                ("Load average", "0.50, 0.25".into()),
                ("Host uptime", "3h 7m".into()),
            ]
        );
        let memory = stats.memory.unwrap();
        assert_eq!(
            usage_line(memory.used, memory.total, memory.percent),
            "4.0 GB / 8.0 GB (50.0%)"
        );
        assert_eq!(memory_bytes(512), "512 bytes");
        let usage = GatewayAnalytics {
            period_days: 30,
            totals: AnalyticsTotals {
                total_sessions: 12,
                total_api_calls: None,
                total_input: None,
                total_output: None,
                total_cache_read: None,
                total_reasoning: None,
                estimated_cost: 1.5,
                actual_cost: 0.0,
            },
            by_model: Vec::new(),
            daily: Vec::new(),
            tools: Vec::new(),
            skills_summary: AnalyticsSkillsSummary {
                distinct_skills_used: 0,
                total_skill_actions: 0,
                total_skill_edits: 0,
                total_skill_loads: 0,
            },
            top_skills: Vec::new(),
        };
        assert_eq!(
            usage_totals(&usage),
            [
                ("Sessions", "12".into()),
                ("API calls", "—".into()),
                ("Estimated cost", "$1.50".into()),
                ("Actual cost", "$0.00".into()),
            ]
        );
    }

    #[test]
    fn an_empty_log_says_why() {
        assert_eq!(
            logs_empty_note(&logs("mcp", &[], false)),
            Some((
                "Log file not present",
                "No entries found yet for “mcp”.".into()
            ))
        );
        assert_eq!(
            logs_empty_note(&logs("agent", &[], true)).map(|note| note.0),
            Some("No matching lines")
        );
        assert_eq!(logs_empty_note(&logs("agent", &["x"], true)), None);
    }
}
