//! Phase 3 workspace end to end against the fake owner (`support/fake/workspace.rs`, modelled on
//! `hermes_cli/web_routers/files.py`, `git.py`, `gateway/session_ancillary.py` and
//! `gateway/session_tui_ops.py`): the Files and Review panes over `/api/fs` and `/api/git` with
//! client-side confinement and size caps, processes, subagents, rollback, artifacts, and the typed
//! `subagent.*` / `preview.*` events. Every frame the core sends, and every RPC answer the fake
//! gives, is checked against the vendored contract.

mod support;

use hermes_core::{ArtifactKind, FsEntry, HermesError, SessionEvent};
use serde_json::{json, Value};
use support::{client_with, connected, gateway, FakeGateway, FakeOptions};
use support::fake::{FakeRepo, FakeRepoFile};

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13];

fn http_lines(fake: &FakeGateway, prefix: &str) -> Vec<String> {
    fake.with(|s| s.http.iter().map(|(l, _)| l.clone()).filter(|l| l.split_whitespace().nth(1).is_some_and(|p| p.starts_with(prefix))).collect())
}

fn seed_files(fake: &FakeGateway) {
    fake.with(|s| {
        for (path, data) in [
            ("/srv/app/src/main.rs", b"fn main() {}\n".to_vec()),
            ("/srv/app/README.md", b"# App\n".to_vec()),
            ("/srv/app/.env", b"KEY=secret\n".to_vec()),
            ("/srv/app/node_modules/x.js", b"x\n".to_vec()),
            ("/srv/app/logo.png", PNG.to_vec()),
            ("/srv/apple/other.txt", b"elsewhere\n".to_vec()),
            ("/etc/passwd", b"root:x:0:0\n".to_vec()),
        ] {
            s.files.insert(path.into(), data);
        }
        s.dirs.insert("/srv/app/empty".into());
        s.default_cwd = "/srv/app".into();
    });
}

fn names(entries: &[FsEntry]) -> Vec<(String, bool)> {
    entries.iter().map(|e| (e.name.clone(), e.is_directory)).collect()
}

/// The Files pane lists the session's folder lazily and reads files from it, with the profile
/// and the session's credential on every request; nothing outside the folder is ever asked for.
#[tokio::test]
async fn files_are_listed_and_read_inside_the_sessions_folder_only() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    seed_files(&fake);
    fake.add_session("s1", "work");
    let g = || "g1".to_owned();
    let work = || Some("work".to_owned());

    let cwd = client.fs_default_cwd(g(), work()).await.unwrap();
    assert_eq!((cwd.cwd.as_str(), cwd.branch.as_str()), ("/srv/app", "main"));

    let root = client.fs_list(g(), work(), "/srv/app".into(), "/srv/app/".into()).await.unwrap();
    assert_eq!(root.path, "/srv/app");
    // Folders first, then by name; `.env` (credentials) and `node_modules` stay hidden (`files.py:72/1000`).
    assert_eq!(names(&root.entries), vec![("empty".into(), true), ("src".into(), true), ("logo.png".into(), false), ("README.md".into(), false)]);
    assert_eq!(root.entries[1].path, "/srv/app/src", "a child is the listed folder joined with its name");
    let src = client.fs_list(g(), work(), "/srv/app".into(), "/srv/app/src".into()).await.unwrap();
    assert_eq!(names(&src.entries), vec![("main.rs".into(), false)]);
    let gone = client.fs_list(g(), work(), "/srv/app".into(), "/srv/app/missing".into()).await.unwrap();
    assert_eq!((gone.entries.len(), gone.error.as_deref()), (0, Some("ENOENT")));

    let text = client.fs_read_text(g(), work(), Some("s1".into()), "/srv/app".into(), "/srv/app/src/main.rs".into()).await.unwrap();
    assert_eq!((text.text.as_str(), text.language.as_str(), text.byte_size, text.truncated, text.binary), ("fn main() {}\n", "rust", 13, false, false));
    let image = client.fs_read_image(g(), work(), None, "/srv/app".into(), "/srv/app/logo.png".into()).await.unwrap();
    assert_eq!((image.mime_type.as_str(), image.data.as_slice()), ("image/png", PNG));
    let not_image = client.fs_read_image(g(), work(), None, "/srv/app".into(), "/srv/app/README.md".into()).await.unwrap_err();
    assert!(matches!(&not_image, HermesError::Unavailable { message } if message.contains("not an image")), "{not_image:?}");
    let secret = client.fs_read_text(g(), work(), None, "/srv/app".into(), "/srv/app/.env".into()).await.unwrap_err();
    assert!(matches!(&secret, HermesError::Rpc { code: 403, .. }), "the server's sensitive-file refusal: {secret:?}");
    // A session id the profile does not store (404 `Session not found`): read again naming none.
    let unstored = client.fs_read_text(g(), work(), Some("ghost".into()), "/srv/app".into(), "/srv/app/README.md".into()).await.unwrap();
    assert_eq!(unstored.text, "# App\n");
    let reads = http_lines(&fake, "/api/fs/read-text");
    assert!(reads[reads.len() - 2].contains("session_id=ghost") && !reads[reads.len() - 1].contains("session_id"), "{reads:?}");
    let missing = client.fs_read_text(g(), work(), Some("s1".into()), "/srv/app".into(), "/srv/app/nope.md".into()).await.unwrap_err();
    assert!(matches!(&missing, HermesError::Rpc { code: 404, message } if message == "File not found"), "{missing:?}");

    let sent = http_lines(&fake, "/api/fs/").len();
    for escape in ["/srv/app/../../etc/passwd", "/etc/passwd", "/srv/apple/other.txt", "src/main.rs", "/srv/app/a\0b"] {
        let err = client.fs_read_text(g(), work(), None, "/srv/app".into(), escape.into()).await.unwrap_err();
        assert!(matches!(err, HermesError::InvalidConfig { .. }), "{escape:?}: {err:?}");
        assert!(client.fs_list(g(), work(), "/srv/app".into(), escape.into()).await.is_err(), "{escape:?}");
    }
    assert!(client.fs_list(g(), work(), "srv/app".into(), "srv/app".into()).await.is_err(), "a relative root is refused");
    assert_eq!(http_lines(&fake, "/api/fs/").len(), sent, "refused paths never reach the gateway");

    let lines = http_lines(&fake, "/api/fs/read-text");
    assert!(lines[0].contains("path=%2Fsrv%2Fapp%2Fsrc%2Fmain.rs") && lines[0].contains("session_id=s1") && lines[0].contains("profile=work"), "{lines:?}");
    let headers = fake.with(|s| s.http.iter().filter(|(l, _)| l.contains("/api/fs/")).map(|(_, h)| h.get("x-hermes-session-token").cloned()).collect::<Vec<_>>());
    assert!(headers.iter().all(|h| h.as_deref() == Some("tkt")), "the session token rides every read: {headers:?}");
    fake.assert_contract();
}

