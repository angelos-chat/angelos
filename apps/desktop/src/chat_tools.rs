//! The open chat's further actions, as the Swift session menu has them: mark unread, branch,
//! compress, undo the last turn, export, and what fills its context window.

use hermes_core::{
    HermesClient,
    models::{ContextBreakdown, RewindOutcome, SessionExport, UsageBars},
};

#[derive(Clone, Debug)]
pub enum ChatWork {
    Unread(bool),
    Branch,
    Compress,
    Undo,
    /// Remove the message at this row and everything after it.
    Rewind(i64),
    /// A new chat that keeps everything through this row.
    BranchFrom(i64),
    Export(String),
    Context,
    /// Read (`None`) or set the chat's own "Show reasoning" (R14): the session's
    /// `show_reasoning`, never the global `display.show_reasoning`.
    ShowReasoning(Option<bool>),
}

pub enum ChatDone {
    Unread(bool),
    /// The new session to show.
    Branched(String),
    /// The messages the owner kept, when it said.
    Compressed(Option<u32>),
    Undone(RewindOutcome),
    Exported(SessionExport),
    Context(
        Box<Result<ContextBreakdown, String>>,
        Box<Result<UsageBars, String>>,
    ),
    /// The chat's "Show reasoning" as the owner now has it; `read`: it was only read.
    Reasoning { shown: bool, read: bool },
}

pub async fn perform(
    client: &HermesClient,
    gateway: &str,
    id: &str,
    profile: &str,
    work: ChatWork,
) -> Result<ChatDone, String> {
    let (g, id, p) = (gateway.to_owned(), id.to_owned(), Some(profile.to_owned()));
    let text = |error: hermes_core::HermesError| error.to_string();
    // A pin or unread mark is written over REST and moves the chat's revision on, which the
    // fenced edits below would then be refused for: read the revision again first.
    if matches!(
        work,
        ChatWork::Branch
            | ChatWork::BranchFrom(_)
            | ChatWork::Compress
            | ChatWork::Undo
            | ChatWork::Rewind(_)
    ) {
        client
            .resume_session(g.clone(), id.clone(), p.clone(), true)
            .await
            .map_err(text)?;
    }
    Ok(match work {
        ChatWork::Unread(unread) => {
            client
                .set_session_unread(g, id, p, unread)
                .await
                .map_err(text)?;
            ChatDone::Unread(unread)
        }
        ChatWork::Branch => {
            let outcome = client
                .branch_session(g, id, p, None, None)
                .await
                .map_err(text)?;
            ChatDone::Branched(outcome.session_id)
        }
        ChatWork::Compress => {
            let outcome = client
                .compress_session(g, id, p, None)
                .await
                .map_err(text)?;
            ChatDone::Compressed(outcome.message_count)
        }
        ChatWork::Undo => ChatDone::Undone(client.undo_turns(g, id, p, 1).await.map_err(text)?),
        ChatWork::Rewind(row) => {
            ChatDone::Undone(client.rewind_session(g, id, p, row).await.map_err(text)?)
        }
        ChatWork::BranchFrom(row) => ChatDone::Branched(
            client
                .branch_session(g, id, p, Some(row), None)
                .await
                .map_err(text)?
                .session_id,
        ),
        ChatWork::Export(title) => ChatDone::Exported(
            client
                .export_session(g, id, p, Some(title))
                .await
                .map_err(text)?,
        ),
        ChatWork::Context => ChatDone::Context(
            Box::new(
                client
                    .context_breakdown(g.clone(), id, p.clone())
                    .await
                    .map_err(text),
            ),
            Box::new(client.usage_bars(g, p).await.map_err(text)),
        ),
        ChatWork::ShowReasoning(None) => ChatDone::Reasoning {
            shown: client.session_show_reasoning(g, id, p).await.map_err(text)?,
            read: true,
        },
        ChatWork::ShowReasoning(Some(shown)) => ChatDone::Reasoning {
            shown: client
                .set_session_show_reasoning(g, id, p, shown)
                .await
                .map_err(text)?,
            read: false,
        },
    })
}
