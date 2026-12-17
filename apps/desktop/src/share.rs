//! Pure macOS Services / share-to-Angelos payload builder and in-memory handoff queue.
//!
//! Privacy invariants:
//! - Runs strictly inside Angelos's own process; no macOS share suggestions or Spotlight indexing.
//! - Converts pasteboard file URLs, URLs, and plain text into core's `SharePayload`, refusing
//!   directories and flagging files above `MAX_ATTACHMENT_BYTES` (25 MiB) without blocking
//!   valid siblings.
//! - Queues incoming shares in memory until a window registers and consumes them.

use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{Mutex, OnceLock, PoisonError},
};

use hermes_core::{RawShareItem, SharePayload, prepare_share_payload};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

const MAX_QUEUED_SHARES: usize = 8;

/// Raw items extracted from an `NSPasteboard` by `sendToAngelos:userData:error:`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PasteboardShareInput {
    pub file_paths: Vec<PathBuf>,
    pub urls: Vec<String>,
    pub text: Option<String>,
}

/// Prepared share payload plus the local paths of accepted files ready for `attach_paths`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingDesktopShare {
    pub payload: SharePayload,
    pub file_paths: HashMap<String, PathBuf>,
}

impl PendingDesktopShare {
    /// Returns the local paths of accepted attachments in presentation order.
    pub fn accepted_paths(&self) -> Vec<PathBuf> {
        self.payload
            .attachments
            .iter()
            .filter_map(|att| self.file_paths.get(&att.id).cloned())
            .collect()
    }
}

/// Converts raw pasteboard items into a `PendingDesktopShare` using core's `prepare_share_payload`.
///
/// Directories are skipped (matching `attach_paths`). Files over `max_bytes` (defaults to
/// `MAX_ATTACHMENT_BYTES` when 0) are flagged `"Too large · not added"` while keeping valid items.
pub fn build_desktop_share(
    input: PasteboardShareInput,
    max_bytes: u64,
) -> Option<PendingDesktopShare> {
    let mut raw_items: Vec<RawShareItem> = Vec::new();
    let mut file_paths: HashMap<String, PathBuf> = HashMap::new();
    let mut index = 0usize;

    for path in input.file_paths {
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let id = format!("item-{index}");
        index += 1;
        let filename = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Attachment".to_owned());
        raw_items.push(RawShareItem {
            id: id.clone(),
            filename: Some(filename),
            mime_type: None,
            size_bytes: Some(meta.len()),
            text: None,
            url: None,
            title: None,
        });
        file_paths.insert(id, path);
    }

    for url in input.urls {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            continue;
        }
        let id = format!("item-{index}");
        index += 1;
        raw_items.push(RawShareItem {
            id,
            filename: None,
            mime_type: Some("text/uri-list".to_owned()),
            size_bytes: None,
            text: None,
            url: Some(trimmed.to_owned()),
            title: None,
        });
    }

    if let Some(text) = input.text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let id = format!("item-{index}");
        raw_items.push(RawShareItem {
            id,
            filename: None,
            mime_type: Some("text/plain".to_owned()),
            size_bytes: None,
            text: Some(text.to_owned()),
            url: None,
            title: None,
        });
    }

    if raw_items.is_empty() {
        return None;
    }

    let payload = prepare_share_payload(raw_items, max_bytes);
    if payload.preview_items.is_empty() {
        return None;
    }

    Some(PendingDesktopShare {
        payload,
        file_paths,
    })
}

/// Identifier of a registered window listener on the share queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ShareListenerId(u64);

#[derive(Default)]
struct ShareQueueState {
    next_id: u64,
    active_listener: Option<(ShareListenerId, UnboundedSender<PendingDesktopShare>)>,
    early: VecDeque<PendingDesktopShare>,
}