/// P2-1 / P2-2: an encoded `..` never leaves the client, and a symlink inside the folder that
/// resolves elsewhere (the server answers the resolved `path`, `files.py:1080`) is not shown.
#[tokio::test]
async fn encoded_climbs_and_links_out_of_the_folder_are_refused() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    seed_files(&fake);
    fake.with(|s| {
        s.links.insert("/srv/app/leak.txt".into(), "/etc/passwd".into());
        s.links.insert("/srv/app/inner.md".into(), "/srv/app/README.md".into());
        s.links.insert("/srv/app/outside".into(), "/srv/apple".into());
    });
    let g = || "g1".to_owned();
    let sent = http_lines(&fake, "/api/fs/").len();
    for escape in ["/srv/app/%2e%2e/%2e%2e/etc/passwd", "/srv/app/%252e%252e/apple/other.txt", "/srv/app/a%2f..%2f..%2fetc"] {
        assert!(matches!(client.fs_read_text(g(), None, None, "/srv/app".into(), escape.into()).await, Err(HermesError::InvalidConfig { .. })), "{escape}");
        assert!(client.fs_list(g(), None, "/srv/app".into(), escape.into()).await.is_err(), "{escape}");
    }
    assert_eq!(http_lines(&fake, "/api/fs/").len(), sent, "nothing was sent");

    let leak = client.fs_read_text(g(), None, None, "/srv/app".into(), "/srv/app/leak.txt".into()).await.unwrap_err();
    assert!(matches!(&leak, HermesError::Unavailable { message } if message.contains("/etc/passwd")), "{leak:?}");
    let inner = client.fs_read_text(g(), None, None, "/srv/app".into(), "/srv/app/inner.md".into()).await.unwrap();
    assert_eq!(inner.text, "# App\n", "a link that stays inside the folder is fine");
    let folder = client.fs_read_text(g(), None, None, "/srv/app".into(), "/srv/app/outside".into()).await.unwrap_err();
    assert!(matches!(&folder, HermesError::Unavailable { message } if message.contains("link to a folder")), "{folder:?}");
}

/// N2: a link inside the folder to a same-named file elsewhere is no longer taken for the folder's
/// own file (the old "same relative tail" rule let it through), images are checked too (through a
/// `read-text` probe, since `read-data-url` names no path), and a root that is itself a link still
/// reads: its listing names where it resolves (`files.py:1008/1023`).
#[tokio::test]
async fn links_to_same_named_files_elsewhere_and_image_links_are_refused() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    seed_files(&fake);
    fake.with(|s| {
        s.files.insert("/home/u/shared/config.toml".into(), b"token = 1\n".to_vec());
        s.files.insert("/home/u/shared/logo.png".into(), PNG.to_vec());
        s.links.insert("/srv/app/config.toml".into(), "/home/u/shared/config.toml".into());
        s.links.insert("/srv/app/img/logo.png".into(), "/home/u/shared/logo.png".into());
        s.dirs.insert("/srv/app/img".into());
        s.links.insert("/srv/linked".into(), "/srv/app".into());
        s.links.insert("/srv/app/sub".into(), "/etc".into());
    });
    let g = || "g1".to_owned();

    let same_name = client.fs_read_text(g(), None, None, "/srv/app".into(), "/srv/app/config.toml".into()).await.unwrap_err();
    assert!(matches!(&same_name, HermesError::Unavailable { message } if message.contains("/home/u/shared/config.toml")), "{same_name:?}");
    let through_folder = client.fs_read_text(g(), None, None, "/srv/app".into(), "/srv/app/sub/passwd".into()).await.unwrap_err();
    assert!(matches!(&through_folder, HermesError::Unavailable { .. }), "a folder link out of the root: {through_folder:?}");

    let data_urls = http_lines(&fake, "/api/fs/read-data-url").len();
    let image = client.fs_read_image(g(), None, None, "/srv/app".into(), "/srv/app/img/logo.png".into()).await.unwrap_err();
    assert!(matches!(&image, HermesError::Unavailable { message } if message.contains("/home/u/shared/logo.png")), "{image:?}");
    assert_eq!(http_lines(&fake, "/api/fs/read-data-url").len(), data_urls, "the image bytes were never fetched");

    // A root that is a link: every file resolves under `/srv/app`, which its listing names.
    let readme = client.fs_read_text(g(), None, None, "/srv/linked".into(), "/srv/linked/README.md".into()).await.unwrap();
    assert_eq!(readme.text, "# App\n");
    let logo = client.fs_read_image(g(), None, None, "/srv/linked".into(), "/srv/linked/logo.png".into()).await.unwrap();
    assert_eq!(logo.data, PNG);
    let shared = client.fs_read_text(g(), None, None, "/srv/linked".into(), "/srv/linked/config.toml".into()).await.unwrap_err();
    assert!(matches!(&shared, HermesError::Unavailable { .. }), "still out of the linked root's real folder: {shared:?}");
    fake.assert_contract();
}

/// N2 remainder: the same-name exception is for a session's sandbox only, not for any folder
/// spelled `/root/...`. On a root-run gateway `/root/proj` is a host folder (its listing names it
/// as itself), so `/root/proj/config.toml → /root/secrets/config.toml` is a link and refused; a
/// docker session's `/workspace` (absent on the host, `ENOENT`) read with its session id is served
/// from the sandbox mount and shown.
#[tokio::test]
async fn the_sandbox_exception_needs_a_session_read_of_a_folder_the_host_does_not_have() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    fake.add_session("s2", "default");
    fake.with(|s| {
        s.files.insert("/root/proj/a.txt".into(), b"a\n".to_vec());
        s.files.insert("/root/secrets/config.toml".into(), b"token = 1\n".to_vec());
        s.links.insert("/root/proj/config.toml".into(), "/root/secrets/config.toml".into());
        // The default sandbox storage: `{HERMES_HOME}/sandboxes/docker/<name>` (`web_server_files.py:172-178`).
        s.files.insert("/home/ana/.hermes/sandboxes/docker/s2/src/main.rs".into(), b"fn main() {}\n".to_vec());
        s.sandboxes.insert("s2".into(), "/home/ana/.hermes/sandboxes/docker/s2".into());
    });
    let g = || "g1".to_owned();
    let vps = client.fs_read_text(g(), None, Some("s1".into()), "/root/proj".into(), "/root/proj/config.toml".into()).await.unwrap_err();
    assert!(matches!(&vps, HermesError::Unavailable { message } if message.contains("/root/secrets/config.toml")), "{vps:?}");

    let sandboxed = client.fs_read_text(g(), None, Some("s2".into()), "/workspace".into(), "/workspace/src/main.rs".into()).await.unwrap();
    assert_eq!(sandboxed.text, "fn main() {}\n", "the session's sandbox mount keeps the relative tail");
    fake.assert_contract();
}

/// Final-review P2: the folder as the session spelled it (`/root/proj/`, `/root//proj`) is
/// normalised before it is compared with the listing's resolved prefix, so the host-folder rule
/// still holds and the same-name link stays refused.
#[tokio::test]
async fn a_folder_spelled_with_a_trailing_or_doubled_slash_is_still_a_host_folder() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    fake.with(|s| {
        s.files.insert("/root/proj/a.txt".into(), b"a\n".to_vec());
        s.files.insert("/root/secrets/config.toml".into(), b"token = 1\n".to_vec());
        s.links.insert("/root/proj/config.toml".into(), "/root/secrets/config.toml".into());
    });
    for root in ["/root/proj/", "/root//proj"] {
        let err = client.fs_read_text("g1".into(), None, Some("s1".into()), root.into(), "/root/proj/config.toml".into()).await.unwrap_err();
        assert!(matches!(&err, HermesError::Unavailable { message } if message.contains("/root/secrets/config.toml")), "{root}: {err:?}");
    }
}

