use hermes_core::{
    HermesClient, HermesError,
    models::CommandEntry,
    slash_commands::{SlashAction, SlashPicker, SlashSurface, resolve_slash_command, slash_help},
};

pub enum Outcome {
    Notice(String),
    Prefill(String),
    RecoverDraft {
        text: String,
        notice: String,
    },
    Send {
        text: String,
        display: String,
    },
    New(String),
    Open {
        id: String,
        draft: Option<String>,
        retry: bool,
    },
    Title(String),
    ConfirmModel {
        model: String,
        provider: Option<String>,
        detail: String,
    },
    Stop,
}

pub fn help(catalog: &[CommandEntry]) -> Vec<(String, String)> {
    slash_help(catalog.to_vec())
        .into_iter()
        .filter(|row| {
            resolve_slash_command(row.name.clone(), catalog.to_vec()).is_some_and(|route| {
                match route.surface {
                    SlashSurface::Action { action } => supports(action),
                    SlashSurface::Exec { .. } => true,
                    SlashSurface::Picker { .. } | SlashSurface::Unavailable { .. } => false,
                }
            })
        })
        .map(|row| (row.name, row.description))
        .collect()
}

fn supports(action: SlashAction) -> bool {
    matches!(
        action,
        SlashAction::New
            | SlashAction::Help
            | SlashAction::Palette
            | SlashAction::History
            | SlashAction::Profile
            | SlashAction::Stop
            | SlashAction::Btw
            | SlashAction::Background
            | SlashAction::Branch
            | SlashAction::Compress
            | SlashAction::Title
            | SlashAction::Undo
            | SlashAction::Retry
            | SlashAction::Steer
            | SlashAction::Queue
            | SlashAction::Reasoning
    )
}

