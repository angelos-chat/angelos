//! Settings' one structure (`core/src/design/settings_nav.rs`): the owner's settings sketch's
//! `TREE`, its scopes and secrets, and how an app's built pages and platform shape what it shows.

use std::collections::HashSet;

use hermes_core::{
    settings_page_ids, settings_page_info, settings_page_is_on, settings_tree, SettingsGroup, SettingsGroupId,
    SettingsPageId, SettingsPlatform, SettingsScope,
};

use SettingsGroupId as G;
use SettingsPageId as P;

const PLATFORMS: [SettingsPlatform; 3] = [SettingsPlatform::Desktop, SettingsPlatform::Android, SettingsPlatform::Ios];

/// The sketch's tree, group by group (`settings.html`, `TREE`).
fn sketch() -> Vec<(SettingsGroupId, Vec<SettingsPageId>)> {
    vec![
        (G::Connection, vec![P::Gateways, P::SshHostKeys]),
        (G::ThisDevice, vec![P::General, P::Notifications, P::Permissions, P::TrustedSites, P::Storage]),
        (
            G::Agent,
            vec![P::Models, P::ProvidersAndKeys, P::Configuration, P::Profiles, P::MemoryAndCurator, P::Delegation],
        ),
        (G::Automation, vec![P::ScheduledJobs, P::Messaging, P::Webhooks, P::BotRelay]),
        (G::ToolsAndAccount, vec![P::Capabilities, P::StatusAndUsage, P::Vault, P::Billing]),
        (G::About, vec![P::About]),
    ]
}

fn shape(tree: &[SettingsGroup]) -> Vec<(SettingsGroupId, Vec<SettingsPageId>)> {
    tree.iter().map(|group| (group.id, group.pages.iter().map(|page| page.id).collect())).collect()
}

#[test]
fn a_phone_with_every_page_shows_the_sketch_in_order() {
    for platform in [SettingsPlatform::Android, SettingsPlatform::Ios] {
        assert_eq!(shape(&settings_tree(platform, settings_page_ids())), sketch(), "{platform:?}");
    }
}

#[test]
fn every_page_is_in_exactly_one_group() {
    let ids = settings_page_ids();
    assert_eq!(ids.len(), 22);
    assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len(), "no page twice");
    assert_eq!(ids, sketch().into_iter().flat_map(|(_, pages)| pages).collect::<Vec<_>>());
    for (group, pages) in sketch() {
        for page in pages {
            assert_eq!(settings_page_info(page).group, group, "{page:?}");
            assert_eq!(settings_page_info(page).id, page);
        }
    }
}

#[test]
fn the_agent_automation_and_tools_groups_are_scoped_to_the_gateway() {
    let tree = settings_tree(SettingsPlatform::Android, settings_page_ids());
    let scopes: Vec<_> = tree.iter().map(|group| (group.id, group.scope, group.has_header)).collect();
    assert_eq!(
        scopes,
        vec![
            (G::Connection, SettingsScope::Device, true),
            (G::ThisDevice, SettingsScope::Device, true),
            (G::Agent, SettingsScope::Gateway, true),
            (G::Automation, SettingsScope::Gateway, true),
            (G::ToolsAndAccount, SettingsScope::Gateway, true),
            (G::About, SettingsScope::Device, false),
        ]
    );
}

/// A group's header names the gateway profile only when a page it shows reads it: Android's
/// Automation holds only the relay, a device switch.
#[test]
fn a_group_is_scoped_only_while_it_shows_a_gateway_page() {
    let relay_only = settings_tree(SettingsPlatform::Android, vec![P::BotRelay, P::Vault, P::Gateways]);
    let scopes: Vec<_> = relay_only.iter().map(|group| (group.id, group.scope)).collect();
    assert_eq!(
        scopes,
        vec![
            (G::Connection, SettingsScope::Device),
            (G::Automation, SettingsScope::Device),
            (G::ToolsAndAccount, SettingsScope::Gateway),
        ]
    );
    // With a gateway page beside it, the relay's group is scoped again.
    let with_jobs = settings_tree(SettingsPlatform::Ios, vec![P::BotRelay, P::ScheduledJobs]);
    assert_eq!(with_jobs.len(), 1);
    assert_eq!(with_jobs[0].scope, SettingsScope::Gateway);
    // Every group's scope is its shown pages': Gateway if any of them reads the gateway.
    for platform in PLATFORMS {
        for group in settings_tree(platform, settings_page_ids()) {
            let any_gateway = group.pages.iter().any(|page| page.scope == SettingsScope::Gateway);
            assert_eq!(group.scope == SettingsScope::Gateway, any_gateway, "{:?}", group.id);
        }
    }
}