/// Final-review P2: inside a real sandbox the matching tail is not enough. A link the agent
/// planted there (`/workspace/id_rsa → /home/u/.ssh/id_rsa`) resolves out of the profile's
/// sandbox storage (`{HERMES_HOME}/sandboxes/docker`, HERMES_HOME = the profile's `path` in
/// `profiles.list`) and is refused, text and image alike.
#[tokio::test]
async fn a_link_planted_in_a_sandbox_to_a_host_file_is_refused() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("s2", "default");
    fake.with(|s| {
        s.files.insert("/home/u/.ssh/id_rsa".into(), b"-----BEGIN KEY-----\n".to_vec());
        s.files.insert("/home/u/pics/logo.png".into(), PNG.to_vec());
        s.files.insert("/home/ana/.hermes/sandboxes/docker/s2/ok.txt".into(), b"ok\n".to_vec());
        s.links.insert("/home/ana/.hermes/sandboxes/docker/s2/id_rsa".into(), "/home/u/.ssh/id_rsa".into());
        s.links.insert("/home/ana/.hermes/sandboxes/docker/s2/logo.png".into(), "/home/u/pics/logo.png".into());
        s.sandboxes.insert("s2".into(), "/home/ana/.hermes/sandboxes/docker/s2".into());
    });
    let g = || "g1".to_owned();
    let key = client.fs_read_text(g(), None, Some("s2".into()), "/workspace".into(), "/workspace/id_rsa".into()).await.unwrap_err();
    assert!(matches!(&key, HermesError::Unavailable { message } if message.contains("/home/u/.ssh/id_rsa")), "{key:?}");
    let data_urls = fake.with(|s| s.http.iter().filter(|(l, _)| l.contains("/api/fs/read-data-url")).count());
    let image = client.fs_read_image(g(), None, Some("s2".into()), "/workspace".into(), "/workspace/logo.png".into()).await.unwrap_err();
    assert!(matches!(&image, HermesError::Unavailable { .. }), "{image:?}");
    assert_eq!(fake.with(|s| s.http.iter().filter(|(l, _)| l.contains("/api/fs/read-data-url")).count()), data_urls);
    let ok = client.fs_read_text(g(), Some("default".into()), Some("s2".into()), "/workspace".into(), "/workspace/ok.txt".into()).await.unwrap();
    assert_eq!(ok.text, "ok\n", "a file in the sandbox storage itself still reads");
    fake.assert_contract();
}

/// `read-text` returns at most 512 KB (`files.py:126`); an answer bigger than the client's own
/// cap for a route is refused instead of buffered.
#[tokio::test]
async fn reads_follow_the_servers_preview_cap_and_oversized_answers_are_refused() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.with(|s| {
        s.files.insert("/w/big.txt".into(), vec![b'a'; 600 * 1024]);
        s.files.insert("/w/blob.bin".into(), vec![0u8, 1, 2, 3, 0]);
    });
    let big = client.fs_read_text("g1".into(), None, None, "/w".into(), "/w/big.txt".into()).await.unwrap();
    assert_eq!((big.text.len(), big.byte_size, big.truncated), (512 * 1024, 600 * 1024, true));
    let blob = client.fs_read_text("g1".into(), None, None, "/w".into(), "/w/blob.bin".into()).await.unwrap();
    assert!(blob.binary);

    fake.with(|s| s.rest_padding = 5 * 1024 * 1024);
    let err = client.fs_read_text("g1".into(), None, None, "/w".into(), "/w/big.txt".into()).await.unwrap_err();
    assert!(matches!(&err, HermesError::Unavailable { message } if message.contains("larger than 4 MB")), "{err:?}");
    let listing = client.fs_list("g1".into(), None, "/w".into(), "/w".into()).await;
    assert!(listing.is_ok(), "a 5 MB listing is still under its 8 MB cap");
    fake.with(|s| s.rest_padding = 9 * 1024 * 1024);
    assert!(client.fs_list("g1".into(), None, "/w".into(), "/w".into()).await.is_err());
}

/// A download streams `/api/fs/download` to the file the user picked: a file over the 16 MB that
/// `read-data-url` refuses (413 "File too large") is saved whole. A failed download leaves no
/// file and keeps one already there; an unstored session id is read again without it; under a
/// folder root a link out of it is refused before any byte is fetched.
#[tokio::test]
async fn downloads_stream_any_size_to_the_chosen_file() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    seed_files(&fake);
    fake.add_session("s1", "default");
    let big = vec![b'a'; 17 * 1024 * 1024];
    fake.with(|s| {
        s.files.insert("/home/u/out/video.txt".into(), big.clone());
        s.links.insert("/srv/app/leak.txt".into(), "/etc/passwd".into());
    });
    let g = || "g1".to_owned();
    let dir = std::env::temp_dir().join(format!("hermes-download-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dest = dir.join("video.txt");

    let refused = client.fs_read_file(g(), None, None, "/".into(), "/home/u/out/video.txt".into()).await.unwrap_err();
    assert!(matches!(&refused, HermesError::Rpc { code: 413, .. }), "the old read's cap: {refused:?}");

    let probes = http_lines(&fake, "/api/fs/read-text").len();
    let written = client
        .fs_download(g(), None, Some("s1".into()), "/".into(), "/home/u/out/video.txt".into(), dest.to_string_lossy().into_owned())
        .await
        .unwrap();
    assert_eq!(written, big.len() as u64);
    assert_eq!(std::fs::read(&dest).unwrap(), big);
    let downloads = http_lines(&fake, "/api/fs/download");
    assert!(downloads[0].contains("path=%2Fhome%2Fu%2Fout%2Fvideo.txt") && downloads[0].contains("session_id=s1"), "{downloads:?}");
    assert_eq!(http_lines(&fake, "/api/fs/read-text").len(), probes, "under `/` nothing needs resolving first");

    let unstored = client
        .fs_download(g(), None, Some("ghost".into()), "/".into(), "/srv/app/README.md".into(), dir.join("README.md").to_string_lossy().into_owned())
        .await
        .unwrap();
    assert_eq!((unstored, std::fs::read(dir.join("README.md")).unwrap()), (6, b"# App\n".to_vec()));

    std::fs::write(dir.join("keep.md"), b"mine").unwrap();
    let missing = client
        .fs_download(g(), None, None, "/".into(), "/srv/app/nope.md".into(), dir.join("keep.md").to_string_lossy().into_owned())
        .await
        .unwrap_err();
    assert!(matches!(&missing, HermesError::Rpc { code: 404, .. }), "{missing:?}");
    assert_eq!(std::fs::read(dir.join("keep.md")).unwrap(), b"mine", "a failed download keeps the file it would replace");

    let before = http_lines(&fake, "/api/fs/download").len();
    let leak = client
        .fs_download(g(), None, None, "/srv/app".into(), "/srv/app/leak.txt".into(), dir.join("leak.txt").to_string_lossy().into_owned())
        .await
        .unwrap_err();
    assert!(matches!(&leak, HermesError::Unavailable { message } if message.contains("/etc/passwd")), "{leak:?}");
    assert_eq!(http_lines(&fake, "/api/fs/download").len(), before, "the link's bytes were never fetched");
    assert!(!dir.join("leak.txt").exists());

    let leftovers: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
    assert_eq!(leftovers.len(), 3, "no partial files left behind: {leftovers:?}");
    std::fs::remove_dir_all(&dir).unwrap();
    fake.assert_contract();
}

fn seed_repo(fake: &FakeGateway) {
    let file = |path: &str, status: &str, staged: bool, diff: &str| FakeRepoFile {
        path: path.into(), status: status.into(), staged, added: 2, removed: 1, diff: diff.into(),
    };
    fake.with(|s| {
        s.repo = Some(FakeRepo {
            root: "/srv/app".into(),
            branch: "feature".into(),
            files: vec![
                file("src/main.rs", "M", false, "diff --git a/src/main.rs b/src/main.rs\n@@ -1 +1 @@\n-old\n+new\n"),
                file("notes.txt", "?", false, "diff --git a/notes.txt b/notes.txt\nnew file mode 100644\n@@ -0,0 +1 @@\n+hi\n"),
                file("lib.rs", "A", true, "diff --git a/lib.rs b/lib.rs\n@@ -0,0 +1 @@\n+pub fn x() {}\n"),
            ],
        });
    });
}

/// The Review pane reads git through the gateway (`/api/git`), and its write actions post the
/// owner's `GitFileBody` (`{path, file}`; `file: null` for every change).
#[tokio::test]
async fn review_reads_status_lists_and_diffs_and_posts_the_owners_write_bodies() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    seed_repo(&fake);
    let g = || "g1".to_owned();

    let status = client.git_status(g(), None, "/srv/app".into()).await.unwrap().expect("a repository");
    assert_eq!((status.branch.as_deref(), status.changed, status.staged, status.untracked), (Some("feature"), 3, 1, 1));
    assert_eq!(client.git_status(g(), None, "/tmp/not-a-repo".into()).await.unwrap(), None);
    assert_eq!(client.fs_git_root(g(), None, "/srv/app/src".into()).await.unwrap().as_deref(), Some("/srv/app"));

    let list = client.git_review_list(g(), None, "/srv/app".into(), "uncommitted".into()).await.unwrap();
    let rows: Vec<(&str, &str, bool)> = list.files.iter().map(|f| (f.path.as_str(), f.status.as_str(), f.staged)).collect();
    assert_eq!(rows, vec![("lib.rs", "A", true), ("notes.txt", "?", false), ("src/main.rs", "M", false)]);
    assert_eq!(list.base, None);
    assert_eq!(client.git_review_list(g(), None, "/srv/app".into(), "branch".into()).await.unwrap().base.as_deref(), Some("abc1234"));
    assert!(client.git_review_list(g(), None, "/srv/app".into(), "lastTurn".into()).await.is_err(), "lastTurn needs a turn base the app does not capture");

    let staged = client.git_review_diff(g(), None, "/srv/app".into(), "lib.rs".into(), "uncommitted".into(), true).await.unwrap();
    assert!(staged.contains("+pub fn x() {}"));
    let worktree = client.git_review_diff(g(), None, "/srv/app".into(), "src/main.rs".into(), "uncommitted".into(), false).await.unwrap();
    let lines = hermes_core::parse_unified_diff(worktree);
    assert_eq!(lines.iter().filter(|l| l.kind == hermes_core::DiffLineKind::Added).count(), 1);
    for escape in ["../secrets", "/etc/passwd", "src/../../x"] {
        let err = client.git_review_diff(g(), None, "/srv/app".into(), escape.into(), "uncommitted".into(), false).await.unwrap_err();
        assert!(matches!(err, HermesError::InvalidConfig { .. }), "{escape}");
    }
    let diff_line = http_lines(&fake, "/api/git/review/diff")[0].clone();
    assert!(diff_line.contains("file=lib.rs") && diff_line.contains("staged=true") && diff_line.contains("scope=uncommitted"), "{diff_line}");

    client.git_stage(g(), None, "/srv/app".into(), Some("src/main.rs".into())).await.unwrap();
    client.git_unstage(g(), None, "/srv/app".into(), Some("lib.rs".into())).await.unwrap();
    client.git_revert(g(), None, "/srv/app".into(), None).await.unwrap();
    assert!(client.git_revert(g(), None, "/srv/app".into(), Some("../x".into())).await.is_err());
    let ops = fake.with(|s| s.git_ops.clone());
    assert_eq!(ops, vec![
        ("/api/git/review/stage".to_owned(), json!({"path": "/srv/app", "file": "src/main.rs"})),
        ("/api/git/review/unstage".to_owned(), json!({"path": "/srv/app", "file": "lib.rs"})),
        ("/api/git/review/revert".to_owned(), json!({"path": "/srv/app", "file": null})),
    ]);
    assert!(fake.with(|s| s.repo.as_ref().unwrap().files.is_empty()), "revert of every change discards them all");
    fake.assert_contract();
}