fn queue() -> &'static Mutex<ShareQueueState> {
    static QUEUE: OnceLock<Mutex<ShareQueueState>> = OnceLock::new();
    QUEUE.get_or_init(|| Mutex::new(ShareQueueState::default()))
}

/// Registers the active window to receive incoming macOS Services shares, immediately draining
/// any early shares that arrived before the window was ready.
pub fn register_share_listener() -> (ShareListenerId, UnboundedReceiver<PendingDesktopShare>) {
    let (tx, rx) = unbounded_channel();
    let mut state = queue().lock().unwrap_or_else(PoisonError::into_inner);
    state.next_id += 1;
    let id = ShareListenerId(state.next_id);
    while let Some(early) = state.early.pop_front() {
        let _ = tx.send(early);
    }
    state.active_listener = Some((id, tx));
    (id, rx)
}

/// Unregisters a window listener when its window closes.
pub fn unregister_share_listener(id: ShareListenerId) {
    let mut state = queue().lock().unwrap_or_else(PoisonError::into_inner);
    if state
        .active_listener
        .as_ref()
        .is_some_and(|(current, _)| *current == id)
    {
        state.active_listener = None;
    }
}

/// Enqueues a prepared share from the Services provider, delivering directly to the live window
/// if one is registered or buffering in memory until it attaches.
pub fn enqueue_share(share: PendingDesktopShare) {
    let mut state = queue().lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, tx)) = &state.active_listener {
        if tx.send(share.clone()).is_ok() {
            return;
        }
        state.active_listener = None;
    }
    if state.early.len() >= MAX_QUEUED_SHARES {
        state.early.pop_front();
    }
    state.early.push_back(share);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn build_desktop_share_handles_files_directories_and_oversized_items() {
        let dir = std::env::temp_dir().join(format!(
            "angelos-desktop-share-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let sub = dir.join("folder");
        fs::create_dir_all(&sub).unwrap();
        let small = dir.join("photo.jpg");
        fs::write(&small, b"12345").unwrap();
        let big = dir.join("huge.mov");
        fs::write(&big, vec![0u8; 200]).unwrap();

        let pending = build_desktop_share(
            PasteboardShareInput {
                file_paths: vec![sub.clone(), small.clone(), big.clone()],
                urls: vec![],
                text: None,
            },
            100, // 100-byte limit for test
        )
        .expect("should produce a payload");

        assert!(pending.payload.has_sendable_content);
        assert_eq!(pending.payload.rejected_count, 1);
        assert_eq!(pending.payload.attachments.len(), 1);
        assert_eq!(pending.accepted_paths(), vec![small]);
        assert_eq!(pending.payload.preview_items.len(), 2);
        assert!(pending.payload.preview_items[1].too_large);
        assert_eq!(
            pending.payload.preview_items[1].rejected_reason.as_deref(),
            Some("Too large · not added")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_desktop_share_deduplicates_url_and_plain_text() {
        let pending = build_desktop_share(
            PasteboardShareInput {
                file_paths: vec![],
                urls: vec!["https://www.publico.pt/economia/euribor".into()],
                text: Some("https://www.publico.pt/economia/euribor".into()),
            },
            0,
        )
        .expect("should produce a link payload");

        assert_eq!(pending.payload.summary_title, "Link");
        assert_eq!(
            pending.payload.composer_text,
            "https://www.publico.pt/economia/euribor"
        );
        assert!(pending.accepted_paths().is_empty());
    }

    #[test]
    fn queue_buffers_early_shares_and_delivers_on_registration() {
        let pending = build_desktop_share(
            PasteboardShareInput {
                file_paths: vec![],
                urls: vec![],
                text: Some("hello from services".into()),
            },
            0,
        )
        .unwrap();
        enqueue_share(pending.clone());
        let (id, mut rx) = register_share_listener();
        let received = rx.try_recv().expect("early share should drain on register");
        assert_eq!(received.payload.composer_text, "hello from services");
        unregister_share_listener(id);
    }
}
