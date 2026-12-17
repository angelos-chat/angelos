use hermes_core::{
    HermesClient,
    capabilities::{McpServer, SkillContent, SkillRow, TerminalBackends, ToolsetRow},
    cron_jobs::CronJobAction,
    settings::{
        billing::BillingState,
        config::ConfigSchema,
        credentials::EnvVarEntry,
        cron_manage::CronManageJob,
        delegation::{DelegationLiveStatus, DelegationRoutingState},
        memory::{CuratorStatus, MemoryStatus},
        messaging::MessagingPlatformInfo,
        models::{AuxReasoningUpdate, ModelAssignmentRequest, SettingsModelOptions},
        profiles::{ProfileListEntry, ProfileRestCreateRequest},
        vault::{VaultItem, VaultSource},
        webhooks::WebhooksState,
    },
};
use zeroize::Zeroizing;

use crate::settings_config;
pub use crate::settings_nav::Page;
use crate::settings_status::{self, StatusData, StatusRead};

#[derive(Clone, PartialEq, Eq)]
pub struct Target {
    pub gateway: String,
    pub profile: String,
}

pub enum Work {
    Load,
    SaveConfig {
        base: String,
        draft: String,
        clear_confirmed: bool,
    },
    ResetConfig,
    /// A checked file, written over the profile's settings.
    ImportConfig(String),
    ExportConfig,
    LoadSoul(String),
    SaveSoul {
        name: String,
        base: String,
        content: String,
    },
    CreateProfile {
        name: String,
        clone_from: Option<String>,
    },
    RenameProfile {
        id: String,
        name: String,
    },
    DescribeProfile {
        id: String,
        text: String,
    },
    SetModel {
        model: String,
        provider: String,
        confirmed: bool,
    },
    SetKey {
        key: String,
        value: Zeroizing<String>,
    },
    DeleteKey(String),
    SetMemory(String),
    CuratorPause(bool),
    DelegateBackend(String),
    DelegatePause(bool),
    CronPause {
        id: String,
        pause: bool,
    },
    Messaging {
        id: String,
        enabled: bool,
    },
    WebhookToggle {
        name: String,
        enabled: bool,
    },
    WebhookEnable,
    Skill {
        name: String,
        enabled: bool,
    },
    SkillLock {
        name: String,
        locked: bool,
    },
    SkillContent(String),
    Toolset {
        name: String,
        enabled: bool,
    },
    SelectTerminal(String),
    McpToggle {
        name: String,
        enabled: bool,
    },
    VaultSource {
        name: String,
        enabled: bool,
    },
    /// One of Status & usage's tabs.
    Status(StatusRead),
}

pub enum Data {
    Config {
        json: String,
        schema: ConfigSchema,
    },
    /// The profile's own settings, for a file.
    ConfigExport(String),
    Profiles(Vec<ProfileListEntry>),
    Soul {
        name: String,
        content: String,
    },
    Models(SettingsModelOptions),
    Keys(Vec<EnvVarEntry>),
    Memory(MemoryStatus, Option<CuratorStatus>),
    Delegation(DelegationRoutingState, Option<DelegationLiveStatus>),
    Cron(Vec<CronManageJob>),
    Messaging(Vec<MessagingPlatformInfo>),
    Webhooks(WebhooksState),
    Vault(Vec<VaultItem>, Option<Vec<VaultSource>>),
    Billing(BillingState),
    Capabilities {
        skills: Result<Vec<SkillRow>, String>,
        toolsets: Result<Vec<ToolsetRow>, String>,
        terminal: Result<TerminalBackends, String>,
        mcp: Result<Vec<McpServer>, String>,
    },
    SkillContent(SkillContent),
    Status(StatusData),
    ConfirmModel {
        model: String,
        provider: String,
        message: String,
    },
    Saved {
        data: Option<Box<Self>>,
        note: String,
    },
}

