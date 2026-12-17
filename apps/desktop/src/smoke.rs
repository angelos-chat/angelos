//! Development check for the same worker used by the macOS chat window.

use std::{path::PathBuf, time::Duration};

use hermes_core::SessionEvent;

use crate::gateway::{self, Request, Update};

pub fn run(directory: PathBuf) -> Result<(), String> {
    check(directory, Vec::new())
}

fn check(directory: PathBuf, files: Vec<PathBuf>) -> Result<(), String> {
    let (requests, mut updates) = gateway::start(directory);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(220), async {
            let mut session_id = None;
            let mut chunks = 0;
            let mut submitted = false;
            let mut finished = false;
            let mut checking_files = false;
            while let Some(update) = updates.recv().await {
                let update = match update {
                    Update::For(_, inner) => *inner,
                    update => update,
                };
                match update {
                    Update::Gateways(gateways) => {
                        let gateway = gateways.iter().find(|gateway| gateway.is_active)
                            .or(gateways.first()).ok_or("There is no saved gateway.")?;
                        println!("Connecting to saved gateway…");
                        requests.send(Request::Connect { id: gateway.id.clone(), force: false }).map_err(|_| "Gateway worker stopped.")?;
                    }
                    Update::Connected { .. } => println!("Gateway connected."),
                    Update::Sidebar { result, .. } => {
                        let groups = result?;
                        let count: usize = groups.iter().map(|group| group.sessions.len() + group.messaging.len()).sum();
                        println!("Loaded {count} session rows.");
                        requests.send(Request::New(None)).map_err(|_| "Gateway worker stopped.")?;
                    }
                    Update::Opened(_, snapshot) if checking_files => {
                        for file in &files {
                            let name = crate::attachments::name(file);
                            if !snapshot.messages.iter().any(|row| row.role == "user" && row.text.contains(&format!("@file:{name}"))) {
                                return Err(format!("The gateway transcript is missing {name}."));
                            }
                        }
                        println!("Confirmed the uploaded file reference in the gateway transcript.");
                        return Ok(());
                    }
                    Update::Opened(gateway, snapshot) => {
                        let id = snapshot.session_id.clone();
                        let profile = snapshot.profile.clone();
                        session_id = Some((gateway.clone(), id.clone(), profile.clone()));
                        println!("New test chat opened. Submitting one prompt.");
                        requests.send(Request::Send {
                            gateway,
                            id,
                            profile,
                            attempt: 1,
                            text: "Reply with the single word READY. Do not use tools or modify anything.".into(),
                            files: files.clone(),
                            messaging: false,
                        }).map_err(|_| "Gateway worker stopped.")?;
                    }
                    Update::Submitted { result, .. } => {
                        result.map_err(|error| error.to_string())?;
                        submitted = true;
                    }
                    Update::Event(_, id, event) if session_id.as_ref().is_some_and(|(_, session, _)| session == &id) => match event {
                        SessionEvent::MessageDelta { text } if !text.is_empty() => chunks += 1,
                        SessionEvent::MessageComplete { error: Some(error), .. } if !error.is_empty() => return Err(error),
                        SessionEvent::MessageComplete { .. } => finished = true,
                        SessionEvent::ApprovalRequested { .. } | SessionEvent::SudoRequested { .. }
                        | SessionEvent::SecretRequested { .. } | SessionEvent::ClarifyRequested { .. } => {
                            return Err("The test chat is waiting for input.".into());
                        }
                        _ => {}
                    }
                    Update::Failed(error) => return Err(error),
                    _ => {}
                }
                if submitted && finished && !checking_files {
                    if chunks == 0 {
                        return Err("The reply completed without streamed text.".into());
                    }
                    println!("Received {chunks} streamed text chunks and a completed reply.");
                    if files.is_empty() {
                        return Ok(());
                    }
                    let (gateway, id, profile) = session_id.clone().ok_or("The gateway did not return a session.")?;
                    requests.send(Request::Open { gateway, id, profile }).map_err(|_| "Gateway worker stopped.")?;
                    checking_files = true;
                }
            }
            Err("Gateway worker stopped.".into())
        }).await.map_err(|_| "Timed out waiting for the gateway reply.".to_owned())?
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the repository's fake gateway on loopback"]
    fn sends_and_reopens_a_file_attachment() {
        let directory =
            PathBuf::from(std::env::var_os("HERMES_D1_FIXTURE_DIR").expect("fixture registry"));
        let files = vec![directory.join("phase-check.txt")];
        check(directory, files).expect("fixture chat should retain the attachment");
    }
}

/// Drives the sidebar's chat edits and lists through the window's worker. Run the repository's
/// fake gateway first (`cargo run -p fake-gateway` in `tools/`), then:
/// `cargo test chat_edits -- --ignored`.
#[cfg(test)]
mod edit_checks {
    use std::time::Duration;