/// P1-1 (server behaviour the app must follow): git names files relative to the repository root
/// (`web_git.py:81/116`), and the routes read `file` relative to the `path` sent (`git.py:136`
/// `_fs_path(file, cwd=cwd)`). From a subfolder the same name means another file; from the root
/// (`/api/fs/git-root`) it is the right one.
#[tokio::test]
async fn git_files_resolve_against_the_path_sent_so_the_repository_root_must_be_sent() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    seed_repo(&fake);
    let g = || "g1".to_owned();
    assert_eq!(client.fs_git_root(g(), None, "/srv/app/pkg".into()).await.unwrap().as_deref(), Some("/srv/app"));
    let from_sub = client.git_review_diff(g(), None, "/srv/app/pkg".into(), "src/main.rs".into(), "uncommitted".into(), false).await.unwrap();
    assert_eq!(from_sub, "", "pkg/src/main.rs is not the changed file");
    let from_root = client.git_review_diff(g(), None, "/srv/app".into(), "src/main.rs".into(), "uncommitted".into(), false).await.unwrap();
    assert!(from_root.contains("+new"));
    client.git_revert(g(), None, "/srv/app/pkg".into(), None).await.unwrap();
    assert_eq!(fake.with(|s| s.repo.as_ref().unwrap().files.len()), 3, "revert-all from a subfolder touches only that subfolder");
}

/// A ticket credential gives REST nothing: Files and Review say so and send nothing.
#[tokio::test]
async fn files_and_review_need_a_rest_credential() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let mut ticketed = gateway("t1", &fake.endpoint(), Some("tkt"));
    ticketed.credential_kind = "ticket".into();
    let (client, _) = client_with(&[ticketed]);
    client.connect("t1".into()).await.unwrap();
    let err = client.fs_list("t1".into(), None, "/srv".into(), "/srv".into()).await.unwrap_err();
    assert!(matches!(&err, HermesError::Unavailable { message } if message.contains("ticket")), "{err:?}");
    assert!(client.git_status("t1".into(), None, "/srv".into()).await.is_err());
    assert!(http_lines(&fake, "/api/").is_empty());
}

fn process(id: &str, status: &str) -> Value {
    json!({"session_id": id, "command": format!("npm run {id}"), "status": status, "exit_code": if status == "running" { Value::Null } else { json!(0) },
        "started_epoch": 1700000000.5, "exited_at": if status == "running" { Value::Null } else { json!(1700000100.0) },
        "completion_reason": if status == "running" { Value::Null } else { json!("exited") }, "output_tail": format!("{id} output\n")})
}

/// Processes: the owner's projection of this session's background processes, a per-process
/// kill, and Stop All (`process.stop`), each only for a session the socket has attached.
#[tokio::test]
async fn processes_are_listed_killed_and_stopped_through_the_owner() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    fake.add_session("s2", "default");
    fake.with(|s| {
        s.processes.insert("s1".into(), vec![process("p1", "running"), process("p2", "running"), process("p3", "exited")]);
    });
    let g = || "g1".to_owned();

    let cold = client.process_list(g(), "s2".into(), None).await.unwrap_err();
    assert!(matches!(&cold, HermesError::Refused { reason, .. } if reason == "not_found"), "an unopened session is not live: {cold:?}");

    client.resume_session(g(), "s1".into(), None, false).await.unwrap();
    let rows = client.process_list(g(), "s1".into(), None).await.unwrap();
    let ids: Vec<(&str, &str)> = rows.iter().map(|r| (r.process_id.as_str(), r.status.as_str())).collect();
    assert_eq!(ids, vec![("p1", "running"), ("p2", "running"), ("p3", "exited")]);
    assert_eq!((rows[0].command.as_str(), rows[0].output_tail.as_str(), rows[0].started_epoch), ("npm run p1", "p1 output\n", Some(1700000000.5)));
    assert_eq!(rows[2].exit_code, Some(0));

    let killed = client.process_kill(g(), "s1".into(), None, "p1".into()).await.unwrap();
    assert_eq!(killed.status, "killed");
    let foreign = client.process_kill(g(), "s1".into(), None, "p9".into()).await.unwrap_err();
    assert!(matches!(&foreign, HermesError::Refused { reason, .. } if reason == "process_not_found"), "{foreign:?}");
    assert!(client.process_kill(g(), "s1".into(), None, " ".into()).await.is_err(), "an empty id is refused before sending");
    let stopped = client.process_stop_all(g(), "s1".into(), None).await.unwrap();
    assert_eq!((stopped.killed, stopped.delegations), (1, 0), "only p2 was still running");

    assert_eq!(fake.requests("process.kill")[0], json!({"session_id": "s1", "process_id": "p1"}));
    assert_eq!(fake.requests("process.kill").len(), 2);
    fake.assert_contract();
}

