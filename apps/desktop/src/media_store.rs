//! Pure media classification, gateway-keyed disk caching, unique temp files, command arguments,
//! and cache pruning. Kept GPUI-free so it compiles and is unit-tested in `portable/`.

use std::{
    collections::{HashMap, VecDeque},
    ffi::OsString,
    fs::{DirBuilder, OpenOptions},
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime},
};

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

pub const MEDIA_DIR_NAME: &str = "angelos-media";
pub const PASTE_DIR_NAME: &str = "angelos-paste";

pub const MAX_MEDIA_ENTRIES: usize = 200;
pub const MAX_MEDIA_BYTES: u64 = 256 * 1024 * 1024;

pub const MAX_PASTE_ENTRIES: usize = 64;
pub const MAX_PASTE_BYTES: u64 = 64 * 1024 * 1024;

pub const MAX_CACHE_ITEMS: usize = 256;

/// Skip in-flight temp files/dirs newer than this when pruning.
const ACTIVE_TEMP_GRACE: Duration = Duration::from_secs(300);

static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

/// Identifies a media item in the in-memory cache without conflating gateways or remote paths
/// with user-attached local files.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum MediaKey {
    /// A file on a specific gateway, resolved to an absolute path on that gateway host.
    Gateway { gateway: String, path: String },
    /// A local file explicitly attached by the owner in this desktop session (never constructed
    /// from remote transcript text).
    Local(PathBuf),
}

/// How a file path extracted from a remote transcript message may be handled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteFileAction {
    /// Plain path on the gateway host (absolute or relative to the chat's cwd). Safe to fetch
    /// only through the authenticated gateway `fs_download` route.
    GatewayPath,
    /// `http://` or `https://` URL. Never auto-fetched; opened in the browser only on a click,
    /// and only after asking unless its site is trusted (`links::open`).
    ExternalBrowser,
    /// `file://`, another URI scheme (`javascript:`, `data:`, `smb:`, `ftp:`, ...), or invalid
    /// control-character / empty path. Never auto-fetched, thumbnailed, or opened.
    Blocked,
}

/// Classifies a path extracted from remote transcript text by delegating directly to core's
/// [`hermes_core::classify_message_file_path`], keeping desktop and core in exact agreement.
pub fn classify_remote(path: &str) -> RemoteFileAction {
    match hermes_core::classify_message_file_path(path.to_owned()) {
        hermes_core::MessageFileReference::GatewayAbsolute
        | hermes_core::MessageFileReference::GatewayRelative => RemoteFileAction::GatewayPath,
        hermes_core::MessageFileReference::ExternalUrl => RemoteFileAction::ExternalBrowser,
        hermes_core::MessageFileReference::Unsafe => RemoteFileAction::Blocked,
    }
}

/// Resolves a gateway-relative path against `cwd`, returning `None` for non-gateway references
/// (`ExternalUrl` / `Unsafe`) or relative paths without a `cwd`.
pub fn resolve_gateway_path(path: &str, cwd: Option<&str>) -> Option<String> {
    let trimmed = path.trim();
    match hermes_core::classify_message_file_path(trimmed.to_owned()) {
        hermes_core::MessageFileReference::GatewayAbsolute => Some(trimmed.to_owned()),
        hermes_core::MessageFileReference::GatewayRelative => {
            let cwd = cwd.map(str::trim).filter(|c| !c.is_empty())?;
            Some(format!("{}/{}", cwd.trim_end_matches('/'), trimmed))
        }
        hermes_core::MessageFileReference::ExternalUrl
        | hermes_core::MessageFileReference::Unsafe => None,
    }
}

pub fn media_dir() -> PathBuf {
    std::env::temp_dir().join(MEDIA_DIR_NAME)
}

pub fn paste_dir() -> PathBuf {
    std::env::temp_dir().join(PASTE_DIR_NAME)
}

/// Creates a directory (and parents) with owner-only permissions on Unix.
pub fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(dir)
}