    use hermes_core::{GatewayConfig, MultiGatewayManager, models::ProfileSessions};
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

    use crate::gateway::{self, ProjectEdit, Projects, Request, SessionEdit, Update};

    async fn next<T>(
        updates: &mut UnboundedReceiver<Update>,
        mut pick: impl FnMut(Update) -> Option<T>,
    ) -> T {
        loop {
            let update = match updates.recv().await.expect("worker running") {
                Update::For(_, inner) => *inner,
                update => update,
            };
            match update {
                Update::Failed(error) => panic!("worker failed: {error}"),
                update => {
                    if let Some(found) = pick(update) {
                        return found;
                    }
                }
            }
        }
    }

    async fn sidebar(updates: &mut UnboundedReceiver<Update>) -> Vec<ProfileSessions> {
        next(updates, |update| match update {
            Update::Sidebar { result, .. } => Some(result.expect("sidebar")),
            _ => None,
        })
        .await
    }

    async fn edit(
        requests: &UnboundedSender<Request>,
        updates: &mut UnboundedReceiver<Update>,
        id: &str,
        profile: &str,
        change: SessionEdit,
    ) -> (Option<String>, Vec<ProfileSessions>) {
        requests
            .send(Request::Edit {
                id: id.into(),
                profile: profile.into(),
                edit: change.clone(),
            })
            .unwrap();
        let title = next(updates, |update| match update {
            Update::Edited { edit, result, .. } if edit == change => {
                Some(result.unwrap_or_else(|error| panic!("{change:?}: {error}")))
            }
            _ => None,
        })
        .await;
        (title, sidebar(updates).await)
    }