fn child(id: &str, accepting: bool) -> Value {
    json!({"subagent_id": id, "parent_id": null, "depth": 0, "goal": format!("goal {id}"), "delegation_id": "d1", "model": "m",
        "started_at": 1700000000.0, "status": "running", "tool_count": 3, "last_tool": "read_file", "accepting_steer": accepting,
        "child_session_id": format!("child-{id}")})
}

/// Subagents: the roster, a child's transcript tail, steer and stop; and the typed live events
/// (`subagent.*`, `preview.*`) that drive the status stack and the Preview pane.
#[tokio::test]
async fn subagents_are_listed_tailed_steered_and_stopped_and_their_events_are_typed() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    fake.with(|s| {
        s.subagents.insert("s1".into(), vec![child("a", true), child("b", false)]);
        s.subagent_tails.insert("a".into(), "x".repeat(20_000));
    });
    let g = || "g1".to_owned();
    client.resume_session(g(), "s1".into(), None, false).await.unwrap();

    let roster = client.subagent_list(g(), "s1".into(), None).await.unwrap();
    let rows: Vec<(&str, &str, bool, Option<&str>)> =
        roster.subagents.iter().map(|r| (r.subagent_id.as_str(), r.status.as_str(), r.accepting_steer, r.child_session_id.as_deref())).collect();
    assert_eq!(rows, vec![("a", "running", true, Some("child-a")), ("b", "running", false, Some("child-b"))]);
    assert_eq!((roster.subagents[0].tool_count, roster.subagents[0].last_tool.as_deref()), (Some(3), Some("read_file")));

    let tail = client.subagent_tail(g(), "s1".into(), None, "a".into()).await.unwrap();
    assert_eq!((tail.available, tail.text.len(), tail.truncated), (true, 16384, true), "the owner's 16 KB tail");
    let none = client.subagent_tail(g(), "s1".into(), None, "b".into()).await.unwrap();
    assert!(!none.available);

    assert_eq!(client.subagent_steer(g(), "s1".into(), None, "a".into(), " focus on tests ".into()).await.unwrap(), "queued");
    assert_eq!(client.subagent_steer(g(), "s1".into(), None, "b".into(), "x".into()).await.unwrap(), "rejected");
    assert!(client.subagent_steer(g(), "s1".into(), None, "a".into(), "  ".into()).await.is_err());
    assert!(client.subagent_interrupt(g(), "s1".into(), None, "a".into()).await.unwrap());
    assert!(!client.subagent_interrupt(g(), "s1".into(), None, "zz".into()).await.unwrap());
    assert_eq!(fake.requests("subagent.steer")[0]["text"], "focus on tests");

    fake.publish("s1", "subagent.start", json!({"goal": "goal a", "task_count": 1, "task_index": 0, "subagent_id": "a", "status": "running"}));
    fake.publish("s1", "subagent.tool", json!({"goal": "goal a", "task_count": 1, "task_index": 0, "subagent_id": "a", "tool_name": "write_file", "tool_preview": "src/x.rs"}));
    fake.publish("s1", "subagent.complete", json!({"goal": "goal a", "task_count": 1, "task_index": 0, "subagent_id": "a", "status": "completed", "summary": "done", "duration_seconds": 4.5}));
    fake.publish("s1", "preview.open", json!({"url": "http://localhost:5173", "label": "Dev server"}));
    fake.publish("s1", "preview.close", json!({"url": ""}));
    recorder.wait("the preview close", |all| all.iter().any(|h| matches!(h, support::Heard::Session(_, _, SessionEvent::PreviewClose { .. })))).await;
    let events = recorder.session("g1", "s1");
    let subagents: Vec<(String, Option<String>)> = events
        .iter()
        .filter_map(|e| match e {
            SessionEvent::Subagent { event_type, update } => Some((event_type.clone(), update.status.clone().or(update.tool_name.clone()))),
            _ => None,
        })
        .collect();
    assert_eq!(subagents, vec![
        ("subagent.start".to_owned(), Some("running".to_owned())),
        ("subagent.tool".to_owned(), Some("write_file".to_owned())),
        ("subagent.complete".to_owned(), Some("completed".to_owned())),
    ]);
    assert!(events.contains(&SessionEvent::PreviewOpen { url: "http://localhost:5173".into(), label: "Dev server".into() }));
    fake.assert_contract();
}

fn checkpoint(hash: &str, message: &str, diff: &str) -> Value {
    json!({"hash": hash, "timestamp": "2026-11-10T10:00:00", "message": message, "_diff": diff, "_stat": " a.txt | 2 +-",
        "_files": ["a.txt"], "_user_edits": ["notes.md"]})
}

