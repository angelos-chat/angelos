//! Hermes Bots on the connected gateway: each bot is a profile with a look in its `ui_meta` and
//! one hidden "Bot Chat". The rules (names, the SOUL a new bot starts with, duplicate names,
//! tool picks, finding the chat) come from the core's `bots` module, as the Swift app uses them.

use hermes_core::{
    BotCapabilityPicks, BotMetaPatch, BotMetaSaveOutcome, BotRoster, HermesClient,
    ProfileConfigureRequest, ProfileCreateRequest, RosterBot, bot_capability_picks_applying,
    bot_capability_picks_is_dirty, bot_compose_soul, bot_profile_slug,
    duplicate_profile_name,
};

/// A bot's picked colour and shape; `None` keeps the automatic one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    pub color: Option<String>,
    pub shape: Option<String>,
}

/// What an edit changed in a bot's look: `None` leaves a stored value as it is (the merge keeps
/// it), `Some("")` restores Auto.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LookChange {
    pub color: Option<String>,
    pub shape: Option<String>,
    /// The new look has an explicit pick.
    pub custom: bool,
}

impl LookChange {
    pub fn between(old: &Look, new: &Look) -> Option<Self> {
        let changed = |old: &Option<String>, new: &Option<String>| {
            (old != new).then(|| new.clone().unwrap_or_default())
        };
        (old != new).then(|| Self {
            color: changed(&old.color, &new.color),
            shape: changed(&old.shape, &new.shape),
            custom: new.color.is_some() || new.shape.is_some(),
        })
    }
}

/// A change to the gateway's bots.
#[derive(Clone, Debug)]
pub enum BotWork {
    Create {
        name: String,
        description: String,
        soul: String,
        /// Provider and model; `None` uses the gateway's default.
        model: Option<(String, String)>,
        picks: Option<BotCapabilityPicks>,
        look: Look,
    },
    /// `None` leaves a field as it is.
    Save {
        name: String,
        description: Option<String>,
        soul: Option<String>,
        model: Option<(String, String)>,
        /// The gateway asked to confirm this model and the user said yes.
        confirm: bool,
        picks: Option<BotCapabilityPicks>,
        look: Option<LookChange>,
    },
    Duplicate {
        name: String,
    },
    Flag {
        name: String,
        patch: BotMetaPatch,
    },
    Delete {
        name: String,
    },
}

/// What a finished change asks the window to do next.
pub struct Done {
    pub notice: String,
    /// A new bot whose chat opens now; `true` sends its introduction.
    pub open: Option<(String, bool)>,
    /// The gateway asks before switching to this model: its question. Nothing else was written.
    pub confirm: Option<String>,
}

impl Done {
    fn notice(notice: impl Into<String>) -> Self {
        Self {
            notice: notice.into(),
            open: None,
            confirm: None,
        }
    }
}

