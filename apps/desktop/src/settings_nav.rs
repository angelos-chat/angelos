//! Settings' pages on this Mac and the sidebar that lists them: the core's one tree
//! (`hermes_core::settings_tree`, the settings sketch's `TREE`) for the pages the desktop has built,
//! with their names in one table. GPUI-free, so `portable/` tests it on Linux.

use std::sync::OnceLock;

use hermes_core::{
    SettingsGroupId, SettingsPageId, SettingsPlatform, SettingsScope, settings_page_info,
    settings_tree,
};

/// A Settings page the desktop has built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Gateways,
    General,
    TrustedSites,
    Config,
    Profiles,
    Models,
    Keys,
    Memory,
    Delegation,
    Cron,
    Messaging,
    Webhooks,
    Vault,
    Billing,
    Capabilities,
    Notifications,
    Storage,
    BotRelay,
    Status,
    About,
}

impl Page {
    pub const ALL: [Self; 20] = [
        Self::Gateways,
        Self::General,
        Self::TrustedSites,
        Self::Config,
        Self::Profiles,
        Self::Models,
        Self::Keys,
        Self::Memory,
        Self::Delegation,
        Self::Cron,
        Self::Messaging,
        Self::Webhooks,
        Self::Vault,
        Self::Billing,
        Self::Capabilities,
        Self::Notifications,
        Self::Storage,
        Self::BotRelay,
        Self::Status,
        Self::About,
    ];

    /// The core's row for this page.
    pub fn id(self) -> SettingsPageId {
        match self {
            Self::Gateways => SettingsPageId::Gateways,
            Self::General => SettingsPageId::General,
            Self::TrustedSites => SettingsPageId::TrustedSites,
            Self::Config => SettingsPageId::Configuration,
            Self::Profiles => SettingsPageId::Profiles,
            Self::Models => SettingsPageId::Models,
            Self::Keys => SettingsPageId::ProvidersAndKeys,
            Self::Memory => SettingsPageId::MemoryAndCurator,
            Self::Delegation => SettingsPageId::Delegation,
            Self::Cron => SettingsPageId::ScheduledJobs,
            Self::Messaging => SettingsPageId::Messaging,
            Self::Webhooks => SettingsPageId::Webhooks,
            Self::Vault => SettingsPageId::Vault,
            Self::Billing => SettingsPageId::Billing,
            Self::Capabilities => SettingsPageId::Capabilities,
            Self::Notifications => SettingsPageId::Notifications,
            Self::Storage => SettingsPageId::Storage,
            Self::BotRelay => SettingsPageId::BotRelay,
            Self::Status => SettingsPageId::StatusAndUsage,
            Self::About => SettingsPageId::About,
        }
    }

    /// The page for a row of the tree, if the desktop has built it.
    pub fn from_id(id: SettingsPageId) -> Option<Self> {
        Self::ALL.into_iter().find(|page| page.id() == id)
    }

    pub fn title(self) -> &'static str {
        title(self.id())
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Gateways => "Manage saved gateways and choose which one to connect to.",
            Self::General => "Choices kept on this Mac.",
            Self::TrustedSites => {
                "Links to these sites open without asking. Links to other sites ask first."
            }
            Self::Config => "Review and edit the selected profile’s configuration.",
            Self::Profiles => "Manage agent profiles, their descriptions, and SOUL.md files.",
            Self::Models => "Choose the selected profile’s default model.",
            Self::Keys => "Manage provider credentials and environment variables for this profile.",
            Self::Memory => "Manage the profile’s memory provider and curator.",
            Self::Delegation => "Choose a delegation backend and check its routing status.",
            Self::Cron => "Review scheduled jobs and control when they run.",
            Self::Messaging => "Manage the messaging platforms enabled for this profile.",
            Self::Webhooks => "Manage the webhooks that can trigger this profile.",
            Self::Vault => "Review stored credentials and manage credential sources.",
            Self::Billing => "Check the account balance and open the billing portal.",
            Self::Capabilities => "Manage skills, toolsets, terminal backends, and MCP servers.",
            Self::Notifications => {
                "Notices when a chat waits on you, their sound, and the Dock badge."
            }
            Self::Storage => "What Angelos keeps on this Mac to show chats and pictures at once.",
            Self::BotRelay => "Carry messages between bots on different gateways.",
            Self::Status => "The selected profile’s gateway runtime, usage, host, and logs.",
            Self::About => {
                "Angelos for Hermes. Unofficial client; not affiliated with Nous Research."
            }
        }
    }

    /// Whether the page shows settings read from the connected gateway (the core's scope, read
    /// once: Settings asks on every frame). The others are kept on this Mac.
    pub fn on_gateway(self) -> bool {
        static ON_GATEWAY: OnceLock<[bool; Page::ALL.len()]> = OnceLock::new();
        ON_GATEWAY.get_or_init(|| {
            Page::ALL.map(|page| settings_page_info(page.id()).scope == SettingsScope::Gateway)
        })[self as usize]
    }
}