/// Rollback: checkpoints, a checkpoint's diff (cut at 4 000 chars by the owner), a file restore
/// (allowed mid-turn) and a whole-tree restore (refused mid-turn, `session_busy`; it also rewinds
/// the newest user turn, `history_removed`). `all` rides only when set.
#[tokio::test]
async fn rollback_lists_diffs_and_restores_under_the_owners_fence() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    fake.with(|s| {
        s.checkpoints.insert("s1".into(), vec![checkpoint("abcdef1234", "before edit", &"+line\n".repeat(1000)), checkpoint("1234abcd", "first", "")]);
        let session = s.sessions.get_mut("s1").unwrap();
        session.push_message("user", "make a change");
        session.push_message("assistant", "changed");
    });
    let g = || "g1".to_owned();
    client.resume_session(g(), "s1".into(), None, false).await.unwrap();

    let listing = client.rollback_list(g(), "s1".into(), None).await.unwrap();
    assert!(listing.enabled);
    assert_eq!(listing.checkpoints.iter().map(|c| c.hash.as_str()).collect::<Vec<_>>(), vec!["abcdef1234", "1234abcd"]);
    let diff = client.rollback_diff(g(), "s1".into(), None, "abcdef".into()).await.unwrap();
    assert_eq!((diff.diff.len(), diff.stat.as_str()), (4000, " a.txt | 2 +-"));
    let bad = client.rollback_diff(g(), "s1".into(), None, "nope00".into()).await.unwrap_err();
    assert!(matches!(&bad, HermesError::Refused { reason, .. } if reason == "invalid_checkpoint"), "{bad:?}");
    assert!(client.rollback_diff(g(), "s1".into(), None, "ab cd".into()).await.is_err(), "refused before sending");

    fake.with(|s| s.sessions.get_mut("s1").unwrap().running = true);
    let busy = client.rollback_restore(g(), "s1".into(), None, "abcdef".into(), None, false).await.unwrap_err();
    assert!(matches!(&busy, HermesError::Refused { reason, .. } if reason == "session_busy"), "{busy:?}");
    let file = client.rollback_restore(g(), "s1".into(), None, "abcdef".into(), Some("a.txt".into()), false).await.unwrap();
    assert_eq!((file.success, file.file.as_deref(), file.history_removed), (true, Some("a.txt"), None));
    assert!(client.rollback_restore(g(), "s1".into(), None, "abcdef".into(), Some("../x".into()), false).await.is_err());

    fake.with(|s| s.sessions.get_mut("s1").unwrap().running = false);
    let whole = client.rollback_restore(g(), "s1".into(), None, "abcdef".into(), None, false).await.unwrap();
    assert_eq!((whole.success, whole.restored_to.as_deref(), whole.history_removed), (true, Some("abcdef12"), Some(1)));
    assert_eq!((whole.restored_files.clone(), whole.skipped_user_edits.clone()), (vec!["a.txt".to_owned()], vec!["notes.md".to_owned()]));
    assert!(fake.with(|s| s.sessions["s1"].messages.is_empty()), "the newest user turn was rewound");
    let all = client.rollback_restore(g(), "s1".into(), None, "1234abcd".into(), None, true).await.unwrap();
    assert!(all.skipped_user_edits.is_empty(), "`all` restores the user's own edits too");
    let missing = client.rollback_restore(g(), "s1".into(), None, "fff000".into(), None, false).await.unwrap();
    assert!(!missing.success && missing.error.is_some());

    let restores: Vec<Value> = fake.requests("rollback.restore");
    assert_eq!(restores[0], json!({"session_id": "s1", "hash": "abcdef"}));
    assert_eq!(restores[1], json!({"session_id": "s1", "hash": "abcdef", "file_path": "a.txt"}));
    assert_eq!(restores[3], json!({"session_id": "s1", "hash": "1234abcd", "all": true}));

    let session = client.rollback_session_diff(g(), "s1".into(), None).await.unwrap();
    assert!(session.enabled && session.success && session.diff_lines == 6);
    fake.with(|s| s.checkpoints_disabled = true);
    assert!(!client.rollback_list(g(), "s1".into(), None).await.unwrap().enabled);
    assert!(!client.rollback_session_diff(g(), "s1".into(), None).await.unwrap().enabled);
    fake.assert_contract();
}

/// Artifacts: scanned from the REST transcript pages oldest first (`inline_images=false`, as
/// desktop's `collectArtifactsForSession` does), or from `session.transcript` when the gateway's
/// credential gives REST nothing (stopping on a short page even when `next_cursor` is returned).
#[tokio::test]
async fn artifacts_are_scanned_from_rest_pages_or_the_socket_transcript() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let token = gateway("g1", &fake.endpoint(), Some("tkt"));
    let mut ticketed = gateway("t1", &fake.endpoint(), Some("tkt"));
    ticketed.credential_kind = "ticket".into();
    let (client, _) = client_with(&[token, ticketed]);
    client.connect("g1".into()).await.unwrap();
    fake.add_session("s1", "default");
    fake.with(|s| {
        let session = s.sessions.get_mut("s1").unwrap();
        session.push_message("assistant", "Rendered MEDIA:/srv/out/chart.png");
        for i in 0..130 {
            session.push_message("user", &format!("message {i}"));
        }
        session.messages.push(json!({"role": "tool", "tool_name": "write_file", "content": "{\"saved_to\": \"/srv/out/report.pdf\"}",
            "row_id": 999, "timestamp": 5000.0}));
        // A stored image the REST route inlines as a `data:` URL unless `inline_images=false`.
        session.messages.push(json!({"role": "assistant", "content": "here it is", "_inline_image": "data:image/png;base64,AAAA",
            "row_id": 1000, "timestamp": 5001.0}));
    });

    let scan = client.session_artifacts("g1".into(), "s1".into(), None).await.unwrap();
    let found: Vec<(ArtifactKind, &str)> = scan.artifacts.iter().map(|a| (a.kind, a.value.as_str())).collect();
    assert_eq!(found, vec![(ArtifactKind::File, "/srv/out/report.pdf"), (ArtifactKind::Image, "/srv/out/chart.png")],
        "newest first; no inline image bytes");
    assert_eq!((scan.scanned_messages, scan.complete), (133, true));
    let pages = http_lines(&fake, "/api/sessions/s1/messages");
    assert_eq!(pages.len(), 2, "{pages:?}");
    assert!(pages[1].contains("offset=100") && pages[1].contains("order=oldest") && pages[1].contains("inline_images=false"));

    client.connect("t1".into()).await.unwrap();
    let socket = client.session_artifacts("t1".into(), "s1".into(), None).await.unwrap();
    assert_eq!(socket.artifacts.len(), 2);
    assert!(socket.complete, "the empty page after the last one ends the socket scan");
    assert_eq!(http_lines(&fake, "/api/sessions/s1/messages").len(), 2, "the ticket gateway read the socket transcript");
    assert_eq!(fake.requests("session.transcript").len(), 3, "100 + 33 rows, then the empty page that says caught up");
    fake.assert_contract();
}

/// N1: a `session.transcript` page is also cut at 2 MiB of JSON (`session_stored_reads.py:44`), so a
/// short page is not the end; and a `reset` answer (the transcript changed under the cursor) is
/// the first page again, so the scan starts over once rather than double-count or skip rows.
#[tokio::test]
async fn the_socket_artifact_scan_reads_past_byte_capped_pages_and_restarts_on_reset() {
    let fake = FakeGateway::start(FakeOptions::default()).await;
    let mut ticketed = gateway("t1", &fake.endpoint(), Some("tkt"));
    ticketed.credential_kind = "ticket".into();
    let (client, _) = client_with(&[ticketed]);
    client.connect("t1".into()).await.unwrap();
    fake.add_session("s1", "default");
    fake.with(|s| {
        let session = s.sessions.get_mut("s1").unwrap();
        for i in 0..40 {
            session.push_message("user", &format!("{i}: {}", "x".repeat(1000)));
        }
        session.push_message("assistant", "Rendered MEDIA:/srv/out/late.png");
        // Ten big rows per page instead of a hundred.
        s.transcript_page_bytes = 10 * 1100;
    });

    let scan = client.session_artifacts("t1".into(), "s1".into(), None).await.unwrap();
    assert_eq!(scan.artifacts.iter().map(|a| a.value.as_str()).collect::<Vec<_>>(), vec!["/srv/out/late.png"],
        "the artifact on the fifth page is found (the old scan stopped after the first short page)");
    assert_eq!((scan.scanned_messages, scan.complete), (41, true));
    let pages = fake.requests("session.transcript");
    assert!(pages.len() >= 5, "{}", pages.len());
    assert!(pages.iter().all(|p| p["order"] == "oldest"));

    fake.with(|s| s.transcript_resets = 1);
    let again = client.session_artifacts("t1".into(), "s1".into(), None).await.unwrap();
    assert_eq!((again.scanned_messages, again.complete, again.artifacts.len()), (41, true, 1), "one reset: started over, nothing counted twice");

    fake.with(|s| s.transcript_resets = 2);
    let unsettled = client.session_artifacts("t1".into(), "s1".into(), None).await.unwrap();
    assert!(!unsettled.complete, "a transcript that keeps changing is reported incomplete");
    fake.assert_contract();
}