pub async fn perform(
    client: &HermesClient,
    target: Target,
    page: Page,
    work: Work,
) -> Result<Data, String> {
    let g = target.gateway.clone();
    let p = Some(target.profile.clone());
    match work {
        Work::Load => return load(client, &target, page).await,
        Work::SaveConfig {
            base,
            draft,
            clear_confirmed,
        } => {
            settings_config::save(
                client,
                g,
                target.profile.clone(),
                base,
                draft,
                clear_confirmed,
            )
            .await?;
        }
        Work::ResetConfig => {
            settings_config::reset(client, g, target.profile.clone()).await?;
            return Ok(saved(client, &target, page, "Configuration reset to defaults.").await);
        }
        Work::ImportConfig(json) => {
            settings_config::import(client, g, target.profile.clone(), json).await?;
            return Ok(saved(client, &target, page, "Imported configuration.").await);
        }
        Work::ExportConfig => {
            return settings_config::export(client, g, target.profile.clone())
                .await
                .map(Data::ConfigExport);
        }
        Work::LoadSoul(name) => {
            let content = client
                .profile_soul_get(g, name.clone())
                .await
                .map_err(message)?
                .content;
            return Ok(Data::Soul { name, content });
        }
        Work::SaveSoul {
            name,
            base,
            content,
        } => {
            let existing = client
                .profile_soul_get(g.clone(), name.clone())
                .await
                .map_err(message)?
                .content;
            if existing != base && existing != content {
                return Err("SOUL.md changed on the gateway. Reopen it before saving.".into());
            }
            client
                .profile_soul_set(g, name.clone(), content.clone())
                .await
                .map_err(message)?;
            return Ok(Data::Saved {
                data: Some(Box::new(Data::Soul { name, content })),
                note: "SOUL.md saved.".into(),
            });
        }
        Work::CreateProfile { name, clone_from } => {
            let clone_config = clone_from.is_some();
            let result = client
                .profile_create_rest(
                    g,
                    ProfileRestCreateRequest {
                        name,
                        clone_from,
                        clone_config,
                        ..Default::default()
                    },
                )
                .await
                .map_err(message)?;
            if !result.ok {
                return Err(result
                    .warning
                    .unwrap_or_else(|| "The gateway did not create the profile.".into()));
            }
        }
        Work::RenameProfile { id, name } => {
            if !client
                .profile_rename(g, id, name)
                .await
                .map_err(message)?
                .ok
            {
                return Err("The gateway did not rename the profile.".into());
            }
        }
        Work::DescribeProfile { id, text } => {
            client
                .profile_description_set(g, id, text)
                .await
                .map_err(message)?;
        }
        Work::SetModel {
            model,
            provider,
            confirmed,
        } => {
            let request = ModelAssignmentRequest {
                scope: "main".into(),
                provider: provider.clone(),
                model: model.clone(),
                task: String::new(),
                reasoning_effort: AuxReasoningUpdate::Untouched,
                base_url: String::new(),
                api_key: String::new(),
                confirm_expensive_model: confirmed,
                profile: p,
            };
            let outcome = client
                .settings_model_set(g, request)
                .await
                .map_err(message)?;
            if outcome.confirm_required {
                return Ok(Data::ConfirmModel {
                    model,
                    provider,
                    message: outcome.confirm_message.unwrap_or_else(|| {
                        "The gateway requires confirmation for this model.".into()
                    }),
                });
            }
            if !outcome.ok {
                return Err(outcome
                    .notice
                    .unwrap_or_else(|| "The gateway did not change the default model.".into()));
            }
        }
        Work::SetKey { key, mut value } => {
            client
                .env_set(g, key, std::mem::take(&mut *value), false, p)
                .await
                .map_err(message)?;
        }
        Work::DeleteKey(key) => {
            client.env_delete(g, key, p).await.map_err(message)?;
        }
        Work::SetMemory(provider) => {
            client
                .memory_set_provider(g, p, provider)
                .await
                .map_err(message)?;
        }
        Work::CuratorPause(paused) => {
            client
                .curator_set_paused(g, p, paused)
                .await
                .map_err(message)?;
        }
        Work::DelegateBackend(backend) => {
            client
                .delegation_set_backend(g, p, backend)
                .await
                .map_err(message)?;
        }
        Work::DelegatePause(paused) => {
            client
                .delegation_set_paused(g, p, paused)
                .await
                .map_err(message)?;
        }
        Work::CronPause { id, pause } => {
            client
                .cron_job_action(
                    g,
                    target.profile.clone(),
                    id,
                    if pause {
                        CronJobAction::Pause
                    } else {
                        CronJobAction::Resume
                    },
                )
                .await
                .map_err(message)?;
        }
        Work::Messaging { id, enabled } => {
            let result = client
                .messaging_platform_update(g, id, p, Some(enabled), Vec::new(), Vec::new())
                .await
                .map_err(message)?;
            if !result.ok {
                return Err("The gateway did not update the platform.".into());
            }
        }
        Work::WebhookToggle { name, enabled } => {
            client
                .webhook_set_enabled(g, name, enabled, p)
                .await
                .map_err(message)?;
        }
        Work::WebhookEnable => {
            let result = client.webhooks_enable(g, p).await.map_err(message)?;
            if !result.ok {
                return Err("The gateway did not enable webhooks.".into());
            }
            let note = if result.needs_restart {
                "Saved. Restart the gateway to enable webhooks."
            } else {
                "Webhooks enabled."
            };
            return Ok(saved(client, &target, page, note).await);
        }
        Work::Skill { name, enabled } => {
            client
                .set_skill_enabled(g, target.profile.clone(), name, enabled)
                .await
                .map_err(message)?;
        }
        Work::SkillLock { name, locked } => {
            client
                .set_skill_locked(g, target.profile.clone(), name, locked)
                .await
                .map_err(message)?;
        }
        Work::SkillContent(name) => {
            return client
                .skill_content(g, target.profile, name)
                .await
                .map(Data::SkillContent)
                .map_err(message);
        }
        Work::Toolset { name, enabled } => {
            let result = client
                .set_toolset_enabled(g, target.profile.clone(), name, enabled)
                .await
                .map_err(message)?;
            if let Some(action) = result.post_setup_started {
                return Ok(saved(
                    client,
                    &target,
                    page,
                    &format!("Saved. Gateway setup started ({action})."),
                )
                .await);
            }
        }
        Work::SelectTerminal(backend) => {
            client
                .select_terminal_backend(g, target.profile.clone(), backend)
                .await
                .map_err(message)?;
        }
        Work::McpToggle { name, enabled } => {
            client
                .mcp_set_enabled(g, target.profile.clone(), name, enabled)
                .await
                .map_err(message)?;
        }
        Work::VaultSource { name, enabled } => {
            client
                .vault_source_set(g, name, enabled, p)
                .await
                .map_err(message)?;
        }
        Work::Status(read) => {
            return settings_status::read(client, g, target.profile, read)
                .await
                .map(Data::Status);
        }
    }
    Ok(saved(client, &target, page, "Saved.").await)
}

