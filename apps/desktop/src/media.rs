//! Pictures and videos a message carries, fetched through the authenticated gateway and drawn in
//! the chat.
//!
//! Files on the gateway host come down through the gateway's file route into a bounded temporary
//! cache keyed by `(gateway_id, path)`. Files the owner attached locally in this session are
//! tracked explicitly and read where they are. Remote `http(s)://` URLs are never auto-fetched,
//! and remote `file://` URIs are rejected. macOS makes what the chat draws: `sips` reads a
//! picture's size and `qlmanage` draws a video's first frame (and pictures GPUI cannot decode,
//! such as HEIC).

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use gpui::{App, Global};
use hermes_core::{MessageFile, MessageFileKind};
use tokio::process::Command;

pub use crate::media_store::MediaKey;
use crate::media_store::{
    BoundedMap, MAX_CACHE_ITEMS, TempDirGuard, media_dir, prune_media_cache, qlmanage_args,
    sips_size_args, thumbnail_path,
};

#[derive(Clone)]
pub enum Media {
    Loading,
    Ready(Preview),
    Failed,
}

#[derive(Clone, Debug)]
pub struct Preview {
    /// The whole file, for opening in its own app.
    pub file: PathBuf,
    /// What the chat draws: the picture itself, or a video's first frame.
    pub picture: PathBuf,
    pub width: f32,
    pub height: f32,
    pub pages: Option<usize>,
    pub bytes: u64,
}

struct Cache(BoundedMap<MediaKey, Media>);

impl Default for Cache {
    fn default() -> Self {
        Self(BoundedMap::new(MAX_CACHE_ITEMS))
    }
}

impl Global for Cache {}

/// The largest a picture is drawn in the chat column (README §2 "Files and pictures": up to
/// 440 × 550 on the desktop).
pub const MAX_WIDTH: f32 = 440.;
pub const MAX_HEIGHT: f32 = 550.;

pub fn inline(file: &MessageFile) -> bool {
    matches!(file.kind, MessageFileKind::Image | MessageFileKind::Video)
        || file.name.to_ascii_lowercase().ends_with(".pdf")
}

pub fn get(cx: &App, key: &MediaKey) -> Option<Media> {
    cx.try_global::<Cache>()?.0.get(key).cloned()
}

pub fn set(cx: &mut App, key: MediaKey, media: Media) {
    cx.default_global::<Cache>().0.insert(key, media);
}

/// Settings ▸ Storage deleted the downloaded files (and the frames drawn from them): each picture
/// is read again when its row is next drawn.
pub fn forget_all(cx: &mut App) {
    cx.set_global(Cache::default());
}

/// A file the owner attached, as the chat shows it under their message.
/// The local `PathBuf` is stored out-of-band on `TranscriptFile::local` rather than encoded as a
/// `file://` string in `MessageFile::path`.
pub fn local(path: &Path) -> Option<MessageFile> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    let kind =
        if PICTURES.contains(&extension.as_str()) || OTHER_PICTURES.contains(&extension.as_str()) {
            MessageFileKind::Image
        } else if extension == "pdf" {
            MessageFileKind::Document
        } else if VIDEOS.contains(&extension.as_str()) {
            MessageFileKind::Video
        } else {
            return None;
        };
    Some(MessageFile {
        path: String::new(),
        name: crate::attachments::name(path),
        kind,
    })
}

const PICTURES: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp"];
const OTHER_PICTURES: &[&str] = &["heic", "tif", "tiff", "ico", "svg"];
const VIDEOS: &[&str] = &["mp4", "mov", "webm", "mkv", "m4v", "avi"];

/// Where the fetched copy of `(gateway, path)` is kept.
#[allow(dead_code)]
pub fn destination(gateway: &str, path: &str) -> PathBuf {
    crate::media_store::destination(gateway, path)
}

/// What the chat draws for a local file, and its size.
pub async fn prepare(file: PathBuf, kind: MessageFileKind) -> Result<Preview, String> {
    let extension = file
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let bytes = tokio::fs::metadata(&file)
        .await
        .map_err(|e| e.to_string())?
        .len();
    let mut pages = None;
    let picture = if extension == "pdf" {
        if bytes > 32 * 1024 * 1024 {
            return Err("PDF too large for inline preview".into());
        }
        let data = tokio::fs::read(&file).await.map_err(|e| e.to_string())?;
        let (rendered, count) =
            tokio::task::spawn_blocking(move || crate::attachments::pdf_pages(&data, 1))
                .await
                .map_err(|e| e.to_string())??;
        pages = Some(count);
        let target = thumbnail_path(&file);
        let staging = TempDirGuard::create(&media_dir(), "pdf").map_err(|e| e.to_string())?;
        let path = staging.path().join("page.png");
        tokio::fs::write(&path, &rendered[0])
            .await
            .map_err(|e| e.to_string())?;
        tokio::fs::rename(path, &target)
            .await
            .map_err(|e| e.to_string())?;
        target
    } else if kind == MessageFileKind::Image && PICTURES.contains(&extension.as_str()) {
        file.clone()
    } else {
        thumbnail(&file).await?
    };
    let (width, height) = size(&picture).await?;
    Ok(Preview {
        file,
        picture,
        width,
        height,
        pages,
        bytes,
    })
}

/// Quick Look's picture of a file: a video's first frame, or a picture GPUI cannot read.
async fn thumbnail(file: &Path) -> Result<PathBuf, String> {
    let name = file
        .file_name()
        .ok_or("The file has no name.")?
        .to_string_lossy()
        .into_owned();
    let target = thumbnail_path(file);
    if target.exists() {
        return Ok(target);
    }
    let staging = TempDirGuard::create(&media_dir(), "thumb").map_err(|error| error.to_string())?;
    let expected = staging.path().join(format!("{name}.png"));
    let run = Command::new("/usr/bin/qlmanage")
        .args(qlmanage_args(staging.path(), file))
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(Duration::from_secs(30), run).await {
        Ok(Ok(_)) => {
            let produced = if expected.exists() {
                Some(expected)
            } else {
                std::fs::read_dir(staging.path()).ok().and_then(|entries| {
                    entries.flatten().map(|entry| entry.path()).find(|path| {
                        path.extension()
                            .and_then(|ext| ext.to_str())
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
                    })
                })
            };
            let Some(produced) = produced else {
                return Err("Quick Look could not draw this file.".into());
            };
            tokio::fs::rename(&produced, &target)
                .await
                .map_err(|error| error.to_string())?;
            prune_media_cache();
            Ok(target)
        }
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err("Quick Look took too long.".into()),
    }
}

async fn size(picture: &Path) -> Result<(f32, f32), String> {
    let output = Command::new("/usr/bin/sips")
        .args(sips_size_args(picture))
        .output()
        .await
        .map_err(|error| error.to_string())?;
    let text = String::from_utf8_lossy(&output.stdout);
    let read = |field: &str| {
        text.lines()
            .find_map(|line| line.trim().strip_prefix(field)?.trim().parse::<f32>().ok())
            .filter(|value| *value > 0.)
    };
    match (read("pixelWidth:"), read("pixelHeight:")) {
        (Some(width), Some(height)) => Ok((width, height)),
        _ => Err("This picture could not be read.".into()),
    }
}

pub use crate::media_store::preview_size as fit;