/// Batch 9 Slice 1: `subagent.roster` aggregates active children and running background processes
/// across unattached sessions and scopes by profile; `agent.terminal.output` / `terminal.close`
/// arrive typed; an older gateway (`-32601`) maps to `HermesError::Unavailable`.
#[tokio::test]
async fn global_agent_roster_scopes_by_profile_and_terminal_events_stream_live() {
    let (fake, client, recorder) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    fake.add_session("s2", "work");
    let child = |id: &str, status: &str| {
        json!({"subagent_id": id, "parent_id": null, "depth": 0, "goal": format!("goal {id}"),
               "delegation_id": "d1", "model": "m", "started_at": 100.0, "status": status,
               "child_session_id": format!("c-{id}"), "accepting_steer": status == "running",
               "tool_count": 1, "last_tool": "read_file"})
    };
    fake.with(|s| {
        s.subagents.insert("s1".into(), vec![child("a", "running"), child("b", "completed")]);
        s.subagents.insert("s2".into(), vec![child("c", "queued")]);
        s.processes.insert(
            "s1".into(),
            vec![json!({"session_id": "p1", "command": "cargo test", "pid": 11, "status": "running", "runtime_seconds": 1.0, "output_tail": ""})],
        );
    });

    // Global roster needs no attached session.
    let all = client.subagent_global_roster("g1".into(), None).await.unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!((all[0].session_id.as_str(), all[0].subagents, all[0].background), ("s1", 1, 1));
    assert_eq!((all[1].session_id.as_str(), all[1].subagents, all[1].background), ("s2", 1, 0));

    let work_only = client.subagent_global_roster("g1".into(), Some("work".into())).await.unwrap();
    assert_eq!(work_only.len(), 1);
    assert_eq!((work_only[0].session_id.as_str(), work_only[0].subagents, work_only[0].background), ("s2", 1, 0));

    // Attach s1 and stream terminal chunks + close.
    client.resume_session("g1".into(), "s1".into(), None, false).await.unwrap();
    fake.publish("s1", "agent.terminal.output", json!({"process_id": "p1", "chunk": "line 1\r\n"}));
    fake.publish("s1", "terminal.close", json!({"process_id": "p1"}));
    recorder
        .wait("terminal close", |all| {
            all.iter().any(|h| matches!(h, support::Heard::Session(_, _, SessionEvent::TerminalClose { .. })))
        })
        .await;
    let events = recorder.session("g1", "s1");
    assert!(events.contains(&SessionEvent::AgentTerminalOutput { process_id: "p1".into(), chunk: "line 1\r\n".into() }));
    assert!(events.contains(&SessionEvent::TerminalClose { process_id: "p1".into() }));
    fake.assert_contract();

    // Older gateway without `subagent.roster` answers -32601 -> Unavailable.
    let mut old_opts = FakeOptions::default();
    old_opts.refuse.insert("subagent.roster".into(), (-32601, "unknown method: subagent.roster".into(), json!(null)));
    let (old_fake, old_client, _) = connected(old_opts).await;
    let err = old_client.subagent_global_roster("g1".into(), None).await.unwrap_err();
    assert!(matches!(&err, HermesError::Unavailable { message } if message.contains("too old")), "{err:?}");
    old_fake.assert_contract();
}

/// Batch 9 Slice 2: confined UTF-8 file writing (`/api/fs/write-text`) and Git ship routes
/// (`ship-info`, `commit-context`, `rev-parse`, `commit`, `push`, `create-pr`, `pr-list`), plus
/// 404 old-gateway mapping and local path/size/empty-message enforcement.
#[tokio::test]
async fn file_editing_and_git_ship_bar_confine_paths_post_upstream_shapes_and_map_old_gateway() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    fake.add_session("s1", "default");
    seed_repo(&fake);
    fake.with(|s| {
        s.files.insert("/srv/app/src/main.rs".into(), b"fn main() {}\n".to_vec());
        s.git_ship.gh_ready = true;
        s.git_ship.head_sha = "cafebabe01".into();
        s.git_ship.recent_commits = "feat: seed\nfix: lint".into();
    });
    let g = || "g1".to_owned();

    // Confinement & 8 MiB client cap fire before hitting the gateway.
    let esc = client
        .fs_write_text(g(), None, Some("s1".into()), "/srv/app".into(), "/etc/passwd".into(), "pwn".into())
        .await
        .unwrap_err();
    assert!(matches!(esc, HermesError::InvalidConfig { .. }), "{esc:?}");
    let too_big = client
        .fs_write_text(g(), None, None, "/srv/app".into(), "/srv/app/big.txt".into(), "x".repeat(8 * 1024 * 1024 + 1))
        .await
        .unwrap_err();
    assert!(matches!(too_big, HermesError::Unavailable { .. }), "{too_big:?}");

    // Valid write saves via REST and is readable back.
    let saved = client
        .fs_write_text(g(), None, Some("s1".into()), "/srv/app".into(), "/srv/app/src/main.rs".into(), "fn main() { println!(\"hi\"); }\n".into())
        .await
        .unwrap();
    assert!(saved.ok);
    assert_eq!(saved.path, "/srv/app/src/main.rs");
    let read_back = client
        .fs_read_text(g(), None, Some("s1".into()), "/srv/app".into(), "/srv/app/src/main.rs".into())
        .await
        .unwrap();
    assert_eq!(read_back.text, "fn main() { println!(\"hi\"); }\n");

    // Empty commit message rejected client-side.
    let empty_msg = client.git_commit(g(), None, "/srv/app".into(), "   ".into(), false).await.unwrap_err();
    assert!(matches!(empty_msg, HermesError::InvalidConfig { .. }), "{empty_msg:?}");

    // Ship context + rev-parse + ship-info -> commit -> push -> create-pr -> pr-list.
    let ctx = client.git_commit_context(g(), None, "/srv/app".into()).await.unwrap();
    assert!(ctx.diff.contains("+new"));
    assert!(ctx.recent.contains("feat: seed"));
    assert_eq!(client.git_rev_parse(g(), None, "/srv/app".into(), Some("HEAD".into())).await.unwrap(), "cafebabe01");

    let info_before = client.git_ship_info(g(), None, "/srv/app".into()).await.unwrap();
    assert!(info_before.gh_ready);
    assert_eq!(info_before.pr, None);

    client.git_commit(g(), None, "/srv/app".into(), "feat: ship".into(), true).await.unwrap();
    client.git_push(g(), None, "/srv/app".into()).await.unwrap();
    let pr_url = client.git_create_pr(g(), None, "/srv/app".into()).await.unwrap();
    assert_eq!(pr_url, "https://github.com/org/repo/pull/42");

    let info_after = client.git_ship_info(g(), None, "/srv/app".into()).await.unwrap();
    assert_eq!(info_after.pr.as_ref().map(|p| p.url.as_str()), Some("https://github.com/org/repo/pull/42"));

    let prs = client.git_pr_list(g(), None, "/srv/app".into(), vec!["feature".into()], vec![]).await.unwrap();
    assert!(prs.gh_ready);
    assert_eq!(prs.prs.len(), 1);
    assert_eq!(prs.prs[0].number, 42);

    let ops = fake.with(|s| s.git_ops.clone());
    assert_eq!(
        ops,
        vec![
            ("/api/git/review/commit".to_owned(), json!({"path": "/srv/app", "message": "feat: ship", "push": true})),
            ("/api/git/review/push".to_owned(), json!({"path": "/srv/app"})),
            ("/api/git/review/create-pr".to_owned(), json!({"path": "/srv/app"})),
        ]
    );

    // Missing route on older gateway maps cleanly to Unavailable.
    fake.with(|s| {
        s.disabled_rest_routes.insert("/api/fs/write-text".into());
        s.disabled_rest_routes.insert("/api/git/review/ship-info".into());
    });
    let old_write = client
        .fs_write_text(g(), None, None, "/srv/app".into(), "/srv/app/src/main.rs".into(), "v2".into())
        .await
        .unwrap_err();
    assert!(matches!(&old_write, HermesError::Unavailable { message } if message.contains("too old")), "{old_write:?}");
    let old_ship = client.git_ship_info(g(), None, "/srv/app".into()).await.unwrap_err();
    assert!(matches!(&old_ship, HermesError::Unavailable { message } if message.contains("too old")), "{old_ship:?}");
    fake.assert_contract();
}