async fn load(client: &HermesClient, target: &Target, page: Page) -> Result<Data, String> {
    let g = target.gateway.clone();
    let p = Some(target.profile.clone());
    let data = match page {
        Page::Gateways => return Err("Gateway settings are stored on this Mac.".into()),
        Page::TrustedSites => return Err("Trusted sites are stored on this Mac.".into()),
        Page::General
        | Page::Notifications
        | Page::Storage
        | Page::BotRelay
        | Page::About => return Err("These settings are kept on this Mac.".into()),
        Page::Status => Data::Status(
            settings_status::read(client, g, target.profile.clone(), StatusRead::Overview).await?,
        ),
        Page::Config => {
            let read = settings_config::read(client, g, target.profile.clone()).await?;
            Data::Config {
                json: read.json,
                schema: read.schema,
            }
        }
        Page::Profiles => Data::Profiles(client.profiles_list_rest(g).await.map_err(message)?),
        Page::Models => Data::Models(
            client
                .settings_model_options(g, p, false, true, false)
                .await
                .map_err(message)?,
        ),
        Page::Keys => Data::Keys(client.env_list(g, p).await.map_err(message)?),
        Page::Memory => {
            let (memory, curator) = tokio::join!(
                client.memory_status(g.clone(), p.clone()),
                client.curator_status(g, p)
            );
            Data::Memory(memory.map_err(message)?, curator.ok())
        }
        Page::Delegation => {
            let (routing, live) = tokio::join!(
                client.delegation_routing(g.clone(), p.clone()),
                client.delegation_status(g, p)
            );
            Data::Delegation(routing.map_err(message)?, live.ok())
        }
        Page::Cron => Data::Cron(client.cron_manage_jobs(g, p).await.map_err(message)?),
        Page::Messaging => Data::Messaging(
            client
                .messaging_platforms_list(g, p)
                .await
                .map_err(message)?,
        ),
        Page::Webhooks => Data::Webhooks(client.webhooks_list(g, p).await.map_err(message)?),
        Page::Vault => {
            let (items, sources) = tokio::join!(
                client.vault_list(g.clone(), p.clone()),
                client.vault_sources(g, p)
            );
            Data::Vault(items.map_err(message)?, sources.ok())
        }
        Page::Capabilities => {
            let (skills, toolsets, terminal, mcp) = tokio::join!(
                client.capability_skills(g.clone(), target.profile.clone()),
                client.capability_toolsets(g.clone(), target.profile.clone()),
                client.terminal_backends(g.clone(), target.profile.clone()),
                client.mcp_servers(g, target.profile.clone()),
            );
            Data::Capabilities {
                skills: skills.map_err(message),
                toolsets: toolsets.map_err(message),
                terminal: terminal.map_err(message),
                mcp: mcp.map_err(message),
            }
        }
        Page::Billing => Data::Billing(client.billing_state(g, p).await.map_err(message)?),
    };
    Ok(data)
}

