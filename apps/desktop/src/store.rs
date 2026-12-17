//! What the app remembers between launches, under its config directory: how the window was left
//! (`desktop-state.json`), and the last chat lists and messages read from each gateway
//! (`desktop-cache/`), shown at once while the gateway is asked again. A file that cannot be read
//! or written is passed over: nothing here is the only copy of anything.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use hermes_core::models::{ProfileSessions, TranscriptMessage};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// Chats whose messages are kept, and how many of each.
const CHATS: usize = 48;
const MESSAGES: usize = 200;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub window: Option<Window>,
    /// The sidebar's folded headers, and its lists shown in full.
    pub collapsed: BTreeSet<String>,
    pub tab: String,
    /// The to-dos card was opened (it is folded by default).
    pub todos_open: bool,
    pub hidden_bots_open: bool,
    pub hide_nous_models: bool,
    /// The reasoning effort and fast mode picked for a chat, by `gateway/session`. Hermes does
    /// not report them when a messaging chat is reopened.
    pub picks: BTreeMap<String, Pick>,
    /// Sites whose links in a chat open without asking (`links::TrustedSites`).
    pub trusted_sites: BTreeSet<String>,
    /// Settings ▸ Notifications' switches.
    pub notifications: crate::settings_device::NotificationPrefs,
    /// Settings ▸ Bot relay: whether this Mac relays between bots on different gateways.
    pub bot_relay: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Pick {
    pub effort: Option<String>,
    pub fast: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// Which screen it was on.
    pub display: Option<String>,
}

#[derive(Clone)]
pub struct Store {
    directory: PathBuf,
}

impl Store {
    pub fn new(directory: &Path) -> Self {
        Self {
            directory: directory.to_owned(),
        }
    }

    pub fn state(&self) -> State {
        read(&self.directory.join("desktop-state.json")).unwrap_or_default()
    }

    pub fn save_state(&self, state: &State) {
        write(&self.directory.join("desktop-state.json"), state);
    }

    /// The chats and lists kept for every gateway (Settings ▸ Storage ▸ Cached chats).
    pub fn cache_dir(&self) -> PathBuf {
        self.directory.join("desktop-cache")
    }

    fn cache(&self, gateway: &str) -> PathBuf {
        self.cache_dir().join(safe(gateway))
    }

    pub fn lists(&self, gateway: &str) -> Option<Vec<ProfileSessions>> {
        read(&self.cache(gateway).join("lists.json"))
    }

    pub fn save_lists(&self, gateway: &str, lists: &[ProfileSessions]) {
        write(&self.cache(gateway).join("lists.json"), &lists);
    }

    fn chat(&self, gateway: &str, id: &str) -> PathBuf {
        self.cache(gateway)
            .join("chats")
            .join(format!("{}.json", safe(id)))
    }

    pub fn messages(&self, gateway: &str, id: &str) -> Option<Vec<TranscriptMessage>> {
        read(&self.chat(gateway, id))
    }

    pub fn save_messages(&self, gateway: &str, id: &str, messages: &[TranscriptMessage]) {
        let newest = &messages[messages.len().saturating_sub(MESSAGES)..];
        let path = self.chat(gateway, id);
        write(&path, &newest);
        if let Some(chats) = path.parent() {
            prune(chats, CHATS);
        }
    }

    pub fn forget_chat(&self, gateway: &str, id: &str) {
        let _ = fs::remove_file(self.chat(gateway, id));
    }

    /// Drops what was kept for gateways no longer saved.
    pub fn keep_gateways<'a>(&self, saved: impl Iterator<Item = &'a str>) {
        let saved: BTreeSet<String> = saved.map(safe).collect();
        let Ok(entries) = fs::read_dir(self.cache_dir()) else {
            return;
        };
        for entry in entries.flatten() {
            if !saved.contains(&entry.file_name().to_string_lossy().into_owned()) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
}

/// An id as a file name: nothing that could name another directory.
fn safe(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn read<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// Written beside the file and moved over it, readable by the owner only.
fn write<T: Serialize>(path: &Path, value: &T) {
    let _ = (|| -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)?;
        }
        let partial = path.with_extension("partial");
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&partial)?;
        file.write_all(&serde_json::to_vec(value)?)?;
        fs::rename(partial, path)
    })();
}

/// Removes the longest unwritten files beyond `limit`.
fn prune(directory: &Path, limit: usize) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut files: Vec<_> = entries
        .flatten()
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    files.sort_by_key(|file| std::cmp::Reverse(file.0));
    for (_, path) in files.into_iter().skip(limit) {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_and_messages_come_back_and_ids_stay_inside_the_cache() {
        let directory =
            std::env::temp_dir().join(format!("hermes-store-test-{}", std::process::id()));
        let store = Store::new(&directory);
        let mut state = State::default();
        assert!(
            !serde_json::from_str::<State>(r#"{"tab":"Chats"}"#)
                .unwrap()
                .hide_nous_models
        );
        state.collapsed.insert("home/pinned".into());
        state.hide_nous_models = true;
        store.save_state(&state);
        assert_eq!(store.state(), state);

        // A state saved before trusted sites existed trusts none; trusting and then forgetting a
        // site comes back each time.
        assert!(
            serde_json::from_str::<State>(r#"{"tab":"Chats"}"#)
                .unwrap()
                .trusted_sites
                .is_empty()
        );
        state.trusted_sites.insert("example.com".into());
        store.save_state(&state);
        assert_eq!(store.state(), state);
        state.trusted_sites.remove("example.com");
        store.save_state(&state);
        assert!(store.state().trusted_sites.is_empty());

        // A state saved before Notifications and Bot relay had pages: notices on, relay off.
        let old = serde_json::from_str::<State>(r#"{"tab":"Chats"}"#).unwrap();
        assert_eq!(old.notifications, Default::default());
        assert!(old.notifications.enabled && !old.bot_relay);
        state.notifications.badge = false;
        state.bot_relay = true;
        store.save_state(&state);
        assert_eq!(store.state(), state);

        store.save_messages("home", "../../escape", &[]);
        assert_eq!(store.messages("home", "../../escape"), Some(Vec::new()));
        assert!(store.chat("home", "../../escape").starts_with(&directory));
        assert_eq!(safe(".."), "__");

        store.keep_gateways(std::iter::empty());
        assert_eq!(store.messages("home", "../../escape"), None);
        let _ = fs::remove_dir_all(directory);
    }
}