/// A page's name: the tree's, for every row (the desktop lists only those it has built).
pub fn title(page: SettingsPageId) -> &'static str {
    match page {
        SettingsPageId::Gateways => "Gateways",
        SettingsPageId::SshHostKeys => "SSH host keys",
        SettingsPageId::General => "General",
        SettingsPageId::Notifications => "Notifications",
        SettingsPageId::Permissions => "Permissions",
        SettingsPageId::TrustedSites => "Trusted sites",
        SettingsPageId::Storage => "Storage",
        SettingsPageId::Models => "Models",
        SettingsPageId::ProvidersAndKeys => "Providers & keys",
        SettingsPageId::Configuration => "Configuration",
        SettingsPageId::Profiles => "Profiles",
        SettingsPageId::MemoryAndCurator => "Memory & curator",
        SettingsPageId::Delegation => "Delegation",
        SettingsPageId::ScheduledJobs => "Scheduled jobs",
        SettingsPageId::Messaging => "Messaging",
        SettingsPageId::Webhooks => "Webhooks",
        SettingsPageId::BotRelay => "Bot relay",
        SettingsPageId::Capabilities => "Capabilities",
        SettingsPageId::StatusAndUsage => "Status & usage",
        SettingsPageId::Vault => "Vault",
        SettingsPageId::Billing => "Billing",
        SettingsPageId::About => "About",
    }
}

/// A group's heading; About's group has none.
pub fn group_title(group: SettingsGroupId) -> Option<&'static str> {
    match group {
        SettingsGroupId::Connection => Some("Connection"),
        SettingsGroupId::ThisDevice => Some("This device"),
        SettingsGroupId::Agent => Some("Agent"),
        SettingsGroupId::Automation => Some("Automation"),
        SettingsGroupId::ToolsAndAccount => Some("Tools & account"),
        SettingsGroupId::About => None,
    }
}

/// A page's icon (`assets/icons/settings-*.svg`, drawn from the settings sketch).
pub fn icon(page: SettingsPageId) -> &'static str {
    match page {
        SettingsPageId::Gateways => "settings-gateways",
        SettingsPageId::SshHostKeys => "settings-ssh-host-keys",
        SettingsPageId::General => "settings-general",
        SettingsPageId::Notifications => "settings-notifications",
        SettingsPageId::Permissions => "settings-permissions",
        SettingsPageId::TrustedSites => "settings-trusted-sites",
        SettingsPageId::Storage => "settings-storage",
        SettingsPageId::Models => "settings-models",
        SettingsPageId::ProvidersAndKeys => "settings-providers-and-keys",
        SettingsPageId::Configuration => "settings-configuration",
        SettingsPageId::Profiles => "settings-profiles",
        SettingsPageId::MemoryAndCurator => "settings-memory-and-curator",
        SettingsPageId::Delegation => "settings-delegation",
        SettingsPageId::ScheduledJobs => "settings-scheduled-jobs",
        SettingsPageId::Messaging => "settings-messaging",
        SettingsPageId::Webhooks => "settings-webhooks",
        SettingsPageId::BotRelay => "settings-bot-relay",
        SettingsPageId::Capabilities => "settings-capabilities",
        SettingsPageId::StatusAndUsage => "settings-status-and-usage",
        SettingsPageId::Vault => "settings-vault",
        SettingsPageId::Billing => "settings-billing",
        SettingsPageId::About => "settings-about",
    }
}

/// A sidebar group: its heading (none for About's) and its pages, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarGroup {
    pub title: Option<&'static str>,
    pub pages: Vec<Page>,
}