async fn saved(client: &HermesClient, target: &Target, page: Page, note: &str) -> Data {
    match load(client, target, page).await {
        Ok(data) => Data::Saved {
            data: Some(Box::new(data)),
            note: note.to_owned(),
        },
        Err(error) => Data::Saved {
            data: None,
            note: format!("{note} Refresh failed. {error}"),
        },
    }
}

fn message(error: impl std::fmt::Display) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        gateway::{self, Request, Update},
        settings::{RegistryWork, gateways},
    };

    #[test]
    #[ignore = "requires the repository's fake gateway on loopback"]
    fn saves_a_gateway_and_persists_profile_config() {
        use std::time::Duration;
        let directory = tempfile::tempdir().unwrap();
        let endpoint = std::env::var("HERMES_D2_FIXTURE_ENDPOINT").unwrap();
        let (requests, mut updates) = gateway::start(directory.path().to_owned());
        requests
            .send(Request::Registry {
                id: 1,
                work: RegistryWork::Save(Box::new(gateways::Draft {
                    id: None,
                    name: "Fixture".into(),
                    operator: "Settings test".into(),
                    endpoint,
                    mode: gateways::Mode::Direct,
                    host: String::new(),
                    user: String::new(),
                    port: String::new(),
                    key: String::new(),
                    remote_port: String::new(),
                    credential_kind: "session_token".into(),
                    local: false,
                    credential: gateways::Credential::Replace(Zeroizing::new(
                        "fixture-token".into(),
                    )),
                })),
            })
            .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let gateway = loop {
                    match updates.recv().await.unwrap() {
                        Update::Registry { result, .. } => assert!(result.is_ok(), "{result:?}"),
                        Update::RegistryChanged(gateways) => {
                            assert!(gateways[0].has_auth_token && gateways[0].auth_token.is_none());
                            break gateways[0].id.clone();
                        }
                        _ => {}
                    }
                };
                requests
                    .send(Request::Connect {
                        id: gateway.clone(),
                        force: false,
                    })
                    .unwrap();
                let target = Target {
                    gateway,
                    profile: "default".into(),
                };
                while !matches!(updates.recv().await.unwrap(), Update::Connected { .. }) {}
                requests
                    .send(Request::Settings {
                        id: 2,
                        target: target.clone(),
                        page: Page::Config,
                        work: Work::Load,
                    })
                    .unwrap();
                let baseline = loop {
                    if let Update::Settings { id: 2, result } = updates.recv().await.unwrap() {
                        let Data::Config { json, .. } = *result.unwrap() else {
                            panic!()
                        };
                        break json;
                    }
                };
                let draft = hermes_core::settings::config::config_set_nested_json(
                    baseline.clone(),
                    "display.language".into(),
                    r#""pt""#.into(),
                )
                .unwrap();
                requests
                    .send(Request::Settings {
                        id: 3,
                        target,
                        page: Page::Config,
                        work: Work::SaveConfig {
                            base: baseline,
                            draft,
                            clear_confirmed: false,
                        },
                    })
                    .unwrap();
                loop {
                    if let Update::Settings { id: 3, result } = updates.recv().await.unwrap() {
                        let Data::Saved {
                            data: Some(data), ..
                        } = *result.unwrap()
                        else {
                            panic!()
                        };
                        let Data::Config { json, .. } = *data else {
                            panic!()
                        };
                        assert_eq!(
                            serde_json::from_str::<serde_json::Value>(&json).unwrap()["display"]["language"],
                            "pt"
                        );
                        break;
                    }
                }
            })
            .await
            .unwrap();
        });
    }
}
