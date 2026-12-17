//! Settings ▸ Status & usage: the selected gateway profile's runtime, usage, host and logs, one tab
//! at a time, in the settings sketch's rows. The reads, their state and their words are in
//! `crate::settings_status` (tested on Linux against the core's fake gateway); the tabs and fields
//! are Android's Command Center (`CommandCenterScreen.kt`).

use gpui::{AnyElement, Context, SharedString, div, prelude::*, px};

use super::{
    Settings,
    mono::{card, failed, group, line, loading, note, page, pill, row, segment, segmented, value},
};
use crate::{
    settings_status::{
        LOG_FILES, LOG_LEVELS, Load, LogFilter, OMITTED_HOST_ACTIONS, StatusRead, StatusTab,
        TOP_TOOLS, USAGE_WINDOWS, logs_empty_note, memory_bytes, money, overview_rows,
        platform_title, shared_profile_note, system_rows, usage_line, usage_totals,
    },
    theme,
};

/// A row naming a value that may be long (a path, a version): the value wraps on the right.
fn field(label: &'static str, text: impl Into<SharedString>) -> AnyElement {
    row(label, None)
        .child(
            div()
                .max_w(px(440.))
                .min_w_0()
                .text_size(px(13.))
                .text_color(theme::muted())
                .child(text.into()),
        )
        .into_any_element()
}

/// Rows of words set in the mono face (models, tools, log lines).
fn mono_text(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .font_family(theme::FONT_MONO)
        .text_size(px(12.5))
        .child(text.into())
}

impl Settings {
    fn select_status_tab(&mut self, tab: StatusTab, cx: &mut Context<Self>) {
        if let Some(read) = self.status_page.select(tab) {
            self.read_status(read, cx);
        }
        cx.notify();
    }

    /// The Logs tab's filter as the owner has set it, with the words now in its field.
    fn log_filter(&self, cx: &Context<Self>) -> LogFilter {
        LogFilter {
            search: self.log_search.read(cx).content.clone(),
            ..self.status_page.filter.clone()
        }
    }

    /// A failed tab's Retry: the same read again.
    fn retry(&self, id: &'static str, read: StatusRead, cx: &mut Context<Self>) -> AnyElement {
        let enabled = self.interactive();
        pill(id, "Retry", false, enabled)
            .when(enabled, |pill| {
                pill.on_click(cx.listener(move |this, _, _, cx| this.read_status(read.clone(), cx)))
            })
            .into_any_element()
    }

