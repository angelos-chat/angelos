//! What the composer asks of the gateway besides sending: the model, reasoning effort and fast
//! mode, steering a running turn, and the prompts queued behind it.

use std::sync::Arc;

use hermes_core::{HermesClient, models::ModelOptions};

#[derive(Clone, Debug)]
pub enum ComposeWork {
    Models,
    DraftModels,
    Model {
        model: String,
        provider: String,
    },
    Reasoning(String),
    Fast(bool),
    Steer(String),
    /// Take a prompt out of the queue; `edit` is its text, to put back in the composer.
    Unqueue {
        admission: String,
        edit: Option<String>,
    },
    SteerQueued(String),
    /// Paths on the gateway for the `@` word being typed.
    Paths(String),
}

pub enum ComposeDone {
    Models(Result<ModelOptions, String>),
    /// The owner's answer to a model change: applied, deferred, or asking first.
    Model {
        model: String,
        provider: String,
        status: String,
        message: Option<String>,
    },
    Reasoning(String),
    Fast(bool),
    Steered {
        text: String,
        status: String,
    },
    Unqueued {
        admission: String,
        edit: Option<String>,
    },
    SteeredQueued,
    Paths {
        word: String,
        items: Vec<hermes_core::models::CompletionItem>,
    },
    Failed {
        message: String,
        /// Words to give back to the composer.
        text: Option<String>,
    },
}

/// Setting changes are fenced by the chat's revision, which each one moves on: they go one at
/// a time, each reading the revision first (a pin or unread mark moves it too).
pub type Fence = Arc<tokio::sync::Mutex<()>>;

pub async fn perform(
    client: Arc<HermesClient>,
    fence: Fence,
    gateway: String,
    id: String,
    profile: String,
    work: ComposeWork,
) -> ComposeDone {
    let (g, p) = (gateway, Some(profile));
    let words = match &work {
        ComposeWork::Steer(text) => Some(text.clone()),
        _ => None,
    };
    let changes_settings = matches!(
        work,
        ComposeWork::Model { .. } | ComposeWork::Reasoning(_) | ComposeWork::Fast(_)
    );
    let result = async {
        let _turn = if changes_settings {
            let turn = fence.lock().await;
            client
                .resume_session(g.clone(), id.clone(), p.clone(), true)
                .await?;
            Some(turn)
        } else {
            None
        };
        Ok::<_, hermes_core::HermesError>(match work {
            ComposeWork::DraftModels => ComposeDone::Models(
                client.model_options(g, None, p).await.map_err(|error| error.to_string()),
            ),
            ComposeWork::Models => ComposeDone::Models(
                client
                    .model_options(g, Some(id), p)
                    .await
                    .map_err(|error| error.to_string()),
            ),
            ComposeWork::Model { model, provider } => {
                let outcome = client
                    .set_model(g, id, p, model.clone(), Some(provider.clone()), false)
                    .await?;
                ComposeDone::Model {
                    model,
                    provider,
                    status: outcome.status,
                    message: outcome.confirm_message,
                }
            }
            ComposeWork::Reasoning(effort) => {
                client.set_reasoning(g, id, p, effort.clone()).await?;
                ComposeDone::Reasoning(effort)
            }
            ComposeWork::Fast(enabled) => {
                client.set_fast(g, id, p, enabled).await?;
                ComposeDone::Fast(enabled)
            }
            ComposeWork::Steer(text) => {
                let status = client.steer(g, id, p, text.clone()).await?;
                ComposeDone::Steered { text, status }
            }
            ComposeWork::Unqueue { admission, edit } => {
                client.cancel_queued(g, id, p, admission.clone()).await?;
                ComposeDone::Unqueued { admission, edit }
            }
            ComposeWork::Paths(word) => {
                let found = client
                    .complete_path(g, Some(id), p, format!("@{word}"))
                    .await?;
                ComposeDone::Paths {
                    word,
                    items: found.items,
                }
            }
            ComposeWork::SteerQueued(admission) => {
                client.steer_queued(g, id, p, admission).await?;
                ComposeDone::SteeredQueued
            }
        })
    }
    .await;
    result.unwrap_or_else(|error| ComposeDone::Failed {
        message: error.to_string(),
        text: words,
    })
}