/// 128-bit domain-separated hash of `(gateway, path)` so two gateways never share cached files
/// and `( "a", "b/c" )` never collides with `( "a/b", "c" )`.
pub fn gateway_path_hash(gateway: &str, path: &str) -> String {
    let mut h1 = DefaultHasher::new();
    0u64.hash(&mut h1);
    gateway.len().hash(&mut h1);
    gateway.hash(&mut h1);
    path.len().hash(&mut h1);
    path.hash(&mut h1);

    let mut h2 = DefaultHasher::new();
    1u64.hash(&mut h2);
    gateway.len().hash(&mut h2);
    gateway.hash(&mut h2);
    path.len().hash(&mut h2);
    path.hash(&mut h2);

    format!("{:016x}{:016x}", h1.finish(), h2.finish())
}

pub fn path_hash(path: &Path) -> String {
    let text = path.to_string_lossy();
    gateway_path_hash("local-path", &text)
}

/// Returns a safe lowercase ASCII alphanumeric extension (1..=5 chars) or `"bin"`.
pub fn sanitize_extension(path: &str) -> String {
    let bare = path.split(['?', '#']).next().unwrap_or(path);
    Path::new(bare)
        .extension()
        .and_then(|ext| ext.to_str())
        .filter(|ext| {
            !ext.is_empty() && ext.len() <= 5 && ext.bytes().all(|b| b.is_ascii_alphanumeric())
        })
        .unwrap_or("bin")
        .to_ascii_lowercase()
}

/// Where the fetched copy of `(gateway, path)` lives inside `dir`.
pub fn destination_in(dir: &Path, gateway: &str, path: &str) -> PathBuf {
    let hash = gateway_path_hash(gateway, path);
    let ext = sanitize_extension(path);
    dir.join(format!("{hash}.{ext}"))
}

/// Where the fetched copy of `(gateway, path)` lives in the default media cache folder.
pub fn destination(gateway: &str, path: &str) -> PathBuf {
    destination_in(&media_dir(), gateway, path)
}

/// Where a generated PNG thumbnail for `file` lives inside `dir`.
pub fn thumbnail_path_in(dir: &Path, file: &Path) -> PathBuf {
    dir.join(format!("thumb-{}.png", path_hash(file)))
}

pub fn thumbnail_path(file: &Path) -> PathBuf {
    thumbnail_path_in(&media_dir(), file)
}

/// A path argument that can never be read as an option: absolute paths start with `/` and
/// relative paths get a `./` prefix, so a name such as `-o.png` stays a file name without needing
/// `--` (which `/usr/bin/sips` and `/usr/bin/qlmanage` do not document).
pub fn option_safe(path: &Path) -> OsString {
    if path.is_absolute() || path.starts_with(".") {
        path.as_os_str().to_owned()
    } else {
        Path::new(".").join(path).into_os_string()
    }
}

/// Arguments for `/usr/bin/qlmanage`, prefixing relative paths with `./` via `option_safe`.
pub fn qlmanage_args(out_dir: &Path, file: &Path) -> Vec<OsString> {
    vec![
        OsString::from("-t"),
        OsString::from("-s"),
        OsString::from("960"),
        OsString::from("-o"),
        option_safe(out_dir),
        option_safe(file),
    ]
}

/// Arguments for `/usr/bin/sips` dimension query, prefixing relative paths via `option_safe`.
pub fn sips_size_args(picture: &Path) -> Vec<OsString> {
    vec![
        OsString::from("-g"),
        OsString::from("pixelWidth"),
        OsString::from("-g"),
        OsString::from("pixelHeight"),
        option_safe(picture),
    ]
}

/// Arguments for `/usr/bin/sips` downscaling, prefixing relative paths via `option_safe`.
#[allow(dead_code)]
pub fn sips_resize_args(max_dim: u32, format: &str, out: &Path, input: &Path) -> Vec<OsString> {
    vec![
        OsString::from("-Z"),
        OsString::from(max_dim.to_string()),
        OsString::from("-s"),
        OsString::from("format"),
        OsString::from(format),
        OsString::from("--out"),
        option_safe(out),
        option_safe(input),
    ]
}