/// Preview MR 1: `fs_stat` confinement, stamp change detection (including SSH responses without
/// `mtimeMs`), exact-file-only confinement (symlinked parent allowed, symlink escape refused),
/// `/api/fs/stat` probe in `fs_read_file` with old-gateway fallback, and the `index-v7.19.html`
/// multi-asset regression fixture.
#[tokio::test]
async fn preview_stat_confinement_and_index_v7_19_fixture() {
    let (fake, client, _) = connected(FakeOptions::default()).await;
    seed_files(&fake);
    fake.add_session("s1", "work");
    let html_v1 = br#"<!doctype html><html><head><link rel="stylesheet" href="style.css"></head><body><img src="logo.png"><script src="app.js"></script></body></html>"#;
    let html_v2 = br#"<!doctype html><html><body>updated v2</body></html>"#;
    let css = b"body { color: #222; }\n";
    let js = b"document.title = 'ok';\n";
    fake.with(|s| {
        s.files.insert("/srv/app/index-v7.19.html".into(), html_v1.to_vec());
        s.files.insert("/srv/app/style.css".into(), css.to_vec());
        s.files.insert("/srv/app/app.js".into(), js.to_vec());
        s.files.insert("/private/tmp/solo.html".into(), b"<h1>solo</h1>".to_vec());
        s.links.insert("/tmp".into(), "/private/tmp".into());
        s.links.insert("/private/tmp/escape.html".into(), "/etc/passwd".into());
        s.links.insert("/srv/app/bad-link.html".into(), "/etc/passwd".into());
    });
    let g = || "g1".to_owned();
    let work = || Some("work".to_owned());

    // 1. Regression fixture: index-v7.19.html + sibling CSS, JS, and image all resolve via
    // `angelos-preview://<token>/...` and read via `fs_read_file` using `/api/fs/stat` as probe
    // (zero `/api/fs/read-text` calls).
    let token = "a1b2c3d4e5f60718";
    let read_text_before = http_lines(&fake, "/api/fs/read-text").len();
    let stat_before = http_lines(&fake, "/api/fs/stat").len();
    for (rel, expected_mime, expected_bytes) in [
        ("index-v7.19.html", "text/html", html_v1.as_slice()),
        ("style.css", "text/css", css.as_slice()),
        ("app.js", "text/javascript", js.as_slice()),
        ("logo.png", "image/png", PNG),
    ] {
        let scheme_url = hermes_core::preview_scheme_url(token, rel).unwrap();
        let host_path = hermes_core::resolve_preview_scheme_path(token, &scheme_url, "/srv/app", None).unwrap();
        let file = client.fs_read_file(g(), work(), Some("s1".into()), "/srv/app".into(), host_path).await.unwrap();
        assert_eq!(file.mime_type, expected_mime, "{rel}");
        assert_eq!(file.data.as_slice(), expected_bytes, "{rel}");
    }
    assert_eq!(http_lines(&fake, "/api/fs/read-text").len(), read_text_before, "stat probe replaces read-text");
    assert_eq!(http_lines(&fake, "/api/fs/stat").len(), stat_before + 4);

    // 2. `fs_stat` detects edits by `stamp` even when SSH-backed stat omits `mtimeMs`.
    fake.with(|s| s.omit_stat_mtime = true);
    let stat1 = client.fs_stat(g(), work(), Some("s1".into()), "/srv/app".into(), "/srv/app/index-v7.19.html".into()).await.unwrap();
    assert_eq!(stat1.mtime_ms, None);
    assert_eq!(stat1.size, html_v1.len() as u64);
    client.fs_write_text(g(), work(), Some("s1".into()), "/srv/app".into(), "/srv/app/index-v7.19.html".into(), String::from_utf8(html_v2.to_vec()).unwrap()).await.unwrap();
    let stat2 = client.fs_stat(g(), work(), Some("s1".into()), "/srv/app".into(), "/srv/app/index-v7.19.html".into()).await.unwrap();
    assert_ne!(stat1.stamp, stat2.stamp, "stamp must change after file edit");
    assert_eq!(stat2.size, html_v2.len() as u64);

    // 3. `fs_stat` retries without `session_id` on 404 "Session not found", refuses escapes and symlinks.
    let unstored = client.fs_stat(g(), work(), Some("ghost".into()), "/srv/app".into(), "/srv/app/style.css".into()).await.unwrap();
    assert_eq!(unstored.size, css.len() as u64);
    let escape = client.fs_stat(g(), work(), None, "/srv/app".into(), "/srv/app/../etc/passwd".into()).await.unwrap_err();
    assert!(matches!(escape, HermesError::InvalidConfig { .. }), "{escape:?}");
    let link_escape = client.fs_stat(g(), work(), None, "/srv/app".into(), "/srv/app/bad-link.html".into()).await.unwrap_err();
    assert!(matches!(link_escape, HermesError::Unavailable { .. }), "{link_escape:?}");

    // 4. Exact-file-only confinement (`root == file`): macOS `/tmp -> /private/tmp` works while a
    // symlink pointing to `/etc/passwd` is refused.
    let solo = client.fs_read_file(g(), work(), None, "/tmp/solo.html".into(), "/tmp/solo.html".into()).await.unwrap();
    assert_eq!(solo.data, b"<h1>solo</h1>");
    let solo_escape = client.fs_read_file(g(), work(), None, "/tmp/escape.html".into(), "/tmp/escape.html".into()).await.unwrap_err();
    assert!(matches!(solo_escape, HermesError::Unavailable { .. }), "{solo_escape:?}");

    // 4b. Regression (codex B3): a project root symlink that resolves to a forbidden root
    // (such as a home directory or `.hermes`) must be refused even though its lexical path looks safe.
    fake.with(|s| {
        s.files.insert("/home/ana/secret.html".into(), b"<h1>secret</h1>".to_vec());
        s.links.insert("/srv/home-alias".into(), "/home/ana".into());
    });
    let alias_escape = client
        .fs_read_file(g(), work(), None, "/srv/home-alias".into(), "/srv/home-alias/secret.html".into())
        .await
        .unwrap_err();
    assert!(matches!(alias_escape, HermesError::Unavailable { .. }), "{alias_escape:?}");

    // 5. Older gateway without `/api/fs/stat`: `is_fs_stat_unsupported` is true and `fs_read_file`
    // falls back to `/api/fs/read-text` probe cleanly.
    fake.with(|s| {
        s.disabled_rest_routes.insert("/api/fs/stat".into());
    });
    let stat_err = client.fs_stat(g(), work(), None, "/srv/app".into(), "/srv/app/style.css".into()).await.unwrap_err();
    assert!(hermes_core::is_fs_stat_unsupported(&stat_err), "{stat_err:?}");
    let read_text_before_fallback = http_lines(&fake, "/api/fs/read-text").len();
    let fallback_css = client.fs_read_file(g(), work(), None, "/srv/app".into(), "/srv/app/style.css".into()).await.unwrap();
    assert_eq!(fallback_css.data, css);
    assert_eq!(http_lines(&fake, "/api/fs/read-text").len(), read_text_before_fallback + 1);
    fake.assert_contract();
}
