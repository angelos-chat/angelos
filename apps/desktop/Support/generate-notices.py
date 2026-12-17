#!/usr/bin/env python3
"""Generates apps/desktop/Support/THIRD_PARTY_NOTICES.txt from the exact locked
dependencies shipped in Angelos.app:

  1. Lucide Icons (apps/desktop/assets/icons/LICENSE)
  2. Holepunch Bare Runtime (LICENSE + NOTICE) and libsodium (ISC LICENSE)
  3. Shipped non-dev npm packages from p2p-worklet/package-lock.json and node_modules/
  4. Shipped macOS Rust crates from apps/desktop/Cargo.lock via
     `cargo metadata --locked --filter-platform aarch64-apple-darwin`
  5. Version-pinned upstream license/NOTICE overrides in
     apps/desktop/Support/upstream-notices.json for published tarballs that omit
     standalone license files.

Fails with a non-zero exit code if any shipped package lacks a resolved license/notice
text or if a pinned override's VCS revision no longer matches the installed crate.

Run from anywhere in the repository:
    python3 apps/desktop/Support/generate-notices.py [--offline] [--check]
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import subprocess
import sys
from pathlib import Path

DESKTOP_DIR = Path(__file__).resolve().parent.parent
REPO_ROOT = DESKTOP_DIR.parent.parent
OUT_PATH = DESKTOP_DIR / "Support" / "THIRD_PARTY_NOTICES.txt"
OVERRIDES_PATH = DESKTOP_DIR / "Support" / "upstream-notices.json"
LUCIDE_LICENSE = DESKTOP_DIR / "assets" / "icons" / "LICENSE"
WORKLET_DIR = REPO_ROOT / "p2p-worklet"

NOTICE_PREFIXES = (
    "LICENSE",
    "LICENCE",
    "COPYING",
    "UNLICENSE",
    "COPYRIGHT",
    "NOTICE",
    "THIRD_PARTY",
    "PATENTS",
)

PARENT_EXTRA_PREFIXES = (
    "NOTICE",
    "COPYRIGHT",
    "THIRD_PARTY",
    "PATENTS",
)

SKIP_SUBDIRS = {
    "test",
    "tests",
    "bench",
    "benches",
    "example",
    "examples",
    "resources",
    "fixtures",
    "node_modules",
    ".git",
}

SKIP_SUFFIXES = (
    ".RS",
    ".C",
    ".H",
    ".JS",
    ".TS",
    ".D.TS",
    ".MAP",
    ".JSON",
    ".TOML",
    ".PNG",
    ".SVG",
    ".HTML",
    ".CSS",
)


def read_text(path: Path) -> str:
    raw = path.read_text(encoding="utf-8", errors="replace")
    normalized = raw.replace("\r\n", "\n").replace("\r", "\n")
    return "\n".join(line.rstrip() for line in normalized.split("\n")).strip()


def is_notice_file(path: Path, prefixes: tuple[str, ...] = NOTICE_PREFIXES) -> bool:
    if not path.is_file():
        return False
    upper = path.name.upper()
    return upper.startswith(prefixes) and not upper.endswith(SKIP_SUFFIXES)


def find_notice_files(
    directory: Path,
    explicit_file: str | None = None,
    check_parents: int = 0,
) -> list[tuple[str, str]]:
    found: list[tuple[str, str]] = []
    seen_paths: set[Path] = set()

    def add_path(path: Path, display_name: str) -> None:
        resolved = path.resolve()
        if resolved in seen_paths:
            return
        seen_paths.add(resolved)
        txt = read_text(path)
        if txt:
            found.append((display_name, txt))

    def collect_dir(base: Path, prefixes: tuple[str, ...] = NOTICE_PREFIXES) -> None:
        if not base.is_dir():
            return
        for entry in sorted(base.iterdir(), key=lambda p: p.name):
            if is_notice_file(entry, prefixes):
                add_path(entry, entry.name)

    if explicit_file:
        candidate = directory / explicit_file
        if candidate.is_file():
            add_path(candidate, explicit_file)

    collect_dir(directory)

    # Include non-test subdirectory license/notice files (e.g. bundled third_party/ or src/ spin/unicode).
    if directory.is_dir():
        for root, dirs, files in os.walk(directory):
            dirs[:] = sorted(d for d in dirs if d.lower() not in SKIP_SUBDIRS)
            root_path = Path(root)
            if root_path == directory:
                continue
            for fname in sorted(files):
                fpath = root_path / fname
                if is_notice_file(fpath):
                    rel = fpath.relative_to(directory).as_posix()
                    add_path(fpath, rel)

    if check_parents > 0:
        cur = directory.parent
        had_local = bool(found)
        for _ in range(check_parents):
            if not had_local:
                collect_dir(cur, NOTICE_PREFIXES)
                if found:
                    had_local = True
            else:
                collect_dir(cur, PARENT_EXTRA_PREFIXES)
            cur = cur.parent

    return found


def read_vcs_sha(directory: Path) -> str | None:
    vcs_path = directory / ".cargo_vcs_info.json"
    if not vcs_path.is_file():
        return None
    try:
        data = json.loads(vcs_path.read_text(encoding="utf-8"))
        return data.get("git", {}).get("sha1")
    except Exception:
        return None


def load_overrides() -> dict:
    if not OVERRIDES_PATH.is_file():
        raise SystemExit(f"error: missing version-pinned overrides file: {OVERRIDES_PATH}")
    return json.loads(OVERRIDES_PATH.read_text(encoding="utf-8"))


COMMIT_IN_URL_RE = re.compile(r"/(?:blob|tree)/([0-9a-fA-F]{40})(?:/|$)")


def normalize_repo_root(url: str) -> str:
    cleaned = url.strip().rstrip("/")
    if cleaned.endswith(".git"):
        cleaned = cleaned[:-4]
    if "/tree/" in cleaned:
        cleaned = cleaned.split("/tree/", 1)[0].rstrip("/")
    return cleaned.lower()


def resolve_override_texts(
    overrides: dict,
    section: str,
    key: str,
    actual_sha: str | None = None,
    repo_url: str | None = None,
) -> list[tuple[str, str]]:
    entry = overrides.get(section, {}).get(key)
    if not entry:
        return []
    expected_sha = entry.get("vcs_sha")
    if expected_sha and actual_sha and expected_sha != actual_sha:
        raise SystemExit(
            f"error: upstream notice override for {section}:{key} pins VCS commit "
            f"{expected_sha}, but installed crate has {actual_sha}; refresh {OVERRIDES_PATH}"
        )
    texts_map = overrides["texts"]
    expected_repo_root = normalize_repo_root(repo_url) if repo_url else None
    results: list[tuple[str, str]] = []
    for item in entry.get("files", []):
        text_key = item.get("text")
        if text_key not in texts_map:
            raise SystemExit(
                f"error: override {section}:{key} references missing text key {text_key!r}"
            )
        file_name = (item.get("file") or "").strip()
        source = (item.get("source") or "").strip()
        note = (item.get("note") or "").strip()
        if not file_name or not source:
            raise SystemExit(
                f"error: override {section}:{key} entry is missing 'file' or 'source'"
            )
        # Never allow an override to cite another project's repository URL.
        if expected_repo_root:
            norm_source = source.lower()
            if not (
                norm_source == expected_repo_root
                or norm_source.startswith(expected_repo_root + "/")
            ):
                raise SystemExit(
                    f"error: override {section}:{key} cites source {source!r}, which does not "
                    f"belong to crate repository {repo_url!r}"
                )
        # Never allow an override to cite a different git commit than its pinned vcs_sha.
        if expected_sha:
            commit_match = COMMIT_IN_URL_RE.search(source)
            if commit_match and commit_match.group(1).lower() != expected_sha.lower():
                raise SystemExit(
                    f"error: override {section}:{key} cites commit {commit_match.group(1)} in "
                    f"{source!r}, which does not match pinned vcs_sha {expected_sha}"
                )
        blob = texts_map[text_key]
        is_boilerplate = bool(blob.get("boilerplate", False))
        meta_parts: list[str] = []
        if is_boilerplate:
            meta_parts.append("shared boilerplate")
        if note:
            meta_parts.append(note)
        meta_parts.append(f"upstream: {source}")
        label = f"{file_name} [{'; '.join(meta_parts)}]"
        txt = "\n".join(
            line.rstrip() for line in blob["text"].replace("\r\n", "\n").split("\n")
        ).strip()
        if not txt:
            raise SystemExit(f"error: override text {text_key!r} is empty")
        results.append((label, txt))
    return results


def load_rust_crates() -> list[dict]:
    cmd = [
        "cargo",
        "metadata",
        "--locked",
        "--format-version",
        "1",
        "--filter-platform",
        "aarch64-apple-darwin",
        "--manifest-path",
        str(DESKTOP_DIR / "Cargo.toml"),
    ]
    if os.environ.get("CARGO_NET_OFFLINE") == "true" or "--offline" in sys.argv:
        cmd.insert(3, "--offline")
    proc = subprocess.run(cmd, check=True, capture_output=True, text=True)
    meta = json.loads(proc.stdout)
    pkgs = {p["id"]: p for p in meta["packages"]}
    resolve = {n["id"]: n for n in meta["resolve"]["nodes"]}
    root = meta["resolve"]["root"]

    # Traverse normal (runtime-shipped) dependencies only; omit dev-only and build-only crates.
    visited: set[str] = set()
    queue = [root]
    while queue:
        nid = queue.pop(0)
        if nid in visited:
            continue
        visited.add(nid)
        for dep in resolve[nid]["deps"]:
            kinds = [dk["kind"] for dk in dep.get("dep_kinds", [])]
            if any(k is None for k in kinds):
                queue.append(dep["pkg"])

    shipped = [pkgs[pid] for pid in visited if pkgs[pid].get("source") is not None]
    shipped.sort(key=lambda p: (p["name"].lower(), p["version"]))
    return shipped


def load_node_packages() -> list[dict]:
    lock_path = WORKLET_DIR / "package-lock.json"
    lock = json.loads(lock_path.read_text(encoding="utf-8"))
    results = []
    for key, info in sorted(lock.get("packages", {}).items()):
        if not key.startswith("node_modules/") or info.get("dev"):
            continue
        name = key.split("node_modules/")[-1]
        results.append(
            {
                "name": name,
                "version": info.get("version", "unknown"),
                "license": info.get("license") or "See package license",
                "dir": WORKLET_DIR / key,
            }
        )
    results.sort(key=lambda p: (p["name"].lower(), p["version"]))
    return results


def build_notices() -> tuple[str, int, int, int]:
    overrides = load_overrides()
    rust_crates = load_rust_crates()
    node_pkgs = load_node_packages()
    lucide_text = read_text(LUCIDE_LICENSE)

    # Deduplicate verbatim license/notice texts by SHA-256 while preserving every copyright holder
    # and distinct notice text.
    text_store: dict[str, str] = {}
    text_refs: dict[str, list[str]] = {}
    text_order: list[str] = []

    def register_text(owner: str, text: str) -> str:
        digest = hashlib.sha256(text.encode("utf-8")).hexdigest()[:12]
        if digest not in text_store:
            text_store[digest] = text
            text_refs[digest] = []
            text_order.append(digest)
        if owner not in text_refs[digest]:
            text_refs[digest].append(owner)
        return digest

    lucide_id = register_text("Lucide Icons 1.69.0 (apps/desktop/assets/icons/LICENSE)", lucide_text)

    bare_files = resolve_override_texts(overrides, "runtimes", "holepunchto/bare")
    if not bare_files:
        raise SystemExit("error: missing runtime notice texts for holepunchto/bare")
    bare_ids = [register_text(f"Holepunch Bare Runtime ({fn})", txt) for fn, txt in bare_files]

    sodium_files = resolve_override_texts(overrides, "runtimes", "libsodium")
    if not sodium_files:
        raise SystemExit("error: missing runtime notice texts for libsodium")
    sodium_ids = [register_text(f"libsodium ({fn})", txt) for fn, txt in sodium_files]

    unresolved: list[str] = []

    node_rows: list[tuple[str, str, str, list[str]]] = []
    for pkg in node_pkgs:
        override_key = f"{pkg['name']}@{pkg['version']}"
        # Prefer version-pinned overrides when present so optional platform-specific npm packages
        # (such as `bare-runtime-darwin-{arm64,x64}` and `require-asset`) produce byte-identical
        # notices on Linux, macOS arm64, and macOS x64 regardless of which optional dirs exist.
        override_files = resolve_override_texts(overrides, "npm", override_key)
        files = override_files if override_files else find_notice_files(pkg["dir"])
        if not files:
            unresolved.append(f"npm:{override_key} ({pkg['license']})")
        ids = [register_text(f"{pkg['name']} {pkg['version']} ({fn})", txt) for fn, txt in files]
        node_rows.append((pkg["name"], pkg["version"], pkg["license"], ids))

    rust_rows: list[tuple[str, str, str, str, list[str]]] = []
    for pkg in rust_crates:
        manifest_dir = Path(pkg["manifest_path"]).parent
        is_git = str(pkg.get("source", "")).startswith("git+")
        files = find_notice_files(
            manifest_dir,
            explicit_file=pkg.get("license_file"),
            check_parents=3 if is_git else 0,
        )
        override_key = f"{pkg['name']}@{pkg['version']}"
        actual_sha = read_vcs_sha(manifest_dir)
        repo = pkg.get("repository") or pkg.get("homepage") or ""
        files.extend(
            resolve_override_texts(
                overrides,
                "rust",
                override_key,
                actual_sha=actual_sha,
                repo_url=repo or None,
            )
        )
        if not files:
            unresolved.append(
                f"rust:{override_key} ({pkg.get('license') or 'Unspecified'}, {pkg.get('repository') or 'no repo'})"
            )
        ids = [register_text(f"{pkg['name']} {pkg['version']} ({fn})", txt) for fn, txt in files]
        lic = pkg.get("license") or (f"file:{pkg['license_file']}" if pkg.get("license_file") else "Unspecified")
        rust_rows.append((pkg["name"], pkg["version"], lic, repo, ids))

    if unresolved:
        msg = [
            f"error: {len(unresolved)} shipped package(s) lack license/notice text.",
            f"Add version-specific entries to {OVERRIDES_PATH} and re-run:",
        ]
        msg.extend(f"  - {item}" for item in unresolved)
        raise SystemExit("\n".join(msg))

    # Build human-friendly sequential text IDs (L001, L002, ...).
    id_map = {digest: f"L{idx:03d}" for idx, digest in enumerate(text_order, start=1)}

    def fmt_refs(ids: list[str]) -> str:
        deduped: list[str] = []
        for d in ids:
            label = id_map[d]
            if label not in deduped:
                deduped.append(label)
        return ", ".join(deduped)

    lines: list[str] = []
    lines.append("THIRD-PARTY SOFTWARE NOTICES AND LICENSES")
    lines.append("=========================================")
    lines.append("")
    lines.append("Angelos for macOS (Hermes Native Desktop) incorporates or distributes the")
    lines.append("third-party software listed below. This file is generated directly from:")
    lines.append("  - apps/desktop/assets/icons/LICENSE (Lucide Icons)")
    lines.append("  - p2p-worklet/package-lock.json and p2p-worklet/node_modules (non-dev deps)")
    lines.append("  - apps/desktop/Cargo.lock (aarch64-apple-darwin normal runtime crates)")
    lines.append("  - apps/desktop/Support/upstream-notices.json (version-pinned upstream")
    lines.append("    LICENSE and NOTICE texts for bundled runtimes and source packages that")
    lines.append("    omit standalone license files in their published tarballs)")
    lines.append("")
    lines.append("Regenerate with: python3 apps/desktop/Support/generate-notices.py")
    lines.append("")

    lines.append("1. ICONS AND BUNDLED RUNTIMES")
    lines.append("-----------------------------")
    lines.append(f"- Lucide Icons 1.69.0 | ISC (Lucide) / MIT (Feather) | https://lucide.dev | [{id_map[lucide_id]}]")
    lines.append("  (Also shipped standalone as Contents/Resources/LUCIDE_LICENSE.txt)")
    lines.append(f"- Holepunch Bare Runtime | Apache-2.0 | https://github.com/holepunchto/bare | [{fmt_refs(bare_ids)}]")
    lines.append(f"- libsodium (via sodium-native) | ISC | https://libsodium.org | [{fmt_refs(sodium_ids)}]")
    lines.append("")

    lines.append(f"2. P2P WORKLET NODE / BARE DEPENDENCIES ({len(node_rows)} non-dev packages)")
    lines.append("-" * 68)
    for name, version, lic, ids in node_rows:
        lines.append(f"- {name} {version} | {lic} | [{fmt_refs(ids)}]")
    lines.append("")

    lines.append(f"3. RUST CRATES ({len(rust_rows)} normal aarch64-apple-darwin crates)")
    lines.append("-" * 68)
    for name, version, lic, repo, ids in rust_rows:
        suffix = f" | {repo}" if repo else ""
        lines.append(f"- {name} {version} | {lic} | [{fmt_refs(ids)}]{suffix}")
    lines.append("")

    lines.append(f"4. VERBATIM LICENSE AND NOTICE TEXTS ({len(text_order)} unique texts)")
    lines.append("=" * 68)
    lines.append("")
    for digest in text_order:
        label = id_map[digest]
        owners = text_refs[digest]
        lines.append(f"--- [{label}] Applies to ({len(owners)}):")
        for owner in owners:
            lines.append(f"    * {owner}")
        lines.append("")
        lines.append(text_store[digest])
        lines.append("")
        lines.append("")

    content = "\n".join(lines).rstrip() + "\n"
    return content, len(rust_rows), len(node_rows), len(text_order)


def main() -> None:
    content, rust_count, node_count, text_count = build_notices()
    if "--check" in sys.argv:
        existing = OUT_PATH.read_text(encoding="utf-8") if OUT_PATH.is_file() else ""
        if existing != content:
            raise SystemExit(
                f"error: {OUT_PATH} is out of date; regenerate with "
                "python3 apps/desktop/Support/generate-notices.py"
            )
        print(
            f"Verified {OUT_PATH}: {rust_count} Rust crates, {node_count} npm packages, "
            f"{text_count} unique license/notice texts, 0 unresolved."
        )
        return

    OUT_PATH.write_text(content, encoding="utf-8")
    print(
        f"Wrote {OUT_PATH} ({OUT_PATH.stat().st_size} bytes): "
        f"{rust_count} Rust crates, {node_count} npm packages, {text_count} unique license/notice texts, 0 unresolved."
    )


if __name__ == "__main__":
    main()
