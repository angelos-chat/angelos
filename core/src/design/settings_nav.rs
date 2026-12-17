//! Settings' one structure on the three apps (the owner's settings sketch, its `TREE`): the groups
//! in order, their pages in order, which pages read a gateway profile, which hold secrets and which
//! a platform has at all. Ids only, no words: each app names them in the reader's language.
//!
//! An app passes the pages it has built (`available`); a page it has not built is left out of its
//! navigation (never a "Coming soon" row), and a group left with no page disappears.

/// The app asking: Permissions (local network, notifications, camera) exist on phones only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum SettingsPlatform {
    Desktop,
    Android,
    Ios,
}

impl SettingsPlatform {
    fn is_phone(self) -> bool {
        matches!(self, Self::Android | Self::Ios)
    }
}

/// Settings' groups, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum SettingsGroupId {
    /// Gateways; SSH host keys.
    Connection,
    /// General; Notifications; Permissions; Trusted sites; Storage.
    ThisDevice,
    /// Models; Providers & keys; Configuration; Profiles; Memory & curator; Delegation.
    Agent,
    /// Scheduled jobs; Messaging; Webhooks; Bot relay.
    Automation,
    /// Capabilities; Status & usage; Vault; Billing.
    ToolsAndAccount,
    /// About, last, under no header.
    About,
}

/// Settings' pages: one per row of the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum SettingsPageId {
    Gateways,
    SshHostKeys,
    General,
    Notifications,
    Permissions,
    TrustedSites,
    Storage,
    Models,
    ProvidersAndKeys,
    Configuration,
    Profiles,
    MemoryAndCurator,
    Delegation,
    ScheduledJobs,
    Messaging,
    Webhooks,
    BotRelay,
    Capabilities,
    StatusAndUsage,
    Vault,
    Billing,
    About,
}

/// What a page or a group applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum SettingsScope {
    /// Kept on this device; needs no gateway.
    Device,
    /// The selected gateway · profile: a scoped group's header names it.
    Gateway,
}

/// A page: where it sits and how it is treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Record)]
pub struct SettingsPageInfo {
    pub id: SettingsPageId,
    pub group: SettingsGroupId,
    /// `Gateway`: it reads and writes the selected gateway profile, so it needs a connected one.
    pub scope: SettingsScope,
    /// It takes or shows a secret (a key, a token, a password, a card): the app keeps it out of
    /// screenshots and the app switcher (Android `FLAG_SECURE`, the iOS cover).
    pub holds_secrets: bool,
}

/// A group as an app shows it: its pages there, in order.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct SettingsGroup {
    pub id: SettingsGroupId,
    /// `Gateway` when one of the pages shown reads the gateway profile: the header then adds
    /// `· gateway / profile`. A scoped group left with only device pages (Automation with just Bot
    /// relay) is `Device`, as nothing in it follows that profile.
    pub scope: SettingsScope,
    /// False for About's group, which sits under no header.
    pub has_header: bool,
    pub pages: Vec<SettingsPageInfo>,
}

/// The tree, in order (the sketch's `TREE`).
const TREE: &[(SettingsGroupId, &[SettingsPageId])] = {
    use SettingsGroupId as G;
    use SettingsPageId as P;
    &[
        (G::Connection, &[P::Gateways, P::SshHostKeys]),
        (G::ThisDevice, &[P::General, P::Notifications, P::Permissions, P::TrustedSites, P::Storage]),
        (
            G::Agent,
            &[P::Models, P::ProvidersAndKeys, P::Configuration, P::Profiles, P::MemoryAndCurator, P::Delegation],
        ),
        (G::Automation, &[P::ScheduledJobs, P::Messaging, P::Webhooks, P::BotRelay]),
        (G::ToolsAndAccount, &[P::Capabilities, P::StatusAndUsage, P::Vault, P::Billing]),
        (G::About, &[P::About]),
    ]
};

impl SettingsGroupId {
    /// What the group's pages apply to unless a page says otherwise (`SettingsPageId::scope`).
    fn scope(self) -> SettingsScope {
        match self {
            Self::Agent | Self::Automation | Self::ToolsAndAccount => SettingsScope::Gateway,
            Self::Connection | Self::ThisDevice | Self::About => SettingsScope::Device,
        }
    }
}

impl SettingsPageId {
    fn group(self) -> SettingsGroupId {
        TREE.iter()
            .find(|(_, pages)| pages.contains(&self))
            .map(|(group, _)| *group)
            .expect("every page is in the tree")
    }

    fn scope(self) -> SettingsScope {
        match self {
            // Under Automation, but the relay runs on this device between every gateway it reaches.
            Self::BotRelay => SettingsScope::Device,
            page => page.group().scope(),
        }
    }

    /// The pages some app already covers: Android's `FLAG_SECURE` pages (Providers & keys, Vault)
    /// and the panes iOS hides from the app switcher, which add Memory & curator (provider
    /// secrets), Delegation, Messaging (passwords, pairing codes), Webhooks (signing secrets) and
    /// Billing. One list, so no app covers less than another.
    fn holds_secrets(self) -> bool {
        matches!(
            self,
            Self::ProvidersAndKeys
                | Self::MemoryAndCurator
                | Self::Delegation
                | Self::Messaging
                | Self::Webhooks
                | Self::Vault
                | Self::Billing
        )
    }
}

/// Where `page` sits and how it is treated.
#[uniffi::export]
pub fn settings_page_info(page: SettingsPageId) -> SettingsPageInfo {
    SettingsPageInfo {
        id: page,
        group: page.group(),
        scope: page.scope(),
        holds_secrets: page.holds_secrets(),
    }
}

/// Whether `platform` has `page` at all: Permissions are a phone's.
#[uniffi::export]
pub fn settings_page_is_on(page: SettingsPageId, platform: SettingsPlatform) -> bool {
    page != SettingsPageId::Permissions || platform.is_phone()
}

/// Every page, in tree order.
#[uniffi::export]
pub fn settings_page_ids() -> Vec<SettingsPageId> {
    TREE.iter().flat_map(|(_, pages)| pages.iter().copied()).collect()
}

/// Settings' navigation on `platform`: the groups in order, each with the pages of `available`
/// (the ones this app has built, in any order) that the platform has, in tree order. A group with
/// none of them is left out.
#[uniffi::export]
pub fn settings_tree(platform: SettingsPlatform, available: Vec<SettingsPageId>) -> Vec<SettingsGroup> {
    TREE.iter()
        .filter_map(|&(group, pages)| {
            let pages: Vec<SettingsPageInfo> = pages
                .iter()
                .copied()
                .filter(|page| available.contains(page) && settings_page_is_on(*page, platform))
                .map(settings_page_info)
                .collect();
            let scope = if pages.iter().any(|page| page.scope == SettingsScope::Gateway) {
                SettingsScope::Gateway
            } else {
                SettingsScope::Device
            };
            (!pages.is_empty()).then(|| SettingsGroup {
                id: group,
                scope,
                has_header: group != SettingsGroupId::About,
                pages,
            })
        })
        .collect()
}
