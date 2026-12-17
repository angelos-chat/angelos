//! Group chats the gateway runs: a room seats two to six bots who take turns there, and this
//! client reads the room's log and state. The core keeps what makes sends safe (one unconfirmed
//! send per room, retried with the same id so a message is never posted twice; one Stop id
//! across uncertain replies; the log cursor), as in the Swift app. Every call uses the gateway's
//! own home profile (`None`), as the Swift app does.

use std::{path::PathBuf, sync::Arc};

use base64::Engine as _;
use hermes_core::{
    GroupAttachment, GroupCapabilities, GroupCreateOutcome, GroupDraft, GroupMemberPick,
    GroupPendingAction, GroupPendingSend, GroupRoom, GroupRoomRead, GroupsMode, HermesClient,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::{
    gateway::Update,
    group_drafts::{
        GroupRoomKey, GroupSendDelivery, RoomJournalAccess, drop_send_matching,
        send_with_journal_check,
    },
};

#[derive(Clone, Debug)]
pub enum GroupWork {
    List,
    /// Open a room: read from the start, then snapshot core's pending send tagged with `open_gen`
    /// and `read_seq`.
    Open {
        room: String,
        open_gen: u64,
        read_seq: u64,
    },
    Read {
        room: String,
        fresh: bool,
        read_seq: u64,
    },
    Send {
        send_id: u64,
        room: String,
        draft: GroupDraft,
        /// When retrying an unconfirmed send from core's journal, its exact `event_id`.
        retry_event_id: Option<String>,
    },
    /// Remove a handed-back send from core's journal (`group_drop_send`) only when core's
    /// current handed-back entry still matches `event_id`.
    DropSend {
        room: String,
        event_id: String,
    },
    Stop {
        room: String,
        fresh: bool,
        working: bool,
    },
    Act {
        room: String,
        action: GroupPendingAction,
        choice: Option<String>,
        member_name: String,
    },
    Continue {
        room: String,
        discussion: String,
    },
    Rename {
        room: String,
        name: String,
    },
    Context {
        room: String,
        purpose: String,
        notes: String,
        routing: Option<String>,
        lead: Option<String>,
    },
    Rejoin {
        room: String,
        member: String,
    },
    Disband(String),
    Upload {
        room: String,
        path: PathBuf,
    },
    Download {
        room: String,
        event: String,
        attachment: GroupAttachment,
        destination: PathBuf,
    },
    Create {
        name: String,
        picks: Vec<GroupMemberPick>,
    },
}

pub enum GroupUpdate {
    Listed(Result<(GroupCapabilities, Vec<GroupRoom>), String>),
    Opened {
        room: String,
        open_gen: u64,
        read_seq: u64,
        pending: Option<GroupPendingSend>,
        read: Result<GroupRoomRead, String>,
    },
    Read {
        room: String,
        read_seq: u64,
        result: Result<GroupRoomRead, String>,
    },
    Sent {
        send_id: u64,
        room: String,
        delivery: GroupSendDelivery,
    },
    Dropped {
        room: String,
        result: Result<bool, String>,
    },
    Stopped {
        room: String,
        result: Result<u32, String>,
    },
    /// An action, Continue, rename, or rejoin finished.
    Wrote {
        room: String,
        result: Result<(), String>,
    },
    /// Room context (purpose/notes/routing/lead) save finished.
    ContextSaved {
        room: String,
        result: Result<(), String>,
    },
    Disbanded {
        room: String,
        result: Result<(), String>,
    },
    Uploaded {
        room: String,
        result: Result<GroupAttachment, String>,
    },
    Saved(Result<String, String>),
    Created(Result<GroupCreateOutcome, String>),
    /// `groups.changed`: the rooms it names, or `None` for all of them.
    Changed(Option<Vec<String>>),
}

/// `groups.changed`'s payload: the rooms that moved (`room_ids`), or `None` for every room.
pub fn changed_rooms(payload: &str) -> Option<Vec<String>> {
    let value: serde_json::Value = serde_json::from_str(payload).ok()?;
    value.get("room_ids")?.as_array().map(|ids| {
        ids.iter()
            .filter_map(|id| id.as_str().map(str::to_owned))
            .collect()
    })
}

fn text(error: hermes_core::HermesError) -> String {
    error.to_string()
}

pub async fn perform(
    client: Arc<HermesClient>,
    gateway: String,
    work: GroupWork,
    journal_access: Option<RoomJournalAccess>,
    updates: UnboundedSender<Update>,
) {
    let g = gateway.clone();
    let update = match work {
        GroupWork::List => {
            let result = async {
                let caps = client
                    .group_capabilities(g.clone(), None)
                    .await
                    .map_err(text)?;
                if caps.mode == GroupsMode::Unsupported {
                    return Ok((caps, Vec::new()));
                }
                let rooms = client.group_rooms(g, None).await.map_err(text)?;
                Ok((caps, rooms))
            }
            .await;
            GroupUpdate::Listed(result)
        }
        GroupWork::Open {
            room,
            open_gen,
            read_seq,
        } => {
            // Serialize per-room `group_read` calls via `journal_access` (the room read lock) so
            // core's cursor advances strictly in request order, then release the lock and deliver
            // `Opened` immediately without waiting behind `group_renew_peers`.
            let read = {
                let _guard = match journal_access {
                    Some(access) => Some(access.acquire().await),
                    None => None,
                };
                client
                    .group_read(g.clone(), None, room.clone(), true)
                    .await
                    .map_err(text)
            };
            if let Ok(read) = &read
                && !read.state.peers.is_empty()
            {
                let renew_client = client.clone();
                let renew_g = g.clone();
                let renew_room = room.clone();
                let renew_state = read.state.clone();
                tokio::spawn(async move {
                    renew_client
                        .group_renew_peers(renew_g, None, renew_room, renew_state)
                        .await;
                });
            }
            // Snapshot core's journal AFTER `group_read` so any in-flight send or Discard that
            // settled while `group_read` ran is reflected instead of returning a stale entry.
            let pending = client.group_pending_send(g, None, room.clone());
            GroupUpdate::Opened {
                room,
                open_gen,
                read_seq,
                pending,
                read,
            }
        }
        GroupWork::Read {
            room,
            fresh,
            read_seq,
        } => {
            let _guard = match journal_access {
                Some(access) => Some(access.acquire().await),
                None => None,
            };
            GroupUpdate::Read {
                read_seq,
                result: client
                    .group_read(g, None, room.clone(), fresh)
                    .await
                    .map_err(text),
                room,
            }
        }
        GroupWork::Send {
            send_id,
            room,
            draft,
            retry_event_id,
        } => {
            let _guard = match journal_access {
                Some(access) => Some(access.acquire().await),
                None => None,
            };
            let key = GroupRoomKey::new(g.clone(), None, room.clone());
            let delivery = send_with_journal_check(
                client.as_ref(),
                &key,
                retry_event_id.as_deref(),
                || async {
                    // A peer's grant is renewed first when it is due.
                    if let Ok(read) = client
                        .group_read(g.clone(), None, room.clone(), false)
                        .await
                        && !read.state.peers.is_empty()
                    {
                        client
                            .group_renew_peers(g.clone(), None, room.clone(), read.state)
                            .await;
                    }
                    client
                        .group_send(g.clone(), None, room.clone(), draft)
                        .await
                        .map_err(text)
                },
            )
            .await;
            GroupUpdate::Sent {
                send_id,
                room,
                delivery,
            }
        }
        // `gateway::Worker` runs `DropSend` inline (for FIFO ordering with `Open` / `Sync` and so
        // Discard never waits behind a stuck send); kept exhaustive here using core's atomic drop.
        GroupWork::DropSend { room, event_id } => {
            let key = GroupRoomKey::new(g, None, room.clone());
            GroupUpdate::Dropped {
                result: drop_send_matching(client.as_ref(), &key, &event_id),
                room,
            }
        }
        GroupWork::Stop {
            room,
            fresh,
            working,
        } => GroupUpdate::Stopped {
            result: client
                .group_stop(g, None, room.clone(), fresh, working)
                .await
                .map_err(text),
            room,
        },
        GroupWork::Act {
            room,
            action,
            choice,
            member_name,
        } => GroupUpdate::Wrote {
            result: client
                .group_act(g, None, room.clone(), action, choice, member_name)
                .await
                .map_err(text),
            room,
        },
        GroupWork::Continue { room, discussion } => GroupUpdate::Wrote {
            result: client
                .group_continue(g, None, room.clone(), discussion)
                .await
                .map_err(text),
            room,
        },
        GroupWork::Rename { room, name } => GroupUpdate::Wrote {
            result: client
                .group_rename(g, None, room.clone(), name)
                .await
                .map(|_| ())
                .map_err(text),
            room,
        },
        GroupWork::Context {
            room,
            purpose,
            notes,
            routing,
            lead,
        } => GroupUpdate::ContextSaved {
            result: client
                .group_set_context(g, None, room.clone(), purpose, notes, routing, lead)
                .await
                .map(|_| ())
                .map_err(text),
            room,
        },
        GroupWork::Rejoin { room, member } => GroupUpdate::Wrote {
            result: client
                .group_rejoin_peer(g, None, room.clone(), member)
                .await
                .map_err(text),
            room,
        },
        GroupWork::Disband(room) => GroupUpdate::Disbanded {
            result: client
                .group_disband(g, None, room.clone())
                .await
                .map_err(text),
            room,
        },
        GroupWork::Upload { room, path } => {
            let result = async {
                let bytes = tokio::fs::read(&path)
                    .await
                    .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
                let name = crate::attachments::name(&path);
                let mime = mime_guess::from_path(&path)
                    .first_or_octet_stream()
                    .essence_str()
                    .to_owned();
                client
                    .group_upload(
                        g,
                        None,
                        room.clone(),
                        name.clone(),
                        mime,
                        base64::engine::general_purpose::STANDARD.encode(bytes),
                    )
                    .await
                    .map_err(|error| format!("Could not attach {name}: {error}"))
            }
            .await;
            GroupUpdate::Uploaded { room, result }
        }
        GroupWork::Download {
            room,
            event,
            attachment,
            destination,
        } => {
            let result = async {
                let bytes = client
                    .group_download(g, None, room, event, attachment.attachment_id.clone())
                    .await
                    .map_err(|error| format!("Could not download {}: {error}", attachment.name))?;
                tokio::fs::write(&destination, bytes)
                    .await
                    .map_err(|error| format!("Could not save {}: {error}", attachment.name))?;
                Ok(format!("Saved {}.", attachment.name))
            }
            .await;
            GroupUpdate::Saved(result)
        }
        GroupWork::Create { name, picks } => GroupUpdate::Created(
            client
                .group_create(g, None, name, picks)
                .await
                .map_err(text),
        ),
    };
    let _ = updates.send(Update::Group(gateway, Box::new(update)));
}