    fn row<'a>(
        groups: &'a [ProfileSessions],
        id: &str,
    ) -> Option<&'a hermes_core::models::SessionSummary> {
        groups
            .iter()
            .flat_map(|group| group.sessions.iter().chain(&group.messaging))
            .find(|row| row.session_id == id)
    }

    /// A registry with one gateway: the fake on loopback.
    fn fake_registry(directory: &std::path::Path, port: &str) {
        let manager = MultiGatewayManager::new(directory.to_string_lossy().into_owned()).unwrap();
        manager
            .add_gateway(GatewayConfig {
                id: "fake".into(),
                name: "Fake".into(),
                endpoint: format!("ws://127.0.0.1:{port}/api/ws"),
                auth_token: Some("check-token".into()),
                operator_name: "Check".into(),
                is_active: true,
                mode: "remote".into(),
                ssh_host: None,
                ssh_user: None,
                ssh_port: None,
                ssh_key_path: None,
                ssh_key_id: None,
                ssh_remote_port: None,
                credential_kind: "session_token".into(),
                runs_on_this_mac: false,
                has_auth_token: true,
                token_unreadable_reason: None,
                pinned_ca_pem: None,
                p2p_server_key: None,
                p2p_bootstrap: None,
                p2p_device_key_id: None,
                p2p_device_public_key: None,
                p2p_label: None,
                p2p_pending: false,
                p2p_invite_id: None,
                paused: false,
                auth_username: None,
            })
            .unwrap();
    }

    /// Writes the fake's registry to `HERMES_FIXTURE_OUT`, for `run-macos.sh --config-dir`.
    #[test]
    #[ignore = "writes a fixture directory"]
    fn write_fake_registry() {
        let directory = std::env::var("HERMES_FIXTURE_OUT").expect("HERMES_FIXTURE_OUT");
        let port = std::env::var("HERMES_FAKE_PORT").unwrap_or_else(|_| "47110".into());
        std::fs::create_dir_all(&directory).unwrap();
        fake_registry(std::path::Path::new(&directory), &port);
    }

    #[test]
    #[ignore = "requires the repository's fake gateway on loopback"]
    fn chat_edits() {
        let port = std::env::var("HERMES_FAKE_PORT").unwrap_or_else(|_| "47110".into());
        let directory = tempfile::tempdir().unwrap();
        fake_registry(directory.path(), &port);

        let (requests, mut updates) = gateway::start(directory.path().to_path_buf());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(60), async {
                next(&mut updates, |update| match update {
                    Update::Gateways(_) => Some(()),
                    _ => None,
                })
                .await;
                requests
                    .send(Request::Connect {
                        id: "fake".into(),
                        force: false,
                    })
                    .unwrap();
                sidebar(&mut updates).await;

                requests.send(Request::New(None)).unwrap();
                let (id, profile) = next(&mut updates, |update| match update {
                    Update::Opened(_, snapshot) => Some((snapshot.session_id, snapshot.profile)),
                    _ => None,
                })
                .await;
                // A fresh chat reaches the gateway's lists once it has a message.
                requests
                    .send(Request::Send {
                        gateway: "fake".into(),
                        id: id.clone(),
                        profile: profile.clone(),
                        attempt: 1,
                        text: "hello".into(),
                        files: Vec::new(),
                        messaging: false,
                    })
                    .unwrap();
                next(&mut updates, |update| match update {
                    Update::Submitted { result, .. } => {
                        result.expect("submitted");
                        Some(())
                    }
                    _ => None,
                })
                .await;

                // Wait for the reply, so the gateway's REST lists count the chat.
                next(&mut updates, |update| match update {
                    Update::Event(_, _, hermes_core::SessionEvent::MessageComplete { .. }) => {
                        Some(())
                    }
                    _ => None,
                })
                .await;

                let (title, groups) = edit(
                    &requests,
                    &mut updates,
                    &id,
                    &profile,
                    SessionEdit::Rename("Renamed by check".into()),
                )
                .await;
                println!("rename answered {title:?}");
                assert_eq!(
                    row(&groups, &id).and_then(|row| row.title.as_deref()),
                    Some("Renamed by check")
                );

                // The window holds the pin itself: a sidebar read can lag the write.
                let (_, groups) = edit(
                    &requests,
                    &mut updates,
                    &id,
                    &profile,
                    SessionEdit::Pin(true),
                )
                .await;
                println!(
                    "pin accepted; the next sidebar read shows pinned={:?}",
                    row(&groups, &id).map(|row| row.pinned)
                );

                let (_, groups) = edit(
                    &requests,
                    &mut updates,
                    &id,
                    &profile,
                    SessionEdit::Archive(true),
                )
                .await;
                assert!(row(&groups, &id).is_none(), "archived chat left the list");
                requests
                    .send(Request::Archived(vec![profile.clone()]))
                    .unwrap();
                let archived = next(&mut updates, |update| match update {
                    Update::Archived(_, result) => Some(result.expect("archived list")),
                    _ => None,
                })
                .await;
                assert!(
                    archived.iter().any(|row| row.session_id == id),
                    "in archived list"
                );

                let (_, groups) = edit(
                    &requests,
                    &mut updates,
                    &id,
                    &profile,
                    SessionEdit::Archive(false),
                )
                .await;
                assert!(row(&groups, &id).is_some(), "restored");

                requests
                    .send(Request::Projects(vec![profile.clone()]))
                    .unwrap();
                let trees = next(&mut updates, |update| match update {
                    Update::Projects(_, trees) => Some(trees),
                    _ => None,
                })
                .await;
                assert!(trees.iter().all(|(_, tree)| tree.is_ok()), "{trees:?}");

                let (_, groups) =
                    edit(&requests, &mut updates, &id, &profile, SessionEdit::Delete).await;
                assert!(row(&groups, &id).is_none(), "deleted");
            })
            .await
            .expect("check timed out");
        });
    }

    async fn project_edit(
        requests: &UnboundedSender<Request>,
        updates: &mut UnboundedReceiver<Update>,
        profile: &str,
        edit: ProjectEdit,
    ) -> Projects {
        requests
            .send(Request::EditProject {
                profile: profile.into(),
                edit: edit.clone(),
            })
            .unwrap();
        let notice = next(updates, |update| match update {
            Update::ProjectEdited(result) => {
                Some(result.unwrap_or_else(|error| panic!("{edit:?}: {error}")))
            }
            _ => None,
        })
        .await;
        println!("{notice}");
        next(updates, |update| match update {
            Update::Projects(_, mut trees) => Some(trees.remove(0).1.expect("projects")),
            _ => None,
        })
        .await
    }

    #[test]
    #[ignore = "requires the repository's fake gateway on loopback"]
    fn project_edits() {
        let port = std::env::var("HERMES_FAKE_PORT").unwrap_or_else(|_| "47110".into());
        let directory = tempfile::tempdir().unwrap();
        fake_registry(directory.path(), &port);
        let (requests, mut updates) = gateway::start(directory.path().to_path_buf());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(60), async {
                next(&mut updates, |update| match update {
                    Update::Gateways(_) => Some(()),
                    _ => None,
                })
                .await;
                requests
                    .send(Request::Connect {
                        id: "fake".into(),
                        force: false,
                    })
                    .unwrap();
                let profile = sidebar(&mut updates).await[0].profile.name.clone();
                let updates = &mut updates;

                let projects = project_edit(
                    &requests,
                    updates,
                    &profile,
                    ProjectEdit::Create {
                        name: "Check".into(),
                        folder: Some("/srv/check".into()),
                        make_active: true,
                    },
                )
                .await;
                let node = projects
                    .tree
                    .projects
                    .iter()
                    .find(|node| node.label == "Check")
                    .expect("created project in the tree")
                    .clone();
                assert_eq!(projects.tree.active_id.as_ref(), Some(&node.id), "active");
                let id = node.id.clone();

                let projects = project_edit(
                    &requests,
                    updates,
                    &profile,
                    ProjectEdit::Rename {
                        id: id.clone(),
                        name: "Checked".into(),
                    },
                )
                .await;
                assert!(projects.tree.projects.iter().any(|n| n.label == "Checked"));

                let projects = project_edit(
                    &requests,
                    updates,
                    &profile,
                    ProjectEdit::AddFolder {
                        id: id.clone(),
                        path: "/srv/other".into(),
                    },
                )
                .await;
                let info = projects.stored.iter().find(|p| p.id == id).unwrap();
                assert!(info.folders.iter().any(|f| f == "/srv/other"), "{info:?}");

                let projects = project_edit(
                    &requests,
                    updates,
                    &profile,
                    ProjectEdit::MakePrimary {
                        id: id.clone(),
                        path: "/srv/other".into(),
                    },
                )
                .await;
                let info = projects.stored.iter().find(|p| p.id == id).unwrap();
                assert_eq!(info.primary_path.as_deref(), Some("/srv/other"));

                let projects = project_edit(
                    &requests,
                    updates,
                    &profile,
                    ProjectEdit::RemoveFolder {
                        id: id.clone(),
                        path: "/srv/check".into(),
                    },
                )
                .await;
                let info = projects.stored.iter().find(|p| p.id == id).unwrap();
                assert!(!info.folders.iter().any(|f| f == "/srv/check"), "{info:?}");

                // A chat moved into the project's folder lands in the project. (The fake ignores
                // the folder a new chat is created in, so `NewIn` is not checked here.)
                requests.send(Request::New(None)).unwrap();
                let (chat, chat_profile) = next(updates, |update| match update {
                    Update::Opened(_, snapshot) => Some((snapshot.session_id, snapshot.profile)),
                    _ => None,
                })
                .await;
                edit(
                    &requests,
                    updates,
                    &chat,
                    &chat_profile,
                    SessionEdit::Move("/srv/other".into()),
                )
                .await;
                requests
                    .send(Request::Projects(vec![profile.clone()]))
                    .unwrap();
                let projects = next(updates, |update| match update {
                    Update::Projects(_, mut trees) => Some(trees.remove(0).1.unwrap()),
                    _ => None,
                })
                .await;
                let node = projects.tree.projects.iter().find(|n| n.id == id).unwrap();
                assert!(node.session_ids.contains(&chat), "{node:?}");

                let projects =
                    project_edit(&requests, updates, &profile, ProjectEdit::SetActive(None)).await;
                assert_eq!(projects.tree.active_id, None);

                let projects = project_edit(
                    &requests,
                    updates,
                    &profile,
                    ProjectEdit::Archive {
                        id: id.clone(),
                        archived: true,
                    },
                )
                .await;
                assert!(
                    !projects.tree.projects.iter().any(|n| n.id == id),
                    "left the tree"
                );
                assert!(projects.stored.iter().any(|p| p.id == id && p.archived));

                let projects = project_edit(
                    &requests,
                    updates,
                    &profile,
                    ProjectEdit::Archive {
                        id: id.clone(),
                        archived: false,
                    },
                )
                .await;
                assert!(
                    projects.tree.projects.iter().any(|n| n.id == id),
                    "restored"
                );

                let projects = project_edit(
                    &requests,
                    updates,
                    &profile,
                    ProjectEdit::Delete { id: id.clone() },
                )
                .await;
                assert!(!projects.stored.iter().any(|p| p.id == id), "deleted");
            })
            .await
            .expect("check timed out");
        });
    }

    async fn bot_work(
        requests: &UnboundedSender<Request>,
        updates: &mut UnboundedReceiver<Update>,
        work: crate::bots::BotWork,
    ) -> hermes_core::BotRoster {
        requests.send(Request::Bot(work.clone())).unwrap();
        let notice = next(updates, |update| match update {
            Update::BotDone(result) => {
                let (notice, confirm) = result.unwrap_or_else(|error| panic!("{work:?}: {error}"));
                assert!(confirm.is_none(), "unexpected model question: {confirm:?}");
                Some(notice)
            }
            _ => None,
        })
        .await;
        println!("{work:?} -> {notice}");
        next(updates, |update| match update {
            Update::Bots(_, result) => Some(result.expect("roster")),
            _ => None,
        })
        .await
    }

    #[test]
    #[ignore = "requires the repository's fake gateway on loopback"]
    fn bot_edits() {
        use crate::bots::BotWork;
        let port = std::env::var("HERMES_FAKE_PORT").unwrap_or_else(|_| "47110".into());
        let directory = tempfile::tempdir().unwrap();
        fake_registry(directory.path(), &port);
        let (requests, mut updates) = gateway::start(directory.path().to_path_buf());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(60), async {
                next(&mut updates, |update| match update {
                    Update::Gateways(_) => Some(()),
                    _ => None,
                })
                .await;
                requests.send(Request::Connect { id: "fake".into(), force: false }).unwrap();
                sidebar(&mut updates).await;
                let updates = &mut updates;
                requests.send(Request::Bots).unwrap();
                let roster = next(updates, |update| match update {
                    Update::Bots(_, result) => Some(result.expect("roster")),
                    _ => None,
                })
                .await;
                println!(
                    "roster: {:?}",
                    roster.profiles.iter().map(|p| &p.name).collect::<Vec<_>>()
                );

                let roster = bot_work(
                    &requests,
                    updates,
                    BotWork::Create {
                        name: "Checker".into(),
                        description: "Checks things".into(),
                        soul: String::new(),
                        model: None,
                        picks: None,
                        look: crate::bots::Look {
                            color: Some("#9b7bff".into()),
                            shape: Some("capsule".into()),
                        },
                    },
                )
                .await;
                let bot = roster
                    .profiles
                    .iter()
                    .find(|p| p.name == "checker")
                    .expect("new bot");
                let meta = bot.bot_meta.clone().expect("look saved");
                assert!(meta.created.is_some(), "{bot:?}");
                assert_eq!(
                    (meta.color.as_deref(), meta.shape.as_deref()),
                    (Some("#9b7bff"), Some("pill"))
                );
                let chat = next(updates, |update| match update {
                    Update::Opened(_, snapshot) => Some(snapshot),
                    _ => None,
                })
                .await;
                assert_eq!(chat.profile, "checker");
                println!("bot chat {} titled {:?}", chat.session_id, chat.info.title);

                let roster = bot_work(
                    &requests,
                    updates,
                    BotWork::Flag {
                        name: "checker".into(),
                        patch: hermes_core::BotMetaPatch {
                            pinned: Some(true),
                            ..Default::default()
                        },
                    },
                )
                .await;
                let bot = roster
                    .profiles
                    .iter()
                    .find(|p| p.name == "checker")
                    .unwrap();
                assert!(bot.bot_meta.as_ref().is_some_and(|m| m.pinned), "pinned");

                bot_work(
                    &requests,
                    updates,
                    BotWork::Save {
                        name: "checker".into(),
                        description: Some("Checks everything".into()),
                        soul: None,
                        model: Some(("acme".into(), "big".into())),
                        confirm: false,
                        picks: None,
                        look: None,
                    },
                )
                .await;
                requests
                    .send(Request::BotDetails("checker".into()))
                    .unwrap();
                let details = next(updates, |update| match update {
                    Update::BotDetails(_, _, result) => Some(result.expect("details")),
                    _ => None,
                })
                .await;
                assert_eq!(details.description, "Checks everything");
                println!("model now {} ({})", details.model, details.model_provider);
                let picks = hermes_core::bot_capability_picks_from_details(details);
                println!(
                    "picks: {} skills, {} toolsets, {} MCP",
                    picks.skills.len(),
                    picks.toolsets.len(),
                    picks.mcp.len()
                );

                // Turning a skill off saves only the skills section.
                let skill = picks.skills.first().expect("a skill").clone();
                let picks = hermes_core::bot_capability_picks_set(
                    picks,
                    hermes_core::BotCapabilityKind::Skills,
                    skill.name.clone(),
                    !skill.enabled,
                );
                bot_work(
                    &requests,
                    updates,
                    BotWork::Save {
                        name: "checker".into(),
                        description: None,
                        soul: None,
                        model: None,
                        confirm: false,
                        picks: Some(picks),
                        look: None,
                    },
                )
                .await;
                requests.send(Request::BotDetails("checker".into())).unwrap();
                let details = next(updates, |update| match update {
                    Update::BotDetails(_, _, result) => Some(result.expect("details")),
                    _ => None,
                })
                .await;
                let after = details
                    .skills
                    .iter()
                    .find(|s| s.name == skill.name)
                    .unwrap();
                assert_eq!(after.enabled, !skill.enabled, "skill toggled");

                requests.send(Request::BotModels(Some("checker".into()))).unwrap();
                let models = next(updates, |update| match update {
                    Update::BotModels(_, result) => Some(result.expect("models")),
                    _ => None,
                })
                .await;
                assert!(!models.providers.is_empty(), "{models:?}");

                requests.send(Request::Routines("checker".into())).unwrap();
                let routines = next(updates, |update| match update {
                    Update::Routines(_, _, result) => Some(result.expect("routines")),
                    _ => None,
                })
                .await;
                assert!(routines.jobs.is_empty());
                requests
                    .send(Request::RoutineAction {
                        name: "checker".into(),
                        job: "missing".into(),
                        action: hermes_core::RoutineAction::Pause,
                    })
                    .unwrap();
                let refused = next(updates, |update| match update {
                    Update::RoutineDone(result) => Some(result),
                    _ => None,
                })
                .await;
                assert!(refused.is_err(), "a missing routine is refused");

                // Opening it again resumes the same chat.
                let canonical = roster
                    .profiles
                    .iter()
                    .find(|p| p.name == "checker")
                    .and_then(|p| p.canonical_session.as_ref())
                    .map(|s| s.id.clone());
                requests
                    .send(Request::OpenBot {
                        name: "checker".into(),
                        canonical,
                    })
                    .unwrap();
                let again = next(updates, |update| match update {
                    Update::Opened(_, snapshot) => Some(snapshot.session_id),
                    _ => None,
                })
                .await;
                assert_eq!(again, chat.session_id, "same bot chat");

                let roster = bot_work(
                    &requests,
                    updates,
                    BotWork::Duplicate {
                        name: "checker".into(),
                    },
                )
                .await;
                let copy = roster
                    .profiles
                    .iter()
                    .find(|p| p.name.starts_with("checker-"))
                    .expect("duplicate")
                    .name
                    .clone();

                for name in [copy, "checker".to_owned()] {
                    let roster =
                        bot_work(&requests, updates, BotWork::Delete { name: name.clone() }).await;
                    assert!(
                        !roster.profiles.iter().any(|p| p.name == name),
                        "deleted {name}"
                    );
                }
            })
            .await
            .expect("check timed out");
        });
    }

    async fn group_next<T>(
        updates: &mut UnboundedReceiver<Update>,
        mut pick: impl FnMut(crate::groups::GroupUpdate) -> Option<T>,
    ) -> T {
        next(updates, |update| match update {
            Update::Group(_, update) => pick(*update),
            _ => None,
        })
        .await
    }

    #[test]
    #[ignore = "requires the repository's fake gateway on loopback"]
    fn group_edits() {
        use crate::groups::{GroupUpdate, GroupWork};
        let port = std::env::var("HERMES_FAKE_PORT").unwrap_or_else(|_| "47110".into());
        let directory = tempfile::tempdir().unwrap();
        fake_registry(directory.path(), &port);
        let (requests, mut updates) = gateway::start(directory.path().to_path_buf());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(60), async {
                next(&mut updates, |update| match update {
                    Update::Gateways(_) => Some(()),
                    _ => None,
                })
                .await;
                requests
                    .send(Request::Connect {
                        id: "fake".into(),
                        force: false,
                    })
                    .unwrap();
                sidebar(&mut updates).await;
                let updates = &mut updates;
                let group = |work: GroupWork| {
                    requests
                        .send(Request::Group {
                            gateway: "fake".into(),
                            work,
                        })
                        .unwrap()
                };

                group(GroupWork::List);
                let (caps, rooms) = group_next(updates, |update| match update {
                    GroupUpdate::Listed(result) => Some(result.expect("list")),
                    _ => None,
                })
                .await;
                println!("groups mode {:?}, {} rooms", caps.mode, rooms.len());

                let pick = |profile: &str| hermes_core::GroupMemberPick {
                    gateway_id: "fake".into(),
                    profile: profile.into(),
                    handle: profile.into(),
                    display_name: Some(profile.into()),
                    connection_label: Some("Fake".into()),
                };
                group(GroupWork::Create {
                    name: "Check room".into(),
                    picks: vec![pick("default"), pick("work")],
                });
                let outcome = group_next(updates, |update| match update {
                    GroupUpdate::Created(result) => Some(result.expect("create")),
                    _ => None,
                })
                .await;
                let room = outcome.room.room_id.clone();
                assert_eq!(outcome.room.members.len(), 2);

                group(GroupWork::Open {
                    room: room.clone(),
                    open_gen: 0,
                    read_seq: 0,
                });
                let read = group_next(updates, |update| match update {
                    GroupUpdate::Opened { read, pending, .. } => {
                        assert!(pending.is_none());
                        Some(read.expect("read"))
                    }
                    _ => None,
                })
                .await;
                assert!(read.state.driver.is_some(), "driver runs");

                group(GroupWork::Send {
                    send_id: 1,
                    room: room.clone(),
                    draft: hermes_core::GroupDraft {
                        text: "@work hello from the check".into(),
                        thread_id: None,
                        attachments: Vec::new(),
                    },
                    retry_event_id: None,
                });
                let sent = group_next(updates, |update| match update {
                    GroupUpdate::Sent { delivery, .. } => match delivery {
                        crate::group_drafts::GroupSendDelivery::Outcome(outcome) => Some(outcome),
                        other => panic!("unexpected send delivery: {other:?}"),
                    },
                    _ => None,
                })
                .await;
                assert!(
                    matches!(sent, hermes_core::GroupSendOutcome::Sent { .. }),
                    "{sent:?}"
                );

                group(GroupWork::Read {
                    room: room.clone(),
                    fresh: true,
                    read_seq: 0,
                });
                let read = group_next(updates, |update| match update {
                    GroupUpdate::Read { result, .. } => Some(result.expect("read")),
                    _ => None,
                })
                .await;
                assert!(
                    read.events
                        .iter()
                        .any(|e| e.text.contains("hello from the check") && e.own),
                    "the message is in the log"
                );

                group(GroupWork::Rename {
                    room: room.clone(),
                    name: "Checked room".into(),
                });
                let wrote = group_next(updates, |update| match update {
                    GroupUpdate::Wrote { result, .. } => Some(result),
                    _ => None,
                })
                .await;
                wrote.expect("rename");

                group(GroupWork::Context {
                    room: room.clone(),
                    purpose: "Check things".into(),
                    notes: "Be brief.".into(),
                    routing: Some("everyone".into()),
                    lead: None,
                });
                let wrote = group_next(updates, |update| match update {
                    GroupUpdate::ContextSaved { result, .. } => Some(result),
                    _ => None,
                })
                .await;
                wrote.expect("context");

                group(GroupWork::Read {
                    room: room.clone(),
                    fresh: true,
                    read_seq: 0,
                });
                let read = group_next(updates, |update| match update {
                    GroupUpdate::Read { result, .. } => Some(result.expect("read")),
                    _ => None,
                })
                .await;
                assert_eq!(read.state.room.name, "Checked room");
                assert_eq!(
                    read.state.context.as_ref().map(|c| c.purpose.as_str()),
                    Some("Check things")
                );

                group(GroupWork::Stop {
                    room: room.clone(),
                    fresh: false,
                    working: false,
                });
                let stopped = group_next(updates, |update| match update {
                    GroupUpdate::Stopped { result, .. } => Some(result),
                    _ => None,
                })
                .await;
                println!("stop cancelled {:?}", stopped.expect("stop"));

                group(GroupWork::Disband(room.clone()));
                let disbanded = group_next(updates, |update| match update {
                    GroupUpdate::Disbanded { result, .. } => Some(result),
                    _ => None,
                })
                .await;
                disbanded.expect("disband");
                group(GroupWork::List);
                let (_, rooms) = group_next(updates, |update| match update {
                    GroupUpdate::Listed(result) => Some(result.expect("list")),
                    _ => None,
                })
                .await;
                assert!(
                    rooms
                        .iter()
                        .all(|r| r.room_id != room || r.disbanded_at.is_some()),
                    "disbanded"
                );
            })
            .await
            .expect("check timed out");
        });
    }

    #[test]
    #[ignore = "requires the repository's fake gateway on loopback"]
    fn chat_tool_edits() {
        use crate::chat_tools::{ChatDone, ChatWork};
        let port = std::env::var("HERMES_FAKE_PORT").unwrap_or_else(|_| "47110".into());
        let directory = tempfile::tempdir().unwrap();
        fake_registry(directory.path(), &port);
        let (requests, mut updates) = gateway::start(directory.path().to_path_buf());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(60), async {
                next(&mut updates, |update| match update {
                    Update::Gateways(_) => Some(()),
                    _ => None,
                })
                .await;
                requests
                    .send(Request::Connect {
                        id: "fake".into(),
                        force: false,
                    })
                    .unwrap();
                sidebar(&mut updates).await;
                let updates = &mut updates;
                requests.send(Request::New(None)).unwrap();
                let (id, profile) = next(updates, |update| match update {
                    Update::Opened(_, snapshot) => Some((snapshot.session_id, snapshot.profile)),
                    _ => None,
                })
                .await;
                for text in ["first", "second"] {
                    requests
                        .send(Request::Send {
                            gateway: "fake".into(),
                            id: id.clone(),
                            profile: profile.clone(),
                            attempt: 1,
                            text: text.into(),
                            files: Vec::new(),
                            messaging: false,
                        })
                        .unwrap();
                    next(updates, |update| match update {
                        Update::Event(_, _, hermes_core::SessionEvent::MessageComplete { .. }) => {
                            Some(())
                        }
                        _ => None,
                    })
                    .await;
                }
                let mut run = async |work: ChatWork| {
                    requests
                        .send(Request::Chat {
                            id: id.clone(),
                            profile: profile.clone(),
                            work: work.clone(),
                        })
                        .unwrap();
                    let done = next(updates, |update| match update {
                        Update::Chat(_, _, result) => Some(*result),
                        _ => None,
                    })
                    .await;
                    match done {
                        Ok(done) => done,
                        Err(error) => panic!("{work:?}: {error}"),
                    }
                };
                assert!(matches!(
                    run(ChatWork::Unread(true)).await,
                    ChatDone::Unread(true)
                ));
                let ChatDone::Context(context, usage) = run(ChatWork::Context).await else {
                    panic!("context");
                };
                let context = (*context).expect("breakdown");
                println!(
                    "context {} of {}, {} categories; usage available {}",
                    context.context_used,
                    context.context_max,
                    context.categories.len(),
                    (*usage).expect("usage").available
                );
                let ChatDone::Exported(export) = run(ChatWork::Export("Check".into())).await else {
                    panic!("export");
                };
                assert!(export.json.contains("second"), "{}", export.filename);
                println!("exported as {}", export.filename);
                let ChatDone::Branched(branch) = run(ChatWork::Branch).await else {
                    panic!("branch");
                };
                assert_ne!(branch, id);
                println!("branched to {branch}");
                let ChatDone::Undone(outcome) = run(ChatWork::Undo).await else {
                    panic!("undo");
                };
                assert_eq!(outcome.rewound_count, 1, "{outcome:?}");
                assert_eq!(outcome.target_text.as_deref(), Some("second"));
                let ChatDone::Compressed(kept) = run(ChatWork::Compress).await else {
                    panic!("compress");
                };
                println!("compressed, kept {kept:?}");

                // Rewind to, and branch from, a stored message.
                requests
                    .send(Request::Send {
                        gateway: "fake".into(),
                        id: id.clone(),
                        profile: profile.clone(),
                        attempt: 1,
                        text: "third".into(),
                        files: Vec::new(),
                        messaging: false,
                    })
                    .unwrap();
                next(updates, |update| match update {
                    Update::Event(_, _, hermes_core::SessionEvent::MessageComplete { .. }) => {
                        Some(())
                    }
                    _ => None,
                })
                .await;
                requests
                    .send(Request::Open {
                        gateway: "fake".into(),
                        id: id.clone(),
                        profile: profile.clone(),
                    })
                    .unwrap();
                let row = next(updates, |update| match update {
                    Update::Opened(_, snapshot) => Some(
                        snapshot
                            .messages
                            .iter()
                            .find(|m| m.role == "user" && m.text == "third")
                            .and_then(|m| m.row_id)
                            .expect("a stored row"),
                    ),
                    _ => None,
                })
                .await;
                for (work, branches) in [
                    (ChatWork::BranchFrom(row), true),
                    (ChatWork::Rewind(row), false),
                ] {
                    // A branch moves the worker to the new chat: come back first.
                    requests
                        .send(Request::Chat {
                            id: id.clone(),
                            profile: profile.clone(),
                            work: work.clone(),
                        })
                        .unwrap();
                    let done = next(updates, |update| match update {
                        Update::Chat(_, _, result) => Some(*result),
                        _ => None,
                    })
                    .await;
                    match done {
                        Ok(ChatDone::Branched(new)) if branches => assert_ne!(new, id),
                        Ok(ChatDone::Undone(outcome)) if !branches => {
                            assert_eq!(outcome.target_text.as_deref(), Some("third"));
                        }
                        Ok(_) => panic!("{work:?}: another answer"),
                        Err(error) => panic!("{work:?}: {error}"),
                    }
                }
            })
            .await
            .expect("check timed out");
        });
    }

    /// A first connect that cannot reach the gateway keeps trying, reads "Reconnecting", and
    /// loads the chat list once the gateway is up. Nothing may listen on the port yet: the check
    /// starts the fake itself, so build it first (`cargo build -p fake-gateway` in `tools/`), then
    /// `cargo test first_connect_keeps_trying -- --ignored`.
    #[test]
    #[ignore = "starts the repository's fake gateway on loopback"]
    fn first_connect_keeps_trying() {
        use hermes_core::ConnectionStatus;

        struct Kill(std::process::Child);
        impl Drop for Kill {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        let port = std::env::var("HERMES_FAKE_PORT").unwrap_or_else(|_| "47110".into());
        let fake_bin = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/debug/fake-gateway");
        let directory = tempfile::tempdir().unwrap();
        fake_registry(directory.path(), &port);
        let (requests, mut updates) = gateway::start(directory.path().to_path_buf());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(60), async {
                let mut fake = None;
                loop {
                    let update = match updates.recv().await.expect("worker running") {
                        Update::For(_, inner) => *inner,
                        update => update,
                    };
                    match update {
                        Update::Gateways(_) if fake.is_none() => requests
                            .send(Request::Connect {
                                id: "fake".into(),
                                force: false,
                            })
                            .unwrap(),
                        Update::Failed(error) if !error.is_empty() => {
                            panic!("the first connect stopped at: {error}")
                        }
                        Update::Connection(id, ConnectionStatus::Failed { message })
                            if id == "fake" =>
                        {
                            panic!("the connection gave up: {message}")
                        }
                        Update::Connection(id, ConnectionStatus::Reconnecting { .. })
                            if id == "fake" && fake.is_none() =>
                        {
                            let child = std::process::Command::new(&fake_bin)
                                .args(["--port", &port])
                                .spawn()
                                .unwrap_or_else(|e| panic!("{}: {e}", fake_bin.display()));
                            fake = Some(Kill(child));
                        }
                        Update::Sidebar {
                            gateway, result, ..
                        } if gateway == "fake" => {
                            assert!(fake.is_some(), "connected before the gateway was up");
                            result.expect("sidebar after the retry");
                            return;
                        }
                        _ => {}
                    }
                }
            })
            .await
            .expect("check timed out");
        });
    }
}