fn rows(gateway: &str, roster: &BotRoster) -> Vec<RosterBot> {
    roster
        .profiles
        .iter()
        .map(|profile| RosterBot {
            gateway_id: gateway.to_owned(),
            gateway_name: String::new(),
            profile: profile.clone(),
            hermes_handle_taken: false,
            reachable: true,
        })
        .collect()
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn failed_sections(applied: std::collections::HashMap<String, bool>) -> Option<String> {
    let mut failed: Vec<String> = applied
        .into_iter()
        .filter(|(_, applied)| !applied)
        .map(|(section, _)| section)
        .collect();
    failed.sort();
    (!failed.is_empty()).then(|| failed.join(", "))
}

/// Writes the changed tool sections; the answer names what did not save.
async fn save_picks(
    client: &HermesClient,
    gateway: &str,
    name: &str,
    picks: BotCapabilityPicks,
) -> Option<String> {
    if !bot_capability_picks_is_dirty(picks.clone()) {
        return None;
    }
    let request = bot_capability_picks_applying(picks, ProfileConfigureRequest::default());
    match client
        .configure_profile(gateway.to_owned(), name.to_owned(), request)
        .await
    {
        Ok(outcome) => failed_sections(outcome.applied),
        Err(error) => Some(error.to_string()),
    }
}

pub async fn perform(
    client: &HermesClient,
    gateway: &str,
    roster: Option<&BotRoster>,
    work: BotWork,
) -> Result<Done, String> {
    let gateway = gateway.to_owned();
    let error = |error: hermes_core::HermesError| error.to_string();
    match work {
        BotWork::Create {
            name,
            description,
            soul,
            model,
            picks,
            look,
        } => {
            let roster = roster.ok_or("Load the bots before adding one.")?;
            let slug = bot_profile_slug(name.clone());
            if slug.is_empty() {
                return Err("Give the bot a name.".into());
            }
            if roster.profiles.iter().any(|profile| profile.name == slug) {
                return Err(format!("An agent named “{slug}” already exists."));
            }
            // Keep the user's typed display name verbatim while the profile id uses its lowercase slug.
            let title = name.trim().to_owned();
            let soul = bot_compose_soul(
                slug.clone(),
                title.clone(),
                description.clone(),
                soul,
                rows(&gateway, roster),
                roster.bot_mode_protocol,
            );
            client
                .create_profile(
                    gateway.clone(),
                    ProfileCreateRequest {
                        name: slug.clone(),
                        description: Some(description.trim().to_owned()),
                        soul: Some(soul),
                        provider: model.as_ref().map(|(provider, _)| provider.clone()),
                        model: model.map(|(_, model)| model),
                        ..Default::default()
                    },
                )
                .await
                .map_err(error)?;
            // Best-effort follow-ups: the bot exists either way, but surface any partial failures.
            let mut warnings = Vec::new();
            if let Some(picks) = picks
                && let Some(problem) = save_picks(client, &gateway, &slug, picks).await
            {
                warnings.push(format!("tool settings ({problem})"));
            }
            let patch = BotMetaPatch {
                title: (!title.is_empty()).then(|| title.clone()),
                custom: (look.shape.is_some() || look.color.is_some()).then_some(true),
                color: look.color,
                shape: look.shape,
                image_kind: Some("shape".into()),
                created: Some(now_ms()),
                ..Default::default()
            };
            match client
                .save_bot_meta(gateway.clone(), slug.clone(), patch)
                .await
            {
                Ok(BotMetaSaveOutcome::Persisted { .. } | BotMetaSaveOutcome::Unsupported) => {}
                Ok(BotMetaSaveOutcome::Unreachable { message }) => {
                    warnings.push(format!("appearance ({message})"));
                }
                Ok(BotMetaSaveOutcome::Failed) | Err(_) => {
                    warnings.push("appearance".to_owned());
                }
            }
            let problem = client.bot_runtime_problem(gateway, slug.clone()).await;
            let shown = if title.is_empty() { &slug } else { &title };
            let mut notice = match problem {
                None => format!("Bot “{shown}” created."),
                Some(_) => format!(
                    "Bot “{shown}” created. No model provider is ready for it yet, so it skipped \
                     its introduction. Pick a model for it with Edit."
                ),
            };
            if !warnings.is_empty() {
                notice.push_str(&format!(
                    " Some details could not be saved: {}.",
                    warnings.join("; ")
                ));
            }
            Ok(Done {
                notice,
                open: Some((slug, problem.is_none())),
                confirm: None,
            })
        }
        BotWork::Save {
            name,
            description,
            soul,
            model,
            confirm,
            picks,
            look,
        } => {
            let mut problems = Vec::new();
            // Apply model/description/SOUL first so an expensive-model confirmation returns
            // before mutating bot metadata or tool picks.
            if description.is_some() || soul.is_some() || model.is_some() {
                let request = ProfileConfigureRequest {
                    description: description.map(|text| text.trim().to_owned()),
                    soul,
                    provider: model.as_ref().map(|(provider, _)| provider.clone()),
                    model: model.map(|(_, model)| model),
                    confirm_expensive_model: confirm,
                    ..Default::default()
                };
                match client
                    .configure_profile(gateway.clone(), name.clone(), request)
                    .await
                {
                    Ok(outcome) if outcome.confirm_required => {
                        return Ok(Done {
                            notice: String::new(),
                            open: None,
                            confirm: Some(
                                outcome
                                    .confirm_message
                                    .unwrap_or_else(|| "Switch to this model?".into()),
                            ),
                        });
                    }
                    Ok(outcome) => problems.extend(failed_sections(outcome.applied)),
                    Err(failure) => problems.push(failure.to_string()),
                }
            }
            if let Some(look) = look {
                // Only what the editor changed is written; the merge keeps every other value.
                let patch = BotMetaPatch {
                    custom: look.custom.then_some(true),
                    color: look.color,
                    shape: look.shape,
                    image_kind: Some("shape".into()),
                    ..Default::default()
                };
                match client
                    .save_bot_meta(gateway.clone(), name.clone(), patch)
                    .await
                {
                    Ok(BotMetaSaveOutcome::Persisted { .. } | BotMetaSaveOutcome::Unsupported) => {}
                    Ok(BotMetaSaveOutcome::Unreachable { message }) => {
                        return Err(format!("The gateway did not answer: {message}"));
                    }
                    Ok(BotMetaSaveOutcome::Failed) | Err(_) => problems.push("its look".to_owned()),
                }
            }
            if let Some(picks) = picks
                && let Some(problem) = save_picks(client, &gateway, &name, picks).await
            {
                problems.push(format!("its tools, skills or MCP servers ({problem})"));
            }
            if problems.is_empty() {
                Ok(Done::notice("Bot updated."))
            } else {
                Err(format!(
                    "Some of it was not saved: {}.",
                    problems.join("; ")
                ))
            }
        }
        BotWork::Duplicate { name } => {
            let roster = roster.ok_or("Load the bots first.")?;
            let taken = roster.profiles.iter().map(|p| p.name.clone()).collect();
            let copy = duplicate_profile_name(name.clone(), taken)
                .ok_or("No free name for the duplicate.")?;
            let source = roster.profiles.iter().find(|p| p.name == name);
            let description = client
                .describe_profile(gateway.clone(), name.clone())
                .await
                .map(|details| details.description)
                .ok()
                .or_else(|| source.and_then(|p| p.description.clone()));
            client
                .create_profile(
                    gateway.clone(),
                    ProfileCreateRequest {
                        name: copy.clone(),
                        description,
                        clone_from: Some(name.clone()),
                        ..Default::default()
                    },
                )
                .await
                .map_err(error)?;
            if let Some(meta) = source.and_then(|p| p.bot_meta.clone()) {
                let title = meta
                    .title
                    .map(|t| {
                        if t.is_empty() {
                            t
                        } else {
                            format!("{t} (copy)")
                        }
                    })
                    .unwrap_or_default();
                let look = BotMetaPatch {
                    title: Some(title),
                    description: meta.description,
                    color: meta.color,
                    shape: meta.shape,
                    custom: Some(meta.custom),
                    hidden: Some(meta.hidden),
                    pinned: Some(meta.pinned),
                    image_kind: meta.image_kind,
                    created: None,
                };
                let _ = client
                    .save_bot_meta(gateway.clone(), copy.clone(), look)
                    .await;
            }
            Ok(Done::notice(format!("Duplicated {name} as “{copy}”.")))
        }
        BotWork::Flag { name, patch } => {
            match client.save_bot_meta(gateway, name.clone(), patch).await {
                Ok(BotMetaSaveOutcome::Persisted { .. }) => Ok(Done::notice("")),
                Ok(BotMetaSaveOutcome::Unreachable { message }) => {
                    Err(format!("The gateway did not answer: {message}"))
                }
                Ok(_) => Err(format!("{name} could not be updated on this gateway.")),
                Err(failure) => Err(failure.to_string()),
            }
        }
        BotWork::Delete { name } => {
            let outcome = client
                .delete_profile(gateway, name.clone())
                .await
                .map_err(error)?;
            let notice = if outcome.already_absent {
                format!("“{name}” was already deleted.")
            } else if outcome.settlement_pending {
                format!(
                    "“{name}” was deleted; finish it on the gateway host with: {}",
                    outcome
                        .retry_command
                        .unwrap_or_else(|| format!("hermes profile delete {name} --yes"))
                )
            } else {
                format!("Deleted “{name}”.")
            };
            Ok(Done::notice(notice))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Look, LookChange};

    fn look(color: Option<&str>, shape: Option<&str>) -> Look {
        Look { color: color.map(Into::into), shape: shape.map(Into::into) }
    }

    #[test]
    fn a_look_change_writes_only_what_the_editor_changed() {
        let old = look(Some("#9b7bff"), Some("cloud"));
        assert_eq!(LookChange::between(&old, &old), None);
        let shape = LookChange::between(&old, &look(Some("#9b7bff"), Some("droplet"))).unwrap();
        assert_eq!(shape, LookChange { color: None, shape: Some("droplet".into()), custom: true });
        let auto = LookChange::between(&old, &look(None, None)).unwrap();
        assert_eq!(auto, LookChange { color: Some(String::new()), shape: Some(String::new()), custom: false });
        let colour = LookChange::between(&look(None, None), &look(Some("#66d1ff"), None)).unwrap();
        assert_eq!(colour, LookChange { color: Some("#66d1ff".into()), shape: None, custom: true });
    }
}