/// The sidebar: the core's groups in order, with the desktop's pages in each. Built once; Settings
/// draws it on every frame.
pub fn sidebar() -> &'static [SidebarGroup] {
    static SIDEBAR: OnceLock<Vec<SidebarGroup>> = OnceLock::new();
    SIDEBAR.get_or_init(|| {
        let available = Page::ALL.iter().map(|page| page.id()).collect();
        settings_tree(SettingsPlatform::Desktop, available)
            .into_iter()
            .map(|group| SidebarGroup {
                title: group.has_header.then(|| group_title(group.id)).flatten(),
                pages: group
                    .pages
                    .iter()
                    .filter_map(|info| Page::from_id(info.id))
                    .collect(),
            })
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hermes_core::settings_page_ids;

    fn labels() -> Vec<(Option<&'static str>, Vec<&'static str>)> {
        sidebar()
            .iter()
            .map(|group| {
                (
                    group.title,
                    group.pages.iter().map(|page| page.title()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn the_sidebar_is_the_trees_order_and_names_for_the_pages_built_here() {
        assert_eq!(
            labels(),
            vec![
                (Some("Connection"), vec!["Gateways"]),
                (
                    Some("This device"),
                    vec!["General", "Notifications", "Trusted sites", "Storage"]
                ),
                (
                    Some("Agent"),
                    vec![
                        "Models",
                        "Providers & keys",
                        "Configuration",
                        "Profiles",
                        "Memory & curator",
                        "Delegation"
                    ],
                ),
                (
                    Some("Automation"),
                    vec!["Scheduled jobs", "Messaging", "Webhooks", "Bot relay"]
                ),
                (
                    Some("Tools & account"),
                    vec!["Capabilities", "Status & usage", "Vault", "Billing"]
                ),
                (None, vec!["About"]),
            ]
        );
    }

    #[test]
    fn every_page_built_here_is_in_the_sidebar_once() {
        let listed: Vec<Page> = sidebar()
            .iter()
            .flat_map(|group| group.pages.iter().copied())
            .collect();
        assert_eq!(listed.len(), Page::ALL.len());
        for page in Page::ALL {
            assert_eq!(listed.iter().filter(|p| **p == page).count(), 1, "{page:?}");
            assert_eq!(Page::from_id(page.id()), Some(page));
        }
    }

    /// SSH host keys: this Mac reaches SSH gateways through the system's OpenSSH and its
    /// `known_hosts`, not the core's host-key store, so the core's list would always be empty here.
    /// Permissions are a phone's.
    #[test]
    fn the_rows_not_built_on_the_desktop_are_left_out() {
        let built: Vec<SettingsPageId> = Page::ALL.iter().map(|page| page.id()).collect();
        let absent: Vec<SettingsPageId> = settings_page_ids()
            .into_iter()
            .filter(|id| !built.contains(id))
            .collect();
        assert_eq!(
            absent,
            vec![SettingsPageId::SshHostKeys, SettingsPageId::Permissions]
        );
        for id in absent {
            assert_eq!(Page::from_id(id), None);
        }
    }

    #[test]
    fn renamed_pages_take_the_trees_names() {
        assert_eq!(Page::Keys.title(), "Providers & keys");
        assert_eq!(Page::Memory.title(), "Memory & curator");
        assert_eq!(Page::Vault.title(), "Vault");
        assert_eq!(Page::Cron.title(), "Scheduled jobs");
        assert_eq!(Page::Billing.title(), "Billing");
        assert_eq!(Page::Config.title(), "Configuration");
        assert_eq!(Page::Status.title(), "Status & usage");
        assert_eq!(Page::BotRelay.title(), "Bot relay");
    }

    #[test]
    fn only_this_macs_pages_need_no_gateway() {
        let local: Vec<Page> = Page::ALL
            .into_iter()
            .filter(|page| !page.on_gateway())
            .collect();
        assert_eq!(
            local,
            vec![
                Page::Gateways,
                Page::General,
                Page::TrustedSites,
                Page::Notifications,
                Page::Storage,
                Page::BotRelay,
                Page::About,
            ]
        );
        // The cached answers are the core's, page by page (`Page::ALL` is in declaration order).
        for (index, page) in Page::ALL.into_iter().enumerate() {
            assert_eq!(page as usize, index);
            assert_eq!(
                page.on_gateway(),
                settings_page_info(page.id()).scope == SettingsScope::Gateway
            );
        }
    }

    #[test]
    fn the_sidebar_is_built_once() {
        assert!(std::ptr::eq(sidebar(), sidebar()));
    }

    #[test]
    fn every_page_has_an_icon_file() {
        // `apps/desktop` in the app, `apps/desktop/portable` in the portable crate.
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let icons = [
            manifest.join("assets/icons"),
            manifest.join("../assets/icons"),
        ]
        .into_iter()
        .find(|dir| dir.is_dir())
        .expect("assets/icons");
        for id in settings_page_ids() {
            let path = icons.join(format!("{}.svg", icon(id)));
            assert!(path.is_file(), "{}", path.display());
        }
    }
}