    pub(super) fn status_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let enabled = self.interactive();
        let shown = self.status_page.tab;
        let tabs = segmented(StatusTab::ALL.into_iter().map(|tab| {
            segment(
                ("status-tab", tab as usize),
                tab.title(),
                tab == shown,
                enabled,
            )
            .when(enabled && tab != shown, |segment| {
                segment.on_click(cx.listener(move |this, _, _, cx| this.select_status_tab(tab, cx)))
            })
            .into_any_element()
        }));
        let body = match shown {
            StatusTab::Overview => self.overview_tab(cx),
            StatusTab::Usage => self.usage_tab(cx),
            StatusTab::System => self.system_tab(cx),
            StatusTab::Logs => self.logs_tab(cx),
        };
        let mut groups = vec![div().flex().child(tabs).into_any_element()];
        groups.extend(body);
        page(groups)
    }

    fn overview_tab(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let status = match &self.status_page.overview {
            None | Some(Load::Loading) => return vec![loading("Reading the gateway’s status…")],
            Some(Load::Failed(message)) => {
                let retry = self.retry("status-retry-overview", StatusRead::Overview, cx);
                return vec![failed(message.clone(), retry)];
            }
            Some(Load::Loaded(status)) => status,
        };
        let mut groups = Vec::new();
        if let Some(shared) = shared_profile_note(status) {
            groups.push(note(shared).into_any_element());
        }
        groups.push(group(
            Some("Gateway runtime".into()),
            card(
                overview_rows(status)
                    .into_iter()
                    .map(|(label, text)| field(label, text)),
            ),
            None,
        ));
        let platforms: Vec<AnyElement> = if status.platforms.is_empty() {
            vec![
                row("No messaging platforms configured.", None)
                    .text_color(theme::muted())
                    .into_any_element(),
            ]
        } else {
            status
                .platforms
                .iter()
                .map(|platform| {
                    let problem = platform
                        .error_message
                        .clone()
                        .or_else(|| platform.error_code.clone())
                        .map(SharedString::from);
                    row(platform_title(&platform.name), problem)
                        .child(
                            value(platform.state.clone())
                                .when(platform.state == "connected", |state| {
                                    state.text_color(theme::success())
                                }),
                        )
                        .into_any_element()
                })
                .collect()
        };
        groups.push(group(
            Some("Messaging platforms".into()),
            card(platforms),
            None,
        ));
        groups.push(group(
            Some("Left to the gateway host".into()),
            card(
                OMITTED_HOST_ACTIONS
                    .iter()
                    .map(|(title, reason)| row(*title, Some((*reason).into())).into_any_element()),
            ),
            None,
        ));
        groups
    }

    fn usage_tab(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let enabled = self.interactive();
        let days = self.status_page.days;
        let windows = segmented(USAGE_WINDOWS.into_iter().map(|window| {
            segment(
                ("status-usage-days", window as usize),
                format!("{window} days"),
                window == days,
                enabled,
            )
            .when(enabled && window != days, |segment| {
                segment.on_click(cx.listener(move |this, _, _, cx| {
                    this.read_status(StatusRead::Usage(window), cx)
                }))
            })
            .into_any_element()
        }));
        let mut groups = vec![div().flex().child(windows).into_any_element()];
        let usage = match &self.status_page.usage {
            None | Some(Load::Loading) => {
                groups.push(loading("Reading usage…"));
                return groups;
            }
            Some(Load::Failed(message)) => {
                let retry = self.retry("status-retry-usage", StatusRead::Usage(days), cx);
                groups.push(failed(message.clone(), retry));
                return groups;
            }
            Some(Load::Loaded(usage)) => usage,
        };
        groups.push(group(
            Some(format!("Last {} days", usage.period_days).into()),
            card(
                usage_totals(usage)
                    .into_iter()
                    .map(|(label, text)| field(label, text)),
            ),
            None,
        ));
        if !usage.by_model.is_empty() {
            groups.push(group(
                Some("Models".into()),
                card(usage.by_model.iter().map(|model| {
                    line()
                        .child(mono_text(model.model.clone()).flex_1().min_w_0())
                        .child(value(format!(
                            "{} calls · {}",
                            model.api_calls,
                            money(model.estimated_cost)
                        )))
                        .into_any_element()
                })),
                None,
            ));
        }
        if !usage.tools.is_empty() {
            groups.push(group(
                Some("Top tools".into()),
                card(usage.tools.iter().take(TOP_TOOLS).map(|tool| {
                    line()
                        .child(mono_text(tool.tool.clone()).flex_1().min_w_0())
                        .child(value(format!("{} ({:.1}%)", tool.count, tool.percentage)))
                        .into_any_element()
                })),
                None,
            ));
        }
        groups
    }

    fn system_tab(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let stats = match &self.status_page.system {
            None | Some(Load::Loading) => return vec![loading("Reading the gateway host…")],
            Some(Load::Failed(message)) => {
                let retry = self.retry("status-retry-system", StatusRead::System, cx);
                return vec![failed(message.clone(), retry)];
            }
            Some(Load::Loaded(stats)) => stats,
        };
        let mut groups = vec![group(
            Some("Gateway host".into()),
            card(
                system_rows(stats)
                    .into_iter()
                    .map(|(label, text)| field(label, text)),
            ),
            None,
        )];
        if let Some(memory) = &stats.memory {
            groups.push(group(
                Some("Memory".into()),
                card([field(
                    "Usage",
                    usage_line(memory.used, memory.total, memory.percent),
                )]),
                None,
            ));
        }
        if let Some(disk) = &stats.disk {
            groups.push(group(
                Some("Disk".into()),
                card([field(
                    "Usage",
                    usage_line(disk.used, disk.total, disk.percent),
                )]),
                None,
            ));
        }
        if let Some(process) = &stats.process {
            groups.push(group(
                Some("Gateway server process".into()),
                card([
                    field("PID", process.pid.to_string()),
                    field("Resident memory", memory_bytes(process.rss)),
                    field("Threads", process.num_threads.to_string()),
                ]),
                None,
            ));
        }
        groups
    }

    fn logs_tab(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let enabled = self.interactive();
        let filter = &self.status_page.filter;
        let files = segmented(LOG_FILES.iter().enumerate().map(|(index, (file, label))| {
            let on = filter.file == *file;
            segment(("status-log-file", index), *label, on, enabled)
                .when(enabled && !on, |segment| {
                    segment.on_click(cx.listener(move |this, _, _, cx| {
                        let filter = LogFilter {
                            file: (*file).into(),
                            ..this.log_filter(cx)
                        };
                        this.read_status(StatusRead::Logs(filter), cx)
                    }))
                })
                .into_any_element()
        }));
        let levels = segmented(LOG_LEVELS.iter().enumerate().map(|(index, level)| {
            let on = filter.level == *level;
            let label = if *level == LOG_LEVELS[0] {
                "All".to_owned()
            } else {
                (*level).to_owned()
            };
            segment(("status-log-level", index), label, on, enabled)
                .when(enabled && !on, |segment| {
                    segment.on_click(cx.listener(move |this, _, _, cx| {
                        let filter = LogFilter {
                            level: (*level).into(),
                            ..this.log_filter(cx)
                        };
                        this.read_status(StatusRead::Logs(filter), cx)
                    }))
                })
                .into_any_element()
        }));
        let search = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(div().flex_1().min_w_0().child(self.log_search.clone()))
            .child(
                pill("status-log-apply", "Apply", true, enabled).when(enabled, |pill| {
                    pill.on_click(cx.listener(|this, _, _, cx| {
                        let filter = this.log_filter(cx);
                        this.read_status(StatusRead::Logs(filter), cx)
                    }))
                }),
            );
        let mut groups = vec![
            div()
                .flex()
                .flex_wrap()
                .gap(px(10.))
                .child(files)
                .child(levels)
                .into_any_element(),
            search.into_any_element(),
        ];
        let logs = match &self.status_page.logs {
            None | Some(Load::Loading) => {
                groups.push(loading("Reading the log…"));
                return groups;
            }
            Some(Load::Failed(message)) => {
                let read = StatusRead::Logs(filter.clone());
                let retry = self.retry("status-retry-logs", read, cx);
                groups.push(failed(message.clone(), retry));
                return groups;
            }
            Some(Load::Loaded(logs)) => logs,
        };
        if let Some((title, detail)) = logs_empty_note(logs) {
            groups.push(group(
                None,
                card([row(title, Some(detail.into())).into_any_element()]),
                None,
            ));
            return groups;
        }
        groups.push(
            card([div()
                .px(px(14.))
                .py(px(11.))
                .flex()
                .flex_col()
                .gap(px(3.))
                .text_color(theme::text())
                .children(logs.lines.iter().map(|line| mono_text(line.clone())))
                .into_any_element()])
            .into_any_element(),
        );
        groups
    }
}