/// Exclusively created temporary file that cleans itself up on drop unless persisted.
pub struct TempPart {
    path: PathBuf,
    persisted: bool,
}

impl TempPart {
    pub fn create(dir: &Path, prefix: &str) -> std::io::Result<Self> {
        ensure_private_dir(dir)?;
        let pid = std::process::id();
        for _ in 0..32 {
            let seq = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let candidate = dir.join(format!(".{prefix}.{pid}.{seq}.part"));
            let mut open = OpenOptions::new();
            open.write(true).create_new(true);
            #[cfg(unix)]
            open.mode(0o600);
            match open.open(&candidate) {
                Ok(_) => {
                    return Ok(Self {
                        path: candidate,
                        persisted: false,
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "could not allocate unique temp file",
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn persist(mut self, target: &Path) -> std::io::Result<()> {
        std::fs::rename(&self.path, target)?;
        self.persisted = true;
        Ok(())
    }
}

impl Drop for TempPart {
    fn drop(&mut self) {
        if !self.persisted {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Exclusively created temporary staging directory that removes itself recursively on drop.
pub struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    pub fn create(parent: &Path, prefix: &str) -> std::io::Result<Self> {
        ensure_private_dir(parent)?;
        let pid = std::process::id();
        for _ in 0..32 {
            let seq = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let candidate = parent.join(format!(".{prefix}.{pid}.{seq}"));
            let mut builder = DirBuilder::new();
            #[cfg(unix)]
            builder.mode(0o700);
            match builder.create(&candidate) {
                Ok(()) => return Ok(Self { path: candidate }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "could not allocate unique temp directory",
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn entry_size_and_mtime(path: &Path) -> (u64, SystemTime, bool) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return (0, SystemTime::UNIX_EPOCH, false);
    };
    let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    if !meta.is_dir() {
        return (meta.len(), mtime, false);
    }
    let mut total = 0u64;
    let mut latest = mtime;
    if let Ok(read) = std::fs::read_dir(path) {
        for child in read.flatten() {
            let (sz, mt, _) = entry_size_and_mtime(&child.path());
            total = total.saturating_add(sz);
            if mt > latest {
                latest = mt;
            }
        }
    }
    (total, latest, true)
}

/// Bounds a cache directory by file/entry count and total bytes, deleting oldest entries first.
/// Active dot-prefixed temp files/directories newer than `ACTIVE_TEMP_GRACE` and any path listed
/// in `keep` (such as images currently attached to a chat) are never removed.
pub fn prune_dir_keeping(dir: &Path, max_entries: usize, max_bytes: u64, keep: &[PathBuf]) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    let mut entries: Vec<(PathBuf, u64, SystemTime, bool)> = Vec::new();
    let mut total_bytes = 0u64;
    for entry in read.flatten() {
        let path = entry.path();
        if keep.iter().any(|protected| protected == &path) {
            continue;
        }
        let (size, mtime, is_dir) = entry_size_and_mtime(&path);
        let is_temp = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with('.'));
        if is_temp
            && now
                .duration_since(mtime)
                .is_ok_and(|age| age < ACTIVE_TEMP_GRACE)
        {
            continue;
        }
        total_bytes = total_bytes.saturating_add(size);
        entries.push((path, size, mtime, is_dir));
    }
    if entries.len() <= max_entries && total_bytes <= max_bytes {
        return;
    }
    entries.sort_by_key(|(_, _, mtime, _)| *mtime);
    let mut remaining = entries.len();
    for (path, size, _, is_dir) in entries {
        if remaining <= max_entries && total_bytes <= max_bytes {
            break;
        }
        let removed = if is_dir {
            std::fs::remove_dir_all(&path).is_ok()
        } else {
            std::fs::remove_file(&path).is_ok()
        };
        if removed {
            remaining = remaining.saturating_sub(1);
            total_bytes = total_bytes.saturating_sub(size);
        }
    }
}

pub fn prune_dir(dir: &Path, max_entries: usize, max_bytes: u64) {
    prune_dir_keeping(dir, max_entries, max_bytes, &[]);
}

pub fn prune_media_cache() {
    prune_dir(&media_dir(), MAX_MEDIA_ENTRIES, MAX_MEDIA_BYTES);
}

#[allow(dead_code)]
pub fn prune_paste_cache_keeping(keep: &[PathBuf]) {
    prune_dir_keeping(&paste_dir(), MAX_PASTE_ENTRIES, MAX_PASTE_BYTES, keep);
}

/// Bounded insertion-ordered map for the in-memory GPUI media cache.
pub struct BoundedMap<K, V> {
    max: usize,
    entries: HashMap<K, V>,
    order: VecDeque<K>,
}

impl<K: Eq + Hash + Clone, V> BoundedMap<K, V> {
    pub fn new(max: usize) -> Self {
        Self {
            max: max.max(1),
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub fn get(&self, key: &K) -> Option<&V> {
        self.entries.get(key)
    }

    pub fn insert(&mut self, key: K, value: V) {
        if self.entries.contains_key(&key) {
            self.entries.insert(key.clone(), value);
            self.order.retain(|existing| existing != &key);
            self.order.push_back(key);
            return;
        }
        while self.entries.len() >= self.max {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
        self.entries.insert(key.clone(), value);
        self.order.push_back(key);
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_classification_blocks_file_and_unknown_schemes_and_separates_http() {
        // file://, unsafe schemes, traversal, tilde, UNC, and malformed http(s) are blocked
        for path in [
            "file:///etc/passwd",
            "FILE:///Users/me/secret.png",
            "  file:///tmp/x.png ",
            "file:/etc/hosts",
            "javascript:alert(1)",
            "data:image/png;base64,AAAA",
            "smb://host/share/pic.png",
            "ftp://example.com/a.png",
            "http:///etc/passwd",
            "https:///local/secret.png",
            "../secret.png",
            "/work/../etc/passwd",
            "~root/.ssh/id_rsa",
            "//evil.example/share/a.png",
            "photo-12:30.png",
            "",
            "   ",
            "/tmp/bad\0.png",
            "/tmp/bad\n.png",
        ] {
            assert_eq!(
                classify_remote(path),
                RemoteFileAction::Blocked,
                "expected blocked for {path:?}"
            );
        }

        // http(s) is never GatewayPath: browser-only, on every gateway
        for url in [
            "https://example.com/cat.png",
            "http://169.254.169.254/latest/meta-data/",
            "HTTPS://EXAMPLE.COM/a.jpg",
        ] {
            assert_eq!(classify_remote(url), RemoteFileAction::ExternalBrowser);
        }

        // Plain gateway paths (filenames with colons use `./` or live under a slash so they are
        // not ambiguous with RFC 3986 URI schemes)
        for path in [
            "/home/hermes/out/plot.png",
            "out/clip.mp4",
            "./photo-12:30.png",
            "/tmp/2026-01-01T12:00:00.png",
        ] {
            assert_eq!(classify_remote(path), RemoteFileAction::GatewayPath);
        }
    }

    #[test]
    fn resolve_gateway_path_joins_relative_paths_only_when_cwd_present() {
        assert_eq!(
            resolve_gateway_path("/a/b.png", None),
            Some("/a/b.png".into())
        );
        assert_eq!(
            resolve_gateway_path("b.png", Some("/work/")),
            Some("/work/b.png".into())
        );
        assert_eq!(resolve_gateway_path("b.png", None), None);
        assert_eq!(resolve_gateway_path("b.png", Some("  ")), None);
        assert_eq!(resolve_gateway_path("file:///etc/passwd", Some("/work")), None);
        assert_eq!(resolve_gateway_path("https://example.com/a.png", Some("/work")), None);
        assert_eq!(resolve_gateway_path("../secret.png", Some("/work")), None);
        assert_eq!(resolve_gateway_path("~/secret.png", Some("/work")), None);
    }

    #[test]
    fn cache_destination_is_keyed_by_gateway_and_path_with_sanitized_extension() {
        let dir = Path::new("/tmp/test-cache");
        let a = destination_in(dir, "gw-1", "/out/plot.JPG?v=1");
        let b = destination_in(dir, "gw-2", "/out/plot.JPG?v=1");
        assert_ne!(a, b);
        assert_eq!(a.extension().unwrap(), "jpg");

        // Framing prevents ("a", "b/c") colliding with ("a/b", "c")
        assert_ne!(
            gateway_path_hash("a", "b/c"),
            gateway_path_hash("a/b", "c")
        );

        // Weird/long/unsafe extensions fall back to bin
        assert_eq!(sanitize_extension("/a/file.png"), "png");
        assert_eq!(sanitize_extension("/a/file.toolongext"), "bin");
        assert_eq!(sanitize_extension("/a/file.a-b"), "bin");
        assert_eq!(sanitize_extension("/a/noext"), "bin");
    }

    #[test]
    fn qlmanage_and_sips_prefix_relative_paths_without_undocumented_double_dash() {
        let out = Path::new("/tmp/out");
        let dashed_out = Path::new("-out");
        let dashed = Path::new("-evil.png");

        let ql = qlmanage_args(dashed_out, dashed);
        assert!(!ql.iter().any(|a| a == "--"), "qlmanage must not pass --");
        assert_eq!(ql[4], OsString::from("./-out"));
        assert_eq!(ql[5], OsString::from("./-evil.png"));
        assert!(!ql[4].to_string_lossy().starts_with('-'));
        assert!(!ql[5].to_string_lossy().starts_with('-'));

        let sips = sips_size_args(dashed);
        assert!(!sips.iter().any(|a| a == "--"), "sips must not pass --");
        assert_eq!(sips.last().unwrap(), "./-evil.png");
        assert!(!sips.last().unwrap().to_string_lossy().starts_with('-'));

        let resize = sips_resize_args(512, "png", dashed_out, dashed);
        assert!(!resize.iter().any(|a| a == "--"), "sips resize must not pass --");
        assert_eq!(resize[6], OsString::from("./-out"));
        assert_eq!(resize[7], OsString::from("./-evil.png"));

        // Absolute paths pass through unchanged and never start with `-`.
        let absolute = Path::new("/tmp/-x.png");
        assert_eq!(sips_size_args(absolute).last().unwrap(), "/tmp/-x.png");
        assert_eq!(qlmanage_args(out, absolute).last().unwrap(), "/tmp/-x.png");
        assert_eq!(
            sips_resize_args(512, "png", out, absolute).last().unwrap(),
            "/tmp/-x.png"
        );
    }

    #[test]
    fn temp_part_is_unique_cleans_up_on_drop_and_persists_atomically() {
        let root = TempDirGuard::create(&std::env::temp_dir(), "media-store-test").unwrap();
        let p1 = TempPart::create(root.path(), "media").unwrap();
        let p2 = TempPart::create(root.path(), "media").unwrap();
        assert_ne!(p1.path(), p2.path());
        assert!(p1.path().exists());
        assert!(p2.path().exists());

        let dropped_path = p1.path().to_path_buf();
        drop(p1);
        assert!(!dropped_path.exists());

        std::fs::write(p2.path(), b"hello").unwrap();
        let target = root.path().join("final.png");
        p2.persist(&target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"hello");
    }

    #[test]
    fn prune_dir_enforces_entry_and_byte_limits_while_sparing_active_temps() {
        let root = TempDirGuard::create(&std::env::temp_dir(), "media-prune-test").unwrap();
        // Create 4 cache files with distinct mtimes by spacing writes slightly, plus 1 active temp
        let mut files = Vec::new();
        for i in 0..4 {
            let p = root.path().join(format!("item-{i}.png"));
            std::fs::write(&p, vec![b'x'; 100]).unwrap();
            std::thread::sleep(Duration::from_millis(15));
            files.push(p);
        }
        let active = TempPart::create(root.path(), "media").unwrap();
        std::fs::write(active.path(), vec![b't'; 500]).unwrap();

        // Bound to 2 entries and 250 bytes -> removes oldest 2 (`item-0`, `item-1`), keeps active temp
        prune_dir(root.path(), 2, 250);
        assert!(!files[0].exists());
        assert!(!files[1].exists());
        assert!(files[2].exists());
        assert!(files[3].exists());
        assert!(active.path().exists());

        // Bound to 150 bytes -> removes `item-2`, keeps `item-3`
        prune_dir(root.path(), 10, 150);
        assert!(!files[2].exists());
        assert!(files[3].exists());
    }

    #[test]
    fn prune_dir_keeping_spares_still_attached_paste_images() {
        let root = TempDirGuard::create(&std::env::temp_dir(), "media-prune-keep-test").unwrap();
        let attached = root.path().join("pasted-1.png");
        let stale = root.path().join("pasted-2.png");
        std::fs::write(&attached, vec![b'a'; 200]).unwrap();
        std::thread::sleep(Duration::from_millis(15));
        std::fs::write(&stale, vec![b'b'; 200]).unwrap();

        // Even though `attached` is oldest and alone exceeds max_bytes, `keep` protects it while
        // still pruning unattached `stale`.
        prune_dir_keeping(root.path(), 0, 50, std::slice::from_ref(&attached));
        assert!(attached.exists(), "attached pasted image must not be deleted");
        assert!(!stale.exists(), "unattached paste should still be pruned");
    }

    #[test]
    fn bounded_map_evicts_oldest_and_refreshes_on_reinsert() {
        let mut map = BoundedMap::new(2);
        map.insert("a", 1);
        map.insert("b", 2);
        // Update "a" so "b" becomes the oldest
        map.insert("a", 10);
        map.insert("c", 3);
        assert_eq!(map.len(), 2);
        assert_eq!(map.get(&"a"), Some(&10));
        assert_eq!(map.get(&"b"), None);
        assert_eq!(map.get(&"c"), Some(&3));
    }
}

/// The measured frame excludes the caption, including for very tall screenshots.
/// Matches `chat.html:666`: tall single images cap at 280 pt wide; wide/square cap at 440 pt.
pub fn preview_size(width: f32, height: f32) -> (f32, f32) {
    let ratio = hermes_core::media_preview_ratio(width as f64, height as f64) as f32;
    let tall =
        height > 0. && width > 0. && (width / height) < hermes_core::MEDIA_PREVIEW_MIN_RATIO as f32;
    let max_width = if tall { 280. } else { 440. };
    (max_width, max_width / ratio)
}

#[test]
fn preview_frame_bounds_tall_and_wide_pictures() {
    assert_eq!(preview_size(824., 1830.), (280., 350.));
    let (w1, h1) = preview_size(1335., 835.);
    assert_eq!(w1, 440.);
    assert!((h1 - 440. / (1335. / 835.)).abs() < 0.01);
    let (w2, h2) = preview_size(1335., 610.);
    assert_eq!(w2, 440.);
    assert!((h2 - 440. / (1335. / 610.)).abs() < 0.01);
    let (w3, h3) = preview_size(1920., 1080.);
    assert_eq!(w3, 440.);
    assert!((h3 - 247.5).abs() < 0.01);
    assert_eq!(preview_size(200., 200.), (440., 440.));
    let (w4, h4) = preview_size(4000., 500.);
    assert_eq!(w4, 440.);
    assert!((h4 - 440. / 2.4).abs() < 0.01);
}