pub async fn run(
    client: &HermesClient,
    gateway: &str,
    id: &str,
    profile: &str,
    input: String,
    catalog: &[CommandEntry],
    running: bool,
) -> Result<Outcome, String> {
    let mut command = input;
    let notice = |text| Ok(Outcome::Notice(text));
    let context = || (gateway.to_owned(), id.to_owned(), Some(profile.to_owned()));
    for _ in 0..4 {
        let Some(route) = resolve_slash_command(command.clone(), catalog.to_vec()) else {
            return notice(
                help(catalog)
                    .into_iter()
                    .map(|(name, description)| format!("{name}  {description}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        };
        let (gateway, id, profile_arg) = context();
        match route.surface {
            SlashSurface::Unavailable { message }
            | SlashSurface::Exec {
                blocked: Some(message),
            } => return notice(message),
            SlashSurface::Picker {
                picker: SlashPicker::Session,
            } => {
                return notice("Choose a conversation from the session sidebar.".into());
            }
            SlashSurface::Picker {
                picker: SlashPicker::Model,
            } => {
                let arg = route.arg.split_whitespace().collect::<Vec<_>>();
                if arg.is_empty() {
                    let options = client
                        .model_options(gateway, Some(id), profile_arg)
                        .await
                        .map_err(message)?;
                    let rows = options
                        .providers
                        .into_iter()
                        .flat_map(|provider| {
                            provider.models.into_iter().map(move |model| {
                                format!("/model {model} --provider {}", provider.slug)
                            })
                        })
                        .collect::<Vec<_>>();
                    return notice(if rows.is_empty() {
                        "The gateway did not list any models.".into()
                    } else {
                        rows.join("\n")
                    });
                }
                let (model, provider) = match arg.as_slice() {
                    [model] => (*model, None),
                    [model, "--provider", provider] => (*model, Some((*provider).to_owned())),
                    _ => return notice("Usage: /model <name> [--provider <provider>]".into()),
                };
                let result = client
                    .set_model(
                        gateway,
                        id,
                        profile_arg,
                        model.into(),
                        provider.clone(),
                        false,
                    )
                    .await
                    .map_err(message)?;
                if result.status == "confirmation_required" {
                    return Ok(Outcome::ConfirmModel {
                        model: model.into(),
                        provider,
                        detail: result.confirm_message.unwrap_or_else(|| {
                            "The gateway requires confirmation for this model.".into()
                        }),
                    });
                }
                return notice(format!("Model: {model} ({})", result.status));
            }
            SlashSurface::Action { action } => {
                let arg = route.arg.clone();
                match action {
                    SlashAction::New => return Ok(Outcome::New(profile.into())),
                    SlashAction::Profile if !arg.is_empty() => return Ok(Outcome::New(arg)),
                    SlashAction::Profile => {
                        return notice(
                            "Use /profile <name> or choose New by a profile in the sidebar.".into(),
                        );
                    }
                    SlashAction::Help | SlashAction::Palette => {
                        return notice(
                            help(catalog)
                                .into_iter()
                                .map(|(name, description)| format!("{name}  {description}"))
                                .collect::<Vec<_>>()
                                .join("\n"),
                        );
                    }
                    SlashAction::History => {
                        return Ok(Outcome::Open {
                            id,
                            draft: None,
                            retry: false,
                        });
                    }
                    SlashAction::Stop => return Ok(Outcome::Stop),
                    SlashAction::Queue | SlashAction::Steer if arg.is_empty() => {
                        return notice(format!("Usage: {} <message>", route.name));
                    }
                    SlashAction::Steer if running => {
                        return client
                            .steer(gateway, id, profile_arg, arg)
                            .await
                            .map(Outcome::Notice)
                            .map_err(message);
                    }
                    SlashAction::Queue | SlashAction::Steer => {
                        return Ok(Outcome::Send {
                            display: arg.clone(),
                            text: arg,
                        });
                    }
                    SlashAction::Title if arg.is_empty() => {
                        return notice("Usage: /title <new title>".into());
                    }
                    SlashAction::Title => {
                        let result = client
                            .rename_session(gateway, id, profile_arg, arg.clone())
                            .await
                            .map_err(message)?;
                        return Ok(Outcome::Title(result.title.unwrap_or(arg)));
                    }
                    SlashAction::Reasoning if arg.is_empty() => {
                        return notice("Usage: /reasoning <level>".into());
                    }
                    SlashAction::Reasoning => {
                        let result = client
                            .set_reasoning(gateway, id, profile_arg, arg.clone())
                            .await
                            .map_err(message)?;
                        return notice(
                            result
                                .confirm_message
                                .unwrap_or_else(|| format!("Reasoning: {arg} ({})", result.status)),
                        );
                    }
                    SlashAction::Branch => {
                        let result = client
                            .branch_session(gateway, id, profile_arg, None, None)
                            .await
                            .map_err(message)?;
                        return Ok(Outcome::Open {
                            id: result.session_id,
                            draft: None,
                            retry: false,
                        });
                    }
                    SlashAction::Compress => {
                        let result = client
                            .compress_session(
                                gateway,
                                id,
                                profile_arg,
                                (!arg.is_empty()).then_some(arg),
                            )
                            .await
                            .map_err(message)?;
                        if !result.lines.is_empty() {
                            return notice(result.lines.join("\n"));
                        }
                        return Ok(Outcome::Open {
                            id: result.target_session_id.unwrap_or(result.session_id),
                            draft: None,
                            retry: false,
                        });
                    }
                    SlashAction::Undo | SlashAction::Retry => {
                        let retry = action == SlashAction::Retry;
                        let turns = if retry || arg.is_empty() {
                            Some(1)
                        } else {
                            arg.parse::<u32>().ok().filter(|&n| n > 0)
                        };
                        let Some(turns) = turns else {
                            return notice("Usage: /undo [N]".into());
                        };
                        let result = client
                            .undo_turns(gateway, id.clone(), profile_arg, turns)
                            .await
                            .map_err(message)?;
                        if result.rewound_count == 0 {
                            return notice("There is no turn to undo.".into());
                        }
                        return Ok(Outcome::Open {
                            id,
                            draft: result.target_text,
                            retry,
                        });
                    }
                    SlashAction::Btw | SlashAction::Background if arg.is_empty() => {
                        return notice(format!("Usage: {} <message>", route.name));
                    }
                    SlashAction::Btw | SlashAction::Background => {
                        let result = if action == SlashAction::Btw {
                            client.prompt_btw(gateway, id, profile_arg, arg).await
                        } else {
                            client
                                .prompt_background(gateway, id, profile_arg, arg)
                                .await
                        };
                        match result {
                            Ok(_) => {
                                return notice(
                                    "Side task started. Its answer will appear here.".into(),
                                );
                            }
                            Err(HermesError::Rpc { code: -32601, .. }) => {}
                            Err(error) => return Err(error.to_string()),
                        }
                    }
                    _ => {
                        return notice(format!(
                            "{} needs a desktop feature still being ported.",
                            route.name
                        ));
                    }
                }
            }
            SlashSurface::Exec { blocked: None } => {}
        }
        let (gateway, id, profile_arg) = context();
        let outcome = client
            .slash_exec(gateway, id, profile_arg, command.clone())
            .await
            .map_err(message)?;
        if outcome.confirm_required {
            return notice(
                outcome
                    .warning
                    .or(outcome.message)
                    .unwrap_or_else(|| "This command requires confirmation.".into()),
            );
        }
        match outcome.kind.as_deref() {
            Some("alias") => {
                let target = outcome
                    .target
                    .as_deref()
                    .unwrap_or_default()
                    .trim()
                    .trim_start_matches('/');
                if target.is_empty()
                    || !target
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
                {
                    return notice("The gateway returned an invalid command alias.".into());
                }
                command = format!("/{target} {}", route.arg).trim_end().to_owned();
            }
            Some("send" | "skill") => {
                let text = outcome.message.unwrap_or_default();
                if text.trim().is_empty() {
                    return notice("The command returned an empty prompt.".into());
                }
                return Ok(Outcome::Send {
                    display: outcome.display.unwrap_or_else(|| command.clone()),
                    text,
                });
            }
            Some("prefill") => return Ok(Outcome::Prefill(outcome.message.unwrap_or_default())),
            _ => {
                return notice(
                    [
                        outcome.warning,
                        outcome.notice,
                        outcome.output.or(outcome.message),
                    ]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join("\n"),
                );
            }
        }
    }
    Err("The command has too many aliases.".into())
}

fn message(error: impl std::fmt::Display) -> String {
    error.to_string()
}