#[test]
fn pages_read_the_gateway_profile_only_in_scoped_groups_and_the_relay_stays_on_the_device() {
    let gateway: Vec<_> =
        settings_page_ids().into_iter().filter(|page| settings_page_info(*page).scope == SettingsScope::Gateway).collect();
    assert_eq!(
        gateway,
        vec![
            P::Models,
            P::ProvidersAndKeys,
            P::Configuration,
            P::Profiles,
            P::MemoryAndCurator,
            P::Delegation,
            P::ScheduledJobs,
            P::Messaging,
            P::Webhooks,
            P::Capabilities,
            P::StatusAndUsage,
            P::Vault,
            P::Billing,
        ]
    );
    // The relay switch is this device's: it relays between every gateway it reaches.
    assert_eq!(settings_page_info(P::BotRelay).scope, SettingsScope::Device);
    assert_eq!(settings_page_info(P::BotRelay).group, G::Automation);
}

#[test]
fn secret_pages_are_the_ones_any_app_covers_today() {
    let secret: Vec<_> =
        settings_page_ids().into_iter().filter(|page| settings_page_info(*page).holds_secrets).collect();
    assert_eq!(
        secret,
        vec![P::ProvidersAndKeys, P::MemoryAndCurator, P::Delegation, P::Messaging, P::Webhooks, P::Vault, P::Billing]
    );
    // Every secret page reads the gateway; no device page holds one.
    for page in secret {
        assert_eq!(settings_page_info(page).scope, SettingsScope::Gateway, "{page:?}");
    }
    // The tree carries the same flags.
    for group in settings_tree(SettingsPlatform::Desktop, settings_page_ids()) {
        for page in group.pages {
            assert_eq!(page, settings_page_info(page.id));
        }
    }
}

#[test]
fn permissions_are_a_phones_only() {
    for page in settings_page_ids() {
        for platform in PLATFORMS {
            let expected = page != P::Permissions || platform != SettingsPlatform::Desktop;
            assert_eq!(settings_page_is_on(page, platform), expected, "{page:?} on {platform:?}");
        }
    }
    let desktop = shape(&settings_tree(SettingsPlatform::Desktop, settings_page_ids()));
    let mut expected = sketch();
    expected[1].1.retain(|page| *page != P::Permissions);
    assert_eq!(desktop, expected);
}

#[test]
fn pages_an_app_has_not_built_are_left_out_and_empty_groups_go() {
    // Today's desktop pages, given in no particular order and once twice.
    let desktop = vec![
        P::Billing,
        P::Gateways,
        P::TrustedSites,
        P::Permissions, // the platform has none: still left out
        P::General,
        P::Configuration,
        P::Profiles,
        P::Models,
        P::ProvidersAndKeys,
        P::MemoryAndCurator,
        P::Delegation,
        P::ScheduledJobs,
        P::Messaging,
        P::Webhooks,
        P::Vault,
        P::Capabilities,
        P::Gateways,
    ];
    assert_eq!(
        shape(&settings_tree(SettingsPlatform::Desktop, desktop)),
        vec![
            (G::Connection, vec![P::Gateways]),
            (G::ThisDevice, vec![P::General, P::TrustedSites]),
            (
                G::Agent,
                vec![P::Models, P::ProvidersAndKeys, P::Configuration, P::Profiles, P::MemoryAndCurator, P::Delegation],
            ),
            (G::Automation, vec![P::ScheduledJobs, P::Messaging, P::Webhooks]),
            (G::ToolsAndAccount, vec![P::Capabilities, P::Vault, P::Billing]),
        ],
        "no About page: its group goes, header and all"
    );

    // A phone with only device pages: the scoped groups go.
    let device_only = vec![P::About, P::Notifications, P::Gateways];
    assert_eq!(
        shape(&settings_tree(SettingsPlatform::Ios, device_only)),
        vec![
            (G::Connection, vec![P::Gateways]),
            (G::ThisDevice, vec![P::Notifications]),
            (G::About, vec![P::About]),
        ]
    );

    for platform in PLATFORMS {
        assert!(settings_tree(platform, Vec::new()).is_empty(), "{platform:?}");
        // Permissions alone on the desktop leaves nothing.
        assert_eq!(settings_tree(platform, vec![P::Permissions]).is_empty(), platform == SettingsPlatform::Desktop);
    }
}

#[test]
fn no_group_is_ever_shown_empty() {
    // Every subset of one group's pages, on every platform.
    for platform in PLATFORMS {
        for page in settings_page_ids() {
            let tree = settings_tree(platform, vec![page]);
            assert!(tree.iter().all(|group| !group.pages.is_empty()));
            assert_eq!(tree.len(), usize::from(settings_page_is_on(page, platform)), "{page:?} on {platform:?}");
            if let Some(group) = tree.first() {
                assert_eq!(group.id, settings_page_info(page).group);
            }
        }
    }
}
